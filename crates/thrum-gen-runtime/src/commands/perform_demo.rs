//! `perform.demo`: the demonstration of docs/performer.md section 15. A scripted scene (an object
//! appears, then moves) is turned into percepts, the demonstration mind turns percepts into
//! intentions, the performer turns intentions into frames. One body runs with its own personality
//! and with a contrasting one; the same intentions then drive a body of another anatomy.

use super::handlers::{quality, texture_size};
use super::motion_support::{tidy, write_text};
use super::perform_cmds::{axes_json, draw_opts, image_params, load_script_scene, personality_of, Ctx};
use super::perform_draw::draw_run;
use super::perform_run::{digest_hex, event_json, measures, mechanics_json, run_loop, secs, tick_of, LiveScript, LoopSpec, Recorder};
use super::perform_wire::{MindWire, ObjectScript};
use super::pose_support::{analysis_options, prepare, Prepared};
use super::repertoire_cmds::{diag_json, lenient_store, read_repertoire};
use super::{def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::session::Session;
use crate::synth::SynthOptions;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thrum_gen_behaviour::{Condition, Performer, PerformerConfig, PerformerEvent, Personality};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_mind_demo::SceneScript;
use thrum_gen_motion::Scene;

/// Simulation ticks per mind step: the mind steps at 10 Hz.
const MIND_STEP_S: f32 = 0.1;

/// One run of the demonstration: what drove it and what it recorded.
struct DemoRun {
    name: String,
    personality: Personality,
    rec: Recorder,
    performer: Performer,
    measures: Value,
    /// What the mind saw and felt at each step that had something to report.
    mind_trace: Vec<Value>,
}

fn build_ctx(prep: Prepared, rep_path: &str, scene: &Scene, personality: &Personality, initial: &Value) -> Result<Ctx> {
    let f = read_repertoire(rep_path)?;
    let (store, mut bad) = lenient_store(&f.rep, &f.dir);
    if let Some(d) = bad.pop() {
        return Err(OntogenError::new("repertoire.performance", d.message).subjects(d.subjects));
    }
    Ok(Ctx {
        prep,
        rep: f.rep,
        store,
        scene: scene.clone(),
        personality: personality.clone(),
        initial: super::perform_cmds::initial_of(Some(initial))?,
        condition: Condition::default(),
        config: PerformerConfig::default(),
    })
}

fn spec_of(ctx: &Ctx, seconds: f32, object: &str) -> LoopSpec {
    let _ = object;
    LoopSpec { ticks: tick_of(seconds), frames_fps: 30.0, state_every: 0.1, landmarks: vec!["head".to_string()], scene: ctx.scene.clone() }
}

fn live_of(script: &ObjectScript) -> LiveScript {
    let mut entries = vec![(0, BTreeMap::from([(script.name.clone(), script.start)]))];
    if script.moves_at_s().is_finite() {
        entries.push((tick_of(script.moves_at_s()), BTreeMap::from([(script.name.clone(), script.moved_to)])));
    }
    LiveScript::new(entries)
}

/// The mind drives the performer: the first and second run.
fn mind_run(name: &str, ctx: &Ctx, script: &ObjectScript, seconds: f32) -> Result<DemoRun> {
    let mut performer = ctx.performer()?;
    let mut wire = MindWire::new(&ctx.personality, &script.name);
    let mut trace: Vec<Value> = Vec::new();
    let mut rec = Recorder::new(ctx.prep.articulation.reference_length);
    let mut live = live_of(script);
    let steps_per = tick_of(MIND_STEP_S).max(1);
    run_loop(&mut performer, &ctx.prep, &spec_of(ctx, seconds, &script.name), &mut live, &mut rec, &mut |k, perf, rec| {
        if k % steps_per != 0 {
            return Ok(());
        }
        let step = k / steps_per;
        let t = secs(k);
        let facts = script.facts(perf, step, script.position_at(t));
        let out = wire.step(perf, facts, MIND_STEP_S)?;
        if step % 10 == 0 || !out.percept.events.is_empty() || !out.percept.facts.iter().all(|f| f.kind == "seen") || !out.sent.is_empty() {
            trace.push(
                json!({ "t": t, "percept": out.percept, "drives": wire.drives(), "emitted": out.sent.iter().map(|(i, _)| i.id.clone()).collect::<Vec<_>>() }),
            );
        }
        for (i, outcome) in &out.sent {
            rec.note_intention(t, i, outcome);
        }
        Ok(())
    })?;
    let measures = measures(&rec, &script.name, script.moves_at_s(), script.radius);
    Ok(DemoRun { name: name.to_string(), personality: ctx.personality.clone(), rec, performer, measures, mind_trace: trace })
}

/// The recorded intentions replayed, at the times they were sent, into another performer.
fn replay_run(name: &str, ctx: &Ctx, script: &ObjectScript, seconds: f32, trace: &[(f32, thrum_gen_intent::Intention)]) -> Result<DemoRun> {
    let mut performer = ctx.performer()?;
    let mut rec = Recorder::new(ctx.prep.articulation.reference_length);
    let mut live = live_of(script);
    let due: Vec<(u64, f32, thrum_gen_intent::Intention)> = trace.iter().map(|(t, i)| (tick_of(*t), *t, i.clone())).collect();
    let mut next = 0usize;
    run_loop(&mut performer, &ctx.prep, &spec_of(ctx, seconds, &script.name), &mut live, &mut rec, &mut |k, perf, rec| {
        while next < due.len() && due[next].0 <= k {
            let (_, t, i) = &due[next];
            let outcome = perf.intend(i.clone())?;
            rec.note_intention(*t, i, &outcome);
            next += 1;
        }
        Ok(())
    })?;
    let measures = measures(&rec, &script.name, script.moves_at_s(), script.radius);
    Ok(DemoRun { name: name.to_string(), personality: ctx.personality.clone(), rec, performer, measures, mind_trace: Vec::new() })
}

fn counts_json(rec: &Recorder) -> Value {
    let mut c: BTreeMap<&str, u32> = BTreeMap::new();
    for e in &rec.events {
        let k = match e.event {
            PerformerEvent::Started { .. } => "started",
            PerformerEvent::Reached { .. } => "reached",
            PerformerEvent::Finished { .. } => "finished",
            PerformerEvent::Interrupted { .. } => "interrupted",
            PerformerEvent::Unserved { .. } => "unserved",
            PerformerEvent::Degraded { .. } => "degraded",
        };
        *c.entry(k).or_default() += 1;
    }
    json!(c)
}

/// Every intention of the trace and its `then` links, with whether the body served it and by what.
fn served_table(run: &DemoRun, trace: &[(f32, thrum_gen_intent::Intention)]) -> Vec<Value> {
    let mut rows = Vec::new();
    for (_, i) in trace {
        for link in i.chain() {
            let unserved = run.rec.events.iter().find_map(|e| match &e.event {
                PerformerEvent::Unserved { intention, reasons } if *intention == link.id => Some((e.t, reasons.clone())),
                _ => None,
            });
            let started = super::perform_run::started_at(&run.rec, &link.id);
            let status = match (&unserved, started) {
                (Some(_), _) => "unserved",
                (None, Some(_)) => "served",
                (None, None) => "not_reached",
            };
            rows.push(json!({ "id": link.id, "kind": link.kind, "status": status, "served": status == "served",
                "capabilities": run.rec.served_by.get(&link.id).cloned().unwrap_or_default(), "started_at": started,
                "reasons": unserved.map(|u| u.1) }));
        }
    }
    rows
}

fn same_trace(a: &[(f32, thrum_gen_intent::Intention)], b: &[(f32, thrum_gen_intent::Intention)]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.0 == y.0 && x.1 == y.1)
}

fn generate(session: &mut Session, species: &str) -> Result<String> {
    let c = super::run(session, "generate", json!({ "species": species, "seed": 7 }))?;
    let handle = c["handle"].as_str().unwrap_or_default().to_string();
    super::run(session, "advance", json!({ "creature": handle, "ticks": 400, "out": handle }))?;
    Ok(handle)
}

fn write_run(dir: &Path, run: &DemoRun, trace: &[(f32, thrum_gen_intent::Intention)], extra: Value) -> Result<Vec<Value>> {
    let put = |name: &str, v: &Value| -> Result<Value> {
        let path = dir.join(name);
        write_text(&path.display().to_string(), &serde_json::to_string_pretty(&tidy(v.clone()))?)?;
        Ok(json!({ "path": path.display().to_string(), "kind": "json" }))
    };
    let events: Vec<Value> = run.rec.events.iter().map(event_json).collect();
    let unserved: Vec<Value> = events.iter().filter(|e| e["kind"] == "unserved").cloned().collect();
    Ok(vec![
        put("intentions.json", &json!(trace.iter().map(|(t, i)| json!({ "at_s": t, "intention": i })).collect::<Vec<_>>()))?,
        put("events.json", &json!(events))?,
        put("mind_trace.json", &json!(run.mind_trace))?,
        put("plans.json", &json!(run.rec.plans))?,
        put(
            "diagnostics.json",
            &json!({ "run": run.name, "personality": axes_json(&run.personality), "digest": digest_hex(run.rec.digest),
                "mechanics": mechanics_json(&run.rec), "measures": run.measures, "unserved": unserved, "event_counts": counts_json(&run.rec),
                "findings": run.performer.findings().iter().map(diag_json).collect::<Vec<_>>(), "extra": extra }),
        )?,
    ])
}

/// Measures compared between the timid and the bold run, each with the margin by which the two must
/// differ.
const MARGINS: &[(&str, f32)] = &[
    ("path_length_m", 0.1),
    ("mean_moving_speed_m_s", 0.03),
    ("peak_speed_after_event_m_s", 0.03),
    ("mean_head_height_L", 0.05),
    ("stand_off_m", 0.05),
    ("stride_length_m", 0.01),
    ("time_to_first_approach_s", 0.1),
    ("retreat_started_after_move_s", 0.1),
    ("retreat_distance_m", 0.1),
    ("holds.total_s", 0.3),
];

fn pick(v: &Value, path: &str) -> Option<f64> {
    path.split('.').try_fold(v, |acc, k| acc.get(k)).and_then(Value::as_f64)
}

fn compare(a: &Value, b: &Value, path: &str, margin: f32) -> Value {
    let (x, y) = (pick(a, path), pick(b, path));
    let differs = matches!((x, y), (Some(x), Some(y)) if (x - y).abs() >= f64::from(margin));
    json!({ "measure": path, "timid": x, "bold": y, "difference": x.zip(y).map(|(x, y)| y - x), "margin": margin, "differs": differs })
}

/// When the first intention of `kind` started, seconds after `moved_at`.
fn started_after(run: &DemoRun, kind: &str, moved_at: f32) -> Option<f32> {
    let ids: Vec<&str> = run.rec.intentions.iter().flat_map(|(_, i)| i.chain()).filter(|l| l.kind == kind).map(|l| l.id.as_str()).collect();
    run.rec.events.iter().find_map(|e| match &e.event {
        PerformerEvent::Started { intention } if ids.contains(&intention.as_str()) => Some(e.t - moved_at),
        _ => None,
    })
}

/// The mechanical bounds of a run, each with its limit, measured value and whether it held.
fn bounds_of(run: &DemoRun) -> Vec<Value> {
    let m = &run.rec.mech;
    let l = run.rec.ref_len;
    let bound = |name: &str, limit: f32, measured: f32, at: Option<f32>| json!({ "bound": name, "limit": limit, "measured": measured, "at_s": at, "passed": measured <= limit });
    let unserved = run.rec.events.iter().filter(|e| matches!(e.event, PerformerEvent::Unserved { .. })).count() as f32;
    vec![
        bound("planted slide per tick (m)", 0.02, m.slide_step_max, None),
        bound("pose step per tick (deg, first tick of a transition excluded)", 6.0, m.peak_pose_step_excl.0, Some(m.peak_pose_step_excl.1)),
        bound("ground penetration (m, 0.02 L)", 0.02 * l, m.below_ground_max, None),
        bound("unserved intentions", 0.0, unserved, None),
    ]
}

/// A `reached` event for an investigate intention: the body came within the capability's distance.
fn reached_target(run: &DemoRun) -> bool {
    let ids: Vec<&str> = run.rec.intentions.iter().filter(|(_, i)| i.kind == "investigate").map(|(_, i)| i.id.as_str()).collect();
    run.rec.events.iter().any(|e| matches!(&e.event, PerformerEvent::Reached { intention } if ids.contains(&intention.as_str())))
}

/// One run to write: its directory, run, context, title and intention trace.
struct Entry<'a> {
    dir: &'static str,
    run: &'a DemoRun,
    ctx: &'a Ctx,
    title: String,
    trace: Vec<(f32, thrum_gen_intent::Intention)>,
}

fn axes_line(a: &Personality) -> String {
    format!("boldness {:.2} curiosity {:.2} calm {:.2} energy {:.2}", a.boldness, a.curiosity, a.calm, a.energy)
}

fn perform_demo(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let out_dir = PathBuf::from(p.need("out_dir")?);
        let draw = p.bool_or("images", true);
        let synth = if draw { SynthOptions::new(quality(p), texture_size(p)?) } else { analysis_options() };
        let seconds = p.f32("seconds").unwrap_or(20.0).clamp(8.0, 120.0);
        let rep_path = p.need("repertoire")?.to_string();
        let own_ref = match p.str("creature") {
            Some(c) => c.to_string(),
            None => generate(s, "quadruped")?,
        };
        let (scene, moving) = load_script_scene(p)?;
        let still = moving.with_script(SceneScript::Still);
        let mut initial = json!({ "posture": "lying", "heading": 90.0 });
        if let Some(Value::Object(o)) = p.json("initial") {
            for (k, v) in o {
                initial[k] = v.clone();
            }
        }
        let prep_own = prepare(s, &own_ref, p.u64("tick"), synth)?;
        let own = personality_of(&prep_own, None)?;
        // A clearly timid and a clearly bold override pair, and the creature's own as a third.
        let pair = match p.json("personalities") {
            Some(Value::Array(a)) if a.len() == 2 => a.clone(),
            _ => vec![
                json!({ "name": "timid", "axes": { "boldness": 0.2, "curiosity": 0.8, "calm": 0.3, "energy": 0.6 } }),
                json!({ "name": "bold", "axes": { "boldness": 0.8, "curiosity": 0.5, "calm": 0.7, "energy": 0.4 } }),
            ],
        };
        let axes_timid = personality_of(&prep_own, pair[0].get("axes"))?;
        let axes_bold = personality_of(&prep_own, pair[1].get("axes"))?;
        super::perform_cmds::check_landmarks(&prep_own, &["head".to_string()])?;
        let ctx_own = build_ctx(prep_own.clone(), &rep_path, &scene, &own, &initial)?;
        let ctx_timid = build_ctx(prep_own.clone(), &rep_path, &scene, &axes_timid, &initial)?;
        let ctx_bold = build_ctx(prep_own, &rep_path, &scene, &axes_bold, &initial)?;
        let run_own = mind_run("own", &ctx_own, &moving, seconds)?;
        let again = mind_run("own", &ctx_own, &moving, seconds)?;
        let run_timid = mind_run("timid", &ctx_timid, &moving, seconds)?;
        let run_bold = mind_run("bold", &ctx_bold, &moving, seconds)?;
        let run_still = mind_run("still", &ctx_own, &still, seconds)?;
        // The same intentions on another body.
        let other = p.json("other").cloned().unwrap_or(Value::Null);
        let other_ref = match other["creature"].as_str() {
            Some(c) => c.to_string(),
            None => generate(s, p.str("species_other").unwrap_or("hexapod"))?,
        };
        let other_rep = other["repertoire"].as_str().unwrap_or(&rep_path).to_string();
        let prep_other = prepare(s, &other_ref, None, synth)?;
        let other_axes = personality_of(&prep_other, None)?;
        let ctx_hex = build_ctx(prep_other, &other_rep, &scene, &other_axes, &initial)?;
        let trace_moves = run_own.rec.intentions.clone();
        let trace_still = run_still.rec.intentions.clone();
        let run_hex = replay_run("hexapod", &ctx_hex, &moving, seconds, &trace_moves)?;
        let run_hex_still = replay_run("hexapod_still", &ctx_hex, &still, seconds, &trace_still)?;
        let entries = vec![
            Entry {
                dir: "own",
                run: &run_own,
                ctx: &ctx_own,
                title: format!("run own: the creature's own personality, the object moves ({})", axes_line(&own)),
                trace: trace_moves.clone(),
            },
            Entry {
                dir: "timid",
                run: &run_timid,
                ctx: &ctx_timid,
                title: format!("run timid: override ({})", axes_line(&axes_timid)),
                trace: run_timid.rec.intentions.clone(),
            },
            Entry {
                dir: "bold",
                run: &run_bold,
                ctx: &ctx_bold,
                title: format!("run bold: override ({})", axes_line(&axes_bold)),
                trace: run_bold.rec.intentions.clone(),
            },
            Entry {
                dir: "still",
                run: &run_still,
                ctx: &ctx_own,
                title: "run still: the own personality, the object does not move".to_string(),
                trace: trace_still.clone(),
            },
            Entry {
                dir: "hexapod",
                run: &run_hex,
                ctx: &ctx_hex,
                title: format!("run hexapod: the intentions of run own on {other_ref}"),
                trace: trace_moves.clone(),
            },
            Entry {
                dir: "hexapod_still",
                run: &run_hex_still,
                ctx: &ctx_hex,
                title: "run hexapod_still: the intentions of run still".to_string(),
                trace: trace_still.clone(),
            },
        ];
        let mut files = Vec::new();
        let mut runs_json = Vec::new();
        let mut all_bounds = true;
        for e in &entries {
            let dir = out_dir.join(e.dir);
            let served = served_table(e.run, &e.trace);
            files.extend(write_run(&dir, e.run, &e.trace, json!({ "served": served }))?);
            if draw {
                let title = vec![format!("perform.demo {}  digest {}", e.dir, digest_hex(e.run.rec.digest)), e.title.clone()];
                let o = draw_opts(p, title, &["head"])?;
                files.extend(draw_run(s, &e.ctx.prep, &e.ctx.scene, &e.run.rec, &o, &dir, "perform.demo", &digest_hex(e.run.rec.digest))?);
            }
            let bounds = bounds_of(e.run);
            let bounds_ok = bounds.iter().all(|b| b["passed"] == true);
            all_bounds &= bounds_ok;
            let is_still = e.dir.ends_with("still");
            let mut measures = e.run.measures.clone();
            if !is_still {
                measures["retreat_started_after_move_s"] = json!(started_after(e.run, "retreat", moving.moves_at_s()));
            }
            runs_json.push(json!({ "name": e.dir, "dir": dir.display().to_string(), "personality": axes_json(&e.run.personality),
                "scene": if is_still { "still" } else { "moves" },
                "digest": digest_hex(e.run.rec.digest), "events": counts_json(&e.run.rec), "intentions": e.run.rec.intentions.len(),
                "reached_target": reached_target(e.run), "bounds": bounds, "bounds_passed": bounds_ok,
                "served": served, "measures": measures, "mechanics": mechanics_json(&e.run.rec) }));
        }
        let deterministic = run_own.rec.digest == again.rec.digest && run_own.rec.events.len() == again.rec.events.len();
        let find = |name: &str| runs_json.iter().find(|r| r["name"] == name).map(|r| r["measures"].clone()).unwrap_or(Value::Null);
        let (m_timid, m_bold) = (find("timid"), find("bold"));
        let comparison: Vec<Value> = MARGINS.iter().map(|(path, margin)| compare(&m_timid, &m_bold, path, *margin)).collect();
        let differing = comparison.iter().filter(|c| c["differs"] == true).count();
        let no_unserved = entries.iter().all(|e| !e.run.rec.events.iter().any(|ev| matches!(ev.event, PerformerEvent::Unserved { .. })));
        let hex_reached = reached_target(&run_hex_still);
        let checks = json!({
            "repeat_digest_equal": deterministic,
            "no_unserved_intention_in_any_run": no_unserved,
            "hexapod_reaches_target_in_still_run": hex_reached,
            "mechanical_bounds_in_every_run": all_bounds,
            "personality_measures_differing": { "count": differing, "required": 5, "of": comparison.len(), "passed": differing >= 5 },
        });
        let passed = deterministic && no_unserved && hex_reached && all_bounds && differing >= 5;
        let summary = tidy(json!({
            "determinism": { "digest_a": digest_hex(run_own.rec.digest), "digest_b": digest_hex(again.rec.digest), "equal": deterministic, "ticks": run_own.rec.ticks },
            "runs": runs_json,
            "comparison": comparison,
            "differing_measures": differing,
            "other": { "creature": other_ref, "same_trace": same_trace(&trace_moves, &run_own.rec.intentions) },
            "mind": { "steps_per_s": 1.0 / MIND_STEP_S, "scene": { "object": moving.name, "start": moving.start, "moves_at_s": moving.moves_at_s(), "moved_to": moving.moved_to, "radius": moving.radius } },
            "checks": checks,
            "passed": passed,
        }));
        let summary_path = out_dir.join("summary.json");
        write_text(&summary_path.display().to_string(), &serde_json::to_string_pretty(&summary)?)?;
        files.push(json!({ "path": summary_path.display().to_string(), "kind": "json" }));
        let mut result = summary;
        result["files"] = json!(files);
        Ok(result)
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut params = vec![
        opt("creature", Ty::Path, "The body of the quadruped runs; default the built-in quadruped (seed 7, 400 ticks)."),
        opt("tick", Ty::U64, "Developmental tick of the creature."),
        super::art_param(),
        req("repertoire", Ty::Path, "Repertoire document."),
        opt("scene", Ty::Json, "Scene document with a target named by `object`; default flat ground and one object `crate` at [3, 0, 0]."),
        def("object", Ty::Str, "crate", "The scene target the mind watches."),
        opt("initial", Ty::Json, "The performer's start state; default lying at the origin facing +x."),
        opt("personalities", Ty::Json, "`[{name, axes}]` for the timid and the bold run (axis overrides on the creature); default boldness 0.2, curiosity 0.8, calm 0.3, energy 0.6 and 0.8, 0.5, 0.7, 0.4."),
        opt("other", Ty::Json, "`{creature?, repertoire?}` for run 3; default a generated hexapod and the same repertoire."),
        def("species_other", Ty::Str, "hexapod", "Species generated for run 3 when `other.creature` is not given."),
        def("seconds", Ty::F64, "20", "Seconds of every run, 8..120."),
        req("out_dir", Ty::Path, "Directory for the runs (`own`, `contrast`, `other`) and `summary.json`."),
    ];
    params.extend(image_params().into_iter().filter(|s| s.name != "out_dir" && s.name != "apng" && s.name != "sequence" && s.name != "apng_fps"));
    vec![CommandSpec::new(
        "perform.demo",
        "Run the demonstration mind through the performer: one body with its own and a contrasting personality, then the same intentions on another anatomy.",
        params,
        "`determinism`, `runs`, `comparison` [{measure, own, contrast, difference, differs}], `other` {intentions: [{id, kind, served, capabilities}], all_served}, `passed`, `files`.",
        perform_demo,
    )
    .gpu()]
}
