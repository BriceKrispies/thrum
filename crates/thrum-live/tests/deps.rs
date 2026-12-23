use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use thrum_live::{creature_graph, DepGraph, LiveError};

fn position(order: &[String], name: &str) -> usize {
    order.iter().position(|n| n == name).unwrap_or_else(|| panic!("{name} missing from {order:?}"))
}

#[test]
fn materials_change_dirties_only_paint_look_and_gpu_mesh() {
    let mut graph = creature_graph();
    let record = graph.invalidate(&["def.materials"], "materials edited").expect("invalidate");

    assert_eq!(record.dirty, vec!["paint", "look", "gpu_mesh"]);
    assert!(position(&record.dirty, "paint") < position(&record.dirty, "gpu_mesh"));
    assert_eq!(record.untouched, vec!["blueprint", "mind_config", "motor_rig", "policy", "skeleton", "skin_weights", "surface"]);
    for name in ["blueprint", "surface", "skeleton", "skin_weights", "motor_rig", "policy", "mind_config"] {
        assert!(!graph.is_dirty(name), "{name} should be untouched");
    }
    assert!(graph.is_dirty("paint") && graph.is_dirty("look") && graph.is_dirty("gpu_mesh"));
}

#[test]
fn morphology_change_rebuilds_blueprint_first_and_gpu_mesh_last() {
    let mut graph = creature_graph();
    let record = graph.invalidate(&["def.morphology"], "body edited").expect("invalidate");

    let expected = ["blueprint", "surface", "skeleton", "skin_weights", "paint", "look", "gpu_mesh", "motor_rig"];
    assert_eq!(record.dirty.len(), expected.len());
    for name in expected {
        assert!(record.dirty.iter().any(|d| d == name), "{name} missing");
    }
    assert_eq!(record.dirty[0], "blueprint");
    let gpu = position(&record.dirty, "gpu_mesh");
    assert!(gpu > position(&record.dirty, "skin_weights"));
    assert!(gpu > position(&record.dirty, "paint"));
    assert_eq!(record.untouched, vec!["mind_config", "policy"]);
    assert!(!graph.is_dirty("policy"));
    assert!(!graph.is_dirty("mind_config"));
}

#[test]
fn personality_and_behaviour_changes_are_isolated() {
    let mut graph = creature_graph();
    let personality = graph.invalidate(&["def.personality"], "mind").expect("invalidate");
    assert_eq!(personality.dirty, vec!["mind_config"]);

    let mut graph = creature_graph();
    let behavior = graph.invalidate(&["def.behavior"], "policy").expect("invalidate");
    assert_eq!(behavior.dirty, vec!["policy"]);
}

#[test]
fn mark_built_clears_dirty_and_counts_builds() {
    let mut graph = creature_graph();
    graph.invalidate(&["def.behavior"], "policy").expect("invalidate");
    assert!(graph.is_dirty("policy"));
    assert_eq!(graph.dirty(), vec!["policy"]);

    graph.mark_built("policy", 1.5).expect("build");
    assert!(!graph.is_dirty("policy"));
    assert!(graph.dirty().is_empty());

    let described = graph.describe();
    let policy = described["nodes"].as_array().and_then(|nodes| nodes.iter().find(|n| n["name"] == "policy")).expect("policy node");
    assert_eq!(policy["builds"], 1);
    assert_eq!(policy["dirty"], false);
}

#[test]
fn unknown_and_duplicate_names_are_errors() {
    let mut graph = creature_graph();
    assert!(matches!(graph.invalidate(&["nope"], "x"), Err(LiveError::UnknownNode(_))));
    assert!(matches!(graph.mark_built("nope", 1.0), Err(LiveError::UnknownNode(_))));
    assert!(matches!(graph.derived("policy2", &["missing"]), Err(LiveError::UnknownNode(_))));
    assert!(matches!(graph.source("blueprint"), Err(LiveError::DuplicateNode(_))));
    assert!(matches!(graph.derived("blueprint", &["def.morphology"]), Err(LiveError::DuplicateNode(_))));
    assert!(matches!(graph.mark_built("def.motor", 1.0), Err(LiveError::Invalid(_))));
}

#[test]
fn dependents_are_transitive_and_in_build_order() {
    let graph = creature_graph();
    assert_eq!(graph.dependents("blueprint"), vec!["surface", "skeleton", "skin_weights", "paint", "look", "gpu_mesh", "motor_rig"]);
    assert!(graph.dependents("unknown").is_empty());
}

#[test]
fn invalidation_log_records_events_in_order() {
    let mut graph = creature_graph();
    graph.invalidate(&["def.behavior"], "first").expect("invalidate");
    graph.invalidate(&["def.motor"], "second").expect("invalidate");
    let log = graph.log();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].reason, "first");
    assert_eq!(log[1].reason, "second");
    assert!(log[0].seq < log[1].seq);
}

/// Dependency lists of a random DAG: node `i` depends only on nodes below it.
fn dag_strategy() -> impl Strategy<Value = (Vec<Vec<usize>>, Vec<bool>)> {
    (1usize..24).prop_flat_map(|n| (prop::collection::vec(prop::collection::vec(any::<u8>(), 0..6), n), prop::collection::vec(any::<bool>(), n))).prop_map(
        |(raw_deps, changed)| {
            let deps = raw_deps
                .into_iter()
                .enumerate()
                .map(|(i, bytes)| {
                    let set: BTreeSet<usize> = if i == 0 { BTreeSet::new() } else { bytes.into_iter().map(|b| usize::from(b) % i).collect() };
                    set.into_iter().collect()
                })
                .collect();
            (deps, changed)
        },
    )
}

/// Every node that reaches a changed node through at least one dependency edge.
fn reference_dirty(deps: &[Vec<usize>], changed: &[bool]) -> BTreeSet<usize> {
    let mut dirty = BTreeSet::new();
    for node in 0..deps.len() {
        let mut stack: Vec<usize> = deps[node].clone();
        let mut seen = BTreeSet::new();
        let mut hit = false;
        while let Some(dep) = stack.pop() {
            if !seen.insert(dep) {
                continue;
            }
            if changed[dep] {
                hit = true;
                break;
            }
            stack.extend(deps[dep].iter().copied());
        }
        if hit {
            dirty.insert(node);
        }
    }
    dirty
}

proptest! {
    #[test]
    fn dirty_set_follows_transitive_dependencies((deps, changed) in dag_strategy()) {
        let names: Vec<String> = (0..deps.len()).map(|i| format!("n{i}")).collect();
        let mut graph = DepGraph::new();
        for (i, node_deps) in deps.iter().enumerate() {
            if node_deps.is_empty() {
                graph.source(&names[i]).expect("source");
            } else {
                let refs: Vec<&str> = node_deps.iter().map(|&d| names[d].as_str()).collect();
                graph.derived(&names[i], &refs).expect("derived");
            }
        }

        let changed_names: Vec<&str> = (0..deps.len())
            .filter(|&i| changed[i])
            .map(|i| names[i].as_str())
            .collect();
        let record = graph.invalidate(&changed_names, "prop").expect("invalidate");

        let expected = reference_dirty(&deps, &changed);
        let expected_names: BTreeSet<String> = expected.iter().map(|&i| names[i].clone()).collect();
        let actual: BTreeSet<String> = record.dirty.iter().cloned().collect();
        prop_assert_eq!(&actual, &expected_names);
        prop_assert_eq!(record.dirty.len(), actual.len());

        let index: BTreeMap<&str, usize> = record
            .dirty
            .iter()
            .enumerate()
            .map(|(pos, name)| (name.as_str(), pos))
            .collect();
        for &node in &expected {
            for &dep in &deps[node] {
                if let Some(&dep_pos) = index.get(names[dep].as_str()) {
                    prop_assert!(dep_pos < index[names[node].as_str()]);
                }
            }
        }

        for (i, name) in names.iter().enumerate() {
            prop_assert_eq!(graph.is_dirty(name), expected.contains(&i));
        }
    }
}
