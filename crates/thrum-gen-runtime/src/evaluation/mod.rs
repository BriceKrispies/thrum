//! Form evaluation of a head: whether its surface is one integrated sculptural form, whether it
//! is valid geometry, and (separately) how well it matches a reference.
//!
//! Everything here is pure geometry on an [`EvalInput`] (positions and triangles tagged skin, neck,
//! eye, ear, other head part and body, with the mesh's groups, creases and landmarks). The command
//! (`eval form`, `commands/eval_form_cmds.rs`) builds one from a creature; [`fixture`] builds the
//! calibration fixtures. The views are drawn by a CPU rasteriser ([`raster`]) with fixed cameras,
//! a fixed neutral clay material and fixed lights, so every run is bit-identical on every machine.
//!
//! Measures are in head widths (the realized skull width when known) in the head frame of
//! [`crate::headform`]: `(lat, up, fwd)`, +lat the creature's left, origin between the eye centres.
//! Families (each documented in its module and in docs/agent-api.md, `eval.form`):
//!
//! * validity ([`defects`]): degenerate faces, slivers, non-manifold edges and vertices, unexpected
//!   boundaries, flipped faces, self-crossings of the skin; the whole figure's for context;
//! * coherence: [`sharpness`] (one skin or several shells; undeclared sharp features),
//!   [`enclosure`] (how each eyeball sits in the skin), [`junctions`] (the valley between named
//!   regions), [`silhouette`] (outline structure per view), [`depth`] (forward order of features and
//!   relief profiles);
//! * match: landmark error, head IoU and contour distance against a reference (command layer).
//!
//! Every gated number is a row checked against [`thresholds::THRESHOLDS`], the one table of bands.

pub mod defects;
pub mod depth;
pub mod enclosure;
pub mod fixture;
pub mod junctions;
pub mod raster;
pub mod sharpness;
pub mod sheet;
pub mod silhouette;
pub mod thresholds;

use crate::headform::{build_frame, Frame, HeadInput};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_mesh::analysis::{RayCaster, Topology};

pub use junctions::{default_junctions, JunctionSpec};
pub use raster::Camera;

/// Schema id of `evaluation.json`.
pub const SCHEMA: &str = "ontogen.evaluation/1";

/// One eyeball.
#[derive(Clone, Debug)]
pub struct Eye {
    /// `left` or `right` (the creature's).
    pub side: String,
    /// Centre, model space, metres.
    pub centre: [f64; 3],
    /// Radius, metres.
    pub radius: f64,
    /// Gaze direction, model space, when known; else it is derived from the eye's opening
    /// landmarks, else taken as outward and forward.
    pub gaze: Option<[f64; 3]>,
    /// The eyeball's own triangles (indexing `positions`).
    pub triangles: Vec<[u32; 3]>,
}

/// What the evaluation reads.
#[derive(Clone, Debug, Default)]
pub struct EvalInput {
    /// A short name for titles.
    pub label: String,
    /// Positions, model space, metres (+Y up).
    pub positions: Vec<[f64; 3]>,
    /// The head's continuous skin (the neck stub included).
    pub skin: Vec<[u32; 3]>,
    /// Vertices of the neck stub (left out of the head's outline and measures).
    pub neck: BTreeSet<u32>,
    pub eyes: Vec<Eye>,
    /// Each ear's triangles by side.
    pub ears: Vec<(String, Vec<[u32; 3]>)>,
    /// Other head parts (horns, teeth, ...): drawn and in the outline with ears, not measured.
    pub other: Vec<[u32; 3]>,
    /// Everything else of the figure: drawn, and checked as the whole figure's defects.
    pub body: Vec<[u32; 3]>,
    /// Named regions: vertex and weight. A vertex belongs to a region's core at weight 0.5 or more.
    pub groups: BTreeMap<String, Vec<(u32, f32)>>,
    /// Vertices on deliberate creases (lid rims, lip line, nostril rims, the nose pad's edge).
    pub crease: BTreeSet<u32>,
    /// Landmarks by name, model space.
    pub landmarks: BTreeMap<String, [f64; 3]>,
    /// Metres per head width, when known.
    pub unit_m: Option<f64>,
    /// The region pairs whose junctions are measured.
    pub junctions: Vec<JunctionSpec>,
    /// Crossing triangle pairs of the whole figure's continuous surface, when the caller counted
    /// them (`thrum_gen_mesh::surface_intersections`).
    pub figure_crossings: Option<usize>,
    /// Names of the parts in `other` (reported).
    pub other_parts: Vec<String>,
}

/// Options of [`evaluate`].
#[derive(Clone, Debug)]
pub struct EvalOptions {
    /// Side of the square masks the outline measures are read on, pixels.
    pub silhouette_px: u32,
    /// Cameras to use instead of the head's own framing (a baseline's), by view name.
    pub cameras: BTreeMap<String, Camera>,
    /// A baseline's orthographic outlines in head widths, by view name (for silhouette distances).
    pub baseline_outlines: BTreeMap<String, Vec<[f64; 2]>>,
}

impl Default for EvalOptions {
    fn default() -> Self {
        EvalOptions { silhouette_px: 1024, cameras: BTreeMap::new(), baseline_outlines: BTreeMap::new() }
    }
}

/// A point the sheet marks on the clay views.
#[derive(Clone, Debug)]
pub struct Mark {
    /// `junction`, `collar`, `sharp`, `crossing`, `proud`.
    pub kind: &'static str,
    pub label: String,
    /// Model space.
    pub point: [f64; 3],
}

/// A measured number with its key (the thresholds table matches keys).
#[derive(Clone, Debug)]
pub struct Row {
    pub key: String,
    pub value: Option<f64>,
    /// Set when the row is reported but deliberately not gated (a declared crease, say).
    pub ungated: Option<&'static str>,
}

impl Row {
    pub fn new(key: impl Into<String>, value: Option<f64>) -> Row {
        Row { key: key.into(), value, ungated: None }
    }
}

/// A relief profile: line name, its height (head widths) and `(lat, fwd or NaN, hit an eye)` samples.
pub type ReliefLine = (String, f64, Vec<(f64, f64, bool)>);

/// The result: the JSON document and what the drawing needs.
#[derive(Clone, Debug)]
pub struct Evaluation {
    pub json: Value,
    pub marks: Vec<Mark>,
    pub frame: Frame,
    /// The fixed views, in sheet order.
    pub cameras: Vec<(String, Camera)>,
    /// Relief profiles `(name, [(lat, fwd or NaN, hit an eye)])`.
    pub relief: Vec<ReliefLine>,
    /// Outline analyses per view (for drawing hulls and notches).
    pub outlines: Vec<silhouette::ViewOutline>,
    pub rows: Vec<thresholds::Checked>,
    /// The measured skin (see [`Ctx`]): drawn as the head in the silhouette pass.
    pub measured_skin: Vec<[u32; 3]>,
    /// Whether the head is recognisable (sa 8.10 R) and what it lacks.
    pub recognisable: (bool, Vec<String>),
}

/// R (sa 8.10): the head has its recognisable parts: at least one eyeball, a nose (group `nose` or
/// landmark `nose.tip`) and a mouth (a `lip.*` group or a `mouth.corner.*` / `lip.front` landmark).
/// With a reference the landmark error must also be in band (added by [`add_rows`]).
pub(crate) fn recognisable(ctx: &Ctx) -> (bool, Vec<String>) {
    let g = &ctx.input.groups;
    let lm = &ctx.input.landmarks;
    let mut missing = Vec::new();
    if ctx.eyes.is_empty() {
        missing.push("eyes".to_string());
    }
    if !g.contains_key("nose") && !lm.contains_key("nose.tip") {
        missing.push("nose".to_string());
    }
    if !g.keys().any(|k| k.starts_with("lip.")) && !lm.keys().any(|k| k.starts_with("mouth.corner") || k == "lip.front") {
        missing.push("mouth".to_string());
    }
    (missing.is_empty(), missing)
}

/// The top view's muzzle waist (headform `top_view.muzzle_waist`), when the head measures run.
fn muzzle_waist(ctx: &Ctx) -> Option<f64> {
    let hi = HeadInput {
        positions: ctx.input.positions.clone(),
        triangles: ctx.input.skin.clone(),
        landmarks: ctx.input.landmarks.clone(),
        unit_m: ctx.input.unit_m,
        neck: ctx.input.neck.clone(),
        ..Default::default()
    };
    let m = crate::headform::measure(&hi, &crate::headform::MeasureOptions::default()).ok()?;
    m.json["profile_measures"]["top_view"]["muzzle_waist"]["value"].as_f64()
}

pub(crate) fn r4(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}
pub(crate) fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(crate) fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(crate) fn scale(a: [f64; 3], k: f64) -> [f64; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub(crate) fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}
pub(crate) fn unit(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = norm(a);
    (n > 1e-12).then(|| scale(a, 1.0 / n))
}

/// An eye in head coordinates.
#[derive(Clone, Debug)]
pub(crate) struct LocalEye {
    pub side: String,
    pub centre: [f64; 3],
    pub radius: f64,
    pub gaze: [f64; 3],
    pub gaze_source: &'static str,
}

/// Points binned in a uniform grid for radius queries.
pub(crate) struct PointGrid {
    cell: f64,
    bins: BTreeMap<[i64; 3], Vec<u32>>,
}

impl PointGrid {
    pub fn new(points: &[[f64; 3]], ids: impl Iterator<Item = u32>, cell: f64) -> PointGrid {
        let mut bins: BTreeMap<[i64; 3], Vec<u32>> = BTreeMap::new();
        for v in ids {
            bins.entry(Self::key(points[v as usize], cell)).or_default().push(v);
        }
        PointGrid { cell, bins }
    }
    fn key(p: [f64; 3], cell: f64) -> [i64; 3] {
        [(p[0] / cell).floor() as i64, (p[1] / cell).floor() as i64, (p[2] / cell).floor() as i64]
    }
    /// Ids within `r` of `p` (`r` at most the cell size), in ascending order.
    pub fn within(&self, points: &[[f64; 3]], p: [f64; 3], r: f64) -> Vec<u32> {
        let c = Self::key(p, self.cell);
        let reach = (r / self.cell).ceil() as i64;
        let mut out = Vec::new();
        for dx in -reach..=reach {
            for dy in -reach..=reach {
                for dz in -reach..=reach {
                    if let Some(v) = self.bins.get(&[c[0] + dx, c[1] + dy, c[2] + dz]) {
                        out.extend(v.iter().copied().filter(|&u| norm(sub(points[u as usize], p)) <= r));
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }
}

/// Everything the measures share.
pub(crate) struct Ctx<'a> {
    pub input: &'a EvalInput,
    pub frame: Frame,
    /// Every position in head coordinates.
    pub local: Vec<[f64; 3]>,
    /// The measured skin: triangles not wholly in the neck nor wholly below the jaw's underside.
    pub skin: Vec<[u32; 3]>,
    /// Outward unit normals of the skin's vertices (welded across UV seams), head coordinates.
    pub normals: Vec<[f64; 3]>,
    /// Ray casts against the whole skin (neck included).
    pub skin_caster: RayCaster,
    /// Ray casts against the skin and the eyeballs.
    pub face_caster: RayCaster,
    pub lm: BTreeMap<String, [f64; 3]>,
    pub eyes: Vec<LocalEye>,
    pub skin_vertices: BTreeSet<u32>,
    /// Median skin edge length, head widths.
    pub edge: f64,
}

/// The head frame: from the eyes when the head has both eye centres, else a fallback from the
/// model axes (+X left, +Y up) with the forward axis towards `nose.tip` when present (else +Z).
fn frame_of(input: &EvalInput) -> (Frame, Option<String>) {
    let hi = HeadInput {
        positions: input.positions.clone(),
        triangles: input.skin.clone(),
        landmarks: input.landmarks.clone(),
        unit_m: input.unit_m,
        ..Default::default()
    };
    match build_frame(&hi) {
        Ok(f) => (f, None),
        Err(why) => {
            let verts: BTreeSet<u32> = input
                .skin
                .iter()
                .flatten()
                .copied()
                .filter(|v| !input.neck.contains(v))
                .chain(input.eyes.iter().flat_map(|e| e.triangles.iter().flatten().copied()))
                .collect();
            let n = verts.len().max(1) as f64;
            let c = verts.iter().fold([0.0; 3], |m, &v| add(m, scale(input.positions[v as usize], 1.0 / n)));
            let lat = [1.0, 0.0, 0.0];
            let fwd0 = input.landmarks.get("nose.tip").map(|p| sub(*p, c)).and_then(|d| unit([0.0, d[1], d[2]])).unwrap_or([0.0, 0.0, 1.0]);
            let up = unit(cross(fwd0, lat)).unwrap_or([0.0, 1.0, 0.0]);
            let (lo, hi) = verts.iter().fold((f64::MAX, f64::MIN), |m, &v| {
                let x = input.positions[v as usize][0];
                (m.0.min(x), m.1.max(x))
            });
            let unit_m = input.unit_m.filter(|u| *u > 1e-9).unwrap_or((hi - lo).max(1e-6));
            (
                Frame {
                    origin: c,
                    lat,
                    up,
                    fwd: fwd0,
                    unit: unit_m,
                    unit_source: if input.unit_m.is_some() { "given (the realized skull width)" } else { "measured (lateral extent of the head)" },
                    forward_source: "fallback: model axes (+X left, +Y up), forward towards nose.tip when present",
                },
                Some(why),
            )
        }
    }
}

/// The local direction of a model-space vector.
pub(crate) fn local_dir(frame: &Frame, d: [f64; 3]) -> [f64; 3] {
    [dot(d, frame.lat), dot(d, frame.up), dot(d, frame.fwd)]
}

/// Model-space point of a head-coordinate point.
pub(crate) fn model_point(frame: &Frame, p: [f64; 3]) -> [f64; 3] {
    add(frame.origin, add(add(scale(frame.lat, p[0] * frame.unit), scale(frame.up, p[1] * frame.unit)), scale(frame.fwd, p[2] * frame.unit)))
}

impl<'a> Ctx<'a> {
    fn new(input: &'a EvalInput) -> (Ctx<'a>, Option<String>) {
        let (frame, fallback) = frame_of(input);
        let local: Vec<[f64; 3]> = input.positions.iter().map(|p| frame.local(*p)).collect();
        // The measured skin: without the neck stub, and without triangles wholly below the jaw's
        // underside (the lower of chin and throat, less 0.02 head widths), where a neck continues.
        let floor = ["chin", "throat"]
            .iter()
            .filter_map(|n| input.landmarks.get(*n).map(|p| frame.local(*p)[1]))
            .fold(None, |m: Option<f64>, y| Some(m.map_or(y, |m: f64| m.min(y))))
            .map(|y| y - 0.02);
        let skin: Vec<[u32; 3]> = input
            .skin
            .iter()
            .filter(|t| !t.iter().all(|v| input.neck.contains(v)))
            .filter(|t| floor.is_none_or(|f| !t.iter().all(|&v| local[v as usize][1] < f)))
            .copied()
            .collect();
        let skin = if skin.is_empty() { input.skin.clone() } else { skin };
        let skin_vertices: BTreeSet<u32> = input.skin.iter().flatten().copied().collect();
        // Welded vertex normals, oriented outward over the whole skin.
        let topo = Topology::new(&local, &input.skin);
        let mut wn = vec![[0.0f64; 3]; topo.points.len()];
        for (f, face) in topo.faces.iter().enumerate() {
            let a = topo.area(f);
            let n = topo.normal(f);
            for &v in face {
                wn[v as usize] = add(wn[v as usize], scale(n, a));
            }
        }
        let centroid = {
            let n = topo.points.len().max(1) as f64;
            topo.points.iter().fold([0.0; 3], |m, p| add(m, scale(*p, 1.0 / n)))
        };
        let outward: f64 = topo.points.iter().zip(&wn).map(|(p, n)| dot(*n, sub(*p, centroid))).sum();
        let sign = if outward < 0.0 { -1.0 } else { 1.0 };
        let mut normals = vec![[0.0f64; 3]; local.len()];
        for (v, &w) in topo.weld.iter().enumerate() {
            if w != u32::MAX {
                normals[v] = unit(scale(wn[w as usize], sign)).unwrap_or([0.0; 3]);
            }
        }
        let edge = topo.median_edge();
        let skin_caster = RayCaster::new(&local, &input.skin);
        let mut face_tris = input.skin.clone();
        for e in &input.eyes {
            face_tris.extend(e.triangles.iter().copied());
        }
        let face_caster = RayCaster::new(&local, &face_tris);
        let lm: BTreeMap<String, [f64; 3]> = input.landmarks.iter().map(|(k, v)| (k.clone(), frame.local(*v))).collect();
        let eyes = input
            .eyes
            .iter()
            .map(|e| {
                let c = frame.local(e.centre);
                let (gaze, gaze_source) = match e.gaze.and_then(|g| unit(local_dir(&frame, g))) {
                    Some(g) => (g, "given"),
                    None => {
                        let opening: Vec<[f64; 3]> = ["canthus.inner", "canthus.outer", "lid.upper.peak", "lid.lower.low"]
                            .iter()
                            .filter_map(|n| lm.get(&format!("eye.{}.{n}", e.side)).copied())
                            .collect();
                        let from_opening = (opening.len() == 4).then(|| unit(sub(scale(opening.iter().fold([0.0; 3], |m, p| add(m, *p)), 0.25), c))).flatten();
                        match from_opening {
                            Some(g) => (g, "centre to the middle of the eye's opening landmarks"),
                            None => (unit([c[0].signum() * 0.4, 0.0, 0.9]).unwrap_or([0.0, 0.0, 1.0]), "assumed: outward 0.4, forward 0.9"),
                        }
                    }
                };
                LocalEye { side: e.side.clone(), centre: c, radius: e.radius / frame.unit, gaze, gaze_source }
            })
            .collect();
        (Ctx { input, frame, local, skin, normals, skin_caster, face_caster, lm, eyes, skin_vertices, edge }, fallback)
    }

    /// Core vertices of a region (weight at least 0.5) on the given vertex set.
    pub fn core(&self, group: &str) -> Option<BTreeSet<u32>> {
        let g = self.input.groups.get(group)?;
        let s: BTreeSet<u32> = g.iter().filter(|x| x.1 >= 0.5).map(|x| x.0).collect();
        (!s.is_empty()).then_some(s)
    }

    /// The landmark nearest a head-coordinate point (for naming places), with its distance.
    pub fn nearest_landmark(&self, p: [f64; 3]) -> Option<(String, f64)> {
        self.lm
            .iter()
            .filter(|(_, q)| norm(sub(**q, p)) < 1.5)
            .map(|(n, q)| (n.clone(), norm(sub(*q, p))))
            .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
    }

    /// `{lat, up, fwd, near}` of a head-coordinate point.
    pub fn place(&self, p: [f64; 3]) -> Value {
        let near = self.nearest_landmark(p);
        json!({ "lat": r4(p[0]), "up": r4(p[1]), "fwd": r4(p[2]), "near": near.as_ref().map(|n| n.0.clone()), "near_distance": near.map(|n| r4(n.1)) })
    }
}

/// Evaluates a head. Never fails: what the input lacks is reported under `not_present`.
pub fn evaluate(input: &EvalInput, opts: &EvalOptions) -> Evaluation {
    let (ctx, fallback) = Ctx::new(input);
    let mut rows: Vec<Row> = Vec::new();
    let mut marks: Vec<Mark> = Vec::new();
    let mut not_present: Vec<String> = Vec::new();
    if let Some(why) = &fallback {
        not_present.push(format!("head frame from the eyes ({why}); a fallback frame is used"));
    }

    let validity = defects::measure(&ctx, &mut rows, &mut marks);
    let assembly = sharpness::assembly(&ctx, &mut rows, &mut marks);
    let undeclared = sharpness::undeclared(&ctx, &mut rows, &mut marks);
    let enclosure = enclosure::measure(&ctx, &mut rows, &mut marks, &mut not_present);
    let junction = junctions::measure(&ctx, &mut rows, &mut marks, &mut not_present);
    let cameras = raster::head_views(&ctx, &opts.cameras);
    let (silhouettes, outlines) = silhouette::measure(&ctx, &cameras, opts.silhouette_px, &mut rows, &opts.baseline_outlines);
    let waist = muzzle_waist(&ctx);
    rows.push(Row::new("silhouette.top.muzzle_waist_hw", waist));
    let creases = junctions::crease_seams(&ctx, &mut rows, &mut not_present);
    let recognisable = recognisable(&ctx);
    let (depth_json, relief) = depth::measure(&ctx, &mut not_present);

    let checked = thresholds::check(&rows);
    let summary = thresholds::summarize(&checked, recognisable.clone());
    let json = json!({
        "schema": SCHEMA,
        "label": input.label,
        "frame": {
            "origin": ctx.frame.origin.map(r4), "lat": ctx.frame.lat.map(r4), "up": ctx.frame.up.map(r4), "fwd": ctx.frame.fwd.map(r4),
            "metres_per_head_width": r4(ctx.frame.unit), "unit_source": ctx.frame.unit_source, "forward_source": ctx.frame.forward_source,
            "units": "head widths unless a key says otherwise; positions are (lat, up, fwd): +lat the creature's left, origin between the eye centres",
        },
        "summary": summary,
        "validity": validity,
        "coherence": {
            "assembly": assembly,
            "undeclared_sharpness": undeclared,
            "enclosure": enclosure,
            "junctions": junction,
            "crease_seams": creases,
            "silhouettes": silhouettes,
            "depth": depth_json,
        },
        "rows": checked.iter().map(thresholds::Checked::to_json).collect::<Vec<_>>(),
        "thresholds": thresholds::table_json(),
        "views": cameras.iter().map(|(n, c)| json!({ "view": n, "camera": c.to_json() })).collect::<Vec<_>>(),
        "not_present": not_present,
        "counts": {
            "skin_triangles": input.skin.len(), "eyes": input.eyes.len(), "ears": input.ears.len(),
            "groups": input.groups.len(), "crease_vertices": input.crease.len(), "landmarks": input.landmarks.len(),
            "median_skin_edge_hw": r4(ctx.edge), "other_head_parts": input.other_parts,
        },
    });
    Evaluation { json, marks, frame: ctx.frame.clone(), cameras, relief, outlines, rows: checked, measured_skin: ctx.skin.clone(), recognisable }
}

/// Adds rows measured outside [`evaluate`] (the reference match), with their JSON block under
/// `key`, and recomputes the checked rows and the summary.
pub fn add_rows(eval: &mut Evaluation, rows: Vec<Row>, key: &str, block: Value) {
    let mut all: Vec<Row> = eval.rows.iter().map(|c| c.row.clone()).collect();
    all.extend(rows);
    eval.rows = thresholds::check(&all);
    let mut r = eval.recognisable.clone();
    if eval.rows.iter().any(|c| c.row.key == "match.landmark_rms_frac" && c.pass == Some(false)) {
        r.0 = false;
        r.1.push("landmark error against the reference out of band".into());
    }
    eval.json["summary"] = thresholds::summarize(&eval.rows, r);
    eval.json["rows"] = json!(eval.rows.iter().map(thresholds::Checked::to_json).collect::<Vec<_>>());
    eval.json[key] = block;
}

/// The evaluation input of a synthesized mesh and its graph (a face cage's mesh marks its creases
/// with the group `crease`; without it no edge is a declared crease).
pub fn input_of_mesh(mesh: &thrum_gen_core::MeshData, graph: &thrum_gen_core::AnatomyGraph, quality: thrum_gen_core::MeshQuality, label: &str) -> EvalInput {
    let crease: BTreeSet<u32> = mesh.groups.get("crease").map(|g| g.iter().filter(|x| x.1 >= 0.999).map(|x| x.0).collect()).unwrap_or_default();
    crate::commands::eval_form_cmds::input_of_parts(mesh, graph, crease, quality, label)
}

/// The evaluation input of a creature held by a session (file or handle), at medium quality.
pub fn input_of_creature(session: &mut crate::Session, creature: &str, label: &str) -> thrum_gen_core::Result<EvalInput> {
    let doc = session.load_creature(creature)?;
    let art = session.synth.synthesize(&doc, crate::synth::SynthOptions::new(thrum_gen_core::MeshQuality::Medium, 64))?;
    Ok(crate::commands::eval_form_cmds::input_of(&art, thrum_gen_core::MeshQuality::Medium, label))
}
