//! Art direction as a session input: it restyles geometry and never changes canonical state.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use thrum_gen_runtime::{run, Session};

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s.art_dirs.clear();
    s
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ontogen-organism-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn p(path: &Path) -> String {
    path.display().to_string()
}

fn handle(v: &Value) -> String {
    v["handle"].as_str().unwrap().to_string()
}

fn default_art() -> Value {
    serde_json::from_str(thrum_gen_runtime::session::BUILTIN_ART[0].1).unwrap()
}

fn write_art(path: &Path, edit: impl FnOnce(&mut Value)) {
    let mut v = default_art();
    edit(&mut v);
    std::fs::write(path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect()
}

// ------------------------------------------------------------------ art direction

#[test]
fn art_direction_restyles_geometry_but_never_canonical_state() {
    let dir = temp("art");
    let mut s = session();
    let c = handle(&run(&mut s, "generate", json!({ "species": "quadruped", "seed": 7 })).unwrap());
    let shown = run(&mut s, "art.show", json!({})).unwrap();
    assert_eq!((shown["active"]["id"].as_str(), shown["active"]["source"].as_str()), (Some("storybook"), Some("builtin:default")));
    assert!(names(&shown["available"]).contains(&"default"));
    let original = s.load_creature(&c).unwrap();
    let base = run(&mut s, "mesh.stats", json!({ "creature": c, "quality": "low" })).unwrap();

    let big = dir.join("big.json");
    write_art(&big, |v| {
        v["id"] = json!("big");
        v["values"]["proportion"]["head"] = json!(1.7);
        v["values"]["proportion"]["limb_girth"] = json!(1.5);
    });

    // A call can use an art direction of its own; it does not outlive the call.
    let once = run(&mut s, "mesh.stats", json!({ "creature": c, "quality": "low", "art": p(&big) })).unwrap();
    assert_ne!(once["geometry_hash"], base["geometry_hash"]);
    assert_ne!(once["anatomy_hash"], base["anatomy_hash"]);
    let after_call = run(&mut s, "mesh.stats", json!({ "creature": c, "quality": "low" })).unwrap();
    assert_eq!(after_call["geometry_hash"], base["geometry_hash"]);
    assert_eq!(run(&mut s, "art.show", json!({})).unwrap()["active"]["id"], "storybook");
    assert_eq!(run(&mut s, "art.show", json!({ "art": p(&big) })).unwrap()["art"]["id"], "big", "inspecting does not activate");
    assert_eq!(run(&mut s, "art.show", json!({})).unwrap()["active"]["id"], "storybook");

    // Setting it changes every later synthesis, and exactly the derived resources the dependency graph names.
    let set = run(&mut s, "art.set", json!({ "art": p(&big) })).unwrap();
    assert_eq!(set["changed"], json!(true));
    let invalidated = names(&set["invalidated"]);
    for needed in ["anatomy", "mesh", "rig", "skin_weights", "animation_clips", "textures", "gpu_geometry", "gpu_textures"] {
        assert!(invalidated.contains(&needed), "{needed} in {invalidated:?}");
    }
    for untouched in ["genome", "development_state", "phenotype", "animation_params", "material_descriptor"] {
        assert!(!invalidated.contains(&untouched), "{untouched} in {invalidated:?}");
    }
    assert_eq!(run(&mut s, "art.show", json!({})).unwrap()["active"]["id"], "big");
    let restyled = run(&mut s, "mesh.stats", json!({ "creature": c, "quality": "low" })).unwrap();
    assert_eq!(restyled["geometry_hash"], once["geometry_hash"]);

    // The creature itself is untouched and still reproduces from its history.
    let now = s.load_creature(&c).unwrap();
    assert_eq!((&now.genome, &now.development, &now.hashes.state), (&original.genome, &original.development, &original.hashes.state));
    assert_eq!(run(&mut s, "replay", json!({ "creature": c, "verify": true })).unwrap()["verified"], json!(true));

    // Recorded geometry hashes are those under the built-in art direction, whatever the session uses.
    let builtin_medium = {
        let mut fresh = session();
        let h = handle(&run(&mut fresh, "generate", json!({ "species": "quadruped", "seed": 7 })).unwrap());
        run(&mut fresh, "mesh.stats", json!({ "creature": h })).unwrap()["geometry_hash"].clone()
    };
    run(&mut s, "mesh.stats", json!({ "creature": c, "quality": "low", "record": true, "out": "mem:recorded" })).unwrap();
    assert_eq!(json!(s.load_creature("mem:recorded").unwrap().hashes.geometry), builtin_medium);

    // Invalid or unknown art directions change nothing.
    let bad = dir.join("bad.json");
    write_art(&bad, |v| v["schema"] = json!("ontogen.art/0"));
    assert_eq!(run(&mut s, "art.set", json!({ "art": p(&bad) })).unwrap_err().code, "art.invalid");
    std::fs::write(dir.join("garbled.json"), "{ nope").unwrap();
    assert_eq!(run(&mut s, "art.set", json!({ "art": p(&dir.join("garbled.json")) })).unwrap_err().code, "art.parse");
    assert_eq!(run(&mut s, "art.set", json!({ "art": "nowhere" })).unwrap_err().code, "art.not_found");
    assert_eq!(run(&mut s, "mesh.stats", json!({ "creature": c, "quality": "low", "art": p(&bad) })).unwrap_err().code, "art.invalid");
    assert_eq!(run(&mut s, "art.show", json!({})).unwrap()["active"]["id"], "big");

    // The built-in one is back by name.
    run(&mut s, "art.set", json!({ "art": "default" })).unwrap();
    assert_eq!(run(&mut s, "mesh.stats", json!({ "creature": c, "quality": "low" })).unwrap()["geometry_hash"], base["geometry_hash"]);
    let _ = std::fs::remove_dir_all(dir);
}
