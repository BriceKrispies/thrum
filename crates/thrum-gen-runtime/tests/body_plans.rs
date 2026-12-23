//! Every body-plan proof species runs the whole pipeline: generated, grown, meshed, rigged,
//! skinned, exported and quality-controlled without a renderer, with every hard check passing.

use serde_json::{json, Value};
use thrum_gen_runtime::{run, Session};

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s.art_dirs.clear();
    s
}

fn species_file(name: &str) -> String {
    format!("{}/../../assets/gen/species/{name}.json", env!("CARGO_MANIFEST_DIR"))
}

fn adult(s: &mut Session, name: &str) -> String {
    let c = run(s, "generate", json!({ "species": species_file(name), "seed": 42 })).unwrap();
    let c = c["handle"].as_str().unwrap().to_string();
    let events = json!([{ "type": "time_advance", "params": { "ticks": 1000 } }]);
    run(s, "event.apply", json!({ "creature": c, "events": events })).unwrap()["handle"].as_str().unwrap().to_string()
}

#[test]
fn body_plan_proofs_pass_every_hard_check_of_quality_control() {
    let mut s = session();
    for name in ["gastropod", "theropod", "hopper", "avian"] {
        let c = adult(&mut s, name);
        let report = run(&mut s, "qc", json!({ "creature": c, "quality": "low", "render": false })).unwrap();
        let failed: Vec<&Value> = report["hard_failures"].as_array().unwrap().iter().collect();
        assert!(failed.is_empty(), "{name}: {failed:?}");
        assert_eq!(report["passed"], json!(true), "{name}");
    }
}

/// The planted feet of every two-legged proof hold their ground through walk and run, whatever
/// the legs' bind angles (the bird's femur set forward, the hopper's flat feet): no slide beyond
/// a few millimetres per second, no sinking.
#[test]
fn proof_gaits_keep_planted_feet_on_their_ground() {
    let mut s = session();
    for name in ["theropod", "hopper", "avian"] {
        let c = adult(&mut s, name);
        for animation in ["walk", "run"] {
            let r = run(&mut s, "motion.report", json!({ "creature": c, "animation": animation })).unwrap();
            let report = &r["report"];
            for issue in ["foot_slide", "penetration", "no_stance", "over_reach"] {
                assert!(!r["issues"].as_array().unwrap().contains(&json!(issue)), "{name} {animation}: {}", r["issues"]);
            }
            for foot in report["feet"].as_array().unwrap() {
                let slide = foot["max_stance_slide"].as_f64().unwrap();
                let sink = foot["max_penetration"].as_f64().unwrap();
                assert!(slide < 0.02, "{name} {animation}: {} slides at {slide} m/s", foot["leg"]);
                assert!(sink < 0.002, "{name} {animation}: {} sinks {sink} m", foot["leg"]);
            }
        }
    }
}
