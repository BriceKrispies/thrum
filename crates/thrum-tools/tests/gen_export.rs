//! Tests for the generated-creature export path: GLB through `thrum-gen-export`, and interchange
//! packages. GPU-free: they drive the functions in `tools_gen_export` directly.
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thrum_core::def::GeneratorDef;
use thrum_gen_core::has_errors;
use thrum_tools::tools_gen_export::{generate, textured_glb, verify_package, write_package};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn quadruped_42_low() -> GeneratorDef {
    GeneratorDef {
        species: "assets/gen/species/quadruped.json".into(),
        seed: 42,
        events: Value::Null,
        art: None,
        profile: None,
        quality: Some("low".into()),
        texture_size: Some(256),
        overrides: BTreeMap::new(),
        document: None,
    }
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-gen-export-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn generated_quadruped_exports_a_glb_with_skin_texture_and_uvs() {
    let generated = generate(&quadruped_42_low(), &repo_root()).expect("generate quadruped seed 42");
    let bytes = textured_glb(&generated, "quadruped-42").expect("textured GLB");

    let gltf = gltf::Gltf::from_slice(&bytes).expect("the GLB parses with the gltf crate");
    let doc = gltf.document;
    assert_eq!(doc.skins().count(), 1, "one skin");
    assert!(doc.images().count() >= 1, "at least one embedded image");

    let mut has_uvs = false;
    for mesh in doc.meshes() {
        for primitive in mesh.primitives() {
            if primitive.get(&gltf::Semantic::TexCoords(0)).is_some() {
                has_uvs = true;
            }
        }
    }
    assert!(has_uvs, "the mesh carries TEXCOORD_0");
}

#[test]
fn generated_quadruped_package_verifies() {
    let generated = generate(&quadruped_42_low(), &repo_root()).expect("generate quadruped seed 42");
    let dir = scratch_dir("verify");
    write_package(&generated, &dir, false).expect("write package directory");

    let diagnostics = verify_package(&dir);
    assert!(!has_errors(&diagnostics), "a fresh package has no errors: {diagnostics:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn package_with_one_changed_byte_fails_verification() {
    let generated = generate(&quadruped_42_low(), &repo_root()).expect("generate quadruped seed 42");
    let dir = scratch_dir("tamper");
    write_package(&generated, &dir, false).expect("write package directory");

    let glb = dir.join("current.glb");
    let mut bytes = std::fs::read(&glb).expect("read current.glb");
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x01;
    std::fs::write(&glb, &bytes).expect("write the altered GLB");

    let diagnostics = verify_package(&dir);
    assert!(has_errors(&diagnostics), "a package with a changed byte must fail verification");
    let _ = std::fs::remove_dir_all(&dir);
}
