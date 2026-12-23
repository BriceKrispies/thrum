//! Head-form measures: the side profile and front outline of a head's surface, the concavity at the
//! stop and under the orbit, proportions and cranium roundness, in head-relative units.
//!
//! Everything here is pure geometry on a [`HeadInput`] (positions, triangles and landmarks of the
//! head surface, in f64). The command layer builds one from a synthesized creature
//! (`commands/headform_cmds.rs`); the tests build one from simple fixtures.
//!
//! * The **head frame** is built from landmarks: lateral axis through the eye centres (+X the
//!   creature's left), forward along the skull from the occiput to the stop (else from the eyes to
//!   the nose), up from the two. The origin is the midpoint of the eye centres. A coordinate is
//!   written `(lat, up, fwd)`, in **head widths** (`unit`): the realized skull width when the caller
//!   knows it (`mesh sculpt` reports it), else the lateral extent of the surface at and behind the
//!   eye plane.
//! * **Sections** slice the surface triangles with a plane. The outline of a section is read as the
//!   farthest crossing along rays from a centre inside the head, so a slit (the mouth pocket) or a
//!   hollow inside the section does not enter the outline.
//! * **Concavity** at a point of an outline is how far the surface lies on the inner side of the
//!   chord between the outline points a window's width either side of it.

pub mod draw;
pub mod ears;
pub mod folds;
pub mod profile;

use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Schema id of the measures JSON.
pub const SCHEMA: &str = "ontogen.headform/1";

/// Rays cast per section outline.
const RAYS: usize = 1440;
/// Samples of the outline kept in the JSON.
const OUTLINE_SAMPLES: usize = 120;
/// Heights sampled for the front outline.
const FRONT_SAMPLES: usize = 48;
/// Default half-width of the concavity window, in head widths.
pub const DEFAULT_WINDOW: f64 = 0.12;

/// The head surface and its landmarks.
#[derive(Clone, Debug, Default)]
pub struct HeadInput {
    /// Positions of the mesh, metres, model space (the triangles index into it).
    pub positions: Vec<[f64; 3]>,
    /// Triangles of the head's continuous surface.
    pub triangles: Vec<[u32; 3]>,
    /// Landmarks by graph name, model space.
    pub landmarks: BTreeMap<String, [f64; 3]>,
    /// Vertices of the cranium, when the mesh knows them (the crown, occiput, forehead and temple
    /// groups); `None` selects them geometrically.
    pub cranium: Option<Vec<u32>>,
    /// Metres per head width, when known.
    pub unit_m: Option<f64>,
    /// Named regions of the surface (the head cage's groups on the final mesh): vertex indices.
    pub groups: BTreeMap<String, Vec<u32>>,
    /// Vertices of the neck stub the head surface continues into. Triangles wholly in this set are
    /// left out of the outlines, sections and fits (a neck tube seen from inside the head would
    /// pollute them); they are still part of `triangles` for callers that check the whole surface.
    pub neck: std::collections::BTreeSet<u32>,
    /// Eyeball radius in metres, when the head has eyes (the eye protrusion measure).
    pub eye_radius_m: Option<f64>,
    /// Triangles of each ear by side (`left`, `right`), indexing `positions` (the ear measures).
    pub ears: BTreeMap<String, Vec<[u32; 3]>>,
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}
fn unit_vec(a: [f64; 3]) -> [f64; 3] {
    let n = norm(a).max(1e-300);
    [a[0] / n, a[1] / n, a[2] / n]
}
fn r4(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}
fn r6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// A head frame: model space to `(lat, up, fwd)` in head widths.
#[derive(Clone, Debug)]
pub struct Frame {
    pub origin: [f64; 3],
    pub lat: [f64; 3],
    pub up: [f64; 3],
    pub fwd: [f64; 3],
    /// Metres per head width.
    pub unit: f64,
    pub unit_source: &'static str,
    pub forward_source: &'static str,
}

impl Frame {
    /// Head-relative coordinates of a model-space point.
    pub fn local(&self, p: [f64; 3]) -> [f64; 3] {
        let d = sub(p, self.origin);
        [dot(d, self.lat) / self.unit, dot(d, self.up) / self.unit, dot(d, self.fwd) / self.unit]
    }
}

/// Builds the frame of a head, or says which landmark is missing.
pub fn build_frame(input: &HeadInput) -> Result<Frame, String> {
    let lm = |n: &str| input.landmarks.get(n).copied();
    let (Some(el), Some(er)) = (lm("eye.left.centre"), lm("eye.right.centre")) else {
        return Err("the head frame needs the landmarks eye.left.centre and eye.right.centre".into());
    };
    let lat = unit_vec(sub(el, er));
    let origin = [(el[0] + er[0]) / 2.0, (el[1] + er[1]) / 2.0, (el[2] + er[2]) / 2.0];
    let (axis, forward_source) = match (lm("occiput"), lm("stop")) {
        (Some(o), Some(s)) => (sub(s, o), "occiput to stop"),
        _ => match lm("nose.tip") {
            Some(n) => (sub(n, origin), "eyes to nose.tip"),
            None => return Err("the head frame needs occiput and stop, or nose.tip, for the forward axis".into()),
        },
    };
    let fwd = unit_vec(sub(axis, [lat[0] * dot(axis, lat), lat[1] * dot(axis, lat), lat[2] * dot(axis, lat)]));
    let up = unit_vec(cross(fwd, lat));
    let mut frame = Frame { origin, lat, up, fwd, unit: 1.0, unit_source: "", forward_source };
    match input.unit_m {
        Some(u) if u > 1e-9 => {
            frame.unit = u;
            frame.unit_source = "given (the realized skull width)";
        }
        _ => {
            // Lateral extent of the surface at and behind the eye plane.
            let (mut lo, mut hi) = (f64::MAX, f64::MIN);
            for t in &input.triangles {
                for &v in t {
                    let p = input.positions[v as usize];
                    let d = sub(p, origin);
                    if dot(d, fwd) <= 0.0 {
                        lo = lo.min(dot(d, lat));
                        hi = hi.max(dot(d, lat));
                    }
                }
            }
            if hi <= lo {
                return Err("the head surface has no vertex at or behind the eye plane".into());
            }
            frame.unit = hi - lo;
            frame.unit_source = "measured (lateral extent of the surface at and behind the eye plane)";
        }
    }
    Ok(frame)
}

/// One section of the surface by a plane: line segments in the plane's two remaining coordinates.
pub type Segments = Vec<([f64; 2], [f64; 2])>;

/// Slices triangles (in head coordinates) with the plane `coord[axis] = value`. The returned
/// segments are in the other two coordinates in the order `(first, second)` of `others(axis)`.
pub fn slice(local: &[[f64; 3]], triangles: &[[u32; 3]], axis: usize, value: f64) -> Segments {
    let (a, b) = match axis {
        0 => (2, 1),
        1 => (0, 2),
        _ => (0, 1),
    };
    let mut out = Vec::new();
    for t in triangles {
        let p = [local[t[0] as usize], local[t[1] as usize], local[t[2] as usize]];
        let side = [p[0][axis] >= value, p[1][axis] >= value, p[2][axis] >= value];
        if side[0] == side[1] && side[1] == side[2] {
            continue;
        }
        let mut pts: Vec<[f64; 2]> = Vec::with_capacity(2);
        for (i, j) in [(0, 1), (1, 2), (2, 0)] {
            if side[i] != side[j] {
                let (di, dj) = (p[i][axis] - value, p[j][axis] - value);
                let s = di / (di - dj);
                pts.push([p[i][a] + s * (p[j][a] - p[i][a]), p[i][b] + s * (p[j][b] - p[i][b])]);
            }
        }
        if pts.len() == 2 {
            out.push((pts[0], pts[1]));
        }
    }
    out
}

/// The outline of a section as seen from `centre`: for each of [`RAYS`] directions in
/// increasing angle, the farthest crossing of the ray with the section. Directions with no crossing
/// are skipped; the list starts after the largest angular gap, so a section left open (the neck's
/// cut) is a chain from one end to the other.
pub fn outline(segments: &Segments, centre: [f64; 2]) -> Vec<[f64; 2]> {
    let mut hits: Vec<(usize, [f64; 2])> = Vec::new();
    for k in 0..RAYS {
        let th = std::f64::consts::TAU * k as f64 / RAYS as f64;
        let d = [th.cos(), th.sin()];
        let mut best: Option<f64> = None;
        for (p, q) in segments {
            let e = [q[0] - p[0], q[1] - p[1]];
            let den = d[0] * e[1] - d[1] * e[0];
            if den.abs() < 1e-18 {
                continue;
            }
            let w = [p[0] - centre[0], p[1] - centre[1]];
            let t = (w[0] * e[1] - w[1] * e[0]) / den;
            let u = (w[0] * d[1] - w[1] * d[0]) / den;
            if t > 1e-12 && (-1e-9..=1.0 + 1e-9).contains(&u) && best.is_none_or(|b| t > b) {
                best = Some(t);
            }
        }
        if let Some(t) = best {
            hits.push((k, [centre[0] + d[0] * t, centre[1] + d[1] * t]));
        }
    }
    if hits.len() < 3 {
        return hits.into_iter().map(|h| h.1).collect();
    }
    // Rotate to start after the largest gap in ray index.
    let n = hits.len();
    let mut start = 0;
    let mut gap = 0;
    for i in 0..n {
        let next = hits[(i + 1) % n].0;
        let g = (next + RAYS - hits[i].0) % RAYS;
        if g > gap {
            gap = g;
            start = (i + 1) % n;
        }
    }
    (0..n).map(|i| hits[(start + i) % n].1).collect()
}

fn seg_len(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// An ordered polyline with cumulative arc length.
#[derive(Clone, Debug)]
pub struct Curve {
    pub points: Vec<[f64; 2]>,
    pub arc: Vec<f64>,
}

impl Curve {
    pub fn new(points: Vec<[f64; 2]>) -> Curve {
        let mut arc = Vec::with_capacity(points.len());
        let mut s = 0.0;
        for (i, p) in points.iter().enumerate() {
            if i > 0 {
                s += seg_len(points[i - 1], *p);
            }
            arc.push(s);
        }
        Curve { points, arc }
    }
    pub fn length(&self) -> f64 {
        self.arc.last().copied().unwrap_or(0.0)
    }
    /// The point at arc length `s` (clamped).
    pub fn at(&self, s: f64) -> [f64; 2] {
        let n = self.points.len();
        if n == 0 {
            return [0.0; 2];
        }
        let s = s.clamp(0.0, self.length());
        let i = self.arc.partition_point(|&a| a < s).clamp(1, n.saturating_sub(1).max(1));
        if n == 1 {
            return self.points[0];
        }
        let (a, b) = (self.arc[i - 1], self.arc[i]);
        let t = if b > a { (s - a) / (b - a) } else { 0.0 };
        let (p, q) = (self.points[i - 1], self.points[i]);
        [p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])]
    }
    /// Arc length of the curve point nearest to `p`.
    pub fn nearest_arc(&self, p: [f64; 2]) -> f64 {
        let mut best = (f64::MAX, 0.0);
        for i in 1..self.points.len() {
            let (a, b) = (self.points[i - 1], self.points[i]);
            let e = [b[0] - a[0], b[1] - a[1]];
            let l2 = e[0] * e[0] + e[1] * e[1];
            let t = if l2 > 0.0 { (((p[0] - a[0]) * e[0] + (p[1] - a[1]) * e[1]) / l2).clamp(0.0, 1.0) } else { 0.0 };
            let q = [a[0] + t * e[0], a[1] + t * e[1]];
            let d = seg_len(p, q);
            if d < best.0 {
                best = (d, self.arc[i - 1] + t * (self.arc[i] - self.arc[i - 1]));
            }
        }
        best.1
    }
    /// `n` points evenly spaced in arc length.
    pub fn resample(&self, n: usize) -> Vec<[f64; 2]> {
        let l = self.length();
        (0..n).map(|i| self.at(l * i as f64 / (n.max(2) - 1) as f64)).collect()
    }
    /// Points whose arc length lies in `[s0, s1]`, with the interpolated end points.
    pub fn between(&self, s0: f64, s1: f64) -> Vec<[f64; 2]> {
        let (s0, s1) = (s0.min(s1), s0.max(s1));
        let mut v = vec![self.at(s0)];
        for (p, &a) in self.points.iter().zip(&self.arc) {
            if a > s0 && a < s1 {
                v.push(*p);
            }
        }
        v.push(self.at(s1));
        v
    }
}

/// How far the point at arc length `s` lies on the inner side of the chord between the points at
/// `s - w` and `s + w` (positive: the surface dips inward there; negative: it bulges outward).
/// `inner` is +1 when the interior is on the left of the direction of travel, -1 when on the right.
/// `None` when the window leaves the curve.
pub fn concavity_at(curve: &Curve, s: f64, w: f64, inner: f64) -> Option<f64> {
    if s - w < -1e-12 || s + w > curve.length() + 1e-12 || w <= 0.0 {
        return None;
    }
    let (a, b, p) = (curve.at(s - w), curve.at(s + w), curve.at(s));
    let e = [b[0] - a[0], b[1] - a[1]];
    let l = (e[0] * e[0] + e[1] * e[1]).sqrt();
    if l < 1e-12 {
        return None;
    }
    let left = [-e[1] / l, e[0] / l];
    Some(inner * ((p[0] - a[0]) * left[0] + (p[1] - a[1]) * left[1]))
}

/// +1 when the outline runs counter-clockwise about `centre` (interior on the left).
fn orientation(points: &[[f64; 2]], centre: [f64; 2]) -> f64 {
    let mut a = 0.0;
    for w in points.windows(2) {
        a += (w[0][0] - centre[0]) * (w[1][1] - centre[1]) - (w[0][1] - centre[1]) * (w[1][0] - centre[0]);
    }
    if a >= 0.0 {
        1.0
    } else {
        -1.0
    }
}

// ------------------------------------------------------------------ fits

/// Solves the dense system `m x = b` (Gaussian elimination, partial pivoting); `None` if singular.
fn solve(mut m: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for c in 0..n {
        let p = (c..n).max_by(|&i, &j| m[i][c].abs().total_cmp(&m[j][c].abs()))?;
        if m[p][c].abs() < 1e-14 {
            return None;
        }
        m.swap(c, p);
        b.swap(c, p);
        for r in c + 1..n {
            let f = m[r][c] / m[c][c];
            let pivot: Vec<f64> = m[c][c..n].to_vec();
            for (x, p) in m[r][c..n].iter_mut().zip(pivot) {
                *x -= f * p;
            }
            b[r] -= f * b[c];
        }
    }
    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let s: f64 = (r + 1..n).map(|k| m[r][k] * x[k]).sum();
        x[r] = (b[r] - s) / m[r][r];
    }
    Some(x)
}

/// Linear least squares `min |A x - y|` through the normal equations.
fn least_squares(rows: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let n = rows.first()?.len();
    let mut ata = vec![vec![0.0; n]; n];
    let mut aty = vec![0.0; n];
    for (r, &v) in rows.iter().zip(y) {
        for i in 0..n {
            aty[i] += r[i] * v;
            for j in 0..n {
                ata[i][j] += r[i] * r[j];
            }
        }
    }
    solve(ata, aty)
}

/// A sphere fitted to points: centre, radius, and the residual `|p - c| - r`.
#[derive(Clone, Debug)]
pub struct SphereFit {
    pub centre: [f64; 3],
    pub radius: f64,
    pub rms: f64,
    pub max_abs: f64,
}

/// Algebraic sphere fit (`x^2 + y^2 + z^2 = 2 a x + 2 b y + 2 c z + d`), then the geometric residual.
pub fn fit_sphere(points: &[[f64; 3]]) -> Option<SphereFit> {
    if points.len() < 4 {
        return None;
    }
    let rows: Vec<Vec<f64>> = points.iter().map(|p| vec![2.0 * p[0], 2.0 * p[1], 2.0 * p[2], 1.0]).collect();
    let y: Vec<f64> = points.iter().map(|p| dot(*p, *p)).collect();
    let s = least_squares(&rows, &y)?;
    let c = [s[0], s[1], s[2]];
    let r2 = s[3] + dot(c, c);
    if r2 <= 0.0 {
        return None;
    }
    let r = r2.sqrt();
    let res: Vec<f64> = points.iter().map(|p| norm(sub(*p, c)) - r).collect();
    let rms = (res.iter().map(|v| v * v).sum::<f64>() / res.len() as f64).sqrt();
    Some(SphereFit { centre: c, radius: r, rms, max_abs: res.iter().fold(0.0, |m, v| m.max(v.abs())) })
}

/// An axis-aligned ellipsoid fitted to points.
#[derive(Clone, Debug)]
pub struct EllipsoidFit {
    pub centre: [f64; 3],
    /// Semi-axes along the three coordinate axes.
    pub axes: [f64; 3],
    /// RMS of `rho - 1`, `rho` the normalised radius of a point.
    pub rms_rel: f64,
    pub max_rel: f64,
}

/// Algebraic fit of `A x^2 + B y^2 + C z^2 + D x + E y + F z = 1`, then the normalised residual.
pub fn fit_ellipsoid(points: &[[f64; 3]]) -> Option<EllipsoidFit> {
    if points.len() < 6 {
        return None;
    }
    let rows: Vec<Vec<f64>> = points.iter().map(|p| vec![p[0] * p[0], p[1] * p[1], p[2] * p[2], p[0], p[1], p[2]]).collect();
    let s = least_squares(&rows, &vec![1.0; points.len()])?;
    let (a, b, c) = (s[0], s[1], s[2]);
    if a <= 0.0 || b <= 0.0 || c <= 0.0 {
        return None;
    }
    let centre = [-s[3] / (2.0 * a), -s[4] / (2.0 * b), -s[5] / (2.0 * c)];
    let k = 1.0 + s[3] * s[3] / (4.0 * a) + s[4] * s[4] / (4.0 * b) + s[5] * s[5] / (4.0 * c);
    if k <= 0.0 {
        return None;
    }
    let axes = [(k / a).sqrt(), (k / b).sqrt(), (k / c).sqrt()];
    let rel: Vec<f64> = points
        .iter()
        .map(|p| {
            let d = sub(*p, centre);
            ((d[0] / axes[0]).powi(2) + (d[1] / axes[1]).powi(2) + (d[2] / axes[2]).powi(2)).sqrt() - 1.0
        })
        .collect();
    let rms_rel = (rel.iter().map(|v| v * v).sum::<f64>() / rel.len() as f64).sqrt();
    Some(EllipsoidFit { centre, axes, rms_rel, max_rel: rel.iter().fold(0.0, |m, v| m.max(v.abs())) })
}

// ------------------------------------------------------------------ concavity of regions

/// Area-weighted vertex normals of a triangle mesh in head coordinates, oriented away from `centre`
/// (zero for vertices no triangle uses).
pub fn vertex_normals(local: &[[f64; 3]], triangles: &[[u32; 3]], centre: [f64; 3]) -> Vec<[f64; 3]> {
    let mut n = vec![[0.0f64; 3]; local.len()];
    for t in triangles {
        let (a, b, c) = (local[t[0] as usize], local[t[1] as usize], local[t[2] as usize]);
        let f = cross(sub(b, a), sub(c, a));
        for &v in t {
            for k in 0..3 {
                n[v as usize][k] += f[k];
            }
        }
    }
    let mut outward = 0.0;
    for (v, nv) in n.iter().enumerate() {
        if norm(*nv) > 0.0 {
            outward += dot(*nv, sub(local[v], centre)) / norm(*nv);
        }
    }
    let sign = if outward < 0.0 { -1.0 } else { 1.0 };
    n.iter()
        .map(|v| {
            let l = norm(*v);
            if l > 1e-300 {
                [sign * v[0] / l, sign * v[1] / l, sign * v[2] / l]
            } else {
                [0.0; 3]
            }
        })
        .collect()
}

/// For each vertex in `ids`: how far the surface there lies inside the mean of its neighbours,
/// along the vertex normal. The neighbours are the surface vertices within `radius` whose normal
/// is within 60 degrees of its own (the same sheet: not the far side of a lid or a lip). Positive is
/// concave: the vertex sits in a dip with its neighbours outside it; a convex surface gives about
/// `-radius^2 / (4 R)` for a sphere of radius R. `None` where fewer than four neighbours exist.
pub fn neighbour_depths(local: &[[f64; 3]], normals: &[[f64; 3]], surface: &[u32], ids: &[u32], radius: f64) -> Vec<Option<f64>> {
    let cell = |p: [f64; 3]| [(p[0] / radius).floor() as i64, (p[1] / radius).floor() as i64, (p[2] / radius).floor() as i64];
    let mut grid: BTreeMap<[i64; 3], Vec<u32>> = BTreeMap::new();
    for &v in surface {
        grid.entry(cell(local[v as usize])).or_default().push(v);
    }
    ids.iter()
        .map(|&v| {
            let p = local[v as usize];
            let c = cell(p);
            let (mut sum, mut n) = ([0.0f64; 3], 0usize);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for &u in grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]).map_or(&[][..], |v| v.as_slice()) {
                            let q = local[u as usize];
                            if u != v && norm(sub(q, p)) <= radius && dot(normals[u as usize], normals[v as usize]) >= 0.5 {
                                for k in 0..3 {
                                    sum[k] += q[k];
                                }
                                n += 1;
                            }
                        }
                    }
                }
            }
            (n >= 4).then(|| {
                let m = [sum[0] / n as f64, sum[1] / n as f64, sum[2] / n as f64];
                dot(normals[v as usize], sub(m, p))
            })
        })
        .collect()
}

// ------------------------------------------------------------------ the measures

/// Options of [`measure`].
#[derive(Clone, Copy, Debug)]
pub struct MeasureOptions {
    /// Half-width of the concavity window, in head widths.
    pub window: f64,
}

impl Default for MeasureOptions {
    fn default() -> Self {
        MeasureOptions { window: DEFAULT_WINDOW }
    }
}

/// The curves of a head, kept for plotting beside the JSON.
#[derive(Clone, Debug, Default)]
pub struct Curves {
    /// Side profile, nape to throat, `(fwd, up)`.
    pub profile: Vec<[f64; 2]>,
    /// Named stations on the profile, `(name, (fwd, up))`.
    pub stations: Vec<(String, [f64; 2])>,
    /// Front outline: `(up, full width)` by height, low to high.
    pub front: Vec<[f64; 2]>,
    /// Front stations `(name, up, width)`.
    pub front_stations: Vec<(String, f64, f64)>,
    /// Section through the eyes, `(lat, up)`.
    pub eye_section: Vec<[f64; 2]>,
    pub landmarks: Vec<(String, [f64; 3])>,
}

/// Everything [`measure`] finds.
#[derive(Clone, Debug)]
pub struct HeadMeasures {
    pub json: Value,
    pub curves: Curves,
    pub frame: Frame,
    /// The head surface in head coordinates (the measures' own frame).
    pub local: Vec<[f64; 3]>,
}

/// Measures a head. Measures whose landmarks are missing are `null`, listed under `missing`.
pub fn measure(input: &HeadInput, opts: &MeasureOptions) -> Result<HeadMeasures, String> {
    if input.triangles.is_empty() {
        return Err("the head has no surface triangles".into());
    }
    let frame = build_frame(input)?;
    let local: Vec<[f64; 3]> = input.positions.iter().map(|p| frame.local(*p)).collect();
    // Leave out the neck: triangles wholly in the neck zone, and those wholly below the jaw's
    // underside (the lowest of chin and throat, less a little), where a neck tube would be seen from inside.
    let floor = ["chin", "throat"]
        .iter()
        .filter_map(|n| input.landmarks.get(*n).map(|p| frame.local(*p)[1]))
        .fold(None, |m: Option<f64>, y| Some(m.map_or(y, |m| m.min(y))))
        .map(|y| y - 0.02);
    let kept: Vec<[u32; 3]> = input
        .triangles
        .iter()
        .filter(|t| !t.iter().all(|v| input.neck.contains(v)))
        .filter(|t| floor.is_none_or(|f| !t.iter().all(|&v| local[v as usize][1] < f)))
        .copied()
        .collect();
    let triangles: &[[u32; 3]] = if kept.len() >= 8 { &kept } else { &input.triangles };
    let lm: BTreeMap<&str, [f64; 3]> = input.landmarks.iter().map(|(k, v)| (k.as_str(), frame.local(*v))).collect();
    let mut missing: Vec<String> = Vec::new();
    fn need(lm: &BTreeMap<&str, [f64; 3]>, missing: &mut Vec<String>, names: &[&str], what: &str) -> bool {
        let absent: Vec<&str> = names.iter().copied().filter(|n| !lm.contains_key(n)).collect();
        if !absent.is_empty() {
            missing.push(format!("{what}: {}", absent.join(", ")));
        }
        absent.is_empty()
    }

    // Cranium and its fits.
    let used: std::collections::BTreeSet<u32> = triangles.iter().flatten().copied().collect();
    let (cranium, cranium_rule): (Vec<[f64; 3]>, &str) = match &input.cranium {
        Some(ids) if ids.len() >= 12 => (ids.iter().map(|&v| local[v as usize]).collect(), "vertices of the crown, occiput, forehead and temple groups"),
        _ => (
            used.iter().map(|&v| local[v as usize]).filter(|p| p[2] <= 0.0 && p[1] >= -0.35).collect(),
            "vertices of the surface at or behind the eye plane and no lower than 0.35 head widths below the eyes",
        ),
    };
    let sphere = fit_sphere(&cranium);
    let ellipsoid = fit_ellipsoid(&cranium);
    let centre3 = sphere.as_ref().map_or([0.0, 0.0, -0.3], |s| s.centre);

    // Side profile: the midline section, read from the cranium's centre.
    let mid = slice(&local, triangles, 0, 0.0);
    let mid_centre = [centre3[2], centre3[1]];
    let ring = outline(&mid, mid_centre);
    let inner_ccw = orientation(&ring, mid_centre);
    // The ring runs counter-clockwise in (fwd, up): throat, chin, nose, stop, crown, nape. Reverse
    // it so the profile reads nape, crown, forehead, stop, bridge, nose, lips, chin, throat.
    let mut pts = ring;
    pts.reverse();
    let inner = -inner_ccw; // after the reversal the interior is on the other side
    let curve = Curve::new(pts);
    let w = opts.window;
    let mut profile = json!({ "note": "midline section of the head surface; points are (fwd, up) in head widths, nape to throat; forward is to the nose" });
    let mut stations: Vec<(String, [f64; 2])> = Vec::new();
    let mut arc_of: BTreeMap<&str, f64> = BTreeMap::new();
    if curve.points.len() >= 8 {
        let l = curve.length();
        let on_curve = |name: &str| -> Option<(f64, [f64; 2])> {
            let p = lm.get(name)?;
            // The curve point in the direction of the landmark from the section's centre.
            let dir = [p[2] - mid_centre[0], p[1] - mid_centre[1]];
            let far = [mid_centre[0] + dir[0] * 4.0, mid_centre[1] + dir[1] * 4.0];
            // Of the crossings, the one nearest the landmark: a ray nearly along a long flat bridge
            // crosses the profile again far beyond it, at the nose.
            let mut best: Option<(f64, f64)> = None;
            for i in 1..curve.points.len() {
                let (a, b) = (curve.points[i - 1], curve.points[i]);
                if let Some((_, u)) = ray_segment(mid_centre, far, a, b) {
                    let q = [a[0] + u * (b[0] - a[0]), a[1] + u * (b[1] - a[1])];
                    let d = seg_len(q, [p[2], p[1]]);
                    if best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, curve.arc[i - 1] + u * (curve.arc[i] - curve.arc[i - 1])));
                    }
                }
            }
            // A landmark on the profile (within 0.03 head widths of it) takes its nearest point; one
            // off it the ray's crossing nearest it, else the nearest point.
            let near = curve.nearest_arc([p[2], p[1]]);
            let on = seg_len(curve.at(near), [p[2], p[1]]) < 0.03;
            let s = if on { near } else { best.map_or(near, |b| b.1) };
            Some((s, curve.at(s)))
        };
        for name in ["occiput", "crown", "stop", "nose.top", "nose.tip", "lip.front", "chin", "throat"] {
            if let Some((s, p)) = on_curve(name) {
                arc_of.insert(name, s);
                stations.push((name.to_string(), p));
            } else {
                missing.push(format!("profile station {name}"));
            }
        }
        let mut station_json = serde_json::Map::new();
        for (name, p) in &stations {
            station_json.insert(name.clone(), json!({ "fwd": r4(p[0]), "up": r4(p[1]), "arc": r4(arc_of[name.as_str()]) }));
        }
        // Derived stations on the forehead and the bridge.
        if let (Some(&c), Some(&s)) = (arc_of.get("crown"), arc_of.get("stop")) {
            let p = curve.at((c + s) / 2.0);
            stations.push(("forehead".into(), p));
            station_json.insert(
                "forehead".into(),
                json!({ "fwd": r4(p[0]), "up": r4(p[1]), "arc": r4((c + s) / 2.0), "note": "halfway along the profile between crown and stop" }),
            );
        }
        if let (Some(&s), Some(&n)) = (arc_of.get("stop"), arc_of.get("nose.top")) {
            let p = curve.at((s + n) / 2.0);
            stations.push(("bridge".into(), p));
            station_json.insert(
                "bridge".into(),
                json!({ "fwd": r4(p[0]), "up": r4(p[1]), "arc": r4((s + n) / 2.0), "note": "halfway along the profile between stop and nose.top" }),
            );
        }
        // Concavity: at the stop, and the deepest on the way from the crown to the nose top.
        let mut conc = serde_json::Map::new();
        conc.insert("window".into(), json!(w));
        conc.insert(
            "definition".into(),
            json!("distance of the surface below the chord between the profile points `window` head widths of arc either side of it; positive is concave"),
        );
        if let Some(&s) = arc_of.get("stop") {
            let at = concavity_at(&curve, s, w, inner);
            // The deepest dip within a window either side of the landmark.
            let mut best: Option<(f64, f64)> = None;
            let steps = 40;
            for k in 0..=steps {
                let sk = s - w + 2.0 * w * k as f64 / steps as f64;
                if let Some(d) = concavity_at(&curve, sk, w, inner) {
                    if best.is_none_or(|(bd, _)| d > bd) {
                        best = Some((d, sk));
                    }
                }
            }
            conc.insert(
                "stop".into(),
                json!({ "at_landmark": at.map(r4), "deepest_near_landmark": best.map(|b| r4(b.0)), "deepest_at_arc": best.map(|b| r4(b.1)),
                         "deepest_at": best.map(|b| { let p = curve.at(b.1); json!({"fwd": r4(p[0]), "up": r4(p[1])}) }) }),
            );
        } else {
            conc.insert("stop".into(), Value::Null);
        }
        if let (Some(&c), Some(&n)) = (arc_of.get("crown"), arc_of.get("nose.top")) {
            let mut best: Option<(f64, f64)> = None;
            let mut sk = c.min(n) + w;
            while sk <= c.max(n) - w {
                if let Some(d) = concavity_at(&curve, sk, w, inner) {
                    if best.is_none_or(|(bd, _)| d > bd) {
                        best = Some((d, sk));
                    }
                }
                sk += w / 8.0;
            }
            conc.insert(
                "deepest_crown_to_nose".into(),
                json!(best.map(|b| json!({ "depth": r4(b.0), "arc": r4(b.1), "fwd": r4(curve.at(b.1)[0]), "up": r4(curve.at(b.1)[1]) }))),
            );
        }
        profile["stations"] = Value::Object(station_json);
        profile["concavity"] = Value::Object(conc);
        profile["arc_length"] = json!(r4(l));
        // The angle between the forehead and the bridge at the stop.
        if let Some(&s) = arc_of.get("stop") {
            if s - w >= 0.0 && s + w <= l {
                let (a, b, c) = (curve.at(s - w), curve.at(s), curve.at(s + w));
                let d1 = [b[0] - a[0], b[1] - a[1]];
                let d2 = [c[0] - b[0], c[1] - b[1]];
                let turn = (d1[0] * d2[1] - d1[1] * d2[0]).atan2(d1[0] * d2[0] + d1[1] * d2[1]).to_degrees();
                // Signed so that a concave break is positive.
                profile["stop_angle_deg"] = json!(r4(-turn * inner));
                profile["stop_angle_note"] =
                    json!("turn of the profile's direction across the stop (chords of one window either side); positive when the break is concave");
            }
        }
        // Muzzle projection beyond the brow.
        if let (Some(&c), Some(&s), Some(nose)) = (arc_of.get("crown"), arc_of.get("stop"), lm.get("nose.tip")) {
            let brow = curve.between(c, s).iter().fold(f64::MIN, |m, p| m.max(p[0]));
            profile["muzzle_projection_beyond_brow"] = json!({ "value": r4(nose[2] - brow), "brow_fwd": r4(brow),
                "definition": "nose.tip forward of the foremost point of the profile between the crown and the stop, head widths" });
        }
        profile["points"] = json!(curve.resample(OUTLINE_SAMPLES).iter().map(|p| [r4(p[0]), r4(p[1])]).collect::<Vec<_>>());
    } else {
        profile["points"] = json!([]);
        missing.push("the midline section has too few points".into());
    }

    // Front outline: the width of the surface by height.
    let (mut y_lo, mut y_hi) = (f64::MAX, f64::MIN);
    for &v in &used {
        y_lo = y_lo.min(local[v as usize][1]);
        y_hi = y_hi.max(local[v as usize][1]);
    }
    let width_at = |y: f64| -> Option<f64> {
        let seg = slice(&local, triangles, 1, y);
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for (a, b) in &seg {
            for p in [a, b] {
                lo = lo.min(p[0]);
                hi = hi.max(p[0]);
            }
        }
        (hi > lo).then_some(hi - lo)
    };
    let mut front: Vec<[f64; 2]> = Vec::new();
    for k in 0..FRONT_SAMPLES {
        let y = y_lo + (y_hi - y_lo) * (k as f64 + 0.5) / FRONT_SAMPLES as f64;
        if let Some(wd) = width_at(y) {
            front.push([y, wd]);
        }
    }
    let mut front_stations: Vec<(String, f64, f64)> = Vec::new();
    let mut front_json = serde_json::Map::new();
    let height_of = |names: &[&str]| -> Option<f64> {
        let ys: Vec<f64> = names.iter().filter_map(|n| lm.get(n).map(|p| p[1])).collect();
        (!ys.is_empty()).then(|| ys.iter().sum::<f64>() / ys.len() as f64)
    };
    let mut station = |name: &str, y: Option<f64>, how: &str, out: &mut Vec<(String, f64, f64)>| match y.and_then(|y| width_at(y).map(|wd| (y, wd))) {
        Some((y, wd)) => {
            front_json.insert(name.to_string(), json!({ "up": r4(y), "width": r4(wd), "at": how }));
            out.push((name.to_string(), y, wd));
        }
        None => {
            front_json.insert(name.to_string(), Value::Null);
            missing.push(format!("front station {name}: {how}"));
        }
    };
    let crown_y = match (lm.get("crown"), height_of(&["eye.left.centre", "eye.right.centre"])) {
        (Some(c), Some(e)) => Some(e + 0.8 * (c[1] - e)),
        _ => None,
    };
    station("crown", crown_y, "80% of the way from the eye centres to the crown landmark", &mut front_stations);
    station("temple", height_of(&["brow.left.outer", "brow.right.outer"]), "height of brow.*.outer", &mut front_stations);
    station("eye", height_of(&["eye.left.centre", "eye.right.centre"]), "height of the eye centres", &mut front_stations);
    station("cheek", height_of(&["cheek.left.peak", "cheek.right.peak"]), "height of cheek.*.peak", &mut front_stations);
    station("jaw", height_of(&["jaw.angle.left", "jaw.angle.right"]), "height of jaw.angle.*", &mut front_stations);
    let width_of = |n: &str| front_stations.iter().find(|s| s.0 == n).map(|s| s.2);
    let cheek_over_temple = match (width_of("cheek"), width_of("temple")) {
        (Some(c), Some(t)) if t > 1e-9 => Some(c / t),
        _ => None,
    };

    // The muzzle's transverse section and the orbit, from the section through the eyes.
    let mut ratios = serde_json::Map::new();
    let eye_spacing = match (lm.get("eye.left.centre"), lm.get("eye.right.centre")) {
        (Some(l), Some(r)) => Some(norm(sub(*l, *r))),
        _ => None,
    };
    let mut sections = serde_json::Map::new();
    let muzzle_z = {
        let ok = need(&lm, &mut missing, &["nose.tip"], "muzzle section");
        let root = lm.get("muzzle.root").or_else(|| lm.get("stop"));
        match (ok, root, lm.get("nose.tip")) {
            (true, Some(r), Some(n)) => Some(n[2] - 0.25 * (n[2] - r[2])),
            _ => None,
        }
    };
    let muzzle_width = muzzle_z.and_then(|z| {
        let seg = slice(&local, triangles, 2, z);
        let (mut lo, mut hi, mut ylo, mut yhi) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for (a, b) in &seg {
            for p in [a, b] {
                lo = lo.min(p[0]);
                hi = hi.max(p[0]);
                ylo = ylo.min(p[1]);
                yhi = yhi.max(p[1]);
            }
        }
        (hi > lo).then_some((z, hi - lo, ylo, yhi))
    });
    sections.insert(
        "muzzle".into(),
        match muzzle_width {
            Some((z, wd, ylo, yhi)) => json!({ "fwd": r4(z), "width": r4(wd), "up_range": [r4(ylo), r4(yhi)],
                "at": "a quarter of the way back from nose.tip to muzzle.root (else stop): the muzzle in front of the cheeks" }),
            None => Value::Null,
        },
    );
    ratios.insert(
        "muzzle_width_over_eye_spacing".into(),
        json!(match (muzzle_width, eye_spacing) {
            (Some((_, wd, _, _)), Some(e)) if e > 1e-9 => Some(r4(wd / e)),
            _ => None,
        }),
    );
    ratios.insert("cheek_width_over_temple_width".into(), json!(cheek_over_temple.map(r4)));
    ratios.insert("eye_spacing".into(), json!(eye_spacing.map(r4)));

    // The section through the eyes, for the plot.
    let eye_ring = outline(&slice(&local, triangles, 2, 0.0), [0.0, centre3[1]]);
    sections.insert("eyes".into(), json!({ "note": "transverse section at the eye plane, plotted in `head-curves.png`" }));

    // Concavity of the named regions: each vertex against the mean of its neighbours.
    let surface_ids: Vec<u32> = used.iter().copied().collect();
    let normals = vertex_normals(&local, triangles, centre3);
    let mut regions = serde_json::Map::new();
    for (name, ids) in &input.groups {
        let ids: Vec<u32> = ids.iter().copied().filter(|v| used.contains(v)).collect();
        if ids.len() < 6 {
            continue;
        }
        let depths = neighbour_depths(&local, &normals, &surface_ids, &ids, opts.window);
        let vals: Vec<(u32, f64)> = ids.iter().zip(&depths).filter_map(|(v, d)| d.map(|d| (*v, d))).collect();
        if vals.is_empty() {
            continue;
        }
        let n = vals.len() as f64;
        let deepest = vals.iter().max_by(|a, b| a.1.total_cmp(&b.1)).copied().unwrap_or(vals[0]);
        let bulge = vals.iter().min_by(|a, b| a.1.total_cmp(&b.1)).copied().unwrap_or(vals[0]);
        let c = ids.iter().fold([0.0; 3], |c, &v| {
            let p = local[v as usize];
            [c[0] + p[0] / ids.len() as f64, c[1] + p[1] / ids.len() as f64, c[2] + p[2] / ids.len() as f64]
        });
        regions.insert(
            name.clone(),
            json!({
                "vertices": ids.len(), "centroid": c.map(r4), "mean_depth": r4(vals.iter().map(|v| v.1).sum::<f64>() / n),
                "max_depth": r4(deepest.1), "max_depth_at": local[deepest.0 as usize].map(r4),
                "max_bulge": r4(-bulge.1), "max_bulge_at": local[bulge.0 as usize].map(r4),
            }),
        );
    }
    if regions.is_empty() {
        missing.push("concavity of regions: the mesh has no named regions (cage groups) on the head".into());
    }
    let headline =
        |names: &[&str]| -> Value { Value::Object(names.iter().map(|n| ((*n).to_string(), regions.get(*n).cloned().unwrap_or(Value::Null))).collect()) };
    let concavity = json!({
        "definition": "for each vertex of a named region (a head cage group on the final mesh, weight 0.5 or more): how far it lies inside the mean of the surface vertices within `radius` head widths whose normals are within 60 degrees of its own, along its normal. Positive is concave (a dip with its neighbours around it); a convex surface is slightly negative. `max_depth` is the deepest vertex of the region, `mean_depth` the region's average, `max_bulge` the most convex vertex.",
        "radius": opts.window,
        "headline": headline(&["stop", "under_orbit.left", "under_orbit.right", "nasolabial.left", "brow.left", "cheek.left", "temple.left", "bridge", "forehead"]),
        "regions": Value::Object(regions.clone()),
    });

    let profile_measures = profile::profile_measures(&profile::ProfileInput {
        local: &local,
        triangles: &input.triangles,
        neck: &input.neck,
        lm: &lm,
        curve: &curve,
        arc_of: &arc_of,
        eye_radius: input.eye_radius_m.map(|r| r / frame.unit),
        stop_angle: profile["stop_angle_deg"].as_f64(),
        inner,
        window: w,
    });
    let ears_json = ears::ear_measures(&local, &input.ears, triangles, &lm);
    let neck_json = ears::neck_width(&local, &input.triangles, &input.neck);
    let cranium_json = json!({
        "vertices": cranium.len(), "selected_by": cranium_rule,
        "sphere": sphere.as_ref().map(|s| json!({ "centre": s.centre.map(r4), "radius": r4(s.radius), "rms": r6(s.rms), "rms_over_radius": r6(s.rms / s.radius), "max_abs": r4(s.max_abs) })),
        "ellipsoid": ellipsoid.as_ref().map(|e| json!({ "centre": e.centre.map(r4), "semi_axes_lat_up_fwd": e.axes.map(r4), "rms_rel": r6(e.rms_rel), "max_rel": r4(e.max_rel) })),
        "roundness_note": "rms_over_radius of the sphere fit is 0 for a perfectly round cranium; the ellipsoid's rms_rel is the same for the best axis-aligned ellipsoid; axes ratios say how far it is from a sphere",
    });
    let mut landmarks_used = serde_json::Map::new();
    let mut lm_list: Vec<(String, [f64; 3])> = Vec::new();
    for (k, v) in &lm {
        landmarks_used.insert((*k).to_string(), json!(v.map(r4)));
        lm_list.push(((*k).to_string(), *v));
    }
    let json = json!({
        "schema": SCHEMA,
        "unit": { "metres": r6(frame.unit), "source": frame.unit_source, "name": "head width" },
        "frame": { "origin": frame.origin.map(r6), "lat": frame.lat.map(r6), "up": frame.up.map(r6), "fwd": frame.fwd.map(r6),
                    "forward_from": frame.forward_source,
                    "note": "head-relative coordinates are (lat, up, fwd): lat +X the creature's left, up above the eye line, fwd towards the nose, origin midway between the eye centres, all in head widths" },
        "surface": { "triangles": triangles.len(), "vertices": used.len() },
        "profile": profile,
        "profile_measures": profile_measures,
        "ear_measures": ears_json,
        "neck_measures": { "neck_width_over_head_width": neck_json },
        "front_outline": { "note": "full width of the surface (both sides) at a height; the sampled curve is `curve` as [up, width]", "stations": front_json,
                            "curve": front.iter().map(|p| [r4(p[0]), r4(p[1])]).collect::<Vec<_>>() },
        "sections": sections,
        "ratios": ratios,
        "concavity": concavity,
        "cranium": cranium_json,
        "landmarks": landmarks_used,
        "missing": missing,
    });
    Ok(HeadMeasures {
        json,
        curves: Curves { profile: curve.points.clone(), stations, front, front_stations, eye_section: eye_ring, landmarks: lm_list },
        frame,
        local,
    })
}

/// Intersection of the ray `a -> b` (parametrised 0..1 in `t`) with the segment `p -> q`.
fn ray_segment(a: [f64; 2], b: [f64; 2], p: [f64; 2], q: [f64; 2]) -> Option<(f64, f64)> {
    let d = [b[0] - a[0], b[1] - a[1]];
    let e = [q[0] - p[0], q[1] - p[1]];
    let den = d[0] * e[1] - d[1] * e[0];
    if den.abs() < 1e-18 {
        return None;
    }
    let w = [p[0] - a[0], p[1] - a[1]];
    let t = (w[0] * e[1] - w[1] * e[0]) / den;
    let u = (w[0] * d[1] - w[1] * d[0]) / den;
    (t > 0.0 && (0.0..=1.0).contains(&u)).then_some((t, u))
}
