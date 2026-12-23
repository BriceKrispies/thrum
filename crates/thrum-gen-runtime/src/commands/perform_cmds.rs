//! `perform.style`, `perform.plan` and `perform.run` (docs/motion-api.md section 11.2), and the
//! parsing every performer command shares. `perform.demo` is in `perform_demo`; the repertoire
//! commands are in `repertoire_cmds`.

use super::handlers::{quality, texture_size, QUALITIES};
use super::motion_cmds::json_or_path;
use super::motion_support::{subject, tidy, write_text};
use super::perform_draw::{view_of, DrawOpts};
use super::perform_run::{digest_hex, event_json, mechanics_json, root_samples, run_loop, secs, tick_of, LiveScript, LoopSpec, Recorder};
use super::pose_support::{analysis_options, prepare, Prepared};
use super::repertoire_cmds::{diag_json, lenient_store, read_repertoire};
use super::{def, opt, req, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use crate::synth::SynthOptions;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use thrum_gen_behaviour::style::RUNTIME_KEYS;
use thrum_gen_behaviour::{
    performer_style, style_from_personality, Condition, Detail, Intended, Intention, Performer, PerformerConfig, PerformerState, Personality, TemplateStore,
};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::{Repertoire, Scene};
use thrum_gen_render::LightingPreset;

/// The personality axes that shape the body.
pub(crate) const AXES: [&str; 6] = ["boldness", "sociability", "energy", "curiosity", "calm", "affection"];

// ------------------------------------------------------------------ parsing

/// A scene given inline or as the path of a `*.scene.json`.
pub(crate) fn scene_of(v: &Value) -> Result<Scene> {
    thrum_gen_motion::from_value(json_or_path(v, "scene")?)
}

fn trace_error(what: impl Into<String>, subject: &str) -> OntogenError {
    OntogenError::new("perform.trace", what).subject(subject)
}

/// An intention from JSON; a field that is not part of an intention (a duration, a clip name) is `perform.trace`.
pub(crate) fn parse_intention(v: &Value) -> Result<Intention> {
    let v = json_or_path(v, "intention")?;
    serde_json::from_value::<Intention>(v).map_err(|e| {
        trace_error(format!("not an intention: {e}"), "intention")
            .hint("an intention is {id, kind, target?, manner?, preempt?, then?}; it carries no time, clip, beat or channel name")
    })
}

/// The axes of a personality from the creature's document, with `overrides` (an object of axis to value) applied.
pub(crate) fn personality_of(prep: &Prepared, overrides: Option<&Value>) -> Result<Personality> {
    let mut axes: BTreeMap<String, f32> = prep.doc.personality.iter().map(|(k, v)| (k.clone(), v.to_f32())).collect();
    if let Some(v) = overrides {
        let v = json_or_path(v, "personality")?;
        let Some(obj) = v.as_object() else {
            return Err(OntogenError::new("command.invalid_param", "`personality` must be an object of axis to value").subject("personality"));
        };
        for (k, x) in obj {
            let val = x.as_f64().filter(|f| (0.0..=1.0).contains(f));
            match (AXES.contains(&k.as_str()), val) {
                (true, Some(f)) => {
                    axes.insert(k.clone(), f as f32);
                }
                _ => {
                    return Err(OntogenError::new("command.invalid_param", format!("`personality.{k}` is not an axis with a value in 0..1"))
                        .subject("personality")
                        .hint(format!("axes: {}", AXES.join(", "))))
                }
            }
        }
    }
    let axis = |name: &str| axes.get(name).copied().unwrap_or(0.5);
    Ok(Personality {
        boldness: axis("boldness"),
        sociability: axis("sociability"),
        energy: axis("energy"),
        curiosity: axis("curiosity"),
        calm: axis("calm"),
        affection: axis("affection"),
    })
}

pub(crate) fn axes_json(a: &Personality) -> Value {
    json!({ "boldness": a.boldness, "sociability": a.sociability, "energy": a.energy, "curiosity": a.curiosity, "calm": a.calm, "affection": a.affection })
}

/// `{posture, motion, position, heading}`, every key optional.
pub(crate) fn initial_of(v: Option<&Value>) -> Result<PerformerState> {
    let mut base = json!({ "posture": "standing", "motion": "still", "position": [0.0, 0.0, 0.0], "heading": 0.0 });
    if let Some(v) = v {
        let given = json_or_path(v, "initial")?;
        let Some(obj) = given.as_object() else {
            return Err(OntogenError::new("command.invalid_param", "`initial` must be an object").subject("initial"));
        };
        for (k, x) in obj {
            base[k] = x.clone();
        }
    }
    serde_json::from_value(base).map_err(|e| {
        OntogenError::new("command.invalid_param", format!("`initial` is not a performer state: {e}"))
            .subject("initial")
            .hint("{\"posture\": \"standing|sitting|lying\", \"motion\": \"still|moving\", \"position\": [x, y, z], \"heading\": degrees}")
    })
}

pub(crate) fn condition_of(v: Option<&Value>) -> Result<Condition> {
    match v {
        None => Ok(Condition::default()),
        Some(v) => serde_json::from_value(json_or_path(v, "condition")?).map_err(|e| {
            OntogenError::new("command.invalid_param", format!("`condition` is not a condition: {e}"))
                .subject("condition")
                .hint("{\"fatigue\": 0..1, \"emotion\": {\"fear\": 0..1}}")
        }),
    }
}

fn detail_of(p: &Params) -> Detail {
    if p.str("detail") == Some("reduced") {
        Detail::Reduced
    } else {
        Detail::Full
    }
}

/// An error from an intention the performer refused as malformed is `perform.trace`; the rest pass through.
fn trace_or(e: OntogenError) -> OntogenError {
    if e.code.starts_with("intent.") {
        OntogenError::new("perform.trace", e.message).hint("an intention needs a stable id, a lower-case kind and manner values in 0..1")
    } else {
        e
    }
}

/// Seconds from an entry's `at_s` (or `t`).
fn at_of(e: &Value, list: &str, index: usize) -> Result<f32> {
    let t = e.get("at_s").or_else(|| e.get("t")).and_then(Value::as_f64);
    match t {
        Some(t) if t.is_finite() && t >= 0.0 => Ok(t as f32),
        _ => Err(trace_error(format!("`{list}[{index}]` needs a finite `at_s` of at least 0"), list)),
    }
}

fn list_of(v: Option<&Value>, name: &str) -> Result<Vec<Value>> {
    match v {
        None => Ok(Vec::new()),
        Some(v) => match json_or_path(v, name)? {
            Value::Array(a) => Ok(a),
            _ => Err(trace_error(format!("`{name}` must be a list"), name)),
        },
    }
}

// ------------------------------------------------------------------ the context of a performer call

/// What every performer call loads: the body, the repertoire with its templates, the scene and the performer's inputs.
pub(crate) struct Ctx {
    pub prep: Prepared,
    pub rep: Repertoire,
    pub store: TemplateStore,
    pub scene: Scene,
    pub personality: Personality,
    pub initial: PerformerState,
    pub condition: Condition,
    pub config: PerformerConfig,
}

impl Ctx {
    pub fn performer(&self) -> Result<Performer> {
        Performer::new(subject(&self.prep), &self.personality, &self.rep, &self.store, &self.scene, self.initial.clone(), self.config.clone())
    }
}

/// The `[performer]` parameters.
pub(crate) fn performer_params() -> Vec<ParamSpec> {
    vec![
        req("creature", Ty::Path, "The body and its personality: a creature .json file or a `mem:` handle."),
        opt("tick", Ty::U64, "Developmental tick of the creature."),
        super::art_param(),
        req("repertoire", Ty::Path, "Repertoire document."),
        opt("scene", Ty::Json, "Inline scene or the path of a `*.scene.json`; default flat ground at 0."),
        opt("initial", Ty::Json, "The performer's start state `{posture, motion, position, heading}`; default standing, still, at the origin facing +z."),
        opt("condition", Ty::Json, "`{fatigue, emotion: {name: intensity}}`; default zero."),
        def("detail", Ty::Enum(&["full", "reduced"]), "full", "The performer's level of detail."),
        opt("personality", Ty::Json, "Axes to override: an object of axis (boldness, sociability, energy, curiosity, calm, affection) to a value in 0..1."),
        def("seed", Ty::U64, "0", "The creature seed of variants."),
    ]
}

pub(crate) fn load_ctx(s: &mut Session, p: &Params, synth: SynthOptions) -> Result<Ctx> {
    let f = read_repertoire(p.need("repertoire")?)?;
    let (store, mut bad) = lenient_store(&f.rep, &f.dir);
    if let Some(d) = bad.pop() {
        return Err(OntogenError::new("repertoire.performance", d.message).subjects(d.subjects));
    }
    let prep = prepare(s, p.need("creature")?, p.u64("tick"), synth)?;
    let scene = match p.json("scene") {
        Some(v) => scene_of(v)?,
        None => Scene::default(),
    };
    let personality = personality_of(&prep, p.json("personality"))?;
    let config = PerformerConfig { seed: p.u64("seed").unwrap_or(0), detail: detail_of(p), ..PerformerConfig::default() };
    Ok(Ctx { prep, rep: f.rep, store, scene, personality, initial: initial_of(p.json("initial"))?, condition: condition_of(p.json("condition"))?, config })
}

// ------------------------------------------------------------------ perform.style

fn style_json(s: &thrum_gen_motion::Style) -> Value {
    json!({ "id": s.id, "values": s.values, "notes": s.notes })
}

fn perform_style(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let prep = prepare(s, p.need("creature")?, p.u64("tick"), analysis_options())?;
        let axes = personality_of(&prep, p.json("personality"))?;
        let cond = condition_of(p.json("condition"))?;
        let manner: BTreeMap<String, f32> = match p.json("manner") {
            None => BTreeMap::new(),
            Some(v) => serde_json::from_value(json_or_path(v, "manner")?)
                .map_err(|e| OntogenError::new("command.invalid_param", format!("`manner` is not a map of key to 0..1: {e}")).subject("manner"))?,
        };
        let neutral = style_from_personality(&Personality::default(), &Condition::default());
        let base = style_from_personality(&axes, &cond);
        let full = performer_style(&axes, &cond, &manner);
        // The contribution of one axis: the style with only that axis moved, less neutral.
        let only = |axis: &str| {
            let mut a = Personality::default();
            let v = axes_json(&axes)[axis].as_f64().unwrap_or(0.5) as f32;
            match axis {
                "boldness" => a.boldness = v,
                "sociability" => a.sociability = v,
                "energy" => a.energy = v,
                "curiosity" => a.curiosity = v,
                "calm" => a.calm = v,
                _ => a.affection = v,
            }
            style_from_personality(&a, &Condition::default())
        };
        let by_axis: Vec<(&str, thrum_gen_motion::Style)> = AXES.iter().map(|a| (*a, only(a))).collect();
        let cond_only = style_from_personality(&Personality::default(), &cond);
        let terms: Vec<Value> = RUNTIME_KEYS
            .iter()
            .map(|(key, lo, hi)| {
                let n = neutral.value(key);
                let contributions: Map<String, Value> =
                    by_axis.iter().map(|(a, st)| ((*a).to_string(), json!(st.value(key) - n))).filter(|(_, v)| v.as_f64().is_some_and(|x| x.abs() > 1e-7)).collect();
                json!({ "key": key, "neutral": n, "range": [lo, hi], "axes": contributions,
                    "condition": cond_only.value(key) - n, "manner": full.value(key) - base.value(key), "personality": base.value(key), "value": full.value(key) })
            })
            .collect();
        let neutral_style = terms.iter().all(|t| (t["value"].as_f64().unwrap_or(0.0) - t["neutral"].as_f64().unwrap_or(0.0)).abs() < 1e-6);
        let mut result = json!({ "style": style_json(&full), "axes": axes_json(&axes), "condition": cond, "manner": manner, "terms": terms,
            "neutral": neutral_style, "written": false, "out": p.str("out") });
        if let (Some(out), false) = (p.str("out"), p.flag("dry")) {
            write_text(out, &serde_json::to_string_pretty(&style_json(&full))?)?;
            result["written"] = json!(true);
        }
        Ok(tidy(result))
    })
}

// ------------------------------------------------------------------ perform.plan

fn perform_plan(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let ctx = load_ctx(s, p, analysis_options())?;
        let intention = parse_intention(p.json("intention").ok_or_else(|| trace_error("`intention` is required", "intention"))?)?;
        let mut performer = ctx.performer()?;
        performer.set_condition(ctx.condition.clone());
        let candidates = performer.explain_selection(&intention);
        let outcome = performer.intend(intention.clone()).map_err(trace_or)?;
        let chain: Vec<&str> = intention.chain().iter().skip(1).map(|l| l.id.as_str()).collect();
        let mut result = json!({ "intention": intention.id, "kind": intention.kind, "candidates": candidates, "chain": chain,
            "findings": performer.findings().iter().map(diag_json).collect::<Vec<_>>() });
        match outcome {
            Intended::Planned(plan) | Intended::Amended(plan) => {
                let bridges: Vec<&str> =
                    plan.steps.iter().filter(|st| st.role == thrum_gen_behaviour::StepRole::Bridge).map(|st| st.capability.as_str()).collect();
                result["served"] = json!(true);
                result["bridge"] = json!({ "needed": !bridges.is_empty(), "from": ctx.initial.posture, "steps": bridges });
                result["transitions"] = json!(plan.transitions);
                result["plan"] = serde_json::to_value(&plan)?;
            }
            Intended::Unserved(u) => {
                result["served"] = json!(false);
                result["unserved"] = json!({ "intention": u.intention.id, "reasons": u.reasons });
            }
            Intended::Duplicate => result["served"] = json!(false),
        }
        Ok(tidy(result))
    })
}

// ------------------------------------------------------------------ perform.run

/// One timed list of a run's inputs, read and ordered.
pub(crate) struct Script {
    pub intentions: Vec<(u64, f32, Intention)>,
    pub conditions: Vec<(u64, Condition)>,
    pub live: LiveScript,
    pub last_s: f32,
}

pub(crate) fn parse_script(p: &Params) -> Result<Script> {
    let mut last_s = 0.0f32;
    let mut intentions = Vec::new();
    for (i, e) in list_of(p.json("intentions"), "intentions")?.iter().enumerate() {
        let t = at_of(e, "intentions", i)?;
        let intention = parse_intention(e.get("intention").ok_or_else(|| trace_error(format!("`intentions[{i}]` needs an `intention`"), "intentions"))?)?;
        last_s = last_s.max(t);
        intentions.push((tick_of(t), t, intention));
    }
    intentions.sort_by_key(|e| e.0);
    let mut conditions = Vec::new();
    for (i, e) in list_of(p.json("conditions"), "conditions")?.iter().enumerate() {
        let t = at_of(e, "conditions", i)?;
        let cond: Condition = serde_json::from_value(json!({ "fatigue": e.get("fatigue").cloned().unwrap_or(json!(0.0)),
            "emotion": e.get("emotion").cloned().unwrap_or(json!({})) }))
        .map_err(|e| trace_error(format!("`conditions[{i}]`: {e}"), "conditions"))?;
        last_s = last_s.max(t);
        conditions.push((tick_of(t), cond));
    }
    conditions.sort_by_key(|e| e.0);
    let mut live = Vec::new();
    for (i, e) in list_of(p.json("targets"), "targets")?.iter().enumerate() {
        let t = at_of(e, "targets", i)?;
        let mut map: BTreeMap<String, [f32; 3]> = BTreeMap::new();
        let mut add = |name: &str, pos: &Value| -> Result<()> {
            let v: Vec<f64> = pos.as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
            if v.len() != 3 || v.iter().any(|x| !x.is_finite()) {
                return Err(OntogenError::new("perform.live_input", format!("`targets[{i}]`: `{name}` needs three finite numbers")).subject(name));
            }
            map.insert(name.to_string(), [v[0] as f32, v[1] as f32, v[2] as f32]);
            Ok(())
        };
        match (e.get("targets").and_then(Value::as_object), e.get("name").and_then(Value::as_str)) {
            (Some(obj), _) => {
                for (k, v) in obj {
                    add(k, v)?;
                }
            }
            (None, Some(name)) => add(name, e.get("position").unwrap_or(&Value::Null))?,
            _ => return Err(trace_error(format!("`targets[{i}]` needs `targets: {{name: [x, y, z]}}`"), "targets")),
        }
        last_s = last_s.max(t);
        live.push((tick_of(t), map));
    }
    Ok(Script { intentions, conditions, live: LiveScript::new(live), last_s })
}

/// The performer's own numbers as the result of a run reports them.
pub(crate) fn run_json(rec: &Recorder, performer: &Performer, limit: usize, root_every: f32) -> Value {
    let events: Vec<Value> = rec.events.iter().map(event_json).collect();
    let total = events.len();
    let stats = performer.cache_stats();
    let final_root = rec.samples.last().map(|s| s.root());
    json!({
        "events": events.into_iter().take(limit).collect::<Vec<_>>(),
        "events_total": total,
        "intentions": rec.intentions.iter().map(|(t, i)| json!({ "at_s": t, "intention": i })).collect::<Vec<_>>(),
        "plans": rec.plans,
        "state_log": rec.state_log,
        "root": { "path_length_m": rec.path_length(), "final": final_root, "heading_deg": rec.samples.last().map(|s| super::motion_render::heading_deg(&s.frame.root)),
            "samples": root_samples(rec, root_every) },
        "served_by": rec.served_by,
        "findings": performer.findings().iter().map(diag_json).collect::<Vec<_>>(),
        "diagnostics": mechanics_json(rec),
        "frames": rec.ticks,
        "frame_digest": digest_hex(rec.digest),
        "duration_s": secs(rec.ticks),
        "cache": { "hits": stats.hits, "misses": stats.misses, "evictions": stats.evictions, "entries": stats.entries, "bytes": stats.bytes },
        "truncated": total.saturating_sub(limit),
    })
}

/// The `[images]` parameters of the commands that draw.
pub(crate) fn image_params() -> Vec<ParamSpec> {
    vec![
        def("images", Ty::Bool, "true", "`false` writes the data files only and needs no GPU."),
        opt("out_dir", Ty::Path, "Directory for the data files and images; created if missing."),
        def("sheet", Ty::Bool, "true", "Write `sheet.png`: the creature at the moments that matter (needs a GPU)."),
        def("map", Ty::Bool, "true", "Write `map.png`: the root's path from above with the targets and footfalls."),
        def("trails", Ty::Bool, "true", "Write `trails.png`: landmark trails, their height and the root's speed."),
        def("view", Ty::Str, "follow:three-quarter", "Sheet camera: a preset (`front`, `side`, `rear`, `three-quarter`, `rear-three-quarter`, `top`) fitted over the whole run, or `follow:<preset>`, which moves with the root."),
        opt("sheet_times", Ty::Numbers, "Seconds of the sheet's tiles; default the intention starts and capability changes, thinned to `sheet_count`."),
        def("sheet_count", Ty::U64, "8", "Tiles of the sheet, 1..24."),
        def("columns", Ty::U64, "4", "Columns of the sheet."),
        def("size", Ty::U64, "256", "Tile edge in pixels, 64..1024."),
        opt("landmarks", Ty::List, "Landmarks traced in the trails; default `head`."),
        def("lighting", Ty::Enum(&["studio", "soft", "dramatic", "flat", "turnaround"]), "turnaround", "Lighting preset."),
        def("clay", Ty::Bool, "false", "Plain grey clay."),
        def("fur", Ty::Bool, "false", "Render-time fur."),
        def("quality", Ty::Enum(QUALITIES), "low", "Mesh quality of the drawn creature."),
        def("texture_size", Ty::U64, "64", "Baked texture size (16..4096)."),
        opt("apng", Ty::Path, "An animated PNG of the run, at `apng_fps`."),
        def("apng_fps", Ty::U64, "15", "Frames per second of the animation and the sequence."),
        opt("sequence", Ty::Path, "A directory for numbered PNG frames."),
    ]
}

/// The drawing options of a call, and the synthesis options the creature needs for them.
pub(crate) fn draw_opts(p: &Params, title: Vec<String>, landmarks_default: &[&str]) -> Result<DrawOpts> {
    let lighting: LightingPreset = serde_json::from_value(json!(p.str("lighting").unwrap_or("turnaround")))
        .map_err(|_| OntogenError::new("command.invalid_param", "unknown lighting preset").subject("lighting"))?;
    let landmarks = p.list("landmarks").filter(|l| !l.is_empty()).unwrap_or_else(|| landmarks_default.iter().map(|s| (*s).to_string()).collect());
    Ok(DrawOpts {
        size: p.ranged("size", 64, 1024)?.unwrap_or(256) as u32,
        columns: p.ranged("columns", 1, 8)?.unwrap_or(4) as u32,
        view: view_of(p.str("view").unwrap_or("follow:three-quarter"))?,
        lighting,
        clay: p.flag("clay"),
        fur: p.flag("fur"),
        sheet_times: p.numbers("sheet_times"),
        sheet_count: p.ranged("sheet_count", 1, 24)?.unwrap_or(8) as usize,
        landmarks,
        sheet: p.bool_or("sheet", true),
        map: p.bool_or("map", true),
        trails: p.bool_or("trails", true),
        apng: p.str("apng").map(|a| (a.to_string(), p.u64("apng_fps").unwrap_or(15).clamp(1, 60) as u32)),
        sequence: p.str("sequence").map(str::to_string),
        title,
    })
}

/// Landmarks that are not the body's: `observe.subject`.
pub(crate) fn check_landmarks(prep: &Prepared, names: &[String]) -> Result<()> {
    for n in names {
        if !prep.articulation.landmarks.contains_key(n) {
            return Err(OntogenError::new("observe.subject", format!("this body has no landmark `{n}`"))
                .subject(n.as_str())
                .hint(format!("landmarks: {}", prep.articulation.landmarks.keys().cloned().collect::<Vec<_>>().join(", "))));
        }
    }
    Ok(())
}

fn perform_run(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let out_dir = p.str("out_dir").map(PathBuf::from);
        let draw = p.bool_or("images", true) && out_dir.is_some();
        let synth = if draw { SynthOptions::new(quality(p), texture_size(p)?) } else { analysis_options() };
        let mut ctx = load_ctx(s, p, synth)?;
        let mut script = parse_script(p)?;
        if let Some(d) = p.json("default_intention") {
            ctx.config.default_intention = Some(parse_intention(d)?);
        }
        let max_seconds = p.f32("max_seconds").unwrap_or(120.0);
        let duration = match p.f32("duration") {
            Some(d) if d.is_finite() && d > 0.0 => d,
            Some(d) => return Err(OntogenError::new("command.invalid_param", format!("`duration` is {d}")).subject("duration")),
            None if script.intentions.is_empty() => {
                return Err(trace_error("no inputs: give `intentions` or a `duration`", "intentions")
                    .hint("[{\"at_s\": 0, \"intention\": {\"id\": \"m1\", \"kind\": \"idle\"}}]"))
            }
            None => script.last_s + 8.0,
        }
        .min(max_seconds);
        let landmarks = p.list("landmarks").filter(|l| !l.is_empty()).unwrap_or_else(|| vec!["head".to_string()]);
        check_landmarks(&ctx.prep, &landmarks)?;
        let mut traced = landmarks.clone();
        if !traced.iter().any(|n| n == "head") && ctx.prep.articulation.landmarks.contains_key("head") {
            traced.push("head".to_string());
        }
        let mut performer = ctx.performer()?;
        performer.set_condition(ctx.condition.clone());
        let mut rec = Recorder::new(ctx.prep.articulation.reference_length);
        let spec = LoopSpec {
            ticks: tick_of(duration),
            frames_fps: p.f32("frames_fps").unwrap_or(30.0),
            state_every: p.f32("state_every").unwrap_or(0.1),
            landmarks: traced,
            scene: ctx.scene.clone(),
        };
        let (mut next_i, mut next_c) = (0usize, 0usize);
        let (intentions, conditions) = (script.intentions.clone(), script.conditions.clone());
        run_loop(&mut performer, &ctx.prep, &spec, &mut script.live, &mut rec, &mut |k, perf, rec| {
            while next_c < conditions.len() && conditions[next_c].0 <= k {
                perf.set_condition(conditions[next_c].1.clone());
                next_c += 1;
            }
            while next_i < intentions.len() && intentions[next_i].0 <= k {
                let (_, t, intention) = &intentions[next_i];
                let outcome = perf.intend(intention.clone()).map_err(trace_or)?;
                rec.note_intention(*t, intention, &outcome);
                next_i += 1;
            }
            Ok(())
        })?;
        let limit = p.u64("limit").map_or(200, |l| l as usize);
        let mut result = run_json(&rec, &performer, limit, p.f32("root_every").unwrap_or(1.0).max(0.034));
        result["creature"] = json!(p.str("creature"));
        result["personality"] = axes_json(&ctx.personality);
        let mut files = Vec::new();
        if let Some(dir) = &out_dir {
            let put = |name: &str, v: &Value| -> Result<Value> {
                let path = dir.join(name);
                write_text(&path.display().to_string(), &serde_json::to_string_pretty(v)?)?;
                Ok(json!({ "path": path.display().to_string(), "kind": "json" }))
            };
            files.push(put("intentions.json", &result["intentions"])?);
            files.push(put("events.json", &json!(rec.events.iter().map(event_json).collect::<Vec<_>>()))?);
            files.push(put("plans.json", &result["plans"])?);
            files.push(put("state_log.json", &result["state_log"])?);
            files.push(put("diagnostics.json", &result["diagnostics"])?);
            if draw {
                let title = vec![
                    format!("perform.run  {}  repertoire {}", ctx.prep.doc.creature_id, ctx.rep.id),
                    format!("{:.1}s  digest {}", secs(rec.ticks), digest_hex(rec.digest)),
                ];
                let o = draw_opts(p, title, &["head"])?;
                files.extend(super::perform_draw::draw_run(s, &ctx.prep, &ctx.scene, &rec, &o, dir, "perform.run", &digest_hex(rec.digest))?);
            }
        }
        result["files"] = json!(files);
        Ok(tidy(result))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut style = vec![req("creature", Ty::Path, "The body whose personality is used.")];
    style.push(opt("tick", Ty::U64, "Developmental tick of the creature."));
    style.push(super::art_param());
    style.push(opt("personality", Ty::Json, "Axes to override: an object of axis to a value in 0..1."));
    style.push(opt("condition", Ty::Json, "`{fatigue, emotion: {name: intensity}}`; default zero."));
    style.push(opt("manner", Ty::Json, "An intention's manner to apply on top (`urgency`, `caution`, `enthusiasm`)."));
    style.push(def("dry", Ty::Bool, "false", "Do everything except write `out`."));
    style.push(opt("out", Ty::Path, "Write the style document here."));
    let mut plan = performer_params();
    plan.push(req("intention", Ty::Json, "One intention `{id, kind, target?, manner?, preempt?, then?}`, or the path of a JSON file."));
    let mut run = performer_params();
    run.push(opt("intentions", Ty::Json, "Timed intentions `[{at_s, intention}]`."));
    run.push(opt(
        "targets",
        Ty::Json,
        "Timed live target positions `[{at_s, targets: {name: [x, y, z]}}]`; a name absent from later entries keeps its last position.",
    ));
    run.push(opt("conditions", Ty::Json, "Timed condition changes `[{at_s, fatigue, emotion}]`."));
    run.push(opt("default_intention", Ty::Json, "The intention issued when the body slot has nothing to do (normally `idle`); with none the last pose holds."));
    run.push(opt("duration", Ty::F64, "Seconds to run; default 8 s after the last timed input."));
    run.push(def("max_seconds", Ty::F64, "120", "Stop here whatever `duration` says."));
    run.push(def("state_every", Ty::F64, "0.1", "Seconds between rows of `state_log`."));
    run.push(def("root_every", Ty::F64, "1", "Seconds between the root samples of the result (at least one stored frame)."));
    run.push(def("frames_fps", Ty::F64, "30", "Rate of the stored frames the images and the samples use."));
    run.push(opt("limit", Ty::U64, "Most events returned (default 200); the rest is counted in `truncated`."));
    run.extend(image_params());
    vec![
        CommandSpec::new(
            "perform.style",
            "The run-time style a creature's personality gives, with the contribution of each axis, the condition and the manner to each key.",
            style,
            "`style` {id, values, notes}, `axes`, `terms` [{key, neutral, axes, condition, manner, value}], `neutral`, `written`.",
            perform_style,
        )
        .stateful(),
        CommandSpec::new(
            "perform.plan",
            "What the performer would do for one intention, without running it: the capability instances with bound parameters, bridges and transitions, or why nothing serves it.",
            plan,
            "`served`; served: `plan`, `transitions`, `bridge`, `candidates`, `chain`; not served: `unserved` {intention, reasons}.",
            perform_plan,
        ),
        CommandSpec::new(
            "perform.run",
            "Run timed intentions and live target positions through the performer: events, plans, state, frame digest and, with `out_dir`, a sheet, a map and trails.",
            run,
            "`events`, `plans`, `state_log`, `root`, `served_by`, `findings`, `diagnostics`, `frames`, `frame_digest`, `cache`, `files`.",
            perform_run,
        )
        .gpu(),
    ]
}

// ------------------------------------------------------------------ the demonstration scene

/// The demonstration scene and the script of its one object: a scene given or flat ground with the
/// object at `[3, 0, 0]`, which moves 0.5 m toward the origin at `moves_at_s`.
pub(crate) fn load_script_scene(p: &Params) -> Result<(Scene, super::perform_wire::ObjectScript)> {
    let name = p.str("object").unwrap_or("crate").to_string();
    let scene = match p.json("scene") {
        Some(v) => scene_of(v)?,
        None => Scene {
            targets: vec![thrum_gen_motion::Target { id: name.clone(), position: [3.0, 0.0, 0.0], radius: 0.2, kind: "object".into(), track: None }],
            ..Scene::default()
        },
    };
    let Some(target) = scene.targets.iter().find(|t| t.id == name) else {
        return Err(OntogenError::new("perform.target_unknown", format!("the scene has no target `{name}`"))
            .subject(name.as_str())
            .hint(format!("targets: {}", scene.targets.iter().map(|t| t.id.as_str()).collect::<Vec<_>>().join(", "))));
    };
    let start = target.position;
    let flat = (start[0].powi(2) + start[2].powi(2)).sqrt().max(1e-3);
    let step = 0.5f32.min(flat);
    let moved_to = [start[0] - start[0] / flat * step, start[1], start[2] - start[2] / flat * step];
    let radius = target.radius;
    Ok((scene, super::perform_wire::ObjectScript { name, start, moved_to, radius, script: thrum_gen_mind_demo::SceneScript::Moves }))
}
