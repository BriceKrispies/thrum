//! The visual evaluation harness: headless contact sheets and JSON measurements that let an agent
//! (or a person) judge a creature, a comparison, a development, a motion or a population without
//! opening a window. Every sheet is composed with [`crate::image`] and written as a PNG; every
//! function returns the JSON result the matching `eval.*` command prints.
//!
//! Sheets are grids with a title bar and a label under each tile. Rows with fewer tiles than the
//! grid has columns are padded with blank tiles, so a sheet's size follows from its tile count and
//! columns alone (`image::sheet_size`). Tiles of one sheet share framing and lighting.

use crate::commands::handlers::summary;
use crate::commands::render_cmds::save_png;
use crate::creature::{self, EventInput};
use crate::image::{contact_sheet, fill, sheet_size, Tile};
use crate::qc;
use crate::session::{RenderOptions, SceneItem, Session};
use crate::synth::{SynthOptions, Synthesizer};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::Path;
use thrum_gen_anatomy::body_metrics;
use thrum_gen_core::{AnatomyGraph, AnimationRequest, CreatureDocument, Emotion, EventKind, MeshQuality, OntogenError, Result, StructureKind, TextureImage};
use thrum_gen_render::{CameraSpec, Overlays, Projection, RenderPassKind, ViewPreset};

/// Default texture size baked for harness renders (`Session::eval_texture_size`).
/// Most tiles a development sheet shows across.
pub const MAX_STAGES: usize = 12;
/// Frames in a motion row.
pub const MOTION_FRAMES: usize = 6;
/// Time into `idle` at which expressions are shown.
pub const EXPRESSION_TIME: f32 = 0.7;
/// The emotions of the expression sheet, in tile order.
pub const EMOTION_TILES: [&str; 8] = thrum_gen_animation::EMOTIONS;

/// A perspective preset camera.
pub fn persp(view: ViewPreset) -> CameraSpec {
    CameraSpec::Preset { view, projection: Projection::Perspective { fov_y_deg: 35.0 }, zoom: 1.15 }
}

/// An orthographic preset camera: no perspective distortion, for measuring.
pub fn ortho(view: ViewPreset) -> CameraSpec {
    CameraSpec::Preset { view, projection: Projection::Orthographic { height: 0.0 }, zoom: 1.0 }
}

/// The pose a standing creature is shown in: `stance` (its characteristic pose) when the creature
/// supports it, otherwise the bind pose. Structure views keep `bind`.
pub fn standing(doc: &CreatureDocument) -> AnimationRequest {
    let animation = if doc.animation.animations.iter().any(|a| a == "stance") { "stance" } else { "bind" };
    AnimationRequest { animation: animation.to_string(), ..Default::default() }
}

/// One render of one creature.
pub struct Shot<'a> {
    pub doc: &'a CreatureDocument,
    pub request: AnimationRequest,
    pub camera: CameraSpec,
    pub pass: RenderPassKind,
    pub size: u32,
    pub quality: MeshQuality,
    pub overlays: Overlays,
    /// Frame bounds shared by several shots; `None` frames the creature itself.
    pub bounds: Option<([f32; 3], [f32; 3])>,
}

impl<'a> Shot<'a> {
    pub fn new(doc: &'a CreatureDocument, camera: CameraSpec, pass: RenderPassKind, size: u32, quality: MeshQuality) -> Shot<'a> {
        Shot { doc, request: AnimationRequest::default(), camera, pass, size, quality, overlays: Overlays::default(), bounds: None }
    }
    pub fn request(mut self, request: AnimationRequest) -> Self {
        self.request = request;
        self
    }
    pub fn overlays(mut self, overlays: Overlays) -> Self {
        self.overlays = overlays;
        self
    }
    pub fn bounds(mut self, bounds: Option<([f32; 3], [f32; 3])>) -> Self {
        self.bounds = bounds;
        self
    }
}

/// Render a shot and read it back.
pub fn shot(session: &mut Session, s: &Shot) -> Result<TextureImage> {
    let opts = RenderOptions {
        camera: s.camera,
        width: s.size,
        height: s.size,
        pass: s.pass,
        overlays: s.overlays,
        quality: s.quality,
        texture_size: session.eval_texture_size,
        ..Default::default()
    };
    let item = SceneItem { doc: s.doc, animation: s.request.clone(), offset: [0.0; 3], highlight_bone: None };
    let (mut scene, _) = session.build_scene(&[item], &opts)?;
    if let Some(b) = s.bounds {
        scene.frame_bounds = Some(b);
    }
    session.renderer()?.render(&scene)
}

fn blank(size: u32) -> Tile {
    let mut image = TextureImage::new(size, size);
    fill(&mut image, [24, 26, 30, 255]);
    Tile { image, label: String::new() }
}

/// A label cut to what fits under a tile `tile_w` pixels wide.
pub fn fit_label(label: &str, tile_w: u32) -> String {
    let scale = (tile_w / 220).clamp(1, 4);
    let room = ((tile_w / (6 * scale)) as usize).saturating_sub(1).max(4);
    label.chars().take(room).collect()
}

/// A sheet written to disk: its path, hash and shape.
struct Written {
    out: String,
    png_hash: thrum_gen_core::ContentHash,
    width: u32,
    height: u32,
    columns: u32,
    rows: u32,
}

impl Written {
    fn json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("out".into(), json!(self.out));
        m.insert("png_hash".into(), json!(self.png_hash));
        m.insert("width".into(), json!(self.width));
        m.insert("height".into(), json!(self.height));
        m.insert("columns".into(), json!(self.columns));
        m.insert("rows".into(), json!(self.rows));
        m
    }
}

fn write_sheet(tiles: &[Tile], columns: u32, title: &str, out: &str) -> Result<Written> {
    let sheet = contact_sheet(tiles, columns, title)?;
    let png_hash = save_png(&sheet, Path::new(out))?;
    Ok(Written {
        out: out.to_string(),
        png_hash,
        width: sheet.width,
        height: sheet.height,
        columns,
        rows: tiles.len().div_ceil(columns.max(1) as usize) as u32,
    })
}

fn tile(image: TextureImage, label: &str) -> Tile {
    let label = fit_label(label, image.width);
    Tile { image, label }
}

fn title_of(doc: &CreatureDocument, what: &str) -> String {
    format!("{what} {} seed {} tick {} {}", doc.species.id, doc.seed, doc.development.tick, doc.development.stage)
}

fn art_json(session: &Session) -> Value {
    serde_json::to_value(session.art_info()).unwrap_or(Value::Null)
}

fn advance_to(doc: &mut CreatureDocument, tick: u64, origin: &str) -> Result<()> {
    if doc.development.tick < tick {
        creature::apply_events(
            doc,
            vec![EventInput {
                schema: None,
                id: None,
                creature_id: None,
                tick: None,
                seq: None,
                kind: EventKind::TimeAdvance { ticks: tick - doc.development.tick },
                source: None,
            }],
            false,
            origin,
        )?;
    }
    Ok(())
}

/// Frame bounds covering every creature.
pub fn shared_bounds(session: &Session, docs: &[&CreatureDocument]) -> Result<([f32; 3], [f32; 3])> {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for d in docs {
        let g = Synthesizer::anatomy_with(d, session.active_art())?;
        for a in 0..3 {
            lo[a] = lo[a].min(g.bounds_min[a]);
            hi[a] = hi[a].max(g.bounds_max[a]);
        }
    }
    lo[1] = lo[1].min(0.0);
    Ok((lo, hi))
}

// ------------------------------------------------------------------ diagnostics

struct Cell {
    row: &'static str,
    label: String,
    camera: CameraSpec,
    pass: RenderPassKind,
    overlays: Overlays,
}

fn cell(row: &'static str, label: &str, camera: CameraSpec, pass: RenderPassKind) -> Cell {
    Cell { row, label: format!("{row} {label}"), camera, pass, overlays: Overlays::default() }
}

/// Columns of the diagnostics sheet: the widest row.
pub const DIAGNOSTICS_COLUMNS: u32 = 5;
/// Rows of the diagnostics sheet.
pub const DIAGNOSTICS_ROWS: u32 = 4;

/// One labelled sheet of every view of the anatomy, structure and materials of a creature.
pub fn diagnostics(session: &mut Session, doc: &CreatureDocument, out: &str, size: u32, quality: MeshQuality) -> Result<Value> {
    use RenderPassKind::*;
    use ViewPreset::*;
    let mut cells: Vec<Cell> = Vec::new();
    for (name, v) in [("front", Front), ("side", Side), ("three-quarter", ThreeQuarter), ("rear", Rear), ("top", Top)] {
        cells.push(cell("beauty", name, persp(v), Beauty));
    }
    for (name, v) in [("front", Front), ("side", Side), ("three-quarter", ThreeQuarter), ("top", Top)] {
        cells.push(cell("silhouette", name, ortho(v), Silhouette));
    }
    cells.push(cell("structure", "skeleton side", persp(Side), Skeleton));
    cells.push(cell("structure", "masses side", persp(Side), Masses));
    cells.push(cell("structure", "masses three-quarter", persp(ThreeQuarter), Masses));
    let mut axes = cell("structure", "joint axes side", persp(Side), Beauty);
    axes.overlays = Overlays { skeleton: true, joint_axes: true, ..Overlays::default() };
    cells.push(axes);
    cells.push(cell("material", "zones side", persp(Side), Zones));
    cells.push(cell("material", "zones three-quarter", persp(ThreeQuarter), Zones));
    cells.push(cell("material", "tissue side", persp(Side), Tissue));
    cells.push(cell("material", "albedo side", persp(Side), Albedo));

    let title = title_of(doc, "diagnostics");
    sheet_size(size, size, (DIAGNOSTICS_COLUMNS * DIAGNOSTICS_ROWS) as usize, DIAGNOSTICS_COLUMNS, true)?;
    let mut tiles: Vec<Tile> = Vec::new();
    let mut rows: Vec<Value> = Vec::new();
    for row in ["beauty", "silhouette", "structure", "material"] {
        let mut labels = Vec::new();
        let mut count = 0;
        for c in cells.iter().filter(|c| c.row == row) {
            let request = if c.row == "beauty" { standing(doc) } else { AnimationRequest::default() };
            let image = shot(session, &Shot::new(doc, c.camera, c.pass, size, quality).overlays(c.overlays).request(request))?;
            tiles.push(tile(image, &c.label));
            labels.push(c.label.clone());
            count += 1;
        }
        while count < DIAGNOSTICS_COLUMNS {
            tiles.push(blank(size));
            count += 1;
        }
        rows.push(json!({ "row": row, "tiles": labels }));
    }
    let written = write_sheet(&tiles, DIAGNOSTICS_COLUMNS, &title, out)?;
    let mut result = written.json();
    result.insert("size".into(), json!(size));
    result.insert("rows_detail".into(), json!(rows));
    result.insert("creature".into(), summary(doc));
    result.insert("art".into(), art_json(session));
    Ok(Value::Object(result))
}

// ------------------------------------------------------------------ expressions

/// Head and shoulders: an orbit camera around the head, from the front left.
fn head_camera(graph: &AnatomyGraph, reach: f32, yaw_deg: f32, lean: f32) -> CameraSpec {
    let lm = |n: &str| graph.landmarks.get(n).map(|l| l.position);
    let head = graph.nodes.iter().find(|n| n.kind == StructureKind::Head);
    let (start, end) = match (lm("poll"), lm("nose")) {
        (Some(a), Some(b)) => (a, b),
        _ => match head.and_then(|h| h.segments.first().map(|s| (s.start, h.segments.last().map_or(s.end, |l| l.end)))) {
            Some(pair) => pair,
            None => ([0.0, graph.bounds_max[1] * 0.8, 0.0], [0.0, graph.bounds_max[1] * 0.8, 0.3 * graph.bounds_max[1]]),
        },
    };
    let mid = [(start[0] + end[0]) * 0.5, (start[1] + end[1]) * 0.5, (start[2] + end[2]) * 0.5];
    let length = ((end[0] - start[0]).powi(2) + (end[1] - start[1]).powi(2) + (end[2] - start[2]).powi(2)).sqrt().max(0.05);
    // Shoulders: lean the target towards the base of the neck.
    let base = lm("withers").or_else(|| lm("throat")).unwrap_or(mid);
    let target = [mid[0] + (base[0] - mid[0]) * lean, mid[1] + (base[1] - mid[1]) * lean, mid[2] + (base[2] - mid[2]) * lean];
    CameraSpec::Orbit { target, yaw_deg, pitch_deg: 10.0, distance: length * reach, projection: Projection::Perspective { fov_y_deg: 35.0 } }
}

fn emotion_request(doc: &CreatureDocument, emotion: &str, intensity: f32, time: f32) -> AnimationRequest {
    let animation = if doc.animation.animations.iter().any(|a| a == "idle") { "idle" } else { "bind" };
    AnimationRequest { animation: animation.to_string(), time, emotion: Some(Emotion { name: emotion.to_string(), intensity }), ..Default::default() }
}

/// One tile per emotion at full intensity: head and shoulders from the front left (top row), a face
/// close-up (middle row) and the whole body from the side (bottom row).
pub fn expressions(session: &mut Session, doc: &CreatureDocument, out: &str, size: u32, quality: MeshQuality) -> Result<Value> {
    let graph = Synthesizer::anatomy_with(doc, session.active_art())?;
    let columns = EMOTION_TILES.len() as u32;
    sheet_size(size, size, EMOTION_TILES.len() * 3, columns, true)?;
    let mut tiles = Vec::new();
    let cameras = [(head_camera(&graph, 3.6, 35.0, 0.25), "head"), (head_camera(&graph, 1.7, 20.0, 0.0), "face"), (persp(ViewPreset::Side), "body")];
    for camera in cameras {
        for name in EMOTION_TILES {
            let request = emotion_request(doc, name, 1.0, EXPRESSION_TIME);
            let image = shot(session, &Shot::new(doc, camera.0, RenderPassKind::Beauty, size, quality).request(request))?;
            tiles.push(tile(image, &format!("{name} {}", camera.1)));
        }
    }
    let written = write_sheet(&tiles, columns, &title_of(doc, "expressions"), out)?;
    let mut result = written.json();
    result.insert("size".into(), json!(size));
    result.insert("emotions".into(), json!(EMOTION_TILES));
    result.insert("intensity".into(), json!(1.0));
    result.insert(
        "rows_detail".into(),
        json!([{ "row": "head and shoulders", "view": "three-quarter" }, { "row": "face close-up", "view": "front left" }, { "row": "full body", "view": "side" }]),
    );
    result.insert("creature".into(), summary(doc));
    result.insert("art".into(), art_json(session));
    Ok(Value::Object(result))
}

// ----------------------------------------------------------------------- motion

/// A row of the motion sheet.
enum Row {
    Clip(String),
    /// An idle animation with an emotion layered on it.
    Reaction(String),
}

impl Row {
    fn name(&self) -> &str {
        match self {
            Row::Clip(n) | Row::Reaction(n) => n,
        }
    }
}

/// The emotions shown as reaction rows by default.
pub const REACTION_ROWS: [&str; 3] = ["curiosity", "fear", "happiness"];

/// Six evenly spaced frames across one cycle of each animation from the side, with the ground
/// contacts of the feet drawn, plus the motion report of every animation.
pub fn motion(session: &mut Session, doc: &CreatureDocument, out: &str, size: u32, quality: MeshQuality, requested: Option<&[String]>) -> Result<Value> {
    let art = session.synth.synthesize(doc, SynthOptions::new(quality, session.eval_texture_size))?;
    let mut rows: Vec<Row> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    match requested {
        Some(names) => {
            for n in names {
                if thrum_gen_animation::EMOTIONS.contains(&n.as_str()) {
                    rows.push(Row::Reaction(n.clone()));
                } else if art.animations.iter().any(|a| a == n) {
                    rows.push(Row::Clip(n.clone()));
                } else {
                    return Err(OntogenError::new("animation.unsupported", format!("this creature does not support the `{n}` animation"))
                        .subject(n.clone())
                        .hint(format!("available: {}; or an emotion name for a reaction row", art.animations.join(", "))));
                }
            }
        }
        None => {
            for n in ["idle", "walk", "trot", "run", "turn"] {
                if art.animations.iter().any(|a| a == n) {
                    rows.push(Row::Clip(n.to_string()));
                } else {
                    skipped.push(json!({ "animation": n, "reason": "not supported by this creature" }));
                }
            }
            rows.extend(REACTION_ROWS.iter().map(|e| Row::Reaction((*e).to_string())));
        }
    }
    if rows.is_empty() {
        return Err(OntogenError::new("command.invalid_param", "`animations` names nothing to show").subject("animations"));
    }
    let columns = MOTION_FRAMES as u32;
    sheet_size(size, size, rows.len() * MOTION_FRAMES, columns, true)?;
    let overlays = Overlays { contacts: true, ..Overlays::default() };
    let (rig, graph) = (&art.geometry.rig, &art.geometry.graph);
    let mut tiles = Vec::new();
    let mut detail = Vec::new();
    let mut reports: Map<String, Value> = Map::new();
    for row in &rows {
        let (animation, emotion) = match row {
            Row::Clip(n) => (n.as_str(), None),
            Row::Reaction(e) => ("idle", Some(e.as_str())),
        };
        let animation = if art.animations.iter().any(|a| a == animation) { animation } else { "bind" };
        let duration = if animation == "bind" { 1.0 } else { thrum_gen_animation::clip_duration(rig, graph, &art.anim_params, animation)? };
        let mut times = Vec::new();
        for i in 0..MOTION_FRAMES {
            let time = duration * i as f32 / MOTION_FRAMES as f32;
            times.push(time);
            let request = AnimationRequest {
                animation: animation.to_string(),
                time,
                emotion: emotion.map(|e| Emotion { name: e.to_string(), intensity: 1.0 }),
                ..Default::default()
            };
            let image = shot(session, &Shot::new(doc, persp(ViewPreset::Side), RenderPassKind::Beauty, size, quality).request(request).overlays(overlays))?;
            tiles.push(tile(image, &format!("{} {time:.2}S", row.name())));
        }
        let report =
            if animation == "bind" { Value::Null } else { serde_json::to_value(thrum_gen_animation::motion_report(rig, graph, &art.anim_params, animation)?)? };
        reports.insert(row.name().to_string(), report.clone());
        detail.push(json!({ "row": row.name(), "animation": animation, "emotion": emotion, "duration_s": duration, "frame_times": times, "report": report }));
    }
    let written = write_sheet(&tiles, columns, &title_of(doc, "motion"), out)?;
    let mut result = written.json();
    result.insert("size".into(), json!(size));
    result.insert("frames_per_row".into(), json!(MOTION_FRAMES));
    result.insert("rows_detail".into(), json!(detail));
    result.insert("motion_reports".into(), Value::Object(reports));
    result.insert("skipped".into(), json!(skipped));
    result.insert("creature".into(), summary(doc));
    result.insert("art".into(), art_json(session));
    Ok(Value::Object(result))
}

// ------------------------------------------------------------------ development

/// The creature at the start of every life stage it has reached, then as it is now.
pub fn stage_states(doc: &CreatureDocument) -> Result<Vec<(String, CreatureDocument)>> {
    let species = doc.inline_species()?;
    let mut states = Vec::new();
    for stage in species.life_stages.iter().filter(|s| s.from_tick <= doc.development.tick) {
        let d = if stage.from_tick == doc.development.tick { doc.clone() } else { creature::rewind(doc, stage.from_tick)? };
        states.push((stage.id.clone(), d));
    }
    if states.last().map(|(_, d)| d.development.tick) != Some(doc.development.tick) {
        states.push(("now".to_string(), doc.clone()));
    }
    Ok(states)
}

/// The creature at each life stage reached, from the side and the three-quarter view, at one scale.
pub fn development(session: &mut Session, doc: &CreatureDocument, out: &str, size: u32, quality: MeshQuality) -> Result<Value> {
    let mut states = stage_states(doc)?;
    states.truncate(MAX_STAGES);
    let species = doc.inline_species()?.clone();
    let refs: Vec<&CreatureDocument> = states.iter().map(|(_, d)| d).collect();
    let bounds = shared_bounds(session, &refs)?;
    let columns = states.len() as u32;
    sheet_size(size, size, states.len() * 2, columns, true)?;
    let mut tiles = Vec::new();
    let mut detail = Vec::new();
    for view in [ViewPreset::Side, ViewPreset::ThreeQuarter] {
        for (name, d) in &states {
            let image = shot(session, &Shot::new(d, persp(view), RenderPassKind::Beauty, size, quality).request(standing(d)).bounds(Some(bounds)))?;
            let milestones: Vec<(String, u64)> = thrum_gen_development::milestones(&species, &d.development);
            let marks: Vec<&str> = milestones.iter().map(|m| m.0.as_str()).collect();
            let label = if view == ViewPreset::Side {
                format!("{name} t{} {}", d.development.tick, marks.join(","))
            } else {
                format!("{} {}", view.name(), d.development.stage)
            };
            tiles.push(tile(image, &label));
            if view == ViewPreset::Side {
                detail.push(json!({ "label": name, "tick": d.development.tick, "stage": d.development.stage, "growth": d.development.growth,
                    "milestones": milestones.iter().map(|(id, t)| json!({ "id": id, "tick": t })).collect::<Vec<_>>(),
                    "state_hash": d.hashes.state, "height_m": d.morphology.height }));
            }
        }
    }
    let written = write_sheet(&tiles, columns, &title_of(doc, "development"), out)?;
    let mut result = written.json();
    result.insert("size".into(), json!(size));
    result.insert("states".into(), json!(detail));
    result.insert("rows_detail".into(), json!([{ "row": "side" }, { "row": "three-quarter" }]));
    result.insert("shared_bounds".into(), json!({ "min": bounds.0, "max": bounds.1 }));
    result.insert("creature".into(), summary(doc));
    result.insert("art".into(), art_json(session));
    Ok(Value::Object(result))
}

// ---------------------------------------------------------------------- compare

fn node_ratios(graph: &AnatomyGraph) -> Value {
    let trunk = graph.nodes.iter().find(|n| n.kind == StructureKind::Torso).map(|n| n.chain_length()).unwrap_or(0.0).max(1e-6);
    let mean = |pick: &dyn Fn(&thrum_gen_core::AnatomyNode) -> bool| {
        let lengths: Vec<f32> = graph.nodes.iter().filter(|n| pick(n)).map(|n| n.chain_length()).collect();
        if lengths.is_empty() {
            Value::Null
        } else {
            json!(lengths.iter().sum::<f32>() / lengths.len() as f32 / trunk)
        }
    };
    json!({
        "limb_trunk": mean(&|n| n.role.starts_with("locomotion.")),
        "neck_trunk": mean(&|n| n.kind == StructureKind::Neck),
        "head_trunk": mean(&|n| n.kind == StructureKind::Head),
        "tail_trunk": mean(&|n| n.kind == StructureKind::Tail),
    })
}

fn parts_of(graph: &AnatomyGraph) -> BTreeSet<String> {
    graph.nodes.iter().flat_map(|n| n.parts.iter().map(move |p| format!("{}/{}", n.id, p.name))).collect()
}

fn number_diff(a: f64, b: f64) -> Value {
    json!({ "a": a, "b": b, "delta": b - a })
}

/// Differences between two creatures: phenotype, structures, body metrics, personality and gait.
pub fn diff(session: &mut Session, a: &CreatureDocument, b: &CreatureDocument, quality: MeshQuality) -> Result<Value> {
    let opts = SynthOptions::new(quality, session.eval_texture_size);
    let (art_a, art_b) = (session.synth.synthesize(a, opts)?, session.synth.synthesize(b, opts)?);
    let (ga, gb) = (&art_a.geometry.graph, &art_b.geometry.graph);

    let mut phenotype = Map::new();
    for (k, va) in &a.morphology.params {
        let vb = b.morphology.params.get(k).copied().unwrap_or(*va);
        if *va != vb {
            phenotype.insert(k.clone(), number_diff(va.to_f64(), vb.to_f64()));
        }
    }
    let (na, nb): (BTreeSet<&str>, BTreeSet<&str>) = (ga.nodes.iter().map(|n| n.id.as_str()).collect(), gb.nodes.iter().map(|n| n.id.as_str()).collect());
    let (pa, pb) = (parts_of(ga), parts_of(gb));
    let structures = json!({
        "nodes_a": na.len(), "nodes_b": nb.len(), "parts_a": pa.len(), "parts_b": pb.len(),
        "nodes_only_in_a": na.difference(&nb).collect::<Vec<_>>(), "nodes_only_in_b": nb.difference(&na).collect::<Vec<_>>(),
        "parts_only_in_a": pa.difference(&pb).collect::<Vec<_>>(), "parts_only_in_b": pb.difference(&pa).collect::<Vec<_>>(),
        "topology_differs": a.morphology.topology_hash != b.morphology.topology_hash,
    });
    let (ma, mb) = (body_metrics(ga), body_metrics(gb));
    let body = json!({
        "mass_kg": number_diff(f64::from(ma.mass_kg), f64::from(mb.mass_kg)),
        "center_of_mass": { "a": ma.center_of_mass, "b": mb.center_of_mass },
        "height_m": number_diff(f64::from(ga.bounds_max[1]), f64::from(gb.bounds_max[1])),
        "head_mass_kg": number_diff(f64::from(ma.head_mass_kg), f64::from(mb.head_mass_kg)),
        "ratios": { "a": node_ratios(ga), "b": node_ratios(gb) },
    });
    let mut personality = Map::new();
    for (axis, va) in &a.personality {
        let vb = b.personality.get(axis).copied().unwrap_or(*va);
        personality.insert(axis.clone(), number_diff(va.to_f64(), vb.to_f64()));
    }
    let gait = |art: &crate::synth::Artifacts| -> Value {
        if !art.animations.iter().any(|x| x == "walk") {
            return Value::Null;
        }
        thrum_gen_animation::gait_info(&art.geometry.rig, &art.geometry.graph, &art.anim_params, "walk")
            .ok()
            .and_then(|g| serde_json::to_value(g).ok())
            .unwrap_or(Value::Null)
    };
    let (gait_a, gait_b) = (gait(&art_a), gait(&art_b));
    let mut params = Map::new();
    for (k, va) in &a.animation.params {
        let vb = b.animation.params.get(k).copied().unwrap_or(*va);
        if *va != vb {
            params.insert(k.clone(), number_diff(va.to_f64(), vb.to_f64()));
        }
    }
    let differs = !phenotype.is_empty()
        || structures["topology_differs"] == json!(true)
        || !pa.symmetric_difference(&pb).collect::<Vec<_>>().is_empty()
        || ma.mass_kg != mb.mass_kg
        || ma.center_of_mass != mb.center_of_mass
        || a.personality != b.personality
        || gait_a != gait_b;
    Ok(json!({
        "a": summary(a), "b": summary(b), "differs": differs,
        "same_genome": a.genome == b.genome, "same_state": a.hashes.state == b.hashes.state,
        "phenotype": phenotype, "structures": structures, "body_metrics": body, "personality": personality,
        "gait": { "a": gait_a, "b": gait_b, "animation_params": params },
    }))
}

/// Rows: three-quarter, side, silhouette side and zones side for every creature, at one scale.
pub fn compare(session: &mut Session, docs: &[CreatureDocument], labels: &[String], out: &str, size: u32, quality: MeshQuality) -> Result<Value> {
    let refs: Vec<&CreatureDocument> = docs.iter().collect();
    let bounds = shared_bounds(session, &refs)?;
    let columns = docs.len() as u32;
    sheet_size(size, size, docs.len() * 4, columns, true)?;
    let rows: [(&str, CameraSpec, RenderPassKind); 4] = [
        ("three-quarter", persp(ViewPreset::ThreeQuarter), RenderPassKind::Beauty),
        ("side", persp(ViewPreset::Side), RenderPassKind::Beauty),
        ("silhouette side", ortho(ViewPreset::Side), RenderPassKind::Silhouette),
        ("zones side", persp(ViewPreset::Side), RenderPassKind::Zones),
    ];
    let mut tiles = Vec::new();
    for (name, camera, pass) in rows {
        for (i, d) in docs.iter().enumerate() {
            let request = if pass == RenderPassKind::Beauty { standing(d) } else { AnimationRequest::default() };
            let image = shot(session, &Shot::new(d, camera, pass, size, quality).request(request).bounds(Some(bounds)))?;
            let who = labels.get(i).cloned().unwrap_or_else(|| format!("c{}", i + 1));
            tiles.push(tile(image, &format!("{who} {name}")));
        }
    }
    let written = write_sheet(&tiles, columns, "comparison at one scale", out)?;
    let mut diffs = Vec::new();
    for (i, d) in docs.iter().enumerate().skip(1) {
        diffs.push(json!({ "a_index": 0, "b_index": i, "diff": diff(session, &docs[0], d, quality)? }));
    }
    let mut result = written.json();
    result.insert("size".into(), json!(size));
    result.insert("labels".into(), json!(labels));
    result.insert("rows_detail".into(), json!(["three-quarter", "side", "silhouette side", "zones side"]));
    result.insert("creatures".into(), json!(docs.iter().map(summary).collect::<Vec<_>>()));
    result.insert("diffs".into(), json!(diffs));
    result.insert("differs".into(), json!(diffs.iter().any(|d| d["diff"]["differs"] == json!(true))));
    result.insert("art".into(), art_json(session));
    Ok(Value::Object(result))
}

// ---------------------------------------------------------------------- gallery

/// Creatures for a gallery: seeds, each with its history file applied (round robin) and advanced to
/// its tick (round robin). `None` or an empty history entry means no history.
pub fn gallery_creatures(session: &Session, species_name: &str, seeds: &[u64], ticks: &[u64], histories: &[String]) -> Result<Vec<(CreatureDocument, String)>> {
    let (species, _) = session.load_species(species_name)?;
    let mut out = Vec::new();
    for (i, &seed) in seeds.iter().enumerate() {
        let mut doc = creature::generate(&species, seed, &session.created_by())?;
        let mut label = "none".to_string();
        if let Some(path) = histories.get(i % histories.len().max(1)).filter(|p| !p.is_empty() && p.as_str() != "none") {
            let events = crate::reload::read_event_inputs(Path::new(path))?;
            creature::apply_events(&mut doc, events, true, "eval")?;
            label = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("history").to_string();
        }
        if let Some(t) = ticks.get(i % ticks.len().max(1)) {
            advance_to(&mut doc, *t, "eval")?;
        }
        out.push((doc, label));
    }
    Ok(out)
}

/// A multi-seed sheet of beauty tiles with each creature's side silhouette measured, and the
/// diversity of the set.
pub fn gallery(
    session: &mut Session,
    creatures: &[(CreatureDocument, String)],
    columns: u32,
    out: &str,
    size: u32,
    quality: MeshQuality,
    shared_scale: bool,
) -> Result<Value> {
    sheet_size(size, size, creatures.len(), columns, true)?;
    let bounds = if shared_scale {
        let refs: Vec<&CreatureDocument> = creatures.iter().map(|c| &c.0).collect();
        Some(shared_bounds(session, &refs)?)
    } else {
        None
    };
    let mut tiles = Vec::new();
    let mut rows = Vec::new();
    let mut descriptors = Vec::new();
    let mut pairs = BTreeSet::new();
    let mut palettes = BTreeSet::new();
    for (doc, history) in creatures {
        let image =
            shot(session, &Shot::new(doc, persp(ViewPreset::ThreeQuarter), RenderPassKind::Beauty, size, quality).request(standing(doc)).bounds(bounds))?;
        let families = doc.genome.shape_families.join("+");
        tiles.push(tile(image, &format!("s{} {families} {history} t{}", doc.seed, doc.development.tick)));
        let (stats, _) = qc::silhouette_of(session, doc, ViewPreset::Side, size, quality)?;
        descriptors.push(stats.descriptor());
        pairs.insert(families.clone());
        palettes.insert(doc.material.palette.clone());
        rows.push(json!({
            "seed": doc.seed, "creature_id": doc.creature_id, "state_hash": doc.hashes.state, "tick": doc.development.tick,
            "stage": doc.development.stage, "history": history, "shape_families": doc.genome.shape_families,
            "palette": doc.material.palette, "pattern": doc.material.pattern.kind,
            "silhouette": { "coverage": stats.coverage, "aspect": stats.aspect, "hull_fill": stats.hull_fill,
                "protrusions": stats.protrusion_count, "mean_prominence": stats.mean_prominence, "leg_gap": stats.leg_gap, "waist_ratio": stats.waist_ratio },
            "descriptor": stats.descriptor(),
        }));
    }
    let title = format!("gallery {} {} creatures", creatures.first().map(|c| c.0.species.id.as_str()).unwrap_or("-"), creatures.len());
    let written = write_sheet(&tiles, columns, &title, out)?;
    let mut diversity = qc::diversity(&descriptors);
    if let Some(obj) = diversity.as_object_mut() {
        obj.insert("distinct_shape_family_pairs".into(), json!(pairs.len()));
        obj.insert("shape_family_pairs".into(), json!(pairs));
        obj.insert("distinct_palettes".into(), json!(palettes.len()));
        obj.insert("palettes".into(), json!(palettes));
    }
    let mut result = written.json();
    result.insert("size".into(), json!(size));
    result.insert("count".into(), json!(creatures.len()));
    result.insert("shared_scale".into(), json!(shared_scale));
    result.insert("creatures".into(), json!(rows));
    result.insert("diversity".into(), diversity);
    result.insert("art".into(), art_json(session));
    Ok(Value::Object(result))
}
