//! The `ontogen` executable's JSON contract: standard output is JSON only,
//! exit status reflects success, and the documented one-line commands work.

use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};

fn ontogen(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_thrum-gen")).args(args).env_remove("ONTOGEN_SPECIES_DIR").output().expect("run ontogen")
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-gen-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn documented_canonical_commands_run_as_single_lines_and_print_json() {
    let dir = temp("flow");
    let c = dir.join("creature-42.json").display().to_string();
    let grown = dir.join("creature-42-grown.json").display().to_string();
    let events = dir.join("swimming.json").display().to_string();
    std::fs::write(
        &events,
        r#"[{"type":"activity","params":{"activity":"swimming","intensity":0.9,"duration":60}},{"type":"time_advance","params":{"ticks":120}}]"#,
    )
    .unwrap();

    let out = ontogen(&["generate", "--species", "quadruped", "--seed", "42", "--out", &c]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stderr.is_empty(), "success prints nothing to stderr");
    let generated = json(&out);
    assert_eq!(generated["creature"]["seed"], 42);
    assert!(std::path::Path::new(&c).is_file());

    // `--json` wraps the same result in the response envelope.
    let out = ontogen(&["inspect", "--creature", &c, "--json"]);
    let env = json(&out);
    assert_eq!((env["ok"].clone(), env["command"].as_str()), (Value::Bool(true), Some("inspect")));
    assert_eq!(env["result"]["creature"]["state_hash"], generated["creature"]["state_hash"]);
    assert!(env["meta"]["elapsed_ms"].is_number());

    let out = ontogen(&["advance", "--creature", &c, "--ticks", "100", "--out", &grown]);
    assert_eq!(json(&out)["creature"]["tick"], 100);

    let out = ontogen(&["event", "apply", "--creature", &grown, "--input", &events, "--out", &grown]);
    let applied = json(&out);
    assert_eq!(applied["report"]["applied"].as_array().unwrap().len(), 2);
    assert_eq!(applied["creature"]["tick"], 220);

    let out = ontogen(&["validate", "--creature", &grown, "--quality", "low", "--json"]);
    assert_eq!(json(&out)["result"]["valid"], Value::Bool(true), "{}", String::from_utf8_lossy(&out.stdout));

    let out = ontogen(&["replay", "--creature", &grown, "--verify", "--json"]);
    assert!(out.status.success());
    assert_eq!(json(&out)["result"]["verified"], Value::Bool(true));

    let glb = dir.join("creature-42.glb").display().to_string();
    let out = ontogen(&["export", "--creature", &grown, "--format", "glb", "--out", &glb, "--quality", "low", "--texture-size", "64"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(&std::fs::read(&glb).unwrap()[..4], b"glTF");
    assert_eq!(json(&out)["validation"]["valid"], Value::Bool(true));

    // Generation is reproducible across separate processes.
    let again = dir.join("again.json").display().to_string();
    let second = json(&ontogen(&["generate", "--species", "quadruped", "--seed", "42", "--out", &again]));
    assert_eq!(second["creature"]["state_hash"], generated["creature"]["state_hash"]);
    assert_eq!(std::fs::read(&c).unwrap(), std::fs::read(&again).unwrap(), "identical inputs write byte-identical files");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn failures_exit_non_zero_with_a_structured_error() {
    let out = ontogen(&["inspect", "--creature", "does-not-exist.json"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "no partial output on failure without --json");
    assert!(String::from_utf8_lossy(&out.stderr).contains("creature.read"));

    let out = ontogen(&["inspect", "--creature", "does-not-exist.json", "--json", "--compact"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout.clone()).unwrap();
    assert_eq!(text.trim_end().lines().count(), 1, "--compact prints one line");
    let env = json(&out);
    assert_eq!(env["ok"], Value::Bool(false));
    assert_eq!(env["error"]["code"], "creature.read");
    assert!(env["error"]["subjects"][0].as_str().unwrap().contains("does-not-exist.json"));

    // Usage errors are exit status 2 and never print to stdout.
    let out = ontogen(&["generate", "--seed", "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let out = ontogen(&["frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
}

fn generated(dir: &std::path::Path, name: &str, seed: &str) -> String {
    let path = dir.join(name).display().to_string();
    let out = ontogen(&["generate", "--species", "quadruped", "--seed", seed, "--out", &path]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    path
}

#[test]
fn a_command_that_reports_a_failed_check_exits_with_status_3_and_flags_the_envelope() {
    let dir = temp("exit3");
    let good = generated(&dir, "good.json", "42");
    // Same document with a trait changed behind the history's back: replay and validation find out.
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&good).unwrap()).unwrap();
    doc["genome"]["traits"]["leg_length"] = serde_json::json!(0.123);
    let tampered = dir.join("tampered.json").display().to_string();
    std::fs::write(&tampered, doc.to_string()).unwrap();

    let out = ontogen(&["replay", "--creature", &good, "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(json(&out)["meta"]["check_failed"], Value::Bool(false));

    let out = ontogen(&["replay", "--creature", &tampered, "--json"]);
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
    let env = json(&out);
    assert_eq!(
        (env["ok"].clone(), env["result"]["verified"].clone(), env["meta"]["check_failed"].clone()),
        (Value::Bool(true), Value::Bool(false), Value::Bool(true))
    );
    let out = ontogen(&["replay", "--creature", &tampered]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(json(&out)["verified"], Value::Bool(false), "the result is still printed");

    let out = ontogen(&["validate", "--creature", &tampered]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(json(&out)["valid"], Value::Bool(false));

    // `--verify` turns the same mismatch into a command error: status 1.
    assert_eq!(ontogen(&["replay", "--creature", &tampered, "--verify"]).status.code(), Some(1));
    let _ = std::fs::remove_dir_all(dir);
}
