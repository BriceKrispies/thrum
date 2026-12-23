//! The agent-facing command contract: correlated responses with structured errors, the
//! newline-delimited JSON service, and creature handles.

use serde_json::{json, Map, Value};
use std::path::PathBuf;
use thrum_gen_runtime::{execute, run, serve, CommandRequest, Session};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ontogen-cmd-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s
}

fn request(command: &str, params: Value) -> CommandRequest {
    CommandRequest { id: json!("req-1"), command: command.into(), params: params.as_object().cloned().unwrap_or_else(Map::new) }
}

#[test]
fn responses_are_correlated_and_errors_are_structured() {
    let mut s = session();
    let ok = execute(&mut s, request("generate", json!({ "species": "quadruped", "seed": 42 })));
    assert!(ok.ok && ok.error.is_none());
    assert_eq!(ok.id, json!("req-1"));
    assert_eq!(ok.command, "generate");
    assert_eq!(ok.meta.generator, thrum_gen_core::GENERATOR_VERSION);
    assert_eq!(ok.meta.generator, "ontogen-gen/2");
    let result = ok.result.unwrap();
    let handle = result["handle"].as_str().unwrap().to_string();
    assert!(handle.starts_with("mem:cr-"));
    assert_eq!(result["creature"]["seed"], 42);

    // Parameters arriving as command-line strings are coerced to their declared types.
    let adv = execute(&mut s, request("advance", json!({ "creature": handle, "ticks": "25" })));
    assert_eq!(adv.result.unwrap()["creature"]["tick"], 25);

    let cases = [
        ("nonsense", json!({}), "command.unknown"),
        ("generate", json!({ "seed": 1 }), "command.missing_param"),
        ("generate", json!({ "species": "quadruped", "sed": 1 }), "command.unknown_param"),
        ("generate", json!({ "species": "quadruped", "seed": "many" }), "command.invalid_param"),
        ("generate", json!({ "species": "unicorn" }), "species.not_found"),
        ("inspect", json!({ "creature": "mem:missing" }), "creature.unknown_handle"),
        ("inspect", json!({ "creature": "no/such/file.json" }), "creature.read"),
        ("advance", json!({ "creature": handle, "ticks": 0 }), "event.invalid_params"),
        ("explain", json!({ "creature": handle, "param": "wingspan" }), "phenotype.unknown_param"),
        ("mesh.stats", json!({ "creature": handle, "quality": "ultra" }), "command.invalid_param"),
        ("pose", json!({ "creature": handle, "animation": "fly" }), "animation.unsupported"),
        ("event.apply", json!({ "creature": handle, "events": { "type": "teleport", "params": {} } }), "event.parse"),
        (
            "event.apply",
            json!({ "creature": handle, "events": { "type": "injury", "params": { "target": "wing", "injury": "scar", "severity": 0.5 } } }),
            "event.unknown_target",
        ),
    ];
    for (command, params, code) in cases {
        let r = execute(&mut s, request(command, params.clone()));
        assert!(!r.ok && r.result.is_none(), "{command} {params} should fail");
        let e = r.error.unwrap();
        assert_eq!(e.code, code, "{command} {params}: {}", e.message);
        assert!(!e.message.is_empty());
        assert_eq!(r.id, json!("req-1"));
    }
}

#[test]
fn service_speaks_newline_delimited_json_with_one_response_per_request() {
    let mut s = session();
    let input = [
        r#"{"id": 1, "command": "generate", "params": {"species": "quadruped", "seed": 42}}"#,
        "",
        r#"{"id": "two", "command": "inspect", "params": {"creature": "mem:does-not-exist"}}"#,
        "this is not json",
        r#"{"id": {"nested": [3]}, "command": "species.list"}"#,
        r#"{"id": 4, "command": "advance", "params": {"creature": "@first", "ticks": 10}}"#,
        r#"{"id": 5, "command": "shutdown"}"#,
        r#"{"id": 6, "command": "commands"}"#,
    ]
    .join("\n");
    let mut out = Vec::new();
    let handled = serve(&mut s, input.as_bytes(), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).expect("every output line is one JSON object")).collect();
    assert_eq!(handled, 6, "blank lines are ignored and nothing after shutdown is read");
    assert_eq!(lines.len(), 6);
    assert_eq!((lines[0]["id"].clone(), lines[0]["ok"].clone()), (json!(1), json!(true)));
    assert_eq!(lines[0]["result"]["creature"]["seed"], 42);
    assert_eq!((lines[1]["id"].clone(), lines[1]["ok"].clone()), (json!("two"), json!(false)));
    assert_eq!(lines[1]["error"]["code"], "creature.unknown_handle");
    assert_eq!(lines[2]["error"]["code"], "request.invalid");
    assert_eq!(lines[3]["id"], json!({ "nested": [3] }));
    assert!(lines[3]["result"]["species"].as_array().unwrap().len() >= 2);
    assert_eq!(lines[4]["ok"], json!(false));
    assert_eq!((lines[5]["id"].clone(), lines[5]["command"].as_str()), (json!(5), Some("shutdown")));
    for line in &lines {
        assert!(line["meta"]["elapsed_ms"].is_number());
        assert!(line.get("result").is_some() != line.get("error").is_some());
    }
    // State persists across requests within one service session.
    let handle = lines[0]["result"]["handle"].as_str().unwrap();
    let follow = format!(r#"{{"id": 9, "command": "advance", "params": {{"creature": "{handle}", "ticks": 10}}}}"#);
    let mut out = Vec::new();
    serve(&mut s, follow.as_bytes(), &mut out).unwrap();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["result"]["creature"]["tick"], 10);
}

// -------------------------------------------------------------------- handles

#[test]
fn creature_handles_are_immutable_snapshots_and_out_names_a_handle() {
    let dir = temp("handles");
    let mut s = session();
    let g = run(&mut s, "generate", json!({ "species": "quadruped", "seed": 42 })).unwrap();
    let h0 = g["handle"].as_str().unwrap().to_string();
    let (id, short) = h0.rsplit_once('@').expect("snapshot handles end in @<hash prefix>");
    assert_eq!(id, format!("mem:{}", g["creature"]["creature_id"].as_str().unwrap()));
    let state_hash = g["creature"]["state_hash"].as_str().unwrap();
    assert_eq!(short, &state_hash["sha256:".len().."sha256:".len() + 10]);
    assert!(short.chars().all(|c| c.is_ascii_hexdigit()));

    // A later state is a new handle; the earlier one still holds the earlier state.
    let adv = run(&mut s, "advance", json!({ "creature": h0, "ticks": 25 })).unwrap();
    let h1 = adv["handle"].as_str().unwrap().to_string();
    assert_ne!(h0, h1);
    assert_eq!((s.load_creature(&h0).unwrap().development.tick, s.load_creature(&h1).unwrap().development.tick), (0, 25));
    assert_eq!(run(&mut s, "generate", json!({ "species": "quadruped", "seed": 42 })).unwrap()["handle"], json!(h0), "the same state has the same handle");

    // `out` as a handle is honoured exactly, replacing what was there.
    let named = run(&mut s, "advance", json!({ "creature": h0, "ticks": 5, "out": "mem:grown" })).unwrap();
    assert_eq!((named["handle"].as_str(), named["out"].as_str()), (Some("mem:grown"), Some("mem:grown")));
    run(&mut s, "advance", json!({ "creature": "mem:grown", "ticks": 5, "out": "mem:grown" })).unwrap();
    assert_eq!(s.load_creature("mem:grown").unwrap().development.tick, 10);
    let live = run(&mut s, "advance", json!({ "creature": h0, "ticks": 1, "out": "live:probe" })).unwrap();
    assert_eq!(live["handle"], "live:probe");
    assert_eq!(run(&mut s, "advance", json!({ "creature": h0, "ticks": 1, "out": "mem:" })).unwrap_err().code, "session.invalid_handle");

    // A file `out` is written first; a failed write changes nothing in memory.
    let before = run(&mut s, "session.list", json!({})).unwrap()["count"].clone();
    let blocker = dir.join("blocker");
    std::fs::write(&blocker, "a file, not a directory").unwrap();
    let err = run(&mut s, "advance", json!({ "creature": h0, "ticks": 77, "out": blocker.join("child.json").display().to_string() })).unwrap_err();
    assert_eq!(err.code, "io.create_dir");
    assert_eq!(run(&mut s, "session.list", json!({})).unwrap()["count"], before);
    let written = dir.join("ok.json").display().to_string();
    let ok = run(&mut s, "advance", json!({ "creature": h0, "ticks": 77, "out": written })).unwrap();
    assert_eq!(ok["out"], json!(written));
    assert!(ok["handle"].as_str().unwrap().contains('@') && std::path::Path::new(&written).is_file());

    // session.list reports the kind of each handle; session.drop releases one.
    let listed = run(&mut s, "session.list", json!({})).unwrap();
    let kind = |handle: &str| {
        listed["handles"].as_array().unwrap().iter().find(|h| h["handle"] == handle).unwrap_or_else(|| panic!("{handle} not listed"))["kind"].clone()
    };
    assert_eq!((kind(&h0), kind("mem:grown"), kind("live:probe")), (json!("auto"), json!("named"), json!("live")));
    let entry = listed["handles"].as_array().unwrap().iter().find(|h| h["handle"] == "mem:grown").unwrap();
    assert_eq!((entry["tick"].clone(), entry["creature_id"].clone()), (json!(10), g["creature"]["creature_id"].clone()));
    assert!(entry["state_hash"].as_str().unwrap().starts_with("sha256:"));
    run(&mut s, "session.drop", json!({ "handle": h1 })).unwrap();
    assert_eq!(s.load_creature(&h1).unwrap_err().code, "creature.unknown_handle");
    assert_eq!(run(&mut s, "session.drop", json!({ "handle": h1 })).unwrap_err().code, "creature.unknown_handle");
    let _ = std::fs::remove_dir_all(dir);
}
