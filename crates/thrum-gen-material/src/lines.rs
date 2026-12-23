//! Clean painted lines (lip line, lid rims) laid exactly along the vertices of a fixed-topology
//! face cage, from its named vertex groups.
//!
//! A group's weight is smooth over the mesh (the cage is subdivided), so the weight itself is not
//! a line. The line is the mesh edges whose two ends both carry a high share of the group's
//! strongest weight: a connected chain of real mesh edges. Painting is then a distance to those
//! edges in 3D, which gives a constant width and an even edge instead of anything texel-scale.

use crate::vmath::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use thrum_gen_core::MeshData;

#[derive(Clone, Debug)]
struct Seg {
    a: V3,
    b: V3,
    sa: f32,
    sb: f32,
}

/// A set of line segments along the vertices of one or more vertex groups.
#[derive(Clone, Debug, Default)]
pub(crate) struct LineSet {
    segs: Vec<Seg>,
    /// Per vertex: whether any of the groups has weight there. Lets a caller skip the distance
    /// query for triangles far from the line.
    near: Vec<bool>,
    /// Segment indices by grid cell (cell size `reach`); a segment is listed in every cell within
    /// `reach` of it, so a point looks in its own cell only.
    grid: HashMap<(i32, i32, i32), Vec<u32>>,
    reach: f32,
}

fn cell_of(p: V3, size: f32) -> (i32, i32, i32) {
    ((p[0] / size).floor() as i32, (p[1] / size).floor() as i32, (p[2] / size).floor() as i32)
}

/// Vertices at or above this share of a group's strongest weight lie on its line.
const LINE_SHARE: f32 = 0.5;
/// A candidate is on the ridge when it has at least this share of the strongest weight near it.
const RIDGE_KEEP: f32 = 0.75;

impl LineSet {
    /// The line of the vertex groups `names` on `mesh`, over vertices in one of `zones` (any zone
    /// when `zones` is empty or the mesh has none). `None` when the mesh has none of the groups.
    pub(crate) fn from_groups(mesh: &MeshData, names: &[&str], zones: &[&str], radius: f32, reach: f32) -> Option<LineSet> {
        let n = mesh.positions.len();
        let mut w = vec![0.0f32; n];
        let mut any = false;
        for name in names {
            if let Some(list) = mesh.groups.get(*name) {
                for &(v, x) in list {
                    if (v as usize) < n && x.is_finite() {
                        w[v as usize] = w[v as usize].max(x);
                        any = true;
                    }
                }
            }
        }
        if !any {
            return None;
        }
        let near: Vec<bool> = w.iter().map(|x| *x > 0.0).collect();
        let zone_ok = |v: usize| -> bool {
            if zones.is_empty() || mesh.zones.len() != n {
                return true;
            }
            let z = mesh.zones[v] as usize;
            mesh.zone_names.get(z).is_some_and(|name| zones.contains(&name.as_str()))
        };
        let mx = w.iter().cloned().fold(0.0f32, f32::max);
        if mx <= 0.0 {
            return None;
        }
        let cand: Vec<bool> = (0..n).map(|v| w[v] >= LINE_SHARE * mx && zone_ok(v)).collect();
        // One polyline: of several parallel rows of candidates, only the ridge survives. A vertex stays
        // when no candidate within `radius` carries clearly more weight.
        let ids: Vec<usize> = (0..n).filter(|v| cand[*v]).collect();
        let size = radius.max(1e-5);
        let mut cells: HashMap<(i32, i32, i32), Vec<usize>> = HashMap::new();
        for &v in &ids {
            cells.entry(cell_of(mesh.positions[v], size)).or_default().push(v);
        }
        let mut on = vec![false; n];
        for &v in &ids {
            let (cx, cy, cz) = cell_of(mesh.positions[v], size);
            let mut best = 0.0f32;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for &u in cells.get(&(cx + dx, cy + dy, cz + dz)).into_iter().flatten() {
                            if dist(mesh.positions[u], mesh.positions[v]) <= radius {
                                best = best.max(w[u]);
                            }
                        }
                    }
                }
            }
            on[v] = w[v] >= RIDGE_KEEP * best;
        }
        let mut edges: BTreeSet<(u32, u32)> = BTreeSet::new();
        for tri in mesh.indices.chunks_exact(3) {
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                if a != b && on[a as usize] && on[b as usize] {
                    edges.insert((a.min(b), a.max(b)));
                }
            }
        }
        Some(LineSet::finish(mesh, edges, near, reach))
    }

    /// The seam between two groups (the lip line): the mesh edges whose two faces lie in different
    /// groups, one dominated by `upper` weight and the other by `lower`. With a closed mouth these
    /// are exactly the edges where the lips meet. Only edges whose ends are in one of `zones` count
    /// (any zone when empty or the mesh has none). `None` when the mesh has neither group; a set
    /// with no segments (nothing is painted) when there is no seam.
    pub(crate) fn from_seam(mesh: &MeshData, upper: &str, lower: &str, zones: &[&str], reach: f32) -> Option<LineSet> {
        let n = mesh.positions.len();
        let (gu, gl) = (mesh.groups.get(upper), mesh.groups.get(lower));
        if gu.is_none() && gl.is_none() {
            return None;
        }
        let (mut wu, mut wl) = (vec![0.0f32; n], vec![0.0f32; n]);
        for (list, w) in [(gu, &mut wu), (gl, &mut wl)] {
            for &(v, x) in list.into_iter().flatten() {
                if (v as usize) < n && x.is_finite() {
                    w[v as usize] = x;
                }
            }
        }
        let near: Vec<bool> = (0..n).map(|v| wu[v] > 0.0 || wl[v] > 0.0).collect();
        let zone_ok = |v: u32| -> bool {
            if zones.is_empty() || mesh.zones.len() != n {
                return true;
            }
            mesh.zone_names.get(mesh.zones[v as usize] as usize).is_some_and(|name| zones.contains(&name.as_str()))
        };
        // Per edge: the dominance (+1 upper, -1 lower, 0 neither) of each face that uses it.
        let mut faces: BTreeMap<(u32, u32), Vec<i8>> = BTreeMap::new();
        for tri in mesh.indices.chunks_exact(3) {
            let (u, l) = tri.iter().fold((0.0f32, 0.0f32), |a, &v| (a.0 + wu[v as usize], a.1 + wl[v as usize]));
            let dom = if u.max(l) < 0.05 || (u - l).abs() < 1e-6 {
                0
            } else if u > l {
                1
            } else {
                -1
            };
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                if a != b {
                    faces.entry((a.min(b), a.max(b))).or_default().push(dom);
                }
            }
        }
        let edges: BTreeSet<(u32, u32)> =
            faces.into_iter().filter(|(e, d)| d.len() == 2 && d[0] * d[1] == -1 && zone_ok(e.0) && zone_ok(e.1)).map(|(e, _)| e).collect();
        Some(LineSet::finish(mesh, edges, near, reach))
    }

    /// Segments of `edges` with their share along the run of the line.
    fn finish(mesh: &MeshData, edges: BTreeSet<(u32, u32)>, near: Vec<bool>, reach: f32) -> LineSet {
        let reach = reach.max(1e-5);
        if edges.is_empty() {
            return LineSet { segs: Vec::new(), near, grid: HashMap::new(), reach };
        }
        // Run of the line: from the end farthest from the centroid to the end farthest from that.
        let pts: Vec<V3> = edges.iter().flat_map(|&(a, b)| [mesh.positions[a as usize], mesh.positions[b as usize]]).collect();
        let c = scale3(pts.iter().fold([0.0; 3], |acc, p| add3(acc, *p)), 1.0 / pts.len().max(1) as f32);
        let far = |from: V3| pts.iter().copied().fold((from, -1.0f32), |best, p| if dist(p, from) > best.1 { (p, dist(p, from)) } else { best }).0;
        let a0 = far(c);
        let b0 = far(a0);
        let ab = sub3(b0, a0);
        let l2 = dot(ab, ab).max(1e-12);
        let s_of = |p: V3| clampf(dot(sub3(p, a0), ab) / l2, 0.0, 1.0);
        let segs = edges
            .into_iter()
            .map(|(a, b)| {
                let (pa, pb) = (mesh.positions[a as usize], mesh.positions[b as usize]);
                Seg { a: pa, b: pb, sa: s_of(pa), sb: s_of(pb) }
            })
            .collect();
        let segs: Vec<Seg> = segs;
        let mut grid: HashMap<(i32, i32, i32), Vec<u32>> = HashMap::new();
        for (k, s) in segs.iter().enumerate() {
            let lo = cell_of([s.a[0].min(s.b[0]) - reach, s.a[1].min(s.b[1]) - reach, s.a[2].min(s.b[2]) - reach], reach);
            let hi = cell_of([s.a[0].max(s.b[0]) + reach, s.a[1].max(s.b[1]) + reach, s.a[2].max(s.b[2]) + reach], reach);
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        grid.entry((x, y, z)).or_default().push(k as u32);
                    }
                }
            }
        }
        LineSet { segs, near, grid, reach }
    }

    /// Whether a triangle with these vertices is near the line at all.
    pub(crate) fn near_any(&self, idx: [usize; 3]) -> bool {
        idx.iter().any(|&i| self.near.get(i).copied().unwrap_or(false))
    }

    /// Distance to the nearest segment and the share `0..1` of the run at that point.
    pub(crate) fn nearest(&self, p: V3) -> Option<(f32, f32)> {
        let mut best: Option<(f32, f32)> = None;
        for &k in self.grid.get(&cell_of(p, self.reach))?.iter() {
            let s = &self.segs[k as usize];
            let ab = sub3(s.b, s.a);
            let l2 = dot(ab, ab).max(1e-12);
            let t = clampf(dot(sub3(p, s.a), ab) / l2, 0.0, 1.0);
            let d = dist(p, add3(s.a, scale3(ab, t)));
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, s.sa + (s.sb - s.sa) * t));
            }
        }
        best
    }
}
