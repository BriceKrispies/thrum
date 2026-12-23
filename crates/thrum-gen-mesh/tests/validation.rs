//! `validate_mesh` on hand-built meshes, good and bad.

use thrum_gen_core::{MeshData, MeshPart, MeshReport, Severity};
use thrum_gen_mesh::validate_mesh;

const TET_POSITIONS: [[f32; 3]; 4] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
/// Outward, counter-clockwise faces of the tetrahedron above.
const TET_FACES: [u32; 12] = [1, 2, 3, 0, 3, 2, 0, 1, 3, 0, 2, 1];

fn unit(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / l, v[1] / l, v[2] / l]
}

/// A closed tetrahedron with valid attributes, shifted by `dx` along x.
fn tetrahedron(dx: f32) -> MeshData {
    let positions: Vec<[f32; 3]> = TET_POSITIONS.iter().map(|p| [p[0] + dx, p[1], p[2]]).collect();
    let normals = TET_POSITIONS.iter().map(|p| unit([p[0] - 0.25, p[1] - 0.25, p[2] - 0.25])).collect();
    MeshData { positions, normals, uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.5, 0.5]], indices: TET_FACES.to_vec(), ..Default::default() }
}

fn codes(r: &MeshReport, severity: Severity) -> Vec<&str> {
    r.diagnostics.iter().filter(|d| d.severity == severity).map(|d| d.code.as_str()).collect()
}

#[test]
fn closed_tetrahedron_is_valid_with_exact_measures() {
    let r = validate_mesh(&tetrahedron(0.0));
    assert!(codes(&r, Severity::Error).is_empty(), "{:?}", r.diagnostics);
    assert_eq!((r.vertices, r.triangles), (4, 4));
    assert_eq!(r.connected_components, 1);
    assert_eq!(r.non_manifold_edges + r.boundary_edges + r.non_manifold_vertices + r.inconsistent_winding, 0);
    assert_eq!(r.self_intersections, 0);
    assert!((r.volume - 1.0 / 6.0).abs() < 1.0e-6, "volume {}", r.volume);
    let area = 1.5 + 3.0f32.sqrt() / 2.0;
    assert!((r.surface_area - area).abs() < 1.0e-5, "area {}", r.surface_area);
    assert_eq!(r.bounds_min, [0.0, 0.0, 0.0]);
    assert_eq!(r.bounds_max, [1.0, 1.0, 1.0]);
}

#[test]
fn single_triangle_is_open() {
    let mut m = tetrahedron(0.0);
    m.positions.truncate(3);
    m.normals.truncate(3);
    m.uvs.truncate(3);
    m.indices = vec![0, 1, 2];
    let r = validate_mesh(&m);
    assert_eq!(r.boundary_edges, 3);
    assert_eq!(r.non_manifold_edges, 3);
    assert_eq!(r.non_manifold_vertices, 3);
    let e = codes(&r, Severity::Error);
    assert!(e.contains(&"mesh.boundary") && e.contains(&"mesh.non_manifold"), "{e:?}");
}

#[test]
fn flipped_face_is_inconsistent_winding() {
    let mut m = tetrahedron(0.0);
    m.indices.swap(1, 2);
    let r = validate_mesh(&m);
    assert_eq!(r.inconsistent_winding, 3);
    assert_eq!(r.boundary_edges, 0);
    assert_eq!(r.non_manifold_vertices, 0);
    assert!(codes(&r, Severity::Error).contains(&"mesh.winding"));
}

#[test]
fn two_tetrahedra_are_two_components() {
    let mut m = tetrahedron(0.0);
    let other = tetrahedron(5.0);
    m.positions.extend(other.positions);
    m.normals.extend(other.normals);
    m.uvs.extend(other.uvs);
    m.indices.extend(other.indices.iter().map(|i| i + 4));
    let r = validate_mesh(&m);
    assert_eq!(r.connected_components, 2);
    assert_eq!(r.boundary_edges, 0);
    assert_eq!(codes(&r, Severity::Error), vec!["mesh.components"]);
}

#[test]
fn zero_area_triangle_is_degenerate() {
    let mut m = tetrahedron(0.0);
    // A vertex in the middle of edge 0-1 makes a collinear triangle.
    m.positions.push([0.5, 0.0, 0.0]);
    m.normals.push([0.0, -1.0, 0.0]);
    m.uvs.push([0.5, 0.0]);
    m.indices.extend([0, 1, 4]);
    let r = validate_mesh(&m);
    assert_eq!(r.degenerate_triangles, 1);
    assert!(codes(&r, Severity::Error).contains(&"mesh.degenerate"));
}

#[test]
fn nan_normal_is_invalid_and_non_finite() {
    let mut m = tetrahedron(0.0);
    m.normals[2] = [f32::NAN, 0.0, 1.0];
    let r = validate_mesh(&m);
    assert_eq!(r.invalid_normals, 1);
    assert_eq!(r.non_finite_attributes, 1);
    let e = codes(&r, Severity::Error);
    assert!(e.contains(&"mesh.normals") && e.contains(&"mesh.non_finite"), "{e:?}");
}

#[test]
fn missing_uvs_are_invalid() {
    let mut m = tetrahedron(0.0);
    m.uvs.clear();
    let r = validate_mesh(&m);
    assert_eq!(r.invalid_uvs, 4);
    assert_eq!(codes(&r, Severity::Error), vec!["mesh.uvs"]);
}

#[test]
fn out_of_range_index_is_reported_without_panicking() {
    let mut m = tetrahedron(0.0);
    m.indices.extend([0, 1, 99]);
    let r = validate_mesh(&m);
    assert!(codes(&r, Severity::Error).contains(&"mesh.attribute_length"));
    // The valid part is still analysed.
    assert_eq!(r.connected_components, 1);
    assert_eq!(r.boundary_edges, 0);
}

#[test]
fn mismatched_arrays_are_reported_without_panicking() {
    let mut m = tetrahedron(0.0);
    m.normals.pop();
    m.region_t = vec![0.5; 7];
    m.indices.push(2);
    let r = validate_mesh(&m);
    assert!(codes(&r, Severity::Error).contains(&"mesh.attribute_length"));
    assert_eq!(r.invalid_normals, 1);
}

#[test]
fn exhausted_pair_budget_is_reported_as_partial() {
    // 700 parallel, disjoint triangles in one grid cell: 244 650 candidate pairs, none intersecting.
    let mut m = MeshData::default();
    for k in 0..700u32 {
        let z = k as f32 * 1.0e-4;
        m.positions.extend([[0.0, 0.0, z], [1.0, 0.0, z], [0.0, 1.0, z]]);
        m.indices.extend([3 * k, 3 * k + 1, 3 * k + 2]);
    }
    let r = validate_mesh(&m);
    assert_eq!(r.self_intersections, 0);
    let partial = r.diagnostics.iter().find(|d| d.code == "mesh.self_intersection_partial").expect("partial warning");
    assert_eq!(partial.severity, Severity::Warning);
    assert!(partial.message.contains("200000"), "{}", partial.message);

    let small = validate_mesh(&tetrahedron(0.0));
    assert!(small.diagnostics.iter().all(|d| d.code != "mesh.self_intersection_partial"));
}

fn two_tetrahedra() -> MeshData {
    let mut m = tetrahedron(0.0);
    let other = tetrahedron(5.0);
    m.positions.extend(other.positions);
    m.normals.extend(other.normals);
    m.uvs.extend(other.uvs);
    m.indices.extend(other.indices.iter().map(|i| i + 4));
    m
}

fn second_as_part(m: &mut MeshData, index_count: u32) {
    m.parts = vec![MeshPart { name: "head:eye.left".into(), bone: "head/skull".into(), first_vertex: 4, vertex_count: 4, first_index: 12, index_count }];
}

#[test]
fn declared_parts_are_expected_components() {
    let mut m = two_tetrahedra();
    second_as_part(&mut m, 12);
    let r = validate_mesh(&m);
    assert_eq!(r.connected_components, 2);
    assert!(codes(&r, Severity::Error).is_empty(), "{:?}", r.diagnostics);
}

#[test]
fn open_part_is_reported() {
    let mut m = two_tetrahedra();
    m.indices.truncate(21);
    second_as_part(&mut m, 9);
    let r = validate_mesh(&m);
    let e = codes(&r, Severity::Error);
    assert!(e.contains(&"mesh.part") && e.contains(&"mesh.boundary"), "{e:?}");
    assert!(!e.contains(&"mesh.components"), "{e:?}");
}

#[test]
fn part_range_past_the_mesh_is_reported() {
    let mut m = two_tetrahedra();
    second_as_part(&mut m, 12);
    m.parts[0].vertex_count = 9;
    assert!(codes(&validate_mesh(&m), Severity::Error).contains(&"mesh.part"));
}

#[test]
fn zone_and_tissue_arrays_must_match_the_vertices() {
    let mut m = tetrahedron(0.0);
    m.zone_names = vec!["back".into(), "belly".into()];
    m.zones = vec![0, 1, 1, 0];
    m.tissue = vec![0, 0, 1, 4];
    assert!(codes(&validate_mesh(&m), Severity::Error).is_empty());

    let mut short = m.clone();
    short.zones.pop();
    assert_eq!(codes(&validate_mesh(&short), Severity::Error), vec!["mesh.zones"]);

    let mut long = m.clone();
    long.tissue.push(0);
    assert_eq!(codes(&validate_mesh(&long), Severity::Error), vec!["mesh.zones"]);

    let mut unnamed = m;
    unnamed.zones[2] = 2;
    assert_eq!(codes(&validate_mesh(&unnamed), Severity::Error), vec!["mesh.zones"]);
}
