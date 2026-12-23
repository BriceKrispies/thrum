//! The design layer wired into synthesis and the command surface (docs/design-ir.md): a junction edited
//! through set_relation changes its band and nothing outside it, and a rejected revision leaves the document unchanged.

use serde_json::json;
use std::path::PathBuf;
use thrum_gen_core::OntogenError;
use thrum_gen_runtime::{run, Session};

const HAUNCH: &str = "limb.hind.left/haunch";
fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-gen-design-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s
}

/// The seed-42 dog written to `<dir>/dog.json`; returns the path.
fn dog(s: &mut Session, dir: &std::path::Path) -> String {
    let file = dir.join("dog.json").display().to_string();
    run(s, "generate", json!({ "species": "quadruped", "seed": 42, "out": file })).unwrap();
    file
}

fn rejected(err: &OntogenError, part: &str) {
    assert_eq!(err.code, "revise.rejected", "{err:?}");
    assert!(err.subjects.iter().any(|s| s == part), "the error names `{part}`: {:?}", err.subjects);
    assert!(err.diagnostics.iter().any(|d| d.subjects.iter().any(|s| s == part)), "{:?}", err.diagnostics);
}

#[test]
fn a_rejected_revision_leaves_the_document_unchanged_and_names_the_part() {
    let dir = temp("rejected");
    let mut s = session();
    let c = dog(&mut s, &dir);
    let bytes = std::fs::read(&c).unwrap();

    // Out of range.
    let ops = json!([{ "op": "set_param", "part": HAUNCH, "param": "size", "value": 50.0 }]);
    let err = run(&mut s, "revise.apply", json!({ "creature": c, "ops": ops, "reason": "too much" })).unwrap_err();
    rejected(&err, HAUNCH);
    assert_eq!(std::fs::read(&c).unwrap(), bytes, "a rejected revision writes nothing");

    // Identity drift on a protected part: rejected unless allowed.
    let eye = "head/eye.left";
    let part = run(&mut s, "design.part", json!({ "creature": c, "part": eye })).unwrap();
    assert_eq!(part["part"]["protected"], json!(true));
    let size = part["part"]["params"].as_array().unwrap().iter().find(|p| p["name"] == "diameter").unwrap()["value"].as_f64().unwrap();
    let ops = json!([{ "op": "set_param", "part": eye, "param": "diameter", "value": size + 0.1 }]);
    let preview = run(&mut s, "revise.preview", json!({ "creature": c, "ops": ops, "reason": "bigger eyes", "measure": false })).unwrap();
    assert_eq!(preview["accepted"], json!(false));
    assert!(preview["subjects"].as_array().unwrap().iter().any(|x| x == eye), "{preview}");
    let err = run(&mut s, "revise.apply", json!({ "creature": c, "ops": ops, "reason": "bigger eyes" })).unwrap_err();
    rejected(&err, eye);
    assert_eq!(std::fs::read(&c).unwrap(), bytes);

    let allowed =
        run(&mut s, "revise.preview", json!({ "creature": c, "ops": ops, "reason": "bigger eyes", "allow_identity_change": [eye], "measure": false })).unwrap();
    assert_eq!(allowed["accepted"], json!(true), "{allowed}");
    assert_eq!(std::fs::read(&c).unwrap(), bytes, "a preview writes nothing");
}
