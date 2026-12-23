//! Generated creatures: a definition whose anatomy, surface, textures and rig come from the
//! generator (`thrum-gen`, bridged to Thrum's types by `thrum-gen-bridge`) instead of from
//! morphology parts. The output is the same [`CreatureAssets`] the part-based build returns,
//! plus textures and face controls.
use crate::creature::{lid_color, ApplyError, CreatureAssets};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thrum_core::blueprint::Blueprint;
use thrum_core::def::{CreatureDef, GeneratorDef, ParamInfo};
use thrum_gen::{CreatureDocument, GenSpec, Generated, Generator};
use thrum_live::{DepGraph, LiveError};
use thrum_morph::MeshStats;

/// The directory relative paths of a generated creature resolve against: the process working
/// directory, unless a world is given another root.
pub fn default_asset_root() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// What a generated creature keeps between edits, outside the serialized definition.
pub(crate) struct GenState {
    pub root: PathBuf,
    pub generator: Generator,
    pub generated: Generated,
}

/// The outcome of staging a generator edit: nothing live has changed yet.
pub(crate) struct GenStaged {
    pub generated: Generated,
    /// Present when the geometry stages re-ran; the textures are included.
    pub assets: Option<CreatureAssets>,
    /// Definition sections and generator stages that differ from the live revision.
    pub changed: Vec<&'static str>,
}

pub(crate) fn gen_err(e: impl std::fmt::Display) -> ApplyError {
    ApplyError { errors: vec![e.to_string()], issues: vec![] }
}

/// Convert a definition's generator section to a [`GenSpec`]. The field names come from the
/// serialized [`GeneratorDef`]; absent optional fields are dropped so the spec defaults apply.
/// A saved document is read from the asset root.
pub(crate) fn to_spec(def: &GeneratorDef, root: &Path) -> Result<GenSpec, ApplyError> {
    let mut value = serde_json::to_value(def).map_err(gen_err)?;
    if let Some(obj) = value.as_object_mut() {
        obj.retain(|k, v| k != "document" && !v.is_null());
    }
    let mut spec: GenSpec = serde_json::from_value(value).map_err(gen_err)?;
    if let Some(path) = &def.document {
        let full = root.join(path);
        let text = std::fs::read_to_string(&full).map_err(|e| gen_err(format!("cannot read `{}`: {e}", full.display())))?;
        let doc: CreatureDocument = serde_json::from_str(&text).map_err(|e| gen_err(format!("`{}` is not a creature document: {e}", full.display())))?;
        spec.document = Some(Box::new(doc));
    }
    Ok(spec)
}

/// Bridge a generated creature to Thrum's assets and check it can be simulated.
pub(crate) fn assets_from(generated: &Generated) -> Result<CreatureAssets, ApplyError> {
    let bridged = thrum_gen_bridge::bridge(&generated.graph, &generated.mesh, &generated.rig)
        .map_err(|e| gen_err(format!("generated anatomy cannot be bridged: {e}")))?;
    if bridged.skeleton.bones.len() > 128 {
        return Err(gen_err(format!("{} bones exceed the 128 the renderer skins", bridged.skeleton.bones.len())));
    }
    thrum_rig::check_binding(&bridged.skeleton, &bridged.mesh).map_err(|e| gen_err(format!("rig integrity: {e}")))?;
    thrum_motor::MotorRig::new(&bridged.skeleton).map_err(|e| gen_err(format!("motor rig: {e}")))?;
    let blueprint = Blueprint::default();
    let lid = lid_color(&bridged.mesh, &blueprint);
    Ok(CreatureAssets {
        blueprint,
        mesh: bridged.mesh,
        skeleton: bridged.skeleton,
        decals: Vec::new(),
        stats: MeshStats::default(),
        lid_color: lid,
        textures: Some(Arc::new(generated.textures.clone())),
        face: Some(bridged.face),
        gen_diagnostics: generated.diagnostics.clone(),
        physics: generated.physics.clone(),
        physics_cache: std::sync::OnceLock::new(),
    })
}

/// Generate a creature from its definition. Returns the cached generator state, the assets and
/// the stage timings.
pub(crate) fn create(def: &CreatureDef, root: &Path) -> Result<(GenState, CreatureAssets, BTreeMap<String, f32>), ApplyError> {
    let g = def.generator.as_ref().ok_or_else(|| gen_err("definition has no generator"))?;
    let spec = to_spec(g, root)?;
    let mut generator = Generator::new(root.to_path_buf());
    let generated = generator.generate(&spec).map_err(gen_err)?;
    let assets = assets_from(&generated)?;
    let timings = generated.timings.clone();
    Ok((GenState { root: root.to_path_buf(), generator, generated }, assets, timings))
}

/// Stage a generator-backed candidate against the live state. A material-only change keeps the
/// geometry stages; the generator reports which stages re-ran through the content hashes.
pub(crate) fn stage(state: &mut GenState, candidate: &CreatureDef, current: &CreatureDef) -> Result<GenStaged, ApplyError> {
    let g = candidate.generator.as_ref().ok_or_else(|| gen_err("definition has no generator"))?;
    let spec = to_spec(g, &state.root)?;
    let generated = state.generator.regenerate(&state.generated, &spec).map_err(gen_err)?;
    let geometry_changed = generated.hashes.geometry != state.generated.hashes.geometry;
    let material_changed = generated.hashes.material != state.generated.hashes.material;
    let assets = if geometry_changed { Some(assets_from(&generated)?) } else { None };
    let mut changed: Vec<&'static str> = Vec::new();
    for (name, differs) in [
        ("def.morphology", candidate.morphology != current.morphology),
        ("def.materials", candidate.materials != current.materials),
        ("def.personality", candidate.personality != current.personality),
        ("def.perception", candidate.perception != current.perception),
        ("def.behavior", candidate.behavior != current.behavior),
        ("def.motor", candidate.motor != current.motor),
        ("def.generator.geometry", geometry_changed),
        ("def.generator.material", material_changed),
    ] {
        if differs {
            changed.push(name);
        }
    }
    Ok(GenStaged { generated, assets, changed })
}

/// Dependency graph of a generated creature. The generator's geometry and material inputs are
/// sources; `generated_geometry` (anatomy, mesh, rig, skin and the bridged skeleton) feeds the
/// motor rig, and `textures` depends on the geometry and on the material inputs.
pub(crate) fn generated_graph() -> DepGraph {
    match build_generated_graph() {
        Ok(graph) => graph,
        Err(err) => {
            tracing::error!(error = %err, "generated creature artifact graph is inconsistent");
            DepGraph::new()
        }
    }
}

fn build_generated_graph() -> Result<DepGraph, LiveError> {
    let mut graph = DepGraph::new();
    for source in [
        "def.morphology",
        "def.materials",
        "def.personality",
        "def.perception",
        "def.behavior",
        "def.motor",
        "def.generator.geometry",
        "def.generator.material",
    ] {
        graph.source(source)?;
    }
    graph.derived("generated_geometry", &["def.generator.geometry"])?;
    graph.derived("textures", &["def.generator.material", "generated_geometry"])?;
    graph.derived("motor_rig", &["generated_geometry", "def.motor"])?;
    graph.derived("policy", &["def.behavior"])?;
    graph.derived("mind_config", &["def.personality", "def.perception"])?;
    Ok(graph)
}

/// The generator's parameters as `gen.`-prefixed entries, with bounds. The default is the value
/// the species produces without any override.
pub(crate) fn param_infos(state: &mut GenState, def: &CreatureDef) -> Result<Vec<ParamInfo>, ApplyError> {
    let g = def.generator.as_ref().ok_or_else(|| gen_err("definition has no generator"))?;
    let spec = to_spec(g, &state.root)?;
    let mut base = spec.clone();
    base.overrides.clear();
    let defaults = state.generator.params(&base).map_err(gen_err)?;
    let params = state.generator.params(&spec).map_err(gen_err)?;
    Ok(params
        .into_iter()
        .map(|p| {
            let default = defaults.iter().find(|d| d.path == p.path).map(|d| d.value).unwrap_or(p.value);
            ParamInfo {
                explicit: spec.overrides.contains_key(&p.path),
                path: format!("gen.{}", p.path),
                value: p.value as f32,
                min: p.min as f32,
                max: p.max as f32,
                default: default as f32,
                doc: p.doc,
            }
        })
        .collect())
}
