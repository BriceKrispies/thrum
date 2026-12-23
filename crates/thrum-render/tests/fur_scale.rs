//! Fur strands are sized in metres, not UV units: the per-vertex surface scale handed to the fur
//! shader follows how densely each patch of skin is packed in the UV layout.
use thrum_core::mesh::{SkinnedMesh, Vertex};
use thrum_render::renderer::uv_surface_scale;

/// A 1 m square at height `y` whose UVs span `uv` units, as two triangles.
fn square(mesh: &mut SkinnedMesh, y: f32, uv0: [f32; 2], uv: f32) {
    let base = mesh.vertices.len() as u32;
    for (x, z) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
        mesh.vertices.push(Vertex { pos: [x, y, z], normal: [0.0, 1.0, 0.0], uv: [uv0[0] + x * uv, uv0[1] + z * uv], ..Default::default() });
        mesh.vertex_part.push(0);
        mesh.vertex_u.push(0.0);
    }
    mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[test]
fn a_patch_packed_five_times_smaller_in_uv_gets_five_times_the_strand_scale() {
    let mut mesh = SkinnedMesh { parts: vec!["body".into()], ..Default::default() };
    square(&mut mesh, 0.0, [0.0, 0.0], 0.5);
    square(&mut mesh, 1.0, [0.6, 0.6], 0.1);
    let k = uv_surface_scale(&mesh);
    let (big, small) = (k[0], k[4]);
    assert!(k[..4].iter().all(|v| (v - big).abs() < 1e-4) && k[4..].iter().all(|v| (v - small).abs() < 1e-4), "{k:?}");
    assert!((small / big - 5.0).abs() < 0.05, "scale ratio {} (expected 5): {k:?}", small / big);
}

#[test]
fn a_mesh_without_uvs_keeps_the_unit_scale() {
    let mut mesh = SkinnedMesh { parts: vec!["body".into()], ..Default::default() };
    square(&mut mesh, 0.0, [0.0, 0.0], 0.0);
    assert!(uv_surface_scale(&mesh).iter().all(|v| *v == 1.0));
}
