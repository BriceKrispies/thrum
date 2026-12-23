mod common;

use thrum_gen::{Generator, Severity};

#[test]
fn quadruped_generates_consistent_buffers() {
    let mut gen = Generator::new(common::asset_root());
    let spec = common::cheap_spec("quadruped", 42);
    let g = gen.generate(&spec).expect("quadruped generates");

    let n = g.mesh.positions.len();
    assert!(n > 0, "mesh has vertices");
    assert!(!g.mesh.indices.is_empty(), "mesh has indices");
    assert_eq!(g.mesh.indices.len() % 3, 0, "indices form triangles");
    assert!(g.mesh.indices.iter().all(|&i| (i as usize) < n), "indices in range");
    assert_eq!(g.mesh.uvs.len(), n);
    assert_eq!(g.mesh.tangents.len(), n);
    assert_eq!(g.mesh.normals.len(), n);
    assert_eq!(g.mesh.joints.len(), n);
    assert_eq!(g.mesh.weights.len(), n);
    assert!(!g.rig.bones.is_empty(), "rig has bones");
    for (i, w) in g.mesh.weights.iter().enumerate() {
        let sum: f32 = w.iter().sum();
        assert!((sum - 1.0).abs() < 1e-3, "vertex {i} weights sum to {sum}");
    }

    let size = spec.texture_size;
    assert_eq!((g.textures.base_color.width, g.textures.base_color.height), (size, size));
    assert_eq!((g.textures.metallic_roughness.width, g.textures.metallic_roughness.height), (size, size));
    assert_eq!((g.textures.normal.width, g.textures.normal.height), (size, size));
    let fur = &g.textures.fur;
    assert!(
        fur.width == fur.height && fur.rgba.len() == (fur.width * fur.height * 4) as usize,
        "fur map is square with a full pixel buffer (its size is derived from the texture size, not equal to it)"
    );

    let errors: Vec<_> = g.diagnostics.iter().filter(|d| d.severity == Severity::Error).collect();
    assert!(errors.is_empty(), "no error-level diagnostics: {errors:?}");
}

#[test]
fn generation_is_deterministic_across_generators() {
    let spec = common::cheap_spec("quadruped", 42);
    let a = Generator::new(common::asset_root()).generate(&spec).expect("first generation");
    let b = Generator::new(common::asset_root()).generate(&spec).expect("second generation");

    assert_eq!(a.mesh.positions, b.mesh.positions);
    assert_eq!(a.mesh.indices, b.mesh.indices);
    assert_eq!(a.textures.base_color.rgba, b.textures.base_color.rgba);
}
