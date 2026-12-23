//! `motion.*` documents, revisions, branches, frames, sheets and onion skins through the command
//! layer. Everything but the last two tests needs no GPU; those fail with `GPU TEST BLOCKED:` without
//! a Vulkan adapter. The fixture is the performance of docs/motion-ir.md section 15, cut down to the
//! channels of the built-in quadruped.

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

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-gen-motion-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn path(p: &Path) -> String {
    p.display().to_string()
}

fn new_params(creature: &str, out: &Path) -> Value {
    json!({
        "id": "notice", "name": "Notices a sound", "fps": 24, "creature": creature, "quality": "low", "out": path(out),
        "intent": { "brief": "Relaxed, then something to the left catches its attention.", "qualities": { "alert": 0.7 },
            "camera": { "yaw_deg": 35, "pitch_deg": 10, "distance_heights": 3.2 } },
        "beats": [
            { "id": "idle", "duration": 1.2, "purpose": "at ease" },
            { "id": "notice", "duration": 0.8, "purpose": "attention snaps to the left" } ],
    })
}

fn construction() -> Value {
    json!([
        { "op": "add_layer", "above": null, "layer": { "id": "body", "label": "blocking", "mode": "base", "level": "primary", "mask": [], "sources": [
            { "kind": "poses", "id": "block", "span": null, "keys": [
                { "id": "rest", "at": "beat:idle", "role": "key", "interp": { "kind": "step" }, "note": "at ease",
                  "pose": { "attitude:posture": -0.1, "head:pitch": -6, "ear.left:lift": -0.2 } },
                { "id": "alert", "at": "beat:notice:0.6", "role": "key", "interp": { "kind": "ease", "ease": { "kind": "out", "power": 2.5 } },
                  "note": "head and ears to the left",
                  "pose": { "head:yaw": 22, "neck:sway": 0.3, "ear.left:lift": 0.7, "ear.right:lift": 0.6 } },
                { "id": "hold", "at": "beat:notice:end", "role": "hold", "interp": { "kind": "step" }, "note": "holds",
                  "pose": { "head:yaw": 20, "neck:sway": 0.25 } } ] } ] } },
        { "op": "add_layer", "above": "body", "layer": { "id": "life", "label": "breathing", "mode": "add", "level": "tertiary", "mask": [], "sources": [
            { "kind": "cycle", "id": "breath", "span": null, "cycle": "breathe", "params": {} } ] } },
        { "op": "add_constraint", "constraint": { "id": "feet", "spec": { "kind": "plant", "effector": "@supports", "at": { "kind": "current" } },
            "span": { "from": "beat:idle", "to": "beat:notice:end" }, "blend_in": 0, "blend_out": 0, "weight": 1, "priority": 10, "tolerance": 0.01 } },
        { "op": "add_dynamic", "dynamic": { "id": "tail-follow", "target": "tail", "level": "secondary", "frequency_hz": 2.6, "damping": 0.45,
            "gain": 1, "falloff": 0.6, "drag": 0.3, "gravity": 0.2, "span": null } },
    ])
}

/// The creature, the document written by `motion.new` and the construction applied to it.
fn fixture(s: &mut Session, name: &str) -> (String, PathBuf) {
    let c = creature(s);
    let doc = temp(name).join("notice.motion.json");
    run(s, "motion.new", new_params(&c, &doc)).unwrap();
    run(
        s,
        "motion.revise.apply",
        json!({ "performance": path(&doc), "creature": c, "quality": "low", "reason": "construct the notice", "ops": construction() }),
    )
    .unwrap();
    (c, doc)
}

fn show(s: &mut Session, doc: &Path) -> Value {
    run(s, "motion.show", json!({ "performance": path(doc) })).unwrap()
}

fn set_yaw(doc: &Path, creature: &str, yaw: f64, reason: &str) -> Value {
    json!({ "performance": path(doc), "creature": creature, "quality": "low", "reason": reason,
        "ops": [{ "op": "set_pose_values", "source": "block", "pose": "alert", "values": { "head:yaw": yaw } }] })
}

#[test]
fn new_and_show_round_trip_and_the_binding_is_recorded() {
    let mut s = session();
    let c = creature(&mut s);
    let doc = temp("new").join("notice.motion.json");
    let made = run(&mut s, "motion.new", new_params(&c, &doc)).unwrap();
    assert_eq!(made["written"], true);
    assert_eq!(made["binding"]["class"], "exact");
    assert_eq!(made["beats"][1]["from_s"].as_f64(), Some(1.2));
    assert_eq!(made["beats"][1]["to_s"].as_f64(), Some(2.0));
    let shown = show(&mut s, &doc);
    assert_eq!(shown["summary"]["document_hash"], made["performance"]["document_hash"]);
    assert_eq!(shown["summary"]["performance_hash"], made["performance"]["performance_hash"]);
    // The document records the body's signature and proportion key.
    let a = run(&mut s, "articulation.show", json!({ "creature": c })).unwrap();
    assert_eq!(shown["summary"]["binding"]["signature"], a["signature"]);
    assert_eq!(shown["summary"]["binding"]["proportion_key"], a["proportion_key"]);
    assert_eq!(shown["summary"]["duration_s"].as_f64(), Some(2.0));
    assert_eq!(shown, show(&mut s, &doc));
    // A beat that is not a number or a duration object is refused with the shape in the hint.
    let e = run(&mut s, "motion.new", json!({ "id": "bad", "beats": [{ "id": "a" }], "dry": true })).unwrap_err();
    assert_eq!(e.code, "motion.beat");
}

#[test]
fn applying_a_pose_value_changes_the_resolved_hash_and_appears_in_the_log() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "apply");
    let before = show(&mut s, &doc);
    let applied = run(&mut s, "motion.revise.apply", set_yaw(&doc, &c, 25.0, "turn the head further")).unwrap();
    assert_eq!(applied["accepted"], true);
    assert_ne!(applied["performance_hash"], before["summary"]["performance_hash"]);
    assert_eq!(applied["performance_hash_before"], before["summary"]["performance_hash"]);
    assert_eq!(applied["diff"]["elements"]["changed"][0]["id"], "pose:block/alert");
    let after = show(&mut s, &doc);
    assert_eq!(after["summary"]["performance_hash"], applied["performance_hash"]);
    assert_eq!(after["summary"]["revision"], applied["head"]);
    let log = run(&mut s, "motion.log", json!({ "performance": path(&doc) })).unwrap();
    assert_eq!(log["revisions"][0]["reason"], "turn the head further");
    assert_eq!(log["revisions"][0]["id"], applied["head"]);
    assert_eq!(log["head"], applied["head"]);
    assert_eq!(log["count"], 2);
    let diff = run(&mut s, "motion.diff", json!({ "performance": path(&doc), "a": "root", "b": log["head"] })).unwrap();
    assert_eq!(diff["identical"], false);
    assert!(diff["summary"].as_object().unwrap().contains_key("layers"));
}

#[test]
fn ops_take_times_in_every_form_and_report_what_they_stored() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "times");
    let r = run(
        &mut s,
        "motion.revise.apply",
        json!({ "performance": path(&doc), "creature": c, "quality": "low", "reason": "move the alert key",
            "ops": [{ "op": "move_pose", "source": "block", "pose": "alert", "at": "beat:notice:0.5" }] }),
    )
    .unwrap();
    let resolved = &r["resolved"][0];
    assert_eq!((resolved["op"].as_u64(), resolved["field"].as_str()), (Some(0), Some("at")));
    assert_eq!(resolved["ref"], json!({ "beat": "notice", "at": 0.5 }));
    assert!((resolved["seconds"].as_f64().unwrap() - 1.6).abs() < 1e-4);
}

#[test]
fn a_rejected_op_lists_every_problem_with_its_op_index_and_changes_nothing() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "reject");
    let bytes = std::fs::read(&doc).unwrap();
    let ops = json!([
        { "op": "set_pose_values", "source": "block", "pose": "alert", "values": { "head:yaw": 30 } },
        { "op": "set_pose_values", "source": "block", "pose": "alrt", "values": { "head:yaw": 30 } },
        { "op": "set_pose_valuez", "source": "block" } ]);
    let e =
        run(&mut s, "motion.revise.apply", json!({ "performance": path(&doc), "creature": c, "quality": "low", "reason": "typos", "ops": ops })).unwrap_err();
    assert_eq!(e.code, "motion.revision");
    let subjects: Vec<&str> = e.diagnostics.iter().flat_map(|d| d.subjects.iter().map(String::as_str)).collect();
    assert!(subjects.contains(&"op:1") && subjects.contains(&"op:2"), "{subjects:?}");
    assert!(!subjects.contains(&"op:0"), "{subjects:?}");
    let unknown_pose = e.diagnostics.iter().find(|d| d.subjects.iter().any(|s| s == "op:1")).unwrap();
    assert!(unknown_pose.hint.as_deref().unwrap().contains("alert"), "{unknown_pose:?}");
    let unknown_op = e.diagnostics.iter().find(|d| d.subjects.iter().any(|s| s == "op:2")).unwrap();
    assert!(unknown_op.hint.as_deref().unwrap().contains("set_pose_values"), "{unknown_op:?}");
    assert_eq!(std::fs::read(&doc).unwrap(), bytes);

    // A name that does not bind to the body is refused with the nearest valid names.
    let typo = json!([{ "op": "set_pose_values", "source": "block", "pose": "alert", "values": { "head:yw": 20 } }]);
    let e =
        run(&mut s, "motion.revise.apply", json!({ "performance": path(&doc), "creature": c, "quality": "low", "reason": "typo", "ops": typo })).unwrap_err();
    assert_eq!(e.code, "motion.revision");
    let d = &e.diagnostics[0];
    assert_eq!(d.code, "binding.missing_component");
    assert!(d.hint.as_deref().unwrap().contains("head:yaw"), "{d:?}");
    // Preview says the same without failing.
    let p = run(&mut s, "motion.revise.preview", json!({ "performance": path(&doc), "creature": c, "quality": "low", "reason": "typo", "ops": typo })).unwrap();
    assert_eq!(p["accepted"], false);
    assert_eq!(p["diagnostics"][0]["op_index"], 0);
    assert_eq!(std::fs::read(&doc).unwrap(), bytes);
    // A revision needs a reason.
    let e = run(&mut s, "motion.revise.apply", json!({ "performance": path(&doc), "ops": [{ "op": "set_brief", "brief": "x" }] })).unwrap_err();
    assert_eq!(e.code, "motion.revision_reason");
}

#[test]
fn a_stale_expected_head_is_a_conflict_and_the_current_one_applies() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "conflict");
    let head = show(&mut s, &doc)["summary"]["revision"].as_str().unwrap().to_string();
    let mut stale = set_yaw(&doc, &c, 24.0, "stale");
    stale["expected_head"] = json!("root");
    let e = run(&mut s, "motion.revise.apply", stale).unwrap_err();
    assert_eq!(e.code, "motion.revision_conflict");
    let mut fresh = set_yaw(&doc, &c, 24.0, "fresh");
    fresh["expected_head"] = json!(head);
    let ok = run(&mut s, "motion.revise.apply", fresh.clone()).unwrap();
    // The same call again names the head it already moved.
    assert_eq!(run(&mut s, "motion.revise.apply", fresh).unwrap_err().code, "motion.revision_conflict");
    assert_ne!(ok["head"], json!(head));
}

#[test]
fn rollback_restores_the_earlier_resolved_performance() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "rollback");
    let first = show(&mut s, &doc);
    let (hash0, head0) = (first["summary"]["performance_hash"].clone(), first["summary"]["revision"].as_str().unwrap().to_string());
    let changed = run(&mut s, "motion.revise.apply", set_yaw(&doc, &c, 12.0, "less turn")).unwrap();
    assert_ne!(changed["performance_hash"], hash0);
    let back = run(&mut s, "motion.rollback", json!({ "performance": path(&doc), "to": head0 })).unwrap();
    assert_eq!(back["performance_hash"], hash0);
    assert_eq!((back["restored"]["matches"].as_bool(), back["restored"]["revision"].as_str()), (Some(true), Some(head0.as_str())));
    assert_eq!(show(&mut s, &doc)["summary"]["performance_hash"], hash0);
    // Nothing was deleted: the log holds the construction, the change and the rollback.
    let log = run(&mut s, "motion.log", json!({ "performance": path(&doc) })).unwrap();
    assert_eq!(log["count"], 3);
}

#[test]
fn branches_are_created_revised_listed_and_adopted() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "branches");
    let main_head = show(&mut s, &doc)["summary"]["revision"].clone();
    let made = run(&mut s, "motion.branch.create", json!({ "performance": path(&doc), "name": "wide" })).unwrap();
    assert_eq!(made["from"], main_head);
    assert_eq!(made["active"], "main");
    let mut on_branch = set_yaw(&doc, &c, 29.0, "wider turn");
    on_branch["branch"] = json!("wide");
    let applied = run(&mut s, "motion.revise.apply", on_branch).unwrap();
    assert_eq!(applied["branch"], "wide");
    let list = run(&mut s, "motion.branch.list", json!({ "performance": path(&doc) })).unwrap();
    let row = |name: &str| list["branches"].as_array().unwrap().iter().find(|b| b["name"] == name).cloned().unwrap();
    assert_eq!(row("main")["head"], main_head);
    assert_eq!(row("wide")["head"], applied["head"]);
    assert_ne!(row("main")["hash"], row("wide")["hash"]);
    assert_eq!(list["active"], "main");
    let adopted = run(&mut s, "motion.branch.adopt", json!({ "performance": path(&doc), "name": "wide" })).unwrap();
    assert_eq!((adopted["active"].as_str(), adopted["previous"].as_str()), (Some("wide"), Some("main")));
    let now = show(&mut s, &doc);
    assert_eq!(now["summary"]["branch"], "wide");
    assert_eq!(now["summary"]["performance_hash"], row("wide")["hash"]);
    assert_eq!(run(&mut s, "motion.branch.adopt", json!({ "performance": path(&doc), "name": "nope" })).unwrap_err().code, "motion.branch");
}

#[test]
fn a_frame_at_a_pose_key_has_the_authored_values_and_repeats_exactly() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "frame");
    let call = json!({ "performance": path(&doc), "creature": c, "quality": "low", "at": "key:block/alert", "images": false });
    let a = run(&mut s, "motion.frame", call.clone()).unwrap();
    assert_eq!(a["time"]["key"], "alert");
    assert!((a["time"]["t"].as_f64().unwrap() - 1.68).abs() < 1e-4);
    assert_eq!(a["binding"], "exact");
    // At a key the channels are the authored ones (head:yaw is not driven by anything else here).
    assert!((a["channels"]["head:yaw"].as_f64().unwrap() - 22.0).abs() < 0.05, "{}", a["channels"]);
    assert!((a["channels"]["neck:sway"].as_f64().unwrap() - 0.3).abs() < 1e-3);
    assert_eq!(a["contacts"].as_array().unwrap().len(), 4);
    assert!(a["contacts"].as_array().unwrap().iter().all(|k| k["state"] == "planted"));
    assert_eq!(a, run(&mut s, "motion.frame", call.clone()).unwrap());
    // Stepping is exact: the next frame is `frame:<n+1>` and a different frame.
    let n = a["time"]["frame"].as_i64().unwrap();
    let mut next = call.clone();
    next["at"] = json!(format!("frame:{}", n + 1));
    let b = run(&mut s, "motion.frame", next).unwrap();
    assert_ne!(a["frame_hash"], b["frame_hash"]);
    // A time outside the performance, and a channel that does not exist, are errors that teach.
    let mut late = call.clone();
    late["at"] = json!("9.0");
    assert_eq!(run(&mut s, "motion.frame", late).unwrap_err().code, "observe.time_range");
    let mut no_beat = call;
    no_beat["at"] = json!("beat:nope");
    let e = run(&mut s, "motion.frame", no_beat).unwrap_err();
    assert_eq!(e.code, "observe.time_form");
    assert!(e.hint.unwrap().contains("idle"));
}

#[test]
fn the_vocabulary_lists_every_gesture_and_cycle_the_library_accepts_and_each_compiles() {
    let mut s = session();
    let c = creature(&mut s);
    let v = run(&mut s, "motion.vocabulary", json!({ "topics": "gestures,cycles", "detail": "summary" })).unwrap();
    let names = |k: &str| -> Vec<String> { v[k].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect() };
    let gestures: Vec<String> = thrum_gen_motion::GESTURES.iter().map(|g| g.to_string()).collect();
    let cycles: Vec<String> = thrum_gen_motion::CYCLES.iter().map(|c| c.name.to_string()).collect();
    assert_eq!(names("gestures"), gestures);
    assert_eq!(names("cycles"), cycles);
    let ops = run(&mut s, "motion.vocabulary", json!({ "topics": "ops,style", "detail": "standard" })).unwrap();
    assert!(ops["ops"].as_array().unwrap().iter().any(|o| o["op"] == "set_pose_values" && o["fields"][2]["name"] == "values"));
    assert!(ops["style"].as_array().unwrap().iter().any(|k| k["key"] == "tempo" && k["neutral"] == 1.0));
    let dir = temp("vocabulary");
    let compile = |s: &mut Session, id: &str, source: Value| -> Value {
        let doc = dir.join(format!("{id}.motion.json"));
        run(
            s,
            "motion.new",
            json!({ "id": id, "beats": [{ "id": "b", "duration": 2.0 }], "out": path(&doc),
            "performance": { "layers": [{ "id": "l", "label": "l", "mode": "base", "level": "primary", "mask": [], "sources": [source] }] } }),
        )
        .unwrap();
        run(s, "motion.validate", json!({ "performance": path(&doc), "creature": c, "quality": "low" })).unwrap()
    };
    for g in &gestures {
        let r = compile(
            &mut s,
            &format!("g-{g}"),
            json!({ "kind": "gesture", "id": "x", "at": { "beat": "b", "at": 0.1 }, "gesture": g, "duration": 0.8, "params": {} }),
        );
        // A travelling gesture compiles only where the travel planner is present.
        let codes: Vec<&str> = r["diagnostics"].as_array().unwrap().iter().map(|d| d["code"].as_str().unwrap()).collect();
        assert!(r["valid"] == true || (g == "hop" && codes.contains(&"motion.source_unavailable")), "gesture `{g}`: {r}");
    }
    for c in thrum_gen_motion::CYCLES {
        let mut source = json!({ "kind": "cycle", "id": "x", "span": null, "cycle": c.name, "params": {} });
        if c.takes_channels {
            source["channels"] = json!(["head:yaw"]);
        }
        let r = compile(&mut s, &format!("c-{}", c.name), source);
        assert_eq!(r["valid"], true, "cycle `{}`: {r}", c.name);
    }
}

#[test]
fn explain_names_the_pose_keys_that_made_a_keyed_channel() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "explain");
    // Between the alert key (1.68 s) and the hold key (2.0 s).
    let r = run(&mut s, "motion.explain", json!({ "performance": path(&doc), "creature": c, "quality": "low", "at": "1.8", "channel": "head:yaw" })).unwrap();
    let e = &r["explanation"];
    let c0 = &e["contributions"][0];
    assert_eq!((c0["layer"].as_str(), c0["source"].as_str(), c0["kind"].as_str()), (Some("body"), Some("block"), Some("poses")));
    // The origin is one of the keys that carry this channel; the note names a pose (at a key's own time it says "at the key").
    let origin = c0["origin"]["element"].as_str().unwrap();
    assert!(["alert", "hold", "hear", "drift"].contains(&origin), "{c0}");
    assert!(c0["note"].as_str().unwrap().contains(origin), "{c0}");
    let sum: f64 = e["neutral"].as_f64().unwrap() + e["contributions"].as_array().unwrap().iter().map(|c| c["value"].as_f64().unwrap()).sum::<f64>();
    assert!((sum - e["value"].as_f64().unwrap()).abs() < 1e-4);
    let keys = &r["keys"][0];
    assert!(keys["before"]["id"].is_string() && keys["after"]["id"].is_string(), "{keys}");
    assert!(keys["before"]["t"].as_f64().unwrap() <= 1.8 && keys["after"]["t"].as_f64().unwrap() > 1.8, "{keys}");
    let e =
        run(&mut s, "motion.explain", json!({ "performance": path(&doc), "creature": c, "quality": "low", "at": "1.8", "channel": "head:yw" })).unwrap_err();
    assert_eq!(e.code, "observe.subject");
    assert!(e.hint.unwrap().contains("head:yaw"));
}

fn require_gpu(s: &mut Session) {
    if let Err(e) = run(s, "adapter", json!({})) {
        panic!("GPU TEST BLOCKED: {e}");
    }
}

#[test]
fn a_sheet_is_one_bounded_labelled_image_with_a_manifest_entry() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "sheet");
    require_gpu(&mut s);
    let out = temp("sheet-out").join("sheet.png");
    let r = run(
        &mut s,
        "motion.sheet",
        json!({ "performance": path(&doc), "creature": c, "quality": "low", "texture_size": 64, "times": "keys", "views": "side,top",
            "max_px": 768, "out": path(&out) }),
    )
    .unwrap();
    let image = thrum_gen_export::decode_png(&std::fs::read(&out).unwrap()).unwrap();
    assert!(image.width.max(image.height) <= 768, "{}x{}", image.width, image.height);
    assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(image.width.into()), Some(image.height.into())));
    let times = r["times"].as_array().unwrap();
    assert_eq!(times.iter().map(|t| t["key"].as_str().unwrap()).collect::<Vec<_>>(), ["rest", "alert", "hold"]);
    assert_eq!(r["rows"], 2);
    let entry = &r["images"][0];
    assert!(entry["id"].as_str().unwrap().starts_with("img-") && entry["id"].as_str().unwrap().len() == 12);
    assert_eq!(entry["png_hash"], r["png_hash"]);
    assert!(out.parent().unwrap().join("evidence.json").exists());
    // The numbers alone need no GPU, and an explicit size that cannot fit is refused before any tile is drawn.
    let data =
        run(&mut s, "motion.sheet", json!({ "performance": path(&doc), "creature": c, "quality": "low", "times": "uniform:4", "images": false })).unwrap();
    assert_eq!(data["times"].as_array().unwrap().len(), 4);
    let e = run(
        &mut s,
        "motion.sheet",
        json!({ "performance": path(&doc), "creature": c, "quality": "low", "times": "uniform:12", "size": 256, "max_px": 512, "out": path(&out) }),
    )
    .unwrap_err();
    assert_eq!(e.code, "render.sheet_too_large");
}

#[test]
fn an_onion_skin_ghosts_earlier_and_later_frames_around_a_time() {
    let mut s = session();
    let (c, doc) = fixture(&mut s, "onion");
    require_gpu(&mut s);
    let out = temp("onion-out").join("onion.png");
    let r = run(
        &mut s,
        "motion.onion",
        json!({ "performance": path(&doc), "creature": c, "quality": "low", "texture_size": 64, "at": "key:block/alert", "before": 2, "after": 1,
            "interval": 0.1, "views": "three-quarter", "size": 256, "out": path(&out) }),
    )
    .unwrap();
    let image = thrum_gen_export::decode_png(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!((image.width, image.height), (256, 256));
    let times = r["times"].as_array().unwrap();
    assert_eq!(times.len(), 4);
    assert_eq!(times.iter().filter(|t| t["tint"] == "cool").count(), 2);
    assert_eq!(times.iter().filter(|t| t["tint"] == "warm").count(), 1);
    // The nearer earlier ghost is the more opaque one.
    assert!(times[1]["alpha"].as_f64().unwrap() > times[0]["alpha"].as_f64().unwrap());
    assert_eq!(r["measure"]["pose_distance"].as_array().unwrap().len(), 3);
    assert!(r["images"][0]["id"].as_str().unwrap().starts_with("img-"));
    let follow = run(
        &mut s,
        "motion.onion",
        json!({ "performance": path(&doc), "creature": c, "quality": "low", "at": "1.0", "views": "follow:side", "out": path(&out) }),
    )
    .unwrap_err();
    assert_eq!(follow.code, "observe.camera_follow");
}
