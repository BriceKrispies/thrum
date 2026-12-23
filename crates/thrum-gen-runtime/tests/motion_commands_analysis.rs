//! The measurement, diagnostic, critique, comparison, variation, retarget and bake commands of
//! `docs/motion-api.md` sections 6 to 9 through the command layer, on the CPU at low quality. The
//! last three tests need a Vulkan adapter and fail with `GPU TEST BLOCKED:` without one.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use thrum_gen_runtime::{run, Session};

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s
}

fn creature(s: &mut Session, tick: u64) -> String {
    let c = run(s, "generate", json!({ "species": "quadruped", "seed": 7 })).unwrap()["handle"].as_str().unwrap().to_string();
    run(s, "advance", json!({ "creature": c, "ticks": tick, "out": c })).unwrap();
    c
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-gen-motion-analysis-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn path(p: &Path) -> String {
    p.display().to_string()
}

/// A performance of one 3 s beat: a keyed root move of `move_z` metres forward and a heading change
/// of `turn_deg` degrees across the first second, with a plant of `plant_weight` on the feet when
/// that is not 0, and a tail follower.
fn build(s: &mut Session, name: &str, plant_weight: f64, turn_deg: f64, move_z: f64) -> (String, PathBuf) {
    let c = creature(s, 400);
    let doc = temp(name).join("move.motion.json");
    run(
        s,
        "motion.new",
        json!({ "id": "move", "name": "Move", "fps": 24, "creature": c, "quality": "low", "out": path(&doc),
            "intent": { "brief": "Steps forward and turns.", "qualities": {} },
            "beats": [{ "id": "go", "duration": 3.0, "purpose": "move" }] }),
    )
    .unwrap();
    let track = |v: f64| {
        json!({ "extrapolate": "hold", "keys": [
            { "at": { "beat": "go", "at": 0 }, "value": 0, "interp": { "kind": "linear" } },
            { "at": { "beat": "go", "at": 1 }, "value": v, "interp": { "kind": "linear" } } ] })
    };
    let mut tracks = serde_json::Map::new();
    if move_z != 0.0 {
        tracks.insert("root:z".into(), track(move_z));
    }
    if turn_deg != 0.0 {
        tracks.insert("root:heading".into(), track(turn_deg));
    }
    let mut ops = vec![
        json!({ "op": "add_layer", "layer": { "id": "body", "label": "move", "mode": "base", "level": "primary", "mask": [], "sources": [
            { "kind": "keys", "id": "k", "span": null, "tracks": tracks } ] } }),
        json!({ "op": "add_dynamic", "dynamic": { "id": "tail-follow", "target": "tail", "level": "secondary", "frequency_hz": 2.6, "damping": 0.45,
            "gain": 1, "falloff": 0.6, "drag": 0.3, "gravity": 0.2, "span": null } }),
    ];
    if plant_weight != 0.0 {
        ops.push(
            json!({ "op": "add_constraint", "constraint": { "id": "feet", "spec": { "kind": "plant", "effector": "@supports", "at": { "kind": "current" } },
            "span": { "from": "beat:go", "to": "beat:go:end" }, "blend_in": 0, "blend_out": 0, "weight": plant_weight, "priority": 10, "tolerance": 0.01 } }),
        );
    }
    run(s, "motion.revise.apply", json!({ "performance": path(&doc), "creature": c, "quality": "low", "reason": "construct", "ops": ops })).unwrap();
    (c, doc)
}

fn base(doc: &Path, c: &str) -> Value {
    json!({ "performance": path(doc), "creature": c, "quality": "low" })
}

/// The performance and the body, for the commands that take no mesh quality.
fn plain(doc: &Path, c: &str) -> Value {
    json!({ "performance": path(doc), "creature": c })
}

fn with(mut v: Value, extra: Value) -> Value {
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    v
}

#[test]
fn a_trail_follows_a_body_under_a_keyed_root_move() {
    let mut s = session();
    let (c, doc) = build(&mut s, "trail", 0.0, 0.0, 1.5);
    let r = run(&mut s, "motion.trails", with(base(&doc, &c), json!({ "landmarks": ["body"], "images": false, "table": true }))).unwrap();
    let t = &r["trails"][0];
    assert_eq!(t["landmark"], "body");
    assert!(t["length_m"].as_f64().unwrap() > 1.3, "{t}");
    let z: Vec<f64> = t["table"]["p"].as_array().unwrap().iter().map(|p| p[2].as_f64().unwrap()).collect();
    assert!(z.last().unwrap() - z.first().unwrap() > 1.3);
    // Taken in the root frame the same body barely travels.
    let root = run(&mut s, "motion.trails", with(base(&doc, &c), json!({ "landmarks": ["body"], "images": false, "frame": "root" }))).unwrap();
    assert!(root["trails"][0]["length_m"].as_f64().unwrap() < 0.1 * t["length_m"].as_f64().unwrap());
}

#[test]
fn the_timeline_lists_every_element_by_id() {
    let mut s = session();
    let (c, doc) = build(&mut s, "timeline", 1.0, 0.0, 0.0);
    let r = run(&mut s, "motion.timeline", with(base(&doc, &c), json!({ "fps": 24 }))).unwrap();
    let rows: Vec<&str> = r["rows"].as_array().unwrap().iter().filter_map(|x| x["row"].as_str()).collect();
    for want in ["layer:body", "constraint:feet", "dynamic:tail-follow"] {
        assert!(rows.contains(&want), "{want} missing from {rows:?}");
    }
    assert_eq!(r["beats"][0]["id"], "go");
    assert!(r["frame_grid"]["count"].as_i64().unwrap() >= 72);
}

#[test]
fn a_weak_plant_while_the_body_turns_is_a_slide_charged_to_the_constraint_and_not_a_lost_contact() {
    let mut s = session();
    let (c, doc) = build(&mut s, "slide", 0.6, 40.0, 0.0);
    let r = run(&mut s, "motion.diagnose", with(base(&doc, &c), json!({ "limit": 50 }))).unwrap();
    let findings = r["findings"].as_array().unwrap();
    let slide: Vec<&Value> = findings.iter().filter(|f| f["validator"] == "contact.slide").collect();
    assert!(!slide.is_empty(), "no slide in {findings:?}");
    assert!(slide.iter().any(|f| f["responsible"].as_array().unwrap().iter().any(|e| e == "feet")), "{slide:?}");
    assert!(findings.iter().all(|f| f["validator"] != "contact.lost"), "{findings:?}");
    // The constants used are echoed by name.
    assert!(r["thresholds"].as_object().unwrap().len() > 10);
}

#[test]
fn diagnosing_against_the_previous_head_shows_the_slide_fixed_and_nothing_introduced() {
    let mut s = session();
    let (c, doc) = build(&mut s, "delta", 0.6, 40.0, 0.0);
    let before = run(&mut s, "motion.log", json!({ "performance": path(&doc), "limit": 1 })).unwrap()["head"].as_str().unwrap().to_string();
    run(
        &mut s,
        "motion.revise.apply",
        with(
            base(&doc, &c),
            json!({ "reason": "stop turning the body over planted feet",
            "ops": [{ "op": "scale_keys", "source": "k", "channels": ["root:heading"], "factor": 0 }] }),
        ),
    )
    .unwrap();
    let r = run(&mut s, "motion.diagnose", with(base(&doc, &c), json!({ "against": before }))).unwrap();
    let d = &r["delta"];
    assert!(!d["fixed"].as_array().unwrap().is_empty(), "{d}");
    assert!(d["introduced"].as_array().unwrap().is_empty(), "{d}");
}

#[test]
fn an_observation_addressed_by_a_revision_and_rechecked_is_resolved() {
    let mut s = session();
    let (c, doc) = build(&mut s, "critique", 1.0, 0.0, 0.0);
    let observed = run(
        &mut s,
        "motion.critique.observe",
        with(
            plain(&doc, &c),
            json!({ "aspect": "timing", "verdict": "weak", "statement": "The move reads late.", "evidence": ["signal:hold.length@body=0.2"], "beats": ["go"] }),
        ),
    )
    .unwrap();
    assert_eq!(observed["observation"]["id"], "obs-1");
    assert_eq!(observed["observation"]["status"], "open");
    let e = run(&mut s, "motion.critique.observe", with(plain(&doc, &c), json!({ "aspect": "timing", "verdict": "weak", "statement": "", "evidence": [] })))
        .unwrap_err();
    assert!(e.code.starts_with("critique."), "{}", e.code);
    // A revision that addresses the observation (any valid change).
    run(
        &mut s,
        "motion.revise.apply",
        with(
            base(&doc, &c),
            json!({ "reason": "start the move earlier", "addresses": ["obs-1"],
            "ops": [{ "op": "set_brief", "brief": "Steps forward at once and turns." }] }),
        ),
    )
    .unwrap();
    let listed = run(&mut s, "motion.critique.list", json!({ "performance": path(&doc) })).unwrap();
    assert_eq!(listed["observations"][0]["status"], "addressed");
    let rechecked = run(
        &mut s,
        "motion.critique.recheck",
        with(
            plain(&doc, &c),
            json!({ "observation": "obs-1", "outcome": "resolved", "statement": "It reads at once now.", "evidence": ["signal:hold.length@body=0.0"] }),
        ),
    )
    .unwrap();
    assert_eq!(rechecked["status"], "resolved");
    let listed = run(&mut s, "motion.critique.list", json!({ "performance": path(&doc), "status": "resolved" })).unwrap();
    assert_eq!(listed["counts"]["resolved"], 1);
}

#[test]
fn comparing_a_revision_with_itself_is_identical() {
    let mut s = session();
    let (c, doc) = build(&mut s, "compare", 1.0, 0.0, 0.0);
    let r = run(&mut s, "motion.compare", with(base(&doc, &c), json!({ "a": "main", "b": "main", "images": false }))).unwrap();
    assert_eq!(r["identical"], true);
    assert!(r["landmarks"].as_array().unwrap().is_empty());
}

#[test]
fn variations_create_one_branch_per_accepted_alternative_and_leave_the_active_branch_alone() {
    let mut s = session();
    let (c, doc) = build(&mut s, "variations", 1.0, 0.0, 0.0);
    let alt = |label: &str, brief: &str| json!({ "label": label, "change": { "kind": "ops", "ops": [{ "op": "set_brief", "brief": brief }] } });
    let r = run(&mut s, "motion.variations", with(base(&doc, &c), json!({ "alternatives": [alt("Wide", "wide"), alt("Narrow", "narrow")], "images": false })))
        .unwrap();
    assert_eq!(r["candidates"].as_array().unwrap().len(), 2);
    assert!(r["candidates"].as_array().unwrap().iter().all(|x| x["accepted"] == true), "{r}");
    let branches = run(&mut s, "motion.branch.list", json!({ "performance": path(&doc) })).unwrap();
    let names: Vec<&str> = branches["branches"].as_array().unwrap().iter().filter_map(|b| b["name"].as_str()).collect();
    assert!(names.contains(&"var-1-wide") && names.contains(&"var-1-narrow"), "{names:?}");
    assert_eq!(branches["active"], "main");
    let e = run(&mut s, "motion.variations", with(base(&doc, &c), json!({ "alternatives": [alt("Only", "x")], "images": false }))).unwrap_err();
    assert_eq!(e.code, "motion.revision");
}

#[test]
fn retargeting_to_a_juvenile_body_is_adapted() {
    let mut s = session();
    let (c, doc) = build(&mut s, "retarget", 1.0, 0.0, 0.0);
    let young = creature(&mut s, 100);
    let r =
        run(&mut s, "motion.retarget", json!({ "performance": path(&doc), "creature": young, "from_creature": c, "quality": "low", "images": false })).unwrap();
    assert_eq!(r["class"], "adapted", "{r}");
    assert_eq!(r["written"], false);
}

#[test]
fn a_bake_has_the_expected_frames_and_a_glb_that_validates_with_a_root_translation_channel() {
    let mut s = session();
    let (c, doc) = build(&mut s, "bake", 0.0, 0.0, 1.5);
    let out = temp("bake-out").join("move.glb");
    let r = run(&mut s, "motion.bake", with(base(&doc, &c), json!({ "fps": 30, "out": path(&out) }))).unwrap();
    assert_eq!(r["frames"], 91);
    assert_eq!(r["glb"]["valid"], true, "{}", r["glb"]);
    assert_eq!(r["passed"], true, "{}", r["max_error"]);
    let bytes = std::fs::read(&out).unwrap();
    assert!(thrum_gen_export::validate_glb(&bytes).valid);
    let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let doc: Value = serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
    let channels = doc["animations"][0]["channels"].as_array().unwrap();
    assert!(channels.iter().any(|c| c["target"]["node"] == 0 && c["target"]["path"] == "translation"), "{channels:?}");
    assert!(doc["animations"][0]["extras"]["ontogen"]["performance"]["hash"].is_string());
}

#[test]
fn variations_take_time_strings_in_ops_and_a_times_set() {
    let mut s = session();
    let (c, doc) = build(&mut s, "var-times", 1.0, 0.0, 0.0);
    // `beat:go:0.5` in an op's time field goes through the same grammar as `motion.revise.*`.
    let alt = |label: &str, at: &str| {
        json!({ "label": label, "change": { "kind": "ops", "ops": [{ "op": "add_constraint", "constraint": { "id": format!("hold-{label}"),
            "spec": { "kind": "plant", "effector": "@supports", "at": { "kind": "current" } }, "span": { "from": "beat:go", "to": at },
            "blend_in": 0, "blend_out": 0, "weight": 1.0, "priority": 5, "tolerance": 0.01 } }] } })
    };
    let r = run(
        &mut s,
        "motion.variations",
        with(
            base(&doc, &c),
            json!({ "alternatives": [alt("half", "beat:go:0.5"), alt("end", "beat:go:end")], "times": "beat:go:0.25,beat:go:0.75", "images": false }),
        ),
    )
    .unwrap();
    assert!(r["candidates"].as_array().unwrap().iter().all(|x| x["accepted"] == true), "{r}");
}

#[test]
fn a_revision_preview_reports_the_diagnostics_delta_by_finding_id() {
    let mut s = session();
    let (c, doc) = build(&mut s, "preview", 0.6, 40.0, 0.0);
    let ops = json!([{ "op": "scale_keys", "source": "k", "channels": ["root:heading"], "factor": 0 }]);
    let r = run(&mut s, "motion.revise.preview", with(base(&doc, &c), json!({ "reason": "stop turning", "ops": ops, "images": false }))).unwrap();
    let d = &r["diagnostics_delta"];
    assert!(d["counts"]["fixed"].as_u64().unwrap() > 0, "{d}");
    assert_eq!(d["counts"]["introduced"], 0, "{d}");
    // `quick` skips the diagnosis.
    let q =
        run(&mut s, "motion.revise.preview", with(base(&doc, &c), json!({ "reason": "stop turning", "ops": ops, "quick": true, "images": false }))).unwrap();
    assert!(q.get("diagnostics_delta").is_none());
}

#[test]
fn diagnose_leads_with_the_signal_and_lists_findings_grouped_with_a_limit() {
    let mut s = session();
    let (c, doc) = build(&mut s, "grouped", 0.6, 40.0, 0.0);
    let r = run(&mut s, "motion.diagnose", base(&doc, &c)).unwrap();
    assert!(r["summary"]["signal"].is_number() && r["summary"]["top"].is_array(), "{}", r["summary"]);
    let groups = r["groups"].as_array().unwrap();
    assert!(groups.len() <= 20 && groups.iter().all(|g| g["count"].as_u64().unwrap() >= 1));
    assert!(r["total"].as_u64().unwrap() >= groups.len() as u64);
    let full = run(&mut s, "motion.diagnose", with(base(&doc, &c), json!({ "detail": "full" }))).unwrap();
    assert_eq!(full["findings"].as_array().unwrap().len() as u64, full["total"].as_u64().unwrap());
}

#[test]
fn a_derived_beat_without_its_source_is_kept_with_a_warning_and_the_op_to_finish_it() {
    let mut s = session();
    let c = creature(&mut s, 400);
    let doc = temp("derived").join("d.motion.json");
    let r = run(
        &mut s,
        "motion.new",
        json!({ "id": "d", "creature": c, "quality": "low", "out": path(&doc), "intent": { "brief": "x", "qualities": {} },
            "beats": [{ "id": "walk", "duration": { "kind": "derived", "source": "walk", "pad": 0.3 }, "purpose": "go" }] }),
    )
    .unwrap();
    assert_eq!(r["pending_derived"][0]["beat"], "walk");
    assert!(r["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "motion.derived_pending"));
}

#[test]
fn the_vocabulary_style_rows_come_from_the_motion_crate() {
    let mut s = session();
    let v = run(&mut s, "motion.vocabulary", json!({ "topics": ["style"], "detail": "standard" })).unwrap();
    let rows = v["style"].as_array().unwrap();
    assert_eq!(rows.len(), thrum_gen_motion::style_keys().len());
    assert!(rows.iter().all(|r| r["doc"].is_string() && r.get("min").is_some()));
}

// ------------------------------------------------------------------ GPU smoke tests

fn require_gpu(s: &mut Session) {
    if let Err(e) = run(s, "adapter", json!({})) {
        panic!("GPU TEST BLOCKED: {e}");
    }
}

fn png_exists(p: &Path) {
    assert!(std::fs::metadata(p).map(|m| m.len() > 100).unwrap_or(false), "{} was not written", p.display());
}

#[test]
fn trails_draw_into_one_image_with_a_manifest_entry() {
    let mut s = session();
    let (c, doc) = build(&mut s, "gpu-trails", 0.0, 0.0, 1.5);
    require_gpu(&mut s);
    let out = temp("gpu-trails-out").join("trails.png");
    let r = run(&mut s, "motion.trails", with(base(&doc, &c), json!({ "landmarks": ["body", "head"], "size": 256, "out": path(&out) }))).unwrap();
    png_exists(&out);
    assert!(r["images"][0]["id"].as_str().unwrap().starts_with("img-"));
}

#[test]
fn contacts_write_a_footfall_diagram_and_map() {
    let mut s = session();
    let (c, doc) = build(&mut s, "gpu-contacts", 1.0, 0.0, 0.0);
    require_gpu(&mut s);
    let dir = temp("gpu-contacts-out");
    let r = run(&mut s, "motion.contacts", with(base(&doc, &c), json!({ "out_dir": path(&dir) }))).unwrap();
    png_exists(&dir.join("footfall-diagram.png"));
    png_exists(&dir.join("footfall-map.png"));
    assert!(r["summary"].is_object());
}

#[test]
fn compare_draws_both_revisions_side_by_side() {
    let mut s = session();
    let (c, doc) = build(&mut s, "gpu-compare", 0.6, 40.0, 0.0);
    require_gpu(&mut s);
    run(
        &mut s,
        "motion.revise.apply",
        with(base(&doc, &c), json!({ "reason": "stop turning", "ops": [{ "op": "scale_keys", "source": "k", "channels": ["root:heading"], "factor": 0 }] })),
    )
    .unwrap();
    let dir = temp("gpu-compare-out");
    let r = run(&mut s, "motion.compare", with(base(&doc, &c), json!({ "a": "root", "b": "main", "out_dir": path(&dir), "size": 128 }))).unwrap();
    png_exists(&dir.join("compare.png"));
    assert_eq!(r["identical"], false);
}

#[test]
fn a_shot_camera_object_and_follow_world_views_both_render() {
    let mut s = session();
    let (c, doc) = build(&mut s, "gpu-views", 0.0, 40.0, 1.5);
    require_gpu(&mut s);
    let out = temp("gpu-views-out").join("sheet.png");
    run(
        &mut s,
        "motion.sheet",
        with(base(&doc, &c), json!({ "times": "uniform:3", "views": [{ "yaw_deg": 40, "pitch_deg": 12, "distance_heights": 3.0 }, "follow:side", "follow_world:side"], "size": 128, "out": path(&out) })),
    )
    .unwrap();
    png_exists(&out);
}

#[test]
fn a_focus_frames_the_head_region() {
    let mut s = session();
    let (c, doc) = build(&mut s, "gpu-focus", 0.0, 0.0, 0.0);
    require_gpu(&mut s);
    let out = temp("gpu-focus-out").join("head.png");
    run(&mut s, "motion.sheet", with(base(&doc, &c), json!({ "times": "uniform:2", "focus": "head", "views": ["front"], "size": 128, "out": path(&out) })))
        .unwrap();
    png_exists(&out);
    let e = run(&mut s, "motion.sheet", with(base(&doc, &c), json!({ "times": "uniform:2", "focus": "nowhere", "size": 128, "out": path(&out) }))).unwrap_err();
    assert_eq!(e.code, "observe.subject");
}
