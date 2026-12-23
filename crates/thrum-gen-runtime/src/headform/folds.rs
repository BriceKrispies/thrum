//! Continuity of a head surface: edges across which the surface normal changes abruptly, and
//! triangle pairs that cross each other, reported per part.
//!
//! A **fold edge** is an interior edge of the head's triangle mesh whose two faces meet at a dihedral
//! angle (the angle between their normals) above a threshold and that is not marked as a crease.
//! Edges are found on a welded copy of the mesh (vertices at the same position are one), so a seam
//! the mesh duplicates vertices along does not hide a fold and does not count as a boundary.

use super::{r4, sub};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Normal changes at or above this are reversals: the surface folds back on itself, as the two
/// layers of a lip pocket or the rim of a lid do.
pub const REVERSAL_DEG: f64 = 150.0;

/// A surface to check.
pub struct FoldInput<'a> {
    pub positions: &'a [[f64; 3]],
    pub triangles: &'a [[u32; 3]],
    /// Per vertex of `positions`: index into `parts`.
    pub vertex_part: &'a [u16],
    pub parts: &'a [String],
    /// Vertices that lie on a crease, by index into `positions`; an edge with both ends in the set
    /// is a marked crease and is not a fold.
    pub crease_vertices: &'a BTreeSet<u32>,
}

/// One edge above the threshold.
#[derive(Clone, Debug)]
pub struct FoldEdge {
    pub a: u32,
    pub b: u32,
    pub angle_deg: f64,
    pub part: String,
    pub mid: [f64; 3],
}

/// What [`find_folds`] found.
#[derive(Clone, Debug, Default)]
pub struct FoldReport {
    pub threshold_deg: f64,
    pub edges_checked: usize,
    pub boundary_edges: usize,
    pub non_manifold_edges: usize,
    /// Edges above the threshold that are marked creases.
    pub marked_creases: usize,
    pub checked_by_part: BTreeMap<String, usize>,
    pub flagged: Vec<FoldEdge>,
}

fn normal(p: [[f64; 3]; 3]) -> Option<[f64; 3]> {
    let (u, v) = (sub(p[1], p[0]), sub(p[2], p[0]));
    let n = super::cross(u, v);
    let l = super::norm(n);
    (l > 1e-20).then(|| [n[0] / l, n[1] / l, n[2] / l])
}

/// Finds the fold edges of a surface.
pub fn find_folds(input: &FoldInput, threshold_deg: f64) -> FoldReport {
    let mut weld: Vec<u32> = Vec::with_capacity(input.positions.len());
    let mut seen: BTreeMap<[i64; 3], u32> = BTreeMap::new();
    for (i, p) in input.positions.iter().enumerate() {
        let key = [(p[0] * 1e6).round() as i64, (p[1] * 1e6).round() as i64, (p[2] * 1e6).round() as i64];
        weld.push(*seen.entry(key).or_insert(i as u32));
    }
    let mut edges: BTreeMap<(u32, u32), Vec<u32>> = BTreeMap::new();
    for (t, tri) in input.triangles.iter().enumerate() {
        for (i, j) in [(0, 1), (1, 2), (2, 0)] {
            let (a, b) = (weld[tri[i] as usize], weld[tri[j] as usize]);
            if a != b {
                edges.entry((a.min(b), a.max(b))).or_default().push(t as u32);
            }
        }
    }
    let tri_pts = |t: u32| input.triangles[t as usize].map(|v| input.positions[v as usize]);
    let part_of = |v: u32| input.parts.get(input.vertex_part.get(v as usize).copied().unwrap_or(0) as usize).cloned().unwrap_or_default();
    let mut report = FoldReport { threshold_deg, ..FoldReport::default() };
    let creased: BTreeSet<u32> = input.crease_vertices.iter().map(|&v| weld[v as usize]).collect();
    for ((a, b), tris) in &edges {
        match tris.len() {
            1 => {
                report.boundary_edges += 1;
                continue;
            }
            2 => {}
            _ => {
                report.non_manifold_edges += 1;
                continue;
            }
        }
        let (Some(n0), Some(n1)) = (normal(tri_pts(tris[0])), normal(tri_pts(tris[1]))) else { continue };
        let c = (n0[0] * n1[0] + n0[1] * n1[1] + n0[2] * n1[2]).clamp(-1.0, 1.0);
        let angle = c.acos().to_degrees();
        let part = part_of(input.triangles[tris[0] as usize][0]);
        report.edges_checked += 1;
        *report.checked_by_part.entry(part.clone()).or_default() += 1;
        if angle <= threshold_deg {
            continue;
        }
        if creased.contains(a) && creased.contains(b) {
            report.marked_creases += 1;
            continue;
        }
        let (pa, pb) = (input.positions[*a as usize], input.positions[*b as usize]);
        report.flagged.push(FoldEdge { a: *a, b: *b, angle_deg: angle, part, mid: [(pa[0] + pb[0]) / 2.0, (pa[1] + pb[1]) / 2.0, (pa[2] + pb[2]) / 2.0] });
    }
    report
}

/// Where a point is, for a report: head-relative coordinates and the nearest landmark.
pub struct Locator<'a> {
    /// Model space to head coordinates.
    pub local: &'a dyn Fn([f64; 3]) -> [f64; 3],
    /// Landmarks in head coordinates.
    pub landmarks: &'a [(String, [f64; 3])],
}

impl Locator<'_> {
    fn describe(&self, p: [f64; 3]) -> Value {
        let l = (self.local)(p);
        let nearest = self.landmarks.iter().map(|(n, q)| (n, super::norm(sub(l, *q)))).min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(b.0)));
        json!({ "at": l.map(r4), "nearest_landmark": nearest.map(|n| n.0.clone()), "landmark_distance": nearest.map(|n| r4(n.1)) })
    }
}

/// Fold edges by part: counts, magnitudes, where the worst ones are.
pub fn summarize_folds(report: &FoldReport, loc: &Locator) -> Value {
    let mut by: BTreeMap<&str, Vec<&FoldEdge>> = BTreeMap::new();
    for e in &report.flagged {
        by.entry(e.part.as_str()).or_default().push(e);
    }
    let mut parts: Vec<Value> = by
        .iter()
        .map(|(part, edges)| {
            let mut sorted = edges.clone();
            sorted.sort_by(|a, b| b.angle_deg.total_cmp(&a.angle_deg).then(a.a.cmp(&b.a)).then(a.b.cmp(&b.b)));
            let n = edges.len() as f64;
            let mean = edges.iter().map(|e| e.angle_deg).sum::<f64>() / n;
            let c = edges.iter().fold([0.0; 3], |c, e| [c[0] + e.mid[0] / n, c[1] + e.mid[1] / n, c[2] + e.mid[2] / n]);
            let checked = report.checked_by_part.get(*part).copied().unwrap_or(0);
            let band = |lo: f64, hi: f64| edges.iter().filter(|e| e.angle_deg > lo && e.angle_deg <= hi).count();
            json!({
                "part": part, "flagged": edges.len(), "edges": checked,
                "bands_deg": { "to_60": band(0.0, 60.0), "60_to_90": band(60.0, 90.0), "90_to_150": band(90.0, 150.0), "over_150": band(150.0, 180.0) },
                "reversals": band(REVERSAL_DEG, 180.0),
                "share": r4(edges.len() as f64 / checked.max(1) as f64),
                "max_deg": r4(sorted[0].angle_deg), "mean_deg": r4(mean),
                "centroid": loc.describe(c),
                "worst": sorted.iter().take(3).map(|e| { let mut d = loc.describe(e.mid); d["angle_deg"] = json!(r4(e.angle_deg)); d }).collect::<Vec<_>>(),
            })
        })
        .collect();
    parts.sort_by(|a, b| b["max_deg"].as_f64().partial_cmp(&a["max_deg"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
    json!({
        "threshold_deg": report.threshold_deg,
        "definition": "interior edges of the head's triangle mesh whose two faces meet at a normal angle above the threshold, not marked creases; vertices at one position are welded first",
        "edges_checked": report.edges_checked, "flagged": report.flagged.len(),
        "reversal_deg": REVERSAL_DEG,
        "bands_note": "`reversals` count the flagged edges above `reversal_deg`: the surface doubles back there (the sheets of a mouth pocket, a lid rim), which is construction, not a crease in a face surface; the moderate bands are the abrupt changes of the visible form",
        "marked_creases_skipped": report.marked_creases, "boundary_edges": report.boundary_edges, "non_manifold_edges": report.non_manifold_edges,
        "by_part": parts,
    })
}

/// One place where the surface crosses itself.
#[derive(Clone, Debug)]
pub struct Crossing {
    pub part_a: String,
    pub part_b: String,
    pub point: [f64; 3],
}

/// Places triangle pairs (indices into `triangles`) at the midpoint of their centroids and names the
/// parts of the two triangles.
pub fn locate_crossings(input: &FoldInput, pairs: &[(u32, u32)]) -> Vec<Crossing> {
    let part_of = |t: u32| {
        let v = input.triangles[t as usize][0];
        input.parts.get(input.vertex_part.get(v as usize).copied().unwrap_or(0) as usize).cloned().unwrap_or_default()
    };
    let centroid = |t: u32| {
        let p = input.triangles[t as usize].map(|v| input.positions[v as usize]);
        [(p[0][0] + p[1][0] + p[2][0]) / 3.0, (p[0][1] + p[1][1] + p[2][1]) / 3.0, (p[0][2] + p[1][2] + p[2][2]) / 3.0]
    };
    pairs
        .iter()
        .map(|&(a, b)| {
            let (ca, cb) = (centroid(a), centroid(b));
            let (pa, pb) = (part_of(a), part_of(b));
            let (part_a, part_b) = if pa <= pb { (pa, pb) } else { (pb, pa) };
            Crossing { part_a, part_b, point: [(ca[0] + cb[0]) / 2.0, (ca[1] + cb[1]) / 2.0, (ca[2] + cb[2]) / 2.0] }
        })
        .collect()
}

/// Crossings by pair of parts.
pub fn summarize_crossings(crossings: &[Crossing], loc: &Locator) -> Value {
    let mut by: BTreeMap<(&str, &str), Vec<&Crossing>> = BTreeMap::new();
    for c in crossings {
        by.entry((c.part_a.as_str(), c.part_b.as_str())).or_default().push(c);
    }
    let mut rows: Vec<Value> = by
        .iter()
        .map(|((a, b), list)| {
            let n = list.len() as f64;
            let c = list.iter().fold([0.0; 3], |c, x| [c[0] + x.point[0] / n, c[1] + x.point[1] / n, c[2] + x.point[2] / n]);
            json!({ "parts": [a, b], "pairs": list.len(), "centroid": loc.describe(c) })
        })
        .collect();
    rows.sort_by(|a, b| b["pairs"].as_u64().cmp(&a["pairs"].as_u64()));
    json!({
        "definition": "pairs of triangles of the head's continuous surface that cross each other (triangles that share a vertex position are not tested); each pair is placed at the midpoint of its centroids and named by the semantic parts of its two triangles",
        "pairs": crossings.len(), "by_parts": rows,
    })
}
