//! Pinned anatomy graphs: the compiled graph of a fixed set of individuals must hash to the
//! values captured from the compile path before the construction library existed. A module move
//! that changes any float shows up here.
//!
//! When a hash is missing or differs, the failure message prints the whole table as computed
//! now, in the format of `tests/data/graph_hashes.txt`.

mod common;

use common::*;
use std::collections::BTreeMap;
use thrum_gen_core::{content_hash, SpeciesDefinition};

const TABLE: &str = include_str!("data/graph_hashes.txt");

/// The individuals: every archetype of both species as adult and young, and the quadruped with
/// the adaptations and features that change its construction (paddles, hooves, horns, crest).
fn individuals() -> Vec<(String, SpeciesDefinition, Spec)> {
    let mut out = Vec::new();
    for sp in [quadruped(), biped()] {
        let short = sp.id.split('.').next().unwrap_or(&sp.id).to_string();
        for (family, values) in families(&sp) {
            for growth in [1.0, 0.35] {
                out.push((format!("{short}.{family}.g{}", (growth * 100.0) as u32), sp.clone(), Spec::adult().growth(growth).shape(&values)));
            }
        }
    }
    let q = quadruped();
    out.push(("quadruped.aquatic".into(), q.clone(), Spec::adult().a("aquatic", 1.0)));
    out.push(("quadruped.highland".into(), q.clone(), Spec::adult().a("highland", 1.0)));
    out.push(("quadruped.horns".into(), q.clone(), Spec::adult().t("horn_potential", 0.9).f("horns").f("crest").f("dorsal_fin")));
    out
}

#[test]
fn compiled_graphs_match_the_hashes_captured_before_the_construction_library() {
    let pinned: BTreeMap<&str, &str> = TABLE.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).filter_map(|l| l.split_once(' ')).collect();
    let mut actual = Vec::new();
    let mut bad = Vec::new();
    for (name, sp, spec) in individuals() {
        let hash = content_hash(&build(&sp, &spec)).expect("a compiled graph hashes").to_string();
        if pinned.get(name.as_str()) != Some(&hash.as_str()) {
            bad.push(name.clone());
        }
        actual.push(format!("{name} {hash}"));
    }
    assert!(bad.is_empty(), "graphs differ from the pinned hashes: {bad:?}\ncurrent table:\n{}\n", actual.join("\n"));
}
