//! `reference show`, `reference fit` and `reference compare`: measured comparison of a creature with
//! one annotated reference image (`ontogen.reference/1`), from a camera solved to match it.
//!
//! * `reference show` draws the reference's landmarks, silhouette outline and head region.
//! * `reference fit` solves the camera (and optionally a head pose) that puts the creature's
//!   landmarks onto the reference's and writes it as a camera file (`ontogen.camera/1`) that
//!   `render --camera <file>` and `capture --camera <file>` accept.
//! * `reference compare` renders clay and silhouette from that camera at the reference's size and
//!   measures silhouette IoU, landmark pixel error and landmark ratios, with overlays, a difference
//!   map and extra model views.

use super::handlers::{creature_param, quality, summary, texture_size, QUALITIES};
use super::render_cmds::{at_tick, save_png};
use super::{art_param, def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::image::{contact_sheet, draw_line, draw_ring, draw_text, fill_disc, Tile};
use crate::reference::fit::{self, Camera, FitPoint, FitProblem};
use crate::reference::{Mask, Reference, SolvedCamera, CAMERA_SCHEMA};
use crate::session::{write_atomic, RenderOptions, SceneItem, Session};
use crate::synth::{Artifacts, SynthOptions, Synthesizer};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thrum_gen_core::{AnimationRequest, CreatureDocument, OntogenError, Result, StructureKind, TextureImage};
use thrum_gen_render::{camera_matrices, project_point, Background, CameraSpec, LightingPreset, Projection, RenderPassKind};

/// The reference used when none is named.
pub(super) const DEFAULT_REFERENCE: &str = "assets/gen/reference/dog-target.landmarks.json";
/// The bone a solved head pose rotates.
const HEAD_BONE: &str = "head/skull";

const GREEN: [u8; 4] = [60, 230, 90, 255];
const YELLOW: [u8; 4] = [255, 220, 40, 255];
const CYAN: [u8; 4] = [40, 220, 255, 255];
const MAGENTA: [u8; 4] = [255, 70, 200, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

fn reference_param() -> super::ParamSpec {
    def(
        "reference",
        Ty::Path,
        DEFAULT_REFERENCE,
        "The reference annotation file (`ontogen.reference/1`): image, silhouette rule, head region and landmarks with pixel positions.",
    )
}

pub(super) fn invalid(message: impl Into<String>, name: &str, hint: impl Into<String>) -> OntogenError {
    OntogenError::new("command.invalid_param", message).subject(name).hint(hint)
}

// ------------------------------------------------------------------ the creature's landmarks

/// A landmark of the creature: its bind position and the bone it moves with.
struct ModelLandmark {
    name: String,
    bind: [f32; 3],
    bone: Option<usize>,
    /// On the head, its eyes, ears, brows or jaw (moves with a head pose).
    head: bool,
}

fn model_landmarks(art: &Artifacts) -> Vec<ModelLandmark> {
    let graph = &art.geometry.graph;
    let rig = &art.geometry.rig;
    graph
        .landmarks
        .iter()
        .map(|(name, l)| {
            let node = graph.nodes.iter().find(|n| n.id == l.node);
            let bone = node.and_then(|n| n.segments.get(l.segment as usize)).and_then(|s| rig.bone_index(&s.id));
            let head = node.is_some_and(|n| {
                matches!(
                    n.kind,
                    StructureKind::Head
                        | StructureKind::Eye
                        | StructureKind::Eyelid
                        | StructureKind::Brow
                        | StructureKind::Jaw
                        | StructureKind::Ear
                        | StructureKind::Horn
                )
            });
            ModelLandmark { name: name.clone(), bind: ear_point(art, name).unwrap_or(l.position), bone, head }
        })
        .collect()
}

/// The lofted ear's own points for the landmarks a reference marks on the leaf: `ear.*.tip` is the
/// leaf's lowest point and `ear.*.root.back` the top of its arch (the highest point of the ear),
/// on the bind mesh; the graph's are the ear bones' ends, which the loft does not follow.
fn ear_point(art: &Artifacts, name: &str) -> Option<[f32; 3]> {
    let (side, lowest) = match name {
        "ear.left.tip" => ("left", true),
        "ear.right.tip" => ("right", true),
        "ear.left.root.back" => ("left", false),
        "ear.right.root.back" => ("right", false),
        _ => return None,
    };
    let mesh = &art.geometry.mesh;
    let prefix = format!("head/ear.{side}");
    let parts: Vec<bool> = mesh.part_ids.iter().map(|id| *id == prefix || id.starts_with(&format!("{prefix}/"))).collect();
    let pts = mesh.positions.iter().zip(&mesh.vertex_part).filter(|(_, &k)| parts.get(k as usize).copied().unwrap_or(false)).map(|(p, _)| *p);
    if lowest {
        pts.min_by(|a, b| a[1].total_cmp(&b[1]))
    } else {
        pts.max_by(|a, b| a[1].total_cmp(&b[1]))
    }
}

/// Posed positions of the landmarks: each moves with its bone. Without a pose request, the bind pose.
fn posed_positions(art: &Artifacts, landmarks: &[ModelLandmark], request: &AnimationRequest) -> Vec<[f32; 3]> {
    let rig = &art.geometry.rig;
    let skin = Synthesizer::pose(art, request).ok().map(|mut pose| {
        thrum_gen_rig::clamp_pose(rig, &mut pose);
        thrum_gen_rig::skin_matrices(rig, &pose)
    });
    landmarks
        .iter()
        .map(|l| match (&skin, l.bone) {
            (Some(skin), Some(b)) if b < skin.len() => {
                let m = skin[b];
                let p = l.bind;
                [0, 1, 2].map(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r])
            }
            _ => l.bind,
        })
        .collect()
}

fn head_request(degrees: Option<[f64; 3]>) -> AnimationRequest {
    let mut request = AnimationRequest::default();
    if let Some(d) = degrees {
        request.overrides.insert(HEAD_BONE.to_string(), [d[0] as f32, d[1] as f32, d[2] as f32]);
    }
    request
}

fn v64(p: [f32; 3]) -> [f64; 3] {
    p.map(f64::from)
}

// ------------------------------------------------------------------ cameras

/// The `explicit` camera of a solved orbit camera.
fn spec_of(camera: &Camera) -> CameraSpec {
    let b = camera.basis();
    let f = |v: [f64; 3]| v.map(|x| x as f32);
    CameraSpec::Explicit {
        position: f(b.eye),
        target: f(camera.look_at()),
        up: f(b.up),
        projection: Projection::Perspective { fov_y_deg: camera.fov_y_deg as f32 },
    }
}

/// Where the renderer puts `p` for `spec`, in a `width` x `height` image.
fn project_with(spec: &CameraSpec, bounds: ([f32; 3], [f32; 3]), p: [f32; 3], width: u32, height: u32) -> Option<[f64; 2]> {
    let m = camera_matrices(spec, bounds, width as f32 / height as f32);
    project_point(&m, p, width, height).map(|q| [f64::from(q.pixel[0]), f64::from(q.pixel[1])])
}

/// The bounds the renderer frames cameras with (`Session::build_scene`).
pub(super) fn frame_bounds(art: &Artifacts) -> ([f32; 3], [f32; 3]) {
    let g = &art.geometry.graph;
    let mut lo = g.bounds_min;
    lo[1] = lo[1].min(0.0);
    (lo, g.bounds_max)
}

pub(super) fn synth_options(p: &Params) -> Result<SynthOptions> {
    Ok(SynthOptions::new(quality(p), texture_size(p)?))
}

/// The creature's per-landmark fit points: those both the creature and the reference have.
struct Matching {
    points: Vec<FitPoint>,
    /// Index into the creature's landmark list for each point.
    model_index: Vec<usize>,
    missing_in_model: Vec<String>,
    missing_in_reference: Vec<String>,
}

fn match_landmarks(reference: &Reference, landmarks: &[ModelLandmark], include_body: bool) -> Matching {
    let mut m = Matching { points: Vec::new(), model_index: Vec::new(), missing_in_model: Vec::new(), missing_in_reference: Vec::new() };
    for r in reference.landmarks.iter().filter(|r| include_body || !r.is_body()) {
        match landmarks.iter().position(|l| l.name == r.name) {
            Some(i) => {
                m.points.push(FitPoint {
                    name: r.name.clone(),
                    model: v64(landmarks[i].bind),
                    pixel: r.pixel,
                    weight: if r.visible { r.weight.max(0.0) } else { 0.0 },
                    head: landmarks[i].head,
                });
                m.model_index.push(i);
            }
            None => m.missing_in_model.push(r.name.clone()),
        }
    }
    for l in landmarks {
        if reference.landmark(&l.name).is_none() {
            m.missing_in_reference.push(l.name.clone());
        }
    }
    m
}

/// The landmark set a fit uses unless told otherwise (docs/authoring.md, "The review camera").
pub(super) const DEFAULT_FIT_LANDMARKS: &str = "face";
/// Default strength of the lens prior, as a fraction of the image height (pixels per landmark at
/// one standard deviation of the lens).
const DEFAULT_LENS_PRIOR: f64 = 0.004;

/// A landmark on an ear (scored by the fit, but by default not fitted).
fn is_ear_landmark(name: &str) -> bool {
    name.starts_with("ear.")
}

fn rms(values: impl Iterator<Item = (f64, f64)>) -> f64 {
    let (mut s, mut w) = (0.0, 0.0);
    for (v, weight) in values {
        s += weight * v * v;
        w += weight;
    }
    if w > 0.0 {
        (s / w).sqrt()
    } else {
        0.0
    }
}

// ------------------------------------------------------------------ reference show

fn show(session: &mut Session, p: &Params) -> Result<Value> {
    let reference = Reference::load(Path::new(p.str("reference").unwrap_or(DEFAULT_REFERENCE)))?;
    let image = reference.load_image()?;
    let figure = reference.figure_mask(&image);
    let head = reference.head_mask(&figure);
    let mut files = Vec::new();
    if let Some(out) = p.str("out") {
        let dir = Path::new(out);
        // A crop around the landmarks at twice the size, numbered, with a legend beside it.
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for l in reference.landmarks.iter().filter(|l| !l.is_body()) {
            x0 = x0.min(l.pixel[0]);
            y0 = y0.min(l.pixel[1]);
            x1 = x1.max(l.pixel[0]);
            y1 = y1.max(l.pixel[1]);
        }
        let (x0, y0) = (((x0 - 60.0).max(0.0)) as u32, ((y0 - 60.0).max(0.0)) as u32);
        let (x1, y1) = (((x1 + 60.0).min(f64::from(image.width))) as u32, ((y1 + 60.0).min(f64::from(image.height))) as u32);
        const ZOOM: u32 = 2;
        const LEGEND: u32 = 270;
        let face: Vec<&crate::reference::RefLandmark> = reference.landmarks.iter().filter(|l| !l.is_body()).collect();
        let (cw, ch) = ((x1 - x0) * ZOOM, ((y1 - y0) * ZOOM).max(face.len() as u32 * 9 + 8));
        let mut canvas = TextureImage::new(cw + LEGEND, ch);
        for px in canvas.rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[24, 26, 30, 255]);
        }
        for y in 0..(y1 - y0) * ZOOM {
            for x in 0..cw {
                let (sx, sy) = (x0 + x / ZOOM, y0 + y / ZOOM);
                let (i, o) = (((sy * image.width + sx) * 4) as usize, ((y * canvas.width + x) * 4) as usize);
                canvas.rgba[o..o + 4].copy_from_slice(&image.rgba[i..i + 4]);
            }
        }
        let to_canvas = |p: [f64; 2]| ((p[0] - f64::from(x0)) * f64::from(ZOOM), (p[1] - f64::from(y0)) * f64::from(ZOOM));
        for (x, y) in figure.outline() {
            if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                fill_disc(&mut canvas, i64::from((x - x0) * ZOOM), i64::from((y - y0) * ZOOM), 1, CYAN);
            }
        }
        if let Some(r) = &reference.head_region {
            for i in 0..r.polygon.len() {
                let (a, b) = (to_canvas(r.polygon[i]), to_canvas(r.polygon[(i + 1) % r.polygon.len()]));
                draw_line(&mut canvas, a.0 as i64, a.1 as i64, b.0 as i64, b.1 as i64, YELLOW);
            }
        }
        for (n, l) in face.iter().enumerate() {
            let c = if l.visible { GREEN } else { MAGENTA };
            let (x, y) = to_canvas(l.pixel);
            draw_ring(&mut canvas, x.round() as i64, y.round() as i64, 5, c);
            draw_text(&mut canvas, x.round() as i64 + 7, y.round() as i64 - 3, &(n + 1).to_string(), 1, WHITE);
            let text = format!("{:>2} {}{}", n + 1, l.name, if l.visible { "" } else { " (hidden)" });
            draw_text(&mut canvas, i64::from(cw) + 6, 4 + n as i64 * 9, &text, 1, c);
        }
        let path = dir.join("reference-landmarks.png");
        save_png(&canvas, &path)?;
        files.push(path.display().to_string());
        let body: Vec<&crate::reference::RefLandmark> = reference.landmarks.iter().filter(|l| l.is_body()).collect();
        if !body.is_empty() {
            let mut whole = image.clone();
            for (x, y) in figure.outline() {
                fill_disc(&mut whole, i64::from(x), i64::from(y), 1, CYAN);
            }
            for l in &body {
                let (x, y) = (l.pixel[0].round() as i64, l.pixel[1].round() as i64);
                draw_ring(&mut whole, x, y, 6, GREEN);
                draw_text(&mut whole, x + 9, y - 6, &l.name, 2, WHITE);
            }
            let body_path = dir.join("reference-body-landmarks.png");
            save_png(&whole, &body_path)?;
            files.push(body_path.display().to_string());
        }
        let mask_path = dir.join("reference-mask.png");
        save_png(&mask_image(&figure), &mask_path)?;
        files.push(mask_path.display().to_string());
    }
    let mut result = json!({
        "reference": reference.source.display().to_string(), "image": reference.image_path().display().to_string(),
        "size": reference.size, "landmarks": reference.landmarks.len(),
        "visible": reference.landmarks.iter().filter(|l| l.visible).count(),
        "fit_weight_total": reference.landmarks.iter().filter(|l| l.visible).map(|l| l.weight).sum::<f64>(),
        "figure_pixels": figure.area(), "head_pixels": head.as_ref().map(Mask::area),
        "silhouette_rule": reference.silhouette, "files": files,
    });
    if let Some(creature) = p.str("creature") {
        let doc = at_tick(session.load_creature(creature)?, p.u64("tick"))?;
        let art = session.synth.synthesize(&doc, synth_options(p)?)?;
        let model = model_landmarks(&art);
        let m = match_landmarks(&reference, &model, true);
        result["creature"] = summary(&doc);
        result["matched"] = json!(m.points.len());
        result["missing_in_model"] = json!(m.missing_in_model);
        result["missing_in_reference"] = json!(m.missing_in_reference);
        result["model_landmarks"] = json!(model
            .iter()
            .map(|l| (l.name.clone(), json!({ "position": l.bind, "head": l.head, "bone": l.bone.map(|b| art.geometry.rig.bones[b].id.clone()) })))
            .collect::<BTreeMap<_, _>>());
    }
    Ok(result)
}

fn mask_image(mask: &Mask) -> TextureImage {
    let mut img = TextureImage::new(mask.width, mask.height);
    for (i, v) in mask.data.iter().enumerate() {
        let c = if *v != 0 { 255 } else { 0 };
        img.rgba[i * 4..i * 4 + 4].copy_from_slice(&[c, c, c, 255]);
    }
    img
}

// ------------------------------------------------------------------ reference fit

/// Default place of the camera file: next to the creature file.
pub(super) fn default_camera_path(creature: &str) -> Option<PathBuf> {
    if creature.starts_with("mem:") || creature.starts_with("live:") {
        return None;
    }
    let path = Path::new(creature);
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    Some(path.with_file_name(format!("{stem}.camera.json")))
}

fn fit_cmd(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| fit_inner(s, p))
}

fn fit_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let creature = p.need("creature")?;
    let doc = at_tick(session.load_creature(creature)?, p.u64("tick"))?;
    let reference = Reference::load(Path::new(p.str("reference").unwrap_or(DEFAULT_REFERENCE)))?;
    let want_head = p.bool_or("head_pose", false);
    let out = match p.str("out") {
        Some(o) => PathBuf::from(o),
        None => default_camera_path(creature)
            .ok_or_else(|| invalid("`out` is needed when the creature is a session handle", "out", "name the camera file to write"))?,
    };
    let art = session.synth.synthesize(&doc, synth_options(p)?)?;
    let model = model_landmarks(&art);
    let set = p.str("landmarks").unwrap_or(DEFAULT_FIT_LANDMARKS);
    let include_body = want_head || set == "all";
    let mut matching = match_landmarks(&reference, &model, include_body);
    if set == "face" && !want_head {
        // The ears are scored, not fitted: the camera must not follow the part under review.
        for q in matching.points.iter_mut().filter(|q| is_ear_landmark(&q.name)) {
            q.weight = 0.0;
        }
    }
    let (width, height) = (reference.size[0], reference.size[1]);
    let prior_px = p.f64("prior_px").unwrap_or(DEFAULT_LENS_PRIOR * f64::from(height));
    let fov_prior_deg = p.f64("fov_prior").unwrap_or(fit::FOV_PRIOR_DEG);
    let fov_sigma = p.f64("fov_sigma").unwrap_or(fit::FOV_PRIOR_SIGMA);
    if fov_sigma <= 1.0 || !(1.0..=170.0).contains(&fov_prior_deg) {
        return Err(invalid("`fov_sigma` must be above 1 and `fov_prior` within 1..170 degrees", "fov_sigma", "defaults are 1.2 and 35"));
    }
    let huber_px = p.f64("huber_px").unwrap_or(0.03 * f64::from(height)).max(0.0);
    let (fov_min, fov_max) = (p.f64("fov_min").unwrap_or(fit::FOV_RANGE_DEG.0), p.f64("fov_max").unwrap_or(fit::FOV_RANGE_DEG.1));
    if !(1.0..=170.0).contains(&fov_min) || !(fov_min..=170.0).contains(&fov_max) {
        return Err(invalid("`fov_min` and `fov_max` must satisfy 1 <= fov_min <= fov_max <= 170", "fov_min", "defaults are 15 and 60 degrees"));
    }

    // A head pose is solved through the real rig: the head bone's local rotation overrides.
    let rig = &art.geometry.rig;
    let head_bone = rig.bone_index(HEAD_BONE);
    let head_model = |angles: [f64; 3]| -> Vec<[f64; 3]> {
        let all = posed_positions(&art, &model, &head_request(Some(angles)));
        matching.model_index.iter().map(|&i| v64(all[i])).collect()
    };
    if want_head {
        if head_bone.is_none() {
            return Err(invalid(format!("this creature's rig has no `{HEAD_BONE}` bone"), "head_pose", "solve the camera alone"));
        }
        if !matching.points.iter().any(|q| !q.head && q.weight > 0.0) {
            return Err(invalid(
                "a head pose needs landmarks that are not on the head to fix the camera",
                "head_pose",
                "annotate body landmarks (withers, tail root, paws, ...) in the reference, or solve the camera alone",
            ));
        }
    }
    let problem = FitProblem {
        points: &matching.points,
        width,
        height,
        head_model: if want_head { Some(&head_model) } else { None },
        prior_px,
        fov_prior_deg,
        fov_sigma,
        fov_range: (fov_min, fov_max),
        huber_px,
    };
    let solved = fit::solve(&problem).ok_or_else(|| {
        invalid(
            format!(
                "only {} usable landmarks matched; a fit needs at least {}",
                matching.points.iter().filter(|q| q.weight > 0.0).count(),
                if want_head { 6 } else { 5 }
            ),
            "reference",
            "annotate more visible landmarks, or use a creature with the face landmarks",
        )
    })?;
    let results = fit::evaluate(&problem, &solved);

    let spec = spec_of(&solved.camera);
    let overrides = solved.head.map(|d| head_request(Some(d)).overrides).unwrap_or_default();
    let clamps = solved.head.map_or(0, |d| {
        let mut pose = Synthesizer::pose(&art, &head_request(Some(d))).unwrap_or_else(|_| thrum_gen_rig::bind_pose(rig));
        thrum_gen_rig::clamp_pose(rig, &mut pose)
    });

    let used: Vec<usize> = (0..matching.points.len()).filter(|&i| matching.points[i].weight > 0.0).collect();
    let used_res: Vec<(f64, f64)> = used.iter().filter_map(|&i| results[i].residual_px.map(|r| (r, matching.points[i].weight))).collect();
    let rms_px = rms(used_res.iter().map(|(r, _)| (*r, 1.0)));
    let weighted_rms_px = rms(used_res.iter().copied());
    let max_px = used_res.iter().map(|(r, _)| *r).fold(0.0, f64::max);
    let median_px = {
        let mut r: Vec<f64> = used_res.iter().map(|(r, _)| *r).collect();
        r.sort_by(|a, b| a.total_cmp(b));
        r.get(r.len() / 2).copied().unwrap_or(0.0)
    };
    let fov_at_limit = solved.at_bound.contains(&"fov");
    let mut landmarks: Vec<Value> = matching
        .points
        .iter()
        .zip(&results)
        .map(|(q, r)| {
            let rl = reference.landmark(&q.name);
            json!({
                "name": q.name, "reference_px": q.pixel, "model_px": r.projected, "error_px": r.error, "residual_px": r.residual_px,
                "weight": q.weight, "visible": rl.is_none_or(|l| l.visible), "used": q.weight > 0.0, "head": q.head,
            })
        })
        .collect();
    landmarks.sort_by(|a, b| {
        let key = |v: &Value| v["residual_px"].as_f64().unwrap_or(0.0);
        key(b).total_cmp(&key(a))
    });
    let worst: Vec<Value> = landmarks.iter().filter(|l| l["used"] == json!(true)).take(5).cloned().collect();
    let c = &solved.camera;
    let file = json!({
        "schema": CAMERA_SCHEMA,
        "creature": { "creature_id": doc.creature_id, "state_hash": doc.hashes.state, "tick": doc.development.tick, "geometry_hash": art.geometry.geometry_hash },
        "reference": reference.source.display().to_string(),
        "width": width, "height": height,
        "orbit": { "target": c.target, "yaw_deg": c.yaw_deg, "pitch_deg": c.pitch_deg, "roll_deg": c.roll_deg, "fov_y_deg": c.fov_y_deg,
                   "distance": c.distance, "pan": c.pan,
                   "note": "yaw from +Z towards +X, pitch above the horizon, roll about the optical axis; pan in metres along the camera's right and up; the camera sits `distance` from `target` before the pan" },
        "spec": spec,
        "head_pose": solved.head.map(|d| json!({ "bone": HEAD_BONE, "degrees": d, "joint_limit_clamps": clamps })),
        "animation_overrides": overrides,
        "fit": { "rms_px": rms_px, "weighted_rms_px": weighted_rms_px, "median_px": median_px, "max_px": max_px, "fov_at_limit": fov_at_limit,
                 "at_bound": solved.at_bound, "converged": solved.converged, "landmarks": set, "used": used.len(), "iterations": solved.iterations,
                 "starts": solved.starts, "cost": solved.cost, "prior_px": prior_px, "fov_prior_deg": fov_prior_deg, "fov_sigma": fov_sigma,
                 "huber_px": huber_px, "fov_range_deg": [fov_min, fov_max],
                 "method": "grid over yaw, pitch and roll, then Levenberg-Marquardt from the six best cells (f64, central-difference Jacobian)",
                 "roll_held_at_zero": want_head },
        "landmarks": landmarks,
        "missing_in_model": matching.missing_in_model, "missing_in_reference": matching.missing_in_reference,
    });
    write_atomic(&out, serde_json::to_string_pretty(&file)?.as_bytes())?;
    Ok(json!({
        "out": out.display().to_string(), "creature": summary(&doc), "camera": file["orbit"], "spec": file["spec"], "head_pose": file["head_pose"],
        "rms_px": rms_px, "weighted_rms_px": weighted_rms_px, "median_px": median_px, "max_px": max_px, "fov_at_limit": fov_at_limit,
        "at_bound": solved.at_bound, "converged": solved.converged, "used": used.len(), "worst": worst,
        "landmarks": file["landmarks"], "missing_in_model": matching.missing_in_model, "missing_in_reference": matching.missing_in_reference,
        "width": width, "height": height,
    }))
}

// ------------------------------------------------------------------ reference compare

/// One distance ratio of two landmark pairs, `|a1 a2| / |b1 b2|`.
struct Ratio {
    name: &'static str,
    a: (&'static str, &'static str),
    b: (&'static str, &'static str),
}

/// Ratios that read proportions of the face. Each uses only landmarks that are visible in the
/// dog reference; a ratio is left out for a reference that does not mark all four.
const RATIOS: &[Ratio] = &[
    Ratio { name: "interocular / eye-to-nose", a: ("eye.left.centre", "eye.right.centre"), b: ("eye.left.centre", "nose.tip") },
    Ratio { name: "eye width / interocular (left eye)", a: ("eye.left.canthus.inner", "eye.left.canthus.outer"), b: ("eye.left.centre", "eye.right.centre") },
    Ratio {
        name: "eye height / eye width (left eye)",
        a: ("eye.left.lid.upper.peak", "eye.left.lid.lower.low"),
        b: ("eye.left.canthus.inner", "eye.left.canthus.outer"),
    },
    Ratio { name: "stop-to-nose / eye-to-nose", a: ("stop", "nose.tip"), b: ("eye.left.centre", "nose.tip") },
    Ratio { name: "nose width / interocular", a: ("nostril.left", "nostril.right"), b: ("eye.left.centre", "eye.right.centre") },
    Ratio { name: "nose-to-mouth corner / eye-to-nose", a: ("nose.tip", "mouth.corner.left"), b: ("eye.left.centre", "nose.tip") },
    Ratio { name: "crown-to-nose / eye-to-nose", a: ("crown", "nose.tip"), b: ("eye.left.centre", "nose.tip") },
    Ratio { name: "ear length / eye-to-nose (left ear)", a: ("ear.left.root.back", "ear.left.tip"), b: ("eye.left.centre", "nose.tip") },
    Ratio { name: "eye-to-mouth corner / eye-to-nose", a: ("eye.left.centre", "mouth.corner.left"), b: ("eye.left.centre", "nose.tip") },
];

// ------------------------------------------------------------------ ears in the matched view

/// The reference's ears in its own image, measured once from its auburn ear colour (red over 60,
/// green under 0.45 and blue under 0.25 of red, red minus blue over 45, opened by two pixels, the
/// two largest regions, the forehead and cheek spots that touch the near ear cut away), in head
/// heights (the crown to chin landmark distance, 351 px): `(side, area, length, width, lobe, beyond
/// the eye, below the chin)`. The near ear is the creature's left. docs/head-sculpt.md section 7.
const REFERENCE_EARS: [(&str, f64, f64, f64, f64, f64, f64); 2] =
    [("left", 0.56, 0.94, 0.80, 0.80, 0.99, 0.11), ("right", 0.40, 0.95, 0.54, 0.95, 0.61, -0.04)];
/// How far a model ear may differ from the reference's and still be in band, per measure (head
/// heights; the area relative): about 15 px of placement in the reference, and the fur the
/// reference's ear outline carries, which the clay does not.
const EAR_TOLERANCE: (f64, f64, f64, f64, f64, f64) = (0.25, 0.08, 0.10, 0.15, 0.10, 0.06);

/// Each ear's visible clay silhouette in the matched view: the semantic render's
/// `head/ear.<side>` pixels inside the model's mask.
fn clay_ear_masks(semantic: &TextureImage, model_mask: &Mask, part_ids: &[String]) -> Vec<(&'static str, Mask)> {
    REFERENCE_EARS
        .iter()
        .map(|r| {
            let prefix = format!("head/ear.{}", r.0);
            let colors: Vec<[u8; 3]> =
                part_ids.iter().filter(|id| *id == &prefix || id.starts_with(&format!("{prefix}/"))).map(|id| thrum_gen_render::part_color(id)).collect();
            (r.0, Mask::from_colors(semantic, &colors).and(model_mask))
        })
        .collect()
}

/// Grows labelled clay pixels out over the furred mask (breadth first, 4-neighbours): each furred
/// pixel takes the label of the clay it is nearest to through the furred mask. `seed` labels a
/// clay pixel (`0` is not clay); the result keeps `0` outside the furred mask.
fn grow_over_fur(seed: &[u8], furred: &Mask) -> Vec<u8> {
    let (w, h) = (furred.width as usize, furred.height as usize);
    let mut label = seed.to_vec();
    let mut queue: std::collections::VecDeque<usize> = (0..w * h).filter(|&i| label[i] != 0).collect();
    while let Some(i) = queue.pop_front() {
        let (x, y) = (i % w, i / w);
        let next = [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)];
        for j in next.into_iter().flatten() {
            if label[j] == 0 && furred.data[j] != 0 {
                label[j] = label[i];
                queue.push_back(j);
            }
        }
    }
    label
}

/// The furred outline of the clay pixels in `part`: every pixel of the furred mask that is nearer
/// (through the furred mask) to `part` than to any other clay counts as `part`'s. Fur grows on
/// every part, so the fur round an ear is the ear's and the fur round the cheek is the cheek's.
fn furred_part(part: &Mask, clay_mask: &Mask, furred: &Mask) -> Mask {
    let seed: Vec<u8> = part.data.iter().zip(&clay_mask.data).map(|(p, c)| if *p != 0 { 2 } else { u8::from(*c != 0) }).collect();
    let data = grow_over_fur(&seed, furred).iter().map(|l| u8::from(*l == 2)).collect();
    Mask { width: furred.width, height: furred.height, data }
}

/// Each ear's furred silhouette (`furred_part` of its clay pixels).
fn furred_ear_masks(semantic: &TextureImage, clay_mask: &Mask, furred: &Mask, part_ids: &[String]) -> Vec<(&'static str, Mask)> {
    let (w, h) = (furred.width as usize, furred.height as usize);
    // Seed labels: 0 none, 1 another part, 2 + k the k-th reference ear's side.
    let ears = clay_ear_masks(semantic, clay_mask, part_ids);
    let seed: Vec<u8> =
        (0..w * h).map(|i| if clay_mask.data[i] == 0 { 0 } else { ears.iter().position(|(_, m)| m.data[i] != 0).map_or(1, |k| 2 + k as u8) }).collect();
    let label = grow_over_fur(&seed, furred);
    ears.iter()
        .enumerate()
        .map(|(k, (side, _))| {
            let data = label.iter().map(|l| u8::from(usize::from(*l) == 2 + k)).collect();
            (*side, Mask { width: furred.width, height: furred.height, data })
        })
        .collect()
}

/// One ear's silhouette measures in head heights: area, length along its principal axis, widest
/// across that axis, its width 0.85 of the way down over the widest (the lobe), how far its outer
/// edge lies beyond the eye centre on its side and how far its lowest pixel hangs below the chin.
/// `None` when the ear is hardly visible.
fn ear_silhouette(mask: &Mask, side: &str, hh: f64, chin: [f64; 2], px: &dyn Fn(&str) -> Option<[f64; 2]>) -> Option<[Option<f64>; 6]> {
    let pts: Vec<[f64; 2]> = (0..mask.height)
        .flat_map(|y| (0..mask.width).map(move |x| (x, y)))
        .filter(|&(x, y)| mask.get(i64::from(x), i64::from(y)))
        .map(|(x, y)| [f64::from(x), f64::from(y)])
        .collect();
    if pts.len() < 20 {
        return None;
    }
    let n = pts.len() as f64;
    let c = pts.iter().fold([0.0; 2], |c, p| [c[0] + p[0] / n, c[1] + p[1] / n]);
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for p in &pts {
        let (dx, dy) = (p[0] - c[0], p[1] - c[1]);
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    let th = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    let (ax, wx) = ([th.cos(), th.sin()], [-th.sin(), th.cos()]);
    let along: Vec<f64> = pts.iter().map(|p| (p[0] - c[0]) * ax[0] + (p[1] - c[1]) * ax[1]).collect();
    let (lo, hi) = along.iter().fold((f64::MAX, f64::MIN), |(l, h), &a| (l.min(a), h.max(a)));
    let mut widths: Vec<f64> = Vec::new();
    for k in 0..20 {
        let (b0, b1) = (lo + (hi - lo) * f64::from(k) / 20.0, lo + (hi - lo) * f64::from(k + 1) / 20.0);
        let across: Vec<f64> = pts.iter().zip(&along).filter(|(_, &a)| a >= b0 && a < b1).map(|(p, _)| (p[0] - c[0]) * wx[0] + (p[1] - c[1]) * wx[1]).collect();
        widths.push(if across.len() > 10 { across.iter().fold(f64::MIN, |m, &a| m.max(a)) - across.iter().fold(f64::MAX, |m, &a| m.min(a)) } else { 0.0 });
    }
    let widest = widths.iter().copied().fold(0.0, f64::max);
    // Down the ear: the bins ordered from its top end to its bottom end.
    let down = if ax[1] >= 0.0 { widths.clone() } else { widths.iter().rev().copied().collect() };
    let lobe = (widest > 0.0).then(|| down[17] / widest);
    let eye = px(&format!("eye.{side}.centre"));
    let other = px(&format!("eye.{}.centre", if side == "left" { "right" } else { "left" }));
    let beyond = match (eye, other) {
        (Some(e), Some(o)) => {
            Some(if e[0] >= o[0] { pts.iter().map(|p| p[0]).fold(f64::MIN, f64::max) - e[0] } else { e[0] - pts.iter().map(|p| p[0]).fold(f64::MAX, f64::min) })
        }
        _ => None,
    };
    let bottom = pts.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
    Some([Some(n / (hh * hh)), Some((hi - lo) / hh), Some(widest / hh), lobe, beyond.map(|b| b / hh), Some((bottom - chin[1]) / hh)])
}

/// Both ears in the matched view, in head heights (the projected crown to chin distance), beside
/// the reference's: the furred silhouette (`sides`, banded: the reference's ears are furred, so
/// that is the outline that must match) and the bare clay (`clay`, the leather alone).
fn matched_ears(clay: &[(&'static str, Mask)], furred: &[(&'static str, Mask)], px: &dyn Fn(&str) -> Option<[f64; 2]>) -> Value {
    let (Some(crown), Some(chin)) = (px("crown"), px("chin")) else { return json!({ "missing": "crown or chin" }) };
    let hh = ((crown[0] - chin[0]).powi(2) + (crown[1] - chin[1]).powi(2)).sqrt();
    if hh < 1.0 {
        return json!({ "missing": "head height in pixels" });
    }
    const NAMES: [&str; 6] = [
        "area_over_head_height_sq",
        "length_over_head_height",
        "width_over_head_height",
        "lobe_over_width",
        "beyond_eye_over_head_height",
        "below_chin_over_head_height",
    ];
    let (ta, tl, tw, tb, te, tc) = EAR_TOLERANCE;
    let tolerance = [(ta, true), (tl, false), (tw, false), (tb, false), (te, false), (tc, false)];
    let table = |masks: &[(&'static str, Mask)], banded: bool| -> Value {
        let mut out = serde_json::Map::new();
        for ((side, mask), r) in masks.iter().zip(REFERENCE_EARS) {
            let Some(values) = ear_silhouette(mask, side, hh, chin, px) else {
                out.insert((*side).into(), json!({ "missing": "the ear is not visible" }));
                continue;
            };
            let refs = [r.1, r.2, r.3, r.4, r.5, r.6];
            let mut m = serde_json::Map::new();
            for k in 0..6 {
                let (v, rv) = (values[k], refs[k]);
                let entry = if banded {
                    let t = if tolerance[k].1 { tolerance[k].0 * rv.abs() } else { tolerance[k].0 };
                    json!({ "value": v, "reference": rv, "band": [rv - t, rv + t], "in_band": v.map(|v| (v - rv).abs() <= t) })
                } else {
                    json!({ "value": v, "reference": rv })
                };
                m.insert(NAMES[k].into(), entry);
            }
            out.insert((*side).into(), Value::Object(m));
        }
        Value::Object(out)
    };
    json!({
        "note": "each ear's visible silhouette in the matched view, in head heights (the projected crown to chin distance), beside the reference's own ears measured from their colour. `sides` is the furred outline (the fur round an ear is the ear's), banded with the reference's value and a tolerance; `clay` is the bare leather, which reads smaller by the fur (docs/head-sculpt.md section 7)",
        "head_height_px": hh,
        "sides": table(furred, true),
        "clay": table(clay, false),
    })
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A reference landmark lifted into model space: the point on the camera ray through its pixel at
/// the depth (along the view direction) of the creature's own landmark.
fn lift(spec: &CameraSpec, bounds: ([f32; 3], [f32; 3]), width: u32, height: u32, pixel: [f64; 2], model: [f32; 3]) -> Option<[f64; 3]> {
    let m = camera_matrices(spec, bounds, width as f32 / height as f32);
    let depth = f64::from(project_point(&m, model, width, height)?.depth);
    let (origin, dir) = thrum_gen_render::pixel_ray(&m, [pixel[0] as f32, pixel[1] as f32], width, height);
    let fwd = v64(m.forward);
    let along = dir[0] as f64 * fwd[0] + dir[1] as f64 * fwd[1] + dir[2] as f64 * fwd[2];
    if along.abs() < 1e-9 {
        return None;
    }
    let eye = v64(m.position);
    let o = v64(origin);
    // Solve (o + t d - eye) . fwd = depth.
    let o_depth = (o[0] - eye[0]) * fwd[0] + (o[1] - eye[1]) * fwd[1] + (o[2] - eye[2]) * fwd[2];
    let t = (depth - o_depth) / along;
    Some([o[0] + t * f64::from(dir[0]), o[1] + t * f64::from(dir[1]), o[2] + t * f64::from(dir[2])])
}

/// Box-filter resize.
#[allow(clippy::needless_range_loop)]
pub(super) fn resize(img: &TextureImage, w: u32, h: u32) -> TextureImage {
    if (img.width, img.height) == (w, h) {
        return img.clone();
    }
    let mut out = TextureImage::new(w, h);
    for y in 0..h {
        let (y0, y1) =
            ((u64::from(y) * u64::from(img.height) / u64::from(h)) as u32, ((u64::from(y) + 1) * u64::from(img.height)).div_ceil(u64::from(h)) as u32);
        for x in 0..w {
            let (x0, x1) =
                ((u64::from(x) * u64::from(img.width) / u64::from(w)) as u32, ((u64::from(x) + 1) * u64::from(img.width)).div_ceil(u64::from(w)) as u32);
            let mut acc = [0u32; 4];
            let mut n = 0;
            for sy in y0..y1.min(img.height) {
                for sx in x0..x1.min(img.width) {
                    let i = ((sy * img.width + sx) * 4) as usize;
                    for k in 0..4 {
                        acc[k] += u32::from(img.rgba[i + k]);
                    }
                    n += 1;
                }
            }
            let o = ((y * w + x) * 4) as usize;
            for k in 0..4 {
                out.rgba[o + k] = (acc[k] / n.max(1)) as u8;
            }
        }
    }
    out
}

/// Draws `outline` pixels (given at the masks' size) and `points` on `base`, which is `scale` times
/// the size of the coordinates.
fn annotate(
    base: &TextureImage,
    scale: f64,
    outline: &[(u32, u32)],
    outline_color: [u8; 4],
    points: &[(String, [f64; 2], [u8; 4], bool)],
    links: &[([f64; 2], [f64; 2])],
) -> TextureImage {
    let mut img = base.clone();
    for (x, y) in outline {
        fill_disc(&mut img, (f64::from(*x) * scale) as i64, (f64::from(*y) * scale) as i64, 1, outline_color);
    }
    for (a, b) in links {
        draw_line(&mut img, (a[0] * scale).round() as i64, (a[1] * scale).round() as i64, (b[0] * scale).round() as i64, (b[1] * scale).round() as i64, WHITE);
    }
    for (_, px, color, ring) in points {
        let (x, y) = ((px[0] * scale).round() as i64, (px[1] * scale).round() as i64);
        if *ring {
            draw_ring(&mut img, x, y, 5, *color);
        } else {
            fill_disc(&mut img, x, y, 3, *color);
        }
    }
    img
}

#[allow(clippy::too_many_arguments)]
pub(super) fn shoot(
    session: &mut Session,
    doc: &CreatureDocument,
    spec: CameraSpec,
    request: &AnimationRequest,
    width: u32,
    height: u32,
    p: &Params,
    background: [f32; 3],
    passes: &[RenderPassKind],
) -> Result<Vec<TextureImage>> {
    let synth = synth_options(p)?;
    let mut out = Vec::new();
    for pass in passes {
        let fur = p.bool_or("fur", false);
        // The silhouette is the creature as the viewer sees it, with or without fur by request; every
        // other pass is the bare clay form.
        let clay = !(*pass == RenderPassKind::Silhouette && fur);
        let mut o = RenderOptions { camera: spec, width, height, pass: *pass, clay, fur, ..RenderOptions::default() };
        o.lighting = LightingPreset::Studio;
        o.background = Background::Solid(background);
        o.quality = synth.quality;
        o.texture_size = synth.texture_size;
        o.overlays.ground = false;
        o.overlays.shadows = false;
        let item = SceneItem { doc, animation: request.clone(), offset: [0.0; 3], highlight_bone: None };
        out.push(session.render(&[item], &o)?.0);
    }
    Ok(out)
}

/// The silhouette with fur from `spec`, whatever the call's own `fur`.
#[allow(clippy::too_many_arguments)]
fn fur_silhouette(
    session: &mut Session,
    doc: &CreatureDocument,
    spec: CameraSpec,
    request: &AnimationRequest,
    width: u32,
    height: u32,
    p: &Params,
    background: [f32; 3],
) -> Result<TextureImage> {
    let synth = synth_options(p)?;
    let mut o = RenderOptions { camera: spec, width, height, pass: RenderPassKind::Silhouette, clay: false, fur: true, ..RenderOptions::default() };
    o.lighting = LightingPreset::Studio;
    o.background = Background::Solid(background);
    o.quality = synth.quality;
    o.texture_size = synth.texture_size;
    o.overlays.ground = false;
    o.overlays.shadows = false;
    let item = SceneItem { doc, animation: request.clone(), offset: [0.0; 3], highlight_bone: None };
    Ok(session.render(&[item], &o)?.0)
}

fn compare(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| compare_inner(s, p))
}

fn compare_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let creature = p.need("creature")?;
    let doc = at_tick(session.load_creature(creature)?, p.u64("tick"))?;
    let reference = Reference::load(Path::new(p.str("reference").unwrap_or(DEFAULT_REFERENCE)))?;
    let camera_path = match p.str("camera") {
        Some(c) => PathBuf::from(c),
        None => default_camera_path(creature)
            .ok_or_else(|| invalid("`camera` is needed when the creature is a session handle", "camera", "name the camera file `reference fit` wrote"))?,
    };
    let solved = SolvedCamera::load(&camera_path)?;
    let out_dir = PathBuf::from(p.need("out")?);
    let (width, height) = (reference.size[0], reference.size[1]);
    let image = reference.load_image()?;
    let figure = reference.figure_mask(&image);
    let ref_head = reference.head_mask(&figure);

    let art = session.synth.synthesize(&doc, synth_options(p)?)?;
    let model = model_landmarks(&art);
    let bounds = frame_bounds(&art);
    let request = AnimationRequest { overrides: solved.animation_overrides.clone(), ..AnimationRequest::default() };
    let posed = posed_positions(&art, &model, &request);
    let background = [126.0 / 255.0, 126.0 / 255.0, 141.0 / 255.0];

    // Matched view: clay, silhouette and semantic parts.
    let [clay, silhouette, semantic] = <[TextureImage; 3]>::try_from(shoot(
        session,
        &doc,
        solved.spec,
        &request,
        width,
        height,
        p,
        background,
        &[RenderPassKind::Beauty, RenderPassKind::Silhouette, RenderPassKind::Semantic],
    )?)
    .map_err(|_| OntogenError::new("internal.render", "expected three renders"))?;
    let model_mask = Mask::from_black_on_white(&silhouette);
    let iou_figure = figure.iou(&model_mask);
    let head_ids: Vec<usize> =
        art.geometry.mesh.part_ids.iter().enumerate().filter(|(_, id)| id.as_str() == "head" || id.starts_with("head/")).map(|(i, _)| i).collect();
    let head_colors: Vec<[u8; 3]> = head_ids.iter().map(|&i| thrum_gen_render::part_color(&art.geometry.mesh.part_ids[i])).collect();
    let model_head = Mask::from_colors(&semantic, &head_colors).and(&model_mask);
    let iou_head = ref_head.as_ref().map(|r| r.iou(&model_head));
    // The same with the model's head cut by the reference's head region too: the region cuts the
    // reference under the jaw and through the ruff, where the model's head part runs on down the
    // throat to the neck seam.
    let iou_head_region = reference.head_mask(&model_head).and_then(|m| ref_head.as_ref().map(|r| r.iou(&m)));

    // Landmarks: where the model's land in this camera, against where the reference put them.
    let mut rows: Vec<Value> = Vec::new();
    let mut lifted_ref: BTreeMap<&str, [f64; 3]> = BTreeMap::new();
    let mut model_pos: BTreeMap<&str, [f64; 3]> = BTreeMap::new();
    let mut ref_points: Vec<(String, [f64; 2], [u8; 4], bool)> = Vec::new();
    let mut model_points: Vec<(String, [f64; 2], [u8; 4], bool)> = Vec::new();
    let mut links: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut used: Vec<(f64, f64)> = Vec::new();
    let mut used_no_ears: Vec<f64> = Vec::new();
    let mut used_body: Vec<(f64, f64)> = Vec::new();
    for r in &reference.landmarks {
        let Some(i) = model.iter().position(|l| l.name == r.name) else { continue };
        let proj = project_with(&solved.spec, bounds, posed[i], width, height);
        let err = proj.map(|q| [q[0] - r.pixel[0], q[1] - r.pixel[1]]);
        let residual = err.map(|e| (e[0] * e[0] + e[1] * e[1]).sqrt());
        let weight = if r.visible { r.weight.max(0.0) } else { 0.0 };
        if let (Some(res), true) = (residual, weight > 0.0) {
            if r.is_body() { &mut used_body } else { &mut used }.push((res, weight));
            if !r.is_body() && !r.name.starts_with("ear.") {
                used_no_ears.push(res);
            }
        }
        rows.push(json!({ "name": r.name, "group": if r.is_body() { "body" } else { "face" }, "reference_px": r.pixel, "model_px": proj, "error_px": err, "residual_px": residual, "weight": weight, "visible": r.visible }));
        ref_points.push((r.name.clone(), r.pixel, if r.visible { GREEN } else { MAGENTA }, !r.visible));
        if let Some(q) = proj {
            model_points.push((r.name.clone(), q, CYAN, true));
            if r.visible {
                links.push((r.pixel, q));
            }
        }
        model_pos.insert(r.name.as_str(), v64(posed[i]));
        if r.visible && r.weight > 0.0 {
            if let Some(l) = lift(&solved.spec, bounds, width, height, r.pixel, posed[i]) {
                lifted_ref.insert(r.name.as_str(), l);
            }
        }
    }
    let projected: BTreeMap<String, [f64; 2]> =
        model.iter().enumerate().filter_map(|(i, l)| Some((l.name.clone(), project_with(&solved.spec, bounds, posed[i], width, height)?))).collect();
    // The ears: clay, and furred (the silhouette with fur; rendered here when the comparison
    // itself is of the clay).
    let furred_mask = if p.bool_or("fur", false) {
        model_mask.clone()
    } else {
        Mask::from_black_on_white(&fur_silhouette(session, &doc, solved.spec, &request, width, height, p, background)?)
    };
    let all_colors: Vec<[u8; 3]> = art.geometry.mesh.part_ids.iter().map(|id| thrum_gen_render::part_color(id)).collect();
    let clay_mask = Mask::from_colors(&semantic, &all_colors);
    let clay_ears = clay_ear_masks(&semantic, &model_mask, &art.geometry.mesh.part_ids);
    let furred_ears = furred_ear_masks(&semantic, &clay_mask, &furred_mask, &art.geometry.mesh.part_ids);
    let ears = matched_ears(&clay_ears, &furred_ears, &|n| projected.get(n).copied());
    // The head and the figure with fur: the reference is furred.
    let iou_figure_furred = figure.iou(&furred_mask);
    let iou_head_furred = ref_head.as_ref().map(|r| r.iou(&furred_part(&Mask::from_colors(&semantic, &head_colors), &clay_mask, &furred_mask)));
    let landmark_rms = rms(used.iter().map(|(r, _)| (*r, 1.0)));
    let landmark_weighted_rms = rms(used.iter().copied());
    let landmark_max = used.iter().map(|(r, _)| *r).fold(0.0, f64::max);
    let landmark_median = {
        let mut r: Vec<f64> = used.iter().map(|(r, _)| *r).collect();
        r.sort_by(|a, b| a.total_cmp(b));
        r.get(r.len() / 2).copied().unwrap_or(0.0)
    };

    // The near eye and the face's heights in the matched view, read off the landmark pixels.
    let eyes_view = eye_measures(&rows);

    // Ratios.
    let mut ratios: Vec<Value> = Vec::new();
    for r in RATIOS {
        let get = |m: &BTreeMap<&str, [f64; 3]>, n: &str| m.get(n).copied();
        let model_value = match (get(&model_pos, r.a.0), get(&model_pos, r.a.1), get(&model_pos, r.b.0), get(&model_pos, r.b.1)) {
            (Some(a1), Some(a2), Some(b1), Some(b2)) if dist(b1, b2) > 1e-9 => Some(dist(a1, a2) / dist(b1, b2)),
            _ => None,
        };
        let ref_value = match (get(&lifted_ref, r.a.0), get(&lifted_ref, r.a.1), get(&lifted_ref, r.b.0), get(&lifted_ref, r.b.1)) {
            (Some(a1), Some(a2), Some(b1), Some(b2)) if dist(b1, b2) > 1e-9 => Some(dist(a1, a2) / dist(b1, b2)),
            _ => None,
        };
        let diff = match (model_value, ref_value) {
            (Some(m), Some(r)) if r.abs() > 1e-12 => Some((m - r) / r * 100.0),
            _ => None,
        };
        ratios.push(json!({ "ratio": r.name, "model": model_value, "reference_estimate": ref_value, "model_vs_reference_percent": diff,
                            "numerator": [r.a.0, r.a.1], "denominator": [r.b.0, r.b.1] }));
    }

    // Overlays at full size, and the difference map.
    std::fs::create_dir_all(&out_dir).map_err(|e| OntogenError::new("io.create_dir", format!("cannot create `{}`: {e}", out_dir.display())))?;
    let ref_overlay = annotate(&image, 1.0, &model_mask.outline(), CYAN, &ref_points.iter().chain(&model_points).cloned().collect::<Vec<_>>(), &links);
    let model_overlay = annotate(&clay, 1.0, &figure.outline(), YELLOW, &ref_points.iter().chain(&model_points).cloned().collect::<Vec<_>>(), &links);
    let difference = figure.difference_image(&model_mask);
    let mut files: Vec<String> = Vec::new();
    let mut save = |name: &str, img: &TextureImage| -> Result<()> {
        let path = out_dir.join(name);
        save_png(img, &path)?;
        files.push(path.display().to_string());
        Ok(())
    };
    save("reference-overlay.png", &ref_overlay)?;
    save("model-overlay.png", &model_overlay)?;
    save("difference.png", &difference)?;
    save("clay-matched.png", &clay)?;
    save("silhouette-matched.png", &silhouette)?;
    // The ears' masks: red the near (left) ear furred, green the far (right) ear furred, blue the
    // clay ears (255 left, 128 right).
    let mut ear_masks = TextureImage::new(width, height);
    for (i, px) in ear_masks.rgba.chunks_exact_mut(4).enumerate() {
        let on = |m: &[(&str, Mask)], k: usize| m.get(k).is_some_and(|(_, m)| m.data[i] != 0);
        px[0] = if on(&furred_ears, 0) { 255 } else { 0 };
        px[1] = if on(&furred_ears, 1) { 255 } else { 0 };
        px[2] = if on(&clay_ears, 0) {
            255
        } else if on(&clay_ears, 1) {
            128
        } else {
            0
        };
        px[3] = 255;
    }
    save("ear-masks.png", &ear_masks)?;
    let contour = super::headform_cmds::contour_comparison(&art, &reference, &image, &figure, &solved, &request, width, height)?;
    if let Some((_, picture)) = &contour {
        save("contours.png", picture)?;
    }

    // Other views of the same head, same lens and distance, so a single-view overfit shows.
    let tile_w = p.ranged("tile", 128, 2048)?.unwrap_or(560) as u32;
    let tile_h = (u64::from(tile_w) * u64::from(height)).div_ceil(u64::from(width)) as u32;
    let mut tiles = vec![
        Tile { image: resize(&ref_overlay, tile_w, tile_h), label: "reference + model outline (cyan), landmarks".into() },
        Tile { image: resize(&model_overlay, tile_w, tile_h), label: "model clay + reference outline (yellow)".into() },
        Tile { image: resize(&difference, tile_w, tile_h), label: format!("mask difference (red ref only, blue model only) iou {iou_figure:.3}") },
    ];
    let mut other_views: Vec<Value> = Vec::new();
    let views = p.list("views").unwrap_or_else(|| vec!["front".into(), "profile".into(), "three-quarter".into()]);
    let orbit = &solved.orbit;
    for view in &views {
        let (yaw, pitch) = match view.as_str() {
            "front" => (0.0, 0.0),
            "profile" => (90.0, 0.0),
            "three-quarter" => (35.0, 10.0),
            other => return Err(invalid(format!("unknown view `{other}`"), "views", "views: front, profile, three-quarter")),
        };
        let spec = CameraSpec::Orbit {
            target: orbit.target.map(|v| v as f32),
            yaw_deg: yaw,
            pitch_deg: pitch,
            distance: orbit.distance as f32,
            projection: Projection::Perspective { fov_y_deg: orbit.fov_y_deg as f32 },
        };
        let img = shoot(session, &doc, spec, &request, width, height, p, background, &[RenderPassKind::Beauty])?.remove(0);
        let marks: Vec<(String, [f32; 3])> = reference
            .landmarks
            .iter()
            .filter_map(|r| {
                let i = model.iter().position(|l| l.name == r.name)?;
                Some((r.name.clone(), posed[i]))
            })
            .collect();
        let skin = super::headform_cmds::skin_of(&art, &request);
        let (drawn, shown, hidden) = super::headform_cmds::draw_landmarks_occluded(&art, skin.as_deref(), &spec, &img, &marks);
        save(&format!("view-{view}.png"), &drawn)?;
        tiles.push(Tile { image: resize(&drawn, tile_w, tile_h), label: format!("model {view} (landmarks; hidden ones are grey rings)") });
        other_views.push(json!({ "view": view, "file": format!("view-{view}.png"), "camera": spec, "landmarks_visible": shown, "landmarks_hidden": hidden }));
    }
    let title = format!("{} vs {}", doc.creature_id, Path::new(&reference.image).file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()));
    let sheet = contact_sheet(&tiles, 3, &title)?;
    save("sheet.png", &sheet)?;

    let stale = solved.state_hash.as_deref().is_some_and(|h| json!(doc.hashes.state) != json!(h));
    let mut result = json!({
        "creature": summary(&doc), "camera_file": camera_path.display().to_string(), "camera_stale": stale,
        "reference": reference.source.display().to_string(), "width": width, "height": height,
        "matched_camera_only": {
            "note": "These measures depend on the solved camera: they say how well the model can be made to look like the reference from one view, not whether its form matches.",
            "silhouette_iou": iou_figure, "head_iou": iou_head, "head_iou_in_region": iou_head_region,
            "furred": { "silhouette_iou": iou_figure_furred, "head_iou": iou_head_furred, "note": "the model with fur against the reference (whose outline is furred): the head is every furred pixel nearer to the head's clay than to the body's" },
            "silhouette_pixels": { "reference": figure.area(), "model": model_mask.area(), "head_reference": ref_head.as_ref().map(Mask::area), "head_model": model_head.area() },
            "silhouette_fur": p.bool_or("fur", false),
            "head_definition": { "reference": "the figure inside `head_region.polygon` of the reference file", "model": "visible pixels of every semantic part `head` or `head/...` (including ears)" },
            "landmark_error_px": { "note": "face landmarks with weight above 0", "rms": landmark_rms, "rms_without_ears": rms(used_no_ears.iter().map(|r| (*r, 1.0))), "weighted_rms": landmark_weighted_rms, "median": landmark_median, "max": landmark_max, "used": used.len() },
            "body_landmark_error_px": { "note": "body anchors with weight above 0; the camera is fitted to the face by default, so these show how the body sits against a head-matched camera", "rms": rms(used_body.iter().map(|(r, _)| (*r, 1.0))), "max": used_body.iter().map(|(r, _)| *r).fold(0.0, f64::max), "used": used_body.len() },
            "landmarks": rows,
            "eyes": eyes_view,
            "ears": ears,
            "reference_ratio_estimates": "The reference's ratios are estimated by lifting its landmark pixels through the solved camera onto the plane across the view direction at the depth of the model's own landmark, so depth differences are the model's: they are a matched-camera estimate.",
        },
        "view_independent": {
            "note": "Computed in 3D on the model's landmark positions: they do not depend on any camera. `ratios[].model` is the model's value; `reference_estimate` is the matched-camera estimate above, shown beside it.",
            "ratios": ratios,
        },
        "files": files, "sheet": out_dir.join("sheet.png").display().to_string(), "other_views": other_views,
    });
    if let Some((value, _)) = contour {
        result["matched_camera_only"]["head_contour"] = value;
    }
    write_atomic(&out_dir.join("compare.json"), serde_json::to_string_pretty(&result)?.as_bytes())?;
    Ok(result)
}

/// Bands of the matched view's eye measures: the reference's value times `1 ± EYE_VIEW_TOL`.
const EYE_VIEW_TOL: f64 = 0.12;

/// The near (left) eye and the face's heights in the matched view, from the landmark pixels of the
/// reference and of the model: the eye's opening (inner to outer corner, upper lid's peak to lower
/// lid's lowest point) and its height over its width; the opening's height over the face's height
/// (crown to chin, image rows); where the eye line lies between crown (0) and chin (1); the
/// opening's width over the distance between the eyes' centres. Each with the reference's value,
/// the model's, and a band of `EYE_VIEW_TOL` round the reference's.
fn eye_measures(rows: &[Value]) -> Value {
    let px = |name: &str, key: &str| -> Option<[f64; 2]> {
        let r = rows.iter().find(|r| r["name"] == name)?;
        let a = r[key].as_array()?;
        Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
    };
    let d = |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
    let measures = |key: &str| -> Option<BTreeMap<&'static str, f64>> {
        let p = |n: &str| px(n, key);
        let w = d(p("eye.left.canthus.inner")?, p("eye.left.canthus.outer")?);
        let h = d(p("eye.left.lid.upper.peak")?, p("eye.left.lid.lower.low")?);
        let (crown, chin, eye) = (p("crown")?, p("chin")?, p("eye.left.centre")?);
        let face = chin[1] - crown[1];
        let spacing = d(eye, p("eye.right.centre")?);
        if w < 1e-9 || face.abs() < 1e-9 || spacing < 1e-9 {
            return None;
        }
        Some(BTreeMap::from([
            ("opening_height_over_width", h / w),
            ("opening_height_over_face_height", h / face),
            ("eye_line_crown_to_chin", (eye[1] - crown[1]) / face),
            ("opening_width_over_eye_spacing", w / spacing),
        ]))
    };
    let (Some(r), Some(m)) = (measures("reference_px"), measures("model_px")) else { return Value::Null };
    let mut out = serde_json::Map::new();
    out.insert(
        "note".into(),
        json!("the near (left) eye's opening and the face's heights read off the landmark pixels of the reference and the model in the matched view; band: the reference's value within EYE_VIEW_TOL (12%)"),
    );
    for (k, rv) in &r {
        let mv = m[k];
        let band = [rv * (1.0 - EYE_VIEW_TOL), rv * (1.0 + EYE_VIEW_TOL)];
        out.insert((*k).into(), json!({ "reference": rv, "model": mv, "band": band, "in_band": mv >= band[0] && mv <= band[1] }));
    }
    Value::Object(out)
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(
            "reference.show",
            "Draw a reference's landmarks, silhouette outline and head region on its image, and write the figure mask. With `creature`, list which landmarks the creature and the reference share.",
            vec![
                reference_param(),
                opt("out", Ty::Path, "Directory to write `reference-landmarks.png` and `reference-mask.png` into (created if missing). Omit to write nothing."),
                opt("creature", Ty::Path, "A creature to match landmark names against."),
                def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level (only with `creature`)."),
                def("texture_size", Ty::U64, "64", "Baked texture size (16..4096); no colours are read."),
                opt("tick", Ty::U64, "Developmental tick, as in `capture`."),
            ],
            "`reference`, `image`, `size`, `landmarks`, `visible`, `fit_weight_total`, `figure_pixels`, `head_pixels`, `silhouette_rule`, `files`; with `creature`: `matched`, `missing_in_model`, `missing_in_reference`, `model_landmarks` (every landmark of the creature: bind position, whether it moves with the head, its bone).",
            show,
        ),
        CommandSpec::new(
            "reference.fit",
            "Solve the camera (yaw, pitch, roll, field of view, distance, pan) that puts the creature's face landmarks onto a reference's, by weighted 2D landmark error with a prior on the lens; optionally also a head pose. Deterministic. Writes a camera file (`ontogen.camera/1`) that `render --camera <file>` and `capture --camera <file>` use.",
            vec![
                creature_param(),
                reference_param(),
                opt("out", Ty::Path, "Camera file to write. Default: `<creature stem>.camera.json` next to the creature file (required for a session handle)."),
                def("landmarks", Ty::Enum(&["face", "head", "all"]), DEFAULT_FIT_LANDMARKS, "Which reference landmarks the fit uses: `face` the face's own landmarks (the ears' are scored but carry no weight, so the camera does not follow the ears under review), `head` the face's and the ears', `all` also the body anchors (group `body` in the reference file). `head_pose` always uses every landmark."),
                def("head_pose", Ty::Bool, "false", "Also solve a rotation of the `head/skull` bone (its local x, y and z, in degrees, within the joint limits). Needs landmarks that are not on the head (body points) in the reference to fix the camera; the camera roll is then held at 0."),
                opt("huber_px", Ty::F64, "Pixel error beyond which the loss grows linearly (Huber), so landmarks the model cannot reach do not drag the camera off the ones it can. Default 3% of the image height; 0 is plain least squares."),
                opt("fov_min", Ty::F64, "Smallest vertical field of view the solver may use, degrees. Default 15."),
                opt("fov_max", Ty::F64, "Largest vertical field of view the solver may use, degrees. Default 60."),
                opt("prior_px", Ty::F64, "Strength of the lens prior: a lens one `fov_sigma` from `fov_prior` costs as much as every used landmark being this many pixels further off (by weight). Also the head angles' pull, in pixels per 30 degrees. Default 0.4% of the image height."),
                opt("fov_prior", Ty::F64, "Centre of the lens prior, degrees of vertical field of view. Default 35."),
                opt("fov_sigma", Ty::F64, "Width of the lens prior: one standard deviation as a factor on the field of view (above 1). Default 1.2."),
                def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
                def("texture_size", Ty::U64, "64", "Baked texture size (16..4096); no colours are read."),
                opt("tick", Ty::U64, "Developmental tick to fit: earlier than now rewinds, later advances (in memory only)."),
                art_param(),
            ],
            "`out` (the camera file), `camera` (target, yaw_deg, pitch_deg, roll_deg, fov_y_deg, distance, pan), `spec` (the equivalent explicit `CameraSpec`), `head_pose`, `rms_px` (over landmarks with weight above 0), `weighted_rms_px`, `median_px`, `max_px`, `fov_at_limit` (the solved lens sits at `fov_min` or `fov_max`: the landmarks want a flatter or wider view than allowed), `at_bound` (every parameter that ends on a limit: `fov`, `pitch`, `head.x|y|z`), `converged`, `used`, `worst` (the five worst landmarks), `landmarks` (reference_px, model_px, error_px, residual_px, weight, visible, used; worst first), `missing_in_model`, `missing_in_reference`, `width`, `height`.",
            fit_cmd,
        )
        ,
        CommandSpec::new(
            "reference.compare",
            "Render clay and silhouette from a solved camera at the reference's size and measure: silhouette IoU (whole figure and head), per-landmark pixel error and landmark ratios; writes overlays (reference with the model's outline, clay with the reference's outline), a mask difference map and a sheet with frontal, profile and three-quarter views of the model beside the matched view (landmarks in those views are occlusion-tested: hidden ones are grey rings). When the reference file has `head_contour` segments, also measures the distance from each to the model's projected head outline and draws both (`contours.png`).",
            vec![
                creature_param(),
                reference_param(),
                opt("camera", Ty::Path, "The camera file `reference fit` wrote. Default: `<creature stem>.camera.json` next to the creature file."),
                req("out", Ty::Path, "Directory to write the overlays, `difference.png`, `sheet.png`, the matched and extra views and `compare.json` into (created if missing)."),
                def("views", Ty::List, "front,profile,three-quarter", "Extra model views on the sheet, same lens and distance as the matched camera: front, profile, three-quarter."),
                def("fur", Ty::Bool, "false", "Include fur in the model silhouette (the reference silhouette includes its fur); the clay and the data passes never show fur."),
                def("tile", Ty::U64, "560", "Width of a sheet tile in pixels (128..2048)."),
                def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
                def("texture_size", Ty::U64, "256", "Baked texture size (16..4096)."),
                opt("tick", Ty::U64, "Developmental tick, as in `reference fit`."),
                art_param(),
            ],
            "`matched_camera_only` (silhouette_iou, head_iou, head_iou_in_region (the model's head also cut by the head region), pixel counts, landmark_error_px, landmarks, notes), `view_independent` (ratios: model value, reference estimate, difference in percent), `files`, `sheet`, `other_views` (each with the landmarks visible and hidden in it), `camera_stale` (the creature changed since the camera was solved); `matched_camera_only.ears` (each ear's matched-view silhouette: `sides` furred and banded against the reference's furred ears, `clay` the bare leather; masks in `ear-masks.png`), `matched_camera_only.furred` (head and figure IoU with fur); with a `head_contour` in the reference file also `matched_camera_only.head_contour` (per segment: mean, max, rms and signed mean distance in pixels between the reference head outline and the model's) and `contours.png`.",
            compare,
        )
        .gpu(),
    ]
}
