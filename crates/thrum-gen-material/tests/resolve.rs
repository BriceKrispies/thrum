use std::collections::BTreeMap;
use thrum_gen_core::species::MarkingDef;
use thrum_gen_core::{fx, DevelopmentState, Fx, SpeciesDefinition};
use thrum_gen_material::resolve_material;

const SPECIES: &str = include_str!("../../../assets/gen/species/quadruped.json");

fn species() -> SpeciesDefinition {
    serde_json::from_str(SPECIES).expect("example species parses")
}

/// Environment returning the given values and zero for every other name.
fn env_of(vals: &[(&str, f64)]) -> impl Fn(&str) -> Option<Fx> {
    let map: BTreeMap<String, Fx> = vals.iter().map(|(k, v)| (k.to_string(), fx(*v))).collect();
    move |n| Some(map.get(n).copied().unwrap_or(Fx::ZERO))
}

#[test]
fn same_seed_gives_equal_descriptor() {
    let sp = species();
    let env = env_of(&[]);
    let a = resolve_material(&sp, 77, &env, &DevelopmentState::default()).unwrap();
    let b = resolve_material(&sp, 77, &env, &DevelopmentState::default()).unwrap();
    assert_eq!(a, b);
}

#[test]
fn species_without_palettes_is_an_error() {
    let mut sp = species();
    sp.material.palettes.clear();
    let err = resolve_material(&sp, 1, &env_of(&[]), &DevelopmentState::default()).unwrap_err();
    assert_eq!(err.code, "material.no_palette");
}

fn marking(program: &str, chance: &str, strength: &str, excludes: &[&str]) -> MarkingDef {
    MarkingDef {
        program: program.to_string(),
        chance: chance.to_string(),
        strength: strength.to_string(),
        color: String::new(),
        excludes: excludes.iter().map(|s| s.to_string()).collect(),
    }
}

fn with_markings(defs: Vec<MarkingDef>) -> SpeciesDefinition {
    let mut sp = species();
    sp.material.markings = defs;
    sp
}

fn marking_rules(d: &thrum_gen_core::MaterialDescriptor) -> Vec<&thrum_gen_core::ResolvedRegionRule> {
    d.region_rules.iter().filter(|r| r.select.starts_with("marking:")).collect()
}

#[test]
fn a_marking_is_absent_at_chance_zero_and_present_at_chance_one() {
    let st = DevelopmentState::default();
    let never = with_markings(vec![marking("saddle", "0", "0.5", &[])]);
    let always = with_markings(vec![marking("saddle", "1", "0.5", &[])]);
    let mut from_t = std::collections::BTreeSet::new();
    for seed in 0..50u64 {
        let a = resolve_material(&never, seed, &env_of(&[]), &st).unwrap();
        assert!(marking_rules(&a).is_empty(), "seed {seed}");
        let b = resolve_material(&always, seed, &env_of(&[]), &st).unwrap();
        let rules = marking_rules(&b);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].select, "marking:saddle");
        assert_eq!(rules[0].strength, fx(0.5));
        assert!(rules[0].from_t >= Fx::ZERO && rules[0].from_t < Fx::ONE);
        assert_eq!(rules[0].roughness, None);
        from_t.insert(rules[0].from_t.raw());
    }
    assert!(from_t.len() > 40, "variation values repeat: {}", from_t.len());
}

#[test]
fn an_unknown_marking_program_is_an_error() {
    let sp = with_markings(vec![marking("polka", "1", "1", &[])]);
    let err = resolve_material(&sp, 1, &env_of(&[]), &DevelopmentState::default()).unwrap_err();
    assert_eq!(err.code, "material.marking_program");
}
