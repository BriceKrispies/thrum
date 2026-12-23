//! Tool family: GLB export / import, sidecars and Blender interoperability.
//!
//! Thrum is fully functional without Blender. Every `blender.*` tool that needs the
//! executable fails with a structured error when none is found.
use crate::session::{NoParams, Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use crate::tools_gen_export;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use thrum_core::def::CreatureDef;
use thrum_core::mesh::{srgb_to_linear, SkinnedMesh};
use thrum_core::skeleton::Skeleton;
use thrum_core::world::{ObjectKind, StimulusKind, WorldObject};
use thrum_core::Vec3;
use thrum_gltf::{
    apply_sidecar, compare, read_glb, read_sidecar, sidecar_for, write_glb, write_sidecar, Clip, ExportInput, GltfError, ImportedAsset, Sidecar, Tolerance,
};
use thrum_live::ReloadStatus;
use thrum_sim::{ApplyError, World};

const SAMPLE_DT: f32 = 1.0 / 30.0;
const SCRIPTS: [&str; 4] = ["import_validate", "roundtrip", "render_views", "export_actions"];
const BLENDER_HINT: &str = "Install Blender (4.x), then set the THRUM_BLENDER environment variable to the executable, or put blender on PATH. \
Thrum itself works without Blender; only the blender.* tools need it.";

#[derive(Deserialize, JsonSchema)]
struct ClipSpec {
    /// Name of the clip inside the GLB.
    name: String,
    /// Length in seconds.
    seconds: f32,
    /// `idle` or `walk` bake the procedural motion in a private world; `current` records
    /// the live creature's present pose as a two-frame static clip.
    kind: String,
}

#[derive(Deserialize, JsonSchema)]
struct ExportGlb {
    /// Creature id. Optional when exactly one creature is loaded.
    creature: Option<String>,
    /// Output `.glb` path (relative paths go under the session output directory).
    path: String,
    /// Clips to bake (default: `idle` for 4 s and `walk` for 3 s).
    clips: Option<Vec<ClipSpec>>,
    /// Also write `<name>.thrum.json` next to the GLB (default true). It carries everything
    /// glTF cannot: bone roles, joint limits, eye sockets and the procedural definition.
    sidecar: Option<bool>,
    /// Bake the procedural eye shading (iris, pupil, lids) into vertex colours (default true).
    bake_look: Option<bool>,
    /// Generated creatures only: write the GLB through the generator's own exporter, with the
    /// baked textures embedded (default false). That file has no animation clips and no sidecar,
    /// and is not meant for the Blender round trip or `asset.import_glb`; the default export is.
    textured: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct ValidateGlb {
    /// GLB path (relative paths resolve against the repository root).
    path: String,
}

#[derive(Deserialize, JsonSchema)]
struct ImportGlb {
    /// GLB path (relative paths resolve against the repository root, then the output directory).
    path: String,
    /// Target creature. Default: the creature whose id equals the asset id, else one created
    /// from the sidecar definition.
    creature: Option<String>,
    /// Sidecar path. Default: `<name>.thrum.json` next to the GLB, if present.
    sidecar: Option<String>,
    /// Apply the imported geometry to the creature as an override (default true). When false
    /// only the comparison is reported.
    apply: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct ClearOverride {
    /// Creature id. Optional when exactly one creature is loaded.
    creature: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct AssetUpdated {
    /// Path of the GLB the Blender add-on just exported.
    path: String,
    /// Thrum asset id of the target creature, when the add-on knows it.
    asset_id: Option<String>,
    /// Sidecar path. Default: auto-detected next to the GLB.
    sidecar: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct RunScript {
    /// One of `import_validate`, `roundtrip`, `render_views`, `export_actions`.
    script: String,
    /// The script's long option names without dashes, with string, number or boolean values.
    /// `true` becomes a bare flag, `false` is omitted. `report` is always set by Thrum.
    args: Option<BTreeMap<String, Value>>,
    /// Blender executable. Default: the first one `blender.status` finds.
    blender: Option<String>,
    /// Kill Blender after this many seconds (default 300).
    timeout_s: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
struct Roundtrip {
    /// Creature id. Optional when exactly one creature is loaded.
    creature: Option<String>,
    /// Edit Blender applies before exporting: `none` (default), `scale_ears`, `fatten_tail`,
    /// `raise_head` or `recolor`.
    edit: Option<String>,
    /// Strength of the edit (default 1).
    amount: Option<f32>,
    /// Blender executable. Default: the first one `blender.status` finds.
    blender: Option<String>,
    /// Apply the Blender result to the creature as a geometry override (default false).
    apply: Option<bool>,
    /// Working directory under the output directory (default `blender/roundtrip`).
    dir: Option<String>,
}

fn gltf_err(e: GltfError) -> ToolError {
    ToolError::failed(e.to_string())
}

fn apply_err(e: ApplyError) -> ToolError {
    ToolError::failed(format!("creature rejected: {}", e.errors.join("; "))).with(json!({"errors": e.errors, "issues": e.issues}))
}

// ---------------------------------------------------------------- baking

/// Bake the procedural eye shading into the vertex colours of eye vertices.
fn bake_eyes(mesh: &mut SkinnedMesh, skeleton: &Skeleton, def: &CreatureDef, lid: [f32; 4]) {
    let e = &def.materials.eye;
    let (sclera, iris, pupil) = (srgb_to_linear(e.sclera), srgb_to_linear(e.iris), srgb_to_linear(e.pupil));
    for v in &mut mesh.vertices {
        if v.kind & 255 != 1 {
            continue;
        }
        let idx = v.aux[3].round().max(0.0) as usize;
        let Some(sock) = skeleton.eyes.get(idx) else { continue };
        let d = Vec3::new(v.aux[0], v.aux[1], v.aux[2]);
        if d.length_squared() < 1e-12 {
            continue;
        }
        let d = d.normalize();
        let ang = d.z.clamp(-1.0, 1.0).acos();
        let iris_r = sock.iris * 0.95;
        let pupil_r = iris_r * sock.pupil;
        let mut rgb = if ang < pupil_r {
            pupil
        } else if ang < iris_r {
            iris
        } else {
            sclera
        };
        let elevation = d.y.atan2(d.z.max(1e-4));
        let lid_edge = 1.45 + (-0.35 - 1.45) * sock.lid;
        if elevation > lid_edge || d.z < 0.02 {
            rgb = [lid[0], lid[1], lid[2]];
        }
        v.color = [rgb[0], rgb[1], rgb[2], v.color[3]];
    }
}

/// Simulate a private world and record a clip of procedural `idle` or `walk` motion.
fn bake_clip(def: &CreatureDef, kind: &str, seconds: f32) -> Result<Clip, ToolError> {
    let (settle, walk) = match kind {
        "idle" => (60u32, false),
        "walk" => (90u32, true),
        other => return Err(ToolError::invalid(format!("unknown clip kind `{other}`; use idle, walk or current"))),
    };
    let mut world = World::new();
    world.env = Default::default();
    world.add_creature(def.clone(), Vec3::ZERO, 0.0).map_err(apply_err)?;
    if walk {
        let object = WorldObject {
            id: "__walk_target".into(),
            kind: ObjectKind::Food,
            pos: Vec3::new(0.0, 0.0, 6.0),
            vel: Vec3::ZERO,
            radius: 0.04,
            color: [0.85, 0.35, 0.25],
            solid: false,
            target: None,
            speed: 0.0,
        };
        world.inject_at(0, StimulusKind::ObjectAppear { object });
    }
    for _ in 0..settle {
        world.step();
    }
    let frames = (seconds.clamp(0.1, 120.0) * 30.0).round() as usize;
    let mut poses = Vec::with_capacity(frames + 1);
    let mut first = None;
    for i in 0..=frames {
        if i > 0 {
            world.step();
            world.step();
        }
        let c = world.creatures.first().ok_or_else(|| ToolError::failed("baking world lost its creature"))?;
        let root = c.frame.root;
        let first_root = *first.get_or_insert(root);
        let rel = first_root.inverse().mul(&root);
        let mut pose = c.frame.pose.clone();
        if let Some(l0) = pose.local.first_mut() {
            *l0 = rel.mul(l0);
        }
        poses.push(pose);
    }
    Ok(Clip { name: kind.to_string(), dt: SAMPLE_DT, poses })
}

fn clip_summary(clips: &[Clip]) -> Vec<Value> {
    clips.iter().map(|c| json!({"name": c.name, "frames": c.poses.len(), "duration": c.poses.len().saturating_sub(1) as f32 * c.dt})).collect()
}

/// Export a generated creature: a standard GLB through `thrum-gen-export`, with its baked textures
/// embedded. The clips, eye baking and sidecar of the part-based path do not apply here.
fn export_generated_glb(s: &Session, id: &str, path: &Path, p: &ExportGlb) -> ToolResult {
    let def = s.creature(id)?.def.clone();
    let generator = def.generator.as_ref().ok_or_else(|| ToolError::failed("creature has no generator"))?;
    let generated = tools_gen_export::generate(generator, &s.root_dir)?;
    let bytes = tools_gen_export::textured_glb(&generated, &def.id)?;
    std::fs::write(path, &bytes).map_err(|e| ToolError::failed(format!("cannot write {}: {e}", path.display())))?;
    let t = &generated.textures;
    let mut notes = vec!["generated creature: textures are embedded in the GLB, which has no animation clips".to_string()];
    if p.clips.as_ref().is_some_and(|c| !c.is_empty()) {
        notes.push("clips are not baked for generated creatures and were ignored".into());
    }
    if p.sidecar.unwrap_or(true) {
        notes.push("no sidecar is written for generated creatures; gen.export_package carries the creature document".into());
    }
    if p.bake_look.unwrap_or(true) {
        notes.push("bake_look does not apply to generated creatures; their colour comes from the baked textures".into());
    }
    Ok(json!({
        "glb": path.display().to_string(), "sidecar": null, "bytes": bytes.len(),
        "vertices": generated.mesh.vertex_count(), "triangles": generated.mesh.triangle_count(), "bones": generated.rig.bones.len(),
        "clips": [], "not_in_glb": [], "conventions": null, "notes": notes,
        "textured": true,
        "texture_sizes": {
            "base_color": [t.base_color.width, t.base_color.height],
            "metallic_roughness": [t.metallic_roughness.width, t.metallic_roughness.height],
            "normal": [t.normal.width, t.normal.height],
        },
    }))
}

fn export_glb_tool(s: &mut Session, p: ExportGlb) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let path = s.out_path(&p.path)?;
    if p.textured.unwrap_or(false) {
        if s.creature(&id)?.def.generator.is_none() {
            return Err(ToolError::invalid("`textured` applies to generated creatures only; a part-based creature has no baked textures"));
        }
        return export_generated_glb(s, &id, &path, &p);
    }
    let (def, mut mesh, skeleton, lid, revision, override_source, live_pose) = {
        let c = s.creature(&id)?;
        (
            c.def.clone(),
            c.assets.mesh.clone(),
            c.assets.skeleton.clone(),
            c.assets.lid_color,
            c.revisions.head().id.clone(),
            c.override_source.clone(),
            c.frame.pose.clone(),
        )
    };
    let specs = p.clips.unwrap_or_else(|| {
        vec![ClipSpec { name: "idle".into(), seconds: 4.0, kind: "idle".into() }, ClipSpec { name: "walk".into(), seconds: 3.0, kind: "walk".into() }]
    });
    let mut notes: Vec<String> = Vec::new();
    let mut clips = Vec::new();
    for spec in &specs {
        let mut clip = if spec.kind == "current" {
            // The live pose, taken as is: the clip starts at the creature's own root.
            let pose = live_pose.clone();
            Clip { name: spec.kind.clone(), dt: SAMPLE_DT, poses: vec![pose.clone(), pose] }
        } else {
            bake_clip(&def, &spec.kind, spec.seconds)?
        };
        clip.name = spec.name.clone();
        clips.push(clip);
    }
    if override_source.is_some() && specs.iter().any(|c| c.kind != "current") {
        notes.push(
            "the creature has an imported geometry override; idle and walk clips are baked from the procedural rig (they still apply when bone names match)"
                .into(),
        );
    }
    if p.bake_look.unwrap_or(true) {
        bake_eyes(&mut mesh, &skeleton, &def, lid);
        notes.push("eye shading baked into vertex colours".into());
    }
    let geometry_source = if override_source.is_some() { "imported" } else { "procedural" };
    let input = ExportInput {
        name: &def.name,
        asset_id: &def.id,
        mesh: &mesh,
        skeleton: &skeleton,
        clips: &clips,
        morphs: &[],
        extras: json!({"revision": revision, "geometry_source": geometry_source}),
    };
    write_glb(&path, &input).map_err(gltf_err)?;
    let stem = path.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "asset".into());
    let glb_name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| format!("{stem}.glb"));
    let sidecar = sidecar_for(&input, &glb_name, Some(&def));
    let sidecar_file = if p.sidecar.unwrap_or(true) {
        let sp = path.with_file_name(format!("{stem}.thrum.json"));
        write_sidecar(&sp, &sidecar).map_err(gltf_err)?;
        Some(sp.display().to_string())
    } else {
        None
    };
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok(json!({
        "glb": path.display().to_string(), "sidecar": sidecar_file, "bytes": bytes,
        "vertices": mesh.vertices.len(), "triangles": mesh.triangle_count(), "bones": skeleton.bones.len(),
        "clips": clip_summary(&clips), "not_in_glb": sidecar.not_in_glb, "conventions": sidecar.conventions, "notes": notes,
    }))
}

// ---------------------------------------------------------------- import

/// `<stem>.thrum.json` next to the GLB, also trying the stem without a `.blender` suffix.
fn sidecar_path_for(glb: &Path) -> Option<PathBuf> {
    let stem = glb.file_stem()?.to_string_lossy().to_string();
    let dir = glb.parent()?;
    let mut stems = vec![stem.clone()];
    if let Some(base) = stem.strip_suffix(".blender") {
        stems.push(base.to_string());
    }
    stems.into_iter().map(|st| dir.join(format!("{st}.thrum.json"))).find(|p| p.is_file())
}

struct Loaded {
    path: PathBuf,
    asset: ImportedAsset,
    sidecar: Option<Sidecar>,
    sidecar_path: Option<PathBuf>,
    unmatched: Vec<String>,
}

fn resolve_existing(s: &Session, p: &str) -> PathBuf {
    let a = s.in_path(p);
    if a.exists() || Path::new(p).is_absolute() {
        return a;
    }
    let b = s.out_dir.join(p);
    if b.exists() {
        b
    } else {
        a
    }
}

fn load_asset(s: &Session, path: &str, sidecar: &Option<String>) -> Result<Loaded, ToolError> {
    let path = resolve_existing(s, path);
    let mut asset = read_glb(&path).map_err(gltf_err)?;
    let sidecar_path = match sidecar {
        Some(sp) => {
            let sp = resolve_existing(s, sp);
            if !sp.is_file() {
                return Err(ToolError::invalid(format!("sidecar {} does not exist", sp.display())));
            }
            Some(sp)
        }
        None => sidecar_path_for(&path),
    };
    let sc = match &sidecar_path {
        Some(sp) => Some(read_sidecar(sp).map_err(gltf_err)?),
        None => None,
    };
    let unmatched = match &sc {
        Some(sc) => apply_sidecar(&mut asset, sc),
        None => Vec::new(),
    };
    Ok(Loaded { path, asset, sidecar: sc, sidecar_path, unmatched })
}

fn clip_names(asset: &ImportedAsset) -> Vec<Value> {
    asset.clips.iter().map(|c| json!({"name": c.name, "frames": c.poses.len()})).collect()
}

fn validate_glb_tool(s: &mut Session, p: ValidateGlb) -> ToolResult {
    let l = load_asset(s, &p.path, &None)?;
    let a = &l.asset;
    let materials: Vec<Value> = a
        .materials
        .iter()
        .map(|m| json!({"name": m.name, "base_color": m.base_color, "metallic": m.metallic, "roughness": m.roughness, "textured": m.base_color_texture.is_some()}))
        .collect();
    let bones: Vec<&str> = a.skeleton.as_ref().map(|k| k.bones.iter().map(|b| b.name.as_str()).collect()).unwrap_or_default();
    Ok(json!({
        "path": l.path.display().to_string(), "name": a.name, "asset_id": a.asset_id,
        "import": a.report, "vertices": a.mesh.vertices.len(), "triangles": a.mesh.triangle_count(), "bone_count": bones.len(),
        "bones": bones, "clips": clip_names(a), "morph_targets": a.morphs.len(),
        "materials": materials, "textures": a.textures.len(),
        "sidecar": l.sidecar_path.as_ref().map(|p| p.display().to_string()), "unmatched_sidecar_bones": l.unmatched,
        "notes": ["validation only: nothing was changed"],
    }))
}

fn bounds_json(mesh: &SkinnedMesh) -> Value {
    if mesh.vertices.is_empty() {
        return Value::Null;
    }
    let (lo, hi) = mesh.bounds();
    json!({"min": lo.to_array(), "max": hi.to_array()})
}

/// Largest distance from a subsample of `imported` vertices to the nearest `original` vertex.
fn max_shape_distance(original: &SkinnedMesh, imported: &SkinnedMesh) -> Option<f32> {
    if original.vertices.is_empty() || imported.vertices.is_empty() {
        return None;
    }
    let stride = imported.vertices.len().div_ceil(4000).max(1);
    let mut worst = 0.0f32;
    for v in imported.vertices.iter().step_by(stride) {
        let p = Vec3::from(v.pos);
        let mut best = f32::MAX;
        for o in &original.vertices {
            let d = (Vec3::from(o.pos) - p).length_squared();
            if d < best {
                best = d;
            }
        }
        worst = worst.max(best);
    }
    Some(worst.sqrt())
}

fn import_loaded(s: &mut Session, l: Loaded, explicit: Option<String>, hint: Option<String>, apply: bool) -> ToolResult {
    let mut notes: Vec<String> = Vec::new();
    let known = |s: &Session, id: &str| s.world.creature(id).is_some();
    let id = if let Some(c) = explicit {
        s.creature(&c)?.id.clone()
    } else if let Some(h) = hint.filter(|h| known(s, h)) {
        h
    } else if let Some(a) = l.asset.asset_id.clone().or_else(|| l.sidecar.as_ref().map(|sc| sc.asset_id.clone())).filter(|a| known(s, a)) {
        a
    } else if let Some(def) = l.sidecar.as_ref().and_then(|sc| sc.def.clone()) {
        let n = s.world.creatures.len() as f32;
        let id = def.id.clone();
        s.world.add_creature(def, Vec3::new(n * 0.9, 0.0, 0.0), 0.0).map_err(apply_err)?;
        notes.push(format!("creature `{id}` did not exist and was created from the sidecar definition"));
        id
    } else {
        let loaded: Vec<&String> = s.world.creatures.iter().map(|c| &c.id).collect();
        return Err(ToolError::invalid(format!(
            "no target creature: the asset id {:?} matches no loaded creature and there is no sidecar definition; pass `creature`. Loaded creatures: {loaded:?}",
            l.asset.asset_id
        )));
    };
    let source = l.path.display().to_string();
    let Loaded { asset, .. } = l;
    let (round_trip, geometry_change) = {
        let c = s.creature(&id)?;
        let rt = compare(&c.assets.mesh, &c.assets.skeleton, &[], &asset, &Tolerance::default());
        let gc = json!({
            "vertices_before": c.assets.mesh.vertices.len(), "vertices_after": asset.mesh.vertices.len(),
            "bounds_before": bounds_json(&c.assets.mesh), "bounds_after": bounds_json(&asset.mesh),
            "max_distance_to_original": max_shape_distance(&c.assets.mesh, &asset.mesh),
            "sampled_vertices": asset.mesh.vertices.len().min(4000),
        });
        (rt, gc)
    };
    let clips = clip_names(&asset);
    let asset_id = asset.asset_id.clone();
    let import_report = serde_json::to_value(&asset.report).unwrap_or(Value::Null);
    let mut override_report = Value::Null;
    if apply {
        let ImportedAsset { mesh, skeleton, .. } = asset;
        let result = match s.world.creature_mut(&id) {
            Some(c) => c.set_override(mesh, skeleton, &source),
            None => return Err(ToolError::failed(format!("creature `{id}` disappeared"))),
        };
        match result {
            Ok(r) => override_report = serde_json::to_value(&r).unwrap_or(Value::Null),
            Err(e) => {
                s.fail_validation(&source, e.errors.clone());
                return Err(ToolError::failed(format!("imported geometry rejected; the creature is unchanged: {}", e.errors.join("; ")))
                    .with(json!({"errors": e.errors, "import": import_report, "round_trip": round_trip})));
            }
        }
    }
    notes.push("imported geometry overrides the procedural surface and is not converted back into morphology parameters; asset.clear_override returns to procedural geometry".into());
    Ok(json!({
        "creature": id, "asset_id": asset_id, "import": import_report, "round_trip": round_trip,
        "geometry_change": geometry_change, "override": override_report, "clips": clips, "applied": apply, "notes": notes,
    }))
}

fn import_glb_tool(s: &mut Session, p: ImportGlb) -> ToolResult {
    let l = load_asset(s, &p.path, &p.sidecar)?;
    import_loaded(s, l, p.creature, None, p.apply.unwrap_or(true))
}

fn clear_override_tool(s: &mut Session, p: ClearOverride) -> ToolResult {
    let id = s.pick(&p.creature)?;
    if s.creature(&id)?.def.generator.is_some() {
        return Err(ToolError::invalid(
            "asset.clear_override is not available for a generated creature: it has no procedural surface to return to; its geometry comes from its generator, so change it with creature.set_param on `gen.*` parameters",
        ));
    }
    let had = s.creature(&id)?.override_source.clone();
    let timings = match s.world.creature_mut(&id) {
        Some(c) => c.rebuild_all().map_err(apply_err)?,
        None => return Err(ToolError::failed(format!("creature `{id}` disappeared"))),
    };
    let ms: BTreeMap<String, f32> = timings.into_iter().collect();
    Ok(json!({"creature": id, "had_override": had, "timings_ms": ms}))
}

fn asset_updated_tool(s: &mut Session, p: AssetUpdated) -> ToolResult {
    let saved = std::fs::metadata(resolve_existing(s, &p.path)).and_then(|m| m.modified()).ok();
    let source = p.path.clone();
    let result = load_asset(s, &p.path, &p.sidecar).and_then(|l| import_loaded(s, l, None, p.asset_id.clone(), true));
    let latency = saved.and_then(|t| t.elapsed().ok()).map(|d| d.as_secs_f32() * 1e3).unwrap_or(0.0);
    match &result {
        Ok(v) => {
            let creature = v["creature"].as_str().unwrap_or("?").to_string();
            let revision = s.world.creature(&creature).map(|c| c.revisions.head().id.clone());
            s.reload_log.push(
                &source,
                "blender",
                ReloadStatus::Applied,
                &format!("blender asset applied to `{creature}`"),
                vec![],
                latency,
                revision,
                vec!["geometry".into()],
            );
        }
        Err(e) => {
            let errors =
                e.data["errors"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_else(|| vec![e.message.clone()]);
            s.reload_log.push(&source, "blender", ReloadStatus::Rejected, &e.message, errors, latency, None, vec![]);
        }
    }
    result
}

// ---------------------------------------------------------------- blender discovery

fn version_from(path: &Path) -> Option<String> {
    let dir = path.parent()?.file_name()?.to_string_lossy().to_string();
    let start = dir.find(|c: char| c.is_ascii_digit())?;
    let v: String = dir[start..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let v = v.trim_end_matches('.').to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

fn exe_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["blender.exe"]
    } else {
        &["blender"]
    }
}

fn find_blender(explicit: Option<&str>) -> Vec<(PathBuf, Option<String>)> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if p.is_file() && !found.contains(&p) {
            found.push(p);
        }
    };
    if let Some(e) = explicit {
        add(PathBuf::from(e));
    }
    if let Some(e) = std::env::var_os("THRUM_BLENDER") {
        add(PathBuf::from(e));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for n in ["blender", "blender.exe"] {
                add(dir.join(n));
            }
        }
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        if let Ok(rd) = std::fs::read_dir(Path::new(&home).join("tools")) {
            let mut names: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("blender-")))
                .collect();
            names.sort();
            names.reverse();
            dirs.extend(names);
        }
    }
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    if let Ok(rd) = std::fs::read_dir(program_files.join("Blender Foundation")) {
        let mut names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        names.sort();
        names.reverse();
        dirs.extend(names);
    }
    for d in dirs {
        for n in exe_names() {
            add(d.join(n));
        }
    }
    if !cfg!(windows) {
        add(PathBuf::from("/usr/bin/blender"));
        add(PathBuf::from("/Applications/Blender.app/Contents/MacOS/Blender"));
    }
    found
        .into_iter()
        .map(|p| {
            let v = version_from(&p);
            (p, v)
        })
        .collect()
}

fn blender_mcp_servers() -> Vec<String> {
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) else { return Vec::new() };
    let Ok(text) = std::fs::read_to_string(Path::new(&home).join(".claude.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return Vec::new() };
    let mut names = BTreeSet::new();
    let mut scan = |obj: &Value| {
        if let Some(m) = obj.get("mcpServers").and_then(Value::as_object) {
            for k in m.keys().filter(|k| k.to_lowercase().contains("blender")) {
                names.insert(k.clone());
            }
        }
    };
    scan(&v);
    if let Some(projects) = v.get("projects").and_then(Value::as_object) {
        for p in projects.values() {
            scan(p);
        }
    }
    names.into_iter().collect()
}

fn blender_status_tool(s: &mut Session, _: NoParams) -> ToolResult {
    let exes = find_blender(None);
    let servers = blender_mcp_servers();
    let mut scripts: Vec<String> = std::fs::read_dir(s.root_dir.join("blender").join("scripts"))
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".py")).collect())
        .unwrap_or_default();
    scripts.sort();
    Ok(json!({
        "executables": exes.iter().map(|(p, v)| json!({"path": p.display().to_string(), "version": v})).collect::<Vec<_>>(),
        "preferred": exes.first().map(|(p, _)| p.display().to_string()),
        "blender_mcp": {
            "configured": !servers.is_empty(), "servers": servers,
            "setup_hint": "A Blender MCP server lets an agent drive an interactive Blender session. It is optional: blender.run_script and blender.roundtrip run Blender headless without it.",
        },
        "addon": s.root_dir.join("blender").join("thrum_addon").display().to_string(),
        "scripts": scripts,
        "note": if exes.is_empty() { BLENDER_HINT } else { "Blender was found; it is not launched by this tool." },
    }))
}

// ---------------------------------------------------------------- blender scripts

fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn arg_string(key: &str, v: &Value) -> Result<Option<String>, ToolError> {
    match v {
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Bool(true) => Ok(None),
        Value::String(x) => Ok(Some(x.clone())),
        Value::Number(n) => Ok(Some(n.to_string())),
        _ => Err(ToolError::invalid(format!("argument `{key}` must be a string, number or boolean"))),
    }
}

fn run_script_tool(s: &mut Session, p: RunScript) -> ToolResult {
    if !SCRIPTS.contains(&p.script.as_str()) {
        return Err(ToolError::invalid(format!("unknown script `{}`; allowed: {SCRIPTS:?}", p.script)));
    }
    let scripts_dir = s.root_dir.join("blender").join("scripts");
    let script = scripts_dir.join(format!("{}.py", p.script));
    let inside = match (script.canonicalize(), scripts_dir.canonicalize()) {
        (Ok(a), Ok(b)) => a.starts_with(b),
        _ => false,
    };
    if !inside {
        return Err(ToolError::failed(format!("script file {} does not exist inside the blender/scripts directory", script.display())));
    }
    let exes = find_blender(p.blender.as_deref());
    let Some((blender, _)) = exes.into_iter().next() else {
        return Err(ToolError::failed("Blender executable not found").with(json!({"blender": "not found", "hint": BLENDER_HINT})));
    };

    let mut argv: Vec<String> = Vec::new();
    for (key, value) in p.args.unwrap_or_default() {
        if key == "report" {
            continue;
        }
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(ToolError::invalid(format!("invalid argument name `{key}`")));
        }
        let flag = format!("--{key}");
        match &value {
            Value::Bool(true) => argv.push(flag),
            other => {
                let Some(text) = arg_string(&key, other)? else { continue };
                let text = match key.as_str() {
                    "glb" | "sidecar" => resolve_existing(s, &text).display().to_string(),
                    "out" => s.out_path(&text)?.display().to_string(),
                    _ => text,
                };
                argv.push(flag);
                argv.push(text);
            }
        }
    }
    let mut n = 1;
    let report_path = loop {
        let candidate = s.out_dir.join("blender").join(format!("{}_{n}.report.json", p.script));
        if !candidate.exists() {
            break candidate;
        }
        n += 1;
    };
    if let Some(dir) = report_path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| ToolError::failed(format!("cannot create {}: {e}", dir.display())))?;
    }
    argv.push("--report".into());
    argv.push(report_path.display().to_string());

    let mut child = Command::new(&blender)
        .args(["--background", "--factory-startup", "--python"])
        .arg(&script)
        .arg("--")
        .args(&argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ToolError::failed(format!("cannot launch {}: {e}", blender.display())).with(json!({"blender": blender.display().to_string()})))?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = pipe {
                let _ = r.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).to_string()
        })
    };
    let out_h = drain(child.stdout.take().map(|x| Box::new(x) as Box<dyn Read + Send>));
    let err_h = drain(child.stderr.take().map(|x| Box::new(x) as Box<dyn Read + Send>));
    let timeout = Duration::from_secs_f32(p.timeout_s.unwrap_or(300.0).clamp(1.0, 7200.0));
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {}
            Err(e) => return Err(ToolError::failed(format!("waiting for Blender failed: {e}"))),
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            timed_out = true;
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = out_h.join().unwrap_or_default();
    let stderr = err_h.join().unwrap_or_default();
    if timed_out {
        return Err(ToolError::failed(format!("Blender timed out after {} s and was killed", timeout.as_secs()))
            .with(json!({"stdout_tail": tail(&stdout, 40), "stderr_tail": tail(&stderr, 40), "report_path": report_path.display().to_string()})));
    }
    let exit_code = status.and_then(|st| st.code());
    let report: Option<Value> = std::fs::read_to_string(&report_path).ok().and_then(|t| serde_json::from_str(&t).ok());
    let ok = exit_code == Some(0) && report.as_ref().and_then(|r| r.get("ok")).and_then(Value::as_bool).unwrap_or(false);
    Ok(json!({
        "ok": ok, "exit_code": exit_code, "report": report, "report_path": report_path.display().to_string(),
        "blender": blender.display().to_string(), "stdout_tail": tail(&stdout, 40), "stderr_tail": tail(&stderr, 40),
    }))
}

fn roundtrip_tool(s: &mut Session, p: Roundtrip) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let dir = p.dir.clone().unwrap_or_else(|| "blender/roundtrip".into());
    let dir = dir.trim_end_matches(['/', '\\']).to_string();
    let mut verified: Vec<&str> = Vec::new();

    let export = s.call("asset.export_glb", json!({"creature": id, "path": format!("{dir}/{id}.glb")}))?;
    verified.push("thrum export");
    let glb = export["glb"].as_str().unwrap_or_default().to_string();
    let out = s.out_path(&format!("{dir}/{id}.blender.glb"))?.display().to_string();
    let mut args = serde_json::Map::new();
    args.insert("glb".into(), json!(glb));
    args.insert("out".into(), json!(out));
    if let Some(sc) = export["sidecar"].as_str() {
        args.insert("sidecar".into(), json!(sc));
    }
    if let Some(e) = &p.edit {
        args.insert("edit".into(), json!(e));
    }
    if let Some(a) = p.amount {
        args.insert("amount".into(), json!(a));
    }
    let run = match s.call("blender.run_script", json!({"script": "roundtrip", "args": args, "blender": p.blender})) {
        Ok(v) => v,
        Err(mut e) => {
            // A missing Blender stays a structured failure; the export stage is attached.
            let mut data = if e.data.is_object() { e.data.clone() } else { json!({}) };
            data["export"] = export;
            data["verified"] = json!(verified);
            e.data = data;
            return Err(e);
        }
    };
    let blender_ok = run["ok"].as_bool().unwrap_or(false) && Path::new(&out).is_file();
    if blender_ok {
        verified.push("blender import");
        verified.push("blender export");
    }
    let mut import = Value::Null;
    let mut import_error = Value::Null;
    if blender_ok {
        match s.call("asset.import_glb", json!({"path": out, "creature": id, "apply": p.apply.unwrap_or(false)})) {
            Ok(v) => {
                import = v;
                verified.push("thrum import");
            }
            Err(e) => import_error = json!({"message": e.message, "data": e.data}),
        }
    }
    let ok = verified.len() == 4;
    Ok(json!({"ok": ok, "creature": id, "export": export, "blender": run, "import": import, "import_error": import_error, "verified": verified, "output": out}))
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!(
            "asset.export_glb",
            "asset",
            "Export a creature as a GLB (mesh, skeleton, baked idle/walk clips, baked eye colours) plus a .thrum.json sidecar with everything glTF cannot carry.",
            ExportGlb,
            export_glb_tool
        ),
        tool!("asset.validate_glb", "asset", "Read a GLB (and its sidecar if present) and report what Thrum would import. Changes nothing.", ValidateGlb, validate_glb_tool),
        tool!(
            "asset.import_glb",
            "asset",
            "Import a GLB, compare it with the live creature and (by default) apply its geometry as an override of the procedural surface.",
            ImportGlb,
            import_glb_tool
        ),
        tool!("asset.clear_override", "asset", "Discard imported geometry and rebuild the creature's procedural surface.", ClearOverride, clear_override_tool),
        tool!(
            "blender.asset_updated",
            "asset",
            "Notification from the Blender add-on that it exported a GLB: imports and applies it, and records a reload event.",
            AssetUpdated,
            asset_updated_tool
        ),
        tool!("blender.status", "asset", "Find Blender executables, the add-on and scripts, and whether a Blender MCP server is configured. Launches nothing.", NoParams, blender_status_tool),
        tool!(
            "blender.run_script",
            "asset",
            "Run one of Thrum's headless Blender scripts (import_validate, roundtrip, render_views, export_actions) and return its JSON report.",
            RunScript,
            run_script_tool
        ),
        tool!(
            "blender.roundtrip",
            "asset",
            "Export a creature, push it through Blender (optionally editing it) and import the result back, reporting which stages succeeded.",
            Roundtrip,
            roundtrip_tool
        ),
    ]
}
