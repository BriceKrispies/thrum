//! Tests for the `physics` tool family on the generated serpent. A `Session` needs a GPU, so these
//! call the functions every `physics.*` tool delegates to, on a plain `World`.
use std::path::{Path, PathBuf};
use thrum_core::def::CreatureDef;
use thrum_core::Vec3;
use thrum_physics::SkillCache;
use thrum_sim::World;
use thrum_tools::tools_physics::{inspect, learn, skill, Learn, PhysicsRef, SkillQuery};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// The serpent at low quality, its skill library in the test's temporary directory (empty).
fn world(library: &str) -> World {
    let text = std::fs::read_to_string(Path::new(ROOT).join("creatures/serpent.json")).expect("read serpent");
    let mut v: serde_json::Value = serde_json::from_str(&text).expect("parse serpent");
    v["generator"]["quality"] = "low".into();
    v["generator"]["texture_size"] = 64.into();
    v["motor"]["physicality"] = "realistic".into();
    let def: CreatureDef = serde_json::from_value(v).expect("serpent definition");
    let mut w = World::new();
    w.set_asset_root(ROOT);
    w.add_creature(def, Vec3::ZERO, 0.0).expect("serpent builds");
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(library);
    let _ = std::fs::remove_file(&path);
    let c = w.creature_mut("serpent").expect("serpent");
    c.skill_library = path;
    if let Some(ph) = c.physics.as_mut() {
        ph.library = SkillCache::default();
    }
    w
}

#[test]
fn inspect_and_skill_return_their_shapes() {
    let mut w = world("inspect.skills.json");
    w.advance(10);
    let v = inspect(&w, PhysicsRef::default()).expect("physics.inspect");
    println!("{}", serde_json::to_string_pretty(&v["live"]).unwrap_or_default());
    assert_eq!(v["creature"], "serpent");
    assert_eq!(v["physics_mode"], true);
    assert_eq!(v["active"], true);
    assert!(v["total_mass_kg"].as_f64().unwrap_or(0.0) > 0.0);
    let segments = v["segments"].as_array().expect("segments");
    assert!(segments.len() >= 8, "the serpent should have many segments, got {}", segments.len());
    assert!(segments[0]["mass_kg"].is_number() && segments[0]["name"].is_string());
    let joints = v["joints"].as_array().expect("joints");
    assert!(!joints.is_empty() && joints[0]["tau_max_nm"].is_number() && joints[0]["p_max_w"].is_number());
    let live = &v["live"];
    assert_eq!(live["tick"], 10);
    assert!(live["contacts"].is_array() && live["com"].is_array());
    assert!(live["balance"]["lambda_trunk"].is_number());
    assert_eq!(live["servo_external_forces"], 0);

    let s = skill(&w, SkillQuery::default()).expect("physics.skill");
    assert_eq!(s["goal"], "flip");
    assert!(s["skill"].is_null(), "no skill was learnt yet: {s}");
    assert!(skill(&w, SkillQuery { creature: None, goal: Some("cartwheel".into()) }).is_err(), "an unknown goal must be refused");
}

#[test]
fn learn_stores_a_skill_that_skill_then_returns() {
    let mut w = world("learn.skills.json");
    let params = Learn { budget: Some(3), seed: Some(5), keyframes: Some(2), duration: Some(0.3), population: Some(4), ..Default::default() };
    let learnt = learn(&mut w, params).expect("physics.learn");
    println!("{}", serde_json::to_string_pretty(&learnt).unwrap_or_default());
    assert_eq!(learnt["goal"], "flip");
    assert!(learnt["achievement"]["summary"].as_str().unwrap_or("").contains('°'));
    assert!(learnt["score"].as_f64().expect("score") >= learnt["rest_score"].as_f64().expect("rest score"));

    let s = skill(&w, SkillQuery::default()).expect("physics.skill");
    assert!(!s["skill"].is_null(), "physics.skill does not return the learnt skill: {s}");
    assert_eq!(s["skill"]["score"], learnt["score"]);
    assert_eq!(s["skill"]["achievement"], learnt["achievement"]);
    // Stored on disk too, where a new session's creature would load it.
    let path = w.creature("serpent").expect("serpent").skill_library_path();
    let disk = SkillCache::load(&path).expect("library file");
    assert_eq!(disk.skills.len(), 1, "the library file at {} does not hold the skill", path.display());
}
