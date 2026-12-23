//! The critique layer: observations read from a file are merged when valid, and a file that names an
//! unknown part is rejected as a whole.

use serde_json::{json, Value};
use thrum_gen_runtime::{run, Session};

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s
}

fn dog(s: &mut Session) -> String {
    let c = run(s, "generate", json!({ "species": "quadruped", "seed": 42 })).unwrap()["handle"].as_str().unwrap().to_string();
    run(s, "advance", json!({ "creature": c, "ticks": 1000, "out": c })).unwrap();
    c
}

fn critique(s: &mut Session, c: &str, extra: Value) -> Value {
    let mut params = json!({ "creature": c, "visual": false, "deformation": false, "quality": "low" });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        params[k] = v;
    }
    run(s, "critique", params).unwrap()
}

#[test]
fn observations_in_a_file_are_merged_or_the_whole_file_is_rejected() {
    let dir = std::env::temp_dir().join(format!("ontogen-critique-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = session();
    let c = dog(&mut s);
    let base = critique(&mut s, &c, json!({}));
    let part = base["measurements"]["parts"][0]["id"].as_str().unwrap().to_string();
    let observation = |subject: Value| {
        json!({
            "schema": "ontogen.observation/1", "observer": "reviewer.a", "subject": subject, "category": "form",
            "severity": "warning", "confidence": 0.6, "summary": "the ears read as flaps"
        })
    };

    let good = dir.join("good.json");
    std::fs::write(&good, serde_json::to_string(&json!([observation(json!({ "part": part }))])).unwrap()).unwrap();
    let merged = critique(&mut s, &c, json!({ "observations": good.display().to_string() }));
    assert_eq!(merged["observations"].as_array().unwrap().len(), 1);
    assert_eq!(merged["deterministic"], base["deterministic"], "observations never change the deterministic list");

    let bad = dir.join("bad.json");
    std::fs::write(&bad, serde_json::to_string(&json!([observation(json!({ "part": part })), observation(json!({ "part": "head/unicorn.horn" }))])).unwrap())
        .unwrap();
    let err =
        run(&mut s, "critique", json!({ "creature": c, "visual": false, "deformation": false, "quality": "low", "observations": bad.display().to_string() }))
            .unwrap_err();
    assert_eq!(err.code, "command.invalid_param");
    assert!(err.message.contains("head/unicorn.horn"), "{}", err.message);
}
