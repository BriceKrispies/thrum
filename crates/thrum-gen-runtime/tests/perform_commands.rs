//! `repertoire.*` and `perform.*` through the command layer, on the built-in quadruped at low
//! quality. Everything but the last test needs no GPU; that one fails with `GPU TEST BLOCKED:`
//! without a Vulkan adapter.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use thrum_gen_runtime::{run, Session};

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s
}

/// A quadruped (seed 7) grown for 400 ticks, as a session handle.
fn creature(s: &mut Session) -> String {
    let c = run(s, "generate", json!({ "species": "quadruped", "seed": 7 })).unwrap()["handle"].as_str().unwrap().to_string();
    run(s, "advance", json!({ "creature": c, "ticks": 400, "out": c })).unwrap();
    c
}

fn example_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/gen/repertoire"))
}

fn repertoire() -> String {
    example_dir().join("creature.repertoire.json").display().to_string()
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-gen-perform-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A flat scene with a crate 3 m ahead of the origin (the body faces +z).
fn scene() -> Value {
    json!({ "id": "yard", "ground": { "kind": "flat", "height": 0 }, "surfaces": [],
        "targets": [{ "id": "crate", "position": [0, 0, 3], "radius": 0.2, "kind": "object" }] })
}

fn investigate() -> Value {
    json!({ "id": "m1", "kind": "investigate", "target": { "kind": "scene", "name": "crate" }, "manner": { "caution": 0.4, "urgency": 0.2 } })
}

#[test]
fn every_capability_of_the_example_repertoire_binds_to_the_built_in_quadruped() {
    let mut s = session();
    let c = creature(&mut s);
    let r = run(&mut s, "repertoire.validate", json!({ "repertoire": repertoire(), "creature": c })).unwrap();
    assert_eq!(r["valid"], true, "{}", r["diagnostics"]);
    let caps = r["capabilities"].as_array().unwrap();
    assert_eq!(caps.len(), 7);
    for cap in caps {
        assert_eq!(cap["binds"], true, "{cap}");
    }
}

#[test]
fn pinning_a_pinned_repertoire_changes_no_byte_and_a_stale_pin_is_restored() {
    let mut s = session();
    let dir = temp("pin");
    copy_dir(&example_dir(), &dir);
    let file = dir.join("creature.repertoire.json");
    let before = std::fs::read(&file).unwrap();
    let r = run(&mut s, "repertoire.pin", json!({ "repertoire": file.display().to_string() })).unwrap();
    assert_eq!(r["changed"], 0);
    assert_eq!(r["written"], false);
    assert_eq!(std::fs::read(&file).unwrap(), before);

    // A pin that no longer matches its template is set back to the template's hash.
    let text = String::from_utf8(before.clone()).unwrap();
    let hash = r["pinned"][0]["after"].as_str().unwrap().to_string();
    std::fs::write(&file, text.replace(&hash, &format!("sha256:{}", "0".repeat(64)))).unwrap();
    let r = run(&mut s, "repertoire.pin", json!({ "repertoire": file.display().to_string() })).unwrap();
    assert_eq!(r["changed"], 1);
    assert_eq!(r["written"], true);
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn style_is_neutral_at_half_and_differs_for_a_bold_creature() {
    let mut s = session();
    let c = creature(&mut s);
    let half = json!({ "boldness": 0.5, "sociability": 0.5, "energy": 0.5, "curiosity": 0.5, "calm": 0.5, "affection": 0.5 });
    let neutral = run(&mut s, "perform.style", json!({ "creature": c, "personality": half })).unwrap();
    assert_eq!(neutral["neutral"], true);
    let mut bold_axes = half.clone();
    bold_axes["boldness"] = json!(0.9);
    let bold = run(&mut s, "perform.style", json!({ "creature": c, "personality": bold_axes })).unwrap();
    assert_eq!(bold["neutral"], false);
    let term = |r: &Value, key: &str| r["terms"].as_array().unwrap().iter().find(|t| t["key"] == key).unwrap().clone();
    // `posture` is `1.6 (boldness - 0.5)`: 0.64 at 0.9.
    let posture = term(&bold, "posture");
    assert!((posture["value"].as_f64().unwrap() - 0.64).abs() < 1e-3, "{posture}");
    assert!((posture["axes"]["boldness"].as_f64().unwrap() - 0.64).abs() < 1e-3, "{posture}");
}

#[test]
fn investigating_a_target_from_lying_stands_up_first_and_an_unknown_kind_is_unserved() {
    let mut s = session();
    let c = creature(&mut s);
    let base = json!({ "creature": c, "repertoire": repertoire(), "scene": scene(), "initial": { "posture": "lying" } });
    let mut params = base.clone();
    params["intention"] = investigate();
    let r = run(&mut s, "perform.plan", params).unwrap();
    assert_eq!(r["served"], true, "{r}");
    let steps = r["plan"]["steps"].as_array().unwrap();
    assert_eq!(steps.last().unwrap()["capability"], "investigate_walk");
    assert_eq!(steps[0]["capability"], "stand_up");
    assert_eq!(steps[0]["role"], "bridge");
    let cand = |name: &str| r["candidates"].as_array().unwrap().iter().find(|c| c["capability"] == name).unwrap().clone();
    assert_eq!(cand("investigate_walk")["outcome"]["kind"], "chosen");
    assert_eq!(cand("investigate_walk")["outcome"]["bridges"][0], "stand_up");
    assert_eq!(cand("look_at_thing")["outcome"]["kind"], "not_serving");

    let mut standing = base.clone();
    standing["initial"] = json!({ "posture": "standing" });
    standing["intention"] = investigate();
    let r = run(&mut s, "perform.plan", standing).unwrap();
    assert_eq!(r["plan"]["steps"].as_array().unwrap().len(), 1);

    let mut unknown = base;
    unknown["intention"] = json!({ "id": "m2", "kind": "juggle" });
    let r = run(&mut s, "perform.plan", unknown).unwrap();
    assert_eq!(r["served"], false);
    assert!(!r["unserved"]["reasons"].as_array().unwrap().is_empty());
}

#[test]
fn a_run_repeats_exactly_and_begins_with_started() {
    let mut s = session();
    let c = creature(&mut s);
    let params = json!({ "creature": c, "repertoire": repertoire(), "scene": scene(), "images": false, "duration": 2.0,
        "intentions": [{ "at_s": 0.0, "intention": investigate() }],
        "targets": [{ "at_s": 0.0, "targets": { "crate": [0, 0, 3] } }] });
    let a = run(&mut s, "perform.run", params.clone()).unwrap();
    let b = run(&mut s, "perform.run", params).unwrap();
    assert_eq!(a["frame_digest"], b["frame_digest"]);
    assert_eq!(a["events"], b["events"]);
    assert_eq!(a["events"][0]["kind"], "started");
    assert_eq!(a["events"][0]["intention"], "m1");
    assert_eq!(a["frames"], 240);
}

#[test]
fn a_run_draws_a_sheet_a_map_and_trails() {
    let mut s = session();
    if let Err(e) = run(&mut s, "adapter", json!({})) {
        panic!("GPU TEST BLOCKED: {e}");
    }
    let c = creature(&mut s);
    let dir = temp("sheet");
    let params = json!({ "creature": c, "repertoire": repertoire(), "scene": scene(), "duration": 3.0, "out_dir": dir.display().to_string(),
        "sheet_count": 4, "size": 128, "intentions": [{ "at_s": 0.0, "intention": investigate() }] });
    let r = run(&mut s, "perform.run", params).unwrap();
    for name in ["sheet.png", "map.png", "trails.png", "events.json", "plans.json"] {
        assert!(dir.join(name).is_file(), "{name} was not written: {}", r["files"]);
    }
}
