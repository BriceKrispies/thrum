//! Welded topology and defect counts (`thrum_gen_mesh::analysis::Topology`) and the ray caster.

use thrum_gen_mesh::analysis::{RayCaster, Topology};

/// A closed, outward-wound octahedron.
fn octahedron(offset: [f64; 3]) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
    let p = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]]
        .map(|v: [f64; 3]| [v[0] + offset[0], v[1] + offset[1], v[2] + offset[2]])
        .to_vec();
    let f = vec![[0, 2, 4], [2, 1, 4], [1, 3, 4], [3, 0, 4], [2, 0, 5], [1, 2, 5], [3, 1, 5], [0, 3, 5]];
    (p, f)
}

#[test]
fn a_closed_shell_has_no_defects() {
    let (p, f) = octahedron([0.0; 3]);
    let d = Topology::new(&p, &f).defects();
    assert_eq!((d.boundary_edges, d.non_manifold_edges, d.non_manifold_vertices, d.inconsistent_winding, d.components), (0, 0, 0, 0, 1));
    assert_eq!(d.degenerate_faces, 0);
}

#[test]
fn a_flipped_face_a_hole_and_a_second_shell_are_counted() {
    let (p, mut f) = octahedron([0.0; 3]);
    f[0] = [f[0][0], f[0][2], f[0][1]];
    assert_eq!(Topology::new(&p, &f).defects().inconsistent_winding, 3);
    let (p, mut f) = octahedron([0.0; 3]);
    f.remove(0);
    let d = Topology::new(&p, &f).defects();
    assert_eq!((d.boundary_edges, d.boundary_loops), (3, 1));
    let (mut p, mut f) = octahedron([0.0; 3]);
    let (p2, f2) = octahedron([5.0, 0.0, 0.0]);
    let base = p.len() as u32;
    p.extend(p2);
    f.extend(f2.iter().map(|t| t.map(|v| v + base)));
    assert_eq!(Topology::new(&p, &f).defects().components, 2);
}

#[test]
fn a_uv_seam_is_welded_and_a_bow_tie_is_non_manifold() {
    // Split vertex 4 into two copies at the same place: still closed once welded.
    let (mut p, mut f) = octahedron([0.0; 3]);
    p.push(p[4]);
    f[1] = [2, 1, 6];
    f[2] = [1, 3, 6];
    let d = Topology::new(&p, &f).defects();
    assert_eq!((d.boundary_edges, d.components), (0, 1));
    // Two triangles touching at one vertex only.
    let p = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]];
    let f = vec![[0, 1, 2], [0, 3, 4]];
    assert_eq!(Topology::new(&p, &f).defects().non_manifold_vertices, 1);
}

#[test]
fn the_dihedral_of_a_folded_pair_and_the_first_ray_hit() {
    let p = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let f = vec![[0, 1, 2], [0, 3, 1]];
    let t = Topology::new(&p, &f);
    let a = t.dihedral((0, 1)).unwrap();
    assert!((a - 90.0).abs() < 1e-9, "{a}");
    let (p, f) = octahedron([0.0; 3]);
    let c = RayCaster::new(&p, &f);
    let (h, _) = c.first_hit([0.0, 0.0, 5.0], [0.0, 0.0, -1.0], 10.0).unwrap();
    assert!((h - 4.0).abs() < 1e-9, "{h}");
    assert!(c.first_hit([3.0, 3.0, 5.0], [0.0, 0.0, -1.0], 10.0).is_none());
}
