//! Species and genome validation: the example is clean, and each broken rule reports its code.

use thrum_gen_core::species::SpeciesDefinition;
use thrum_gen_core::{Diagnostic, Fx};
use thrum_gen_genetics::{generate_genome, validate_genome, validate_species};

fn example() -> SpeciesDefinition {
    serde_json::from_str(include_str!("../../../assets/gen/species/quadruped.json")).expect("example species parses")
}

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|x| x.code.as_str()).collect()
}

/// Break the example with `mutate` and check that validation reports `code`.
fn broken(code: &str, mutate: impl FnOnce(&mut SpeciesDefinition)) {
    let mut sp = example();
    mutate(&mut sp);
    let d = validate_species(&sp);
    assert!(codes(&d).contains(&code), "expected `{code}`, got {:?}", codes(&d));
}

#[test]
fn example_species_is_clean() {
    assert!(validate_species(&example()).is_empty());
}

#[test]
fn trait_with_min_above_max_is_reported() {
    broken("species.trait_range", |s| {
        let t = s.traits.get_mut("body_size").expect("trait exists");
        t.min = Fx::ONE;
        t.max = Fx::ZERO;
    });
}

#[test]
fn genome_with_missing_unknown_and_out_of_range_traits_is_reported() {
    let sp = example();
    let mut g = generate_genome(&sp, 3).unwrap();
    g.traits.remove("girth");
    g.traits.insert("stray".into(), Fx::ZERO);
    g.traits.insert("body_size".into(), Fx::from_int(2));
    let d = validate_genome(&sp, &g);
    let c = codes(&d);
    assert_eq!(c.len(), 3, "{c:?}");
    assert!(c.contains(&"genome.missing_trait"));
    assert!(c.contains(&"genome.unknown_trait"));
    assert!(c.contains(&"genome.out_of_range"));
}
