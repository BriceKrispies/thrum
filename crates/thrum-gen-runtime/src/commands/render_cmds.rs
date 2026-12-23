//! Rendering, export, import, validation and live-reload commands.

use super::handlers::{animation_params, animation_request, creature_param, out_param, quality, summary, texture_size, QUALITIES};
use super::{art_param, def, opt, req, schema_files, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::creature::{self, EventInput};
use crate::image::{contact_sheet, sheet_size, Tile};
use crate::reload::LiveOpen;
use crate::session::{write_atomic, RenderOptions, SceneItem, Session};
use crate::synth::SynthOptions;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use thrum_gen_core::{AnimationRequest, AssetRef, CreatureDocument, Diagnostic, EventKind, MeshQuality, OntogenError, Result, TextureImage};
use thrum_gen_render::{Background, CameraSpec, Projection, RenderPassKind, ViewPreset, MAX_RENDER_SIZE};

pub(crate) const PASSES: &[&str] = &[
    "beauty",
    "albedo",
    "normals",
    "depth",
    "id",
    "skeleton",
    "weights",
    "silhouette",
    "tissue",
    "zones",
    "masses",
    "semantic",
    "curvature",
    "reflection",
    "planes",
];
const LIGHTING: &[&str] = &["studio", "soft", "dramatic", "flat"];
pub(crate) const VIEWS: &[&str] = &["front", "side", "rear", "three-quarter", "rear-three-quarter", "top"];
const OVERLAYS: &[&str] = &["ground", "grid", "shadows", "wireframe", "skeleton", "joint_axes", "normals", "contacts"];

/// Parameters that pick a camera by hand. Commands that choose their own cameras do not declare them.
const CAMERA_CONTROLS: &[&str] = &["camera_position", "camera_target", "camera_up", "yaw", "pitch", "distance"];

/// Parse `a..b` (inclusive) or a comma-separated list of seeds.
pub fn parse_seeds(text: &str) -> Result<Vec<u64>> {
    let bad = || OntogenError::new("command.invalid_param", format!("`{text}` is not a seed range `a..b` or a comma-separated list of seeds")).subject("seeds");
    let seeds: Vec<u64> = if let Some((a, b)) = text.split_once("..") {
        let (a, b): (u64, u64) = (a.trim().parse().map_err(|_| bad())?, b.trim().trim_start_matches('=').parse().map_err(|_| bad())?);
        if b < a || b - a > 4096 {
            return Err(bad().hint("the range must be ascending and at most 4097 seeds"));
        }
        (a..=b).collect()
    } else {
        let list: Vec<u64> = text.split(',').map(|s| s.trim().parse::<u64>().map_err(|_| bad())).collect::<Result<_>>()?;
        if list.len() > 4097 {
            return Err(bad().hint("a seed list holds at most 4097 seeds"));
        }
        list
    };
    if seeds.is_empty() {
        return Err(bad());
    }
    Ok(seeds)
}

pub(crate) fn render_params() -> Vec<ParamSpec> {
    vec![
        def("camera", Ty::Str, "three-quarter", "Camera: a view preset name (front, side, rear, three-quarter, rear-three-quarter, top), or a JSON string holding one camera object. Shapes: {\"preset\": {\"view\": \"side\", \"projection\": {\"perspective\": {\"fov_y_deg\": 35}}, \"zoom\": 1.25}}; {\"orbit\": {\"target\": [0, 0.5, 0], \"yaw_deg\": 35, \"pitch_deg\": 15, \"distance\": 3, \"projection\": {\"orthographic\": {\"height\": 0}}}}; {\"explicit\": {\"position\": [2, 1, 2], \"target\": [0, 0.5, 0], \"up\": [0, 1, 0], \"projection\": {\"perspective\": {\"fov_y_deg\": 35}}}}. A JSON object is used as given and ignores `projection`, `fov` and `zoom`. A path to a camera file written by `reference fit` (`ontogen.camera/1`) uses its solved camera, and its solved head pose unless `overrides` is given. `camera_position`, or any of `yaw`, `pitch`, `distance`, takes precedence over `camera`."),
        opt("camera_position", Ty::Numbers, "Explicit camera position x,y,z (model space, metres)."),
        opt("camera_target", Ty::Numbers, "Point the camera looks at x,y,z; defaults to the creature's centre."),
        opt("camera_up", Ty::Numbers, "Up vector for an explicit camera; default 0,1,0."),
        opt("yaw", Ty::F64, "Orbit camera yaw in degrees (0 = front, 90 = creature's left side)."),
        opt("pitch", Ty::F64, "Orbit camera pitch in degrees above the horizon."),
        opt("distance", Ty::F64, "Orbit camera distance in metres."),
        def("projection", Ty::Enum(&["perspective", "orthographic"]), "perspective", "Projection. Orthographic fits the frame bounds."),
        def("fov", Ty::F64, "35", "Vertical field of view in degrees (perspective)."),
        def("zoom", Ty::F64, "1.25", "Preset framing zoom (>1 closer)."),
        def("width", Ty::U64, "1024", "Image width in pixels (1..8192)."),
        def("height", Ty::U64, "1024", "Image height in pixels (1..8192)."),
        def("pass", Ty::Enum(PASSES), "beauty", "Render pass. `depth` is linear distance along the view direction over the frame bounds (near is bright). Surface diagnostics: `curvature` (mean curvature of the final surface: convex warm, concave cool, flat pale), `reflection` (zebra lines of the reflected view ray; they kink where the surface normal is not continuous) and `planes` (one flat-shaded normal per triangle). Wireframe over clay at the final mesh resolution: `--clay true --overlays wireframe`."),
        def("lighting", Ty::Enum(LIGHTING), "studio", "Lighting preset."),
        def("background", Ty::Str, "studio", "Exactly one of: `studio`, `transparent`, or a six-digit hex colour `#rrggbb` (the `#` is optional)."),
        opt("overlays", Ty::List, "Debug overlays to enable: ground, grid, shadows, wireframe, skeleton, joint_axes, normals, contacts (discs under the feet that are on the ground in the posed creature)."),
        opt("hide", Ty::List, "Default overlays to disable (ground, shadows)."),
        opt("highlight_bone", Ty::Str, "Bone id whose skin weight the `weights` pass shows as a heat map."),
        opt("morphs", Ty::Json, "Blend shape weights set on top of the pose, a JSON object such as {\"jaw_close\": 1} (an open-mouthed creature posed closed) or {\"jaw_open\": 0.5}. Names the mesh does not have are ignored."),
        def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
        def("texture_size", Ty::U64, "1024", "Baked texture size (16..4096)."),
        opt("tick", Ty::U64, "Developmental tick to render: earlier than now rewinds, later advances (in memory only)."),
        def("clay", Ty::Bool, "false", "Draw the creature as plain grey clay (no markings, matte, flat normals) to judge its form."),
        def("fur", Ty::Bool, "true", "Grow render-time shell fur from the baked fur map (beauty and silhouette passes only; never on clay)."),
        levels_param(),
        art_param(),
    ]
}

/// Level-mask names (docs/design-ir.md, section 5).
pub(crate) const LEVELS: &[&str] = &["primary", "primary+secondary", "all"];

/// The `levels` parameter of commands that synthesize geometry.
pub(crate) fn levels_param() -> ParamSpec {
    def("levels", Ty::Enum(LEVELS), "all", "Form levels to realize (docs/design-ir.md, section 5): `primary` (skull, ribcage, pelvis, torso and major limb and tail masses only), `primary+secondary` (adds girdles, haunches, neck transition, cheeks, muzzle, sockets, ear roots, joints), `all` (adds lids, toes, claws, folds). The mask is applied in construction, not by hiding geometry.")
}

/// The level mask a call asks for (`all` when absent).
pub(crate) fn levels_of(p: &Params) -> thrum_gen_design::LevelMask {
    p.str("levels").and_then(thrum_gen_design::LevelMask::parse).unwrap_or_default()
}

/// The render parameters minus the named ones, for commands that cannot honour them.
fn render_params_without(drop: &[&str]) -> Vec<ParamSpec> {
    render_params().into_iter().filter(|p| !drop.contains(&p.name) && !CAMERA_CONTROLS.contains(&p.name)).collect()
}

fn centre_of(doc: &CreatureDocument) -> [f32; 3] {
    [0.0, doc.morphology.height.to_f32() * 0.5, 0.0]
}

/// Image width or height, 1..=8192.
fn size_param(p: &Params, name: &str) -> Result<u32> {
    let v = p.u64(name).unwrap_or(1024);
    if v == 0 || v > u64::from(MAX_RENDER_SIZE) {
        return Err(OntogenError::new("render.invalid_size", format!("`{name}` is {v}, outside 1..={MAX_RENDER_SIZE}"))
            .subject(name)
            .hint("request a width and height between 1 and 8192"));
    }
    Ok(v as u32)
}

/// Sheet columns, 1..=64, or `default` when absent.
fn columns_param(p: &Params, default: usize) -> Result<u32> {
    Ok(match p.ranged("columns", 1, 64)? {
        Some(c) => c as u32,
        None => default.clamp(1, 64) as u32,
    })
}

/// The solved camera a `camera` argument names, when it is a path to a camera file.
pub(crate) fn solved_camera_arg(camera: &str) -> Result<Option<crate::reference::SolvedCamera>> {
    let text = camera.trim();
    if text.starts_with('{') || ViewPreset::parse(text).is_some() || !text.to_ascii_lowercase().ends_with(".json") {
        return Ok(None);
    }
    crate::reference::SolvedCamera::load(Path::new(text)).map(Some)
}

/// Build render options from the shared render parameters.
pub(crate) fn render_options(p: &Params, doc: &CreatureDocument) -> Result<RenderOptions> {
    let mut o = RenderOptions::default();
    let fov = p.f32("fov").unwrap_or(35.0);
    let projection = match p.str("projection") {
        Some("orthographic") => Projection::Orthographic { height: 0.0 },
        _ => Projection::Perspective { fov_y_deg: fov },
    };
    let camera = p.str("camera").unwrap_or("three-quarter");
    let target = p.vec3("camera_target")?.unwrap_or_else(|| centre_of(doc));
    o.camera = if let Some(position) = p.vec3("camera_position")? {
        CameraSpec::Explicit { position, target, up: p.vec3("camera_up")?.unwrap_or([0.0, 1.0, 0.0]), projection }
    } else if p.has("yaw") || p.has("pitch") || p.has("distance") {
        CameraSpec::Orbit {
            target,
            yaw_deg: p.f32("yaw").unwrap_or(35.0),
            pitch_deg: p.f32("pitch").unwrap_or(15.0),
            distance: p.f32("distance").unwrap_or(doc.morphology.height.to_f32().max(doc.morphology.length.to_f32()) * 2.6),
            projection,
        }
    } else if let Some(solved) = solved_camera_arg(camera)? {
        solved.spec
    } else if camera.trim_start().starts_with('{') {
        serde_json::from_str(camera)
            .map_err(|e| OntogenError::new("command.invalid_param", format!("`camera` JSON is not a camera spec: {e}")).subject("camera"))?
    } else {
        let view = ViewPreset::parse(camera).ok_or_else(|| {
            OntogenError::new("command.invalid_param", format!("unknown camera preset `{camera}`"))
                .subject("camera")
                .hint(format!("presets: {}", VIEWS.join(", ")))
        })?;
        CameraSpec::Preset { view, projection, zoom: p.f32("zoom").unwrap_or(1.25) }
    };
    o.width = size_param(p, "width")?;
    o.height = size_param(p, "height")?;
    o.pass = RenderPassKind::parse(p.str("pass").unwrap_or("beauty"))
        .ok_or_else(|| OntogenError::new("command.invalid_param", "unknown render pass").subject("pass"))?;
    o.lighting = serde_json::from_value(json!(p.str("lighting").unwrap_or("studio")))
        .map_err(|_| OntogenError::new("command.invalid_param", "unknown lighting preset").subject("lighting"))?;
    o.background = match p.str("background").unwrap_or("studio") {
        "studio" => Background::Studio,
        "transparent" => Background::Transparent,
        hex => {
            let c = thrum_gen_core::parse_hex_color(hex).map_err(|e| e.subject("background").hint("use `studio`, `transparent` or `#rrggbb`"))?;
            Background::Solid([c[0].to_f32(), c[1].to_f32(), c[2].to_f32()])
        }
    };
    let mut set = |name: &str, on: bool| -> Result<()> {
        match name.replace('-', "_").as_str() {
            "ground" => o.overlays.ground = on,
            "grid" => o.overlays.grid = on,
            "shadows" => o.overlays.shadows = on,
            "wireframe" => o.overlays.wireframe = on,
            "skeleton" => o.overlays.skeleton = on,
            "joint_axes" => o.overlays.joint_axes = on,
            "normals" => o.overlays.normals = on,
            "contacts" => o.overlays.contacts = on,
            other => {
                return Err(OntogenError::new("command.invalid_param", format!("unknown overlay `{other}`"))
                    .subject("overlays")
                    .hint(format!("overlays: {}", OVERLAYS.join(", "))))
            }
        }
        Ok(())
    };
    for name in p.list("overlays").unwrap_or_default() {
        set(&name, true)?;
    }
    for name in p.list("hide").unwrap_or_default() {
        set(&name, false)?;
    }
    o.quality = quality(p);
    o.texture_size = texture_size(p)?;
    o.clay = p.bool_or("clay", false);
    o.fur = p.bool_or("fur", true);
    o.levels = levels_of(p);
    if let Some(v) = p.json("morphs") {
        let obj = v
            .as_object()
            .ok_or_else(|| OntogenError::new("command.invalid_param", "`morphs` must be an object mapping blend shape names to weights").subject("morphs"))?;
        for (name, w) in obj {
            let w =
                w.as_f64().ok_or_else(|| OntogenError::new("command.invalid_param", format!("the weight of `{name}` must be a number")).subject("morphs"))?;
            o.morphs.insert(name.clone(), w as f32);
        }
    }
    Ok(o)
}

/// The creature at the requested developmental tick, without touching its file.
pub(crate) fn at_tick(doc: CreatureDocument, tick: Option<u64>) -> Result<CreatureDocument> {
    match tick {
        None => Ok(doc),
        Some(t) if t == doc.development.tick => Ok(doc),
        Some(t) if t < doc.development.tick => creature::rewind(&doc, t),
        Some(t) => {
            let mut d = doc;
            let ticks = t - d.development.tick;
            creature::apply_events(
                &mut d,
                vec![EventInput { schema: None, id: None, creature_id: None, tick: None, seq: None, kind: EventKind::TimeAdvance { ticks }, source: None }],
                false,
                "render",
            )?;
            Ok(d)
        }
    }
}

pub(crate) fn save_png(image: &TextureImage, path: &Path) -> Result<thrum_gen_core::ContentHash> {
    let bytes = thrum_gen_export::encode_png(image)?;
    write_atomic(path, &bytes)?;
    Ok(thrum_gen_core::hash_bytes(&bytes))
}

fn render(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| render_inner(s, p))
}

fn render_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
    let opts = render_options(p, &doc)?;
    let mut request = animation_request(p, "bind")?;
    // A solved camera file carries the head pose it was solved with, unless the call poses bones itself.
    if request.overrides.is_empty() {
        if let Some(solved) = solved_camera_arg(p.str("camera").unwrap_or_default())? {
            request.overrides = solved.animation_overrides;
        }
    }
    let item = SceneItem { doc: &doc, animation: request.clone(), offset: [0.0; 3], highlight_bone: p.str("highlight_bone").map(str::to_string) };
    let (mut image, info) = session.render(&[item], &opts)?;
    let cage = if p.bool_or("cage", false) {
        let bind = request.overrides.is_empty() && request.animation == "bind" && request.look_at.is_none();
        let art = session.synth.synthesize(&doc, SynthOptions::new(opts.quality, opts.texture_size).with_levels(opts.levels))?;
        Some(match super::headform_cmds::CageOverlay::new(&art, opts.quality)? {
            _ if !bind => json!({ "drawn": false, "reason": "the cage is drawn in the bind pose only" }),
            Some(c) => {
                image = c.draw(&art, &opts.camera, &image);
                json!({ "drawn": true, "topology": c.topology() })
            }
            None => json!({ "drawn": false, "reason": "the creature's head has no cage" }),
        })
    } else {
        None
    };
    let out = p.need("out")?;
    let hash = save_png(&image, Path::new(out))?;
    let adapter = session.renderer()?.adapter_report().clone();
    Ok(json!({ "out": out, "png_hash": hash, "width": image.width, "height": image.height, "pass": p.str("pass").unwrap_or("beauty"),
        "camera": opts.camera, "animation": request, "creature": summary(&doc), "render": info, "cage": cage,
        "adapter": { "backend": adapter.backend, "name": adapter.name, "software": adapter.software } }))
}

pub(crate) fn views_of(p: &Params) -> Result<Vec<(String, ViewPreset)>> {
    let names = p.list("views").unwrap_or_default();
    if names.is_empty() || names.len() > 16 {
        return Err(OntogenError::new("command.invalid_param", "`views` needs between 1 and 16 views")
            .subject("views")
            .hint(format!("views: {}", VIEWS.join(", "))));
    }
    names
        .into_iter()
        .map(|n| {
            ViewPreset::parse(&n).map(|v| (n.clone(), v)).ok_or_else(|| {
                OntogenError::new("command.invalid_param", format!("unknown view `{n}`")).subject("views").hint(format!("views: {}", VIEWS.join(", ")))
            })
        })
        .collect()
}

/// The camera for one view of a multi-view command: the base camera's projection and zoom, looking from `view`.
pub(crate) fn preset_for(base: &CameraSpec, view: ViewPreset) -> CameraSpec {
    let (projection, zoom) = match base {
        CameraSpec::Preset { projection, zoom, .. } => (*projection, *zoom),
        _ => (Projection::default(), 1.0),
    };
    CameraSpec::Preset { view, projection, zoom }
}

/// Render one creature from several views; returns (view name, image).
fn render_views(
    session: &mut Session,
    doc: &CreatureDocument,
    base: &RenderOptions,
    request: &AnimationRequest,
    views: &[(String, ViewPreset)],
    highlight_bone: Option<&str>,
) -> Result<Vec<(String, TextureImage)>> {
    let mut out = Vec::new();
    for (name, view) in views {
        let mut o = base.clone();
        o.camera = preset_for(&base.camera, *view);
        let item = SceneItem { doc, animation: request.clone(), offset: [0.0; 3], highlight_bone: highlight_bone.map(str::to_string) };
        let (image, _) = session.render(&[item], &o)?;
        out.push((name.clone(), image));
    }
    Ok(out)
}

fn render_sheet(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| render_sheet_inner(s, p))
}

fn render_sheet_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
    let opts = render_options(p, &doc)?;
    let request = animation_request(p, "bind")?;
    let views = views_of(p)?;
    let columns = columns_param(p, views.len().min(4))?;
    let title = format!("{} seed {} tick {} {}", doc.species.id, doc.seed, doc.development.tick, doc.development.stage);
    sheet_size(opts.width, opts.height, views.len(), columns, !title.is_empty())?;
    let images = render_views(session, &doc, &opts, &request, &views, p.str("highlight_bone"))?;
    let mut files = Vec::new();
    if let Some(dir) = p.str("out_dir") {
        for (name, image) in &images {
            let path = Path::new(dir).join(format!("{name}.png"));
            let hash = save_png(image, &path)?;
            files.push(json!({ "view": name, "path": path.display().to_string(), "png_hash": hash }));
        }
    }
    let tiles: Vec<Tile> = images.into_iter().map(|(name, image)| Tile { image, label: name }).collect();
    let sheet = contact_sheet(&tiles, columns, &title)?;
    let out = p.need("out")?;
    let hash = save_png(&sheet, Path::new(out))?;
    Ok(json!({ "out": out, "png_hash": hash, "width": sheet.width, "height": sheet.height, "views": views.iter().map(|v| &v.0).collect::<Vec<_>>(),
        "files": files, "creature": summary(&doc) }))
}

/// Shared framing for several creatures, so tiles are comparable in scale.
fn union_bounds(session: &mut Session, docs: &[CreatureDocument]) -> Result<([f32; 3], [f32; 3])> {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for d in docs {
        let g = crate::synth::Synthesizer::anatomy(d)?;
        for a in 0..3 {
            lo[a] = lo[a].min(g.bounds_min[a]);
            hi[a] = hi[a].max(g.bounds_max[a]);
        }
    }
    lo[1] = lo[1].min(0.0);
    let _ = session;
    Ok((lo, hi))
}

fn render_tiles(
    session: &mut Session,
    docs: &[CreatureDocument],
    labels: &[String],
    opts: &RenderOptions,
    request: &AnimationRequest,
    shared_scale: bool,
    highlight_bone: Option<&str>,
) -> Result<Vec<Tile>> {
    let bounds = if shared_scale { Some(union_bounds(session, docs)?) } else { None };
    let mut tiles = Vec::new();
    for (i, doc) in docs.iter().enumerate() {
        let item = SceneItem { doc, animation: request.clone(), offset: [0.0; 3], highlight_bone: highlight_bone.map(str::to_string) };
        let (mut scene, _) = session.build_scene(&[item], opts)?;
        if let Some(b) = bounds {
            scene.frame_bounds = Some(b);
        }
        let image = session.renderer()?.render(&scene)?;
        tiles.push(Tile { image, label: labels.get(i).cloned().unwrap_or_else(|| doc.creature_id.clone()) });
    }
    Ok(tiles)
}

fn render_compare(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| render_compare_inner(s, p))
}

fn render_compare_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let refs = p.list("creatures").unwrap_or_default();
    if refs.len() < 2 || refs.len() > 64 {
        return Err(OntogenError::new("command.invalid_param", "`creatures` needs between two and 64 creatures").subject("creatures"));
    }
    let docs: Vec<CreatureDocument> = refs.iter().map(|r| session.load_creature(r)).collect::<Result<_>>()?;
    let labels = p.list("labels").unwrap_or_else(|| docs.iter().map(|d| format!("{} t{}", d.creature_id, d.development.tick)).collect());
    let opts = render_options(p, &docs[0])?;
    let request = animation_request(p, "bind")?;
    let views = views_of(p)?;
    let columns = columns_param(p, docs.len())?;
    let title = p.str("title").unwrap_or("comparison");
    let tile_count = docs.len() * views.len();
    sheet_size(opts.width, opts.height, tile_count, columns, !title.is_empty())?;
    let mut tiles = Vec::new();
    for (view_name, view) in &views {
        let mut o = opts.clone();
        o.camera = preset_for(&opts.camera, *view);
        let row_labels: Vec<String> = labels.iter().map(|l| format!("{l} {view_name}")).collect();
        tiles.extend(render_tiles(session, &docs, &row_labels, &o, &request, true, p.str("highlight_bone"))?);
    }
    let sheet = contact_sheet(&tiles, columns, title)?;
    let out = p.need("out")?;
    let hash = save_png(&sheet, Path::new(out))?;
    Ok(json!({ "out": out, "png_hash": hash, "width": sheet.width, "height": sheet.height, "columns": columns, "rows": tile_count.div_ceil(columns as usize),
        "creatures": docs.iter().map(summary).collect::<Vec<_>>(), "labels": labels }))
}

/// The `ticks` list of `render.stages`: non-negative integers, parsed as such.
fn parse_ticks(p: &Params) -> Result<Option<Vec<u64>>> {
    let Some(list) = p.list("ticks") else { return Ok(None) };
    if list.is_empty() || list.len() > 64 {
        return Err(OntogenError::new("command.invalid_param", "`ticks` needs between 1 and 64 ticks").subject("ticks"));
    }
    list.iter()
        .map(|t| {
            t.trim().parse::<u64>().map_err(|_| {
                OntogenError::new("command.invalid_param", format!("tick `{t}` is not a non-negative integer"))
                    .subject("ticks")
                    .hint("give whole ticks such as 0,300,1100")
            })
        })
        .collect::<Result<Vec<u64>>>()
        .map(Some)
}

fn render_stages(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| render_stages_inner(s, p))
}

fn render_stages_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let species = doc.inline_species()?.clone();
    let opts = render_options(p, &doc)?;
    let request = animation_request(p, "bind")?;
    // One tile per life stage reached, sampled at the stage's first tick, plus the current state.
    let mut ticks: Vec<(String, u64)> = match parse_ticks(p)? {
        Some(list) => list.iter().map(|t| (format!("tick {t}"), *t)).collect(),
        None => species.life_stages.iter().filter(|s| s.from_tick <= doc.development.tick).map(|s| (s.id.clone(), s.from_tick)).collect(),
    };
    if ticks.last().map(|t| t.1) != Some(doc.development.tick) {
        ticks.push(("now".to_string(), doc.development.tick));
    }
    let columns = columns_param(p, ticks.len().min(5))?;
    let title = format!("{} seed {} development", doc.species.id, doc.seed);
    sheet_size(opts.width, opts.height, ticks.len(), columns, !title.is_empty())?;
    let mut docs = Vec::new();
    let mut labels = Vec::new();
    for (label, tick) in &ticks {
        let d = at_tick(doc.clone(), Some(*tick))?;
        labels.push(format!("{label} t{tick} {}", d.development.stage));
        docs.push(d);
    }
    let tiles = render_tiles(session, &docs, &labels, &opts, &request, true, p.str("highlight_bone"))?;
    let sheet = contact_sheet(&tiles, columns, &title)?;
    let out = p.need("out")?;
    let hash = save_png(&sheet, Path::new(out))?;
    Ok(json!({ "out": out, "png_hash": hash, "width": sheet.width, "height": sheet.height,
        "stages": docs.iter().zip(&labels).map(|(d, l)| json!({ "label": l, "tick": d.development.tick, "stage": d.development.stage,
            "state_hash": d.hashes.state, "height_m": d.morphology.height, "nodes": d.morphology.nodes.len() })).collect::<Vec<_>>() }))
}

fn render_batch(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| render_batch_inner(s, p))
}

fn render_batch_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let (species, _) = session.load_species(p.need("species")?)?;
    let seeds = parse_seeds(p.need("seeds")?)?;
    let ticks = p.u64("ticks").unwrap_or(0);
    let mut docs = Vec::new();
    for &seed in &seeds {
        let mut doc = creature::generate(&species, seed, &session.created_by())?;
        if ticks > 0 {
            creature::apply_events(
                &mut doc,
                vec![EventInput { schema: None, id: None, creature_id: None, tick: None, seq: None, kind: EventKind::TimeAdvance { ticks }, source: None }],
                false,
                "batch",
            )?;
        }
        docs.push(doc);
    }
    let opts = render_options(p, &docs[0])?;
    let request = animation_request(p, "bind")?;
    let labels: Vec<String> = seeds.iter().map(|s| format!("seed {s}")).collect();
    let sheet_title = format!("{} r{} seeds {} tick {ticks}", species.id, species.revision, p.need("seeds")?);
    let columns = columns_param(p, (seeds.len() as f64).sqrt().ceil() as usize)?;
    if p.has("sheet") {
        sheet_size(opts.width, opts.height, seeds.len(), columns, true)?;
    }
    let tiles = render_tiles(session, &docs, &labels, &opts, &request, p.bool_or("shared_scale", true), p.str("highlight_bone"))?;
    let mut files = Vec::new();
    if let Some(dir) = p.str("out_dir") {
        for (tile, seed) in tiles.iter().zip(&seeds) {
            let path = Path::new(dir).join(format!("{}-{seed}.png", species.id.replace('.', "-")));
            let hash = save_png(&tile.image, &path)?;
            files.push(json!({ "seed": seed, "path": path.display().to_string(), "png_hash": hash }));
        }
    }
    let mut sheet_info = Value::Null;
    if let Some(sheet_path) = p.str("sheet") {
        let sheet = contact_sheet(&tiles, columns, &sheet_title)?;
        let hash = save_png(&sheet, Path::new(sheet_path))?;
        sheet_info = json!({ "path": sheet_path, "png_hash": hash, "width": sheet.width, "height": sheet.height, "columns": columns });
    }
    Ok(json!({ "species": species.id, "count": seeds.len(), "ticks": ticks, "files": files, "sheet": sheet_info,
        "creatures": docs.iter().map(|d| json!({ "seed": d.seed, "creature_id": d.creature_id, "state_hash": d.hashes.state, "stage": d.development.stage,
            "palette": d.material.palette, "pattern": d.material.pattern.kind, "features": d.features.active })).collect::<Vec<_>>() }))
}

// ------------------------------------------------------------------ export

/// The metadata of a creature GLB, following `ontogen.glb-metadata/1` (docs/export.md): lineage,
/// genotype, development, phenotype, personality, art direction, geometry and the structure lists.
/// For a bred creature `lineage.parents` lists both parents.
pub(crate) fn glb_extras(
    doc: &CreatureDocument,
    geometry_hash: &thrum_gen_core::ContentHash,
    rig_hash: &thrum_gen_core::ContentHash,
    opts: SynthOptions,
    art: &crate::session::ArtInfo,
) -> Result<Value> {
    let species = doc.inline_species()?;
    let milestones: Vec<String> = thrum_gen_development::milestones(species, &doc.development).into_iter().map(|(id, _)| id).collect();
    let mut lineage = json!({
        "species_id": doc.species.id, "species_revision": doc.species.revision, "species_hash": doc.species.content_hash,
        "shape_families": doc.genome.shape_families,
    });
    if let Some(b) = creature::breeding_of(doc)? {
        lineage["parents"] = json!(b
            .parents
            .iter()
            .map(|p| json!({ "creature_id": p.creature_id, "state_hash": p.state_hash, "genome_hash": p.genome_hash }))
            .collect::<Vec<_>>());
    }
    Ok(json!({
        "schema": thrum_gen_export::GLB_METADATA_SCHEMA,
        "contract": doc.contract, "generator": doc.generator.version, "creature_id": doc.creature_id, "seed": doc.seed.to_string(),
        "lineage": lineage,
        "genotype": { "hash": doc.hashes.genome, "traits": doc.genome.traits },
        "development": { "tick": doc.development.tick, "stage": doc.development.stage, "events_hash": doc.events.hash,
            "event_count": doc.events.count, "milestones": milestones, "adaptations": doc.development.adaptations },
        "phenotype": { "params": doc.morphology.params },
        "personality": { "axes": doc.personality },
        "art": { "id": art.id, "hash": art.hash },
        "geometry": { "quality": opts.quality.name(), "texture_size": opts.texture_size, "geometry_hash": geometry_hash,
            "rig_hash": rig_hash, "topology_hash": doc.morphology.topology_hash },
        "nodes": doc.morphology.nodes.iter().map(|n| json!({ "id": n.id, "kind": n.kind, "role": n.role, "parent": n.parent })).collect::<Vec<_>>(),
        "features": doc.features.active,
        "anchors": doc.development.anchors.iter().map(|a| json!({ "id": a.id, "kind": a.kind, "node": a.node })).collect::<Vec<_>>(),
    }))
}

pub(crate) struct BuiltGlb {
    pub(crate) bytes: Vec<u8>,
    geometry_hash: thrum_gen_core::ContentHash,
    rig_hash: thrum_gen_core::ContentHash,
    clips: Vec<Value>,
    mesh_valid: bool,
    vertices: usize,
    triangles: usize,
    bones: usize,
}

pub(crate) fn build_glb(session: &mut Session, doc: &CreatureDocument, opts: SynthOptions, animations: Option<&[String]>, fps: f32) -> Result<BuiltGlb> {
    let art = session.synth.synthesize(doc, opts)?;
    let names: Vec<String> = match animations {
        Some(list) => list.to_vec(),
        None => art.animations.clone(),
    };
    let mut clips = Vec::new();
    let mut clip_info = Vec::new();
    for name in &names {
        let clip = session.synth.clip(&art, name, fps)?;
        clip_info.push(json!({ "name": clip.name, "frames": clip.frames.len(), "fps": clip.fps, "duration_s": clip.duration(), "looping": clip.looping }));
        clips.push((*clip).clone());
    }
    let g = &art.geometry;
    let bytes = thrum_gen_export::write_glb(&thrum_gen_export::GlbInput {
        name: &doc.creature_id,
        mesh: &g.mesh,
        rig: &g.rig,
        clips: &clips,
        textures: &art.textures,
        material: &doc.material,
        extras: glb_extras(doc, &g.geometry_hash, &g.rig_hash, opts, &session.art_info())?,
    })?;
    Ok(BuiltGlb {
        bytes,
        geometry_hash: g.geometry_hash.clone(),
        rig_hash: g.rig_hash.clone(),
        clips: clip_info,
        mesh_valid: !thrum_gen_core::has_errors(&g.report.diagnostics) && g.rig_diagnostics.is_empty() && g.skin_diagnostics.is_empty(),
        vertices: g.mesh.vertex_count(),
        triangles: g.mesh.triangle_count(),
        bones: g.rig.bones.len(),
    })
}

/// Validate GLB bytes. With a `path` the Khronos validator is run too and reported explicitly in
/// `khronos.status`: `passed`, `failed` or `unavailable`. `valid` is the internal check plus Khronos errors when it ran.
fn glb_validation(bytes: &[u8], path: Option<&Path>) -> Value {
    let report = thrum_gen_export::validate_glb(bytes);
    let mut valid = report.valid;
    let khronos = match path {
        Some(p) => {
            let run = thrum_gen_export::run_khronos_validator(p);
            let status = if !run.available {
                "unavailable"
            } else if run.errors > 0 {
                "failed"
            } else {
                "passed"
            };
            if status == "failed" {
                valid = false;
            }
            let mut value = serde_json::to_value(&run).unwrap_or(Value::Null);
            if let Some(obj) = value.as_object_mut() {
                obj.insert("status".into(), json!(status));
            }
            value
        }
        None => Value::Null,
    };
    json!({ "valid": valid, "internal_valid": report.valid, "errors": report.errors, "warnings": report.warnings, "stats": report.stats, "khronos": khronos })
}

/// Schema id of a package's `design.json`.
pub const DESIGN_PACKAGE_SCHEMA: &str = "ontogen.design-package/1";

/// `design.json` of an interchange package (docs/design-ir.md, section 13): the resolved design,
/// the revision log and the generation manifest (species revision, seed, events hash, profile
/// hash, revision head and chain hash, generator version), plus the mesh's part table.
fn design_json(session: &mut Session, doc: &CreatureDocument, opts: SynthOptions) -> Result<Value> {
    let art = session.synth.synthesize(doc, opts)?;
    let log = crate::design::revision_log(doc)?;
    Ok(json!({
        "schema": DESIGN_PACKAGE_SCHEMA,
        "manifest": {
            "creature_id": doc.creature_id,
            "species_id": doc.species.id,
            "species_revision": doc.species.revision,
            "species_hash": doc.species.content_hash,
            "seed": doc.seed.to_string(),
            "tick": doc.development.tick,
            "events_hash": doc.events.hash,
            "state_hash": doc.hashes.state,
            "profile": art.design.profile,
            "base_profile": doc.design_profile(),
            "revision_head": log.head,
            "revision_chain_hash": crate::design::chain_hash(&log)?,
            "generator_version": doc.generator.version,
            "design_hash": art.design.hash()?,
            "default_design_hash": art.default_design.hash()?,
        },
        "design": art.design.as_ref(),
        "revisions": log,
        "part_table": art.geometry.mesh.part_ids,
    }))
}

fn export(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| export_inner(s, p))
}

fn export_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let mut doc = session.load_creature(p.need("creature")?)?;
    let out = p.need("out")?.to_string();
    let opts = SynthOptions::new(quality(p), texture_size(p)?);
    let fps = p.f64("fps").unwrap_or(30.0);
    if !(1.0..=240.0).contains(&fps) {
        return Err(OntogenError::new("command.invalid_param", format!("`fps` must be between 1 and 240, got {fps}")).subject("fps"));
    }
    let fps = fps as f32;
    let animations = p.list("animations");
    let format = p.str("format").unwrap_or("glb");

    let current = build_glb(session, &doc, opts, animations.as_deref(), fps)?;
    if format == "glb" {
        write_atomic(Path::new(&out), &current.bytes)?;
        let validation = glb_validation(&current.bytes, Some(Path::new(&out)));
        return Ok(json!({ "format": "glb", "out": out, "bytes": current.bytes.len(), "glb_hash": thrum_gen_core::hash_bytes(&current.bytes),
            "geometry_hash": current.geometry_hash, "rig_hash": current.rig_hash, "mesh_valid": current.mesh_valid,
            "vertices": current.vertices, "triangles": current.triangles, "bones": current.bones,
            "animations": current.clips, "validation": validation, "creature": summary(&doc) }));
    }

    // Full interchange package. The recorded geometry hash is always the medium-quality one.
    let medium = session.canonical_geometry(&doc)?;
    doc.hashes.geometry = Some(medium.0);
    doc.hashes.rig = Some(medium.1);

    let species = doc.inline_species()?.clone();
    let mut stages = Vec::new();
    let mut stage_info = Vec::new();
    if p.bool_or("stages", true) {
        for stage in species.life_stages.iter().filter(|s| s.from_tick <= doc.development.tick) {
            let at = creature::rewind(&doc, stage.from_tick)?;
            let built = build_glb(session, &at, opts, animations.as_deref(), fps)?;
            stage_info.push(json!({ "stage": stage.id, "tick": stage.from_tick, "state_hash": at.hashes.state, "topology_hash": at.morphology.topology_hash,
                "nodes": at.morphology.nodes.len(), "bones": built.bones, "vertices": built.vertices, "geometry_hash": built.geometry_hash, "bytes": built.bytes.len() }));
            stages.push((stage.id.clone(), built.bytes));
        }
    }
    let mut screenshots = Vec::new();
    let mut screenshot_status = json!({ "rendered": true });
    if p.bool_or("screenshots", true) {
        let base = RenderOptions { width: 512, height: 512, quality: opts.quality, texture_size: opts.texture_size, ..Default::default() };
        let views: Vec<(String, ViewPreset)> = vec![
            ("front".into(), ViewPreset::Front),
            ("side".into(), ViewPreset::Side),
            ("three-quarter".into(), ViewPreset::ThreeQuarter),
            ("rear".into(), ViewPreset::Rear),
        ];
        match render_views(session, &doc, &base, &AnimationRequest::default(), &views, None) {
            Ok(images) => {
                for (name, image) in images {
                    screenshots.push((name, thrum_gen_export::encode_png(&image)?));
                }
            }
            // Packages can be written without a GPU; the omission is reported, not hidden.
            Err(e) if e.code.starts_with("gpu.") => screenshot_status = json!({ "rendered": false, "blocked_by": e }),
            Err(e) => return Err(e),
        }
    } else {
        screenshot_status = json!({ "rendered": false, "reason": "disabled by parameter" });
    }

    doc.assets = vec![AssetRef {
        id: "asset:glb/current".into(),
        kind: "glb".into(),
        role: "current".into(),
        uri: "current.glb".into(),
        hash: thrum_gen_core::hash_bytes(&current.bytes),
    }];
    for (id, bytes) in &stages {
        doc.assets.push(AssetRef {
            id: format!("asset:glb/stage-{id}"),
            kind: "glb".into(),
            role: format!("stage:{id}"),
            uri: format!("stages/{id}.glb"),
            hash: thrum_gen_core::hash_bytes(bytes),
        });
    }
    for (name, bytes) in &screenshots {
        doc.assets.push(AssetRef {
            id: format!("asset:png/{name}"),
            kind: "png".into(),
            role: format!("screenshot:{name}"),
            uri: format!("screenshots/{name}.png"),
            hash: thrum_gen_core::hash_bytes(bytes),
        });
    }
    let design = design_json(session, &doc, opts)?;
    let contents = thrum_gen_export::PackageContents {
        events: doc.inline_events()?.to_vec(),
        species,
        creature: doc.clone(),
        current_glb: current.bytes.clone(),
        stages,
        screenshots,
        schemas: schema_files(),
        created_by: session.created_by(),
        design: Some(thrum_gen_core::pretty_json(&design)?.into_bytes()),
    };
    let manifest = match format {
        "bundle" => thrum_gen_export::write_package_zip(&contents, Path::new(&out))?,
        _ => thrum_gen_export::write_package_dir(&contents, Path::new(&out))?,
    };
    Ok(json!({ "format": format, "out": out, "manifest": manifest, "state_hash": doc.hashes.state,
        "geometry_hash": doc.hashes.geometry, "rig_hash": doc.hashes.rig,
        "current": { "bytes": current.bytes.len(), "vertices": current.vertices, "triangles": current.triangles, "bones": current.bones,
            "animations": current.clips, "validation": glb_validation(&current.bytes, None) },
        "stages": stage_info, "screenshots": screenshot_status, "creature": summary(&doc) }))
}

fn import(session: &mut Session, p: &Params) -> Result<Value> {
    let path = PathBuf::from(p.need("path")?);
    let is_glb = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("glb"));
    if is_glb {
        let bytes = std::fs::read(&path)
            .map_err(|e| OntogenError::new("import.read", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))?;
        let asset = thrum_gen_export::import_glb(&bytes)?;
        let report = thrum_gen_export::validate_glb(&bytes);
        return Ok(json!({ "kind": "glb", "path": path.display().to_string(), "name": asset.name,
            "meshes": asset.meshes.iter().map(|m| json!({ "vertices": m.vertex_count(), "triangles": m.triangle_count(),
                "has_normals": !m.normals.is_empty(), "has_uvs": !m.uvs.is_empty(), "skinned": !m.joints.is_empty() })).collect::<Vec<_>>(),
            "rig": asset.rig.as_ref().map(|r| json!({ "bones": r.bones.len(), "bone_ids": r.bones.iter().map(|b| &b.id).collect::<Vec<_>>() })),
            "clips": asset.clips.iter().map(|c| json!({ "name": c.name, "frames": c.frames.len(), "duration_s": c.duration() })).collect::<Vec<_>>(),
            "has_textures": asset.textures.is_some(), "generator": asset.generator, "ontogen_origin": asset.ontogen_origin,
            "has_developmental_history": asset.has_developmental_history, "notes": asset.notes,
            "validation": { "valid": report.valid, "errors": report.errors, "warnings": report.warnings, "stats": report.stats } }));
    }
    let loaded = thrum_gen_export::read_package(&path)?;
    let mut doc = loaded.creature.clone();
    doc.provenance.imported_from = Some(path.display().to_string());
    let (_, report) = creature::replay(&doc)?;
    let mut result = json!({ "kind": "package", "path": path.display().to_string(), "manifest": loaded.manifest,
        "verified": report.verified, "replay": report,
        "files": loaded.files.keys().collect::<Vec<_>>() });
    if !report.verified {
        return Err(OntogenError::new("import.replay_mismatch", "the package's recorded state does not reproduce from its species, seed and events")
            .subject(path.display().to_string())
            .hint(report.mismatches.join("; ")));
    }
    let (handle, out) = session.store_creature(&doc, p.str("out"))?;
    result["handle"] = json!(handle);
    result["out"] = json!(out);
    result["creature"] = summary(&doc);
    Ok(result)
}

fn check_note(check: &str, reason: impl Into<String>) -> Value {
    json!({ "check": check, "reason": reason.into() })
}

fn validate(session: &mut Session, p: &Params) -> Result<Value> {
    let mut results = serde_json::Map::new();
    let mut valid = true;
    let mut ran: Vec<&str> = Vec::new();
    let mut unavailable: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    if let Some(reference) = p.str("creature") {
        let doc = session.load_creature(reference)?;
        let mut diagnostics: Vec<Diagnostic> = creature::validate_document(&doc);
        ran.push("creature.document");
        let mut geometry = Value::Null;
        if !p.bool_or("deep", true) {
            skipped.push(check_note("creature.geometry", "`deep` is false"));
        } else if thrum_gen_core::has_errors(&diagnostics) {
            skipped.push(check_note("creature.geometry", "the document itself has errors"));
        } else {
            ran.push("creature.geometry");
            match session.synth.synthesize(&doc, SynthOptions::new(quality(p), 64)) {
                Ok(art) => {
                    let g = &art.geometry;
                    diagnostics.extend(g.report.diagnostics.iter().cloned());
                    diagnostics.extend(g.rig_diagnostics.iter().cloned());
                    diagnostics.extend(g.skin_diagnostics.iter().cloned());
                    diagnostics.extend(thrum_gen_anatomy::validate_anatomy(doc.inline_species()?, &g.graph));
                    // Recorded hashes are those under the built-in art direction.
                    let canonical = session.canonical_geometry(&doc)?;
                    let recorded_ok = doc.hashes.geometry.as_ref().is_none_or(|h| h == &canonical.0);
                    if !recorded_ok {
                        diagnostics.push(Diagnostic::error("creature.geometry_hash", "recorded geometry hash differs from the regenerated geometry"));
                    }
                    geometry = json!({ "geometry_hash": g.geometry_hash, "rig_hash": g.rig_hash, "vertices": g.report.vertices, "triangles": g.report.triangles,
                        "components": g.report.connected_components, "non_manifold_edges": g.report.non_manifold_edges, "boundary_edges": g.report.boundary_edges,
                        "degenerate_triangles": g.report.degenerate_triangles, "self_intersections": g.report.self_intersections });
                }
                Err(e) => diagnostics.push(Diagnostic::error(&e.code, e.message)),
            }
        }
        let ok = !thrum_gen_core::has_errors(&diagnostics);
        valid &= ok;
        results.insert(
            "creature".into(),
            json!({ "valid": ok, "summary": summary(&doc), "contract": doc.contract, "diagnostics": diagnostics, "geometry": geometry }),
        );
    }
    if let Some(path) = p.str("glb") {
        let bytes = std::fs::read(path).map_err(|e| OntogenError::new("validate.read", format!("cannot read `{path}`: {e}")).subject(path))?;
        let v = glb_validation(&bytes, Some(Path::new(path)));
        ran.push("glb.structure");
        match v["khronos"]["status"].as_str() {
            Some("passed" | "failed") => ran.push("glb.khronos"),
            _ => unavailable.push(check_note("glb.khronos", v["khronos"]["reason"].as_str().unwrap_or("the Khronos validator did not run"))),
        }
        valid &= v["valid"] == json!(true);
        results.insert("glb".into(), v);
    }
    if let Some(path) = p.str("package") {
        let mut diagnostics = thrum_gen_export::validate_package(Path::new(path));
        ran.push("package.structure");
        let mut replay = Value::Null;
        if thrum_gen_core::has_errors(&diagnostics) {
            skipped.push(check_note("package.replay", "the package structure has errors"));
        } else {
            ran.push("package.replay");
            match thrum_gen_export::read_package(Path::new(path)).and_then(|l| creature::replay(&l.creature)) {
                Ok((_, report)) => {
                    if !report.verified {
                        diagnostics.push(Diagnostic::error("package.replay_mismatch", report.mismatches.join("; ")));
                    }
                    replay = serde_json::to_value(report)?;
                }
                Err(e) => diagnostics.push(Diagnostic::error(&e.code, e.message)),
            }
        }
        let ok = !thrum_gen_core::has_errors(&diagnostics);
        valid &= ok;
        results.insert("package".into(), json!({ "valid": ok, "diagnostics": diagnostics, "replay": replay }));
    }
    results.insert("valid".into(), json!(valid));
    results.insert("checks".into(), json!({ "ran": ran, "unavailable": unavailable, "skipped": skipped }));
    Ok(Value::Object(results))
}

fn adapter(session: &mut Session, _p: &Params) -> Result<Value> {
    let r = session.renderer()?;
    Ok(json!({ "adapter": r.adapter_report(), "stats": r.stats() }))
}

// -------------------------------------------------------------- live reload

fn live_open(session: &mut Session, p: &Params) -> Result<Value> {
    let handle = session.live_open(&LiveOpen {
        name: p.str("name").unwrap_or("main"),
        species: Path::new(p.need("species")?),
        seed: p.u64("seed").unwrap_or(0),
        events: p.str("events").map(Path::new),
        shaders: p.str("shaders").map(Path::new),
        art: p.str("art").map(Path::new),
        replace: p.flag("replace"),
    })?;
    // Only a fully successful open touches the view.
    if p.bool_or("select", true) {
        session.view.creature = Some(handle.clone());
    }
    let doc = session.load_creature(&handle)?;
    Ok(
        json!({ "handle": handle, "creature": summary(&doc), "watching": session.live.watched_files(), "bindings": session.live_status(), "view": session.view }),
    )
}

fn live_poll(session: &mut Session, _p: &Params) -> Result<Value> {
    let view_before = session.view.clone();
    let events = session.live_poll();
    let mut creatures = serde_json::Map::new();
    for h in session.live.handles() {
        if let Ok(doc) = session.load_creature(&h) {
            creatures.insert(h, summary(&doc));
        }
    }
    let adjusted = events.iter().any(|e| !e.view_adjustments.is_empty());
    Ok(json!({ "reloads": events, "bindings": session.live_status(), "creatures": creatures, "view": session.view,
        "view_preserved": !adjusted && session.view == view_before,
        "watching": session.live.watched_files(), "total_reloads": session.live.reload_count() }))
}

fn live_close(session: &mut Session, p: &Params) -> Result<Value> {
    let name = p.need("name")?;
    let adjustments = session.live_close(name)?;
    Ok(json!({ "closed": format!("live:{}", name.strip_prefix("live:").unwrap_or(name)), "view_adjustments": adjustments,
        "watching": session.live.watched_files(), "bindings": session.live_status(), "view": session.view }))
}

fn live_log(session: &mut Session, p: &Params) -> Result<Value> {
    let limit = p.ranged("limit", 0, crate::reload::MAX_LOG as u64)?.unwrap_or(20) as usize;
    let log = &session.live.log;
    let tail = &log[log.len().saturating_sub(limit)..];
    Ok(json!({ "log": tail, "kept": log.len(), "total_reloads": session.live.reload_count() }))
}

// -------------------------------------------------------- screenshot regress

fn regress(session: &mut Session, p: &Params) -> Result<Value> {
    let dir = PathBuf::from(p.need("dir")?);
    let update = p.flag("update");
    let mean_tolerance = p.f64("mean_tolerance").unwrap_or(4.0) as f32;
    let fraction_tolerance = p.f64("fraction_tolerance").unwrap_or(0.08) as f32;
    let size = p.ranged("size", 16, 1024)?.unwrap_or(256) as u32;
    // Reference scenes: representative seeds of each species family at infancy, adolescence and adulthood.
    let mut cases = Vec::new();
    for (species_name, seeds) in [("quadruped", [1u64, 7, 42]), ("biped", [3, 11, 42])] {
        let (species, _) = session.load_species(species_name)?;
        for seed in seeds {
            for (label, ticks) in [("infant", 0u64), ("adolescent", 500), ("adult", 1100)] {
                for view in ["three-quarter", "side"] {
                    cases.push((species.clone(), species_name, seed, label, ticks, view));
                }
            }
        }
    }
    let mut rows = Vec::new();
    let mut failed = 0;
    let mut missing = 0;
    for (species, species_name, seed, label, ticks, view) in cases {
        let doc = at_tick(creature::generate(&species, seed, &session.created_by())?, Some(ticks))?;
        let opts = RenderOptions {
            camera: CameraSpec::Preset {
                view: ViewPreset::parse(view).unwrap_or(ViewPreset::ThreeQuarter),
                projection: Projection::Perspective { fov_y_deg: 35.0 },
                zoom: 1.0,
            },
            width: size,
            height: size,
            quality: MeshQuality::Low,
            texture_size: 256,
            ..Default::default()
        };
        let item = SceneItem { doc: &doc, animation: AnimationRequest::default(), offset: [0.0; 3], highlight_bone: None };
        let (image, _) = session.render(&[item], &opts)?;
        let name = format!("{species_name}-{seed}-{label}-{view}.png");
        let path = dir.join(&name);
        let status;
        let mut diff = Value::Null;
        if update || !path.exists() {
            if update {
                save_png(&image, &path)?;
                status = "updated";
            } else {
                missing += 1;
                status = "missing_baseline";
            }
        } else {
            let bytes = std::fs::read(&path).map_err(|e| OntogenError::new("regress.read", format!("cannot read `{}`: {e}", path.display())))?;
            let baseline = thrum_gen_export::decode_png(&bytes)?;
            if baseline.width != image.width || baseline.height != image.height {
                failed += 1;
                status = "size_mismatch";
            } else {
                let d = thrum_gen_render::image_diff(&baseline, &image);
                let ok = d.mean_abs <= mean_tolerance && d.differing_fraction <= fraction_tolerance;
                diff = json!({ "mean_abs": d.mean_abs, "max_abs": d.max_abs, "differing_fraction": d.differing_fraction });
                if ok {
                    status = "match";
                } else {
                    failed += 1;
                    status = "differs";
                    save_png(&image, &dir.join(format!("{name}.actual.png")))?;
                }
            }
        }
        rows.push(json!({ "case": name, "status": status, "state_hash": doc.hashes.state, "diff": diff }));
    }
    let adapter = session.renderer()?.adapter_report().clone();
    Ok(json!({ "dir": dir.display().to_string(), "passed": failed == 0 && missing == 0, "failed": failed, "missing_baselines": missing, "updated": update,
        "tolerance": { "mean_abs": mean_tolerance, "differing_fraction": fraction_tolerance,
            "note": "pixels are compared with tolerance: different Vulkan drivers are not expected to produce identical images" },
        "adapter": { "name": adapter.name, "backend": adapter.backend, "driver": adapter.driver }, "cases": rows }))
}

pub fn specs() -> Vec<CommandSpec> {
    let with = |mut head: Vec<ParamSpec>, tail: Vec<ParamSpec>| {
        head.extend(tail);
        head
    };
    let species_help = "Species: a built-in name (`quadruped`, `biped`), which always means the built-in; any other bare name is looked up as `<name>.json` in the species directories; a value ending in `.json` or containing `/` or `\\` is a file path.";
    // Sheets and comparisons iterate views, so they take no `camera`; none of the multi-creature commands takes a hand-placed camera.
    let sheet_params = || with(animation_params(), render_params_without(&["camera"]));
    vec![
        CommandSpec::new("render", "Render a creature offscreen through Vulkan to a PNG (no window is created).",
          with(vec![creature_param(), req("out", Ty::Path, "PNG file to write."), def("cage", Ty::Bool, "false", "Draw the head's control cage over the render when the head has one (`mesh head_cage` data): edges of the cage faces that face the camera and are not hidden by the surface, creased edges in magenta, vertices of valence other than four as yellow dots. Bind pose only.")], with(animation_params(), render_params())),
          "`out`, `png_hash`, size, `camera`, `animation`, `creature`, `render` (per-creature mesh/rig counts, joint clamps, synthesis and GPU timings), `adapter`, `cage` (with `cage`: whether it was drawn and the topology).", render).gpu().varying(),
        CommandSpec::new("render.sheet", "Render one creature from several views into a labelled contact sheet.",
          with(vec![creature_param(), req("out", Ty::Path, "Contact-sheet PNG to write."),
                    def("views", Ty::List, "front,side,three-quarter,rear", "Views to render, from: front, side, rear, three-quarter, rear-three-quarter, top (1..16)."),
                    opt("out_dir", Ty::Path, "Also write one PNG per view into this directory."), opt("columns", Ty::U64, "Sheet columns (1..64); default: the number of views, at most 4.")], sheet_params()),
          "`out`, `png_hash`, `views`, `files`.", render_sheet).gpu().varying(),
        CommandSpec::new("render.compare", "Render several creatures (for example two branches) side by side at a shared scale.",
          with(vec![req("creatures", Ty::List, "Creatures to compare (two to 64)."), req("out", Ty::Path, "Comparison PNG to write."),
                    opt("labels", Ty::List, "Label per creature."), def("views", Ty::List, "three-quarter,side", "One row per view, from: front, side, rear, three-quarter, rear-three-quarter, top."),
                    opt("columns", Ty::U64, "Sheet columns (1..64); default: the number of creatures, so each view is one row."),
                    opt("title", Ty::Str, "Sheet title.")],
               with(animation_params(), render_params_without(&["camera", "tick"]))),
          "`out`, `png_hash`, grid shape, the compared `creatures`.", render_compare).gpu().varying(),
        CommandSpec::new("render.stages", "Render a creature at each life stage it has reached, at a shared scale.",
          with(vec![creature_param(), req("out", Ty::Path, "Stage-sheet PNG to write."),
                    opt("ticks", Ty::List, "Explicit ticks to render instead of life-stage starts: whole numbers, comma-separated or a JSON array such as [0,300,1100] (1..64)."),
                    opt("columns", Ty::U64, "Sheet columns (1..64); default: the number of tiles, at most 5.")],
               with(animation_params(), render_params_without(&["tick"]))),
          "`out`, `png_hash`, `stages` (label, tick, stage, state hash, height, node count).", render_stages).gpu().varying(),
        CommandSpec::new("render.batch", "Generate and render a range of seeds: one PNG per seed and/or a contact sheet.",
          with(vec![req("species", Ty::Str, species_help), req("seeds", Ty::Str, "Seed range `a..b` (inclusive, at most 4097 seeds) or comma-separated list."),
                    def("ticks", Ty::U64, "0", "Ticks to advance each creature first."), opt("out_dir", Ty::Path, "Directory for one PNG per seed (give this, `sheet`, or both)."),
                    opt("sheet", Ty::Path, "Contact-sheet PNG to write (give this, `out_dir`, or both)."), opt("columns", Ty::U64, "Sheet columns (1..64); default: the square root of the seed count, rounded up."),
                    def("shared_scale", Ty::Bool, "true", "Frame all creatures with the same bounds so sizes are comparable.")],
               with(animation_params(), render_params_without(&["tick"]))),
          "`files`, `sheet`, and per-creature identity (seed, id, state hash, palette, pattern, features).", render_batch)
            .gpu()
            .varying()
            .needs_one_of(&[&["out_dir", "sheet"]]),
        CommandSpec::new("export", "Export a standard GLB, or the full interchange package as a directory or ZIP.",
          vec![creature_param(), def("format", Ty::Enum(&["glb", "bundle", "dir"]), "glb", "`glb`: one binary glTF; `bundle`: ZIP package; `dir`: the same package as a directory."),
               req("out", Ty::Path, "Output file (.glb / .zip) or directory."),
               def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."), def("texture_size", Ty::U64, "1024", "Baked texture size (16..4096)."),
               def("fps", Ty::F64, "30", "Sampling rate of baked animation clips (1..240)."),
               opt("animations", Ty::List, "Animations to bake; default all the species supports."),
               def("stages", Ty::Bool, "true", "Package: include one GLB per life stage reached."),
               def("screenshots", Ty::Bool, "true", "Package: include front/side/three-quarter/rear screenshots (needs Vulkan; reported when unavailable)."),
               art_param()],
          "GLB: `bytes`, hashes, mesh/rig counts, baked `animations`, `validation` (internal structural check and `khronos.status`: passed, failed or unavailable). Package: `manifest`, `stages`, `screenshots` status.", export).varying(),
        CommandSpec::new("import", "Import a full interchange package (directory or ZIP) or an ordinary GLB.",
          vec![req("path", Ty::Path, "Package directory, package .zip, or .glb file."), out_param()],
          "Package: `verified` replay, `manifest`, `creature`, `handle`. GLB: meshes, rig, clips, `has_developmental_history: false`, validation.", import).varying().stateful(),
        CommandSpec::new("validate", "Validate a creature document (contract, replay, anatomy, mesh, rig, skin), a GLB and/or a package.",
          vec![opt("creature", Ty::Path, "Creature file or handle."), opt("glb", Ty::Path, "GLB file."), opt("package", Ty::Path, "Package directory or ZIP."),
               def("deep", Ty::Bool, "true", "Creature: also generate geometry and validate mesh, rig and skin."),
               def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality used by the deep check.")],
          "`valid` overall, per target `valid`, `diagnostics` (code, message, subjects, hint) and details, for a GLB `khronos.status` (passed, failed or unavailable), and `checks`: {ran, unavailable, skipped}.", validate)
            .varying()
            .needs_one_of(&[&["creature", "glb", "package"]]),
        CommandSpec::new("adapter", "Report the selected graphics backend, adapter, driver and capabilities.",
          vec![], "`adapter` (backend is always Vulkan; name, driver, device type, features, limits, software flag), `stats`.", adapter).gpu().varying(),
        CommandSpec::new("live.open", "Bind an in-memory creature to a species file (and optional event file) and watch them for hot reload. Nothing changes unless the whole open succeeds.",
          vec![req("species", Ty::Path, "Species .json file to watch."), def("seed", Ty::U64, "0", "Genesis seed."),
               def("name", Ty::Str, "main", "Name of the live creature: letters, digits, `-` and `_` only (anything else is `live.name`). Its handle is `live:<name>`."),
               opt("events", Ty::Path, "Event file (JSON or NDJSON) to watch and replay. An empty file is treated as being written; an empty list is `[]`."),
               opt("shaders", Ty::Path, "Directory of WGSL shaders (mesh.wgsl, background.wgsl, overlay.wgsl) to watch; validated without a GPU."),
               opt("art", Ty::Path, "Art direction .json file to watch. It is validated first and made the session's art direction; an edit is staged and applied like a species edit (a bad edit is rejected and the last good art direction stays), and never touches the genome, development state or phenotype."),
               def("select", Ty::Bool, "true", "Make it the inspected creature in the view state."),
               opt("replace", Ty::Bool, "Replace an existing binding of the same name; otherwise `live.name_in_use`.")],
          "`handle`, `creature`, `watching` (files), `bindings`, `view`.", live_open).varying().stateful(),
        CommandSpec::new("live.poll", "Process every live binding whose files changed: read species and events together, validate, regenerate in staging, swap once, keep the last good state on error.",
          vec![], "`reloads` (one per binding per poll: status applied/rejected/missing, kind species/events/both/shader, paths, changed and invalidated resources, compatibility and its note, error, creatures before/after, view_adjustments), `bindings` ({handle, in_sync, species_path, events_path, last_error, missing_files}), `creatures`, `view`, `view_preserved`.", live_poll).varying().stateful(),
        CommandSpec::new("live.close", "Remove a live binding and its `live:` creature; files no other binding uses are no longer watched.",
          vec![req("name", Ty::Str, "Name of the live creature (or its `live:<name>` handle).")],
          "`closed` handle, `view_adjustments` (the view's creature is cleared when it was the closed one), `watching`, `bindings`, `view`.", live_close).varying().stateful(),
        CommandSpec::new("live.log", "Return the tail of the reload log (the session keeps the latest 500 events).",
          vec![def("limit", Ty::U64, "20", "How many of the latest events to return (0..500).")],
          "`log` (reload events, oldest first), `kept`, `total_reloads`.", live_log).varying(),
        CommandSpec::new("regress.screenshots", "Compare reference renders with stored baselines using tolerant image comparison.",
          vec![req("dir", Ty::Path, "Baseline directory."), opt("update", Ty::Bool, "Write/overwrite baselines instead of comparing."),
               def("mean_tolerance", Ty::F64, "4", "Largest allowed mean absolute channel difference (0..255)."),
               def("fraction_tolerance", Ty::F64, "0.08", "Largest allowed share of visibly differing pixels."), def("size", Ty::U64, "256", "Render size (16..1024).")],
          "`passed`, counts, `cases` (status and difference metrics), the adapter used.", regress).gpu().varying(),
    ]
}
