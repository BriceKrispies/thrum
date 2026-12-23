//! Tool family: reference images, annotations, comparison and bounded fitting.
//!
//! Every comparison renders the creature in its REST pose at the origin, alone, so results are
//! reproducible and independent of what the simulation is doing. Fitting never touches the live
//! creature: it stores a candidate that `reference.retain` applies as a new revision.
use crate::session::{LoadedReference, Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use thrum_core::blueprint::Severity;
use thrum_core::camera::{Camera, VIEW_NAMES};
use thrum_core::def::CreatureDef;
use thrum_core::skeleton::Skeleton;
use thrum_core::{Mat4, Vec3};
use thrum_reference::{
    alignment_score, annotated_regions, color_compare, diff_image, draw_annotations, draw_landmark_errors, fit, landmark_errors, mean_landmark_error, overlay,
    proportion_diff, region_grid, side_by_side, silhouette_metrics, Annotation, ColorDiff, FitConfig, FitEvaluator, FitParam, FitScore, LandmarkError, Mask,
    MaskSource, Mismatch, ReferenceError, ReferenceSet, ReferenceView, SilhouetteMetrics,
};
use thrum_render::RenderMode;
use thrum_sim::{ApplyError, CreatureAssets};

const NOT_QUALITY: &str = "Image agreement is not artistic quality; review the renders.";
const VIOLATION_SCORE: f32 = -1.0e6;
const DEFAULT_FIT_NAMES: [&str; 22] = [
    "length",
    "width",
    "height",
    "size",
    "depth",
    "upper",
    "lower",
    "thickness",
    "paw",
    "base",
    "tip",
    "radius",
    "chest",
    "belly",
    "hip",
    "scale",
    "splay_deg",
    "pitch_deg",
    "lift_deg",
    "curl_deg",
    "spacing",
    "cheek",
];

/// An open or decided fit candidate.
pub struct FitRecord {
    pub creature: String,
    pub set: String,
    pub base_revision: String,
    pub values: BTreeMap<String, f32>,
    /// `pending`, `retained` or `rejected`.
    pub status: String,
    /// The full tool result returned by `reference.fit`.
    pub result: Value,
}

// ---------------------------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------------------------

fn ser<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn ref_err(e: ReferenceError) -> ToolError {
    ToolError::invalid(e.to_string())
}

fn save_png(img: &image::RgbaImage, path: &Path) -> Result<(), ToolError> {
    img.save(path).map_err(|e| ToolError::failed(format!("cannot write {}: {e}", path.display())))
}

fn notes_with(mut notes: Vec<String>) -> Vec<String> {
    if !notes.iter().any(|n| n == NOT_QUALITY) {
        notes.push(NOT_QUALITY.to_string());
    }
    notes
}

fn apply_err(s: &mut Session, source: &str, e: ApplyError) -> ToolError {
    s.fail_validation(source, e.errors.clone());
    ToolError::failed(format!("definition rejected; the previous revision keeps running: {}", e.errors.join("; ")))
        .with(json!({"errors": e.errors, "issues": e.issues}))
}

fn lookup<'a>(s: &'a Session, id: &str) -> Result<&'a LoadedReference, ToolError> {
    s.references.get(id).ok_or_else(|| {
        ToolError::invalid(format!("unknown reference set `{id}`; loaded: {:?}; call `reference.load`", s.references.keys().collect::<Vec<_>>()))
    })
}

fn base_dir_of(path: &Path) -> PathBuf {
    path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
}

/// Apply `f` to a copy of the set, validate it, write it to its file and commit it.
fn edit_set<R>(s: &mut Session, id: &str, f: impl FnOnce(&mut ReferenceSet) -> Result<R, ToolError>) -> Result<R, ToolError> {
    let lr = lookup(s, id)?;
    let path = lr.path.clone();
    let mut set = lr.set.clone();
    let out = f(&mut set)?;
    if let Err(problems) = set.validate() {
        return Err(ToolError::invalid(format!("reference set would be invalid: {}", problems.join("; "))).with(json!({"errors": problems})));
    }
    set.save(&path).map_err(|e| ToolError::failed(format!("cannot save {}: {e}", path.display())))?;
    if let Some(lr) = s.references.get_mut(id) {
        lr.set = set;
    }
    Ok(out)
}

/// A view with its reference image and reference mask, cloned out of the session.
#[derive(Clone)]
struct ViewCtx {
    view: ReferenceView,
    image: image::RgbaImage,
    mask: Mask,
}

fn view_inputs(s: &Session, set_id: &str, view_id: &str) -> Result<ViewCtx, ToolError> {
    let lr = lookup(s, set_id)?;
    let view = lr
        .set
        .view(view_id)
        .ok_or_else(|| {
            ToolError::invalid(format!("set `{set_id}` has no view `{view_id}`; views: {:?}", lr.set.views.iter().map(|v| &v.id).collect::<Vec<_>>()))
        })?
        .clone();
    let image = lr.images.get(view_id).ok_or_else(|| ToolError::failed(format!("view `{view_id}` has no loaded image")))?.clone();
    let mask = Mask::for_view(&view, &image, &base_dir_of(&lr.path)).map_err(|e| ToolError::failed(format!("reference mask for view `{view_id}`: {e}")))?;
    Ok(ViewCtx { view, image, mask })
}

fn contexts(s: &Session, set_id: &str, views: &Option<Vec<String>>) -> Result<Vec<ViewCtx>, ToolError> {
    let ids: Vec<String> = match views {
        Some(v) if !v.is_empty() => v.clone(),
        _ => lookup(s, set_id)?.set.views.iter().map(|v| v.id.clone()).collect(),
    };
    if ids.is_empty() {
        return Err(ToolError::invalid(format!("reference set `{set_id}` has no views")));
    }
    ids.iter().map(|v| view_inputs(s, set_id, v)).collect()
}

/// Resolve a landmark target against the rest skeleton: attachment, then bone head.
fn resolver(skeleton: &Skeleton) -> impl Fn(&str) -> Option<Vec3> + '_ {
    move |name: &str| {
        if let Some(a) = skeleton.attachment(name) {
            return skeleton.rest_world.get(a.bone as usize).map(|x| x.point(a.offset));
        }
        skeleton.bone_index(name).and_then(|i| skeleton.rest_world.get(i)).map(|x| x.t)
    }
}

fn rest_bounds(assets: &CreatureAssets) -> (Vec3, Vec3) {
    assets.mesh.bounds()
}

/// A named view framed orthographically on the box.
fn framed_camera(name: &str, lo: Vec3, hi: Vec3) -> Result<Camera, ToolError> {
    let mut c = Camera::named(name, lo, hi).ok_or_else(|| ToolError::invalid(format!("unknown view `{name}`; known: {VIEW_NAMES:?}")))?;
    c.ortho_half_height = Some(1.0);
    c.frame(lo, hi);
    Ok(c)
}

/// A camera from a named view string (needs the creature's rest bounds) or a camera object.
fn camera_from(s: &Session, v: &Value, creature: &Option<String>) -> Result<Camera, ToolError> {
    match v {
        Value::String(name) => {
            let id = s.pick(creature).map_err(|e| ToolError::invalid(format!("a named camera is framed on a creature's rest bounds: {}", e.message)))?;
            let (lo, hi) = rest_bounds(&s.creature(&id)?.assets);
            framed_camera(name, lo, hi)
        }
        other => serde_json::from_value(other.clone()).map_err(|e| ToolError::invalid(format!("camera: {e}"))),
    }
}

fn mask_from(v: &Value) -> Result<MaskSource, ToolError> {
    serde_json::from_value(v.clone()).map_err(|e| ToolError::invalid(format!("mask: {e}")))
}

// ---------------------------------------------------------------------------------------------
// Installing sets
// ---------------------------------------------------------------------------------------------

/// Install (or replace) a reference set in the session: validates it, loads each view's image
/// (path relative to the set file's directory), checks the size against the view and stores it
/// under `set.id`. Returns a JSON summary.
pub fn install_set(s: &mut Session, path: &Path, mut set: ReferenceSet) -> Result<Value, ToolError> {
    if set.id.trim().is_empty() {
        return Err(ToolError::invalid("reference set id is empty"));
    }
    if let Err(problems) = set.validate() {
        return Err(ToolError::invalid(format!("invalid reference set: {}", problems.join("; "))).with(json!({"errors": problems})));
    }
    let dir = base_dir_of(path);
    let mut images = BTreeMap::new();
    let mut errors = Vec::new();
    for view in &mut set.views {
        let full = dir.join(&view.image_path);
        let img = match image::open(&full) {
            Ok(i) => i.to_rgba8(),
            Err(e) => {
                errors.push(format!("view `{}`: cannot read image {}: {e}", view.id, full.display()));
                continue;
            }
        };
        if view.width == 0 || view.height == 0 {
            view.width = img.width();
            view.height = img.height();
        } else if (view.width, view.height) != img.dimensions() {
            errors.push(format!("view `{}`: image is {}x{} but the view says {}x{}", view.id, img.width(), img.height(), view.width, view.height));
            continue;
        }
        images.insert(view.id.clone(), img);
    }
    if !errors.is_empty() {
        s.fail_validation(&path.display().to_string(), errors.clone());
        return Err(ToolError::failed(format!("reference set `{}` rejected: {}", set.id, errors.join("; "))).with(json!({"errors": errors})));
    }
    let summary = json!({
        "id": set.id,
        "path": path,
        "views": set.views.iter().map(|v| json!({"id": v.id, "image": v.image_path, "width": v.width, "height": v.height, "opacity": v.opacity, "annotations": v.annotations.len()})).collect::<Vec<_>>(),
    });
    s.references.insert(set.id.clone(), LoadedReference { path: path.to_path_buf(), set, images });
    Ok(summary)
}

// ---------------------------------------------------------------------------------------------
// Per-view evaluation shared by evaluate, fit, register and compare
// ---------------------------------------------------------------------------------------------

struct ViewEval {
    metrics: SilhouetteMetrics,
    model_mask: Mask,
    model_sil: image::RgbaImage,
    model_img: Option<image::RgbaImage>,
    colors: Vec<ColorDiff>,
    landmarks: Vec<LandmarkError>,
    landmark_mean: Option<f32>,
    score: f32,
}

/// Render `assets` in the rest pose through the view's camera and compare with the reference.
/// With `want_color` a lit render is made as well and colours are compared.
fn evaluate_assets(s: &mut Session, def: &CreatureDef, assets: &CreatureAssets, ctx: &ViewCtx, want_color: bool) -> Result<ViewEval, ToolError> {
    let (w, h) = (ctx.view.width, ctx.view.height);
    let model_sil = s.render_assets_rest(def, assets, ctx.view.camera, RenderMode::Silhouette, w, h)?;
    let model_mask = Mask::from_luma(&model_sil, 127);
    let metrics = silhouette_metrics(&ctx.mask, &model_mask).map_err(|e| ToolError::failed(format!("view `{}`: {e}", ctx.view.id)))?;
    let resolve = resolver(&assets.skeleton);
    let landmarks = landmark_errors(&ctx.view, &ctx.view.camera, &resolve);
    let landmark_mean = mean_landmark_error(&landmarks);
    let diag = ((w * w + h * h) as f32).sqrt();
    let score = alignment_score(&metrics, landmark_mean, diag);
    let (model_img, colors) = if want_color {
        let img = s.render_assets_rest(def, assets, ctx.view.camera, RenderMode::Lit, w, h)?;
        let colors = color_compare(&ctx.view, &ctx.image, &img, &ctx.mask, &model_mask);
        (Some(img), colors)
    } else {
        (None, Vec::new())
    };
    Ok(ViewEval { metrics, model_mask, model_sil, model_img, colors, landmarks, landmark_mean, score })
}

fn diagnosis_text(d: Mismatch) -> &'static str {
    match d {
        Mismatch::Aligned => "silhouette agrees with the reference",
        Mismatch::CameraMisalignment => {
            "the shapes agree once translation and scale are removed: likely camera registration rather than geometry (try reference.register_camera)"
        }
        Mismatch::GeometryMismatch => "the shapes still differ after alignment: geometry mismatch, not camera placement",
        Mismatch::Both => "both the camera registration and the geometry disagree with the reference",
    }
}

fn region_hint(diff: f32) -> &'static str {
    if diff > 0.0 {
        "the model has excess material in this region"
    } else {
        "the model is missing material in this region"
    }
}

fn simple_scores(ev: &ViewEval) -> Value {
    json!({"score": ev.score, "iou": ev.metrics.iou, "boundary_mean_px": ev.metrics.boundary_mean, "landmark_px": ev.landmark_mean, "diagnosis": ser(&ev.metrics.diagnosis)})
}

fn mean(v: impl Iterator<Item = f32>) -> f32 {
    let (sum, n) = v.fold((0.0f32, 0usize), |(a, n), x| (a + x, n + 1));
    if n == 0 {
        0.0
    } else {
        sum / n as f32
    }
}

// ---------------------------------------------------------------------------------------------
// reference.load / list / get / annotate / remove_annotation / set_view
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize, JsonSchema)]
struct LoadView {
    /// View id, unique within the set (for example `side`).
    id: String,
    /// Reference image path (PNG or JPEG); relative paths resolve against the session root.
    image: String,
    /// A named view (`front`, `side`, `rear`, `three_quarter`, `top`) framed orthographically on the
    /// creature's rest bounds, or a full camera object. Default: the view id when it is a named view,
    /// else `side`. Registered more precisely by `reference.register_camera`.
    camera: Option<Value>,
    /// How the foreground is found: an object such as `{"type":"alpha","threshold":8}`,
    /// `{"type":"background","color":[255,255,255],"tolerance":12}`, `{"type":"contour","annotation":"id"}`
    /// or `{"type":"file","path":"mask.png"}`. Default alpha with threshold 8.
    mask: Option<Value>,
    /// Overlay opacity in [0, 1] (default 0.5).
    opacity: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
struct Load {
    /// An existing reference set JSON file. Give this, or `id` with `views`.
    path: Option<String>,
    /// Id for a new set (inline form).
    id: Option<String>,
    /// The views of a new set (inline form).
    views: Option<Vec<LoadView>>,
    /// Creature whose rest bounds frame named cameras (default: the only loaded creature, if any).
    creature: Option<String>,
    /// Where to write the new set file (default `references/<id>.reference.json` under the output directory).
    save_path: Option<String>,
}

fn load(s: &mut Session, p: Load) -> ToolResult {
    let (path, set) = match (&p.path, &p.id) {
        (Some(path), _) => {
            let full = s.in_path(path);
            let set = ReferenceSet::load(&full).map_err(|e| ToolError::invalid(format!("{}: {e}", full.display())))?;
            (full, set)
        }
        (None, Some(id)) => {
            let views = p.views.as_ref().filter(|v| !v.is_empty()).ok_or_else(|| ToolError::invalid("an inline set needs at least one entry in `views`"))?;
            let save = match &p.save_path {
                Some(sp) => s.out_path(sp)?,
                None => s.out_path(&format!("references/{id}.reference.json"))?,
            };
            let set_dir = base_dir_of(&save);
            let bounds = match s.pick(&p.creature) {
                Ok(cid) => rest_bounds(&s.creature(&cid)?.assets),
                Err(e) if p.creature.is_some() => return Err(e),
                Err(_) => (Vec3::new(-0.3, 0.0, -0.3), Vec3::new(0.3, 0.45, 0.3)),
            };
            let mut out = Vec::new();
            for v in views {
                let camera = match &v.camera {
                    None | Some(Value::Null) => {
                        let name = if VIEW_NAMES.contains(&v.id.as_str()) { v.id.as_str() } else { "side" };
                        framed_camera(name, bounds.0, bounds.1)?
                    }
                    Some(Value::String(name)) => framed_camera(name, bounds.0, bounds.1)?,
                    Some(obj) => serde_json::from_value(obj.clone()).map_err(|e| ToolError::invalid(format!("view `{}` camera: {e}", v.id)))?,
                };
                let mask = match &v.mask {
                    None | Some(Value::Null) => MaskSource::Alpha { threshold: 8 },
                    Some(m) => mask_from(m)?,
                };
                let img_full = s.in_path(&v.image);
                let image_path = match img_full.strip_prefix(&set_dir) {
                    Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
                    Err(_) => img_full.to_string_lossy().to_string(),
                };
                out.push(ReferenceView {
                    id: v.id.clone(),
                    image_path,
                    width: 0,
                    height: 0,
                    camera,
                    opacity: v.opacity.unwrap_or(0.5),
                    mask,
                    annotations: Vec::new(),
                });
            }
            (save, ReferenceSet { format_version: thrum_core::FORMAT_VERSION, id: id.clone(), views: out })
        }
        (None, None) => return Err(ToolError::invalid("give `path` (an existing set file) or `id` with `views`")),
    };
    let id = set.id.clone();
    let mut summary = install_set(s, &path, set)?;
    if p.path.is_none() {
        let stored = lookup(s, &id)?.set.clone();
        stored.save(&path).map_err(|e| ToolError::failed(format!("cannot save {}: {e}", path.display())))?;
        summary["saved"] = json!(path);
    }
    s.watch(&path, "reference")?;
    Ok(summary)
}

fn list(s: &mut Session, _p: crate::session::NoParams) -> ToolResult {
    let sets: Vec<Value> = s
        .references
        .values()
        .map(|lr| {
            json!({
                "id": lr.set.id,
                "path": lr.path,
                "views": lr.set.views.iter().map(|v| json!({"id": v.id, "width": v.width, "height": v.height, "annotations": v.annotations.len()})).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(json!({"sets": sets}))
}

#[derive(Deserialize, JsonSchema)]
struct SetRef {
    /// Reference set id.
    set: String,
}

fn get(s: &mut Session, p: SetRef) -> ToolResult {
    Ok(ser(&lookup(s, &p.set)?.set))
}

#[derive(Deserialize, JsonSchema)]
struct Annotate {
    /// Reference set id.
    set: String,
    /// View id.
    view: String,
    /// The annotation: `{id, label, kind: {type: landmark|contour|guide|boundary|region, ...}}`. Coordinates are
    /// pixels with the origin top-left. A landmark's `target` names an attachment or bone of the creature.
    /// An annotation with an existing id replaces it.
    annotation: Value,
}

fn annotate(s: &mut Session, p: Annotate) -> ToolResult {
    let a: Annotation = serde_json::from_value(p.annotation).map_err(|e| ToolError::invalid(format!("annotation: {e}")))?;
    let id = a.id.clone();
    let count = edit_set(s, &p.set, |set| {
        set.upsert_annotation(&p.view, a).map_err(ref_err)?;
        Ok(set.view(&p.view).map(|v| v.annotations.len()).unwrap_or(0))
    })?;
    Ok(json!({"set": p.set, "view": p.view, "annotation": id, "annotations": count, "saved": lookup(s, &p.set)?.path}))
}

#[derive(Deserialize, JsonSchema)]
struct RemoveAnnotation {
    /// Reference set id.
    set: String,
    /// View id.
    view: String,
    /// Annotation id to remove.
    id: String,
}

fn remove_annotation(s: &mut Session, p: RemoveAnnotation) -> ToolResult {
    let removed = edit_set(s, &p.set, |set| set.remove_annotation(&p.view, &p.id).map_err(ref_err))?;
    if !removed {
        return Err(ToolError::invalid(format!("view `{}` has no annotation `{}`", p.view, p.id)));
    }
    Ok(json!({"set": p.set, "view": p.view, "removed": p.id}))
}

#[derive(Deserialize, JsonSchema)]
struct SetView {
    /// Reference set id.
    set: String,
    /// View id.
    view: String,
    /// Overlay opacity in [0, 1].
    opacity: Option<f32>,
    /// A mask source object (see `reference.load`).
    mask: Option<Value>,
    /// A named view framed on the creature's rest bounds, or a full camera object.
    camera: Option<Value>,
    /// Creature that frames a named camera (default: the only loaded creature).
    creature: Option<String>,
}

fn set_view(s: &mut Session, p: SetView) -> ToolResult {
    let mask = p.mask.as_ref().map(mask_from).transpose()?;
    let camera = match &p.camera {
        Some(c) => Some(camera_from(s, c, &p.creature)?),
        None => None,
    };
    let view = edit_set(s, &p.set, |set| {
        let v = set.view_mut(&p.view).ok_or_else(|| ToolError::invalid(format!("unknown view `{}`", p.view)))?;
        if let Some(o) = p.opacity {
            v.opacity = o;
        }
        if let Some(m) = mask {
            v.mask = m;
        }
        if let Some(c) = camera {
            v.camera = c;
        }
        Ok(ser(v))
    })?;
    Ok(json!({"set": p.set, "view": view}))
}

// ---------------------------------------------------------------------------------------------
// reference.register_camera
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize, JsonSchema)]
struct RegisterCamera {
    /// Reference set id.
    set: String,
    /// View id.
    view: String,
    /// Creature to register against (default: the only loaded creature).
    creature: Option<String>,
    /// A named view or full camera object to start from (default: the view's current camera).
    camera: Option<Value>,
    /// Refine position and scale automatically against the reference silhouette (default true).
    auto: Option<bool>,
    /// Maximum refinement iterations (default 5).
    iterations: Option<u32>,
}

fn metres_per_pixel(c: &Camera, height_px: f32) -> f32 {
    match c.ortho_half_height {
        Some(h) => 2.0 * h / height_px,
        None => 2.0 * c.distance * (c.fov_y * 0.5).tan() / height_px,
    }
}

/// Continuous-pixel centre and height of an inclusive bbox.
fn bbox_centre_height(b: [u32; 4]) -> ([f32; 2], f32) {
    ([(b[0] + b[2] + 1) as f32 * 0.5, (b[1] + b[3] + 1) as f32 * 0.5], (b[3] - b[1] + 1) as f32)
}

fn metric_summary(m: &SilhouetteMetrics) -> Value {
    json!({"iou": m.iou, "aligned_iou": m.aligned_iou, "bbox_center_offset_px": m.bbox_center_offset, "bbox_scale": m.bbox_scale, "diagnosis": ser(&m.diagnosis)})
}

fn register_camera(s: &mut Session, p: RegisterCamera) -> ToolResult {
    let auto = p.auto.unwrap_or(true);
    let ctx = view_inputs(s, &p.set, &p.view)?;
    let mut cam = match &p.camera {
        Some(c) => camera_from(s, c, &p.creature)?,
        None => ctx.view.camera,
    };
    let mut result = json!({"set": p.set, "view": p.view});
    let mut notes = vec![
        "Registration aligns position and scale only; it does not solve rotation or lens. Choose the view direction (yaw, pitch) and field of view yourself."
            .to_string(),
    ];
    if auto {
        let id = s.pick(&p.creature)?;
        let c = s.creature(&id)?;
        let (def, assets) = (c.def.clone(), c.assets.clone());
        let (w, h) = (ctx.view.width, ctx.view.height);
        let (wf, hf) = (w as f32, h as f32);
        let render_mask = |s: &mut Session, cam: Camera| -> Result<Mask, ToolError> {
            let img = s.render_assets_rest(&def, &assets, cam, RenderMode::Silhouette, w, h)?;
            Ok(Mask::from_luma(&img, 127))
        };
        let before_mask = render_mask(s, cam)?;
        let before = silhouette_metrics(&ctx.mask, &before_mask).map_err(|e| ToolError::failed(e.to_string()))?;
        let iterations = p.iterations.unwrap_or(5).clamp(1, 20);
        let mut used = 0u32;
        let mut converged = false;
        let Some(rb) = ctx.mask.bbox() else {
            return Err(ToolError::failed(format!("the reference mask of view `{}` is empty; fix the mask source first", p.view)));
        };
        let (rc, rh) = bbox_centre_height(rb);
        for _ in 0..iterations {
            let mm = render_mask(s, cam)?;
            let Some(mb) = mm.bbox() else {
                notes.push("The model silhouette is empty in this camera (the creature is out of view); registration stopped.".to_string());
                break;
            };
            let (mc, mh) = bbox_centre_height(mb);
            let offset = ((mc[0] - rc[0]).powi(2) + (mc[1] - rc[1]).powi(2)).sqrt();
            let ratio = (mh / rh).clamp(0.25, 4.0);
            if offset < 1.0 && (ratio - 1.0).abs() < 0.005 {
                converged = true;
                break;
            }
            // Scale about the target first: the model's centre then moves towards/away from the image centre.
            match cam.ortho_half_height {
                Some(hh) => cam.ortho_half_height = Some((hh * ratio).max(1e-4)),
                None => cam.distance = (cam.distance * ratio).max(1e-3),
            }
            let c0 = [wf * 0.5, hf * 0.5];
            let predicted = [c0[0] + (mc[0] - c0[0]) / ratio, c0[1] + (mc[1] - c0[1]) / ratio];
            let (dx, dy) = (rc[0] - predicted[0], rc[1] - predicted[1]);
            let inv: Mat4 = cam.view().inverse();
            let right = inv.x_axis.truncate();
            let up = inv.y_axis.truncate();
            let mpp = metres_per_pixel(&cam, hf);
            // The scene moves right when the camera target moves left, and down when it moves up.
            cam.target += -right * (dx * mpp) + up * (dy * mpp);
            used += 1;
        }
        let after_mask = render_mask(s, cam)?;
        let after = silhouette_metrics(&ctx.mask, &after_mask).map_err(|e| ToolError::failed(e.to_string()))?;
        if !converged && after.iou < before.iou {
            notes.push(
                "Registration did not improve the silhouette overlap; the camera direction or the model proportions probably disagree with the reference."
                    .to_string(),
            );
        }
        result["before"] = metric_summary(&before);
        result["after"] = metric_summary(&after);
        result["iterations_used"] = json!(used);
        result["converged"] = json!(converged);
    }
    edit_set(s, &p.set, |set| {
        if let Some(v) = set.view_mut(&p.view) {
            v.camera = cam;
        }
        Ok(())
    })?;
    result["camera"] = ser(&cam);
    result["notes"] = json!(notes_with(notes));
    Ok(result)
}

// ---------------------------------------------------------------------------------------------
// reference.evaluate
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize, JsonSchema)]
struct Evaluate {
    /// Reference set id.
    set: String,
    /// Creature to evaluate (default: the only loaded creature). Evaluated in its rest pose at the origin.
    creature: Option<String>,
    /// View ids to evaluate (default: all views of the set).
    views: Option<Vec<String>>,
    /// Output directory for the comparison images (default `reference/<set>`).
    dir: Option<String>,
    /// Write the comparison images (default true).
    write_images: Option<bool>,
}

fn evaluate(s: &mut Session, p: Evaluate) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let ctxs = contexts(s, &p.set, &p.views)?;
    let c = s.creature(&id)?;
    let (def, assets) = (c.def.clone(), c.assets.clone());
    let dir = p.dir.clone().unwrap_or_else(|| format!("reference/{}", p.set));
    let write = p.write_images.unwrap_or(true);
    let mut views_out = Vec::new();
    let mut scores: Vec<(String, f32)> = Vec::new();
    for ctx in &ctxs {
        let ev = evaluate_assets(s, &def, &assets, ctx, true)?;
        let model_img = ev.model_img.clone().unwrap_or_else(|| ev.model_sil.clone());
        let profile = proportion_diff(&ctx.mask, &ev.model_mask, 12);
        let grid = region_grid(&ctx.mask, &ev.model_mask, 4, 4);
        let mut ranked: Vec<&thrum_reference::RegionCell> = grid.iter().collect();
        ranked.sort_by(|a, b| b.diff.abs().partial_cmp(&a.diff.abs()).unwrap_or(std::cmp::Ordering::Equal));
        let worst: Vec<Value> = ranked
            .iter()
            .take(3)
            .map(|c| json!({"col": c.col, "row": c.row, "rect": c.rect, "diff": c.diff, "reference_cover": c.reference_cover, "model_cover": c.model_cover, "hint": region_hint(c.diff)}))
            .collect();
        let regions = annotated_regions(&ctx.view, &ctx.mask, &ev.model_mask);
        let mut images = Value::Null;
        if write {
            let vd = format!("{dir}/{}", ctx.view.id);
            let put = |name: &str, img: &image::RgbaImage| -> Result<PathBuf, ToolError> {
                let path = s.out_path(&format!("{vd}/{name}.png"))?;
                save_png(img, &path)?;
                Ok(path)
            };
            let mut annotated = model_img.clone();
            draw_annotations(&mut annotated, &ctx.view.annotations);
            draw_landmark_errors(&mut annotated, &ev.landmarks);
            images = json!({
                "model": put("model", &model_img)?,
                "model_silhouette": put("model_silhouette", &ev.model_sil)?,
                "reference_mask": put("reference_mask", &ctx.mask.to_image())?,
                "diff": put("diff", &diff_image(&ctx.mask, &ev.model_mask))?,
                "overlay": put("overlay", &overlay(&model_img, &ctx.image, ctx.view.opacity))?,
                "side_by_side": put("side_by_side", &side_by_side(&model_img, &ctx.image))?,
                "annotated": put("annotated", &annotated)?,
            });
        }
        scores.push((ctx.view.id.clone(), ev.score));
        views_out.push(json!({
            "view": ctx.view.id,
            "alignment_score": ev.score,
            "silhouette": ser(&ev.metrics),
            "diagnosis": ser(&ev.metrics.diagnosis),
            "diagnosis_text": diagnosis_text(ev.metrics.diagnosis),
            "proportions": ser(&profile),
            "regions": ser(&grid),
            "worst_regions": worst,
            "annotated_regions": ser(&regions),
            "landmarks": {"errors": ser(&ev.landmarks), "mean_px": ev.landmark_mean},
            "color": ser(&ev.colors),
            "images": images,
        }));
    }
    let score = mean(scores.iter().map(|(_, v)| *v));
    let worst_view = scores.iter().min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)).map(|(v, _)| v.clone());
    let mut result = json!({
        "set": p.set,
        "creature": id,
        "pose": "rest pose at the origin",
        "score": score,
        "worst_view": worst_view,
        "views": views_out,
    });
    let mut notes = vec!["Compared in the rest pose at the origin, so results do not depend on the simulation state.".to_string()];
    if ctxs.len() == 1 {
        result["single_view_warning"] = json!("one view cannot determine hidden geometry; depth along the view axis is unconstrained");
        notes.push("Only one view was evaluated.".to_string());
    }
    result["notes"] = json!(notes_with(notes));
    Ok(result)
}

// ---------------------------------------------------------------------------------------------
// reference.fit / candidates / retain / reject
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize, JsonSchema)]
struct Fit {
    /// Reference set id.
    set: String,
    /// Creature to fit (default: the only loaded creature). It is never modified by this tool.
    creature: Option<String>,
    /// Parameter paths to tune: morphology `<part>.<param>` for part-based creatures, or `gen.genome.<trait>`
    /// for generated ones (`gen.material.*` does not change the silhouette and is refused). Default: the
    /// size-like parameters (length, width, height, thickness, radius and similar), at most 24 in definition
    /// order; for a generated creature, its `gen.genome.*` parameters with those names.
    params: Option<Vec<String>>,
    /// View ids to fit against (default: all views).
    views: Option<Vec<String>>,
    /// Maximum evaluations including the initial one (default 60, at most 400).
    max_evals: Option<usize>,
    /// First step as a fraction of each parameter's range (default 0.2).
    initial_step: Option<f32>,
    /// The search stops when the step falls below this fraction (default 0.02).
    min_step: Option<f32>,
    /// Meshing cell size in metres used while searching, coarser than the live creature for speed
    /// (default 0.0075, clamped to [0.004, 0.02]). The before/after renders use the definition's own cell size.
    fit_cell_size: Option<f32>,
    /// Output directory (default `reference/<set>/fit_<n>`).
    dir: Option<String>,
}

fn apply_values(def: &mut CreatureDef, values: &BTreeMap<String, f32>) -> Result<(), String> {
    for (path, v) in values {
        def.set_param(path, *v).map_err(|e| format!("{path}: {e}"))?;
    }
    Ok(())
}

/// A scratch creature built from `def` at the origin. Generated creatures are evaluated through
/// one: their `gen.*` values are applied with `Creature::set_param`, which regenerates the stages
/// whose inputs changed. The live creature is never touched.
fn scratch_creature(s: &Session, def: &CreatureDef) -> Result<thrum_sim::Creature, ToolError> {
    thrum_sim::Creature::new_in(def.clone(), Vec3::ZERO, 0.0, s.world.asset_root()).map_err(|e| ToolError::failed(e.errors.join("; ")))
}

struct SilhouetteFit<'a> {
    s: &'a mut Session,
    base: CreatureDef,
    views: Vec<ViewCtx>,
    cell: f32,
    warnings: BTreeSet<String>,
    /// Set for generated creatures; the candidate values are applied to it.
    scratch: Option<thrum_sim::Creature>,
    /// The values the scratch creature currently holds, so unchanged ones are not re-applied.
    last: BTreeMap<String, f32>,
}

impl FitEvaluator for SilhouetteFit<'_> {
    fn evaluate(&mut self, values: &BTreeMap<String, f32>) -> Result<FitScore, String> {
        let violating = |violations: Vec<String>| FitScore { score: VIOLATION_SCORE, violations, metrics: BTreeMap::new() };
        let (def, assets) = if let Some(sc) = self.scratch.as_mut() {
            for (path, v) in values {
                if self.last.get(path).map(|l| (l - v).abs() <= 1e-7).unwrap_or(false) {
                    continue;
                }
                if let Err(e) = sc.set_param(path, *v, "fit") {
                    return Ok(violating(vec![format!("{path}: {}", e.errors.join("; "))]));
                }
                self.last.insert(path.clone(), *v);
            }
            (sc.def.clone(), sc.assets.clone())
        } else {
            let mut def = self.base.clone();
            if let Err(e) = apply_values(&mut def, values) {
                return Ok(violating(vec![e]));
            }
            def.morphology.cell_size = self.cell;
            let assets = match CreatureAssets::build(&def, &mut BTreeMap::new()) {
                Ok(a) => a,
                Err(e) => return Ok(violating(e.errors)),
            };
            (def, assets)
        };
        for i in &assets.blueprint.issues {
            if i.severity == Severity::Warning {
                self.warnings.insert(format!("{}: {} ({})", i.code, i.message, i.part));
            }
        }
        let mut metrics = BTreeMap::new();
        let mut scores = Vec::new();
        let mut ious = Vec::new();
        let mut landmarks = Vec::new();
        for ctx in &self.views {
            let ev = evaluate_assets(self.s, &def, &assets, ctx, false).map_err(|e| e.message)?;
            metrics.insert(format!("iou.{}", ctx.view.id), ev.metrics.iou);
            metrics.insert(format!("boundary_mean.{}", ctx.view.id), ev.metrics.boundary_mean);
            ious.push(ev.metrics.iou);
            if let Some(l) = ev.landmark_mean {
                landmarks.push(l);
            }
            scores.push(ev.score);
        }
        metrics.insert("iou".to_string(), mean(ious.into_iter()));
        if !landmarks.is_empty() {
            metrics.insert("landmark_px".to_string(), mean(landmarks.into_iter()));
        }
        Ok(FitScore { score: mean(scores.into_iter()), violations: Vec::new(), metrics })
    }
}

fn changes_between(from: &BTreeMap<String, f32>, to: &BTreeMap<String, f32>) -> Vec<Value> {
    to.iter()
        .filter_map(|(path, v)| {
            let f = from.get(path).copied().unwrap_or(*v);
            ((f - v).abs() > 1e-7).then(|| json!({"path": path, "from": f, "to": v}))
        })
        .collect()
}

fn fit_tool(s: &mut Session, p: Fit) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let c = s.creature(&id)?;
    let (def, assets) = (c.def.clone(), c.assets.clone());
    let base_revision = c.revisions.head().id.clone();
    let ctxs = contexts(s, &p.set, &p.views)?;

    let generated = def.generator.is_some();
    let infos = if generated {
        let live = s.world.creature_mut(&id).ok_or_else(|| ToolError::invalid("unknown creature"))?;
        live.param_infos().map_err(|e| ToolError::failed(e.errors.join("; ")))?
    } else {
        def.morph_params()
    };
    let selected: Vec<_> = match &p.params {
        Some(paths) if !paths.is_empty() => {
            let mut v = Vec::new();
            for path in paths {
                if generated && path.starts_with("gen.material.") {
                    return Err(ToolError::invalid(format!(
                        "`{path}`: material parameters do not change the silhouette; fit `gen.genome.*` parameters instead"
                    )));
                }
                let info = infos.iter().find(|i| &i.path == path).ok_or_else(|| {
                    ToolError::invalid(format!(
                        "unknown {} parameter `{path}`; examples: {:?}",
                        if generated { "generator" } else { "morphology" },
                        infos.iter().take(12).map(|i| &i.path).collect::<Vec<_>>()
                    ))
                })?;
                v.push(info.clone());
            }
            v
        }
        _ => {
            let named = |i: &&thrum_core::def::ParamInfo| i.path.rsplit('.').next().map(|n| DEFAULT_FIT_NAMES.contains(&n)).unwrap_or(false);
            let genome = |i: &&thrum_core::def::ParamInfo| i.path.starts_with("gen.genome.");
            let mut v: Vec<_> = infos.iter().filter(|i| !generated || genome(i)).filter(named).take(24).cloned().collect();
            if v.is_empty() && generated {
                v = infos.iter().filter(genome).take(24).cloned().collect();
            }
            v
        }
    };
    if selected.is_empty() {
        return Err(ToolError::invalid("no tunable parameters selected; pass `params` explicitly"));
    }
    let fit_params: Vec<FitParam> = selected.iter().map(|i| FitParam { path: i.path.clone(), value: i.value, min: i.min, max: i.max }).collect();
    let defaults = FitConfig::default();
    let cfg = FitConfig {
        max_evals: p.max_evals.unwrap_or(defaults.max_evals).clamp(1, 400),
        initial_step: p.initial_step.unwrap_or(defaults.initial_step),
        min_step: p.min_step.unwrap_or(defaults.min_step),
        ..defaults
    };
    let cell = p.fit_cell_size.unwrap_or(0.0075).clamp(0.004, 0.02);
    let n = s.fits.len() + 1;
    let candidate_id = format!("fit-{n}");
    let dir = p.dir.clone().unwrap_or_else(|| format!("reference/{}/fit_{n}", p.set));

    let scratch = if generated { Some(scratch_creature(s, &def)?) } else { None };
    let last: BTreeMap<String, f32> = fit_params.iter().map(|f| (f.path.clone(), f.value)).collect();
    let (result, mut warnings) = {
        let mut ev = SilhouetteFit { s, base: def.clone(), views: ctxs.clone(), cell, warnings: BTreeSet::new(), scratch, last };
        let r = fit(&fit_params, &cfg, &mut ev).map_err(ref_err)?;
        (r, ev.warnings)
    };

    // Before / after at the definition's own cell size.
    let (best_def, best_assets) = if generated {
        let mut sc = scratch_creature(s, &def)?;
        for (path, v) in &result.best_values {
            sc.set_param(path, *v, "fit").map_err(|e| ToolError::failed(format!("{path}: {}", e.errors.join("; "))))?;
        }
        (sc.def.clone(), sc.assets.clone())
    } else {
        let mut best_def = def.clone();
        apply_values(&mut best_def, &result.best_values).map_err(ToolError::failed)?;
        let best_assets = CreatureAssets::build(&best_def, &mut BTreeMap::new()).map_err(|e| apply_err(s, "reference.fit", e))?;
        (best_def, best_assets)
    };
    for i in &best_assets.blueprint.issues {
        if i.severity == Severity::Warning {
            warnings.insert(format!("{}: {} ({})", i.code, i.message, i.part));
        }
    }
    let mut images = BTreeMap::new();
    let mut final_check = Vec::new();
    for ctx in &ctxs {
        let before = evaluate_assets(s, &def, &assets, ctx, true)?;
        let after = evaluate_assets(s, &best_def, &best_assets, ctx, true)?;
        let (bi, ai) =
            (before.model_img.clone().unwrap_or_else(|| before.model_sil.clone()), after.model_img.clone().unwrap_or_else(|| after.model_sil.clone()));
        let vid = &ctx.view.id;
        let put = |name: String, img: &image::RgbaImage| -> Result<PathBuf, ToolError> {
            let path = s.out_path(&format!("{dir}/{name}.png"))?;
            save_png(img, &path)?;
            Ok(path)
        };
        images.insert(
            vid.clone(),
            json!({
                "before": put(format!("before_{vid}"), &bi)?,
                "after": put(format!("after_{vid}"), &ai)?,
                "before_after": put(format!("before_after_{vid}"), &side_by_side(&bi, &ai))?,
                "diff_before": put(format!("diff_before_{vid}"), &diff_image(&ctx.mask, &before.model_mask))?,
                "diff_after": put(format!("diff_after_{vid}"), &diff_image(&ctx.mask, &after.model_mask))?,
            }),
        );
        final_check.push(json!({"view": vid, "before": simple_scores(&before), "after": simple_scores(&after)}));
    }

    let changes = changes_between(&result.initial_values, &result.best_values);
    let regressed = result.best.score < result.initial.score;
    let violation_count = result.candidates.iter().filter(|c| c.error.is_some() || c.score.as_ref().map(|s| !s.violations.is_empty()).unwrap_or(false)).count();
    let candidates: Vec<Value> = result
        .candidates
        .iter()
        .map(|c| {
            json!({
                "index": c.index,
                "changes": ser(&c.changes),
                "score": c.score.as_ref().map(|s| s.score),
                "violations": c.score.as_ref().map(|s| s.violations.clone()).unwrap_or_default(),
                "error": c.error,
                "accepted": c.accepted,
                "improvement": c.improvement,
            })
        })
        .collect();
    let mut notes = result.notes.clone();
    notes
        .push(format!("Candidates were meshed at cell size {cell} m for speed; the before/after images and `final_check` use the definition's own cell size."));
    if regressed {
        notes.push("The best candidate scored below the starting values; do not retain it.".to_string());
    } else if changes.is_empty() {
        notes.push("No parameter change improved the score.".to_string());
    }
    if ctxs.len() == 1 {
        notes.push("Only one view was fitted; hidden geometry along the view axis is unconstrained.".to_string());
    }
    let notes = notes_with(notes);
    let out = json!({
        "candidate": candidate_id,
        "creature": id,
        "set": p.set,
        "base_revision": base_revision,
        "evals": result.evals,
        "converged": result.converged,
        "initial": {"score": result.initial.score, "metrics": result.initial.metrics},
        "best": {"score": result.best.score, "metrics": result.best.metrics},
        "improvement": result.best.score - result.initial.score,
        "regressed": regressed,
        "changes": changes,
        "candidates": candidates,
        "sensitivity": result.sensitivity,
        "unconstrained": result.unconstrained,
        "constraint_violations": violation_count,
        "warnings": warnings.into_iter().collect::<Vec<_>>(),
        "final_check": final_check,
        "images": images,
        "notes": notes,
        "next": "call reference.retain or reference.reject with this candidate id",
    });
    s.fits.insert(
        candidate_id,
        FitRecord { creature: id, set: p.set, base_revision, values: result.best_values.clone(), status: "pending".into(), result: out.clone() },
    );
    Ok(out)
}

fn record_summary(id: &str, r: &FitRecord) -> Value {
    json!({
        "candidate": id,
        "creature": r.creature,
        "set": r.set,
        "status": r.status,
        "base_revision": r.base_revision,
        "changes": r.result["changes"],
        "initial_score": r.result["initial"]["score"],
        "best_score": r.result["best"]["score"],
        "improvement": r.result["improvement"],
    })
}

fn candidates(s: &mut Session, _p: crate::session::NoParams) -> ToolResult {
    Ok(json!({"candidates": s.fits.iter().map(|(id, r)| record_summary(id, r)).collect::<Vec<_>>()}))
}

#[derive(Deserialize, JsonSchema)]
struct Retain {
    /// Fit candidate id returned by `reference.fit` (for example `fit-1`).
    candidate: String,
}

fn retain(s: &mut Session, p: Retain) -> ToolResult {
    let rec = s
        .fits
        .get(&p.candidate)
        .ok_or_else(|| ToolError::invalid(format!("unknown candidate `{}`; known: {:?}", p.candidate, s.fits.keys().collect::<Vec<_>>())))?;
    if rec.status != "pending" {
        return Err(ToolError::invalid(format!("candidate `{}` is already {}; only pending candidates can be retained", p.candidate, rec.status)));
    }
    let (creature, set, base_revision, values) = (rec.creature.clone(), rec.set.clone(), rec.base_revision.clone(), rec.values.clone());
    let c = s.creature(&creature)?;
    let live_head = c.revisions.head().id.clone();
    let mut def = c.def.clone();
    let mut paths = Vec::new();
    if def.generator.is_some() {
        let mut sc = scratch_creature(s, &def)?;
        for (path, v) in &values {
            sc.set_param(path, *v, "reference.retain").map_err(|e| ToolError::invalid(format!("{path}: {}", e.errors.join("; "))))?;
            paths.push(path.clone());
        }
        def = sc.def.clone();
    } else {
        for (path, v) in &values {
            let current = def.get_param(path).map_err(|e| ToolError::invalid(format!("{path}: {e}")))?;
            if (current - v).abs() > 1e-7 {
                paths.push(path.clone());
            }
            def.set_param(path, *v).map_err(|e| ToolError::invalid(format!("{path}: {e}")))?;
        }
    }
    let message = format!("fit candidate {} against {}", p.candidate, set);
    let report = match s.world.apply_def(&creature, def, &message, "reference.retain", paths.clone()) {
        Ok(r) => r,
        Err(e) => return Err(apply_err(s, &message, e)),
    };
    if let Some(r) = s.fits.get_mut(&p.candidate) {
        r.status = "retained".into();
    }
    let mut notes = vec![NOT_QUALITY.to_string()];
    if live_head != base_revision {
        notes.push(format!("The live revision ({live_head}) differs from the revision the candidate was fitted on ({base_revision}); the fitted values were applied on top of the live definition."));
    }
    Ok(json!({"candidate": p.candidate, "status": "retained", "creature": creature, "changed_paths": paths, "applied": ser(&report), "notes": notes}))
}

#[derive(Deserialize, JsonSchema)]
struct Reject {
    /// Fit candidate id returned by `reference.fit`.
    candidate: String,
    /// Why the candidate was rejected (kept in the record).
    reason: Option<String>,
}

fn reject(s: &mut Session, p: Reject) -> ToolResult {
    let rec = s.fits.get_mut(&p.candidate).ok_or_else(|| ToolError::invalid(format!("unknown candidate `{}`", p.candidate)))?;
    if rec.status == "retained" {
        return Err(ToolError::invalid(format!("candidate `{}` is already retained; use revision.undo to step back", p.candidate)));
    }
    rec.status = "rejected".into();
    if let Some(obj) = rec.result.as_object_mut() {
        obj.insert("rejection_reason".into(), json!(p.reason));
    }
    Ok(json!({"candidate": p.candidate, "status": "rejected", "reason": p.reason, "note": "the live creature was not changed"}))
}

// ---------------------------------------------------------------------------------------------
// reference.compare_revisions
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize, JsonSchema)]
struct CompareRevisions {
    /// Reference set id.
    set: String,
    /// Creature (default: the only loaded creature).
    creature: Option<String>,
    /// First revision: id or sequence number.
    a: String,
    /// Second revision: id or sequence number (default: the head).
    b: Option<String>,
    /// View ids (default: all views).
    views: Option<Vec<String>>,
    /// Output directory (default `reference/<set>/compare`).
    dir: Option<String>,
}

fn compare_revisions(s: &mut Session, p: CompareRevisions) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let ctxs = contexts(s, &p.set, &p.views)?;
    let c = s.creature(&id)?;
    let get = |key: &str| -> Result<(String, CreatureDef), ToolError> {
        c.revisions.get(key).map(|r| (r.id.clone(), r.value.clone())).ok_or_else(|| ToolError::invalid(format!("unknown revision `{key}`")))
    };
    if c.def.generator.is_some() {
        return Err(ToolError::invalid(
            "reference.compare_revisions compares part-based revisions; a generated creature's revisions differ in their gen.* parameters, see revision.diff and creature.params",
        ));
    }
    let (a_id, a_def) = get(&p.a)?;
    let (b_id, b_def) = match &p.b {
        Some(b) => get(b)?,
        None => (c.revisions.head().id.clone(), c.revisions.head().value.clone()),
    };
    let a_assets = CreatureAssets::build(&a_def, &mut BTreeMap::new()).map_err(|e| apply_err(s, "reference.compare_revisions", e))?;
    let b_assets = CreatureAssets::build(&b_def, &mut BTreeMap::new()).map_err(|e| apply_err(s, "reference.compare_revisions", e))?;
    let dir = p.dir.clone().unwrap_or_else(|| format!("reference/{}/compare", p.set));
    let mut views_out = Vec::new();
    let (mut a_scores, mut b_scores) = (Vec::new(), Vec::new());
    for ctx in &ctxs {
        let a = evaluate_assets(s, &a_def, &a_assets, ctx, true)?;
        let b = evaluate_assets(s, &b_def, &b_assets, ctx, true)?;
        let (ai, bi) = (a.model_img.clone().unwrap_or_else(|| a.model_sil.clone()), b.model_img.clone().unwrap_or_else(|| b.model_sil.clone()));
        let vid = &ctx.view.id;
        let put = |name: String, img: &image::RgbaImage| -> Result<PathBuf, ToolError> {
            let path = s.out_path(&format!("{dir}/{name}.png"))?;
            save_png(img, &path)?;
            Ok(path)
        };
        let images = json!({
            "a": put(format!("a_{vid}"), &ai)?,
            "b": put(format!("b_{vid}"), &bi)?,
            "a_vs_b": put(format!("a_vs_b_{vid}"), &side_by_side(&ai, &bi))?,
        });
        a_scores.push(a.score);
        b_scores.push(b.score);
        views_out.push(json!({
            "view": vid,
            "a": simple_scores(&a),
            "b": simple_scores(&b),
            "delta_score": b.score - a.score,
            "delta_iou": b.metrics.iou - a.metrics.iou,
            "images": images,
        }));
    }
    let (am, bm) = (mean(a_scores.into_iter()), mean(b_scores.into_iter()));
    let better = if (bm - am).abs() <= 1e-4 {
        "equal"
    } else if bm > am {
        "b"
    } else {
        "a"
    };
    let mut notes = vec!["Both revisions were rendered in the rest pose at the origin, without changing the live creature.".to_string()];
    if ctxs.len() == 1 {
        notes.push("Only one view was evaluated; hidden geometry along the view axis is unconstrained.".to_string());
    }
    Ok(json!({
        "set": p.set,
        "creature": id,
        "a": {"revision": a_id, "score": am},
        "b": {"revision": b_id, "score": bm},
        "delta_score": bm - am,
        "better": better,
        "views": views_out,
        "notes": notes_with(notes),
    }))
}

// ---------------------------------------------------------------------------------------------

#[derive(Deserialize, JsonSchema)]
struct Project {
    /// Reference set id.
    set: String,
    /// View id within the set.
    view: String,
    /// Creature id. Optional when exactly one creature is loaded.
    creature: Option<String>,
    /// Names of 3D features to project: attachment names (nose_tip, crown, head_center, body_center, tail_tip) or bone names. Default: every attachment.
    targets: Option<Vec<String>>,
}

/// Where named 3D features of the rest-pose creature land in a reference view, in pixels.
fn project(s: &mut Session, p: Project) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let ctx = view_inputs(s, &p.set, &p.view)?;
    let c = s.creature(&id)?;
    let skeleton = &c.assets.skeleton;
    let names: Vec<String> = p.targets.unwrap_or_else(|| skeleton.attachments.iter().map(|a| a.name.clone()).collect());
    let resolve = resolver(skeleton);
    let (w, h) = (ctx.view.width as f32, ctx.view.height as f32);
    let points: Vec<Value> = names
        .iter()
        .map(|n| match resolve(n) {
            Some(world) => json!({"target": n, "world": world, "pixel": ctx.view.camera.project(world, w, h)}),
            None => json!({"target": n, "error": "not an attachment or bone name"}),
        })
        .collect();
    Ok(json!({"set": p.set, "view": p.view, "creature": id, "width": ctx.view.width, "height": ctx.view.height, "points": points}))
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!("reference.project", "reference", "Project named 3D features (attachments or bones) of the rest-pose creature into a reference view, in pixels: the basis for 2D-3D landmark correspondences.", Project, project),
        tool!("reference.load", "reference", "Load a reference set file, or create one from images with named or full cameras, and watch it for edits.", Load, load),
        tool!("reference.list", "reference", "List loaded reference sets with their views and annotation counts.", crate::session::NoParams, list),
        tool!("reference.get", "reference", "The full JSON of a loaded reference set.", SetRef, get),
        tool!("reference.annotate", "reference", "Add or replace a vector annotation (landmark, contour, guide, boundary, region) on a view and save the set.", Annotate, annotate),
        tool!("reference.remove_annotation", "reference", "Remove an annotation from a view and save the set.", RemoveAnnotation, remove_annotation),
        tool!("reference.set_view", "reference", "Change a view's opacity, mask source or camera and save the set.", SetView, set_view),
        tool!(
            "reference.register_camera",
            "reference",
            "Set a view camera and refine its position and scale so the rest-pose silhouette matches the reference bounding box. Does not solve rotation or lens.",
            RegisterCamera,
            register_camera
        ),
        tool!(
            "reference.evaluate",
            "reference",
            "Compare the rest-pose creature with a reference set: silhouette, proportions, regions, landmarks, colour, plus diagnostic images. Image agreement is not artistic quality.",
            Evaluate,
            evaluate
        ),
        tool!(
            "reference.fit",
            "reference",
            "Search bounded morphology parameters for better silhouette agreement. Stores a pending candidate and never changes the live creature.",
            Fit,
            fit_tool
        ),
        tool!("reference.candidates", "reference", "List fit candidates and their status.", crate::session::NoParams, candidates),
        tool!("reference.retain", "reference", "Apply a pending fit candidate to the live creature as a new revision.", Retain, retain),
        tool!("reference.reject", "reference", "Reject a pending fit candidate; the live creature is untouched.", Reject, reject),
        tool!(
            "reference.compare_revisions",
            "reference",
            "Score two revisions of a creature against a reference set without changing the live creature.",
            CompareRevisions,
            compare_revisions
        ),
    ]
}
