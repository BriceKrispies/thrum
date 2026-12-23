mod common;

use thrum_gen::{set_param, GenError, Generator};

#[test]
fn params_are_bounded_and_unique() {
    let mut gen = Generator::new(common::asset_root());
    let base = common::cheap_spec("quadruped", 42);
    let params = gen.params(&base).expect("params resolve");
    assert!(!params.is_empty(), "creature exposes parameters");
    for p in &params {
        assert!(p.min <= p.value && p.value <= p.max, "{} = {} outside [{}, {}]", p.path, p.value, p.min, p.max);
    }
    let mut paths: Vec<&str> = params.iter().map(|p| p.path.as_str()).collect();
    let count = paths.len();
    paths.sort_unstable();
    paths.dedup();
    assert_eq!(paths.len(), count, "parameter paths are unique");
}

#[test]
fn set_param_checks_path_and_bounds() {
    let mut gen = Generator::new(common::asset_root());
    let base = common::cheap_spec("quadruped", 42);

    let unknown = set_param(&mut gen, &base, "genome.no_such_trait", 0.5);
    assert!(matches!(unknown, Err(GenError::UnknownParam(_))), "unknown path is refused");

    let too_big = set_param(&mut gen, &base, "material.roughness", 1.5);
    assert!(matches!(too_big, Err(GenError::OutOfBounds { .. })), "value above max is refused");

    let out = set_param(&mut gen, &base, "material.roughness", 0.3).expect("valid value");
    assert!(base.overrides.is_empty(), "input spec is untouched");
    assert_eq!(out.overrides.len(), 1, "exactly one override is set");
    assert_eq!(out.overrides.get("material.roughness"), Some(&0.3));
    assert_eq!(out.seed, base.seed);
}
