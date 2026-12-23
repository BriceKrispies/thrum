//! Geometry measurements on small synthetic meshes with known answers.

use thrum_gen_core::MeshData;
use thrum_gen_mesh::analysis::{analyse, AnalysisOptions, MeshAnalysis};

struct Shape {
    pos: Vec<[f32; 3]>,
    idx: Vec<u32>,
}

/// An axis-aligned box with outward winding and 8 shared vertices.
fn cuboid(lo: [f32; 3], size: [f32; 3]) -> Shape {
    let mut pos = Vec::new();
    for z in 0..2 {
        for y in 0..2 {
            for x in 0..2 {
                pos.push([lo[0] + size[0] * x as f32, lo[1] + size[1] * y as f32, lo[2] + size[2] * z as f32]);
            }
        }
    }
    let at = |c: [usize; 3]| (c[0] + 2 * c[1] + 4 * c[2]) as u32;
    let mut idx = Vec::new();
    for a in 0..3 {
        for s in [0usize, 1] {
            let (b, c) = ((a + 1) % 3, (a + 2) % 3);
            let (u, v) = if s == 1 { (b, c) } else { (c, b) };
            let corner = |du: usize, dv: usize| {
                let mut p = [0usize; 3];
                p[a] = s;
                p[u] = du;
                p[v] = dv;
                at(p)
            };
            let q = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
            idx.extend([q[0], q[1], q[2], q[0], q[2], q[3]]);
        }
    }
    Shape { pos, idx }
}

/// A UV sphere with outward winding.
fn sphere(center: [f32; 3], r: f32) -> Shape {
    let (seg, ring) = (24usize, 16usize);
    let mut pos = vec![[center[0], center[1] + r, center[2]]];
    for i in 1..ring {
        let th = std::f32::consts::PI * i as f32 / ring as f32;
        for j in 0..seg {
            let ph = std::f32::consts::TAU * j as f32 / seg as f32;
            pos.push([center[0] + r * th.sin() * ph.cos(), center[1] + r * th.cos(), center[2] + r * th.sin() * ph.sin()]);
        }
    }
    pos.push([center[0], center[1] - r, center[2]]);
    let bottom = (pos.len() - 1) as u32;
    let at = |i: usize, j: usize| (1 + (i - 1) * seg + j % seg) as u32;
    let mut idx = Vec::new();
    for j in 0..seg {
        idx.extend([0, at(1, j + 1), at(1, j)]);
        idx.extend([bottom, at(ring - 1, j), at(ring - 1, j + 1)]);
    }
    for i in 1..ring - 1 {
        for j in 0..seg {
            idx.extend([at(i, j), at(i, j + 1), at(i + 1, j)]);
            idx.extend([at(i, j + 1), at(i + 1, j + 1), at(i + 1, j)]);
        }
    }
    let mut s = Shape { pos, idx };
    orient_outward(&mut s, center);
    s
}

fn orient_outward(s: &mut Shape, center: [f32; 3]) {
    for t in s.idx.chunks_exact_mut(3) {
        let p: Vec<[f32; 3]> = t.iter().map(|&i| s.pos[i as usize]).collect();
        let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
        let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        let c =
            [(p[0][0] + p[1][0] + p[2][0]) / 3.0 - center[0], (p[0][1] + p[1][1] + p[2][1]) / 3.0 - center[1], (p[0][2] + p[1][2] + p[2][2]) / 3.0 - center[2]];
        if n[0] * c[0] + n[1] * c[1] + n[2] * c[2] < 0.0 {
            t.swap(1, 2);
        }
    }
}

/// A flat quad `p, p + u, p + u + v, p + v` facing `u x v`.
fn quad(p: [f32; 3], u: [f32; 3], v: [f32; 3]) -> Shape {
    let add = |a: [f32; 3], b: [f32; 3]| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
    Shape { pos: vec![p, add(p, u), add(add(p, u), v), add(p, v)], idx: vec![0, 1, 2, 0, 2, 3] }
}

/// One mesh whose parts are the given shape groups, named by the first element.
fn build(shapes: &[(&str, &[&Shape])]) -> MeshData {
    let mut m = MeshData::default();
    let mut names: Vec<&str> = shapes.iter().map(|s| s.0).collect();
    names.sort();
    m.part_ids = names.iter().map(|s| s.to_string()).collect();
    for (name, group) in shapes {
        let part = names.iter().position(|n| n == name).unwrap() as u16;
        for s in *group {
            let base = m.positions.len() as u32;
            m.positions.extend(s.pos.iter().copied());
            m.normals.extend(s.pos.iter().map(|_| [0.0, 1.0, 0.0]));
            m.vertex_part.extend(s.pos.iter().map(|_| part));
            m.indices.extend(s.idx.iter().map(|i| i + base));
        }
    }
    m
}

fn measure(m: &MeshData) -> MeshAnalysis {
    analyse(m, &AnalysisOptions::default())
}

fn with_attachment(m: &MeshData, child: &str, parent: &str) -> MeshAnalysis {
    analyse(m, &AnalysisOptions { attachments: vec![(child.to_string(), parent.to_string())], ..AnalysisOptions::default() })
}

#[test]
fn a_flat_plate_is_flat_and_thin_and_a_cube_is_not() {
    let plate = measure(&build(&[("a", &[&cuboid([0.0; 3], [1.0, 0.8, 0.02])])]));
    let p = plate.part("a").unwrap();
    assert!(p.flatness < 0.05, "flatness {}", p.flatness);
    assert!(p.thickness.samples > 20, "{:?}", p.thickness);
    assert!((p.thickness.median - 0.02).abs() < 0.002, "thickness {:?}", p.thickness);
    assert!(p.thickness_ratio < 0.05, "ratio {}", p.thickness_ratio);
    assert!(p.thickness.spread < 0.2, "a plate has nearly constant thickness: {:?}", p.thickness);

    let cube = measure(&build(&[("a", &[&cuboid([0.0; 3], [1.0; 3])])]));
    let c = cube.part("a").unwrap();
    assert!(c.flatness > 0.5, "flatness {}", c.flatness);
    assert!((c.thickness.median - 1.0).abs() < 0.05, "{:?}", c.thickness);
}

#[test]
fn a_sphere_is_round_and_smooth_and_a_box_has_sharp_edges() {
    let ball = measure(&build(&[("a", &[&sphere([0.2, 0.1, -0.3], 0.5)])]));
    let b = ball.part("a").unwrap();
    assert!(b.roundness > 0.98, "roundness {}", b.roundness);
    assert!(b.flatness > 0.95, "flatness {}", b.flatness);
    assert!(b.elongation < 1.05, "elongation {}", b.elongation);
    assert_eq!(b.sharp_edge_length, 0.0);
    assert_eq!(b.sharp_edge_share, 0.0);
    assert!(b.max_dihedral_deg < 45.0, "{}", b.max_dihedral_deg);
    assert!((b.volume - 4.0 / 3.0 * std::f32::consts::PI * 0.125).abs() < 0.03, "volume {}", b.volume);
    assert_eq!(b.components, 1);
    assert_eq!(b.sliver_faces, 0);

    let cube = measure(&build(&[("a", &[&cuboid([0.0; 3], [1.0; 3])])]));
    let c = cube.part("a").unwrap();
    assert!((c.sharp_edge_length - 12.0).abs() < 0.01, "the 12 cube edges are sharp: {}", c.sharp_edge_length);
    assert!(c.sharp_edge_per_area > 1.9 && c.sharp_edge_per_area < 2.1, "{}", c.sharp_edge_per_area);
    assert!(c.sharp_edge_share > 0.5);
}

#[test]
fn a_long_thin_box_reads_as_a_tube() {
    let tube = measure(&build(&[("a", &[&cuboid([0.0; 3], [3.0, 0.2, 0.2])])]));
    let t = tube.part("a").unwrap();
    assert!(t.elongation > 8.0, "{}", t.elongation);
    assert!(t.axial_radius_cv < 0.2, "{}", t.axial_radius_cv);
}

#[test]
fn a_part_separated_from_its_parent_reports_the_gap() {
    let parent = sphere([0.0; 3], 0.5);
    let child = sphere([0.7, 0.0, 0.0], 0.1);
    let m = build(&[("child", &[&child]), ("parent", &[&parent])]);
    let a = with_attachment(&m, "child", "parent");
    let at = a.attachment("child", "parent").expect("attachment measured");
    assert!((at.gap - 0.1).abs() < 0.02, "gap {}", at.gap);
    assert_eq!(at.penetration, 0.0);
    assert_eq!(at.inside_share, 0.0);
    assert!(at.samples > 0);
}

#[test]
fn a_part_sunk_into_its_parent_reports_the_penetration_depth() {
    let parent = sphere([0.0; 3], 0.5);
    let child = sphere([0.45, 0.0, 0.0], 0.1);
    let m = build(&[("child", &[&child]), ("parent", &[&parent])]);
    let at = with_attachment(&m, "child", "parent").attachment("child", "parent").cloned().unwrap();
    assert_eq!(at.gap, 0.0);
    assert!((at.penetration - 0.15).abs() < 0.02, "penetration {}", at.penetration);
    assert!(at.inside_share > 0.3 && at.inside_share < 0.9, "{}", at.inside_share);
}

#[test]
fn crossing_faces_are_found_inside_a_part_and_between_parts() {
    let a = cuboid([0.0; 3], [1.0; 3]);
    let apart = cuboid([3.0, 0.0, 0.0], [1.0; 3]);
    let overlapping = cuboid([0.5, 0.3, 0.2], [1.0; 3]);

    let clean = measure(&build(&[("a", &[&a]), ("b", &[&apart])]));
    assert!(clean.intersections.is_empty(), "{:?}", clean.intersections);
    assert!(clean.parts.iter().all(|p| p.internal_intersections == 0 && p.external_intersections == 0));

    let between = measure(&build(&[("a", &[&a]), ("b", &[&overlapping])]));
    assert_eq!(between.intersections.len(), 1);
    let i = &between.intersections[0];
    assert_eq!((i.a.as_str(), i.b.as_str()), ("a", "b"));
    assert!(i.pairs > 0);
    assert_eq!(between.part("a").unwrap().external_intersections, i.pairs);
    assert_eq!(between.part("a").unwrap().internal_intersections, 0);

    let inside = measure(&build(&[("a", &[&a, &overlapping])]));
    assert!(inside.part("a").unwrap().internal_intersections > 0);
    assert_eq!(inside.part("a").unwrap().external_intersections, 0);
    assert_eq!(inside.part("a").unwrap().components, 2);
}

#[test]
fn the_normal_jump_across_a_part_boundary_is_measured() {
    // A flat sheet and a sheet rising from its edge at 60 degrees.
    let flat = quad([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let (c, s) = (0.5f32, 0.866_025_4f32);
    let rising = quad([1.0, 0.0, 0.0], [c, 0.0, s], [0.0, 1.0, 0.0]);
    let a = measure(&build(&[("a", &[&flat]), ("b", &[&rising])]));
    let seam = a.seam("a", "b").expect("the parts meet");
    assert_eq!(seam.edges, 1);
    assert!((seam.length - 1.0).abs() < 1.0e-3);
    assert!((seam.mean_angle_deg - 60.0).abs() < 0.5, "{}", seam.mean_angle_deg);
    assert!((seam.max_angle_deg - 60.0).abs() < 0.5);
    assert!(!seam.analytic);

    // The same sheet continuing flat has no jump.
    let straight = quad([1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let a = measure(&build(&[("a", &[&flat]), ("b", &[&straight])]));
    assert!(a.seam("a", "b").unwrap().mean_angle_deg < 0.5);
}

#[test]
fn needle_triangles_are_slivers() {
    let needle = Shape { pos: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 0.001, 0.0]], idx: vec![0, 1, 2] };
    let good = quad([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let a = measure(&build(&[("a", &[&good])]));
    assert_eq!(a.part("a").unwrap().sliver_faces, 0);
    let a = measure(&build(&[("a", &[&good, &needle])]));
    assert_eq!(a.part("a").unwrap().sliver_faces, 1);
}

#[test]
fn the_analysis_is_deterministic_and_never_panics_on_bad_input() {
    let m = build(&[("a", &[&sphere([0.0; 3], 0.5)]), ("b", &[&cuboid([0.2, 0.2, 0.2], [1.0; 3])])]);
    assert_eq!(measure(&m), measure(&m));

    let mut bad = m.clone();
    bad.indices.extend([0, 1, 9_999_999]);
    bad.positions[3] = [f32::NAN, 0.0, 0.0];
    let _ = measure(&bad);
    let _ = measure(&MeshData::default());
}

#[test]
fn a_mesh_without_a_part_channel_is_one_part() {
    let mut m = build(&[("a", &[&cuboid([0.0; 3], [1.0; 3])])]);
    m.part_ids.clear();
    m.vertex_part.clear();
    let a = measure(&m);
    assert_eq!(a.parts.len(), 1);
    assert_eq!(a.parts[0].id, "body");
}
