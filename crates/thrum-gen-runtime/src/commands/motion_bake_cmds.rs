//! `motion.bake`, `motion.bench` and `motion.migrate` (docs/motion-api.md sections 5.5 and 9).

use super::motion_frame_cmds::{load, Loaded};
use super::motion_obs::{analysis_base, num, thresholds_param, whole_set};
use super::motion_support::{doc_hash, read_doc, subject, tidy, write_params, write_result, write_text, EVAL_VERSION};
use super::pose_support::prepare;
use super::{def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::session::{write_atomic, Session};
use crate::synth::SynthOptions;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::time::Instant;
use thrum_gen_core::{AnimationClip, OntogenError, Pose, Result, Transform};
use thrum_gen_export::{validate_glb, write_glb_with_root, GlbInput, GlbRootMotion};
use thrum_gen_motion::{apply, branch as make_branch, MotionOp, PerformanceDocument, RevisionDraft};
use thrum_gen_observe::{contacts, Thresholds};
use thrum_gen_perform::{compile, sample, CompileOptions};
use thrum_gen_rig::landmark_positions;

// ------------------------------------------------------------------ bake

fn quat_angle_deg(a: [f32; 4], b: [f32; 4]) -> f32 {
    let n = |q: [f32; 4]| {
        let l = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt().max(1e-9);
        q.map(|x| x / l)
    };
    let (a, b) = (n(a), n(b));
    let d: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum::<f32>().abs().min(1.0);
    2.0 * d.acos().to_degrees()
}

fn lerp_pose(a: &Pose, b: &Pose) -> Pose {
    let mut out = a.clone();
    for (o, (x, y)) in out.locals.iter_mut().zip(a.locals.iter().zip(&b.locals)) {
        for k in 0..3 {
            o.translation[k] = 0.5 * (x.translation[k] + y.translation[k]);
            o.scale[k] = 0.5 * (x.scale[k] + y.scale[k]);
        }
        let dot: f32 = x.rotation.iter().zip(&y.rotation).map(|(p, q)| p * q).sum();
        let s = if dot < 0.0 { -1.0 } else { 1.0 };
        let q: [f32; 4] = std::array::from_fn(|k| 0.5 * (x.rotation[k] + s * y.rotation[k]));
        let l = (q.iter().map(|v| v * v).sum::<f32>()).sqrt().max(1e-9);
        o.rotation = q.map(|v| v / l);
    }
    out
}

fn motion_bake(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let out = p.need("out")?;
        let fps = p.f32("fps").unwrap_or(30.0);
        if !(1.0..=240.0).contains(&fps) {
            return Err(OntogenError::new("command.invalid_param", format!("fps {fps} is outside 1..240")).subject("fps"));
        }
        let format = p.str("format").unwrap_or("glb");
        let in_place = p.str("root_motion") == Some("in_place");
        let (tol_deg, tol_m) = (p.f32("tolerance_deg").unwrap_or(0.5), p.f32("tolerance_m").unwrap_or(0.002));
        let opts = SynthOptions::new(super::handlers::quality(p), super::handlers::texture_size(p)?).with_levels(super::render_cmds::levels_of(p));
        let l: Loaded = load(s, p, true)?;
        let c = &l.compiled.compiled;
        let dur = c.duration();
        let n = (dur * fps).round().max(1.0) as usize;
        let time_of = |f: usize| if f >= n { dur } else { f as f32 / fps };
        let frames: Vec<_> = (0..=n).map(|f| sample(c, time_of(f))).collect();
        let g = &l.prep.art.geometry;
        let art = &l.prep.articulation;
        // Interpolation error against direct evaluation at the midpoints.
        let mut max = (0.0f32, String::new(), 0.0f32, 0.0f32, String::new(), 0.0f32);
        for f in 0..n {
            let t = 0.5 * (time_of(f) + time_of(f + 1));
            let direct = sample(c, t);
            let lerped = lerp_pose(&frames[f].pose, &frames[f + 1].pose);
            for (bi, (a, b)) in lerped.locals.iter().zip(&direct.pose.locals).enumerate() {
                let d = quat_angle_deg(a.rotation, b.rotation);
                if d > max.0 {
                    max.0 = d;
                    max.1 = g.rig.bones[bi].id.clone();
                    max.2 = t;
                }
            }
            let (la, lb) = (landmark_positions(art, &g.rig, &lerped), landmark_positions(art, &g.rig, &direct.pose));
            for (k, pa) in &la {
                if let Some(pb) = lb.get(k) {
                    let d = ((pa[0] - pb[0]).powi(2) + (pa[1] - pb[1]).powi(2) + (pa[2] - pb[2]).powi(2)).sqrt();
                    if d > max.3 {
                        max.3 = d;
                        max.4 = k.clone();
                        max.5 = t;
                    }
                }
            }
        }
        let passed = max.0 <= tol_deg && max.3 <= tol_m;
        let th = Thresholds::defaults();
        let set = whole_set(s, &l, &th)?;
        let report = contacts(&set, None, &th)?;
        let spans: Vec<Value> = report
            .supports
            .iter()
            .flat_map(|sp| sp.spans.iter().map(|x| json!({ "effector": sp.effector, "from_s": x.from_s, "to_s": x.to_s, "status": x.status })))
            .collect();
        let beats: Vec<Value> = c.beats().iter().map(|b| json!({ "id": b.id, "from_s": b.start, "to_s": b.end })).collect();
        let bake_error = json!({ "bone_deg": num(max.0), "bone": max.1, "landmark_m": num(max.3), "landmark": max.4, "t": num(max.2) });
        let performance_block = json!({ "performance": l.sel.perf.id, "hash": l.sel.hash, "revision": l.sel.head.as_str(), "beats": beats, "contacts": spans, "bake_error": bake_error, "fps": fps });
        let name = l.sel.perf.id.clone();
        let mut files = Vec::new();
        let mut glb_report = Value::Null;
        let root_table = json!({ "fps": fps,
            "translation": frames.iter().map(|f| f.root.translation).collect::<Vec<_>>(),
            "rotation": frames.iter().map(|f| f.root.rotation).collect::<Vec<_>>() });
        if let Some(parent) = std::path::Path::new(out).parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| OntogenError::new("io.write_failed", e.to_string()))?;
        }
        if format == "glb" {
            let clip = AnimationClip { name: name.clone(), fps, looping: l.sel.perf.timing.looping, frames: frames.iter().map(|f| f.pose.clone()).collect() };
            let mut ontogen = json!({ "performance": performance_block });
            let roots = if in_place {
                ontogen["root_table"] = root_table.clone();
                Vec::new()
            } else {
                vec![GlbRootMotion {
                    clip: name.clone(),
                    translation: frames.iter().map(|f| f.root.translation).collect(),
                    rotation: frames.iter().map(|f| f.root.rotation).collect(),
                    extras: ontogen.clone(),
                }]
            };
            let roots = if roots.is_empty() { vec![GlbRootMotion { clip: name.clone(), extras: ontogen, ..Default::default() }] } else { roots };
            let doc = &l.prep.doc;
            let extras = super::render_cmds::glb_extras(doc, &g.geometry_hash, &g.rig_hash, opts, &s.art_info())?;
            let bytes = write_glb_with_root(
                &GlbInput {
                    name: &doc.creature_id,
                    mesh: &g.mesh,
                    rig: &g.rig,
                    clips: &[clip],
                    textures: &l.prep.art.textures,
                    material: &doc.material,
                    extras,
                },
                &roots,
            )?;
            let report = validate_glb(&bytes);
            glb_report = json!({ "valid": report.valid, "errors": report.errors.iter().map(|d| &d.message).collect::<Vec<_>>(), "warnings": report.warnings.len(), "channels": report.stats.channels });
            write_atomic(std::path::Path::new(out), &bytes)?;
            files.push(json!({ "path": out, "kind": "glb", "bytes": bytes.len(), "hash": thrum_gen_core::hash_bytes(&bytes) }));
        } else {
            let clip = json!({ "name": name, "fps": fps, "looping": l.sel.perf.timing.looping, "frames": n + 1, "bones": g.rig.bones.iter().map(|b| &b.id).collect::<Vec<_>>(),
                "root": root_table, "performance": performance_block,
                "poses": frames.iter().map(|f| json!({ "locals": f.pose.locals.iter().map(|t: &Transform| json!([t.translation, t.rotation, t.scale])).collect::<Vec<_>>(), "morphs": f.pose.morphs })).collect::<Vec<_>>() });
            write_text(out, &serde_json::to_string(&clip)?)?;
            files.push(json!({ "path": out, "kind": "clip-json" }));
        }
        let mut result = super::motion_support::header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), false);
        result.insert("frames".into(), json!(n + 1));
        result.insert("fps".into(), json!(fps));
        result.insert("duration_s".into(), json!(dur));
        result.insert("looping".into(), json!(l.sel.perf.timing.looping));
        result.insert("root_motion".into(), json!(if in_place { "in_place" } else { "baked" }));
        result.insert("max_error".into(), bake_error);
        result.insert("tolerance".into(), json!({ "bone_deg": tol_deg, "landmark_m": tol_m }));
        result.insert("passed".into(), json!(passed));
        result.insert("contacts".into(), json!(spans));
        result.insert("glb".into(), glb_report);
        result.insert(
            "not_in_glb".into(),
            json!([
                "constraints (the baked pose is their solved result)",
                "the ability of dynamics to react",
                "adaptation",
                "corrective weights of a deform document (not baked by this command)"
            ]),
        );
        result.insert("performance_hash".into(), json!(l.sel.hash));
        result.insert("files".into(), json!(files));
        if !passed {
            result.insert(
                "hint".into(),
                json!(format!(
                    "raise `fps`: the largest midpoint error is {:.3} deg on `{}` and {:.4} m on `{}`",
                    max.0,
                    result["max_error"]["bone"].as_str().unwrap_or(""),
                    max.3,
                    result["max_error"]["landmark"].as_str().unwrap_or("")
                )),
            );
        }
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ bench

fn percentile(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(((v.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(0.0)
}

fn motion_bench(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let iterations = p.u64("iterations").unwrap_or(200).clamp(10, 100_000) as usize;
        let t0 = Instant::now();
        let compiled = compile(&l.sel.perf, &subject(&l.prep), &CompileOptions { select: l.compiled.select.clone(), start: None })?;
        let compile_ms = t0.elapsed().as_secs_f64() * 1e3;
        let dur = compiled.duration().max(1e-3);
        let mut times: Vec<f64> = Vec::with_capacity(iterations);
        let mut sink = 0.0f32;
        for i in 0..iterations {
            let t = dur * (i as f32 + 0.5) / iterations as f32;
            let t0 = Instant::now();
            let f = sample(&compiled, t);
            times.push(t0.elapsed().as_secs_f64() * 1e3);
            sink += f.root.translation[0];
        }
        let (median, p99) = (percentile(&mut times.clone(), 0.5), percentile(&mut times, 0.99));
        let th = Thresholds::defaults();
        let t0 = Instant::now();
        let set = thrum_gen_observe::sample_set(&l.sel.perf, &compiled, &thrum_gen_observe::SampleRequest::whole(&compiled))?;
        let analysis_s = t0.elapsed().as_secs_f64();
        let frames = set.times_of(thrum_gen_observe::Which::All).len();
        let bones = l.prep.art.geometry.rig.bones.len();
        let memory = frames * (compiled.channel_count() * 4 + bones * 64 + set.landmark_names().len() * 12);
        let budgets = vec![
            json!({ "name": "compile_ms", "limit": 150.0, "measured": num(compile_ms as f32), "met": compile_ms <= 150.0 }),
            json!({ "name": "sample_ms.median", "limit": 0.1, "measured": num(median as f32), "met": median <= 0.1 }),
        ];
        let warnings: Vec<String> = budgets
            .iter()
            .filter(|b| b["met"] == false)
            .map(|b| format!("{} {} over the budget {}", b["name"].as_str().unwrap_or(""), b["measured"], b["limit"]))
            .collect();
        // The per-machine baseline: recorded the first time, compared after.
        let build = json!({ "profile": if cfg!(debug_assertions) { "debug" } else { "release" }, "target": std::env::consts::OS });
        let key = format!("{}-{}", build["profile"].as_str().unwrap_or(""), std::env::consts::OS);
        let path = p.str("baseline").unwrap_or("artifacts/motion/bench-baseline.json").to_string();
        let mut all: Map<String, Value> = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let current =
            json!({ "compile_ms": compile_ms, "sample_median_ms": median, "sample_p99_ms": p99, "analysis_fps": frames as f64 / analysis_s.max(1e-9) });
        let (recorded, ratios) = match all.get(&key) {
            Some(b) => (
                false,
                current.as_object().map(|c| {
                    c.iter().filter_map(|(k, v)| Some((k.clone(), json!(num((v.as_f64()? / b[k].as_f64()?.max(1e-12)) as f32))))).collect::<Map<_, _>>()
                }),
            ),
            None => {
                all.insert(key, current.clone());
                if let Some(parent) = std::path::Path::new(&path).parent().filter(|d| !d.as_os_str().is_empty()) {
                    let _ = std::fs::create_dir_all(parent);
                }
                write_text(&path, &serde_json::to_string_pretty(&Value::Object(all))?)?;
                (true, None)
            }
        };
        let _ = (th, sink);
        Ok(tidy(json!({
            "performance": l.sel.perf.id, "compile_ms": num(compile_ms as f32),
            "sample_ms": { "median": num(median as f32), "p99": num(p99 as f32) },
            "analysis": { "frames": frames, "fps": num((frames as f64 / analysis_s.max(1e-9)) as f32) },
            "memory_bytes": memory, "memory_note": "estimated: frames * (channels * 4 + bones * 64 + landmarks * 12) of the analysis set",
            "budgets": budgets, "baseline": { "path": path, "recorded": recorded, "ratios": ratios },
            "warnings": warnings, "build": build, "iterations": iterations,
        })))
    })
}

// ------------------------------------------------------------------ migrate

fn motion_migrate(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = read_doc(p.need("performance")?)?;
    let before = doc_hash(&doc)?;
    let prep = match p.str("creature") {
        Some(c) => Some(prepare(session, c, p.u64("tick"), super::pose_support::analysis_options())?),
        None => None,
    };
    if doc.eval_version == EVAL_VERSION {
        let mut r = Map::new();
        r.insert("migrated".into(), json!(false));
        r.insert("eval_version".into(), json!({ "from": doc.eval_version, "to": EVAL_VERSION }));
        r.insert("changed".into(), json!([]));
        r.insert("id_map".into(), json!({}));
        return write_result(&doc, p, Some(&before), r);
    }
    let mut next = PerformanceDocument::new(doc.base.clone(), EVAL_VERSION);
    let mut map: BTreeMap<thrum_gen_core::RevisionId, thrum_gen_core::RevisionId> = BTreeMap::new();
    let mut changed = Vec::new();
    let ev = prep.as_ref().map(|x| thrum_gen_perform::SubjectEvaluator::new(subject(x)));
    let evaluator: Option<&dyn thrum_gen_motion::Evaluator> = ev.as_ref().map(|e| e as &dyn thrum_gen_motion::Evaluator);
    let new_of = |id: &Option<thrum_gen_core::RevisionId>, map: &BTreeMap<thrum_gen_core::RevisionId, thrum_gen_core::RevisionId>| match id {
        Some(i) => map.get(i).cloned().unwrap_or_else(thrum_gen_core::RevisionId::root),
        None => thrum_gen_core::RevisionId::root(),
    };
    for rev in &doc.log.revisions {
        let parent = new_of(&rev.parent, &map);
        let tmp = format!("mig-{}", rev.seq);
        make_branch(&mut next, &tmp, &parent)?;
        let ops: Vec<MotionOp> = rev
            .ops
            .iter()
            .map(|o| match o {
                MotionOp::Rollback { to } => MotionOp::Rollback { to: map.get(to).cloned().unwrap_or_else(|| to.clone()) },
                other => other.clone(),
            })
            .collect();
        let applied =
            apply(&mut next, &tmp, Some(&parent), &rev.author, &RevisionDraft { reason: rev.reason.clone(), addresses: rev.addresses.clone(), ops }, evaluator)
                .map_err(|e| {
                    e.hint(format!("while re-expanding revision {} (seq {}); pass `creature` when it holds verbs that need evaluated values", rev.id, rev.seq))
                })?;
        let new_rev = next.log.revisions.iter().find(|r| r.id == applied.revision).cloned();
        let differ = new_rev
            .as_ref()
            .map_or(0, |n| n.expanded.iter().zip(&rev.expanded).filter(|(a, b)| a != b).count() + n.expanded.len().abs_diff(rev.expanded.len()));
        map.insert(rev.id.clone(), applied.revision.clone());
        if differ > 0 || applied.revision != rev.id {
            changed.push(json!({ "seq": rev.seq, "old_id": rev.id.as_str(), "new_id": applied.revision.as_str(), "ops": differ }));
        }
    }
    next.log.heads.retain(|k, _| !k.starts_with("mig-"));
    let mut heads = Map::new();
    for (name, old) in &doc.log.heads {
        let new = new_of(&Some(old.clone()), &map);
        next.log.heads.insert(name.clone(), new.clone());
        heads.insert(name.clone(), json!({ "old": old.as_str(), "new": new.as_str() }));
    }
    next.log.active = doc.log.active.clone();
    let hash = |d: &PerformanceDocument| {
        thrum_gen_motion::resolve(d, &d.log.active).ok().and_then(|x| thrum_gen_motion::resolved_hash(&x).ok()).map(|h| super::motion_support::short(&h.0))
    };
    let mut r = Map::new();
    r.insert("migrated".into(), json!(true));
    r.insert("eval_version".into(), json!({ "from": doc.eval_version, "to": EVAL_VERSION }));
    r.insert("changed".into(), json!(changed));
    r.insert("id_map".into(), json!(map.iter().map(|(a, b)| (a.as_str().to_string(), b.as_str().to_string())).collect::<BTreeMap<_, _>>()));
    r.insert("heads".into(), Value::Object(heads));
    r.insert("performance_hash".into(), json!({ "before": hash(&doc), "after": hash(&next) }));
    write_result(&next, p, Some(&before), r)
}

pub fn specs() -> Vec<CommandSpec> {
    let mut bake = analysis_base();
    bake.retain(|x| x.name != "quality");
    bake.extend([
        def("quality", Ty::Enum(super::handlers::QUALITIES), "medium", "Mesh quality of the exported creature."),
        def("texture_size", Ty::U64, "256", "Baked texture size (16..4096)."),
        super::render_cmds::levels_param(),
        def("fps", Ty::F64, "30", "Frames per second, 1..240."),
        def("format", Ty::Enum(&["glb", "clip"]), "glb", "A GLB with the animation, or the clip as JSON."),
        def("root_motion", Ty::Enum(&["baked", "in_place"]), "baked", "`in_place` writes the root path to `extras` instead of the root node."),
        def("tolerance_deg", Ty::F64, "0.5", "Acceptable bone rotation error."),
        def("tolerance_m", Ty::F64, "0.002", "Acceptable landmark error."),
        req("out", Ty::Path, "File to write."),
    ]);
    let mut bench = analysis_base();
    bench.extend([
        def("iterations", Ty::U64, "200", "Samples for the median and the 99th percentile."),
        opt("baseline", Ty::Path, "The per-machine baseline file (default `artifacts/motion/bench-baseline.json`); recorded the first time."),
    ]);
    let _ = thresholds_param;
    let mut mig = super::motion_support::performance_params();
    mig.retain(|x| x.name != "revision" && x.name != "branch");
    mig.extend(super::motion_support::creature_params(false));
    mig.extend(write_params());
    vec![
        CommandSpec::new(
            "motion.bake",
            "Bake a performance into a clip at a frame rate with root motion, morph weights and contact spans; the interpolation error against direct evaluation at mid-frame times.",
            bake,
            "`{...header}`, `frames`, `fps`, `duration_s`, `looping`, `max_error`, `passed`, `contacts`, `glb`, `not_in_glb`, `performance_hash`, `files`.",
            motion_bake,
        ),
        CommandSpec::new(
            "motion.bench",
            "Compile time, median and 99th-percentile sample time, analysis sampling rate and a memory estimate, against the budgets and this machine's own baseline.",
            bench,
            "`compile_ms`, `sample_ms`, `analysis`, `memory_bytes`, `budgets`, `baseline`, `warnings`, `build`.",
            motion_bench,
        )
        .varying(),
        CommandSpec::new(
            "motion.migrate",
            "Bring a document written under an older evaluation version up to the current one: re-expand every revision, recompute ids, remap heads.",
            mig,
            "`migrated`, `eval_version`, `changed`, `id_map`, `heads`, `performance_hash`, `out`, `written`.",
            motion_migrate,
        )
        .stateful(),
    ]
}
