//! Assembly and undeclared sharpness of the skin.
//!
//! * **Assembly** (`assembly.*`): `skin_shells`, the connected components of the head's skin
//!   (vertices welded by position, so UV seams do not split it), and `shell_crossings`, crossing
//!   triangle pairs between different shells. One shell and no crossings is an integrated skin;
//!   several shells pushed into each other is a head assembled from placed primitives.
//! * **Undeclared sharpness** (`sharpness.*`): the dihedral angle of every interior skin edge
//!   (neck excluded). An edge is *declared* when both its ends lie on the design's creases
//!   (`EvalInput::crease`: lid rims, lip line, nostril rims, the nose pad's edge); a fold back over
//!   150 degrees is a *reversal* (the sheets of a pocket or a lid's margin), counted apart. Every
//!   other edge is undeclared: their distribution, and the edges over 35 degrees (`flagged`) with
//!   their total length (`undeclared_length_hw`, reported) and connected clusters, worst first, each
//!   with its place and nearest landmark.
//! * **Tangent continuity** (docs/sculptural-anatomy.md 8.4): over the interior edges with neither
//!   end on a declared crease nor adjacent to one, the share whose dihedral is at most 20 degrees
//!   (`continuity.tangent_share`, gated) and the largest (`validity.skin.max_undeclared_fold_deg`,
//!   a validity row: no fold over 35 degrees outside declared seams).

use super::{dot, r4, sub, Ctx, Mark, Row};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_mesh::analysis::Topology;

/// Dihedral above which an undeclared edge is flagged, degrees.
pub const FLAG_DEG: f64 = 35.0;
/// Dihedral within which an edge counts as tangent continuous (sa 8.4), degrees.
pub const TANGENT_DEG: f64 = 20.0;
/// Dihedral above which an edge is a fold back (pocket sheets, lid margins), degrees.
pub const REVERSAL_DEG: f64 = 150.0;

pub(crate) fn assembly(ctx: &Ctx, rows: &mut Vec<Row>, marks: &mut Vec<Mark>) -> Value {
    let input = ctx.input;
    let topo = Topology::new(&input.positions, &input.skin);
    let (comp, n) = topo.components();
    let mut sizes = vec![0usize; n];
    for &c in &comp {
        sizes[c as usize] += 1;
    }
    // Shells: components with at least 1 % of the faces (crumbs are a defect, not a part).
    let min = (input.skin.len() / 100).max(8);
    let shells = sizes.iter().filter(|&&s| s >= min).count();
    let pairs = super::defects::crossings(&input.positions, &input.skin);
    let between: Vec<&(u32, u32)> = pairs.iter().filter(|(a, b)| comp[*a as usize] != comp[*b as usize]).collect();
    // Mark a few places where shells cross, spread along the crossing curve.
    let mut marked: Vec<[f64; 3]> = Vec::new();
    for (a, _) in &between {
        let t = input.skin[*a as usize];
        let c = t.iter().fold([0.0; 3], |m, &v| super::add(m, super::scale(input.positions[v as usize], 1.0 / 3.0)));
        if marked.iter().all(|m| super::norm(sub(*m, c)) > 0.15 * ctx.frame.unit) && marked.len() < 8 {
            marked.push(c);
            marks.push(Mark { kind: "crossing", label: "shells cross".into(), point: c });
        }
    }
    rows.push(Row::new("assembly.skin_shells", Some(shells as f64)));
    rows.push(Row::new("assembly.shell_crossings", Some(between.len() as f64)));
    let mut sorted = sizes.clone();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    json!({
        "definition": "skin_shells: connected components of the skin holding at least 1% of its faces (welded by position); shell_crossings: crossing triangle pairs between different components",
        "skin_shells": shells,
        "components": n,
        "component_faces": sorted,
        "shell_crossings": between.len(),
    })
}

pub(crate) fn undeclared(ctx: &Ctx, rows: &mut Vec<Row>, marks: &mut Vec<Mark>) -> Value {
    let input = ctx.input;
    let topo = Topology::new(&ctx.local, &ctx.skin);
    let crease: BTreeSet<u32> = input.crease.iter().filter_map(|&v| topo.weld.get(v as usize).copied().filter(|w| *w != u32::MAX)).collect();
    let mut hist = [0usize; 6];
    let bins = [5.0, 10.0, 20.0, 35.0, 60.0];
    let mut angles: Vec<f64> = Vec::new();
    let (mut declared, mut reversals) = (0usize, 0usize);
    let mut flagged: Vec<((u32, u32), f64, f64)> = Vec::new();
    for e in topo.edges.keys() {
        let Some(a) = topo.dihedral(*e) else { continue };
        if crease.contains(&e.0) && crease.contains(&e.1) {
            declared += 1;
            continue;
        }
        if a > REVERSAL_DEG {
            reversals += 1;
            continue;
        }
        angles.push(a);
        hist[bins.iter().position(|b| a < *b).unwrap_or(5)] += 1;
        if a > FLAG_DEG {
            let len = super::norm(sub(topo.points[e.0 as usize], topo.points[e.1 as usize]));
            flagged.push((*e, a, len));
        }
    }
    angles.sort_by(f64::total_cmp);
    let pct = |q: f64| (!angles.is_empty()).then(|| angles[((angles.len() - 1) as f64 * q).round() as usize]);
    let total: f64 = flagged.iter().map(|f| f.2).sum::<f64>() + 0.0;
    // Clusters of flagged edges sharing a vertex.
    let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
    fn find(p: &mut BTreeMap<u32, u32>, x: u32) -> u32 {
        let mut r = x;
        while let Some(&q) = p.get(&r) {
            if q == r {
                break;
            }
            r = q;
        }
        r
    }
    for (e, _, _) in &flagged {
        parent.entry(e.0).or_insert(e.0);
        parent.entry(e.1).or_insert(e.1);
        let (a, b) = (find(&mut parent, e.0), find(&mut parent, e.1));
        if a != b {
            parent.insert(a.max(b), a.min(b));
        }
    }
    // Per cluster: worst angle, length, sum of edge midpoints, edge count, worst edge's midpoint.
    type Cluster = (f64, f64, [f64; 3], usize, [f64; 3]);
    let mut clusters: BTreeMap<u32, Cluster> = BTreeMap::new();
    for (e, a, len) in &flagged {
        let r = find(&mut parent, e.0);
        let mid = super::scale(super::add(topo.points[e.0 as usize], topo.points[e.1 as usize]), 0.5);
        let c = clusters.entry(r).or_insert((0.0, 0.0, [0.0; 3], 0, mid));
        if *a > c.0 {
            c.0 = *a;
            c.4 = mid;
        }
        c.1 += len;
        c.2 = super::add(c.2, mid);
        c.3 += 1;
    }
    let mut list: Vec<Cluster> = clusters.into_values().collect();
    list.sort_by(|a, b| (b.1 * b.0).total_cmp(&(a.1 * a.0)));
    let worst: Vec<Value> =
        list.iter().take(8).map(|c| json!({ "max_deg": r4(c.0), "length_hw": r4(c.1), "edges": c.3, "worst_at": ctx.place(c.4) })).collect();
    for c in list.iter().take(6) {
        let near = ctx.nearest_landmark(c.4).map(|n| n.0).unwrap_or_default();
        marks.push(Mark { kind: "sharp", label: format!("{:.0} deg {near}", c.0), point: super::model_point(&ctx.frame, c.4) });
    }
    // Tangent continuity (sa 8.4): edges with neither end on a declared crease nor next to one.
    let mut exempt: BTreeSet<u32> = crease.clone();
    for e in topo.edges.keys() {
        if crease.contains(&e.0) {
            exempt.insert(e.1);
        }
        if crease.contains(&e.1) {
            exempt.insert(e.0);
        }
    }
    let (mut counted, mut smooth, mut fold_max) = (0usize, 0usize, 0.0f64);
    let mut fold_at: Option<(u32, u32)> = None;
    for e in topo.edges.keys() {
        if exempt.contains(&e.0) || exempt.contains(&e.1) {
            continue;
        }
        let Some(a) = topo.dihedral(*e) else { continue };
        counted += 1;
        if a <= TANGENT_DEG {
            smooth += 1;
        }
        if a > fold_max {
            fold_max = a;
            fold_at = Some(*e);
        }
    }
    let share = if counted > 0 { smooth as f64 / counted as f64 } else { 1.0 };
    rows.push(Row::new("continuity.tangent_share", Some(share)));
    rows.push(Row::new("validity.skin.max_undeclared_fold_deg", Some(fold_max)));
    let fold_place = fold_at.map(|e| super::scale(super::add(topo.points[e.0 as usize], topo.points[e.1 as usize]), 0.5));
    if fold_max > 35.0 {
        if let Some(p) = fold_place {
            marks.push(Mark { kind: "sharp", label: format!("fold {fold_max:.0} deg"), point: super::model_point(&ctx.frame, p) });
        }
    }
    rows.push(Row::new("sharpness.undeclared_length_hw", Some(total)));
    rows.push(Row::new("sharpness.undeclared_p99_deg", pct(0.99)));
    let _ = dot;
    json!({
        "definition": "dihedral angles of the skin's interior edges (neck excluded, welded by position); declared = both ends on the design's creases; reversal = over 150 degrees (pocket sheets, lid margins); every other edge is undeclared. flagged = undeclared over 35 degrees; clusters = flagged edges sharing vertices, ordered by length times angle",
        "tangent_continuity": {
            "definition": "sa 8.4: interior skin edges (neck excluded) with neither end on a declared crease nor adjacent to one; share with dihedral at most 20 degrees, and the largest",
            "edges": counted, "share_within_20_deg": super::r4(share), "max_deg": super::r4(fold_max),
            "max_at": fold_place.map(|p| ctx.place(p)),
        },
        "edges_declared": declared,
        "edges_reversal": reversals,
        "edges_undeclared": angles.len(),
        "undeclared_histogram_deg": { "bins": ["0-5", "5-10", "10-20", "20-35", "35-60", "60-150"], "counts": hist },
        "undeclared_p50_deg": pct(0.5).map(r4), "undeclared_p90_deg": pct(0.9).map(r4), "undeclared_p99_deg": pct(0.99).map(r4),
        "undeclared_max_deg": angles.last().copied().map(r4),
        "flagged_edges": flagged.len(),
        "undeclared_length_hw": r4(total),
        "clusters": list.len(),
        "worst": worst,
        "flag_deg": FLAG_DEG,
        "crease_vertices_known": !input.crease.is_empty(),
    })
}
