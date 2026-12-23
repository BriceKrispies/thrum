//! Head-form evaluation: `reference measure`, `reference folds` and `reference review`, and the
//! pieces `reference compare`, `render` and `capture` use (the head contour comparison, the control
//! cage overlay, occlusion-tested landmarks).
//!
//! * `reference measure` measures the head surface of any creature in head widths: side profile,
//!   front outline, concavities, proportions, cranium roundness, continuity and self-intersections by
//!   part (`crate::headform`). No GPU; writes the JSON and a plot of the curves.
//! * `reference folds` marks the fold edges and self-intersections on a clay render of the head.
//! * `reference review` fits the camera to a reference and writes everything a sculpting pass needs
//!   to one directory, with one contact sheet.

use super::handlers::{creature_param, quality, summary, QUALITIES};
use super::reference_cmds::{frame_bounds, invalid, resize, shoot, DEFAULT_REFERENCE};
use super::render_cmds::{at_tick, save_png};
use super::{art_param, def, opt, req, run as run_command, with_call_art, CommandSpec, Params, Ty};
use crate::annotate::{Scene, Subject, ViewSpec};
use crate::headform::draw::{draw_cage, draw_marks, plot_curves};
use crate::headform::folds::{find_folds, locate_crossings, summarize_crossings, summarize_folds, Crossing, FoldInput, FoldReport, Locator};
use crate::headform::{measure, HeadInput, HeadMeasures, MeasureOptions, DEFAULT_WINDOW};
use crate::image::{blit, contact_sheet, extend_down, Tile};
use crate::reference::contour::{self, compare_segments, draw_comparison, rasterize_triangles, trace_outline};
use crate::reference::{Mask, Reference, SolvedCamera};
use crate::session::{write_atomic, Session};
use crate::synth::{Artifacts, SynthOptions};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use thrum_gen_core::{AnimationRequest, MeshData, MeshQuality, OntogenError, Result, TextureImage};
use thrum_gen_mesh::HeadCage;
use thrum_gen_render::{camera_matrices, project_point, CameraSpec, Projection, RenderPassKind};

/// Default fold threshold, degrees of normal change across an edge.
pub const DEFAULT_FOLD_DEG: f64 = 35.0;
const BACKGROUND: [f32; 3] = [126.0 / 255.0, 126.0 / 255.0, 141.0 / 255.0];
/// Vertical field of view of the head close-ups, degrees.
const CLOSEUP_FOV: f32 = 30.0;

// ------------------------------------------------------------------ the head surface

/// The continuous surface of a creature's head in its final mesh.
pub(crate) struct HeadSurface {
    pub vertices: BTreeSet<u32>,
    pub triangles: Vec<[u32; 3]>,
    pub rule: &'static str,
}

/// True for a part id that belongs to the head's own surface (not its ears, eyes, horns or teeth).
fn is_head_surface_part(id: &str) -> bool {
    (id == "head" || id.starts_with("head/")) && !["head/ear", "head/eye", "head/horn", "head/mouth/tooth"].iter().any(|p| id.starts_with(p))
}

/// The head's vertices and triangles: the head cage's vertices (group `cage`) when the mesh has
/// them, else the vertices of the head's semantic parts other than ears, eyes, horns and teeth.
pub(crate) fn head_surface(mesh: &MeshData) -> HeadSurface {
    let (vertices, rule): (BTreeSet<u32>, &'static str) = match mesh.groups.get("cage") {
        Some(g) => (g.iter().map(|x| x.0).collect(), "the head cage's vertices (mesh group `cage`)"),
        None => (
            (0..mesh.positions.len() as u32)
                .filter(|&v| mesh.vertex_part.get(v as usize).and_then(|&p| mesh.part_ids.get(p as usize)).is_some_and(|id| is_head_surface_part(id)))
                .collect(),
            "the vertices of the head's semantic parts other than ears, eyes, horns and teeth",
        ),
    };
    let triangles = mesh.indices.chunks_exact(3).filter(|t| t.iter().all(|v| vertices.contains(v))).map(|t| [t[0], t[1], t[2]]).collect();
    HeadSurface { vertices, triangles, rule }
}

/// Everything the head measures need, from a synthesized creature.
pub(crate) fn head_input(art: &Artifacts, quality: MeshQuality) -> Result<(HeadInput, HeadSurface)> {
    let mesh = &art.geometry.mesh;
    let surface = head_surface(mesh);
    if surface.triangles.is_empty() {
        return Err(OntogenError::new("mesh.no_head_surface", "the creature's mesh has no head surface")
            .subject("head")
            .hint("the head measures need a head with landmarks (a caged head, or semantic head parts)"));
    }
    let graph = &art.geometry.graph;
    let landmarks = graph.landmarks.iter().map(|(n, l)| (n.clone(), l.position.map(f64::from))).collect();
    let cranium: BTreeSet<u32> = ["crown", "occiput", "forehead", "temple.left", "temple.right"]
        .iter()
        .filter_map(|g| mesh.groups.get(*g))
        .flat_map(|g| g.iter().filter(|x| x.1 >= 0.5).map(|x| x.0))
        .filter(|v| surface.vertices.contains(v))
        .collect();
    let unit_m = thrum_gen_mesh::head_sculpt(graph, quality).ok().flatten().map(|s| f64::from(s.head_width));
    let groups: std::collections::BTreeMap<String, Vec<u32>> = mesh
        .groups
        .iter()
        .filter(|(name, _)| name.as_str() != "cage")
        .map(|(name, g)| (name.clone(), g.iter().filter(|x| x.1 >= 0.5 && surface.vertices.contains(&x.0)).map(|x| x.0).collect::<Vec<u32>>()))
        .filter(|(_, ids)| ids.len() >= 6)
        .collect();
    let neck_zone = mesh.zone_names.iter().position(|n| n == "neck");
    let neck: BTreeSet<u32> = match neck_zone {
        Some(z) if mesh.zones.len() == mesh.positions.len() => surface.vertices.iter().copied().filter(|&v| usize::from(mesh.zones[v as usize]) == z).collect(),
        _ => BTreeSet::new(),
    };
    // Each ear's own triangles (every vertex on a part under `head/ear.<side>`).
    let mut ears: std::collections::BTreeMap<String, Vec<[u32; 3]>> = std::collections::BTreeMap::new();
    for side in ["left", "right"] {
        let prefix = format!("head/ear.{side}");
        let on = |v: u32| {
            mesh.vertex_part
                .get(v as usize)
                .and_then(|&p| mesh.part_ids.get(p as usize))
                .is_some_and(|id| id == &prefix || id.starts_with(&format!("{prefix}/")))
        };
        let tris: Vec<[u32; 3]> = mesh.indices.chunks_exact(3).filter(|t| t.iter().all(|&v| on(v))).map(|t| [t[0], t[1], t[2]]).collect();
        if !tris.is_empty() {
            ears.insert(side.to_string(), tris);
        }
    }
    let input = HeadInput {
        ears,
        positions: mesh.positions.iter().map(|p| p.map(f64::from)).collect(),
        triangles: surface.triangles.clone(),
        landmarks,
        cranium: (cranium.len() >= 12).then(|| cranium.into_iter().collect()),
        unit_m,
        groups,
        neck,
        eye_radius_m: graph.nodes.iter().flat_map(|n| n.parts.iter()).find(|p| p.kind == thrum_gen_core::PartKind::Eyeball).map(|p| f64::from(p.size[0])),
    };
    Ok((input, surface))
}

/// Mesh vertices of the head that lie on a marked crease, from the head cage's creases and the
/// stencils of its subdivision; and a note on how it was decided.
pub(crate) fn crease_vertices(art: &Artifacts, quality: MeshQuality) -> (BTreeSet<u32>, String) {
    let mesh = &art.geometry.mesh;
    // A face cage marks its creases itself: the mesh group `crease` (weight 1 on the vertices of
    // the deliberate creases, carried through the subdivision like every cage group).
    if let Some(marked) = mesh.groups.get("crease") {
        let out: BTreeSet<u32> = marked.iter().filter(|x| x.1 >= 0.999).map(|x| x.0).collect();
        let note = format!("{} head vertices lie on the creases the head cage marks (mesh group `crease`)", out.len());
        return (out, note);
    }
    let Some(cage_group) = mesh.groups.get("cage") else {
        return (BTreeSet::new(), "the mesh has no head cage group, so no edge is treated as a marked crease".into());
    };
    let result = match thrum_gen_mesh::head_cage(&art.geometry.graph, quality) {
        Ok(Some(r)) => r,
        Ok(None) => return (BTreeSet::new(), "the head has no cage, so no edge is treated as a marked crease".into()),
        Err(e) => return (BTreeSet::new(), format!("the head cage could not be built ({}), so no edge is treated as a marked crease", e.message)),
    };
    if result.positions.len() != cage_group.len() || result.stencils.len() != cage_group.len() {
        return (BTreeSet::new(), "the cage's final vertices do not match the mesh's head vertices, so no edge is treated as a marked crease".into());
    }
    // The body join moves the vertices at the neck: only vertices where the cage's own subdivision
    // agrees with the mesh can be judged by their stencils.
    let agrees = |k: usize| {
        let (p, q) = (result.positions[k], mesh.positions[cage_group[k].0 as usize]);
        (0..3).all(|a| (p[a] - q[a]).abs() <= 1e-3)
    };
    let matching = (0..cage_group.len()).filter(|&k| agrees(k)).count();
    if matching * 2 < cage_group.len() {
        return (BTreeSet::new(), "the head cage's final vertices differ from the mesh's head vertices, so no edge is treated as a marked crease".into());
    }
    let on: BTreeSet<u32> = result.cage.creases.iter().filter(|c| c.2 > 0.0).flat_map(|c| [c.0, c.1]).collect();
    let mut out = BTreeSet::new();
    for (k, st) in result.stencils.iter().enumerate() {
        let support: Vec<&(u32, f32)> = st.iter().filter(|s| s.1.abs() > 1e-6).collect();
        if agrees(k) && !support.is_empty() && support.iter().all(|s| on.contains(&s.0)) {
            out.insert(cage_group[k].0);
        }
    }
    (
        out,
        format!(
            "a vertex is on a marked crease when its subdivision stencil is supported only by cage vertices of creased edges ({} cage creases; {} of {} head vertices match the cage's own subdivision, the rest, near the neck join, are not judged)",
            result.cage.creases.len(),
            matching,
            cage_group.len()
        ),
    )
}

/// Measures, folds and crossings of a creature's head.
pub(crate) struct Analysis {
    pub measures: HeadMeasures,
    pub folds: FoldReport,
    pub crossings: Vec<Crossing>,
    pub json: Value,
    pub positions: Vec<[f64; 3]>,
}

pub(crate) fn analyse(art: &Artifacts, quality: MeshQuality, window: f64, fold_deg: f64) -> Result<Analysis> {
    let (input, surface) = head_input(art, quality)?;
    let measures = measure(&input, &MeasureOptions { window })
        .map_err(|e| OntogenError::new("mesh.head_measure", e).subject("head").hint("the creature needs the eye centre landmarks and a head surface"))?;
    let mesh = &art.geometry.mesh;
    let (creases, crease_note) = crease_vertices(art, quality);
    let fold_input = FoldInput {
        positions: &input.positions,
        triangles: &input.triangles,
        vertex_part: &mesh.vertex_part,
        parts: &mesh.part_ids,
        crease_vertices: &creases,
    };
    let folds = find_folds(&fold_input, fold_deg);
    // Crossings of the head's own surface, found on the head triangles alone.
    let head_mesh = MeshData { positions: mesh.positions.clone(), indices: input.triangles.iter().flatten().copied().collect(), ..Default::default() };
    let pairs = thrum_gen_mesh::surface_intersections(&head_mesh, 100_000);
    let crossings = locate_crossings(&fold_input, &pairs);
    let frame = measures.frame.clone();
    let local = move |p: [f64; 3]| frame.local(p);
    let locator = Locator { local: &local, landmarks: &measures.curves.landmarks };
    let mut json = measures.json.clone();
    let mut continuity = summarize_folds(&folds, &locator);
    continuity["crease_marking"] = json!(crease_note);
    continuity["marked_crease_vertices"] = json!(creases.len());
    json["continuity"] = continuity;
    json["self_intersections"] = summarize_crossings(&crossings, &locator);
    json["surface"]["selected_by"] = json!(surface.rule);
    Ok(Analysis { measures, folds, crossings, json, positions: input.positions })
}

// ------------------------------------------------------------------ cameras and scenes

/// Skinning matrices of the pose a request asks for; `None` for the bind pose.
pub(crate) fn skin_of(art: &Artifacts, request: &AnimationRequest) -> Option<Vec<[f32; 16]>> {
    if request.overrides.is_empty() && request.animation == "bind" && request.look_at.is_none() {
        return None;
    }
    crate::synth::Synthesizer::pose(art, request).ok().map(|mut pose| {
        thrum_gen_rig::clamp_pose(&art.geometry.rig, &mut pose);
        thrum_gen_rig::skin_matrices(&art.geometry.rig, &pose)
    })
}

/// An occlusion scene over a creature's mesh for one camera (only its visibility test is used, so the
/// semantic image is blank).
fn blank_scene<'a>(art: &'a Artifacts, skin: Option<&'a [[f32; 16]]>, spec: &CameraSpec, width: u32, height: u32, blank: &'a TextureImage) -> Scene<'a> {
    let subject = Subject { mesh: &art.geometry.mesh, graph: &art.geometry.graph, rig: &art.geometry.rig, skin, design: None, analysis: None };
    let view = ViewSpec { matrices: camera_matrices(spec, frame_bounds(art), width as f32 / height as f32), width, height };
    Scene::new(subject, view, blank)
}

/// Landmark marks over a render: visible ones as cyan discs, hidden ones (the surface is in front of
/// them) as small grey rings.
pub(crate) fn draw_landmarks_occluded(
    art: &Artifacts,
    skin: Option<&[[f32; 16]]>,
    spec: &CameraSpec,
    img: &TextureImage,
    points: &[(String, [f32; 3])],
) -> (TextureImage, usize, usize) {
    use crate::image::{draw_ring, fill_disc};
    let blank = TextureImage::new(img.width, img.height);
    let scene = blank_scene(art, skin, spec, img.width, img.height, &blank);
    let tol = scene.occlusion_tolerance();
    let mut out = img.clone();
    let (mut shown, mut hidden) = (0, 0);
    for (_, p) in points {
        let Some((px, by)) = scene.visibility(*p) else { continue };
        let (x, y) = (px[0].round() as i64, px[1].round() as i64);
        if by <= tol {
            fill_disc(&mut out, x, y, 3, [40, 220, 255, 255]);
            shown += 1;
        } else {
            draw_ring(&mut out, x, y, 3, [150, 150, 160, 255]);
            hidden += 1;
        }
    }
    (out, shown, hidden)
}

/// The head cage of a creature, ready to be drawn over renders.
pub(crate) struct CageOverlay {
    cage: HeadCage,
    tolerance: f32,
}

impl CageOverlay {
    /// `Ok(None)` when the creature's head has no cage.
    pub fn new(art: &Artifacts, quality: MeshQuality) -> Result<Option<CageOverlay>> {
        let Some(r) = thrum_gen_mesh::head_cage(&art.geometry.graph, quality)? else { return Ok(None) };
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &r.cage.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        // The control cage lies a little inside the limit surface: an edge counts as visible
        // when the surface is no more than a tenth of the cage's width in front of it.
        Ok(Some(CageOverlay { tolerance: 0.1 * (hi[0] - lo[0]).max(1e-3), cage: r.cage }))
    }

    pub fn topology(&self) -> &str {
        &self.cage.id
    }

    /// `img` with the cage drawn over it, as seen by `spec`.
    pub fn draw(&self, art: &Artifacts, spec: &CameraSpec, img: &TextureImage) -> TextureImage {
        let blank = TextureImage::new(img.width, img.height);
        let scene = blank_scene(art, None, spec, img.width, img.height, &blank);
        let mut out = img.clone();
        draw_cage(&mut out, &scene, &self.cage, self.tolerance);
        out
    }
}

/// An orbit camera framing the creature's head surface (the cage's vertices outside the neck zone; ears
/// are not framed) from `view`: `front`, `profile` or `three-quarter`.
pub(crate) fn head_camera(art: &Artifacts, view: &str) -> Result<CameraSpec> {
    let mesh = &art.geometry.mesh;
    let surface = head_surface(mesh);
    let neck_zone = mesh.zone_names.iter().position(|n| n == "neck");
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for &v in &surface.vertices {
        let in_neck = neck_zone.is_some_and(|z| mesh.zones.get(v as usize).is_some_and(|&k| usize::from(k) == z));
        if in_neck {
            continue;
        }
        let p = mesh.positions[v as usize];
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if lo[0] > hi[0] {
        return Err(OntogenError::new("mesh.no_head_surface", "the creature's mesh has no head parts to frame").subject("head"));
    }
    let target = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
    let radius = 0.5 * ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt() * 0.85;
    let (yaw_deg, pitch_deg) = match view {
        "front" => (0.0, 0.0),
        "profile" => (90.0, 0.0),
        "three-quarter" => (35.0, 10.0),
        other => return Err(invalid(format!("unknown view `{other}`"), "view", "views: front, profile, three-quarter")),
    };
    let distance = radius * 1.1 / (CLOSEUP_FOV.to_radians() / 2.0).sin();
    Ok(CameraSpec::Orbit { target, yaw_deg, pitch_deg, distance, projection: Projection::Perspective { fov_y_deg: CLOSEUP_FOV } })
}

fn shot(session: &mut Session, doc: &thrum_gen_core::CreatureDocument, spec: CameraSpec, size: u32, pass: RenderPassKind, p: &Params) -> Result<TextureImage> {
    Ok(shoot(session, doc, spec, &AnimationRequest::default(), size, size, p, BACKGROUND, &[pass])?.remove(0))
}

// ------------------------------------------------------------------ reference contour comparison

/// The head contour comparison of `reference compare`: per-segment distances from the reference's
/// outline segments to the model's projected head outline, and the picture. `None` when the
/// reference has no `head_contour`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn contour_comparison(
    art: &Artifacts,
    reference: &Reference,
    image: &TextureImage,
    figure: &Mask,
    solved: &SolvedCamera,
    request: &AnimationRequest,
    width: u32,
    height: u32,
) -> Result<Option<(Value, TextureImage)>> {
    let Some(hc) = &reference.head_contour else { return Ok(None) };
    let outline = trace_outline(figure);
    let segments = hc.resolve(&outline)?;
    let mesh = &art.geometry.mesh;
    let surface = head_surface(mesh);
    let skin = skin_of(art, request);
    let positions = match &skin {
        Some(s) => thrum_gen_rig::deform_positions(mesh, s),
        None => mesh.positions.clone(),
    };
    let m = camera_matrices(&solved.spec, frame_bounds(art), width as f32 / height as f32);
    let proj: Vec<Option<[f64; 2]>> =
        positions.iter().map(|p| project_point(&m, *p, width, height).map(|q| [f64::from(q.pixel[0]), f64::from(q.pixel[1])])).collect();
    let tris: Vec<[[f64; 2]; 3]> = surface.triangles.iter().filter_map(|t| Some([proj[t[0] as usize]?, proj[t[1] as usize]?, proj[t[2] as usize]?])).collect();
    let model = rasterize_triangles(width, height, &tris);
    let errors = compare_segments(&segments, &model);
    let scale = (0.02 * f64::from(height)).max(8.0);
    let picture = draw_comparison(image, &model, &errors, scale);
    let (n, sum): (usize, f64) = errors.iter().fold((0, 0.0), |a, e| (a.0 + e.samples.len(), a.1 + e.samples.iter().map(|s| s.1.abs()).sum::<f64>()));
    let value = json!({
        "definition": "the reference's head outline as named segments (`head_contour` in the reference file: stretches of the figure's silhouette and hand-traced stretches where the face is in front of an ear or the ruff); for samples every 2 px along a segment, the distance to the nearest pixel of the model's head outline, the outline of the union of the head surface's triangles projected through the solved camera (ears, eyes and other parts excluded)",
        "sign": "signed_mean_px is positive where the model extends beyond the reference outline, negative where it falls short",
        "model_outline": "projected triangles of the head's continuous surface",
        "model_head_pixels": model.area(),
        "segments": errors.iter().map(contour::SegmentError::to_json).collect::<Vec<_>>(),
        "mean_px": if n > 0 { Some(sum / n as f64) } else { None },
        "max_px": errors.iter().map(contour::SegmentError::max).fold(0.0, f64::max),
        "colour_scale_px": scale,
        "file": "contours.png",
    });
    Ok(Some((value, picture)))
}

// ------------------------------------------------------------------ commands

fn out_dir(p: &Params) -> Result<PathBuf> {
    let dir = PathBuf::from(p.need("out")?);
    std::fs::create_dir_all(&dir).map_err(|e| OntogenError::new("io.create_dir", format!("cannot create `{}`: {e}", dir.display())))?;
    Ok(dir)
}

fn analysis_of(session: &mut Session, p: &Params) -> Result<(thrum_gen_core::CreatureDocument, Artifacts, Analysis)> {
    let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
    let art = session.synth.synthesize(&doc, SynthOptions::new(quality(p), 64))?;
    let a = analyse(&art, quality(p), p.f64("window").unwrap_or(DEFAULT_WINDOW), p.f64("fold_deg").unwrap_or(DEFAULT_FOLD_DEG))?;
    Ok((doc, art, a))
}

fn curve_plot(doc: &thrum_gen_core::CreatureDocument, a: &Analysis) -> TextureImage {
    let j = &a.json;
    let at = |v: &Value, a: &str, b: &str| Some([v.get(a)?.as_f64()?, v.get(b)?.as_f64()?]);
    let stop = at(&j["profile"]["concavity"]["stop"]["deepest_at"], "fwd", "up");
    plot_curves(&a.measures.curves, &format!("{} head curves, head widths ({:.3} m)", doc.creature_id, a.measures.frame.unit), stop)
}

fn measure_cmd(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| measure_inner(s, p))
}

fn measure_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let (doc, _art, a) = analysis_of(session, p)?;
    let mut result = a.json.clone();
    result["creature"] = summary(&doc);
    if p.has("out") {
        let dir = out_dir(p)?;
        let mut files = Vec::new();
        let json_path = dir.join("measures.json");
        write_atomic(&json_path, serde_json::to_string_pretty(&result)?.as_bytes())?;
        files.push(json_path.display().to_string());
        let plot = dir.join("head-curves.png");
        save_png(&curve_plot(&doc, &a), &plot)?;
        files.push(plot.display().to_string());
        result["files"] = json!(files);
    }
    Ok(result)
}

fn view_of(p: &Params) -> &str {
    p.str("view").unwrap_or("three-quarter")
}

fn folds_cmd(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| folds_inner(s, p))
}

fn folds_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let (doc, art, a) = analysis_of(session, p)?;
    let size = p.ranged("size", 128, 4096)?.unwrap_or(1024) as u32;
    let spec = head_camera(&art, view_of(p))?;
    let clay = shot(session, &doc, spec, size, RenderPassKind::Beauty, p)?;
    let blank = TextureImage::new(size, size);
    let scene = blank_scene(&art, None, &spec, size, size, &blank);
    let mut img = clay;
    let (edges, rings) = draw_marks(&mut img, &scene, &a.folds.flagged, a.folds.threshold_deg, &a.crossings, &a.positions);
    let out = PathBuf::from(p.need("out")?);
    let hash = save_png(&img, &out)?;
    Ok(json!({
        "out": out.display().to_string(), "png_hash": hash, "view": view_of(p), "camera": spec, "creature": summary(&doc),
        "fold_edges_flagged": a.folds.flagged.len(), "fold_edges_drawn": edges, "crossings": a.crossings.len(), "crossings_drawn": rings,
        "continuity": a.json["continuity"], "self_intersections": a.json["self_intersections"],
    }))
}

fn review_cmd(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| review_inner(s, p))
}

/// Parameters of a sub-command call carrying the creature, quality, tick and art of this one.
fn forward(p: &Params, extra: Value) -> Value {
    let mut v = extra;
    for key in ["creature", "reference", "quality", "tick", "art", "texture_size"] {
        if let Some(x) = p.json(key) {
            if key != "texture_size" || p.has("texture_size") {
                v[key] = x.clone();
            }
        }
    }
    v
}

fn load_png(path: &Path) -> Result<TextureImage> {
    let bytes = std::fs::read(path).map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{}`: {e}", path.display())))?;
    thrum_gen_export::decode_png(&bytes)
}

fn review_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let dir = out_dir(p)?;
    let creature = p.need("creature")?;
    let tile = p.ranged("tile", 160, 1200)?.unwrap_or(480) as u32;
    let size = p.ranged("size", 256, 2048)?.unwrap_or(1024) as u32;
    let mut files: Vec<String> = Vec::new();

    // 1. Fit the camera to the reference and compare from it.
    let camera_path = dir.join("camera.json");
    let fit = run_command(session, "reference.fit", forward(p, json!({ "out": camera_path.display().to_string() })))?;
    let compare_dir = dir.join("compare");
    let compare = run_command(
        session,
        "reference.compare",
        forward(p, json!({ "camera": camera_path.display().to_string(), "out": compare_dir.display().to_string(), "tile": tile.max(128) })),
    )?;
    files.push(camera_path.display().to_string());
    files.push(compare_dir.join("sheet.png").display().to_string());
    files.push(compare_dir.join("compare.json").display().to_string());

    // 2. Measures, folds and crossings.
    let (doc, art, a) = analysis_of(session, p)?;
    let mut measures = a.json.clone();
    measures["creature"] = summary(&doc);
    let measures_path = dir.join("measures.json");
    write_atomic(&measures_path, serde_json::to_string_pretty(&measures)?.as_bytes())?;
    files.push(measures_path.display().to_string());
    let plot = curve_plot(&doc, &a);
    save_png(&plot, &dir.join("head-curves.png"))?;
    files.push(dir.join("head-curves.png").display().to_string());

    // 3. Head close-ups.
    let mut tiles: Vec<Tile> = Vec::new();
    let add = |tiles: &mut Vec<Tile>, files: &mut Vec<String>, name: &str, label: &str, img: &TextureImage| -> Result<()> {
        let path = dir.join(name);
        save_png(img, &path)?;
        files.push(path.display().to_string());
        tiles.push(Tile { image: resize(img, tile, tile), label: label.to_string() });
        Ok(())
    };
    let square = |img: TextureImage| -> TextureImage {
        // Reference-sized images are square for the dog; others are fitted to a square tile.
        if img.width == img.height {
            img
        } else {
            let s = img.width.max(img.height);
            let mut out = TextureImage::new(s, s);
            blit(&mut out, &img, (s - img.width) / 2, (s - img.height) / 2);
            out
        }
    };
    add(
        &mut tiles,
        &mut files,
        "matched-reference.png",
        "reference + model outline (matched camera)",
        &square(load_png(&compare_dir.join("reference-overlay.png"))?),
    )?;
    let contours = compare_dir.join("contours.png");
    if contours.exists() {
        add(&mut tiles, &mut files, "matched-contours.png", "head contour error (green to red)", &square(load_png(&contours)?))?;
    } else {
        add(&mut tiles, &mut files, "matched-clay.png", "model clay + reference outline", &square(load_png(&compare_dir.join("model-overlay.png"))?))?;
    }
    let views = ["front", "profile", "three-quarter"];
    let mut cams = Vec::new();
    for v in views {
        let spec = head_camera(&art, v)?;
        let img = shot(session, &doc, spec, size, RenderPassKind::Beauty, p)?;
        add(&mut tiles, &mut files, &format!("clay-{v}.png"), &format!("clay {v}"), &img)?;
        cams.push((v, spec, img));
    }
    let three = cams[2].1;
    let profile = cams[1].1;
    let zebra = shot(session, &doc, three, size, RenderPassKind::Reflection, p)?;
    add(&mut tiles, &mut files, "zebra-three-quarter.png", "zebra three-quarter", &zebra)?;
    let zebra_p = shot(session, &doc, profile, size, RenderPassKind::Reflection, p)?;
    add(&mut tiles, &mut files, "zebra-profile.png", "zebra profile", &zebra_p)?;
    let planes = shot(session, &doc, three, size, RenderPassKind::Planes, p)?;
    add(&mut tiles, &mut files, "planes-three-quarter.png", "planes three-quarter", &planes)?;
    let curvature = shot(session, &doc, three, size, RenderPassKind::Curvature, p)?;
    add(&mut tiles, &mut files, "curvature-three-quarter.png", "curvature (convex warm, concave cool)", &curvature)?;
    let curvature_p = shot(session, &doc, profile, size, RenderPassKind::Curvature, p)?;
    add(&mut tiles, &mut files, "curvature-profile.png", "curvature profile", &curvature_p)?;

    // 4. Cage overlay and fold map on the three-quarter clay.
    let mut cage_note = Value::Null;
    let clay3 = &cams[2].2;
    match CageOverlay::new(&art, quality(p))? {
        Some(c) => {
            let img = c.draw(&art, &three, clay3);
            add(&mut tiles, &mut files, "cage-three-quarter.png", &format!("control cage {}", c.topology()), &img)?;
            cage_note = json!(c.topology());
        }
        None => add(&mut tiles, &mut files, "cage-three-quarter.png", "no head cage", clay3)?,
    }
    let blank = TextureImage::new(size, size);
    let scene = blank_scene(&art, None, &three, size, size, &blank);
    let mut folds_img = clay3.clone();
    let (edges, rings) = draw_marks(&mut folds_img, &scene, &a.folds.flagged, a.folds.threshold_deg, &a.crossings, &a.positions);
    add(&mut tiles, &mut files, "folds-three-quarter.png", "folds and crossings", &folds_img)?;

    // 5. The contact sheet: tiles, then the curves.
    let columns = 4;
    let title = format!("{} head review, {} vs {}", doc.creature_id, creature, p.str("reference").unwrap_or(DEFAULT_REFERENCE));
    let mut sheet = contact_sheet(&tiles, columns, &title)?;
    let strip_h = (u64::from(sheet.width) * u64::from(plot.height)).div_ceil(u64::from(plot.width)) as u32;
    sheet = extend_down(&sheet, strip_h + 8, [24, 26, 30, 255]);
    let strip = resize(&plot, sheet.width, strip_h);
    let y = sheet.height - strip_h - 4;
    blit(&mut sheet, &strip, 0, y);
    let sheet_path = dir.join("review.png");
    let hash = save_png(&sheet, &sheet_path)?;
    files.push(sheet_path.display().to_string());

    let c = &compare["matched_camera_only"];
    Ok(json!({
        "out": dir.display().to_string(), "review": sheet_path.display().to_string(), "png_hash": hash, "files": files,
        "creature": summary(&doc),
        "camera": { "file": camera_path.display().to_string(), "rms_px": fit["rms_px"], "median_px": fit["median_px"], "max_px": fit["max_px"], "fov_at_limit": fit["fov_at_limit"], "at_bound": fit["at_bound"] },
        "compare": { "silhouette_iou": c["silhouette_iou"], "head_iou": c["head_iou"], "landmark_error_px": c["landmark_error_px"], "head_contour": c["head_contour"] },
        "head": {
            "unit": measures["unit"], "ratios": measures["ratios"], "stop_concavity": measures["profile"]["concavity"]["stop"],
            "concavity": measures["concavity"]["headline"], "cranium_sphere": measures["cranium"]["sphere"],
            "folds_flagged": a.folds.flagged.len(), "fold_edges_drawn": edges, "crossings": a.crossings.len(), "crossings_drawn": rings,
        },
        "cage": cage_note,
        "close_up_cameras": cams.iter().map(|(v, s, _)| json!({ "view": v, "camera": s })).collect::<Vec<_>>(),
    }))
}

pub fn specs() -> Vec<CommandSpec> {
    let reference = def(
        "reference",
        Ty::Path,
        DEFAULT_REFERENCE,
        "The reference annotation file (`ontogen.reference/1`): image, silhouette rule, head region, head contour segments and landmarks.",
    );
    let shape = |extra: Vec<super::ParamSpec>| -> Vec<super::ParamSpec> {
        let mut v = vec![creature_param()];
        v.extend(extra);
        v.push(def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."));
        v.push(opt("tick", Ty::U64, "Developmental tick, as in `capture`."));
        v.push(art_param());
        v
    };
    let window = def("window", Ty::F64, "0.12", "Half-width of the concavity window, in head widths of profile arc: the surface point is compared with the chord between the profile points this far either side.");
    let fold_deg = def("fold_deg", Ty::F64, "35", "Dihedral threshold of a fold edge, degrees of normal change across a mesh edge.");
    vec![
        CommandSpec::new(
            "reference.measure",
            "Measure a creature's head surface in head widths: the side profile curve (nape, crown, forehead, stop, bridge, nose, lips, chin, throat) and the front outline (width by height), concavity at the stop and under the orbit, muzzle width over eye spacing, cheek width over temple width, cranium roundness (sphere and ellipsoid fits), muzzle projection beyond the brow, abrupt normal changes (folds) and self-intersections by part. Needs no reference and no GPU; with `out` also writes `measures.json` and `head-curves.png`.",
            shape(vec![
                opt("out", Ty::Path, "Directory to write `measures.json` and `head-curves.png` into (created if missing). Omit to write nothing."),
                window,
                fold_deg,
            ]),
            "`schema`, `unit` (metres per head width and how it was set), `frame`, `surface`, `profile` (`points`, `stations`, `concavity.stop`, `stop_angle_deg`, `muzzle_projection_beyond_brow`), `front_outline` (`stations`, `curve`), `sections` (`muzzle`), `ratios`, `concavity` (per cage group: mean and deepest dip, most convex bulge), `cranium` (sphere and ellipsoid fits with residuals), `landmarks` (head coordinates), `continuity` (fold edges by part with magnitude and place), `self_intersections` (by pair of parts), `missing`, `files`.",
            measure_cmd,
        ),
        CommandSpec::new(
            "reference.folds",
            "Draw a creature's head close-up in clay with its fold edges (orange to red by angle) and self-intersections (magenta rings) marked, and report them by part. Hidden marks are left out or dimmed.",
            shape(vec![
                req("out", Ty::Path, "PNG file to write."),
                def("view", Ty::Enum(&["front", "profile", "three-quarter"]), "three-quarter", "Head close-up view."),
                def("size", Ty::U64, "1024", "Image side in pixels (128..4096)."),
                def("texture_size", Ty::U64, "64", "Baked texture size (16..4096); no colours are read."),
                window,
                fold_deg,
            ]),
            "`out`, `view`, `camera`, `fold_edges_flagged`, `fold_edges_drawn`, `crossings`, `crossings_drawn`, `continuity`, `self_intersections`.",
            folds_cmd,
        )
        .gpu(),
        CommandSpec::new(
            "reference.review",
            "Everything a head sculpting pass needs in one directory: fits the camera to a reference and compares (sheet, overlays, contour error), measures the head, renders head close-ups in clay (front, profile, three-quarter), zebra, planes and curvature, the control cage over clay and the fold map, and writes one contact sheet `review.png` with the curves beneath it.",
            shape(vec![
                reference,
                req("out", Ty::Path, "Directory to write everything into (created if missing): `review.png`, `camera.json`, `measures.json`, `head-curves.png`, `compare/` (`sheet.png`, `compare.json`, ...) and each close-up."),
                def("tile", Ty::U64, "480", "Width of a contact-sheet tile in pixels (160..1200)."),
                def("size", Ty::U64, "1024", "Side of each close-up render in pixels (256..2048)."),
                def("texture_size", Ty::U64, "256", "Baked texture size (16..4096)."),
                window,
                fold_deg,
            ]),
            "`review` (the contact sheet), `files`, `camera` (fit quality), `compare` (silhouette and head IoU, landmark error, head contour error by segment), `head` (unit, ratios, stop concavity, concavity of the stop, under the orbit and other regions, cranium sphere fit, fold and crossing counts), `cage` (topology drawn), `close_up_cameras`.",
            review_cmd,
        )
        .gpu(),
    ]
}
