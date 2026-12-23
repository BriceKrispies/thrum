//! The end-to-end integration demonstration: twenty steps from a living creature to a
//! Blender round trip, driven entirely through the tool API so an agent can reproduce
//! it. `thrum demo` runs it headless; `thrum demo --studio` launches the studio and
//! drives that over JSON-RPC.
use crate::{local_session, Caller, Cli};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use thrum_tools::ToolError;

struct Demo {
    c: Caller,
    steps: Vec<Value>,
    failed: bool,
}

type StepResult = Result<(Value, &'static str), String>;

fn e(err: ToolError) -> String {
    format!("{} {}", err.message, if err.data.is_null() { String::new() } else { err.data.to_string() })
}

impl Demo {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.c.call(method, params).map_err(|x| format!("{method}: {}", e(x)))
    }

    /// Run one step. The closure returns evidence and a status: `pass`, or
    /// `unverified` when an external dependency was not available.
    fn step(&mut self, n: u32, title: &str, f: impl FnOnce(&mut Demo) -> StepResult) {
        let t = Instant::now();
        let (status, evidence) = match f(self) {
            Ok((ev, status)) => (status.to_string(), ev),
            Err(msg) => {
                self.failed = true;
                ("FAIL".to_string(), json!({"error": msg}))
            }
        };
        let ms = t.elapsed().as_secs_f32() * 1e3;
        println!("[{n:2}] {:10} {title} ({ms:.0} ms)", status.to_uppercase());
        if let Some(obj) = evidence.as_object() {
            for (k, v) in obj {
                let s = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
                let s = if s.chars().count() > 230 { format!("{}...", s.chars().take(230).collect::<String>()) } else { s };
                println!("       {k}: {s}");
            }
        }
        self.steps.push(json!({"step": n, "title": title, "status": status, "ms": ms, "evidence": evidence}));
    }
}

fn wait_for_server(url: &str) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if thrum_tools::server::rpc_call(url, "sim.status", Value::Null).is_ok() {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(120) {
            return Err(format!("the studio did not answer on {url} within 120 s"));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x[0].as_str().map(String::from)).collect()).unwrap_or_default()
}

/// The generated creature's shape traits the demo varies (generator parameter paths).
const GENERATED_FIT: [&str; 4] = ["gen.genome.ear_size", "gen.genome.tail_length", "gen.genome.head_size", "gen.genome.body_length"];

/// Whether the creature is generated, read from its inspection.
fn is_generated(d: &mut Demo, id: &str) -> Result<bool, String> {
    Ok(d.call("creature.inspect", json!({"creature": id}))?["generator"].is_object())
}

/// One entry of a  listing by path.
fn find_param(listed: &Value, path: &str) -> Result<Value, String> {
    listed.as_array().and_then(|a| a.iter().find(|p| p["path"] == path).cloned()).ok_or_else(|| format!("`{path}` is not in the creature's parameter list"))
}

/// A value a fifth of the parameter's range away from its current value, toward the middle of the range.
fn nudged(info: &Value) -> f64 {
    let v = info["value"].as_f64().unwrap_or(0.0);
    let (lo, hi) = (info["min"].as_f64().unwrap_or(v), info["max"].as_f64().unwrap_or(v));
    let step = (hi - lo) * 0.2;
    let to = if v < (lo + hi) / 2.0 { v + step } else { v - step };
    to.clamp(lo, hi)
}

pub fn run(cli: &Cli, studio: bool, blender: Option<PathBuf>, port: u16) -> Result<(), String> {
    let out_root = if cli.out.is_absolute() { cli.out.clone() } else { cli.root.canonicalize().unwrap_or_else(|_| cli.root.clone()).join(&cli.out) };
    let blender_arg = blender.map(|b| b.display().to_string());
    let mut child: Option<std::process::Child> = None;
    let (caller, launch) = if studio {
        let exe = std::env::current_exe().map_err(|x| x.to_string())?.with_file_name(if cfg!(windows) { "thrum-studio.exe" } else { "thrum-studio" });
        if !exe.exists() {
            return Err(format!("{} not found; build it with `cargo build -p thrum-studio`", exe.display()));
        }
        let url = format!("http://127.0.0.1:{port}/rpc");
        let spawned = std::process::Command::new(&exe)
            .arg("--root")
            .arg(&cli.root)
            .arg("--out")
            .arg(&out_root)
            .arg("--port")
            .arg(port.to_string())
            .arg("--load")
            .arg("creatures/tansy.json")
            .spawn()
            .map_err(|x| format!("cannot launch the studio: {x}"))?;
        child = Some(spawned);
        wait_for_server(&url)?;
        (Caller::Remote(url.clone()), json!({"studio": exe.display().to_string(), "rpc": url}))
    } else {
        (Caller::Local(Box::new(local_session(cli)?)), json!({"mode": "headless in-process session (pass --studio to launch and drive the studio window)"}))
    };
    let mut d = Demo { c: caller, steps: Vec::new(), failed: false };
    let dir = "demo";
    let id = "tansy";

    d.step(1, "Start Thrum", |d| {
        let adapter = d.call("diag.adapter", Value::Null)?;
        if adapter["backend"] != "Vulkan" {
            return Err(format!("backend is {} rather than Vulkan", adapter["backend"]));
        }
        Ok((json!({"launch": launch, "adapter": adapter["name"], "backend": adapter["backend"], "driver": adapter["driver_info"]}), "pass"))
    });

    d.step(2, "Load Creature A", |d| {
        let list = d.call("creature.list", Value::Null)?;
        if !list.as_array().map(|a| a.iter().any(|c| c["id"] == id)).unwrap_or(false) {
            d.call("creature.create", json!({"path": "creatures/tansy.json"}))?;
        }
        let v = d.call("creature.inspect", json!({"creature": id}))?;
        Ok((json!({"name": v["name"], "generator": v["generator"]["species"], "parts": v["parts"].as_array().map(|a| a.len()), "vertices": v["mesh"]["vertices"], "triangles": v["mesh"]["triangles"], "body_plan": v["body_plan"], "revision": v["revision"], "issues": v["issues"]}), "pass"))
    });

    d.step(3, "Display the living creature in a rendered environment", |d| {
        let r = d.call("render.frame", json!({"path": format!("{dir}/03_environment.png"), "creature": id, "width": 960, "height": 720}))?;
        if r["creature_coverage"].as_f64().unwrap_or(0.0) < 0.01 {
            return Err("the creature covers less than 1% of the frame".into());
        }
        Ok((json!({"image": r["path"], "creature_coverage": r["creature_coverage"], "backend": r["backend"]}), "pass"))
    });

    d.step(4, "Autonomous idle behaviour with no commands", |d| {
        let from = d.call("sim.status", Value::Null)?["tick"].as_u64().unwrap_or(0);
        let seq = d.call("render.sequence", json!({"dir": format!("{dir}/04_idle"), "seconds": 8, "every": 8, "size": 300, "creature": id, "camera": "three_quarter", "contact_frames": 12, "save_frames": false}))?;
        let tr = d.call("sim.trace", json!({"since_tick": from, "kinds": ["motor."], "limit": 2000}))?;
        let count = |k: &str| tr["events"].as_array().map(|a| a.iter().filter(|x| x["kind"] == k).count()).unwrap_or(0);
        let (blinks, flicks) = (count("motor.blink"), count("motor.ear_flick"));
        let st = d.call("creature.state", json!({"creature": id}))?;
        if blinks == 0 {
            return Err("no blink occurred in 8 s of idle".into());
        }
        Ok((json!({"contact_sheet": seq["contact_sheet"], "blinks": blinks, "ear_flicks": flicks, "settle_steps": count("motor.settle_step"), "intent": st["intent"]["intent_id"], "breath": st["motor"]["breath"]}), "pass"))
    });

    d.step(5, "Introduce a new object through the tool API", |d| {
        d.call("sim.record_start", Value::Null)?;
        let body = d.call("creature.state", json!({"creature": id}))?["body"].clone();
        let (px, pz, yaw) = (body["pos"][0].as_f64().unwrap_or(0.0), body["pos"][2].as_f64().unwrap_or(0.0), body["yaw"].as_f64().unwrap_or(0.0));
        // 1.7 m ahead and 0.5 m to the creature's left.
        let pos = [px + yaw.sin() * 1.7 + yaw.cos() * 0.5, 0.0, pz + yaw.cos() * 1.7 - yaw.sin() * 0.5];
        d.call("sim.step", json!({"ticks": 30}))?;
        let r = d.call(
            "sim.inject",
            json!({"stimulus": {"type": "object_appear", "object": {"id": "ball", "kind": "ball", "pos": pos, "radius": 0.06, "color": [0.9, 0.25, 0.2]}}}),
        )?;
        Ok((json!({"object": "ball", "position": pos, "scheduled_tick": r["scheduled_tick"], "recording": true}), "pass"))
    });

    d.step(6, "The creature perceives and reacts to the object", |d| {
        let seq = d.call("render.sequence", json!({"dir": format!("{dir}/06_reaction"), "seconds": 16, "every": 10, "size": 300, "creature": id, "camera": {"target": [0.25, 0.15, 0.85], "yaw": 1.45, "pitch": 0.3, "distance": 3.4, "fov_y": 0.6, "near": 0.02, "far": 60.0}, "follow": false, "contact_frames": 16, "save_frames": false, "overlays": {"gaze": true, "contacts": true, "percepts": true, "intent": true}}))?;
        let h = d.call("creature.history", json!({"creature": id}))?;
        let timeline = h["summary"]["timeline"].clone();
        let intents: Vec<String> = timeline.as_array().map(|a| a.iter().filter_map(|x| x[1].as_str().map(String::from)).collect()).unwrap_or_default();
        if !intents.iter().any(|i| i == "observe" || i == "approach" || i == "investigate") {
            return Err(format!("no reaction to the object: intents were {intents:?}"));
        }
        Ok((json!({"contact_sheet": seq["contact_sheet"], "intent_timeline": timeline, "closest_approach_m": h["summary"]["min_focus_distance"], "distance_travelled_m": h["summary"]["distance_travelled"]}), "pass"))
    });

    d.step(7, "Inspect the causal behaviour trace", |d| {
        let rec = d.call("sim.record_stop", json!({"name": "baseline", "path": format!("{dir}/07_recording.json")}))?;
        let tr = d.call(
            "sim.trace",
            json!({"since_tick": rec["start_tick"], "stages": ["stimulus", "perception", "state", "intent", "movement", "feedback"], "limit": 400}),
        )?;
        let events = tr["events"].as_array().cloned().unwrap_or_default();
        let chain: Vec<String> = events
            .iter()
            .take(14)
            .map(|x| {
                format!("t{} {} [{}] {}", x["tick"], x["stage"].as_str().unwrap_or(""), x["kind"].as_str().unwrap_or(""), x["summary"].as_str().unwrap_or(""))
            })
            .collect();
        let stages: std::collections::BTreeSet<String> = events.iter().filter_map(|x| x["stage"].as_str().map(String::from)).collect();
        for need in ["stimulus", "perception", "intent", "movement"] {
            if !stages.contains(need) {
                return Err(format!("the trace has no `{need}` events"));
            }
        }
        Ok((
            json!({"events": events.len(), "stages_present": stages, "recording": rec["path"], "checkpoints": rec["checkpoints"], "first_events": chain}),
            "pass",
        ))
    });

    d.step(8, "Change a personality trait while the application runs", |d| {
        let before = d.call("sim.status", Value::Null)?["tick"].clone();
        let a = d.call("creature.set_param", json!({"creature": id, "path": "personality.caution", "value": 0.95}))?;
        let b = d.call("creature.set_param", json!({"creature": id, "path": "personality.confidence", "value": 0.08}))?;
        let after = d.call("sim.status", Value::Null)?["tick"].clone();
        let rebuilt = names(&a["rebuilt"]);
        if rebuilt.iter().any(|n| n == "surface" || n == "skeleton") {
            return Err(format!("a personality edit rebuilt geometry: {rebuilt:?}"));
        }
        Ok((json!({"rebuilt": rebuilt, "untouched": a["untouched"], "edit_ms": [a["total_ms"], b["total_ms"]], "tick_before": before, "tick_after": after, "revision": b["revision"]}), "pass"))
    });

    d.step(9, "Repeat the same stimulus using deterministic replay", |d| {
        let exact = d.call("sim.replay", json!({"name": "baseline", "label": "replay_exact"}))?;
        if exact["reproduced"] != true {
            return Err(format!("the replay diverged from the recording at tick {}", exact["report"]["diverged_at"]));
        }
        let timid = d.call("sim.replay", json!({"name": "baseline", "label": "timid", "overrides": [{"creature": id, "path": "personality.caution", "value": 0.95}, {"creature": id, "path": "personality.confidence", "value": 0.08}]}))?;
        Ok((json!({"reproduced_exactly": exact["reproduced"], "checkpoints_verified": exact["report"]["checkpoints"], "final_hash": exact["report"]["final_hash"], "override_run_timeline": timid["behavior"][id]["timeline"]}), "pass"))
    });

    d.step(10, "Observe and measure the changed reaction", |d| {
        let cmp = d.call("sim.compare_runs", json!({"a": "baseline", "b": "timid", "creature": id}))?;
        let diff = &cmp["creatures"][id]["diff"];
        if diff["different"] != true {
            return Err("the personality change produced no measurable behavioural difference".into());
        }
        Ok((json!({"summary": diff["summary"], "first_divergence_tick": diff["first_divergence_tick"], "time_in_intents_s": diff["time_in"], "max_fear": diff["max_fear"], "closest_approach_m": diff["min_focus_distance"]}), "pass"))
    });

    d.step(11, "Modify a morphology parameter without restarting", |d| {
        // Return the personality to its authored values first, so later steps use Creature A as designed.
        d.call("revision.undo", json!({"creature": id}))?;
        d.call("revision.undo", json!({"creature": id}))?;
        // The parameter comes from the creature's own list: an ear shape trait for a generated
        // creature, the ear part length for a part-based one.
        let listed = d.call("creature.params", json!({"creature": id}))?;
        let generated = is_generated(d, id)?;
        let (path, value, label) = if generated {
            let info = find_param(&listed, "gen.genome.ear_size")?;
            let to = nudged(&info);
            ("gen.genome.ear_size", to, format!("gen.genome.ear_size {:.3} -> {:.3}", info["value"].as_f64().unwrap_or(0.0), to))
        } else {
            find_param(&listed, "ear.length")?;
            ("ear.length", 0.13, "ear.length 0.1 -> 0.13".to_string())
        };
        let before = d.call("creature.skeleton", json!({"creature": id}))?;
        let len = |v: &Value| v["bones"].as_array().and_then(|a| a.iter().find(|b| b["name"] == "ear.l.1")).and_then(|b| b["length"].as_f64()).unwrap_or(0.0);
        let before_len = len(&before);
        let tick = d.call("sim.status", Value::Null)?["tick"].clone();
        let r = d.call("creature.set_param", json!({"creature": id, "path": path, "value": value}))?;
        let after = d.call("creature.skeleton", json!({"creature": id}))?;
        let after_len = len(&after);
        if generated {
            // The generator reports which stages re-ran; a shape trait must regenerate the geometry.
            let geometry = r["changed"].as_array().map(|a| a.iter().any(|x| x == "def.generator.geometry")).unwrap_or(false);
            if !geometry {
                return Err(format!("{path} did not change the generated geometry"));
            }
        } else if (after_len - before_len).abs() < 1e-4 {
            return Err("the ear bone length did not change".into());
        }
        Ok((json!({"parameter": label, "changed": r["changed"], "rebuilt": r["rebuilt"], "untouched": r["untouched"], "total_ms": r["total_ms"], "ear_bone_length_m": [before_len, after_len], "tick_unchanged": tick == d.call("sim.status", Value::Null)?["tick"], "rig_integrity": after["integrity"]}), "pass"))
    });

    d.step(12, "See the updated geometry and rigging", |d| {
        let r = d.call("render.frame", json!({"path": format!("{dir}/12_longer_ears.png"), "creature": id, "width": 800, "overlays": {"skeleton": true}}))?;
        let w = d.call("render.frame", json!({"path": format!("{dir}/12_weights.png"), "creature": id, "width": 800, "mode": "weights", "isolate": true}))?;
        d.call("sim.step", json!({"seconds": 2}))?;
        let st = d.call("creature.state", json!({"creature": id}))?;
        Ok((json!({"image": r["path"], "weights_image": w["path"], "still_animating_after_edit": {"foot_slide": st["motor"]["foot_slide"], "limit_excess": st["motor"]["limit_excess"], "intent": st["intent"]["intent_id"]}}), "pass"))
    });

    d.step(13, "Capture a multiview render", |d| {
        let v = d.call("render.views", json!({"creature": id, "dir": format!("{dir}/13_views"), "size": 512}))?;
        Ok((
            json!({"views": v["views"].as_array().map(|a| a.iter().map(|x| x["view"].clone()).collect::<Vec<_>>()), "contact_sheet": v["contact_sheet"]}),
            "pass",
        ))
    });

    d.step(14, "Compare against a reference image and annotated silhouette", |d| {
        // The reference is a different target design: Creature A with other proportions.
        let mut target = d.call("creature.definition", json!({"creature": id}))?;
        target["id"] = json!("tansy_target");
        target["name"] = json!("Tansy target");
        if target["generator"].is_object() {
            // A generated target: the same creature with other shape traits, set as generator overrides.
            let listed = d.call("creature.params", json!({"creature": id, "prefix": "gen.genome."}))?;
            for path in GENERATED_FIT {
                let info = find_param(&listed, path)?;
                let key = path.trim_start_matches("gen.").to_string();
                if let Some(overrides) = target["generator"].as_object_mut().map(|g| g.entry("overrides").or_insert_with(|| json!({}))) {
                    if let Some(map) = overrides.as_object_mut() {
                        map.insert(key, json!(nudged(&info)));
                    }
                }
            }
        } else {
            for part in target["morphology"]["parts"].as_array_mut().into_iter().flatten() {
                let set = |p: &mut Value, k: &str, v: f64| p["params"][k] = json!(v);
                match part["id"].as_str() {
                    Some("ear") => set(part, "length", 0.155),
                    Some("tail") => set(part, "length", 0.235),
                    Some("head") => set(part, "size", 0.108),
                    Some("torso") => set(part, "length", 0.225),
                    _ => {}
                }
            }
        }
        d.call("creature.create", json!({"def": target, "pos": [0.0, 0.0, 0.0]}))?;
        let refs = d.call("render.views", json!({"creature": "tansy_target", "dir": format!("{dir}/14_reference_images"), "views": ["side", "front"], "mode": "silhouette", "size": 512, "ortho": true, "contact_sheet": false}))?;
        let img = |name: &str| refs["views"].as_array().and_then(|a| a.iter().find(|x| x["view"] == name)).map(|x| x["path"].clone()).unwrap_or(Value::Null);
        let mask = json!({"type": "background", "color": [0, 0, 0], "tolerance": 40});
        d.call("reference.load", json!({"id": "tansy_target", "creature": "tansy_target", "save_path": format!("{dir}/14_tansy_target.reference.json"),
            "views": [{"id": "side", "image": img("side"), "camera": "side", "mask": mask}, {"id": "front", "image": img("front"), "camera": "front", "mask": mask}]}))?;
        // Landmarks: where the target design's features sit in the reference images.
        let mut landmarks = 0;
        for view in ["side", "front"] {
            let pr = d.call("reference.project", json!({"set": "tansy_target", "view": view, "creature": "tansy_target", "targets": ["nose_tip", "crown", "tail_tip"]}))?;
            for pt in pr["points"].as_array().into_iter().flatten() {
                if let (Some(name), Some(px)) = (pt["target"].as_str(), pt["pixel"].as_array()) {
                    d.call("reference.annotate", json!({"set": "tansy_target", "view": view, "annotation": {"id": format!("lm_{name}"), "label": name, "kind": {"type": "landmark", "pos": px, "target": name}}}))?;
                    landmarks += 1;
                }
            }
        }
        let crown = d.call("reference.project", json!({"set": "tansy_target", "view": "side", "creature": "tansy_target", "targets": ["crown"]}))?["points"][0]["pixel"].clone();
        let (cx, cy) = (crown[0].as_f64().unwrap_or(256.0), crown[1].as_f64().unwrap_or(128.0));
        d.call("reference.annotate", json!({"set": "tansy_target", "view": "side", "annotation": {"id": "ears_region", "label": "ears", "kind": {"type": "region", "points": [[cx - 70.0, cy - 110.0], [cx + 70.0, cy - 110.0], [cx + 70.0, cy + 10.0], [cx - 70.0, cy + 10.0]], "note": "ears should be longer", "part": "ear"}}}))?;
        d.call("creature.remove", json!({"creature": "tansy_target"}))?;

        // Camera registration: perturb the front camera, show that the comparison blames
        // the camera, re-register, then restore the exact camera.
        let exact = d.call("reference.get", json!({"set": "tansy_target"}))?;
        let front_cam = exact["views"].as_array().and_then(|a| a.iter().find(|v| v["id"] == "front")).map(|v| v["camera"].clone()).unwrap_or(Value::Null);
        let mut off = front_cam.clone();
        off["target"][1] = json!(front_cam["target"][1].as_f64().unwrap_or(0.15) + 0.05);
        off["target"][0] = json!(front_cam["target"][0].as_f64().unwrap_or(0.0) + 0.04);
        d.call("reference.set_view", json!({"set": "tansy_target", "view": "front", "camera": off}))?;
        let reg = d.call("reference.register_camera", json!({"set": "tansy_target", "view": "front", "creature": id, "camera": off, "auto": true}))?;
        d.call("reference.set_view", json!({"set": "tansy_target", "view": "front", "camera": front_cam}))?;

        let ev = d.call("reference.evaluate", json!({"set": "tansy_target", "creature": id, "dir": format!("{dir}/14_compare")}))?;
        let per: Vec<Value> = ev["views"].as_array().map(|a| a.iter().map(|v| json!({"view": v["view"], "iou": v["silhouette"]["iou"], "boundary_mean_px": v["silhouette"]["boundary_mean"], "diagnosis": v["diagnosis"], "landmark_mean_px": v["landmark_mean_px"], "diff_image": v["images"]["diff"]})).collect()).unwrap_or_default();
        Ok((json!({"reference_images": [img("side"), img("front")], "landmark_annotations": landmarks, "region_annotations": 1, "score_before_fit": ev["score"], "per_view": per,
            "camera_registration_demo": {"before": reg["before"], "after": reg["after"], "iterations": reg["iterations"]}, "notes": ev["notes"]}), "pass"))
    });

    d.step(15, "Perform a bounded parameter-fitting iteration", |d| {
        let fit_params: Vec<&str> = if is_generated(d, id)? { GENERATED_FIT.to_vec() } else { vec!["ear.length", "tail.length", "head.size", "torso.length"] };
        let fit = d.call("reference.fit", json!({"set": "tansy_target", "creature": id, "params": fit_params, "max_evals": 36, "dir": format!("{dir}/15_fit")}))?;
        let cand = fit["candidate"].as_str().unwrap_or("").to_string();
        let improved = fit["improvement"].as_f64().unwrap_or(0.0) > 0.0;
        let decision = if improved {
            let r = d.call("reference.retain", json!({"candidate": cand}))?;
            json!({"decision": "retained", "revision": r["applied"]["revision"].as_str().or(r["revision"].as_str())})
        } else {
            d.call("reference.reject", json!({"candidate": cand, "reason": "no improvement"}))?;
            json!({"decision": "rejected"})
        };
        let after = d.call("reference.evaluate", json!({"set": "tansy_target", "creature": id, "dir": format!("{dir}/15_after_fit")}))?;
        if !improved {
            return Err("fitting did not improve the alignment score".into());
        }
        Ok((json!({"candidate": cand, "evaluations": fit["evals"], "changes": fit["changes"], "score": [fit["initial"]["score"], fit["best"]["score"]], "improvement": fit["improvement"], "constraint_violations": fit["constraint_violations"],
            "unconstrained": fit["unconstrained"], "images": fit["images"], "decision": decision, "score_after_retain": after["score"], "notes": fit["notes"]}), "pass"))
    });

    d.step(16, "Export the creature to GLB", |d| {
        let r = d.call("asset.export_glb", json!({"creature": id, "path": format!("{dir}/16_tansy.glb")}))?;
        Ok((json!({"glb": r["glb"], "sidecar": r["sidecar"], "bytes": r["bytes"], "vertices": r["vertices"], "bones": r["bones"], "clips": r["clips"], "not_in_glb": r["not_in_glb"]}), "pass"))
    });

    let mut blender_ok = false;
    d.step(17, "Validate Blender import compatibility", |d| {
        let own = d.call("asset.validate_glb", json!({"path": format!("{dir}/16_tansy.glb")}))?;
        let status = d.call("blender.status", Value::Null)?;
        let exe = blender_arg.clone().or(status["preferred"].as_str().map(String::from));
        let Some(exe) = exe else {
            return Ok((json!({"thrum_reimport_issues": own["report"]["issues"], "blender": "no Blender executable found; Blender import is UNVERIFIED on this machine", "blender_mcp": status["blender_mcp"]}), "unverified"));
        };
        let r = d.call("blender.run_script", json!({"script": "import_validate", "blender": exe, "args": {"glb": format!("{dir}/16_tansy.glb")}}))?;
        if r["ok"] != true {
            return Err(format!("Blender import validation failed: {} {}", r["report"]["errors"], r["stderr_tail"]));
        }
        blender_ok = true;
        let rep = &r["report"];
        Ok((json!({"blender": exe, "blender_report_ok": rep["ok"], "import": rep["import"], "warnings": rep["warnings"], "blender_mcp": status["blender_mcp"], "thrum_reimport_issues": own["report"]["issues"]}), "pass"))
    });

    let mut roundtrip_glb: Option<String> = None;
    d.step(18, "Modify and round-trip the asset through Blender", |d| {
        if !blender_ok {
            return Ok((json!({"blender": "not available; this step is UNVERIFIED. The Thrum-only round trip is exercised in step 19."}), "unverified"));
        }
        let status = d.call("blender.status", Value::Null)?;
        let exe = blender_arg.clone().or(status["preferred"].as_str().map(String::from)).unwrap_or_default();
        let out = format!("{dir}/18_tansy.blender.glb");
        let r = d.call("blender.run_script", json!({"script": "roundtrip", "blender": exe, "args": {"glb": format!("{dir}/16_tansy.glb"), "out": out, "edit": "scale_ears", "amount": 1.0}}))?;
        if r["ok"] != true {
            return Err(format!("Blender round trip failed: {} {}", r["report"]["errors"], r["stderr_tail"]));
        }
        roundtrip_glb = Some(out.clone());
        Ok((json!({"edit": "scale_ears (+25%) applied in Blender", "exported": out, "edit_result": r["report"]["edit"], "roundtrip_check": r["report"]["roundtrip"], "warnings": r["report"]["warnings"]}), "pass"))
    });

    let mut imported = false;
    d.step(19, "Reimport the asset into Thrum", |d| {
        let (path, source, status) = match &roundtrip_glb {
            Some(p) => (p.clone(), "the GLB exported by Blender", "pass"),
            None => (format!("{dir}/16_tansy.glb"), "the GLB exported by Thrum (Blender unavailable)", "unverified"),
        };
        let r = d.call("asset.import_glb", json!({"path": path, "creature": id, "apply": true}))?;
        imported = true;
        Ok((json!({"source": source, "import_issues": r["import"]["issues"], "geometry_change": r["geometry_change"], "override": r["override"], "clips": r["clips"]}), status))
    });

    d.step(20, "Verify that supported data and functionality remain intact", |d| {
        if !imported {
            return Err("nothing was imported".into());
        }
        let insp = d.call("creature.inspect", json!({"creature": id}))?;
        let skel = d.call("creature.skeleton", json!({"creature": id}))?;
        d.call("sim.inject", json!({"stimulus": {"type": "object_remove", "id": "ball"}}))?;
        d.call("sim.step", json!({"seconds": 1}))?;
        let body = d.call("creature.state", json!({"creature": id}))?["body"].clone();
        let (px, pz, yaw) = (body["pos"][0].as_f64().unwrap_or(0.0), body["pos"][2].as_f64().unwrap_or(0.0), body["yaw"].as_f64().unwrap_or(0.0));
        d.call("sim.inject", json!({"stimulus": {"type": "object_appear", "object": {"id": "treat", "kind": "food", "pos": [px + yaw.sin() * 1.4, 0.0, pz + yaw.cos() * 1.4], "radius": 0.04, "color": [0.4, 0.75, 0.3]}}}))?;
        let seq = d.call("render.sequence", json!({"dir": format!("{dir}/20_reimported"), "seconds": 8, "every": 10, "size": 300, "creature": id, "camera": "three_quarter", "contact_frames": 12, "save_frames": false}))?;
        let st = d.call("creature.state", json!({"creature": id}))?;
        let hist = d.call("creature.history", json!({"creature": id, "last": 480}))?;
        let moved = hist["samples"].as_array().map(|a| a.iter().any(|s| s["speed"].as_f64().unwrap_or(0.0) > 0.05)).unwrap_or(false);
        let slide = st["motor"]["foot_slide"].as_f64().unwrap_or(1.0);
        if !moved {
            return Err("the reimported creature did not walk towards a new stimulus".into());
        }
        if skel["integrity"] != Value::Null {
            return Err(format!("rig integrity check failed after import: {}", skel["integrity"]));
        }
        let frame = d.call("render.frame", json!({"path": format!("{dir}/20_reimported.png"), "creature": id, "width": 800}))?;
        let bundle = d.call("diag.bundle", json!({"dir": format!("{dir}/bundle"), "renders": false}))?;
        Ok((json!({"geometry_source": insp["geometry_source"], "vertices": insp["mesh"]["vertices"], "bones": skel["bones"].as_array().map(|a| a.len()), "rig_integrity": "ok", "walks_and_reacts": moved, "foot_slide_m": slide,
            "intent": st["intent"]["intent_id"], "contact_sheet": seq["contact_sheet"], "image": frame["path"], "diagnostic_bundle": bundle["dir"]}), "pass"))
    });

    let passed = d.steps.iter().filter(|s| s["status"] == "pass").count();
    let unverified = d.steps.iter().filter(|s| s["status"] == "unverified").count();
    let failed = d.steps.iter().filter(|s| s["status"] == "FAIL").count();
    let report = json!({"passed": passed, "unverified": unverified, "failed": failed, "steps": d.steps});
    let report_dir = out_root.join(dir);
    std::fs::create_dir_all(&report_dir).map_err(|x| x.to_string())?;
    std::fs::write(report_dir.join("report.json"), serde_json::to_string_pretty(&report).unwrap_or_default()).map_err(|x| x.to_string())?;
    let mut md = String::from("# Thrum integration demonstration\n\nGenerated by `thrum demo`. Each step lists the evidence the run produced.\n\n| step | status | title |\n|---|---|---|\n");
    for s in report["steps"].as_array().into_iter().flatten() {
        md.push_str(&format!("| {} | {} | {} |\n", s["step"], s["status"].as_str().unwrap_or(""), s["title"].as_str().unwrap_or("")));
    }
    for s in report["steps"].as_array().into_iter().flatten() {
        md.push_str(&format!(
            "\n## {}. {}\n\nStatus: **{}**\n\n```json\n{}\n```\n",
            s["step"],
            s["title"].as_str().unwrap_or(""),
            s["status"].as_str().unwrap_or(""),
            serde_json::to_string_pretty(&s["evidence"]).unwrap_or_default()
        ));
    }
    std::fs::write(report_dir.join("report.md"), md).map_err(|x| x.to_string())?;
    println!("\n{passed} passed, {unverified} unverified, {failed} failed. Report: {}", report_dir.join("report.md").display());
    if let Some(mut ch) = child {
        if std::env::var_os("THRUM_DEMO_KEEP_STUDIO").is_none() {
            let _ = ch.kill();
        }
    }
    if failed > 0 {
        return Err(format!("{failed} step(s) failed"));
    }
    Ok(())
}
