//! Sampling, constraint and inheritance behaviour.

use thrum_gen_core::expr::eval_str;
use thrum_gen_core::species::SpeciesDefinition;
use thrum_gen_core::{Fx, Genome};
use thrum_gen_genetics::{generate_genome, inherit, validate_genome};

fn example() -> SpeciesDefinition {
    serde_json::from_str(include_str!("../../../assets/gen/species/quadruped.json")).expect("example species parses")
}

/// Resolves `trait.<id>` against a genome, as the constraint evaluator does.
fn env(g: &Genome) -> impl Fn(&str) -> Option<Fx> + '_ {
    move |name: &str| name.strip_prefix("trait.").and_then(|id| g.traits.get(id).copied())
}

#[test]
fn same_seed_gives_equal_genomes_and_different_seeds_differ() {
    let sp = example();
    assert_eq!(generate_genome(&sp, 7).unwrap(), generate_genome(&sp, 7).unwrap());
    assert_ne!(generate_genome(&sp, 1).unwrap(), generate_genome(&sp, 2).unwrap());
}

#[test]
fn example_genomes_are_valid_and_satisfy_every_constraint() {
    let sp = example();
    assert_eq!(sp.trait_constraints.len(), 4);
    for seed in 0..500 {
        let g = generate_genome(&sp, seed).unwrap();
        assert!(validate_genome(&sp, &g).is_empty(), "seed {seed} produced an invalid genome");
        for c in &sp.trait_constraints {
            let v = g.traits[&c.trait_id];
            if let Some(src) = &c.min {
                let lo = eval_str(src, &env(&g)).unwrap();
                assert!(v >= lo, "seed {seed}: `{}` = {v} below {lo}", c.trait_id);
            }
            if let Some(src) = &c.max {
                let hi = eval_str(src, &env(&g)).unwrap();
                assert!(v <= hi, "seed {seed}: `{}` = {v} above {hi}", c.trait_id);
            }
        }
    }
}

#[test]
fn full_heritability_child_lies_between_parents_before_constraints() {
    let mut sp = example();
    sp.trait_constraints.clear();
    for t in sp.traits.values_mut() {
        t.heritability = Fx::ONE;
    }
    for seed in 0..50 {
        let a = generate_genome(&sp, seed).unwrap();
        let b = generate_genome(&sp, seed + 1000).unwrap();
        let child = inherit(&sp, &a, &b, seed).unwrap();
        assert_eq!(child, inherit(&sp, &a, &b, seed).unwrap(), "seed {seed} is not deterministic");
        // Shape axes are redrawn from the inherited families with jitter, so only ordinary traits are bounded by the parents.
        for (id, v) in child.traits.iter().filter(|(id, _)| !id.starts_with("shape.")) {
            let (x, y) = (a.traits[id], b.traits[id]);
            assert!(*v >= x.min(y) && *v <= x.max(y), "trait `{id}` = {v} outside parents {x} and {y}");
        }
    }
}
