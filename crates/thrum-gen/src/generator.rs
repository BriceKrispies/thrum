//! The generation pipeline: document, anatomy, mesh, rig and skin, material, textures.
//!
//! Stage order and options follow Ontogen's `ontogen-runtime::synth::Synthesizer::synthesize`:
//! the mesh is built at the requested quality, rigged, skinned to four influences, then the
//! material is prepared over the surfaced anatomy graph and the textures are baked at the
//! requested size. Each stage is keyed by a hash of its inputs, so a change that only touches
//! materials re-runs the material and bake stages alone.

use crate::creature;
use crate::design::{self, DesignedAnatomy};
use crate::params;
use crate::physics;
use crate::spec::{ArtRef, GenError, GenSpec, SpeciesRef};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use thrum_gen_core::{
    content_hash, AnatomyGraph, AnchorStatus, ArtDirection, BakedTextures, ContentHash, CreatureDocument, DesignRecord, DevelopmentState, Diagnostic,
    FeatureAnchor, Genome, MaterialDescriptor, MeshData, MeshQuality, RigData, SpeciesDefinition,
};
use thrum_gen_design::{LoadedProfile, ModuleRegistry, ProfileSet};
use thrum_physics::{PhysicalBodyDesc, PhysicsReport};

type Result<T, E = GenError> = std::result::Result<T, E>;

/// Creator recorded in a document's provenance.
const CREATED_BY: &str = "thrum-gen";
/// The built-in art direction, relative to the asset root (the runtime's default).
const DEFAULT_ART: &str = "assets/gen/art/default.json";
/// The built-in art profile, relative to the asset root (the runtime's default `storybook`).
const DEFAULT_PROFILE: &str = "assets/gen/profiles/storybook.json";
/// Bones skinned per vertex (the runtime's influence limit).
const SKIN_INFLUENCES: usize = 4;
/// How many geometry and texture stages a generator keeps.
const CACHE_GEOMETRY: usize = 4;
const CACHE_TEXTURES: usize = 4;

/// Content hashes of the two stage inputs of a generated creature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StageHashes {
    /// Inputs of anatomy, mesh, rig and skin: species, genome, development, design, art, profile and quality.
    pub geometry: ContentHash,
    /// Inputs of material and textures: the geometry hash, the material descriptor and the texture size.
    pub material: ContentHash,
}

/// A generated creature and everything derived from it.
#[derive(Clone, Debug)]
pub struct Generated {
    pub spec: GenSpec,
    pub document: CreatureDocument,
    pub graph: AnatomyGraph,
    /// Skinned mesh.
    pub mesh: MeshData,
    pub rig: RigData,
    pub textures: BakedTextures,
    /// Validation findings from mesh, rig, skin, physics and material.
    pub diagnostics: Vec<Diagnostic>,
    /// The physical body description (docs/physics.md, section 4), built eagerly; `None` when it
    /// could not be built (then the diagnostic `physics.build` says why).
    pub physics: Option<PhysicalBodyDesc>,
    /// The body with its lazily computed checks. See [`Generated::physics_report`].
    physics_body: Option<Arc<physics::Body>>,
    /// Milliseconds per stage that ran for this call.
    pub timings: BTreeMap<String, f32>,
    pub hashes: StageHashes,
}

impl Generated {
    /// The strength and settle checks of the physical body (docs/physics.md, section 4). They are
    /// simulated on the first call, and the first call on this creature appends their
    /// `physics.strength` and `physics.settle` diagnostics to [`Generated::diagnostics`] (a failed
    /// check appends `physics.build`). Creatures sharing a body share the simulated run. `None`
    /// when there is no body.
    pub fn physics_report(&mut self) -> Option<&PhysicsReport> {
        let body = self.physics_body.as_deref()?;
        let result = body.report();
        if !self.diagnostics.iter().any(|d| d.code.starts_with("physics.")) {
            match result {
                Ok(report) => self.diagnostics.extend(report.diagnostics()),
                Err(message) => self.diagnostics.push(physics::failure(message.clone())),
            }
        }
        result.as_ref().ok()
    }
}

/// Geometry derived from one set of geometry inputs.
#[derive(Debug)]
struct GeometryStage {
    graph: AnatomyGraph,
    /// Surface overrides from the design revisions, applied to the graph's art map for materials.
    surface: BTreeMap<String, serde_json::Value>,
    mesh: MeshData,
    rig: RigData,
    diagnostics: Vec<Diagnostic>,
    physics: Option<Arc<physics::Body>>,
}

/// Textures baked from one set of material inputs.
#[derive(Debug)]
struct TextureStage {
    textures: BakedTextures,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Serialize)]
struct GeometryInputs<'a> {
    species: &'a ContentHash,
    genome: &'a Genome,
    development: &'a DevelopmentState,
    design: &'a Option<DesignRecord>,
    art: &'a ArtDirection,
    profile: Option<ContentHash>,
    quality: MeshQuality,
    generator: &'static str,
}

#[derive(Serialize)]
struct MaterialInputs<'a> {
    geometry: String,
    material: &'a MaterialDescriptor,
    texture_size: u32,
}

/// The generation facade. Holds the asset root and the caches of profiles, art and stages.
pub struct Generator {
    asset_root: PathBuf,
    builtin_art: Option<Arc<ArtDirection>>,
    modules: Option<Arc<ModuleRegistry>>,
    profiles: BTreeMap<String, LoadedProfile>,
    geometry: BTreeMap<String, Arc<GeometryStage>>,
    textures: BTreeMap<String, Arc<TextureStage>>,
}

impl Generator {
    /// A generator whose relative paths (species, art, profiles) resolve against `asset_root`.
    pub fn new(asset_root: impl Into<PathBuf>) -> Self {
        Generator {
            asset_root: asset_root.into(),
            builtin_art: None,
            modules: None,
            profiles: BTreeMap::new(),
            geometry: BTreeMap::new(),
            textures: BTreeMap::new(),
        }
    }

    /// Resolve the spec to a creature document: species load (or the saved document), genome
    /// sampling, development of the events, profile and parameter overrides.
    pub fn document(&mut self, spec: &GenSpec) -> Result<CreatureDocument, GenError> {
        let art = self.builtin_art()?;
        let mut doc = match &spec.document {
            Some(saved) => (**saved).clone(),
            None => {
                let species = self.load_species(&spec.species)?;
                creature::generate(&species, spec.seed, CREATED_BY, &art)?
            }
        };
        if !spec.events.is_empty() {
            creature::apply_events(&mut doc, spec.events.clone(), false, CREATED_BY, &art)?;
        }
        if let Some(path) = &spec.profile {
            let loaded = self.profile(path)?;
            creature::record_design(&mut doc, &loaded.id, &art)?;
        }
        params::apply_overrides(&mut doc, &spec.overrides, &art)?;
        Ok(doc)
    }

    /// Full generation of the creature the spec describes.
    pub fn generate(&mut self, spec: &GenSpec) -> Result<Generated, GenError> {
        self.build(spec, None)
    }

    /// Regenerate after a spec change, reusing every stage whose inputs did not change. A change
    /// that only affects materials runs the material and texture stages; the anatomy, mesh, rig
    /// and skin stages are reused from the generator's cache.
    pub fn regenerate(&mut self, previous: &Generated, spec: &GenSpec) -> Result<Generated, GenError> {
        self.build(spec, Some(previous))
    }

    /// Every tunable parameter of the resolved document, with its bounds.
    pub fn params(&mut self, spec: &GenSpec) -> Result<Vec<params::GenParam>, GenError> {
        let doc = self.document(spec)?;
        params::list(&doc)
    }

    fn build(&mut self, spec: &GenSpec, previous: Option<&Generated>) -> Result<Generated, GenError> {
        if !(16..=4096).contains(&spec.texture_size) {
            return Err(GenError::Invalid(format!("texture size must be between 16 and 4096, got {}", spec.texture_size)));
        }
        let mut timings = BTreeMap::new();
        let t = Instant::now();
        let doc = self.document(spec)?;
        timings.insert("document".to_string(), ms(t));

        let art = self.spec_art(spec)?;
        let profiles = self.profile_set(spec)?;
        let profile_hash = profiles.get(doc.design_profile()).map(|p| p.hash().clone());
        let geometry_hash = geometry_hash(&doc, &art, spec.quality, profile_hash)?;
        let material_hash = material_hash(&geometry_hash, &doc.material, spec.texture_size)?;
        let hashes = StageHashes { geometry: geometry_hash.clone(), material: material_hash.clone() };

        if let Some(p) = previous {
            if p.hashes == hashes {
                return Ok(Generated {
                    spec: spec.clone(),
                    document: doc,
                    graph: p.graph.clone(),
                    mesh: p.mesh.clone(),
                    rig: p.rig.clone(),
                    textures: p.textures.clone(),
                    diagnostics: p.diagnostics.clone(),
                    physics: p.physics.clone(),
                    physics_body: p.physics_body.clone(),
                    timings,
                    hashes,
                });
            }
        }

        let modules = self.modules();
        let geo_key = geometry_hash.to_string();
        let geo = match self.geometry.get(&geo_key).cloned() {
            Some(g) => g,
            None => {
                let g = Arc::new(build_geometry(&doc, &art, &profiles, &modules, spec.quality, &mut timings)?);
                insert_bounded(&mut self.geometry, geo_key, g.clone(), CACHE_GEOMETRY);
                g
            }
        };

        let mat_key = material_hash.to_string();
        let tex = match self.textures.get(&mat_key).cloned() {
            Some(t) => t,
            None => {
                let t = Arc::new(build_textures(&doc, &geo, spec.texture_size, &mut timings));
                insert_bounded(&mut self.textures, mat_key, t.clone(), CACHE_TEXTURES);
                t
            }
        };

        let mut diagnostics = geo.diagnostics.clone();
        diagnostics.extend(tex.diagnostics.iter().cloned());
        tracing::debug!(creature = %doc.creature_id, "generated creature");
        Ok(Generated {
            spec: spec.clone(),
            document: doc,
            graph: geo.graph.clone(),
            mesh: geo.mesh.clone(),
            rig: geo.rig.clone(),
            textures: tex.textures.clone(),
            diagnostics,
            physics: geo.physics.as_ref().map(|b| b.desc.clone()),
            physics_body: geo.physics.clone(),
            timings,
            hashes,
        })
    }

    fn resolve(&self, relative: &str) -> PathBuf {
        self.asset_root.join(relative)
    }

    fn builtin_art(&mut self) -> Result<Arc<ArtDirection>, GenError> {
        if let Some(art) = &self.builtin_art {
            return Ok(art.clone());
        }
        let art = Arc::new(load_art_file(&self.resolve(DEFAULT_ART))?);
        self.builtin_art = Some(art.clone());
        Ok(art)
    }

    fn spec_art(&mut self, spec: &GenSpec) -> Result<Arc<ArtDirection>, GenError> {
        match &spec.art {
            None => self.builtin_art(),
            Some(ArtRef::Path(path)) => Ok(Arc::new(load_art_file(&self.resolve(path))?)),
            Some(ArtRef::Inline(art)) => {
                check_art(art)?;
                Ok(Arc::new((**art).clone()))
            }
        }
    }

    fn modules(&mut self) -> Arc<ModuleRegistry> {
        if let Some(m) = &self.modules {
            return m.clone();
        }
        let m = Arc::new(thrum_gen_anatomy::registry());
        self.modules = Some(m.clone());
        m
    }

    fn profile(&mut self, path: &str) -> Result<LoadedProfile, GenError> {
        if let Some(p) = self.profiles.get(path) {
            return Ok(p.clone());
        }
        let text = read_text(&self.resolve(path))?;
        let loaded = design::parse_profile(&text, path)?;
        self.profiles.insert(path.to_string(), loaded.clone());
        Ok(loaded)
    }

    /// The profiles a compile may refer to: the built-in `storybook`, then the spec's profile when
    /// its id is not already taken (a built-in id cannot be shadowed).
    fn profile_set(&mut self, spec: &GenSpec) -> Result<ProfileSet, GenError> {
        let mut set = ProfileSet::default();
        set.insert(self.profile(DEFAULT_PROFILE)?);
        if let Some(path) = &spec.profile {
            let loaded = self.profile(path)?;
            if set.get(&loaded.id).is_none() {
                set.insert(loaded);
            }
        }
        Ok(set)
    }

    fn load_species(&self, species: &SpeciesRef) -> Result<SpeciesDefinition, GenError> {
        match species {
            SpeciesRef::Inline(def) => Ok((**def).clone()),
            SpeciesRef::Path(path) => {
                let text = read_text(&self.resolve(path))?;
                serde_json::from_str(&text).map_err(|e| GenError::Parse { path: path.clone(), message: e.to_string() })
            }
        }
    }
}

fn ms(t: Instant) -> f32 {
    t.elapsed().as_secs_f32() * 1000.0
}

fn read_text(path: &Path) -> Result<String, GenError> {
    std::fs::read_to_string(path).map_err(|source| GenError::Io { path: path.display().to_string(), source })
}

fn load_art_file(path: &Path) -> Result<ArtDirection, GenError> {
    let text = read_text(path)?;
    let art: ArtDirection = serde_json::from_str(&text).map_err(|e| GenError::Parse { path: path.display().to_string(), message: e.to_string() })?;
    check_art(&art)?;
    Ok(art)
}

fn check_art(art: &ArtDirection) -> Result<(), GenError> {
    let diags = thrum_gen_genetics::validate_art(art);
    thrum_gen_core::diagnostics_to_result("art.invalid", "the art direction is invalid", diags)?;
    Ok(())
}

fn geometry_hash(doc: &CreatureDocument, art: &ArtDirection, quality: MeshQuality, profile: Option<ContentHash>) -> Result<ContentHash, GenError> {
    let inputs = GeometryInputs {
        species: &doc.species.content_hash,
        genome: &doc.genome,
        development: &doc.development,
        design: &doc.design,
        art,
        profile,
        quality,
        generator: thrum_gen_core::GENERATOR_VERSION,
    };
    Ok(content_hash(&inputs)?)
}

fn material_hash(geometry: &ContentHash, material: &MaterialDescriptor, texture_size: u32) -> Result<ContentHash, GenError> {
    Ok(content_hash(&MaterialInputs { geometry: geometry.to_string(), material, texture_size })?)
}

/// Insert into a bounded cache, dropping an entry other than the one just inserted when full.
fn insert_bounded<T>(map: &mut BTreeMap<String, Arc<T>>, key: String, value: Arc<T>, cap: usize) {
    map.insert(key.clone(), value);
    while map.len() > cap {
        match map.keys().find(|k| **k != key).cloned() {
            Some(old) => {
                map.remove(&old);
            }
            None => break,
        }
    }
}

/// The anchors of the material that resolve on the anatomy graph (orphaned ones are not drawn).
fn marks(doc: &CreatureDocument, graph: &AnatomyGraph) -> Vec<(FeatureAnchor, [f32; 3])> {
    let mut out = Vec::new();
    for anchor in thrum_gen_anatomy::migrate_anchors(graph, &doc.material.marks) {
        if anchor.status == AnchorStatus::Orphaned {
            continue;
        }
        if let Some(r) = thrum_gen_anatomy::resolve_anchor(graph, &anchor.node, &anchor.coord) {
            out.push((anchor, r.position));
        }
    }
    out
}

fn build_geometry(
    doc: &CreatureDocument,
    art: &ArtDirection,
    profiles: &ProfileSet,
    modules: &ModuleRegistry,
    quality: MeshQuality,
    timings: &mut BTreeMap<String, f32>,
) -> Result<GeometryStage, GenError> {
    let t = Instant::now();
    let DesignedAnatomy { graph, overrides } = design::compile(doc, art, profiles, modules)?;
    timings.insert("anatomy".to_string(), ms(t));

    let t = Instant::now();
    let (mut mesh, mesh_stats) = thrum_gen_mesh::synthesize_mesh_with_stats(&graph, quality)?;
    timings.insert("mesh".to_string(), ms(t));

    let t = Instant::now();
    let rig = thrum_gen_rig::build_rig(&graph)?;
    timings.insert("rig".to_string(), ms(t));

    let t = Instant::now();
    thrum_gen_rig::skin_mesh(&mut mesh, &rig, &graph, SKIN_INFLUENCES)?;
    timings.insert("skin".to_string(), ms(t));

    let mut report = thrum_gen_mesh::validate_mesh(&mesh);
    report.diagnostics.extend(mesh_stats.diagnostics.iter().cloned());
    let mut diagnostics = report.diagnostics;
    diagnostics.extend(thrum_gen_rig::validate_rig(&rig));
    diagnostics.extend(thrum_gen_rig::validate_skin(&mesh, &rig));

    let t = Instant::now();
    let body = match physics::build(&graph, &mesh, &rig) {
        Ok(body) => Some(Arc::new(body)),
        Err(message) => {
            diagnostics.push(physics::failure(message));
            None
        }
    };
    timings.insert("physics".to_string(), ms(t));

    Ok(GeometryStage { graph, surface: overrides.surface, mesh, rig, diagnostics, physics: body })
}

fn build_textures(doc: &CreatureDocument, geo: &GeometryStage, texture_size: u32, timings: &mut BTreeMap<String, f32>) -> TextureStage {
    let surfaced = design::surfaced_graph(&geo.graph, &geo.surface);
    let mgraph = surfaced.as_ref().unwrap_or(&geo.graph);
    let anchors = marks(doc, &geo.graph);

    let t = Instant::now();
    let ctx = thrum_gen_material::prepare(&doc.material, mgraph, &anchors);
    timings.insert("material".to_string(), ms(t));

    let t = Instant::now();
    let (textures, _bake_stats) = thrum_gen_material::bake_textures_stats(&ctx, &geo.mesh, mgraph, texture_size);
    timings.insert("textures".to_string(), ms(t));

    let diagnostics = thrum_gen_material::surface_findings(&ctx, &geo.mesh, &textures).iter().map(design::finding_diagnostic).collect();
    TextureStage { textures, diagnostics }
}
