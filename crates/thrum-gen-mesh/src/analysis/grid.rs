//! A uniform grid over triangles with the queries the measurements need: ray casts, nearest
//! point and box overlap. Everything is deterministic: cell lists are filled in triangle order and
//! queries visit cells in a fixed order.

use glam::DVec3;

pub(crate) type Tri = [DVec3; 3];

/// Cells per triangle the grid aims for.
const CELLS_PER_TRIANGLE: f64 = 2.0;
/// Most cells per axis.
const MAX_AXIS_CELLS: usize = 128;
/// A triangle that overlaps more cells than this is kept in a short list tested by every query.
const MAX_CELLS_PER_TRIANGLE: usize = 2048;

pub(crate) struct TriGrid {
    pub tris: Vec<Tri>,
    lo: DVec3,
    cell: f64,
    dims: [usize; 3],
    start: Vec<u32>,
    items: Vec<u32>,
    large: Vec<u32>,
}

fn tri_box(t: &Tri) -> (DVec3, DVec3) {
    (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]))
}

impl TriGrid {
    pub fn new(tris: Vec<Tri>) -> TriGrid {
        let mut lo = DVec3::splat(f64::INFINITY);
        let mut hi = DVec3::splat(f64::NEG_INFINITY);
        for t in &tris {
            let (a, b) = tri_box(t);
            lo = lo.min(a);
            hi = hi.max(b);
        }
        if tris.is_empty() {
            return TriGrid { tris, lo: DVec3::ZERO, cell: 1.0, dims: [1, 1, 1], start: vec![0, 0], items: Vec::new(), large: Vec::new() };
        }
        let ext = hi - lo;
        let longest = ext.max_element().max(1.0e-9);
        let padded = ext.max(DVec3::splat(longest * 1.0e-3));
        let volume = padded.x * padded.y * padded.z;
        let want = (tris.len() as f64 * CELLS_PER_TRIANGLE).max(1.0);
        let cell = (volume / want).cbrt().max(longest / MAX_AXIS_CELLS as f64).max(1.0e-12);
        let dims = [
            ((ext.x / cell).ceil() as usize).clamp(1, MAX_AXIS_CELLS),
            ((ext.y / cell).ceil() as usize).clamp(1, MAX_AXIS_CELLS),
            ((ext.z / cell).ceil() as usize).clamp(1, MAX_AXIS_CELLS),
        ];
        let mut g = TriGrid { tris, lo, cell, dims, start: Vec::new(), items: Vec::new(), large: Vec::new() };
        let cells = dims[0] * dims[1] * dims[2];
        let mut counts = vec![0u32; cells + 1];
        let ranges: Vec<([usize; 3], [usize; 3])> = g
            .tris
            .iter()
            .map(|t| {
                let (a, b) = tri_box(t);
                (g.cell_of(a), g.cell_of(b))
            })
            .collect();
        let mut is_large = vec![false; g.tris.len()];
        for (i, (a, b)) in ranges.iter().enumerate() {
            let n = (b[0] - a[0] + 1) * (b[1] - a[1] + 1) * (b[2] - a[2] + 1);
            if n > MAX_CELLS_PER_TRIANGLE {
                is_large[i] = true;
                g.large.push(i as u32);
                continue;
            }
            for_cells(*a, *b, dims, |c| counts[c + 1] += 1);
        }
        for c in 0..cells {
            counts[c + 1] += counts[c];
        }
        let mut fill = counts.clone();
        let mut items = vec![0u32; counts[cells] as usize];
        for (i, (a, b)) in ranges.iter().enumerate() {
            if is_large[i] {
                continue;
            }
            for_cells(*a, *b, dims, |c| {
                items[fill[c] as usize] = i as u32;
                fill[c] += 1;
            });
        }
        g.start = counts;
        g.items = items;
        g
    }

    pub fn cell_of(&self, p: DVec3) -> [usize; 3] {
        let r = (p - self.lo) / self.cell;
        let f = |v: f64, n: usize| (v.floor().max(0.0) as usize).min(n - 1);
        [f(r.x, self.dims[0]), f(r.y, self.dims[1]), f(r.z, self.dims[2])]
    }

    fn cell_index(&self, c: [usize; 3]) -> usize {
        c[0] + self.dims[0] * (c[1] + self.dims[1] * c[2])
    }

    fn cell_items(&self, c: [usize; 3]) -> &[u32] {
        let i = self.cell_index(c);
        &self.items[self.start[i] as usize..self.start[i + 1] as usize]
    }

    /// Calls `f` with every triangle registered in a cell that overlaps the box (a triangle that
    /// spans several cells is visited more than once), then with the large triangles.
    pub fn overlapping(&self, lo: DVec3, hi: DVec3, mut f: impl FnMut(u32)) {
        if self.tris.is_empty() {
            return;
        }
        let (a, b) = (self.cell_of(lo), self.cell_of(hi));
        for z in a[2]..=b[2] {
            for y in a[1]..=b[1] {
                for x in a[0]..=b[0] {
                    for &t in self.cell_items([x, y, z]) {
                        f(t);
                    }
                }
            }
        }
        for &t in &self.large {
            f(t);
        }
    }

    /// Calls `f(a, b)` once for every pair of triangles that share a cell, `a < b`, until it
    /// returns false. Triangles too large for the cell lists are not paired.
    pub fn for_each_pair(&self, mut f: impl FnMut(u32, u32) -> bool) {
        for ci in 0..self.dims[0] * self.dims[1] * self.dims[2] {
            let items = &self.items[self.start[ci] as usize..self.start[ci + 1] as usize];
            if items.len() < 2 {
                continue;
            }
            let here = [ci % self.dims[0], (ci / self.dims[0]) % self.dims[1], ci / (self.dims[0] * self.dims[1])];
            for (i, &a) in items.iter().enumerate() {
                let (la, _) = tri_box(&self.tris[a as usize]);
                for &b in &items[i + 1..] {
                    let (lb, _) = tri_box(&self.tris[b as usize]);
                    if self.cell_of(la.max(lb)) != here {
                        continue;
                    }
                    if !f(a.min(b), a.max(b)) {
                        return;
                    }
                }
            }
        }
    }

    /// The nearest hit of the ray `o + t d` with `0 < t <= max_t` among triangles `accept` allows.
    pub fn ray(&self, o: DVec3, d: DVec3, max_t: f64, accept: impl Fn(u32) -> bool) -> Option<(f64, u32)> {
        if self.tris.is_empty() {
            return None;
        }
        let mut best: Option<(f64, u32)> = None;
        for &t in &self.large {
            if accept(t) {
                if let Some(h) = ray_triangle(o, d, &self.tris[t as usize]) {
                    if h <= max_t && best.is_none_or(|b| h < b.0) {
                        best = Some((h, t));
                    }
                }
            }
        }
        // Clip the ray to the grid box.
        let hi = self.lo + DVec3::new(self.dims[0] as f64, self.dims[1] as f64, self.dims[2] as f64) * self.cell;
        let (mut t0, mut t1) = (0.0f64, max_t);
        for a in 0..3 {
            let (oa, da, la, ha) = (o[a], d[a], self.lo[a], hi[a]);
            if da.abs() < 1.0e-15 {
                if oa < la || oa > ha {
                    return best;
                }
            } else {
                let (mut u, mut v) = ((la - oa) / da, (ha - oa) / da);
                if u > v {
                    std::mem::swap(&mut u, &mut v);
                }
                t0 = t0.max(u);
                t1 = t1.min(v);
            }
        }
        if t0 > t1 {
            return best;
        }
        let p = o + d * t0;
        let mut c = self.cell_of(p);
        let mut step = [0i64; 3];
        let mut t_max = [f64::INFINITY; 3];
        let mut t_delta = [f64::INFINITY; 3];
        for a in 0..3 {
            if d[a] > 1.0e-15 {
                step[a] = 1;
                t_delta[a] = self.cell / d[a];
                t_max[a] = (self.lo[a] + (c[a] + 1) as f64 * self.cell - o[a]) / d[a];
            } else if d[a] < -1.0e-15 {
                step[a] = -1;
                t_delta[a] = -self.cell / d[a];
                t_max[a] = (self.lo[a] + c[a] as f64 * self.cell - o[a]) / d[a];
            }
        }
        loop {
            for &t in self.cell_items(c) {
                if accept(t) {
                    if let Some(h) = ray_triangle(o, d, &self.tris[t as usize]) {
                        if h <= max_t && best.is_none_or(|b| h < b.0) {
                            best = Some((h, t));
                        }
                    }
                }
            }
            let exit = t_max[0].min(t_max[1]).min(t_max[2]);
            if best.is_some_and(|b| b.0 <= exit) || exit > t1 {
                break;
            }
            let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
                0
            } else if t_max[1] <= t_max[2] {
                1
            } else {
                2
            };
            let next = c[axis] as i64 + step[axis];
            if step[axis] == 0 || next < 0 || next >= self.dims[axis] as i64 {
                break;
            }
            c[axis] = next as usize;
            t_max[axis] += t_delta[axis];
        }
        best
    }

    /// The nearest point on any triangle within `max_d` of `p`: distance, triangle, point.
    pub fn nearest(&self, p: DVec3, max_d: f64) -> Option<(f64, u32, DVec3)> {
        if self.tris.is_empty() {
            return None;
        }
        let mut r = self.cell;
        loop {
            let mut best: Option<(f64, u32, DVec3)> = None;
            self.overlapping(p - DVec3::splat(r), p + DVec3::splat(r), |t| {
                let q = closest_point(p, &self.tris[t as usize]);
                let dist = (q - p).length();
                if best.is_none_or(|b| dist < b.0 || (dist == b.0 && t < b.1)) {
                    best = Some((dist, t, q));
                }
            });
            if let Some(b) = best {
                if b.0 <= r || r >= max_d {
                    return (b.0 <= max_d).then_some(b);
                }
                r = b.0;
                continue;
            }
            if r >= max_d {
                return None;
            }
            r = (r * 2.0).min(max_d.max(self.cell));
        }
    }
}

fn for_cells(a: [usize; 3], b: [usize; 3], dims: [usize; 3], mut f: impl FnMut(usize)) {
    for z in a[2]..=b[2] {
        for y in a[1]..=b[1] {
            for x in a[0]..=b[0] {
                f(x + dims[0] * (y + dims[1] * z));
            }
        }
    }
}

/// Moller-Trumbore, double sided; the ray parameter or `None`.
pub(crate) fn ray_triangle(o: DVec3, d: DVec3, t: &Tri) -> Option<f64> {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1.0e-18 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - t[0];
    let u = s.dot(p) * inv;
    if !(-1.0e-9..=1.0 + 1.0e-9).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < -1.0e-9 || u + v > 1.0 + 1.0e-9 {
        return None;
    }
    let h = e2.dot(q) * inv;
    (h > 1.0e-12).then_some(h)
}

/// Whether the segment `p..q` passes through the interior of the triangle (touching the border
/// or the end points does not count).
pub(crate) fn segment_pierces(p: DVec3, q: DVec3, t: &Tri) -> bool {
    let d = q - p;
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let h = d.cross(e2);
    let det = e1.dot(h);
    if det.abs() < 1.0e-18 {
        return false;
    }
    let inv = 1.0 / det;
    let s = p - t[0];
    let u = s.dot(h) * inv;
    const EPS: f64 = 1.0e-6;
    if !(EPS..=1.0 - EPS).contains(&u) {
        return false;
    }
    let qv = s.cross(e1);
    let v = d.dot(qv) * inv;
    if v < EPS || u + v > 1.0 - EPS {
        return false;
    }
    let w = e2.dot(qv) * inv;
    w > EPS && w < 1.0 - EPS
}

/// Whether two triangles that share no vertex cross each other (coplanar overlap is not counted).
pub(crate) fn triangles_cross(a: &Tri, b: &Tri) -> bool {
    (0..3).any(|i| segment_pierces(a[i], a[(i + 1) % 3], b)) || (0..3).any(|i| segment_pierces(b[i], b[(i + 1) % 3], a))
}

/// Closest point of the triangle to `p` (Ericson, Real-Time Collision Detection).
pub(crate) fn closest_point(p: DVec3, t: &Tri) -> DVec3 {
    let (a, b, c) = (t[0], t[1], t[2]);
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return a + ab * v;
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return a + ac * w;
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b + (c - b) * w;
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    a + ab * v + ac * w
}
