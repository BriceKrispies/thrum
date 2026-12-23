//! `capture`: a controlled, repeatable set of renders of one creature (docs/design-ir.md,
//! section 11). Framing is fixed per view and derived from the creature's bounds with the rules of
//! `scripts/benchmark.py`; lighting and background are fixed; every capture is recorded with its
//! exact camera in `manifest.json`, so two runs compare like for like.
//!
//! The document inspector keeps the name `inspect`; this command is `capture`.

use super::handlers::{creature_param, quality, summary, texture_size, QUALITIES};
use super::render_cmds::{at_tick, save_png};
use super::{art_param, def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::annotate::{self, draw_overlay, place_labels, Annotation, LabelMode, MarkerKind, Scene, Subject, ViewSpec};
use crate::image::{contact_sheet, sheet_size, Tile};
use crate::session::{write_atomic, RenderOptions, SceneItem, Session};
use crate::synth::SynthOptions;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use thrum_gen_core::{AnimationRequest, Emotion, OntogenError, Result};
use thrum_gen_mesh::analysis::{analyse, AnalysisOptions};
use thrum_gen_render::{camera_matrices, Background, CameraSpec, LightingPreset, Projection, RenderPassKind};

/// Schema id of `manifest.json`.
pub const CAPTURE_MANIFEST_SCHEMA: &str = "ontogen.capture/1";

/// Capture views, in the order they are rendered.
const VIEWS: &[&str] = &["front", "rear", "left", "right", "three-quarter-front", "three-quarter-rear", "top", "face", "extremities"];
/// Capture passes, in the order they are rendered.
const PASSES: &[&str] = &["beauty", "clay", "silhouette", "wireframe", "anatomy", "regions", "semantic", "deformation"];
/// Diagnostic passes: accepted by `passes`, but never part of the default set.
const DIAGNOSTIC_PASSES: &[&str] = &["depth", "curvature", "reflection", "planes"];
const EMOTIONS: &[&str] = &["happiness", "fear", "anger", "curiosity"];
const FOV_Y_DEG: f32 = 35.0;

/// Body views: name, yaw and pitch in degrees (the framing table of `scripts/benchmark.py`).
const BODY_VIEWS: &[(&str, f32, f32)] = &[
    ("front", 0.0, 8.0),
    ("rear", 180.0, 8.0),
    ("left", 90.0, 4.0),
    ("right", -90.0, 4.0),
    ("three-quarter-front", 40.0, 12.0),
    ("three-quarter-rear", 140.0, 12.0),
    ("top", 0.0, 85.0),
];
/// Face close-ups: name, yaw.
const FACE_VIEWS: &[(&str, f32)] = &[("face-front", 0.0), ("face-three-quarter", 35.0), ("face-side", 90.0)];

/// Where a camera looks from and at.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub(crate) target: [f32; 3],
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
    pub(crate) distance: f32,
    /// A complete camera that replaces the orbit (a solved camera file).
    pub(crate) spec: Option<CameraSpec>,
}

/// Target and distance of the body views, derived from the creature's bounds (the framing table
/// of `scripts/benchmark.py`). Shared by `capture` and `critique`.
pub(crate) fn body_framing(lo: [f32; 3], hi: [f32; 3]) -> ([f32; 3], f32) {
    let size = sub(hi, lo);
    let center = [(hi[0] + lo[0]) / 2.0, (hi[1] + lo[1]) / 2.0, (hi[2] + lo[2]) / 2.0];
    let extent = size[0].max(size[1]).max(size[2]).max(1.0e-3);
    (center, extent * 2.0)
}

/// The frame of the body view `name` (`front`, `left`, ...) of a creature with these bounds.
pub(crate) fn body_view_frame(lo: [f32; 3], hi: [f32; 3], name: &str) -> Option<Frame> {
    let (_, yaw, pitch) = BODY_VIEWS.iter().find(|b| b.0 == name).copied()?;
    let (target, distance) = body_framing(lo, hi);
    Some(Frame { target, yaw, pitch, distance, spec: None })
}

/// Names of the body views, in capture order.
pub(crate) fn body_view_names() -> impl Iterator<Item = &'static str> {
    BODY_VIEWS.iter().map(|b| b.0)
}

/// One view of the static set: its name and camera frame.
struct ViewShot {
    name: String,
    group: &'static str,
    frame: Frame,
    /// The pose of this view when it is not the bind pose (a solved head pose).
    request: Option<AnimationRequest>,
}

/// One pose of the deformation set.
struct PoseShot {
    name: String,
    frame: Frame,
    request: AnimationRequest,
}

/// How a capture pass draws.
struct PassPlan {
    render_pass: RenderPassKind,
    clay: bool,
    wireframe: bool,
    skeleton: bool,
}

fn pass_plan(name: &str) -> PassPlan {
    let base = PassPlan { render_pass: RenderPassKind::Beauty, clay: false, wireframe: false, skeleton: false };
    match name {
        "clay" => PassPlan { clay: true, ..base },
        "silhouette" => PassPlan { render_pass: RenderPassKind::Silhouette, ..base },
        "wireframe" => PassPlan { clay: true, wireframe: true, ..base },
        "anatomy" => PassPlan { render_pass: RenderPassKind::Masses, skeleton: true, ..base },
        "regions" => PassPlan { render_pass: RenderPassKind::Zones, ..base },
        "semantic" => PassPlan { render_pass: RenderPassKind::Semantic, ..base },
        "depth" => PassPlan { render_pass: RenderPassKind::Depth, ..base },
        "curvature" => PassPlan { render_pass: RenderPassKind::Curvature, ..base },
        "reflection" => PassPlan { render_pass: RenderPassKind::Reflection, ..base },
        "planes" => PassPlan { render_pass: RenderPassKind::Planes, ..base },
        _ => base,
    }
}

fn invalid(message: String, name: &str, hint: String) -> OntogenError {
    OntogenError::new("command.invalid_param", message).subject(name).hint(hint)
}

/// The requested names, validated against `all` and returned in `all`'s order without repeats.
fn choose(p: &Params, name: &'static str, all: &[&'static str]) -> Result<Vec<&'static str>> {
    choose_from(p, name, all, all)
}

/// Like [`choose`], with every `allowed` entry accepted but only `default` chosen when the call names none.
fn choose_from(p: &Params, name: &'static str, default: &[&'static str], allowed: &[&'static str]) -> Result<Vec<&'static str>> {
    let all = allowed;
    let given = p.list(name).unwrap_or_else(|| default.iter().map(|s| s.to_string()).collect());
    if given.is_empty() {
        return Err(invalid(format!("`{name}` is empty"), name, format!("{name}: {}", all.join(", "))));
    }
    for g in &given {
        if !all.contains(&g.as_str()) {
            return Err(invalid(format!("unknown {name} entry `{g}`"), name, format!("{name}: {}", all.join(", "))));
        }
    }
    Ok(all.iter().copied().filter(|a| given.iter().any(|g| g == a)).collect())
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Bounds of the vertices of `focus` and the parts below it (`head` takes `head/skull`).
fn focus_bounds(mesh: &thrum_gen_core::MeshData, focus: &str) -> Result<([f32; 3], [f32; 3])> {
    let owned = |id: &str| id == focus || id.strip_prefix(focus).is_some_and(|rest| rest.starts_with('/'));
    let selected: Vec<bool> = mesh.part_ids.iter().map(|id| owned(id)).collect();
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    let mut count = 0usize;
    for (v, &part) in mesh.vertex_part.iter().enumerate() {
        if selected.get(part as usize).copied().unwrap_or(false) {
            if let Some(p) = mesh.positions.get(v) {
                for a in 0..3 {
                    lo[a] = lo[a].min(p[a]);
                    hi[a] = hi[a].max(p[a]);
                }
                count += 1;
            }
        }
    }
    if count == 0 {
        let available = if mesh.part_ids.is_empty() { "none (the mesh carries no part channel)".to_string() } else { mesh.part_ids.join(", ") };
        return Err(OntogenError::new("render.unknown_part", format!("no part `{focus}` has vertices in this creature"))
            .subject(focus)
            .hint(format!("available parts: {available}")));
    }
    Ok((lo, hi))
}

/// The camera of a frame: an orbit around the target.
pub(crate) fn camera(f: &Frame) -> CameraSpec {
    if let Some(spec) = f.spec {
        return spec;
    }
    CameraSpec::Orbit {
        target: f.target,
        yaw_deg: f.yaw,
        pitch_deg: f.pitch,
        distance: f.distance,
        projection: Projection::Perspective { fov_y_deg: FOV_Y_DEG },
    }
}

/// Passes that are data, not pictures: markers are never painted over them, so they stay exact.
const DATA_PASSES: &[&str] = &["silhouette", "regions", "semantic", "deformation", "depth", "curvature", "reflection", "planes"];
/// The marker sets `capture --markers` accepts.
const MARKER_SETS: &[&str] = &["parts", "landmarks", "joints", "stations", "relations"];

/// Centre, distance and bounds of a focused part.
type FocusFrame = ([f32; 3], f32, [f32; 3], [f32; 3]);

/// The framing of one creature: the targets and distances every view derives from its bounds, and
/// the focus that replaces them.
struct Layout {
    lo: [f32; 3],
    hi: [f32; 3],
    extent: f32,
    body_target: [f32; 3],
    body_distance: f32,
    head_target: [f32; 3],
    tail_target: [f32; 3],
    fore_paw: [f32; 3],
    hind_paw: [f32; 3],
    ear_target: [f32; 3],
    close: f32,
    focus: Option<String>,
    /// Centre, distance and bounds of the focused part.
    focus_frame: Option<FocusFrame>,
}

impl Layout {
    fn new(mesh: &thrum_gen_core::MeshData, lo: [f32; 3], hi: [f32; 3], focus: Option<&str>) -> Result<Layout> {
        let size = sub(hi, lo);
        let center = [(hi[0] + lo[0]) / 2.0, (hi[1] + lo[1]) / 2.0, (hi[2] + lo[2]) / 2.0];
        let extent = size[0].max(size[1]).max(size[2]).max(1.0e-3);
        let (body_target, body_distance) = body_framing(lo, hi);
        let focus_frame = match focus {
            Some(part) => {
                let (flo, fhi) = focus_bounds(mesh, part)?;
                let fc = [(flo[0] + fhi[0]) / 2.0, (flo[1] + fhi[1]) / 2.0, (flo[2] + fhi[2]) / 2.0];
                let radius = 0.5 * (sub(fhi, flo).iter().map(|x| x * x).sum::<f32>()).sqrt();
                let distance = (radius / (0.5 * FOV_Y_DEG.to_radians()).sin() * 1.1).max(0.05);
                Some((fc, distance, flo, fhi))
            }
            None => None,
        };
        Ok(Layout {
            lo,
            hi,
            extent,
            body_target,
            body_distance,
            head_target: [center[0], lo[1] + size[1] * 0.75, hi[2] - size[2] * 0.18],
            tail_target: [center[0], lo[1] + size[1] * 0.55, lo[2] + size[2] * 0.15],
            fore_paw: [center[0] + size[0] * 0.25, lo[1] + size[1] * 0.08, center[2] + size[2] * 0.2],
            hind_paw: [center[0] + size[0] * 0.25, lo[1] + size[1] * 0.08, center[2] - size[2] * 0.25],
            ear_target: [center[0] + size[0] * 0.3, lo[1] + size[1] * 0.85, hi[2] - size[2] * 0.3],
            close: extent * 0.75,
            focus: focus.map(str::to_string),
            focus_frame,
        })
    }

    /// A focus replaces every target and distance: the part's realized bounds, seen from each
    /// view's angle.
    fn place(&self, target: [f32; 3], distance: f32, yaw: f32, pitch: f32) -> Frame {
        match &self.focus_frame {
            Some((fc, fd, _, _)) => Frame { target: *fc, yaw, pitch, distance: *fd, spec: None },
            None => Frame { target, yaw, pitch, distance, spec: None },
        }
    }

    /// The static shots of `views`, in capture order.
    fn shots(&self, views: &[&str]) -> Vec<ViewShot> {
        let mut shots: Vec<ViewShot> = Vec::new();
        for v in views {
            match *v {
                "face" => {
                    for (name, yaw) in FACE_VIEWS {
                        shots.push(ViewShot {
                            name: name.to_string(),
                            group: "face",
                            frame: self.place(self.head_target, self.close, *yaw, 6.0),
                            request: None,
                        });
                    }
                }
                "extremities" => {
                    for (name, target, yaw) in [
                        ("extremities-fore-paw", self.fore_paw, 30.0),
                        ("extremities-hind-paw", self.hind_paw, 60.0),
                        ("extremities-tail-root", self.tail_target, 150.0),
                        ("extremities-ear", self.ear_target, 60.0),
                    ] {
                        shots.push(ViewShot {
                            name: name.to_string(),
                            group: "extremities",
                            frame: self.place(target, self.close * 0.8, yaw, 18.0),
                            request: None,
                        });
                    }
                }
                name => {
                    let (_, yaw, pitch) = BODY_VIEWS.iter().find(|b| b.0 == name).copied().unwrap_or((name, 0.0, 8.0));
                    shots.push(ViewShot {
                        name: name.to_string(),
                        group: "body",
                        frame: self.place(self.body_target, self.body_distance, yaw, pitch),
                        request: None,
                    });
                }
            }
        }
        shots
    }

    fn framing(&self) -> Value {
        json!({
            "bounds_min": self.lo, "bounds_max": self.hi, "extent": self.extent, "body_target": self.body_target, "body_distance": self.body_distance,
            "head_target": self.head_target, "tail_target": self.tail_target, "fore_paw_target": self.fore_paw, "hind_paw_target": self.hind_paw,
            "ear_target": self.ear_target, "close_distance": self.close, "fov_y_deg": FOV_Y_DEG,
            "focus": self.focus_frame.as_ref().map(|(c, d, flo, fhi)| json!({ "part": self.focus, "target": c, "distance": d, "bounds_min": flo, "bounds_max": fhi })),
        })
    }
}

/// The bounds the renderer frames a creature's camera with (see `Session::build_scene`).
fn frame_bounds(graph: &thrum_gen_core::AnatomyGraph) -> ([f32; 3], [f32; 3]) {
    let (mut lo, hi) = (graph.bounds_min, graph.bounds_max);
    lo[1] = lo[1].min(0.0);
    (lo, hi)
}

fn semantic_render(
    session: &mut Session,
    doc: &thrum_gen_core::CreatureDocument,
    spec: CameraSpec,
    width: u32,
    height: u32,
    synth: SynthOptions,
) -> Result<thrum_gen_core::TextureImage> {
    let mut o = RenderOptions { camera: spec, width, height, pass: RenderPassKind::Semantic, ..RenderOptions::default() };
    o.lighting = LightingPreset::Studio;
    o.background = Background::Studio;
    o.quality = synth.quality;
    o.texture_size = synth.texture_size;
    let item = SceneItem { doc, animation: AnimationRequest::default(), offset: [0.0; 3], highlight_bone: None };
    Ok(session.render(&[item], &o)?.0)
}

/// What markers a capture draws.
struct MarkerPlan {
    options: annotate::Options,
    mode: LabelMode,
    show_hidden: bool,
}

fn marker_plan(p: &Params, focus: Option<&str>) -> Result<Option<MarkerPlan>> {
    let Some(sets) = p.list("markers") else { return Ok(None) };
    let mut kinds: Vec<MarkerKind> = Vec::new();
    for s in &sets {
        let kind =
            MarkerKind::parse(s).ok_or_else(|| invalid(format!("unknown markers entry `{s}`"), "markers", format!("markers: {}", MARKER_SETS.join(", "))))?;
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    if kinds.is_empty() {
        return Ok(None);
    }
    kinds.sort();
    let mode = LabelMode::parse(p.str("labels").unwrap_or("short")).unwrap_or(LabelMode::Short);
    // A focus limits the markers to its subtree unless a filter says otherwise.
    let filter = p.str("marker_filter").map(str::to_string).or_else(|| focus.map(|f| format!("{f}/**")));
    Ok(Some(MarkerPlan { options: annotate::Options { kinds, filter }, mode, show_hidden: p.str("hidden") != Some("hide") }))
}

fn capture(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| capture_inner(s, p))
}

fn capture_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let views = choose(p, "views", VIEWS)?;
    let all_passes: Vec<&'static str> = PASSES.iter().chain(DIAGNOSTIC_PASSES).copied().collect();
    let passes = choose_from(p, "passes", PASSES, &all_passes)?;
    let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
    let out_dir = p.need("out")?.to_string();
    let (width, height) = (p.ranged("width", 1, 8192)?.unwrap_or(560) as u32, p.ranged("height", 1, 8192)?.unwrap_or(480) as u32);
    let synth = SynthOptions::new(quality(p), texture_size(p)?);
    let focus = p.str("focus").map(str::to_string);
    let plan = marker_plan(p, focus.as_deref())?;
    let make_sheet = p.flag("sheet");
    let fur = p.bool_or("fur", true);
    let art = session.synth.synthesize(&doc, synth)?;
    let mesh = &art.geometry.mesh;
    let (lo, hi) = (art.geometry.report.bounds_min, art.geometry.report.bounds_max);
    let (fb_lo, fb_hi) = frame_bounds(&art.geometry.graph);

    let layout = Layout::new(mesh, lo, hi, focus.as_deref())?;
    let mut shots = layout.shots(&views);
    // A solved camera file adds one more view, `matched`, drawn from that camera in its head pose.
    let solved = match p.str("camera") {
        Some(path) => Some(crate::reference::SolvedCamera::load(Path::new(path))?),
        None => None,
    };
    if let Some(s) = &solved {
        let frame = Frame { target: layout.body_target, yaw: 0.0, pitch: 0.0, distance: layout.body_distance, spec: Some(s.spec) };
        let request = AnimationRequest { overrides: s.animation_overrides.clone(), ..AnimationRequest::default() };
        shots.push(ViewShot { name: "matched".to_string(), group: "matched", frame, request: Some(request) });
    }

    // The deformation set: a walk cycle in four phases, sit, rest and four emotions.
    let mut poses: Vec<PoseShot> = Vec::new();
    if passes.contains(&"deformation") {
        let cycle = if art.animations.iter().any(|a| a == "walk") {
            thrum_gen_animation::clip_duration(&art.geometry.rig, &art.geometry.graph, &art.anim_params, "walk").unwrap_or(1.0)
        } else {
            1.0
        };
        let at = |animation: &str, time: f32| AnimationRequest { animation: animation.to_string(), time, ..AnimationRequest::default() };
        for k in 0..4 {
            poses.push(PoseShot {
                name: format!("walk-{k}"),
                frame: layout.place(layout.body_target, layout.body_distance, 90.0, 4.0),
                request: at("walk", cycle * k as f32 / 4.0),
            });
        }
        for animation in ["sit", "rest"] {
            poses.push(PoseShot {
                name: animation.to_string(),
                frame: layout.place(layout.body_target, layout.body_distance, 40.0, 12.0),
                request: at(animation, 3.0),
            });
        }
        for emotion in EMOTIONS {
            let mut request = at("idle", 1.0);
            request.emotion = Some(Emotion { name: emotion.to_string(), intensity: 1.0 });
            poses.push(PoseShot { name: format!("emotion-{emotion}"), frame: layout.place(layout.body_target, layout.body_distance, 35.0, 8.0), request });
        }
    }

    // A sheet is refused before any render when it would be too large.
    let sheet_columns = shots.len().max(1) as u32;
    let sheet_tiles = passes.iter().filter(|p| **p != "deformation").count() * shots.len();
    if make_sheet && sheet_tiles > 0 {
        sheet_size(width, height, sheet_tiles, sheet_columns, true)?;
    }

    // Markers: one table per view, from that view's semantic render.
    let design: Option<&thrum_gen_design::CreatureDesign> = Some(&art.design);
    let analysis = plan
        .as_ref()
        .filter(|pl| pl.options.kinds.contains(&MarkerKind::Part))
        .map(|_| analyse(mesh, &AnalysisOptions { thickness_samples: 48, intersection_budget: 0, attachments: Vec::new(), attachment_samples: 0 }));
    let mut annotations: BTreeMap<String, Annotation> = BTreeMap::new();
    let mut semantic_cache: BTreeMap<String, thrum_gen_core::TextureImage> = BTreeMap::new();
    if let Some(plan) = &plan {
        // A posed shot (a solved head pose) has no markers: they are placed on the bind pose.
        for shot in shots.iter().filter(|s| s.request.is_none()) {
            let spec = camera(&shot.frame);
            let sem = semantic_render(session, &doc, spec, width, height, synth)?;
            let subject = Subject { mesh, graph: &art.geometry.graph, rig: &art.geometry.rig, skin: None, design, analysis: analysis.as_ref() };
            let view = ViewSpec { matrices: camera_matrices(&spec, (fb_lo, fb_hi), width as f32 / height as f32), width, height };
            let mut annotation = Scene::new(subject, view, &sem).markers(&plan.options);
            place_labels(&mut annotation, width, height, plan.mode, plan.show_hidden);
            annotations.insert(shot.name.clone(), annotation);
            semantic_cache.insert(shot.name.clone(), sem);
        }
    }

    // Render.
    let cage_overlay = if p.bool_or("cage", false) { super::headform_cmds::CageOverlay::new(&art, synth.quality)? } else { None };
    let bind = AnimationRequest::default();
    let mut records: Vec<Value> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut tiles: Vec<Tile> = Vec::new();
    let mut render_one =
        |session: &mut Session, pass: &str, plan_pass: &PassPlan, name: &str, group: &str, frame: &Frame, request: &AnimationRequest| -> Result<()> {
            let mut o =
                RenderOptions { camera: camera(frame), width, height, pass: plan_pass.render_pass, clay: plan_pass.clay, fur, ..RenderOptions::default() };
            o.lighting = LightingPreset::Studio;
            o.background = Background::Studio;
            o.quality = synth.quality;
            o.texture_size = synth.texture_size;
            o.overlays.wireframe = plan_pass.wireframe;
            o.overlays.skeleton = plan_pass.skeleton;
            let rendered = match (pass, semantic_cache.get(name)) {
                ("semantic", Some(cached)) => cached.clone(),
                _ => {
                    let item = SceneItem { doc: &doc, animation: request.clone(), offset: [0.0; 3], highlight_bone: None };
                    session.render(&[item], &o)?.0
                }
            };
            let annotation = if DATA_PASSES.contains(&pass) { None } else { annotations.get(name) };
            let image = match (&plan, annotation) {
                (Some(pl), Some(a)) => draw_overlay(&rendered, a, pl.mode, pl.show_hidden),
                _ => rendered.clone(),
            };
            let cage_drawn = cage_overlay.is_some() && !DATA_PASSES.contains(&pass) && request.overrides.is_empty() && request.animation == "bind";
            let image = match &cage_overlay {
                Some(c) if cage_drawn => c.draw(&art, &o.camera, &image),
                _ => image,
            };
            let file = format!("{pass}-{name}.png");
            let hash = save_png(&image, &Path::new(&out_dir).join(&file))?;
            records.push(json!({
                "file": file, "pass": pass, "view": name, "group": group, "focus": focus,
                "render_pass": plan_pass.render_pass.name(), "clay": plan_pass.clay,
                "overlays": { "wireframe": plan_pass.wireframe, "skeleton": plan_pass.skeleton },
                "camera": o.camera, "animation": request, "lighting": "studio", "background": "studio",
                "width": width, "height": height, "png_hash": hash,
                "markers": annotations.contains_key(name).then(|| name.to_string()),
                "markers_drawn": annotation.is_some(), "cage_drawn": cage_drawn,
                "legend_height": image.height - rendered.height,
            }));
            if make_sheet && group != "deformation" {
                tiles.push(Tile { image, label: format!("{pass} {name}") });
            }
            files.push(file);
            Ok(())
        };
    for pass in &passes {
        if *pass == "deformation" {
            let plan_pass = PassPlan { clay: true, ..pass_plan("clay") };
            for pose in &poses {
                render_one(session, pass, &plan_pass, &pose.name, "deformation", &pose.frame, &pose.request)?;
            }
        } else {
            let plan_pass = pass_plan(pass);
            for shot in &shots {
                render_one(session, pass, &plan_pass, &shot.name, shot.group, &shot.frame, shot.request.as_ref().unwrap_or(&bind))?;
            }
        }
    }

    // The contact sheet: rows are passes, columns are views.
    let sheet = if make_sheet && !tiles.is_empty() {
        let title = format!("{} {} {}x{}", doc.creature_id, views.join(","), width, height);
        let image = contact_sheet(&tiles, sheet_columns, &title)?;
        let file = "sheet.png".to_string();
        let hash = save_png(&image, &Path::new(&out_dir).join(&file))?;
        files.push(file.clone());
        Some(json!({
            "file": file, "width": image.width, "height": image.height, "columns": sheet_columns,
            "rows": tiles.len().div_ceil(sheet_columns as usize), "png_hash": hash,
            "tiles": tiles.iter().map(|t| t.label.clone()).collect::<Vec<_>>(),
        }))
    } else {
        None
    };

    let adapter = session.renderer()?.adapter_report().clone();
    let framing = layout.framing();
    let hashes = json!({
        "state": doc.hashes.state, "geometry": art.geometry.geometry_hash, "rig": art.geometry.rig_hash, "anatomy": art.geometry.graph_hash,
    });
    let marker_tables: serde_json::Map<String, Value> = annotations.iter().map(|(k, a)| (k.clone(), a.table())).collect();
    let marker_plan_json = plan.as_ref().map(|pl| {
        json!({
            "sets": pl.options.kinds.iter().map(|k| k.set_name()).collect::<Vec<_>>(),
            "labels": p.str("labels").unwrap_or("short"), "filter": pl.options.filter, "hidden": if pl.show_hidden { "show" } else { "hide" },
            "relations_available": design.is_some(),
            "drawn_on": passes.iter().filter(|x| !DATA_PASSES.contains(x)).collect::<Vec<_>>(),
        })
    });
    let manifest = json!({
        "schema": CAPTURE_MANIFEST_SCHEMA, "creature": summary(&doc), "hashes": hashes, "quality": synth.quality.name(),
        "texture_size": synth.texture_size, "views": views, "passes": passes, "focus": focus, "framing": framing,
        "camera_file": p.str("camera"), "cage": cage_overlay.as_ref().map(|c| c.topology()),
        "parts": mesh.part_ids, "captures": records, "markers": marker_plan_json, "marker_tables": marker_tables, "sheet": sheet,
        "adapter": { "backend": adapter.backend, "name": adapter.name, "software": adapter.software },
    });
    let manifest_path = Path::new(&out_dir).join("manifest.json");
    write_atomic(&manifest_path, serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    Ok(json!({
        "out": out_dir, "manifest": manifest_path.display().to_string(), "captures": records.len(), "files": files,
        "creature": summary(&doc), "hashes": hashes, "framing": framing, "focus": focus, "markers": marker_plan_json, "sheet": sheet,
        "marker_counts": annotations.iter().map(|(k, a)| (k.clone(), json!(a.markers.len()))).collect::<serde_json::Map<String, Value>>(),
    }))
}

/// Names `locate --view` accepts: every static shot of `capture`.
fn locate_view_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = BODY_VIEWS.iter().map(|b| b.0).collect();
    names.extend(FACE_VIEWS.iter().map(|f| f.0));
    names.extend(["extremities-fore-paw", "extremities-hind-paw", "extremities-tail-root", "extremities-ear"]);
    names
}

fn locate(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| locate_inner(s, p))
}

fn locate_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
    let (width, height) = (p.ranged("width", 1, 8192)?.unwrap_or(560) as u32, p.ranged("height", 1, 8192)?.unwrap_or(480) as u32);
    let (x, y) = (p.u64("x").unwrap_or(0), p.u64("y").unwrap_or(0));
    if x >= u64::from(width) || y >= u64::from(height) {
        return Err(invalid(
            format!("pixel ({x}, {y}) is outside the {width}x{height} image"),
            "x",
            format!("x in 0..{width}, y in 0..{height}; give the `width` and `height` of the capture you are looking at"),
        ));
    }
    let synth = SynthOptions::new(quality(p), texture_size(p)?);
    let art = session.synth.synthesize(&doc, synth)?;
    let mesh = &art.geometry.mesh;
    let (lo, hi) = (art.geometry.report.bounds_min, art.geometry.report.bounds_max);
    let layout = Layout::new(mesh, lo, hi, p.str("focus"))?;
    let (fb_lo, fb_hi) = frame_bounds(&art.geometry.graph);

    let view_name = p.str("view").unwrap_or("three-quarter-front").to_string();
    let (spec, named) = match p.json("camera") {
        Some(v) => {
            let spec: CameraSpec = serde_json::from_value(v.clone()).map_err(|e| {
                invalid(
                    format!("`camera` is not a camera: {e}"),
                    "camera",
                    "an orbit, preset or explicit camera as in a capture manifest's `camera`".to_string(),
                )
            })?;
            (spec, false)
        }
        None => {
            let names = locate_view_names();
            let unknown = || invalid(format!("unknown view `{view_name}`"), "view", format!("view: {}", names.join(", ")));
            if !names.contains(&view_name.as_str()) {
                return Err(unknown());
            }
            let shot = layout.shots(&["face", "extremities"]).into_iter().chain(layout.shots(&[view_name.as_str()])).find(|s| s.name == view_name);
            (camera(&shot.ok_or_else(unknown)?.frame), true)
        }
    };
    let sem = semantic_render(session, &doc, spec, width, height, synth)?;
    let subject = Subject { mesh, graph: &art.geometry.graph, rig: &art.geometry.rig, skin: None, design: Some(&art.design), analysis: None };
    let view = ViewSpec { matrices: camera_matrices(&spec, (fb_lo, fb_hi), width as f32 / height as f32), width, height };
    let mut result = Scene::new(subject, view, &sem).locate(x as i64, y as i64);
    result["view"] = json!(named.then_some(view_name));
    result["camera"] = json!(spec);
    result["width"] = json!(width);
    result["height"] = json!(height);
    result["focus"] = json!(p.str("focus"));
    result["creature"] = summary(&doc);
    Ok(result)
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(
            "capture",
            "Render a controlled capture set of a creature: fixed views, passes and framing derived from its bounds, written with a manifest of every camera. Optionally draws labelled inspection markers (parts, landmarks, joints, stations, relations) and a contact sheet.",
            vec![
                creature_param(),
                req("out", Ty::Path, "Directory to write `<pass>-<view>.png` files and `manifest.json` into (created if missing)."),
                def("views", Ty::List, "front,rear,left,right,three-quarter-front,three-quarter-rear,top,face,extremities", "Views to capture, from: front, rear, left, right, three-quarter-front, three-quarter-rear, top, face (front, three-quarter and side close-ups of the head), extremities (fore paw, hind paw, tail root, ear). Default: all."),
                def("passes", Ty::List, "beauty,clay,silhouette,wireframe,anatomy,regions,semantic,deformation", "Passes to capture, from: beauty, clay (grey form), silhouette, wireframe (clay with the wireframe overlay at the final mesh resolution), anatomy (masses pass with the skeleton overlay), regions (material zones), semantic (flat colour per part id), deformation (clay walk at four phases, sit, rest and four emotions; independent of `views`), and the diagnostic passes depth (linear distance over the frame bounds), curvature (mean curvature of the final surface: convex warm, concave cool), reflection (zebra lines) and planes (flat-shaded triangles), which are never in the default set. Default: all but the diagnostic passes."),
                opt("camera", Ty::Path, "A camera file written by `reference fit`: adds a view named `matched`, drawn from that camera in its solved head pose, to every pass (set `width` and `height` to the reference's size to match its framing). Markers are not drawn on it."),
                opt("focus", Ty::Str, "A part id (for example `head`, `limb.fore.left/paw`): every view is framed on the realized bounds of that part's vertices, including the parts below it. An unknown id is an error that lists the available parts. Markers are limited to this subtree unless `marker_filter` says otherwise."),
                opt("markers", Ty::List, "Inspection markers to draw: any of parts (one per semantic part, code P<n>, in the part's semantic colour), landmarks (L<n>), joints (J<n>), stations (S<n>, body-form sections with their extent), relations (R<n>, lines between parts; needs a design). Drawn on the beauty, clay, wireframe and anatomy passes only; the data passes (silhouette, regions, semantic, deformation) stay exact. Every marker, with its pixel, world position, visibility and info, is in the manifest's `marker_tables`. Default: none."),
                def("labels", Ty::Enum(&["full", "short", "codes"]), "short", "Marker labels: `full` (code and semantic id), `short` (code and the last path segments, with a legend strip below the image mapping codes to full ids) or `codes` (the code only, with the legend). Labels that do not fit fall back to the code alone, then to none."),
                opt("marker_filter", Ty::Str, "Limit markers to parts matching this pattern: a part id selects it and everything below it, `head/**` the same, `*` matches within one path segment and `**` anything (`limb.*.left/paw`, `**/claw.*`). Landmarks, joints and stations belong to the part of their anatomy node. Defaults to `<focus>/**` when `focus` is given."),
                def("hidden", Ty::Enum(&["show", "hide"]), "show", "Landmarks, joints and stations that sit behind or inside the surface: `show` draws them as hollow rings (visible=false in the table), `hide` leaves them out. Part markers of parts that are not visible are never drawn."),
                def("fur", Ty::Bool, "true", "Grow render-time shell fur from the baked fur map on the beauty and silhouette passes (clay and the data passes always show the bare surface)."),
                def("cage", Ty::Bool, "false", "Draw the head's control cage over the render when the head has one (`mesh head_cage` data): edges of the cage faces that face the camera and are not hidden by the surface, creased edges in magenta, vertices of valence other than four as yellow dots. Bind pose only. Not drawn on the data passes (silhouette, regions, semantic, deformation, depth, curvature, reflection, planes) or on posed shots; the manifest's captures say `cage_drawn`."),
                def("sheet", Ty::Bool, "false", "Also write `sheet.png`, one labelled contact sheet of every captured image except the deformation set: a row per pass, a column per view."),
                def("width", Ty::U64, "560", "Image width in pixels (1..8192)."),
                def("height", Ty::U64, "480", "Image height in pixels (1..8192)."),
                def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
                def("texture_size", Ty::U64, "1024", "Baked texture size (16..4096)."),
                opt("tick", Ty::U64, "Developmental tick to capture: earlier than now rewinds, later advances (in memory only)."),
                art_param(),
            ],
            "`out`, `manifest` (path), `captures` (count), `files`, `creature`, `hashes` (state, geometry, rig, anatomy), `framing` (bounds, targets, distances, focus), `focus`, `markers` (the plan: sets, labels, filter), `marker_counts` (per view), `sheet` ({file, width, height, columns, rows, tiles}).",
            capture,
        )
        .gpu()
        .varying(),
        CommandSpec::new(
            "locate",
            "What is at a pixel of a capture view: the semantic part under it, its surface point in world space, and the nearest landmarks, joints and stations with their distances.",
            vec![
                creature_param(),
                def("view", Ty::Str, "three-quarter-front", "A capture view: front, rear, left, right, three-quarter-front, three-quarter-rear, top, face-front, face-three-quarter, face-side, extremities-fore-paw, extremities-hind-paw, extremities-tail-root or extremities-ear."),
                opt("camera", Ty::Json, "An explicit camera (as in a capture manifest's `camera`); replaces `view`."),
                req("x", Ty::U64, "Pixel column, 0 at the left, in an image of `width` x `height`."),
                req("y", Ty::U64, "Pixel row, 0 at the top."),
                opt("focus", Ty::Str, "Frame the view on this part as `capture --focus` does."),
                def("width", Ty::U64, "560", "Image width of the capture the pixel refers to."),
                def("height", Ty::U64, "480", "Image height of the capture the pixel refers to."),
                def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
                def("texture_size", Ty::U64, "1024", "Baked texture size (16..4096)."),
                opt("tick", Ty::U64, "Developmental tick, as in `capture`."),
                art_param(),
            ],
            "`pixel`, `part` (semantic id under the pixel, null on background), `part_info` (level, class, parent), `nearby_part` (a part within 3 px when the pixel is background), `surface_part`, `world` (surface point, metres), `distance_from_camera`, `nearest` ({landmarks, joints, stations}: up to 3 each, with `code`, `name`, `pixel`, `distance_px`, `distance_m`, `visible`), plus `view`, `camera`, `width`, `height`.",
            locate,
        )
        .gpu()
        .varying(),
    ]
}
