//! Lofted secondary shapes (docs/organism.md, section 12.6) on the quadruped
//! fixture: lofted ears replacing the ears' field surface, a horn without a
//! path, a fur clump along the back, and paw, hoof and paddle foot cages.

use glam::Vec3;
use std::sync::OnceLock;
use thrum_gen_core::fixtures::quadruped_graph;
use thrum_gen_core::{AnatomyGraph, MeshData, MeshQuality, Part, PartKind, Severity, Tissue};
use thrum_gen_mesh::{field_distance, synthesize_mesh, synthesize_mesh_with_stats, validate_mesh};

fn v(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

fn part(name: &str, kind: PartKind, segment: u32, center: [f32; 3], size: [f32; 3], design: &str, zone: &str) -> Part {
    Part {
        name: name.into(),
        kind,
        segment,
        center,
        axes: [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
        size,
        tissue: Tissue::Cartilage,
        zone: zone.into(),
        params: [0.0; 4],
        design: design.into(),
        path: Vec::new(),
        sections: Vec::new(),
        profile: Vec::new(),
    }
}

/// The ear's loft from its own bones, as anatomy emits it.
fn ear_loft(g: &AnatomyGraph, id: &str) -> Part {
    let n = g.node(id).expect("ear node");
    let mut path = vec![n.segments[0].start];
    let mut sections = vec![n.segments[0].radii_start];
    for s in &n.segments {
        path.push(s.end);
        sections.push(s.radii_end);
    }
    let first = v(path[0]);
    let last = v(*path.last().expect("path"));
    let y = (last - first).normalize();
    let up = v(n.segments[0].up);
    let z = (up - y * up.dot(y)).normalize();
    let x = y.cross(z);
    let x = if n.id.ends_with("right") { -x } else { x };
    Part {
        name: "loft".into(),
        kind: PartKind::Loft,
        segment: 0,
        center: ((first + last) * 0.5).to_array(),
        axes: [x.to_array(), y.to_array(), z.to_array()],
        size: [0.02, 0.5 * (last - first).length(), 0.01],
        tissue: Tissue::Cartilage,
        zone: "ear_outer".into(),
        params: [0.0, 0.0, 0.0, 1.0],
        design: "leaf".into(),
        path,
        sections,
        profile: Vec::new(),
    }
}

fn graph() -> AnatomyGraph {
    let mut g = quadruped_graph(1.0);
    for id in ["ear.left", "ear.right"] {
        let p = ear_loft(&g, id);
        let i = g.node_index(id).expect("ear");
        g.nodes[i].parts.push(p);
    }
    let head = g.node_index("head").expect("head");
    let c = g.nodes[head].segments[0].end;
    g.nodes[head]
        .parts
        .push(Part { tissue: Tissue::Keratin, ..part("horn", PartKind::Loft, 0, [c[0], c[1] + 0.08, c[2]], [0.012, 0.03, 0.012], "spiral", "horn") });
    let torso = &g.nodes[0];
    let s = &torso.segments[0];
    let top = |t: f32| {
        let p = v(s.start).lerp(v(s.end), t);
        (p + Vec3::Y * (0.9 * s.radii_start[1])).to_array()
    };
    let mut clump = part("clump", PartKind::Clump, 0, top(0.5), [0.02, 0.05, 0.01], "", "mane");
    clump.path = vec![top(0.3), top(0.45), top(0.6)];
    clump.sections = vec![[0.02, 0.008], [0.015, 0.006], [0.004, 0.002]];
    g.nodes[0].parts.push(clump);
    for (leg, design) in [("leg.front.left", "paw"), ("leg.front.right", "paddle"), ("leg.hind.left", "hoof")] {
        let i = g.node_index(leg).expect("leg");
        let last = g.nodes[i].segments.len() as u32 - 1;
        let e = g.nodes[i].segments[last as usize].end;
        let mut foot = part("foot", PartKind::FootCage, last, [e[0], e[1] + 0.02, e[2] + 0.01], [0.025, 0.035, 0.02], design, "");
        foot.axes = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]];
        g.nodes[i].parts.push(foot);
    }
    g
}

fn mesh() -> &'static MeshData {
    static M: OnceLock<MeshData> = OnceLock::new();
    M.get_or_init(|| synthesize_mesh(&graph(), MeshQuality::Low).expect("synthesis"))
}

fn part_positions<'a>(m: &'a MeshData, name: &str) -> &'a [[f32; 3]] {
    let p = m.parts.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("part {name} missing"));
    &m.positions[p.first_vertex as usize..(p.first_vertex + p.vertex_count) as usize]
}

#[test]
fn lofts_clumps_and_foot_cages_are_closed_components() {
    let m = mesh();
    let r = validate_mesh(m);
    let errors: Vec<&str> = r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| d.message.as_str()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((r.boundary_edges, r.non_manifold_edges, r.inconsistent_winding), (0, 0, 0));
    assert_eq!(r.connected_components as usize, 1 + m.parts.len());
    for name in ["ear.left:loft", "ear.right:loft", "head:horn", "torso:clump", "leg.front.left:foot", "leg.front.right:foot", "leg.hind.left:foot"] {
        assert!(part_positions(m, name).len() > 20, "{name} is too coarse");
    }
    assert!(m.zone_names.iter().any(|z| z == "ear_inner"), "the cupped ear has no inner face: {:?}", m.zone_names);
}

#[test]
fn a_lofted_ear_replaces_the_ears_field_surface() {
    let g = graph();
    let ear = g.node("ear.left").expect("ear");
    let tip = ear.segments.last().expect("segment").end;
    let base = ear.segments[0].start;
    let p = v(base).lerp(v(tip), 0.8).to_array();
    // The plain fixture's ear volume contains the point; with the loft the field has no ear.
    assert!(field_distance(&quadruped_graph(1.0), p) < 0.0);
    assert!(field_distance(&g, p) > 0.0);
    // The loft itself reaches out to the ear tip.
    let reach = part_positions(mesh(), "ear.left:loft").iter().map(|q| (v(*q) - v(base)).length()).fold(0.0f32, f32::max);
    assert!(reach >= 0.95 * (v(tip) - v(base)).length(), "the loft stops short of the tip ({reach})");
}

#[test]
fn paired_lofts_are_mirror_images() {
    let m = mesh();
    let key = |p: &[f32; 3]| [(p[0] * 1.0e5).round() as i64, (p[1] * 1.0e5).round() as i64, (p[2] * 1.0e5).round() as i64];
    let mut left: Vec<[i64; 3]> = part_positions(m, "ear.left:loft").iter().map(|p| key(&[-p[0], p[1], p[2]])).collect();
    let mut right: Vec<[i64; 3]> = part_positions(m, "ear.right:loft").iter().map(key).collect();
    left.sort();
    right.sort();
    assert_eq!(left.len(), right.len());
    let off = left.iter().zip(right.iter()).filter(|(a, b)| (0..3).any(|k| (a[k] - b[k]).abs() > 2)).count();
    assert_eq!(off, 0, "{off} ear vertices are not mirrored");
}

#[test]
fn foot_cages_rest_on_the_ground() {
    let m = mesh();
    for name in ["leg.front.left:foot", "leg.front.right:foot", "leg.hind.left:foot"] {
        let low = part_positions(m, name).iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
        assert_eq!(low, 0.0, "{name}: lowest point at {low}");
    }
    // A cage keeps the footprint anatomy gave it: a paddle and a paw of one size are as wide.
    let width = |name: &str| {
        let xs = part_positions(m, name).iter().map(|p| p[0]);
        let (lo, hi) = xs.fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
        hi - lo
    };
    let (paddle, paw) = (width("leg.front.right:foot"), width("leg.front.left:foot"));
    assert!((paddle / paw - 1.0).abs() < 0.25, "paddle {paddle} paw {paw}");
}

#[test]
fn tuft_masses_are_left_out_of_the_field() {
    let mut g = quadruped_graph(1.0);
    let s = g.nodes[0].segments[0].clone();
    let c = (v(s.start).lerp(v(s.end), 0.5) + Vec3::Y * (s.radii_start[1] + 0.05)).to_array();
    let before = field_distance(&g, c);
    let mut tuft = thrum_gen_core::Blob {
        name: "tuft.mane.0".into(),
        segment: 0,
        center: c,
        radii: [0.02, 0.04, 0.02],
        axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        blend: 0.01,
        subtract: false,
        tissue: Tissue::Soft,
        zone: "mane".into(),
        bind2: None,
    };
    g.nodes[0].blobs.push(tuft.clone());
    assert_eq!(field_distance(&g, c), before);
    // The same mass under another name is part of the surface.
    tuft.name = "hump".into();
    g.nodes[0].blobs.push(tuft);
    assert!(field_distance(&g, c) < 0.0);
}

#[test]
fn loft_synthesis_is_deterministic() {
    let (again, _) = synthesize_mesh_with_stats(&graph(), MeshQuality::Low).expect("synthesis");
    assert_eq!(&again, mesh());
}
