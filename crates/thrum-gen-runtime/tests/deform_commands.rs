//! `deform.*` through the command layer. Everything but the last test needs no GPU; the last one
//! needs a Vulkan adapter and fails with `GPU TEST BLOCKED:` without one. Meshes are low quality and
//! the measured pose set is one pose, to keep the tests fast.

use serde_json::{json, Value};
use std::path::PathBuf;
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

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-gen-deform-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A new empty document `doc.deform.json` in a fresh directory, and its path.
fn new_doc(s: &mut Session, name: &str) -> String {
    let path = temp(name).join("doc.deform.json").display().to_string();
    run(s, "deform.new", json!({ "id": "spec", "out": path })).unwrap();
    path
}

fn volume_op(id: &str) -> Value {
    json!([{ "op": "add_element", "element": { "id": id, "select": { "include": [{ "group": "tail" }] },
        "spec": { "kind": "volume", "bulge": { "strength": 0.5 } } } }])
}

#[test]
fn a_new_document_shows_an_empty_spec() {
    let mut s = session();
    let path = temp("new").join("empty.deform.json").display().to_string();
    let made = run(&mut s, "deform.new", json!({ "id": "plain", "name": "Plain", "out": path })).unwrap();
    assert_eq!(made["written"], true);
    let shown = run(&mut s, "deform.show", json!({ "deform": path })).unwrap();
    assert_eq!(shown["summary"]["id"], "plain");
    assert_eq!(shown["summary"]["name"], "Plain");
    assert_eq!(shown["total"], 0);
    assert!(shown["elements"].as_array().unwrap().is_empty());
    assert_eq!(shown["summary"]["document_hash"], made["deform"]["document_hash"]);
}

#[test]
fn an_applied_volume_element_is_shown_logged_and_rolled_back() {
    let mut s = session();
    let path = new_doc(&mut s, "revise");
    let base = run(&mut s, "deform.show", json!({ "deform": path })).unwrap()["summary"]["spec_hash"].clone();
    let applied =
        run(&mut s, "deform.revise.apply", json!({ "deform": path, "ops": volume_op("tail-volume"), "reason": "keep the volume of the tail when it bends" }))
            .unwrap();
    assert_eq!(applied["written"], true);
    assert_eq!(applied["diff"]["added"], json!(["tail-volume"]));
    assert_ne!(applied["spec_hash"], base);
    let head = applied["head"].as_str().unwrap().to_string();

    let shown = run(&mut s, "deform.show", json!({ "deform": path })).unwrap();
    assert_eq!(shown["elements"][0]["id"], "tail-volume");
    assert_eq!(shown["elements"][0]["kind"], "volume");
    assert_eq!(shown["summary"]["spec_hash"], applied["spec_hash"]);
    let log = run(&mut s, "deform.log", json!({ "deform": path })).unwrap();
    assert_eq!(log["revisions"][0]["id"], head);
    assert_eq!(log["revisions"][0]["reason"], "keep the volume of the tail when it bends");
    assert_eq!(log["touched"]["tail-volume"], 1);

    let back = run(&mut s, "deform.rollback", json!({ "deform": path, "to": "root" })).unwrap();
    assert_eq!(back["spec_hash"], base, "rolling back to the root restores the earlier spec");
    assert_eq!(back["restored"]["matches"], true);
    let shown = run(&mut s, "deform.show", json!({ "deform": path })).unwrap();
    assert_eq!(shown["total"], 0);
}

#[test]
fn an_apply_against_a_stale_head_fails_and_writes_nothing() {
    let mut s = session();
    let path = new_doc(&mut s, "stale");
    run(&mut s, "deform.revise.apply", json!({ "deform": path, "ops": volume_op("first"), "reason": "first" })).unwrap();
    let before = std::fs::read(&path).unwrap();
    let e = run(&mut s, "deform.revise.apply", json!({ "deform": path, "ops": volume_op("second"), "reason": "second", "expected_head": "root" })).unwrap_err();
    assert_eq!(e.code, "deform.revision_conflict");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn a_branch_keeps_its_own_spec() {
    let mut s = session();
    let path = new_doc(&mut s, "branch");
    run(&mut s, "deform.branch.create", json!({ "deform": path, "name": "try" })).unwrap();
    run(&mut s, "deform.revise.apply", json!({ "deform": path, "branch": "try", "ops": volume_op("only-on-try"), "reason": "try it" })).unwrap();
    let list = run(&mut s, "deform.branch.list", json!({ "deform": path })).unwrap();
    let hash_of = |name: &str| list["branches"].as_array().unwrap().iter().find(|b| b["name"] == name).unwrap()["hash"].clone();
    assert_ne!(hash_of("main"), hash_of("try"));
    let on_main = run(&mut s, "deform.show", json!({ "deform": path })).unwrap();
    assert_eq!(on_main["total"], 0);
    run(&mut s, "deform.branch.adopt", json!({ "deform": path, "name": "try" })).unwrap();
    let adopted = run(&mut s, "deform.show", json!({ "deform": path })).unwrap();
    assert_eq!(adopted["total"], 1);
}

#[test]
fn the_quick_pose_set_is_a_non_empty_subset_of_the_full_set() {
    let mut s = session();
    let c = creature(&mut s);
    let names = |r: &Value| -> Vec<String> { r["poses"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect() };
    let quick = run(&mut s, "deform.poseset", json!({ "creature": c, "quick": true, "limit": 100000 })).unwrap();
    let full = run(&mut s, "deform.poseset", json!({ "creature": c, "limit": 100000 })).unwrap();
    assert!(quick["count"].as_u64().unwrap() > 0);
    assert!(quick["count"].as_u64().unwrap() < full["count"].as_u64().unwrap());
    let full_names = names(&full);
    assert!(names(&quick).iter().all(|n| full_names.contains(n)));
    assert_eq!(full["by_class"].as_object().unwrap().values().map(|v| v.as_u64().unwrap()).sum::<u64>(), full["count"].as_u64().unwrap());
}

fn rank(severity: &str) -> u8 {
    match severity {
        "error" => 2,
        "warning" => 1,
        _ => 0,
    }
}

fn badness(f: &Value) -> f64 {
    let (value, lo, hi) = (f["value"].as_f64().unwrap(), f["band"][0].as_f64().unwrap(), f["band"][1].as_f64().unwrap());
    if value < lo {
        lo - value
    } else {
        (value - hi).max(0.0)
    }
}

#[test]
fn validation_lists_findings_worst_first_and_is_deterministic() {
    let call = |s: &mut Session, c: &str| {
        run(s, "deform.validate", json!({ "creature": c, "quality": "low", "poses": { "crouch": { "attitude:crouch": 1.0 } }, "limit": 50 })).unwrap()
    };
    let mut s = session();
    let c = creature(&mut s);
    let first = call(&mut s, &c);
    let findings = first["findings"].as_array().unwrap();
    assert!(findings.len() >= 2, "a full crouch of a linear-blend body has findings: {}", first["counts"]);
    for pair in findings.windows(2) {
        let (a, b) = (rank(pair[0]["severity"].as_str().unwrap()), rank(pair[1]["severity"].as_str().unwrap()));
        assert!(a > b || (a == b && badness(&pair[0]) >= badness(&pair[1])), "{} before {}", pair[0]["id"], pair[1]["id"]);
    }
    assert_eq!(first["pose_count"], 1);
    assert!(first["worst_per_validator"].as_array().unwrap().iter().all(|w| w["pose"] == "crouch"));
    let mut fresh = session();
    let c2 = creature(&mut fresh);
    assert_eq!(first, call(&mut fresh, &c2));
}

#[test]
fn an_inspection_sheet_is_one_image_with_a_part_table() {
    let mut s = session();
    if let Err(e) = run(&mut s, "adapter", json!({})) {
        panic!("GPU TEST BLOCKED: {e}");
    }
    let c = creature(&mut s);
    let out = temp("inspect").join("sheet.png");
    let r = run(
        &mut s,
        "deform.inspect",
        json!({ "creature": c, "quality": "low", "texture_size": 64, "size": 128, "views": "side",
            "pose": { "attitude:crouch": 1.0 }, "out": out.display().to_string() }),
    )
    .unwrap();
    assert!(!r["metrics"].as_object().unwrap().is_empty());
    let image = thrum_gen_export::decode_png(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(image.width.into()), Some(image.height.into())));
    // Four rows (beauty and three heat maps) of one view.
    assert!(image.height >= 4 * 128, "{}x{}", image.width, image.height);
    assert_eq!(r["images"][0]["png_hash"], r["png_hash"]);
}
