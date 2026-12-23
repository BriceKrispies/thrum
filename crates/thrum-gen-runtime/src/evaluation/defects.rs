//! Validity: mesh defects of the head's skin (gated) and of the whole figure (reported).
//!
//! Counts come from [`thrum_gen_mesh::analysis::Topology`] (vertices welded by position, so UV seams
//! are not boundaries):
//!
//! * `degenerate_faces`, `sliver_fraction` (radius ratio below 0.08, as a share of faces),
//!   `non_manifold_edges`, `non_manifold_vertices`, `inconsistent_winding` (flipped faces);
//! * `unexpected_boundary_edges`: edges of boundary loops that nowhere touch the neck stub or the
//!   skin outside the measured part (the skin is
//!   open only where it continues into the neck);
//! * `self_crossings`: crossing triangle pairs within one shell of the skin
//!   (`thrum_gen_mesh::surface_intersections`); crossings between shells are an assembly measure.
//!
//! * `inside_eye_vertices`: measured skin vertices within 1.01 eye radii of an eye centre (the skin
//!   passes through the ball; docs/sculptural-anatomy.md 8.10).
//!
//! The whole figure (every triangle: skin, eyes, ears, other parts, body) reports the same counts
//! plus the caller's count of crossings on its continuous surface, under `validity.figure.*`.

use super::{Ctx, Mark, Row};
use serde_json::{json, Value};
use thrum_gen_core::MeshData;
use thrum_gen_mesh::analysis::{Defects, Topology};

fn defects_json(d: &Defects) -> Value {
    json!({
        "faces": d.faces, "vertices": d.vertices, "degenerate_faces": d.degenerate_faces, "sliver_faces": d.sliver_faces,
        "boundary_edges": d.boundary_edges, "boundary_loops": d.boundary_loops, "non_manifold_edges": d.non_manifold_edges,
        "non_manifold_vertices": d.non_manifold_vertices, "inconsistent_winding": d.inconsistent_winding, "components": d.components,
    })
}

/// Crossing pairs of a triangle list, as indices into it.
pub(crate) fn crossings(positions: &[[f64; 3]], tris: &[[u32; 3]]) -> Vec<(u32, u32)> {
    let mesh = MeshData {
        positions: positions.iter().map(|p| p.map(|x| x as f32)).collect(),
        indices: tris.iter().flatten().copied().collect(),
        ..Default::default()
    };
    thrum_gen_mesh::surface_intersections(&mesh, 100_000)
}

pub(crate) fn measure(ctx: &Ctx, rows: &mut Vec<Row>, marks: &mut Vec<Mark>) -> Value {
    let input = ctx.input;
    let topo = Topology::new(&input.positions, &input.skin);
    let d = topo.defects();
    // Boundary edges away from the neck.
    let neck_welded: std::collections::BTreeSet<u32> =
        input.neck.iter().filter_map(|&v| topo.weld.get(v as usize).copied().filter(|w| *w != u32::MAX)).collect();
    // Open edges of the measured skin (not wholly in the neck stub nor below the jaw's underside)
    // are holes; the skin's open rim where it continues into the neck is not.
    let measured: std::collections::BTreeSet<u32> =
        ctx.skin.iter().flatten().filter_map(|&v| topo.weld.get(v as usize).copied().filter(|w| *w != u32::MAX)).collect();
    let near_neck = |v: &u32| neck_welded.contains(v) || !measured.contains(v);
    // A boundary loop that touches the neck rim anywhere is the neck opening.
    let boundary: Vec<(u32, u32)> = topo.edges.iter().filter(|(_, f)| f.len() == 1).map(|(e, _)| *e).collect();
    let mut parent: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    fn find(p: &std::collections::BTreeMap<u32, u32>, x: u32) -> u32 {
        let mut r = x;
        while let Some(&q) = p.get(&r) {
            if q == r {
                break;
            }
            r = q;
        }
        r
    }
    for &(a, b) in &boundary {
        parent.entry(a).or_insert(a);
        parent.entry(b).or_insert(b);
        let (ra, rb) = (find(&parent, a), find(&parent, b));
        if ra != rb {
            parent.insert(ra.max(rb), ra.min(rb));
        }
    }
    let neck_loops: std::collections::BTreeSet<u32> = boundary.iter().filter(|e| near_neck(&e.0) || near_neck(&e.1)).map(|e| find(&parent, e.0)).collect();
    let rim = |v: &u32| neck_loops.contains(&find(&parent, *v));
    let unexpected: Vec<(u32, u32)> = topo.edges.iter().filter(|(e, f)| f.len() == 1 && !rim(&e.0) && !rim(&e.1)).map(|(e, _)| *e).collect();
    let (comp, _) = topo.components();
    let pairs = crossings(&input.positions, &input.skin);
    let within: Vec<&(u32, u32)> = pairs.iter().filter(|(a, b)| comp[*a as usize] == comp[*b as usize]).collect();
    for e in unexpected.iter().step_by((unexpected.len() / 4).max(1)).take(4) {
        let m = super::scale(super::add(topo.points[e.0 as usize], topo.points[e.1 as usize]), 0.5);
        marks.push(Mark { kind: "crossing", label: "open edge".into(), point: m });
    }
    for (a, _) in within.iter().take(12) {
        let t = input.skin[*a as usize];
        let c = t.iter().fold([0.0; 3], |m, &v| super::add(m, super::scale(input.positions[v as usize], 1.0 / 3.0)));
        marks.push(Mark { kind: "crossing", label: "fold".into(), point: c });
    }
    // Skin vertices inside an eyeball (sa 8.10 V): within 1.01 eye radii of an eye centre.
    let measured: std::collections::BTreeSet<u32> = ctx.skin.iter().flatten().copied().collect();
    let inside: usize =
        measured.iter().filter(|&&v| input.eyes.iter().any(|e| super::norm(super::sub(input.positions[v as usize], e.centre)) < 1.01 * e.radius)).count();
    let sliver_fraction = if d.faces > 0 { d.sliver_faces as f64 / d.faces as f64 } else { 0.0 };
    for (k, v) in [
        ("degenerate_faces", d.degenerate_faces as f64),
        ("non_manifold_edges", d.non_manifold_edges as f64),
        ("non_manifold_vertices", d.non_manifold_vertices as f64),
        ("inconsistent_winding", d.inconsistent_winding as f64),
        ("unexpected_boundary_edges", unexpected.len() as f64),
        ("sliver_fraction", sliver_fraction),
        ("self_crossings", within.len() as f64),
        ("inside_eye_vertices", inside as f64),
    ] {
        rows.push(Row::new(format!("validity.skin.{k}"), Some(v)));
    }

    // The whole figure.
    let mut all: Vec<[u32; 3]> = input.skin.clone();
    for e in &input.eyes {
        all.extend(e.triangles.iter().copied());
    }
    for (_, t) in &input.ears {
        all.extend(t.iter().copied());
    }
    all.extend(input.other.iter().copied());
    all.extend(input.body.iter().copied());
    let fd = Topology::new(&input.positions, &all).defects();
    for (k, v) in [
        ("degenerate_faces", fd.degenerate_faces),
        ("non_manifold_edges", fd.non_manifold_edges),
        ("non_manifold_vertices", fd.non_manifold_vertices),
        ("inconsistent_winding", fd.inconsistent_winding),
        ("boundary_edges", fd.boundary_edges),
    ] {
        rows.push(Row::new(format!("validity.figure.{k}"), Some(v as f64)));
    }
    if let Some(c) = input.figure_crossings {
        rows.push(Row::new("validity.figure.continuous_surface_crossings", Some(c as f64)));
    }
    json!({
        "definition": "defects of the head's skin (gated) and of the whole figure (reported): vertices welded by position; degenerate = an edge under 1e-9 or an area under 1e-12 of the bounds' diagonal (squared); sliver = radius ratio 4 sqrt(3) A / sum(l^2) below 0.08; non-manifold edge = three or more faces; non-manifold vertex = faces round it in more than one edge-connected fan; inconsistent winding = both faces of an edge run it the same way (a flipped face); unexpected boundary = an edge of a boundary loop that nowhere touches the neck stub or the skin outside the measured part (below the jaw's underside); self_crossings = crossing triangle pairs within one shell of the skin",
        "skin": {
            "defects": defects_json(&d),
            "unexpected_boundary_edges": unexpected.len(),
            "unexpected_boundary_at": unexpected.iter().step_by((unexpected.len() / 6).max(1)).take(6).map(|e| {
                let m = super::scale(super::add(topo.points[e.0 as usize], topo.points[e.1 as usize]), 0.5);
                ctx.place(ctx.frame.local(m))
            }).collect::<Vec<_>>(),
            "self_crossings": within.len(),
            "inside_eye_vertices": inside,
            "nearest_skin_to_eye_centre_re": input.eyes.iter().filter_map(|e| measured.iter().map(|&v| super::norm(super::sub(input.positions[v as usize], e.centre)) / e.radius).fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x))))).fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x)))).map(super::r4),
            "crossings_between_shells": pairs.len() - within.len(),
            "sliver_fraction": super::r4(sliver_fraction),
        },
        "figure": {
            "defects": defects_json(&fd),
            "continuous_surface_crossings": input.figure_crossings,
        },
    })
}
