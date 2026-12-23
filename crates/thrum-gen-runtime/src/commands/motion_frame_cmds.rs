//! `motion.frame`: the creature at one time as numbers and as an image, and a numbered frame
//! sequence with an animated PNG (docs/motion-api.md section 6.1). The shared call setup for the
//! image commands is here too; `motion.sheet` and `motion.onion` are in `motion_sheet_cmds`.

use super::deform_cmds;
use super::handlers::{quality, texture_size, QUALITIES};
use super::motion_render::{
    beat_color, border, bounds_over, control_state, draw_landmarks, draw_targets, encode_apng, evidence_id, fit_times, heading_deg, key_triangle,
    manifest_entry, matrix_of, merge_evidence, parse_views, render_frame, save_image, scene_geometry, tile_label, time_lines, transform_point, Fit, Framing,
    Grid, Look, SceneGeom, Shot, ViewSpec,
};
use super::motion_support::{
    compile_cached, creature_params, header, layers_param, load_selected, parse_select, performance_params, short, tidy, Compiled, Selected, TimeCtx,
};
use super::pose_support::{analysis_options, nearest, prepare, DeformDraw, Prepared};
use super::{def, opt, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::session::{write_atomic, Session};
use crate::synth::SynthOptions;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use thrum_gen_core::{OntogenError, Result, TextureImage};
use thrum_gen_perform::{sample, sample_channels, Frame, GoalKind};
use thrum_gen_render::{LightingPreset, Overlays, RenderPassKind};
use thrum_gen_rig::landmark_positions;

/// Most frames of a sequence.
const MAX_SEQUENCE: usize = 1200;

// ------------------------------------------------------------------ parameters

/// `[image]` and `[surface]` for commands that draw.
pub(super) fn image_params(size: &'static str) -> Vec<ParamSpec> {
    vec![
        def("images", Ty::Bool, "true", "`false` returns the numbers and writes nothing (no GPU needed)."),
        opt("out", Ty::Path, "PNG to write (one image)."),
        opt("out_dir", Ty::Path, "Directory for commands that write several images; created if missing; receives `evidence.json`."),
        def("size", Ty::U64, size, "Tile or image edge in pixels, 64..2048."),
        def("max_px", Ty::U64, "2048", "Largest long side of a composed image, 256..8192."),
        def("labels", Ty::Bool, "true", "Draw time, beat and key labels inside each tile."),
        def("legend", Ty::Bool, "true", "Draw the legend strip."),
        def("lighting", Ty::Enum(&["studio", "soft", "dramatic", "flat", "turnaround"]), "turnaround", "Lighting preset; turnaround keeps tiles comparable."),
        def("clay", Ty::Bool, "false", "Plain grey clay."),
        def("fur", Ty::Bool, "false", "Render-time fur; off so tiles are comparable and silhouettes read."),
        opt("overlays", Ty::List, "Overlays: `contacts` and `skeleton` (drawn by the renderer), `landmarks` (dots at the landmarks), `keys`. Scene targets are always drawn."),
        def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
        def("texture_size", Ty::U64, "256", "Baked texture size (16..4096)."),
        super::render_cmds::levels_param(),
        opt("deform", Ty::Path, "Deform document: its correctives and helper bones are applied to every surface (its active branch head)."),
        opt("focus", Ty::Str, "A landmark, control or group (`head`, `@ears`, `face`): every tile frames that region's bounds over the interval, with a margin, so eyes, lids and ears can be checked."),
        def("heading", Ty::Enum(&["creature", "world"]), "creature", "`creature` turns the preset views by the performance's start heading; `world` keeps the renderer's presets."),
    ]
}

/// The whole parameter list of an image command: performance, creature, layers and images.
pub(super) fn call_params(size: &'static str) -> Vec<ParamSpec> {
    let mut v = performance_params();
    v.extend(creature_params(true));
    v.push(layers_param());
    v.extend(image_params(size));
    v
}

/// What an image call has loaded: the performance, the creature and the compiled pair.
pub(super) struct Loaded {
    pub path: String,
    pub sel: Selected,
    pub prep: Prepared,
    pub compiled: Compiled,
}

/// True when the call asks for images: `images` is not false and a place to write is given.
pub(super) fn wants_images(p: &Params) -> bool {
    p.bool_or("images", true) && (p.has("out") || p.has("out_dir") || p.has("sequence"))
}

/// The error of an image command given neither `out` nor `out_dir` nor `images: false`.
pub(super) fn need_output(p: &Params) -> Result<()> {
    if p.bool_or("images", true) && !(p.has("out") || p.has("out_dir") || p.has("sequence")) {
        return Err(OntogenError::new("command.missing_param", "`out` or `out_dir` is required unless `images` is false")
            .subjects(["out", "out_dir"])
            .hint("pass `out` with a PNG path or `out_dir` with a directory, or `images: false` for the numbers only"));
    }
    Ok(())
}

/// Load the performance and the creature and compile them. The creature is synthesized at the
/// requested mesh quality only when something is drawn.
pub(super) fn load(s: &mut Session, p: &Params, draw: bool) -> Result<Loaded> {
    let path = p.need("performance")?.to_string();
    let sel = load_selected(p)?;
    let creature = p.need("creature")?;
    let opts = if draw { SynthOptions::new(quality(p), texture_size(p)?).with_levels(super::render_cmds::levels_of(p)) } else { analysis_options() };
    let prep = prepare(s, creature, p.u64("tick"), opts)?;
    let select = parse_select(p.json("layers"), &sel.perf)?;
    let compiled = compile_cached(s, &prep, &sel.perf, &select)?;
    Ok(Loaded { path, sel, prep, compiled })
}

/// The landmarks of a `focus`: a landmark, a control, or a group (`@ears`, `face`, `head`).
pub(super) fn focus_landmarks(art: &thrum_gen_rig::Articulation, focus: &str) -> Result<Vec<String>> {
    for sel in [focus.to_string(), format!("@{focus}"), format!("{focus}.tip")] {
        if let Ok(v) = thrum_gen_observe::resolve_landmarks(art, std::slice::from_ref(&sel)) {
            if !v.is_empty() {
                return Ok(v);
            }
        }
    }
    let mut names: Vec<String> = art.landmarks.keys().cloned().collect();
    names.extend(art.groups.keys().cloned());
    Err(OntogenError::new("observe.subject", format!("`{focus}` is no landmark, control or group of this body"))
        .subject("focus")
        .hint(format!("nearest: {}", nearest(names, focus, 6).join(", "))))
}

/// The overlays a call asks for.
pub(super) struct Over {
    pub render: Overlays,
    pub landmarks: bool,
    pub names: Vec<String>,
}

pub(super) fn parse_overlays(list: &[String]) -> Result<Over> {
    let mut o = Over { render: Overlays::default(), landmarks: false, names: Vec::new() };
    for n in list {
        match n.as_str() {
            "contacts" => o.render.contacts = true,
            "skeleton" => o.render.skeleton = true,
            "landmarks" => o.landmarks = true,
            "keys" => {}
            other => {
                return Err(OntogenError::new("observe.overlay", format!("overlay `{other}` is not available"))
                    .subject(other)
                    .hint("available: contacts, skeleton, landmarks, keys (trails, gaze and line_of_action are not drawn in this build)"))
            }
        }
        o.names.push(n.clone());
    }
    Ok(o)
}

pub(super) fn parse_pass(name: &str) -> Result<RenderPassKind> {
    RenderPassKind::parse(name).ok_or_else(|| {
        OntogenError::new("observe.pass", format!("unknown pass `{name}`")).subject(name).hint(format!("passes: {}", super::render_cmds::PASSES.join(", ")))
    })
}

pub(super) fn look_of(p: &Params, pass: RenderPassKind, over: &Over) -> Result<Look> {
    let lighting: LightingPreset = serde_json::from_value(json!(p.str("lighting").unwrap_or("turnaround")))
        .map_err(|_| OntogenError::new("command.invalid_param", "unknown lighting preset").subject("lighting"))?;
    Ok(Look::new(pass, lighting, p.flag("clay"), p.flag("fur"), over.render))
}

/// The deform document of a call at its active branch head: the spec, its hash and the deformer.
pub(super) struct Deforming {
    pub hash: String,
    pub deformer: crate::session::SharedDeformer,
}

pub(super) fn deforming(s: &mut Session, p: &Params, l: &Loaded) -> Result<Option<Deforming>> {
    let Some(path) = p.str("deform") else {
        return Ok(None);
    };
    let doc = deform_cmds::read_doc(path)?;
    let spec = thrum_gen_deform::resolve(&doc.base, &doc.log, &doc.log.active)?;
    let hash = thrum_gen_deform::spec_hash(&spec)?;
    let deformer = s.deformer(&l.prep.art, &l.prep.articulation, &spec)?;
    Ok(Some(Deforming { hash, deformer }))
}

/// The views of a call, default `default`.
pub(super) fn views_of(p: &Params, perf: &thrum_gen_motion::Performance, default_shot: &str, default_plain: &str) -> Result<Vec<ViewSpec>> {
    let names = p.list("views").filter(|v| !v.is_empty()).unwrap_or_else(|| {
        let names = if perf.intent.camera.is_some() { default_shot } else { default_plain };
        names.split(',').map(str::to_string).collect()
    });
    parse_views(&names)
}

/// The heading presets are turned by.
pub(super) fn heading_of(p: &Params, perf: &thrum_gen_motion::Performance) -> f32 {
    if p.str("heading") == Some("world") {
        0.0
    } else {
        perf.start.heading_deg
    }
}

/// The directory a command's images are written to, and the evidence file's home.
pub(super) fn out_dir_of(p: &Params) -> Option<PathBuf> {
    p.str("out_dir")
        .map(PathBuf::from)
        .or_else(|| p.str("out").and_then(|o| Path::new(o).parent().map(Path::to_path_buf)).filter(|d| !d.as_os_str().is_empty()))
}

/// Everything one tile needs besides its time: the context a command builds once.
pub(super) struct Stage<'a> {
    pub l: &'a Loaded,
    pub ctx: &'a TimeCtx<'a>,
    pub scene: Option<SceneGeom>,
    pub framing: Framing,
    pub heading: f32,
}

impl<'a> Stage<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        s: &mut Session,
        p: &Params,
        l: &'a Loaded,
        ctx: &'a TimeCtx<'a>,
        fit: Fit,
        interval: (f32, f32),
        times: &[f32],
        draw: bool,
    ) -> Result<Stage<'a>> {
        let perf = &l.sel.perf;
        let mut framing = Framing::new(&l.prep, &l.compiled.compiled, &perf.scene, fit, ctx.duration(), interval, times);
        if let Some(f) = p.str("focus") {
            let names = focus_landmarks(&l.prep.articulation, f)?;
            framing = framing.with_focus(&l.prep, &l.compiled.compiled, names, ctx.duration(), interval, times);
        }
        let scene = if draw {
            let all = bounds_over(&l.prep, &l.compiled.compiled, &perf.scene, &fit_times(0.0, ctx.duration(), times)).0;
            scene_geometry(s, &perf.scene, all, l.prep.articulation.reference_length)?
        } else {
            None
        };
        Ok(Stage { l, ctx, scene, framing, heading: heading_of(p, perf) })
    }

    /// The camera and bounds of `view` for the frame at `t`.
    pub fn shot(&self, view: &ViewSpec, frame: &Frame, size: u32) -> Shot {
        let (bounds, camera) = self.framing.tile(&self.l.prep, &self.l.sel.perf.scene, view, frame, &self.l.sel.perf, 1.0, self.heading);
        Shot { camera, bounds, width: size, height: size }
    }

    /// One drawn and labelled tile: the creature at `t` in `view`, with the targets, the optional
    /// landmark dots and the time label, the beat border and the pose-key triangle.
    #[allow(clippy::too_many_arguments)]
    pub fn tile(
        &self,
        s: &mut Session,
        p: &Params,
        deforming: Option<&Deforming>,
        t: f32,
        frame: &Frame,
        view: &ViewSpec,
        look: &Look,
        over: &Over,
        size: u32,
        labels: bool,
    ) -> Result<TextureImage> {
        let shot = self.shot(view, frame, size);
        let state = control_state(&self.l.compiled.compiled, frame);
        let guard = match deforming {
            Some(d) => Some(deform_cmds::lock(&d.deformer)?),
            None => None,
        };
        let draw = guard.as_ref().zip(deforming).map(|(g, d)| DeformDraw::runtime(g, &d.hash, &state));
        let mut img = render_frame(s, &self.l.prep, &self.l.compiled.compiled, self.scene.as_ref(), frame, &state, look, &shot, draw.as_ref())?;
        drop(guard);
        if !self.l.sel.perf.scene.targets.is_empty() {
            draw_targets(&mut img, &shot.camera, shot.bounds, &self.l.sel.perf.scene, self.ctx, t);
        }
        if over.landmarks {
            let model = matrix_of(&frame.root);
            let pts: Vec<[f32; 3]> = landmark_positions(&self.l.prep.articulation, &self.l.prep.art.geometry.rig, &frame.pose)
                .values()
                .map(|q| transform_point(&model, *q))
                .collect();
            draw_landmarks(&mut img, &shot.camera, shot.bounds, &pts);
        }
        let _ = p;
        if labels {
            let info = self.ctx.info(t);
            let scale = (size / 220).clamp(1, 3);
            tile_label(&mut img, &time_lines(&info), scale);
            let beat = self.l.sel.perf.timing.beats.iter().position(|b| Some(b.id.as_str()) == info["beat"].as_str()).unwrap_or(0);
            border(&mut img, beat_color(beat), 2);
            if info["key"].is_string() {
                key_triangle(&mut img, 6 * i64::from(scale) + 4);
            }
        }
        Ok(img)
    }
}

// ------------------------------------------------------------------ the frame as data

fn landmark_names(prep: &Prepared, asked: &[String]) -> Result<Vec<String>> {
    let art = &prep.articulation;
    let mut out: Vec<String> = Vec::new();
    for n in asked {
        match n.as_str() {
            "@default" => {
                for k in ["head", "body", "com"] {
                    if art.landmarks.contains_key(k) {
                        out.push(k.to_string());
                    }
                }
                out.extend(art.supports.iter().map(|s| s.effector.clone()));
            }
            "@supports" => out.extend(art.supports.iter().map(|s| s.effector.clone())),
            "@all" => out.extend(art.landmarks.keys().cloned()),
            name if art.landmarks.contains_key(name) => out.push(name.to_string()),
            name => {
                return Err(OntogenError::new("observe.subject", format!("this body has no landmark `{name}`"))
                    .subject(name)
                    .hint(format!("nearest: {}; groups: @default, @supports, @all", nearest(art.landmarks.keys().cloned(), name, 5).join(", "))))
            }
        }
    }
    out.dedup();
    Ok(out)
}

/// The frame's numbers: root, landmarks, channels, contacts, notes and (asked for) goals and bones.
pub(super) fn frame_data(l: &Loaded, ctx: &TimeCtx, t: f32, p: &Params) -> Result<Map<String, Value>> {
    let c = &l.compiled.compiled;
    let frame = sample(c, t);
    let model = matrix_of(&frame.root);
    let rig = &l.prep.art.geometry.rig;
    let art = &l.prep.articulation;
    let mut out = Map::new();
    let mut time = ctx.info(t);
    let fps = f64::from(ctx.fps());
    let n = (f64::from(t) * fps).round();
    time["prev_t"] = json!(((n - 1.0) / fps).max(0.0));
    time["next_t"] = json!((n + 1.0) / fps);
    let keys = ctx.keys();
    let key_json = |k: &super::motion_support::KeyTime| json!({ "id": k.id, "role": k.role, "dt": k.t - t });
    time["keys"] = json!({ "before": keys.iter().rev().find(|k| k.t <= t + 1e-5).map(key_json), "after": keys.iter().find(|k| k.t > t + 1e-5).map(key_json) });
    out.insert("time".into(), time);
    out.insert("root".into(), json!({ "position": frame.root.translation, "heading_deg": heading_deg(&frame.root) }));
    let model_lm = landmark_positions(art, rig, &frame.pose);
    let asked = p.list("landmarks").filter(|v| !v.is_empty()).unwrap_or_else(|| vec!["@default".to_string()]);
    let mut lm = Map::new();
    for name in landmark_names(&l.prep, &asked)? {
        if let Some(q) = model_lm.get(&name) {
            lm.insert(name, json!({ "world": transform_point(&model, *q), "root": q }));
        }
    }
    out.insert("landmarks".into(), Value::Object(lm));
    if p.bool_or("controls", true) {
        out.insert("channels".into(), json!(c.channels_named(&frame.channels)));
    }
    out.insert("morphs".into(), json!(frame.pose.morphs));
    out.insert(
        "contacts".into(),
        json!(frame
            .contacts
            .iter()
            .map(|k| json!({ "effector": c.effector_name(k.effector), "state": k.state, "error": k.error, "slip": k.slip, "clearance": k.clearance }))
            .collect::<Vec<_>>()),
    );
    out.insert(
        "notes".into(),
        json!(frame
            .notes
            .iter()
            .map(|n| json!({ "code": n.code.as_str(), "origin": n.origin.map(|o| c.origin(o).element.clone()), "bone": n.bone.map(|b| c.bone_name(b).to_string()),
                "effector": n.effector.map(|e| c.effector_name(e).to_string()), "wanted": n.wanted, "got": n.got }))
            .collect::<Vec<_>>()),
    );
    if p.flag("bones") {
        out.insert(
            "bones".into(),
            json!(rig
                .bones
                .iter()
                .zip(&frame.pose.locals)
                .map(|(b, t)| json!({ "bone": b.id, "translation": t.translation, "rotation": t.rotation, "scale": t.scale }))
                .collect::<Vec<_>>()),
        );
    }
    if p.flag("goals") {
        let cf = sample_channels(c, t);
        let goal_kind = |k: GoalKind| serde_json::to_value(k).unwrap_or(Value::Null);
        out.insert(
            "goals".into(),
            json!(cf
                .goals
                .iter()
                .map(|g| {
                    let o = c.origin(g.origin);
                    let subject = match &g.subject {
                        thrum_gen_perform::GoalSubject::Effector { id } => json!({ "effector": c.effector_name(*id) }),
                        thrum_gen_perform::GoalSubject::Landmark { id } => json!({ "landmark": c.landmark_name(*id) }),
                        thrum_gen_perform::GoalSubject::Control { id } => json!({ "control": c.control_name(*id) }),
                        thrum_gen_perform::GoalSubject::Bones { bones } => json!({ "bones": bones.iter().map(|b| c.bone_name(*b)).collect::<Vec<_>>() }),
                    };
                    let error = match &g.subject {
                        thrum_gen_perform::GoalSubject::Effector { id } => model_lm.get(c.effector_name(*id)).map(|q| {
                            let w = transform_point(&model, *q);
                            ((w[0] - g.target[0]).powi(2) + (w[1] - g.target[1]).powi(2) + (w[2] - g.target[2]).powi(2)).sqrt()
                        }),
                        _ => None,
                    };
                    json!({ "origin": o.element, "phase": g.phase, "kind": goal_kind(g.kind), "subject": subject, "target": g.target, "weight": g.weight,
                        "priority": g.priority, "tolerance": g.tolerance, "error": error, "unit": "m" })
                })
                .collect::<Vec<_>>()),
        );
    }
    out.insert("frame_hash".into(), json!(short(&thrum_gen_core::hash_bytes(format!("{:?}", frame).as_bytes()).0)));
    Ok(out)
}

// ------------------------------------------------------------------ motion.frame

fn sequence_spec(p: &Params, ctx: &TimeCtx) -> Result<Option<(f32, f32, u32)>> {
    let Some(v) = p.json("sequence") else {
        return Ok(None);
    };
    let o = v
        .as_object()
        .ok_or_else(|| OntogenError::new("command.invalid_param", "`sequence` must be an object `{from, to, fps, apng, frames_dir}`").subject("sequence"))?;
    let time = |k: &str, default: f32| -> Result<f32> { o.get(k).map_or(Ok(default), |x| ctx.at_value(x)) };
    let (from, to) = (time("from", 0.0)?, time("to", ctx.duration())?);
    let fps = o.get("fps").and_then(Value::as_f64).unwrap_or_else(|| f64::from(ctx.fps())).round().clamp(1.0, 240.0) as u32;
    if to < from {
        return Err(OntogenError::new("observe.time_range", "the sequence ends before it starts").subject("sequence"));
    }
    Ok(Some((from, to, fps)))
}

fn motion_frame(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        need_output(p)?;
        let draw = wants_images(p);
        if draw {
            s.renderer()?;
        }
        let l = load(s, p, draw)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let sequence = sequence_spec(p, &ctx)?;
        let at = match (p.str("at"), sequence) {
            (Some(a), _) => ctx.at(a)?,
            (None, Some((from, _, _))) => from,
            (None, None) => return Err(OntogenError::new("command.missing_param", "give `at` or `sequence`").subjects(["at", "sequence"])),
        };
        let mut result = header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), true);
        for (k, v) in frame_data(&l, &ctx, at, p)? {
            result.insert(k, v);
        }
        let mut files: Vec<Value> = Vec::new();
        let mut manifest: Vec<Value> = Vec::new();
        if draw {
            let over = parse_overlays(&p.list("overlays").unwrap_or_default())?;
            let look = look_of(p, parse_pass(p.str("pass").unwrap_or("beauty"))?, &over)?;
            let views = views_of(p, &l.sel.perf, "shot", "three-quarter,side")?;
            let size = p.ranged("size", 64, 2048)?.unwrap_or(512) as u32;
            let fit = Fit::parse(p.str("fit").unwrap_or("performance"))?;
            let deform = deforming(s, p, &l)?;
            let dir = out_dir_of(p);
            if p.has("at") || sequence.is_none() {
                let interval = (0.0, ctx.duration());
                let stage = Stage::new(s, p, &l, &ctx, fit, interval, &[at], true)?;
                let frame = sample(&l.compiled.compiled, at);
                let tiles: Vec<Option<TextureImage>> = views
                    .iter()
                    .map(|v| stage.tile(s, p, deform.as_ref(), at, &frame, v, &look, &over, size, p.bool_or("labels", true)).map(Some))
                    .collect::<Result<_>>()?;
                let grid = Grid {
                    tile: size,
                    columns: views.len() as u32,
                    rows: 1,
                    row_heads: Vec::new(),
                    col_heads: views.iter().map(|v| v.name.clone()).collect(),
                    title: vec![format!("{} {} t={:.3}s", l.sel.perf.name, &l.sel.head.as_str()[..l.sel.head.as_str().len().min(12)], at)],
                    legend: Vec::new(),
                };
                let sheet = grid.compose(&tiles);
                let path = match p.str("out") {
                    Some(o) => PathBuf::from(o),
                    None => dir.clone().unwrap_or_default().join("motion-frame.png"),
                };
                let hash = save_image(&sheet, &path)?;
                let id = evidence_id(
                    "motion.frame",
                    &json!({ "at": at, "views": views.iter().map(|v| &v.name).collect::<Vec<_>>(), "size": size, "fit": fit.name(), "overlays": over.names }),
                    &l.compiled.key,
                    p.str("pass").unwrap_or("beauty"),
                );
                let entry = manifest_entry(
                    &id,
                    &path.display().to_string(),
                    &hash,
                    json!({ "views": views.iter().map(|v| &v.name).collect::<Vec<_>>(), "fit": fit.name(), "heading": p.str("heading").unwrap_or("creature") }),
                    &[at],
                    p.str("pass").unwrap_or("beauty"),
                    &over.names,
                    json!({ "width": sheet.width, "height": sheet.height }),
                );
                files.push(json!({ "path": path.display().to_string(), "kind": "png", "hash": hash }));
                manifest.push(entry);
            }
            if let Some((from, to, fps)) = sequence {
                let first = ((f64::from(from) * f64::from(fps)).ceil()) as i64;
                let last = ((f64::from(to) * f64::from(fps)).floor()) as i64;
                let count = (last - first + 1).max(0) as usize;
                if count == 0 || count > MAX_SEQUENCE {
                    return Err(OntogenError::new("observe.times", format!("the sequence has {count} frames, between 1 and {MAX_SEQUENCE} are allowed"))
                        .subject("sequence")
                        .hint("narrow `from` and `to`, or lower `fps`"));
                }
                let base = dir.clone().ok_or_else(|| OntogenError::new("command.missing_param", "a sequence needs `out_dir`").subject("out_dir"))?;
                let spec = p.json("sequence").and_then(Value::as_object).cloned().unwrap_or_default();
                let frames_dir = base.join(spec.get("frames_dir").and_then(Value::as_str).unwrap_or("frames"));
                let times: Vec<f32> = (first..=last).map(|i| (i as f64 / f64::from(fps)) as f32).collect();
                let stage = Stage::new(s, p, &l, &ctx, Fit::Interval, (from, to), &times, true)?;
                let view = &views[0];
                let mut images = Vec::new();
                for (k, &t) in times.iter().enumerate() {
                    let frame = sample(&l.compiled.compiled, t);
                    let img = stage.tile(s, p, deform.as_ref(), t, &frame, view, &look, &over, size, p.bool_or("labels", true))?;
                    let name = frames_dir.join(format!("frame_{:05}.png", first + k as i64));
                    let hash = save_image(&img, &name)?;
                    files.push(json!({ "path": name.display().to_string(), "kind": "png", "hash": hash }));
                    images.push(img);
                }
                let apng_name = spec.get("apng").and_then(Value::as_str).unwrap_or("playback.png");
                let apng_path = base.join(apng_name);
                let bytes = encode_apng(&images, fps)?;
                write_atomic(&apng_path, &bytes)?;
                files.push(json!({ "path": apng_path.display().to_string(), "kind": "apng", "hash": thrum_gen_core::hash_bytes(&bytes) }));
                result.insert("sequence".into(), json!({ "frames": count, "from_frame": first, "to_frame": last, "fps": fps, "apng": apng_path.display().to_string(), "frames_dir": frames_dir.display().to_string() }));
            }
            if let Some(d) = &dir {
                merge_evidence(d, &manifest)?;
            }
        }
        result.insert("images".into(), json!(manifest));
        result.insert("files".into(), json!(files));
        Ok(tidy(Value::Object(result)))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut params = call_params("512");
    params.extend([
        opt("at", Ty::Str, "The time: seconds, `beat:<id>[:<at>|:end][+/-s]`, `key:<source>/<id>`, `frame:<n>[@fps]`. Required unless `sequence` is given."),
        opt("views", Ty::List, "Views: front, side, rear, three-quarter, rear-three-quarter, top; `shot` (the performance's camera); `follow:<view>` (travels with the creature and turns with its heading) or `follow_world:<view>` (travels, keeps the world orientation); or a camera object, given as an object or a JSON string: either the shot camera's fields `{\"yaw_deg\": 35, \"pitch_deg\": 10, \"distance_heights\": 3.2}` (turned by the creature's heading and backed off until the framed bounds fit) or a renderer camera such as `{\"orbit\": {...}}`. Default `shot` when the intent has a camera, else `three-quarter,side`."),
        def("fit", Ty::Enum(&["performance", "interval", "instant"]), "performance", "Which bounds every view is fitted to; `performance` fixes the camera over the whole performance, `instant` re-fits to this frame."),
        def("pass", Ty::Str, "beauty", "A render pass (`render` passes)."),
        opt("landmarks", Ty::List, "Landmarks to report: ids, `@default`, `@supports`, `@all`. Default `@default` (head, body, com and every support)."),
        def("bones", Ty::Bool, "false", "Report every bone's local transform."),
        def("controls", Ty::Bool, "true", "Report the non-neutral channels (`channels`)."),
        def("goals", Ty::Bool, "false", "Report the goals active at `at` with their residual."),
        opt("sequence", Ty::Json, "`{\"from\": a, \"to\": b, \"fps\": 24, \"apng\": \"playback.png\", \"frames_dir\": \"frames\"}`: every frame `ceil(a*fps)..=floor(b*fps)` of the first view to numbered PNGs and an animated PNG, under `out_dir`."),
    ]);
    vec![CommandSpec::new(
        "motion.frame",
        "The creature at one time as the evaluated result of every layer, constraint, follower and limit: root placement, landmarks, non-neutral channels, contacts and notes as numbers, and as an image of the chosen views; or a numbered frame sequence with an animated PNG.",
        params,
        "`{...header}`, `time` {t, frame, fps, beat, beat_at, prev_t, next_t, keys}, `root`, `landmarks`, `channels`, `morphs`, `contacts`, `notes`, `goals`, `bones`, `frame_hash`, `images`, `sequence`, `files`.",
        motion_frame,
    )
    .gpu()
    .needs_one_of(&[&["at", "sequence"]])]
}
