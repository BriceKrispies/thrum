//! `articulation.*` and `pose.*` through the command layer. Everything but the last test needs
//! no GPU; the last one needs a Vulkan adapter and fails with `GPU TEST BLOCKED:` without one.

use serde_json::{json, Value};
use std::path::PathBuf;
use thrum_gen_runtime::{run, Session};

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s
}

/// A creature of `species` (seed 7) grown for 400 ticks, as a session handle.
fn creature(s: &mut Session, species: &str) -> String {
    let c = run(s, "generate", json!({ "species": species, "seed": 7 })).unwrap()["handle"].as_str().unwrap().to_string();
    run(s, "advance", json!({ "creature": c, "ticks": 400, "out": c })).unwrap();
    c
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|m| m.as_str().or_else(|| m["name"].as_str()).unwrap().to_string()).collect()
}

fn y_of(result: &Value, landmark: &str) -> f64 {
    result["landmarks"][landmark][1].as_f64().unwrap_or_else(|| panic!("no landmark {landmark} in {}", result["landmarks"]))
}

#[test]
fn the_summary_lists_supports_in_girdles_and_is_deterministic() {
    let mut s = session();
    for (species, supports, girdles) in [("quadruped", 4, 2), ("hexapod", 6, 3)] {
        let c = creature(&mut s, species);
        let a = run(&mut s, "articulation.show", json!({ "creature": c })).unwrap();
        assert_eq!(a["supports"].as_array().unwrap().len(), supports, "{species}");
        assert_eq!(a["girdles"].as_array().unwrap().len(), girdles, "{species}");
        assert_eq!(a["counts"]["supports"], supports, "{species}");
        // The same call again, and in a fresh session, gives the same bytes.
        let again = run(&mut s, "articulation.show", json!({ "creature": c })).unwrap();
        assert_eq!(a, again, "{species}");
        let mut fresh = session();
        let c2 = creature(&mut fresh, species);
        assert_eq!(a["signature"], run(&mut fresh, "articulation.show", json!({ "creature": c2 })).unwrap()["signature"], "{species}");
    }
}

#[test]
fn a_serpent_has_no_supports_and_slithers() {
    let mut s = session();
    let c = creature(&mut s, "serpent");
    let a = run(&mut s, "articulation.show", json!({ "creature": c })).unwrap();
    assert!(a["supports"].as_array().unwrap().is_empty());
    assert!(names(&a["modes"]).iter().any(|m| m == "slither"), "{}", a["modes"]);
}

#[test]
fn controls_detail_lists_components_and_hides_joint_controls() {
    let mut s = session();
    let c = creature(&mut s, "quadruped");
    let a = run(&mut s, "articulation.show", json!({ "creature": c, "detail": "controls", "select": "tail", "limit": 100 })).unwrap();
    let rows = a["controls"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let sway = rows[0]["components"].as_array().unwrap().iter().find(|k| k["name"] == "sway").expect("tail:sway");
    assert!(sway["min"].as_f64().unwrap() < 0.0 && sway["max"].as_f64().unwrap() > 0.0);
    let all = run(&mut s, "articulation.show", json!({ "creature": c, "detail": "controls", "limit": 1000 })).unwrap();
    assert!(all["controls"].as_array().unwrap().iter().all(|r| r["kind"] != "joint"));
}

#[test]
fn diff_tells_one_body_from_another() {
    let mut s = session();
    let q = creature(&mut s, "quadruped");
    let same = run(&mut s, "articulation.diff", json!({ "a": q })).unwrap();
    assert_eq!((same["class"].as_str(), same["identical"].as_bool()), (Some("exact"), Some(true)));
    let h = creature(&mut s, "hexapod");
    let other = run(&mut s, "articulation.diff", json!({ "a": q, "b": h })).unwrap();
    assert_eq!(other["class"], "changed");
    assert!(!other["added"].as_array().unwrap().is_empty());
}

#[test]
fn crouching_lowers_the_body_and_keeps_the_feet_on_the_ground() {
    let mut s = session();
    let c = creature(&mut s, "quadruped");
    let neutral = run(&mut s, "pose.solve", json!({ "creature": c })).unwrap();
    assert_eq!(neutral["neutral"], true);
    let crouch = run(&mut s, "pose.solve", json!({ "creature": c, "pose": { "attitude:crouch": 0.6 } })).unwrap();
    assert_eq!(crouch["neutral"], false);
    assert!(y_of(&crouch, "body") < y_of(&neutral, "body") - 0.01, "body {} -> {}", y_of(&neutral, "body"), y_of(&crouch, "body"));
    let contacts = crouch["contacts"].as_array().unwrap();
    assert_eq!(contacts.len(), 4);
    for contact in contacts {
        assert!(contact["height_m"].as_f64().unwrap().abs() < 0.001, "{contact}");
        assert_eq!(contact["planted"], true);
    }
}

#[test]
fn an_unknown_channel_names_its_nearest_channels() {
    let mut s = session();
    let c = creature(&mut s, "quadruped");
    let e = run(&mut s, "pose.solve", json!({ "creature": c, "pose": { "tail:swing": 0.5 } })).unwrap_err();
    assert_eq!(e.code, "pose.unknown_channel");
    assert_eq!(e.subjects, vec!["tail:swing".to_string()]);
    assert!(e.hint.as_deref().unwrap().contains("tail:sway"), "{e:?}");
    // `lenient` turns the same fault into a note and solves the rest.
    let ok = run(&mut s, "pose.solve", json!({ "creature": c, "pose": "tail:swing=0.5&tail:sway=0.5", "lenient": true })).unwrap();
    assert_eq!(ok["notes"][0]["code"], "pose.unknown_channel");
    assert_eq!(ok["channels"]["tail:sway"], 0.5);
}

#[test]
fn a_goal_beyond_reach_is_reported_and_a_patterned_key_is_expanded() {
    let mut s = session();
    let c = creature(&mut s, "quadruped");
    let far = json!([{ "effector": "leg.front.left/foot", "position": [0.0, 0.0, 30.0] }]);
    let r = run(&mut s, "pose.solve", json!({ "creature": c, "goals": far, "pose": { "tail:*": 0.0 } })).unwrap();
    let note = r["notes"].as_array().unwrap().iter().find(|n| n["code"] == "reach.unreachable").unwrap_or_else(|| panic!("{}", r["notes"]));
    assert_eq!(note["effector"], "leg.front.left/foot");
    assert!(note["distance_short_m"].as_f64().unwrap() > 1.0);
    assert!(!r["expanded"]["tail:*"].as_array().unwrap().is_empty());
    let e = run(&mut s, "pose.solve", json!({ "creature": c, "goals": [{ "effector": "leg.front.lefts/foot", "position": [0, 0, 0] }] })).unwrap_err();
    assert_eq!(e.code, "pose.goal");
    assert!(e.hint.as_deref().unwrap().contains("leg.front.left/foot"));
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ontogen-pose-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_sheet_of_tail_extremes_is_one_bounded_image() {
    let mut s = session();
    if let Err(e) = run(&mut s, "adapter", json!({})) {
        panic!("GPU TEST BLOCKED: {e}");
    }
    let c = creature(&mut s, "quadruped");
    let out = temp("sheet").join("tail.png");
    let r = run(
        &mut s,
        "pose.sheet",
        json!({ "creature": c, "set": "extremes", "select": "tail:curl", "views": "side,top", "quality": "low", "texture_size": 64,
            "max_px": 1024, "out": out.display().to_string() }),
    )
    .unwrap();
    // A neutral pose and the two extremes of one channel, each from two views.
    assert_eq!(r["poses"].as_array().unwrap().len(), 3);
    let bytes = std::fs::read(&out).unwrap();
    let image = thrum_gen_export::decode_png(&bytes).unwrap();
    assert!(image.width.max(image.height) <= 1024, "{}x{}", image.width, image.height);
    assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(image.width.into()), Some(image.height.into())));
    let entry = &r["images"][0];
    assert!(entry["id"].as_str().unwrap().starts_with("img-") && entry["id"].as_str().unwrap().len() == 12);
    assert_eq!(entry["png_hash"], r["png_hash"]);
}
