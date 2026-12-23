//! End-to-end checks of the canonical pipeline that need no GPU: identical inputs give identical documents,
//! events replay to the same state and tampering is detected, and a package round-trips.

use serde_json::{json, Value};
use std::path::PathBuf;
use thrum_gen_core::{canonical_bytes, fx};
use thrum_gen_runtime::creature::{self, EventInput};
use thrum_gen_runtime::{run, Session};

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear(); // built-in species only, independent of the working directory
    s
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ontogen-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn p(path: &std::path::Path) -> String {
    path.display().to_string()
}

fn ev(json: Value) -> Vec<EventInput> {
    creature::parse_event_inputs(json).unwrap()
}

fn swim_and_wait() -> Value {
    json!([
        { "type": "activity", "params": { "activity": "swimming", "intensity": 1.0, "duration": 60 } },
        { "type": "time_advance", "params": { "ticks": 100 } },
        { "type": "activity", "params": { "activity": "swimming", "intensity": 1.0, "duration": 60 } },
        { "type": "time_advance", "params": { "ticks": 100 } },
        { "type": "activity", "params": { "activity": "swimming", "intensity": 1.0, "duration": 60 } },
        { "type": "time_advance", "params": { "ticks": 100 } }
    ])
}

#[test]
fn same_inputs_reproduce_identical_documents_and_other_seeds_differ() {
    let s = session();
    let (species, _) = s.load_species("quadruped").unwrap();
    let a = creature::generate(&species, 42, "t").unwrap();
    let b = creature::generate(&species, 42, "t").unwrap();
    assert_eq!(canonical_bytes(&a).unwrap(), canonical_bytes(&b).unwrap());
    let c = creature::generate(&species, 43, "t").unwrap();
    assert_ne!(a.hashes.state, c.hashes.state);
    assert_ne!(a.creature_id, c.creature_id);
    assert_ne!(a.genome, c.genome);
    // Identity does not depend on who created the document.
    let d = creature::generate(&species, 42, "someone-else").unwrap();
    assert_eq!(a.hashes.state, d.hashes.state);
    assert_eq!(a.creature_id, d.creature_id);
}

#[test]
fn events_then_replay_reproduce_state_and_tampering_is_detected() {
    let s = session();
    let (species, _) = s.load_species("quadruped").unwrap();
    let mut doc = creature::generate(&species, 42, "t").unwrap();
    let before = doc.hashes.state.clone();
    let report = creature::apply_events(&mut doc, ev(swim_and_wait()), false, "test").unwrap();
    assert_eq!(report.applied.len(), 6);
    assert_eq!(report.tick_after, 300);
    assert_ne!(doc.hashes.state, before);
    assert!(report.phenotype_changes.contains_key("tail_flatten"));

    let (rebuilt, verdict) = creature::replay(&doc).unwrap();
    assert!(verdict.verified, "{:?}", verdict.mismatches);
    assert_eq!(rebuilt.hashes.state, doc.hashes.state);

    // Any edit of canonical state without the matching history is caught.
    let mut tampered = doc.clone();
    tampered.development.adaptations.insert("aquatic".into(), fx(0.01));
    let (_, verdict) = creature::replay(&tampered).unwrap();
    assert!(!verdict.verified && !verdict.state_matches);
    let mut tampered = doc.clone();
    tampered.genome.traits.insert("leg_length".into(), fx(0.123));
    assert!(!creature::replay(&tampered).unwrap().1.genome_matches);
}

#[test]
fn package_round_trip_preserves_state_provenance_and_reproduces_geometry() {
    let dir = temp("package");
    let mut s = session();
    let creature_path = p(&dir.join("c.json"));
    run(&mut s, "generate", json!({ "species": "quadruped", "seed": 42, "out": creature_path })).unwrap();
    run(&mut s, "event.apply", json!({ "creature": creature_path, "events": swim_and_wait(), "out": creature_path })).unwrap();
    let advanced = run(&mut s, "advance", json!({ "creature": creature_path, "ticks": 200, "out": creature_path })).unwrap();
    let state_hash = advanced["creature"]["state_hash"].clone();

    for (format, target) in [("dir", dir.join("pkg")), ("bundle", dir.join("pkg.zip"))] {
        let exported = run(
            &mut s,
            "export",
            json!({ "creature": creature_path, "format": format, "out": p(&target), "quality": "low", "texture_size": 64, "screenshots": false, "animations": ["walk", "idle"] }),
        )
        .unwrap();
        assert_eq!(exported["state_hash"], state_hash);
        let paths: Vec<&str> = exported["manifest"]["artifacts"].as_array().unwrap().iter().map(|a| a["path"].as_str().unwrap()).collect();
        for needed in [
            "creature.json",
            "species.json",
            "events.ndjson",
            "current.glb",
            "stages/infant.glb",
            "stages/juvenile.glb",
            "stages/adolescent.glb",
            "assets/gen/schemas/creature.schema.json",
        ] {
            assert!(paths.contains(&needed), "{format}: {needed} missing from {paths:?}");
        }
        assert_eq!(exported["current"]["validation"]["valid"], json!(true), "{}", exported["current"]["validation"]);

        // A clean runtime reconstructs the creature, its hash, its mesh and its rig.
        let mut clean = session();
        let out = p(&dir.join(format!("imported-{format}.json")));
        let imported = run(&mut clean, "import", json!({ "path": p(&target), "out": out })).unwrap();
        assert_eq!(imported["verified"], json!(true));
        assert_eq!(imported["creature"]["state_hash"], state_hash);
        let replayed = run(&mut clean, "replay", json!({ "creature": out, "verify": true, "geometry": true })).unwrap();
        assert_eq!(replayed["geometry"]["geometry_matches"], json!(true), "{replayed}");
        assert_eq!(replayed["geometry"]["rig_matches"], json!(true));
        let doc = clean.load_creature(&out).unwrap();
        assert_eq!(doc.inline_events().unwrap().len(), 7);
        assert!(doc.provenance.imported_from.is_some());
        assert!(doc.provenance.operations.iter().any(|o| o.starts_with("generate:")));
        assert_eq!(run(&mut clean, "validate", json!({ "package": p(&target) })).unwrap()["valid"], json!(true));
    }

    // A standalone GLB imports as an external asset with no invented history.
    let glb = p(&dir.join("c.glb"));
    let exported = run(&mut s, "export", json!({ "creature": creature_path, "format": "glb", "out": glb, "quality": "low", "texture_size": 64 })).unwrap();
    assert_eq!(exported["validation"]["valid"], json!(true), "{}", exported["validation"]);
    assert!(exported["animations"].as_array().unwrap().len() >= 6);
    let asset = run(&mut session(), "import", json!({ "path": glb })).unwrap();
    assert_eq!(asset["kind"], "glb");
    assert_eq!(asset["has_developmental_history"], json!(false));
    assert_eq!(asset["rig"]["bones"], exported["bones"]);
    // The GLB carries the creature's identity under the metadata contract (docs/export.md).
    let origin = &asset["ontogen_origin"];
    let doc = s.load_creature(&creature_path).unwrap();
    assert!(thrum_gen_export::validate_metadata(origin).is_empty(), "{:?}", thrum_gen_export::validate_metadata(origin));
    assert_eq!(origin["creature_id"], json!(doc.creature_id));
    assert_eq!(origin["genotype"]["hash"], json!(doc.hashes.genome));
    assert_eq!(origin["development"]["events_hash"], json!(doc.events.hash));
    assert_eq!(origin["development"]["tick"], json!(doc.development.tick));
    assert_eq!(origin["seed"], json!("42"));
    let _ = std::fs::remove_dir_all(dir);
}
