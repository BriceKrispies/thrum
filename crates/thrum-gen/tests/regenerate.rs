mod common;

use thrum_gen::{set_param, GenParam, GenSpec, Generator};

fn find_param(gen: &mut Generator, spec: &GenSpec, path: &str) -> GenParam {
    gen.params(spec).expect("params resolve").into_iter().find(|p| p.path == path).expect("parameter exists")
}

#[test]
fn material_change_reruns_textures_only() {
    let mut gen = Generator::new(common::asset_root());
    let base = common::cheap_spec("quadruped", 42);
    let first = gen.generate(&base).expect("generate");

    let roughness = find_param(&mut gen, &base, "material.roughness");
    let new_value = if roughness.value > 0.5 { roughness.value - 0.25 } else { roughness.value + 0.25 };
    let changed = set_param(&mut gen, &base, "material.roughness", new_value).expect("valid material value");
    let second = gen.regenerate(&first, &changed).expect("regenerate");

    assert!(second.timings.contains_key("textures"), "textures stage ran");
    assert!(!second.timings.contains_key("mesh"), "mesh was reused");
    assert!(!second.timings.contains_key("anatomy"), "anatomy was reused");
    assert_eq!(second.mesh.positions, first.mesh.positions);
    assert_eq!(second.mesh.indices, first.mesh.indices);
}

#[test]
fn genome_shape_change_reruns_mesh() {
    let mut gen = Generator::new(common::asset_root());
    let base = common::cheap_spec("quadruped", 42);
    let first = gen.generate(&base).expect("generate");

    let trait_param = gen.params(&base).expect("params resolve").into_iter().find(|p| p.group == "genome").expect("a genome trait");
    let mid = (trait_param.min + trait_param.max) / 2.0;
    let new_value = if trait_param.value > mid { trait_param.min } else { trait_param.max };
    let changed = set_param(&mut gen, &base, &trait_param.path, new_value).expect("valid trait value");
    let second = gen.regenerate(&first, &changed).expect("regenerate");

    assert!(second.timings.contains_key("mesh"), "mesh stage ran after a genome change");
}
