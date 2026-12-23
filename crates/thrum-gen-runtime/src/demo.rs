//! The end-to-end demonstration scenario, driven entirely through the public
//! command layer (`commands::run`) — exactly what an external agent would send
//! over `ontogen serve`. It writes every artifact and a JSON summary. Screenshots of the creature
//! come from the evaluation harness (`eval.*`), and quality control (`qc`) is run on the results.

use crate::commands::{def, run, CommandSpec, Params, Ty};
use crate::session::{write_atomic, Session};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use thrum_gen_core::{OntogenError, Result};

/// A reference creature: name, species, seed, ticks, event files, description.
type ReferenceCase<'a> = (&'a str, &'a str, u64, u64, Vec<&'a str>, &'a str);

struct Demo {
    out: PathBuf,
    events_dir: PathBuf,
    steps: Vec<Value>,
    commands: Vec<Value>,
    size: u64,
    /// Assertions made since the last recorded step.
    checked: Vec<String>,
}

impl Demo {
    fn path(&self, rel: &str) -> String {
        self.out.join(rel).display().to_string().replace('\\', "/")
    }

    /// Run one command, record it (with its parameters) and return its result.
    fn cmd(&mut self, session: &mut Session, command: &str, params: Value) -> Result<Value> {
        let result = run(session, command, params.clone());
        self.commands.push(json!({ "command": command, "params": params, "ok": result.is_ok(),
            "error": result.as_ref().err().map(|e| json!({ "code": e.code, "message": e.message })) }));
        result
    }

    /// Record the step together with the assertions made for it since the previous step.
    fn step(&mut self, number: u32, title: &str, evidence: Value) {
        let checked = std::mem::take(&mut self.checked);
        self.steps.push(json!({ "step": number, "title": title, "checked": checked, "evidence": evidence }));
    }

    /// Assert something about a step. A false assertion ends the demonstration with `demo.check_failed`.
    fn check(&mut self, step: u32, holds: bool, what: &str) -> Result<()> {
        if !holds {
            return Err(fail(step, what));
        }
        self.checked.push(what.to_string());
        Ok(())
    }
}

fn fail(step: u32, what: &str) -> OntogenError {
    OntogenError::new("demo.check_failed", format!("demonstration step {step} failed its check: {what}")).subject(format!("step {step}"))
}

/// Find, among `seeds`, the seed whose genome maximises `score` — reference creatures are
/// selected individuals of the species, never hand-built meshes.
fn search_seed(session: &mut Session, species: &str, seeds: std::ops::Range<u64>, score: impl Fn(&Value) -> f64) -> Result<(u64, f64)> {
    let mut best = (seeds.start, f64::MIN);
    for seed in seeds {
        let r = run(session, "generate", json!({ "species": species, "seed": seed }))?;
        let s = score(&r["traits"]);
        if s > best.1 {
            best = (seed, s);
        }
    }
    Ok(best)
}

fn t(traits: &Value, name: &str) -> f64 {
    traits[name].as_f64().unwrap_or(0.0)
}

fn run_demo(session: &mut Session, p: &Params) -> Result<Value> {
    let out = PathBuf::from(p.str("out").unwrap_or("artifacts/demo"));
    let events_dir = PathBuf::from(p.str("events_dir").unwrap_or("assets/gen/events"));
    let species_file = PathBuf::from(p.str("species_file").unwrap_or("assets/gen/species/quadruped.json"));
    for required in [events_dir.join("swimming.json"), events_dir.join("cold.json"), events_dir.join("highland.json"), species_file.clone()] {
        if !required.is_file() {
            return Err(OntogenError::new("demo.missing_input", format!("`{}` was not found", required.display()))
                .hint("run the demonstration from the repository root, or pass `events_dir` and `species_file`"));
        }
    }
    std::fs::create_dir_all(&out).map_err(|e| OntogenError::new("io.create_dir", format!("cannot create `{}`: {e}", out.display())))?;
    let size = p.ranged("size", 64, 4096)?.unwrap_or(768);
    let mut d = Demo { out, events_dir, steps: Vec::new(), commands: Vec::new(), size, checked: Vec::new() };
    let size = d.size;
    // Tile size of the evaluation sheets.
    let tile = (size / 3).max(32);
    let seed = p.u64("seed").unwrap_or(42);

    // 1. Generate a creature from the seed.
    let c0 = d.path("creature-42.json");
    let gen = d.cmd(session, "generate", json!({ "species": "quadruped", "seed": seed, "out": c0 }))?;
    let hash0 = gen["creature"]["state_hash"].clone();
    d.step(1, "Generate a creature from the seed", json!({ "file": c0, "creature": gen["creature"], "traits": gen["traits"] }));

    // 2. Export its initial GLB.
    let glb0 = d.path("creature-42-initial.glb");
    let e0 = d.cmd(session, "export", json!({ "creature": c0, "format": "glb", "out": glb0 }))?;
    d.step(
        2,
        "Export the initial GLB",
        json!({ "file": glb0, "bytes": e0["bytes"], "vertices": e0["vertices"], "triangles": e0["triangles"],
        "bones": e0["bones"], "animations": e0["animations"], "valid": e0["validation"]["valid"] }),
    );

    // 3. Headless screenshot.
    let shot0 = d.path("screenshots/initial-three-quarter.png");
    let r0 = d.cmd(session, "render", json!({ "creature": c0, "camera": "three-quarter", "width": size, "height": size, "out": shot0 }))?;
    let sheet0 = d.path("screenshots/initial-views.png");
    d.cmd(session, "render.sheet", json!({ "creature": c0, "out": sheet0, "out_dir": d.path("screenshots/initial"), "width": size / 2, "height": size / 2 }))?;
    d.step(3, "Produce a headless screenshot", json!({ "file": shot0, "views": sheet0, "adapter": r0["adapter"], "render": r0["render"] }));

    // 4. Apply swimming and cold-exposure events.
    let c1 = d.path("creature-42-events.json");
    let swim = d.events_dir.join("swimming.json").display().to_string();
    let cold = d.events_dir.join("cold.json").display().to_string();
    let a1 = d.cmd(session, "event.apply", json!({ "creature": c0, "input": swim, "out": c1 }))?;
    let a2 = d.cmd(session, "event.apply", json!({ "creature": c1, "input": cold, "out": c1 }))?;
    d.step(4, "Apply swimming and cold-exposure events", json!({ "file": c1, "swimming": { "applied": a1["report"]["applied"], "tick_after": a1["report"]["tick_after"] },
        "cold": { "applied": a2["report"]["applied"], "tick_after": a2["report"]["tick_after"] }, "features_activated": [a1["report"]["features_activated"].clone(), a2["report"]["features_activated"].clone()] }));

    // 5. Advance the developmental timeline.
    let c2 = d.path("creature-42-adapted.json");
    let adv = d.cmd(session, "advance", json!({ "creature": c1, "ticks": 500, "out": c2 }))?;
    let hash2 = adv["creature"]["state_hash"].clone();
    d.step(
        5,
        "Advance the developmental timeline",
        json!({ "file": c2, "tick": adv["creature"]["tick"], "stage": adv["creature"]["stage"],
        "state_hash": hash2, "features": adv["creature"]["features"] }),
    );

    // 6. Measurable changes in morphology, and why.
    let cmp = d.cmd(session, "compare", json!({ "a": c0, "b": c2 }))?;
    let why_tail = d.cmd(session, "explain", json!({ "creature": c2, "param": "tail_flatten" }))?;
    let why_coat = d.cmd(session, "explain", json!({ "creature": c2, "param": "coat" }))?;
    let m0 = d.cmd(session, "mesh.stats", json!({ "creature": c0 }))?;
    let m2 = d.cmd(session, "mesh.stats", json!({ "creature": c2 }))?;
    let changed = cmp["phenotype_changes"].as_object().map(|o| o.len()).unwrap_or(0);
    d.check(6, changed >= 5, &format!("at least five phenotype parameters changed (found {changed})"))?;
    let (volume0, volume2) = (m0["report"]["volume"].as_f64(), m2["report"]["volume"].as_f64());
    d.check(6, volume0.is_some() && volume2.is_some() && volume0 != volume2, &format!("the mesh volume changed ({volume0:?} to {volume2:?})"))?;
    d.step(6, "Show measurable changes in morphology", json!({
        "phenotype_changes": cmp["phenotype_changes"], "nodes_only_in_adapted": cmp["nodes_only_in_b"], "topology_differs": cmp["topology_differs"],
        "explain_tail_flatten": { "value": why_tail["value"], "contributing_events": why_tail["contributing_events"].as_array().map(|a| a.iter().map(|e| e["id"].clone()).collect::<Vec<_>>()) },
        "explain_coat": { "value": why_coat["value"], "contributing_events": why_coat["contributing_events"].as_array().map(|a| a.iter().map(|e| e["id"].clone()).collect::<Vec<_>>()) },
        "mesh_initial": { "vertices": m0["report"]["vertices"], "triangles": m0["report"]["triangles"], "volume": m0["report"]["volume"], "area": m0["report"]["surface_area"], "bounds_max": m0["report"]["bounds_max"], "valid": m0["valid"] },
        "mesh_adapted": { "vertices": m2["report"]["vertices"], "triangles": m2["report"]["triangles"], "volume": m2["report"]["volume"], "area": m2["report"]["surface_area"], "bounds_max": m2["report"]["bounds_max"], "valid": m2["valid"] },
    }));

    // 7. Render the adapted creature.
    let shot2 = d.path("screenshots/adapted-three-quarter.png");
    d.cmd(session, "render", json!({ "creature": c2, "camera": "three-quarter", "width": size, "height": size, "out": shot2 }))?;
    let sheet2 = d.path("screenshots/adapted-views.png");
    d.cmd(session, "render.sheet", json!({ "creature": c2, "out": sheet2, "out_dir": d.path("screenshots/adapted"), "width": size / 2, "height": size / 2 }))?;
    let stages = d.path("screenshots/adapted-stages.png");
    let st = d.cmd(session, "render.stages", json!({ "creature": c2, "out": stages, "camera": "side", "width": size / 2, "height": size / 2 }))?;
    let passes: Vec<String> = ["albedo", "normals", "depth", "id", "skeleton", "weights"]
        .iter()
        .map(|pass| {
            let path = d.path(&format!("screenshots/passes/adapted-{pass}.png"));
            d.cmd(session, "render", json!({ "creature": c2, "camera": "three-quarter", "pass": pass, "width": size / 2, "height": size / 2, "out": path }))
                .map(|_| path)
        })
        .collect::<Result<_>>()?;
    let diagnostics = d.path("screenshots/adapted-diagnostics.png");
    d.cmd(session, "eval.diagnostics", json!({ "creature": c2, "out": diagnostics, "size": tile }))?;
    let expressions = d.path("screenshots/adapted-expressions.png");
    d.cmd(session, "eval.expressions", json!({ "creature": c2, "out": expressions, "size": tile }))?;
    d.step(
        7,
        "Render the adapted creature",
        json!({ "file": shot2, "views": sheet2, "stages_sheet": stages, "stages": st["stages"], "passes": passes,
        "diagnostics_sheet": diagnostics, "expressions_sheet": expressions }),
    );

    // 8. Animate it walking.
    let info = d.cmd(session, "animation.info", json!({ "creature": c2 }))?;
    let walk = info["animations"].as_array().and_then(|a| a.iter().find(|x| x["animation"] == "walk")).cloned().unwrap_or(Value::Null);
    let cycle = walk["duration_s"].as_f64().unwrap_or(1.0);
    let mut frames = Vec::new();
    for i in 0..4 {
        let time = cycle * i as f64 / 4.0;
        let path = d.path(&format!("screenshots/walk/walk-{i}.png"));
        d.cmd(
            session,
            "render",
            json!({ "creature": c2, "animation": "walk", "time": time, "camera": "side", "width": size / 2, "height": size / 2, "out": path }),
        )?;
        frames.push(json!({ "time": time, "file": path }));
    }
    let pose_a = d.cmd(session, "pose", json!({ "creature": c2, "animation": "walk", "time": 0.0 }))?;
    let pose_b = d.cmd(session, "pose", json!({ "creature": c2, "animation": "walk", "time": cycle * 0.25 }))?;
    let moved =
        pose_a["bones"].as_array().zip(pose_b["bones"].as_array()).map(|(a, b)| a.iter().zip(b).filter(|(x, y)| x["local"] != y["local"]).count()).unwrap_or(0);
    d.check(8, moved >= 8, &format!("at least 8 bones move between two walk poses (found {moved})"))?;
    let motion_sheet = d.path("screenshots/adapted-motion.png");
    d.cmd(session, "eval.motion", json!({ "creature": c2, "out": motion_sheet, "size": tile, "animations": ["idle", "walk", "run", "turn"] }))?;
    let walk_report = d.cmd(session, "motion.report", json!({ "creature": c2, "animation": "walk" }))?;
    d.step(
        8,
        "Animate it walking",
        json!({ "gait": walk["gait"], "cycle_seconds": cycle, "frames": frames, "bones_moving_between_poses": moved,
        "joint_limit_clamps": pose_b["joint_limit_clamps"], "motion_sheet": motion_sheet,
        "walk_motion": { "passed": walk_report["passed"], "issues": walk_report["issues"] } }),
    );

    // 9. Export the updated GLB with skeletal animation.
    let glb2 = d.path("creature-42-adapted.glb");
    let e2 = d.cmd(session, "export", json!({ "creature": c2, "format": "glb", "out": glb2 }))?;
    d.step(
        9,
        "Export the updated GLB with skeletal animation",
        json!({ "file": glb2, "bytes": e2["bytes"], "animations": e2["animations"],
        "bones": e2["bones"], "valid": e2["validation"]["valid"], "channels": e2["validation"]["stats"]["channels"], "khronos": e2["validation"]["khronos"] }),
    );

    // 10. Export the full developmental package (ZIP and directory).
    let zip = d.path("creature-42-package.zip");
    let dir = d.path("creature-42-package");
    let ez = d.cmd(session, "export", json!({ "creature": c2, "format": "bundle", "out": zip }))?;
    let ed = d.cmd(session, "export", json!({ "creature": c2, "format": "dir", "out": dir }))?;
    d.step(
        10,
        "Export the full developmental package",
        json!({ "zip": zip, "dir": dir, "artifacts": ez["manifest"]["artifacts"].as_array().map(|a| a.len()),
        "stages": ez["stages"], "screenshots": ez["screenshots"], "state_hash": ez["state_hash"], "geometry_hash": ez["geometry_hash"],
        "dir_matches_zip": ed["manifest"]["artifacts"] == ez["manifest"]["artifacts"] }),
    );

    // 11–13. Import into a clean runtime, verify the state hash, reproduce mesh and rig.
    let mut clean = Session::new("demo-clean");
    let c3 = d.path("creature-42-imported.json");
    let imp = d.cmd(&mut clean, "import", json!({ "path": zip, "out": c3 }))?;
    d.step(11, "Import the package into a clean runtime", json!({ "file": c3, "kind": imp["kind"], "files": imp["files"], "creature": imp["creature"] }));
    let rep = d.cmd(&mut clean, "replay", json!({ "creature": c3, "verify": true, "geometry": true }))?;
    d.check(12, rep["verified"] == json!(true), "the imported creature replays with verified == true")?;
    d.check(12, imp["creature"]["state_hash"] == hash2, "the imported state hash equals the exported one")?;
    d.check(12, rep["replay"]["replayed_state_hash"] == imp["creature"]["state_hash"], "the replayed state hash equals the imported one")?;
    d.step(
        12,
        "Verify the reconstructed state hash",
        json!({ "exported_state_hash": hash2, "imported_state_hash": imp["creature"]["state_hash"],
        "replayed_state_hash": rep["replay"]["replayed_state_hash"], "verified": rep["verified"] }),
    );
    d.check(13, rep["geometry"]["geometry_matches"] == json!(true), "the regenerated mesh hash matches the recorded one (true, not null)")?;
    d.check(13, rep["geometry"]["rig_matches"] == json!(true), "the regenerated rig hash matches the recorded one (true, not null)")?;
    d.step(13, "Reproduce the generated mesh and rig", rep["geometry"].clone());

    // 14–15. Branch the original history and give it a different life.
    let c4 = d.path("creature-42-highland.json");
    let br = d.cmd(session, "branch", json!({ "creature": c0, "label": "highland", "out": c4 }))?;
    d.step(14, "Branch the original history", json!({ "file": c4, "branched_from": br["branched_from"], "creature_id": br["creature"]["creature_id"] }));
    let highland = d.events_dir.join("highland.json").display().to_string();
    let hb = d.cmd(session, "event.apply", json!({ "creature": c4, "input": highland, "out": c4 }))?;
    let target_tick = adv["creature"]["tick"].as_u64().unwrap_or(0);
    let branch_tick = hb["creature"]["tick"].as_u64().unwrap_or(0);
    let hb2 = if target_tick > branch_tick {
        d.cmd(session, "advance", json!({ "creature": c4, "ticks": target_tick - branch_tick, "out": c4 }))?
    } else {
        hb.clone()
    };
    d.step(
        15,
        "Apply a different environmental and activity sequence",
        json!({ "file": c4, "events": hb["report"]["applied"], "tick": hb2["creature"]["tick"],
        "stage": hb2["creature"]["stage"], "state_hash": hb2["creature"]["state_hash"], "features": hb2["creature"]["features"] }),
    );

    // 16. Side-by-side comparison of the two branches.
    let cmp_png = d.path("screenshots/branches-compare.png");
    let eval_cmp =
        d.cmd(session, "eval.compare", json!({ "creatures": [c2, c4], "labels": ["aquatic+cold", "highland"], "out": cmp_png, "size": size / 2 }))?;
    let bcmp = d.cmd(session, "compare", json!({ "a": c2, "b": c4 }))?;
    d.check(16, bcmp["a"]["state_hash"] != bcmp["b"]["state_hash"] && bcmp["same_state"] == json!(false), "the two branches have different state hashes")?;
    let differing = bcmp["phenotype_changes"].as_object().map(|o| o.len()).unwrap_or(0);
    d.check(16, differing >= 3, &format!("at least three phenotype parameters differ between the branches (found {differing})"))?;
    d.check(16, eval_cmp["differs"] == json!(true), "the evaluation harness reports that the two histories differ")?;
    d.step(
        16,
        "Side-by-side visual comparison of the two branches",
        json!({ "file": cmp_png, "same_genome": bcmp["same_genome"], "shared_event_prefix": bcmp["shared_event_prefix"],
        "diff_structures": eval_cmp["diffs"][0]["diff"]["structures"], "diff_body_metrics": eval_cmp["diffs"][0]["diff"]["body_metrics"],
        "phenotype_changes": bcmp["phenotype_changes"], "nodes_only_in_aquatic": bcmp["nodes_only_in_a"], "nodes_only_in_highland": bcmp["nodes_only_in_b"] }),
    );

    // 17. Edit the species definition and hot-reload it without losing inspection state.
    let hot_species = d.path("hot-reload/species.json");
    let original = std::fs::read_to_string(&species_file).map_err(|e| OntogenError::new("demo.missing_input", e.to_string()))?;
    write_atomic(Path::new(&hot_species), original.as_bytes())?;
    let hot_events = d.path("hot-reload/events.json");
    write_atomic(
        Path::new(&hot_events),
        std::fs::read(d.events_dir.join("cold.json")).map_err(|e| OntogenError::new("demo.missing_input", e.to_string()))?.as_slice(),
    )?;
    let mut viewer = Session::new("demo-viewer");
    let live = d.cmd(&mut viewer, "live.open", json!({ "species": hot_species, "seed": seed, "name": "viewer", "events": hot_events }))?;
    // View values that stay valid through every reload below: a tick the creature has already reached and a node it keeps.
    let timeline_tick = live["creature"]["tick"].as_u64().unwrap_or(0) / 2;
    let selection = "torso";
    d.cmd(&mut viewer, "view", json!({ "set": { "camera": { "orbit": { "target": [0.0, 0.2, 0.0], "yaw_deg": 60.0, "pitch_deg": 12.0, "distance": 1.6, "projection": { "perspective": { "fov_y_deg": 35.0 } } } },
        "animation": "walk", "animation_time": 0.4, "timeline_tick": timeline_tick, "selection": selection } }))?;
    let view_before = d.cmd(&mut viewer, "view", json!({}))?;
    let hot_before = d.path("screenshots/hot-reload-before.png");
    let render_before =
        d.cmd(&mut viewer, "render", json!({ "creature": "live:viewer", "yaw": 60, "pitch": 12, "width": size / 2, "height": size / 2, "out": hot_before }))?;
    // A valid edit: longer ears and a stronger countershade (phenotype rule + material rule).
    let mut edited: Value = serde_json::from_str(&original)?;
    // The revision is left unchanged on purpose: it is part of every random stream, so bumping it
    // would produce a different individual (the reload event would report `revision_changed`).
    if let Some(list) = edited["phenotype"].as_array_mut() {
        for param in list.iter_mut() {
            if param["id"] == "ear_length" {
                param["expr"] = json!(format!("1.6 * ({})", param["expr"].as_str().unwrap_or("0.1")));
            }
        }
    }
    edited["material"]["countershade"] = json!(1.0);
    write_atomic(Path::new(&hot_species), serde_json::to_string_pretty(&edited)?.as_bytes())?;
    let poll_ok = d.cmd(&mut viewer, "live.poll", json!({}))?;
    let hot_after = d.path("screenshots/hot-reload-after.png");
    let render_after =
        d.cmd(&mut viewer, "render", json!({ "creature": "live:viewer", "yaw": 60, "pitch": 12, "width": size / 2, "height": size / 2, "out": hot_after }))?;
    // An invalid edit: must be rejected and leave the last good creature active.
    write_atomic(Path::new(&hot_species), b"{ \"schema\": \"ontogen.species/1\", \"id\": \"broken\" ")?;
    let poll_bad = d.cmd(&mut viewer, "live.poll", json!({}))?;
    let still = d.cmd(&mut viewer, "inspect", json!({ "creature": "live:viewer", "section": "summary" }))?;
    // An event-log edit reloads through the same path.
    let mut ev: Value = serde_json::from_slice(&std::fs::read(&hot_events).map_err(|e| OntogenError::new("demo.missing_input", e.to_string()))?)?;
    if let Some(a) = ev.as_array_mut() {
        a.push(json!({ "type": "time_advance", "params": { "ticks": 200 } }));
    }
    write_atomic(Path::new(&hot_species), serde_json::to_string_pretty(&edited)?.as_bytes())?;
    write_atomic(Path::new(&hot_events), serde_json::to_string_pretty(&ev)?.as_bytes())?;
    let poll_events = d.cmd(&mut viewer, "live.poll", json!({}))?;
    let view_after = d.cmd(&mut viewer, "view", json!({}))?;

    let first = |poll: &Value| poll["reloads"].as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    let count = |poll: &Value| poll["reloads"].as_array().map(Vec::len);
    let (ok_event, bad_event, events_event) = (first(&poll_ok), first(&poll_bad), first(&poll_events));
    d.check(17, count(&poll_ok) == Some(1) && ok_event["status"] == "applied", "the valid species edit was applied by exactly one reload")?;
    d.check(
        17,
        ok_event["creatures"][0]["state_hash_before"] != ok_event["creatures"][0]["state_hash_after"],
        "the valid edit changed the creature's state hash",
    )?;
    d.check(17, render_before["png_hash"] != render_after["png_hash"], "the renders before and after the valid edit have different PNG hashes")?;
    d.check(17, count(&poll_bad) == Some(1) && bad_event["status"] == "rejected", "the invalid edit was rejected by exactly one reload")?;
    d.check(17, still["creature"]["state_hash"] == ok_event["creatures"][0]["state_hash_after"], "the rejected edit left the creature's state hash unchanged")?;
    d.check(17, poll_bad["bindings"][0]["in_sync"] == json!(false), "the binding was reported out of sync after the rejected edit")?;
    let tick_before = still["creature"]["tick"].as_u64();
    let tick_after = events_event["creatures"][0]["tick"].as_u64();
    d.check(
        17,
        events_event["status"] == "applied" && tick_after > tick_before,
        &format!("the events edit was applied and the tick increased ({tick_before:?} to {tick_after:?})"),
    )?;
    d.check(17, poll_events["bindings"][0]["in_sync"] == json!(true), "the binding is in sync again after the events edit")?;
    let polls = [&poll_ok, &poll_bad, &poll_events];
    let adjustments: Vec<Value> =
        polls.iter().flat_map(|p| p["reloads"].as_array().cloned().unwrap_or_default()).map(|r| r["view_adjustments"].clone()).collect();
    d.check(17, adjustments.iter().all(|a| a.as_array().is_some_and(Vec::is_empty)), "no reload reported a view adjustment")?;
    d.check(17, polls.iter().all(|p| p["view_preserved"] == json!(true)), "every poll reported view_preserved == true")?;
    d.check(
        17,
        view_after["view"]["timeline_tick"] == json!(timeline_tick) && view_after["view"]["selection"] == json!(selection),
        "the timeline tick and the selection are untouched",
    )?;
    d.step(
        17,
        "Edit the species definition and hot-reload without losing inspection state",
        json!({
            "species_file": hot_species, "before": hot_before, "after": hot_after,
            "valid_edit": poll_ok["reloads"], "invalid_edit": poll_bad["reloads"], "event_log_edit": poll_events["reloads"],
            "creature_after_invalid_edit": still["creature"], "bindings_after_invalid_edit": poll_bad["bindings"],
            "view_before": view_before["view"], "view_after": view_after["view"], "timeline_tick": timeline_tick, "selection": selection,
            "live_handle": live["handle"],
        }),
    );

    // 18. Validate the generated GLBs and package contracts.
    let v_glb0 = d.cmd(session, "validate", json!({ "glb": glb0 }))?;
    let v_glb2 = d.cmd(session, "validate", json!({ "glb": glb2 }))?;
    let v_zip = d.cmd(session, "validate", json!({ "package": zip }))?;
    let v_dir = d.cmd(session, "validate", json!({ "package": dir }))?;
    let v_c2 = d.cmd(session, "validate", json!({ "creature": c2 }))?;
    let v_c4 = d.cmd(session, "validate", json!({ "creature": c4 }))?;
    let all_valid = [&v_glb0, &v_glb2, &v_zip, &v_dir, &v_c2, &v_c4].iter().all(|v| v["valid"] == json!(true));
    let qc_c2 = d.cmd(session, "qc", json!({ "creature": c2, "quality": "low", "size": tile }))?;
    let qc_c4 = d.cmd(session, "qc", json!({ "creature": c4, "quality": "low", "size": tile }))?;
    let qc_line = |v: &Value| json!({ "passed": v["passed"], "hard_failures": v["hard_failures"], "warnings": v["warnings"], "skipped": v["skipped"] });
    d.step(
        18,
        "Validate the generated GLBs and package contracts",
        json!({
            "initial_glb": { "valid": v_glb0["valid"], "stats": v_glb0["glb"]["stats"], "khronos": v_glb0["glb"]["khronos"] },
            "adapted_glb": { "valid": v_glb2["valid"], "stats": v_glb2["glb"]["stats"], "khronos": v_glb2["glb"]["khronos"] },
            "package_zip": v_zip, "package_dir": { "valid": v_dir["valid"] },
            "adapted_creature": { "valid": v_c2["valid"], "geometry": v_c2["creature"]["geometry"] },
            "highland_creature": { "valid": v_c4["valid"], "geometry": v_c4["creature"]["geometry"] },
            "all_valid": all_valid,
            "quality_control": { "adapted": qc_line(&qc_c2), "highland": qc_line(&qc_c4) },
        }),
    );

    // Reference creatures: selected seeds and histories of the shipped species.
    let mut reference = Vec::new();
    if p.bool_or("reference", true) {
        let (short, _) = search_seed(session, "quadruped", 1..160, |tr| (1.0 - t(tr, "leg_length")) + t(tr, "ear_size") - t(tr, "ear_droop"))?;
        let (long, _) = search_seed(session, "quadruped", 1..160, |tr| t(tr, "leg_length") + 0.3 * t(tr, "neck_length"))?;
        let (horned, _) = search_seed(session, "quadruped", 1..160, |tr| t(tr, "horn_potential") + 0.7 * t(tr, "tail_length"))?;
        let cases: Vec<ReferenceCase> = vec![
            ("short-legged", "quadruped", short, 1000, vec![], "A small quadruped with short legs and expressive ears"),
            ("long-legged", "quadruped", long, 1000, vec![], "A long-legged variation of the same species"),
            ("horned-mature", "quadruped", horned, 1600, vec![], "A mature individual with developed horns and tail"),
            ("aquatic", "quadruped", seed, 600, vec!["swimming.json", "swimming.json"], "A developmentally adapted aquatic variation"),
            ("biped", "biped", 7, 1000, vec![], "A distinctly different biped species"),
            ("scarred", "quadruped", horned, 1200, vec!["scar.json", "broken-horn.json"], "A creature with a permanent scar and a broken horn"),
        ];
        for (name, species, s, ticks, events, description) in cases {
            let file = d.path(&format!("reference/{name}.json"));
            d.cmd(session, "generate", json!({ "species": species, "seed": s, "out": file }))?;
            let mut applied = Vec::new();
            // Developmental events first for adaptation cases, permanent injuries after maturity.
            let injuries: Vec<&&str> = events.iter().filter(|e| e.contains("scar") || e.contains("horn")).collect();
            for e in events.iter().filter(|e| !(e.contains("scar") || e.contains("horn"))) {
                d.cmd(session, "event.apply", json!({ "creature": file, "input": d.events_dir.join(e).display().to_string(), "out": file }))?;
                applied.push(e.to_string());
            }
            let now = d.cmd(session, "inspect", json!({ "creature": file, "section": "summary" }))?["creature"]["tick"].as_u64().unwrap_or(0);
            if ticks > now {
                d.cmd(session, "advance", json!({ "creature": file, "ticks": ticks - now, "out": file }))?;
            }
            for e in injuries {
                d.cmd(session, "event.apply", json!({ "creature": file, "input": d.events_dir.join(e).display().to_string(), "out": file }))?;
                applied.push(e.to_string());
            }
            let sheet = d.path(&format!("reference/{name}.png"));
            d.cmd(
                session,
                "render.sheet",
                json!({ "creature": file, "out": sheet, "out_dir": d.path(&format!("reference/{name}")), "width": size / 2, "height": size / 2 }),
            )?;
            let v = d.cmd(session, "validate", json!({ "creature": file }))?;
            let s2 = d.cmd(session, "inspect", json!({ "creature": file, "section": "summary" }))?;
            reference.push(json!({ "name": name, "description": description, "species": species, "seed": s, "event_files": applied, "file": file,
                "sheet": sheet, "valid": v["valid"], "creature": s2["creature"] }));
        }
        let kid = d.path("reference/bred.json");
        d.cmd(session, "breed", json!({ "a": d.path("reference/short-legged.json"), "b": d.path("reference/long-legged.json"), "seed": 7, "out": kid }))?;
        d.cmd(session, "advance", json!({ "creature": kid, "ticks": 1000, "out": kid }))?;
        let kid_sheet = d.path("reference/bred.png");
        d.cmd(session, "render.sheet", json!({ "creature": kid, "out": kid_sheet, "width": size / 2, "height": size / 2 }))?;
        let kid_valid = d.cmd(session, "validate", json!({ "creature": kid }))?;
        reference.push(json!({ "name": "bred", "description": "Offspring of the short-legged and the long-legged creatures",
            "file": kid, "sheet": kid_sheet, "valid": kid_valid["valid"] }));
        let gallery = d.path("reference/gallery-quadruped.png");
        let gq =
            d.cmd(session, "eval.gallery", json!({ "species": "quadruped", "seeds": "1..12", "ticks": ["1000"], "out": gallery, "size": tile, "columns": 4 }))?;
        let gallery_b = d.path("reference/gallery-biped.png");
        let gb =
            d.cmd(session, "eval.gallery", json!({ "species": "biped", "seeds": "1..8", "ticks": ["1000"], "out": gallery_b, "size": tile, "columns": 4 }))?;
        reference.push(json!({ "name": "galleries", "files": [gallery, gallery_b], "diversity": { "quadruped": gq["diversity"], "biped": gb["diversity"] } }));
    }

    let adapter = d.cmd(session, "adapter", json!({}))?;
    let summary = json!({
        "scenario": "ontogen end-to-end demonstration",
        "generator": thrum_gen_core::GENERATOR_VERSION,
        "build": crate::creature::BUILD,
        "input": { "species": "quadruped", "seed": seed, "event_files": [swim, cold, highland], "species_file": species_file.display().to_string() },
        "state_hashes": { "initial": hash0, "adapted": hash2, "imported": imp["creature"]["state_hash"], "highland_branch": hb2["creature"]["state_hash"] },
        "replay": { "verified": rep["verified"], "geometry": rep["geometry"] },
        "mesh_statistics": { "initial": m0["report"], "adapted": m2["report"] },
        "animation": { "available": info["animations"].as_array().map(|a| a.iter().map(|x| x["animation"].clone()).collect::<Vec<_>>()), "walk_gait": walk["gait"], "exported_clips": e2["animations"] },
        "export_validation": { "all_valid": all_valid, "initial_glb": v_glb0["glb"], "adapted_glb": v_glb2["glb"], "package": v_zip["package"] },
        "screenshots": d.commands.iter().filter(|c| c["command"].as_str().is_some_and(|n| n.starts_with("render") || n.starts_with("eval"))).filter_map(|c| c["params"]["out"].as_str().or(c["params"]["sheet"].as_str()).map(str::to_string)).collect::<Vec<_>>(),
        "adapter": adapter["adapter"],
        "reference_creatures": reference,
        "steps": d.steps,
        "commands": d.commands,
        "passed": all_valid,
    });
    let summary_path = d.path("summary.json");
    write_atomic(Path::new(&summary_path), thrum_gen_core::pretty_json(&summary)?.as_bytes())?;
    Ok(json!({ "out": d.out.display().to_string(), "summary": summary_path, "passed": all_valid, "steps": summary["steps"].as_array().map(|a| a.len()),
        "commands_run": summary["commands"].as_array().map(|a| a.len()), "state_hashes": summary["state_hashes"] }))
}

pub fn spec() -> CommandSpec {
    CommandSpec {
        name: "demo",
        summary: "Run the complete demonstration scenario through the command layer and write every artifact plus summary.json.",
        params: vec![
            def("out", Ty::Path, "artifacts/demo", "Output directory."),
            def("seed", Ty::U64, "42", "Genesis seed of the demonstration creature."),
            def("events_dir", Ty::Path, "assets/gen/events", "Directory holding swimming.json, cold.json and highland.json."),
            def("species_file", Ty::Path, "assets/gen/species/quadruped.json", "Species file copied and edited for the hot-reload step."),
            def("size", Ty::U64, "768", "Base screenshot size in pixels (64..4096)."),
            def("reference", Ty::Bool, "true", "Also generate the reference creatures and seed galleries."),
        ],
        returns: "`summary` (path to summary.json), `passed`, state hashes, counts of steps and commands run. summary.json lists, per step, the assertions made (`checked`); a failed assertion is the error `demo.check_failed` naming the step and the assertion.",
        needs_gpu: true,
        deterministic: false,
        stateful: false,
        one_of: &[],
        handler: run_demo,
    }
}
