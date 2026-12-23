//! Derived-artifact synthesis: designed anatomy → mesh → rig → skin → material → textures.
//!
//! The anatomy is compiled with the creature's design (docs/design-ir.md, section 1; see
//! [`crate::design::compile`]): the default design, the document's recorded revisions applied to
//! it, the overrides resolved between them and compiled in a second pass with the requested level
//! mask. Surface bindings reach the material stage through the art map it reads; motion bindings
//! become animation parameters.
//!
//! Each stage is cached under a key made from the content of its inputs (and the revision head
//! and level mask), so regeneration is incremental by construction: a cosmetic event or a surface
//! revision re-bakes textures but reuses the mesh; a camera change touches nothing here.

use crate::cache::{CacheStats, Lru};
use crate::design::{DesignedAnatomy, Profiles};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use thrum_gen_animation::AnimParams;
use thrum_gen_core::{
    content_hash, hash_bytes, AnatomyGraph, AnimationClip, AnimationRequest, BakedTextures, ContentHash, CreatureDocument, Diagnostic, MeshData, MeshQuality,
    MeshReport, OntogenError, Pose, Result, RigData, GENERATOR_VERSION,
};
use thrum_gen_design::{CreatureDesign, DesignOverrides, LevelMask, RevisionId};

/// Geometry derived from one anatomy graph at one quality level.
pub struct Geometry {
    pub graph: AnatomyGraph,
    /// Skinned mesh.
    pub mesh: MeshData,
    pub rig: RigData,
    pub report: MeshReport,
    pub rig_diagnostics: Vec<Diagnostic>,
    pub skin_diagnostics: Vec<Diagnostic>,
    pub geometry_hash: ContentHash,
    pub rig_hash: ContentHash,
    pub graph_hash: ContentHash,
    pub mesh_ms: f32,
    pub rig_ms: f32,
}

/// Everything needed to render or export one creature state.
#[derive(Clone)]
pub struct Artifacts {
    pub geometry: Arc<Geometry>,
    pub textures: Arc<BakedTextures>,
    pub texture_key: String,
    pub geometry_key: String,
    pub anim_params: AnimParams,
    pub locomotion: String,
    pub animations: Vec<String>,
    pub timings: Timings,
    /// The resolved (revised) design this creature was realized from.
    pub design: Arc<CreatureDesign>,
    /// The design before the document's revisions.
    pub default_design: Arc<CreatureDesign>,
    /// What the revisions change, by binding.
    pub overrides: Arc<DesignOverrides>,
    /// Head of the effective revision chain (`None` without revisions).
    pub revision_head: Option<RevisionId>,
    pub levels: LevelMask,
    /// What the revisions set that no stage realizes yet (see [`crate::design::unrealized`]).
    pub unrealized: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Timings {
    pub anatomy_ms: f32,
    pub mesh_ms: f32,
    pub rig_ms: f32,
    pub texture_ms: f32,
    pub total_ms: f32,
    pub geometry_cached: bool,
    pub textures_cached: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SynthOptions {
    pub quality: MeshQuality,
    pub texture_size: u32,
    /// Form levels realized (docs/design-ir.md, section 5); `all` is the creature as it is.
    pub levels: LevelMask,
    /// Bake the textures. Off for renders that never show them (clay): the bake is by far the
    /// longest stage, and the artifacts then carry empty textures under their own key.
    pub bake: bool,
}

impl SynthOptions {
    /// Every form level.
    pub const fn new(quality: MeshQuality, texture_size: u32) -> SynthOptions {
        SynthOptions { quality, texture_size, levels: LevelMask::ALL, bake: true }
    }
    /// Skip the texture bake (see [`SynthOptions::bake`]).
    pub const fn without_textures(mut self) -> SynthOptions {
        self.bake = false;
        self
    }
    pub const fn with_levels(mut self, levels: LevelMask) -> SynthOptions {
        self.levels = levels;
        self
    }
}

impl Default for SynthOptions {
    fn default() -> Self {
        SynthOptions::new(MeshQuality::Medium, 1024)
    }
}

fn approx_mesh_bytes(m: &MeshData) -> usize {
    m.positions.len() * (12 + 12 + 16 + 8 + 2 + 4 + 8 + 16) + m.indices.len() * 4
}

pub struct Synthesizer {
    /// Art direction applied to derived artifacts; `None` uses the built-in one.
    pub art: Option<thrum_gen_core::ArtDirection>,
    /// Directories searched for `*.json` art-direction profiles, after the built-in ones
    /// (`ONTOGEN_PROFILE_DIR`, then `examples/profiles`, by default).
    pub profile_dirs: Vec<PathBuf>,
    profiles: Option<(Vec<PathBuf>, Arc<Profiles>)>,
    geometry: Lru<Geometry>,
    textures: Lru<BakedTextures>,
    clips: Lru<AnimationClip>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct SynthCacheStats {
    pub geometry: CacheStats,
    pub textures: CacheStats,
    pub clips: CacheStats,
}

impl Default for Synthesizer {
    fn default() -> Self {
        Synthesizer::new(512 << 20)
    }
}

impl Synthesizer {
    /// `budget_bytes` is split between geometry (half), textures (three eighths) and clips (one eighth).
    pub fn new(budget_bytes: usize) -> Self {
        Synthesizer {
            art: None,
            profile_dirs: crate::design::default_profile_dirs(),
            profiles: None,
            geometry: Lru::new(budget_bytes / 2),
            textures: Lru::new(budget_bytes / 8 * 3),
            clips: Lru::new(budget_bytes / 8),
        }
    }

    pub fn set_budget(&mut self, budget_bytes: usize) {
        self.geometry.set_budget(budget_bytes / 2);
        self.textures.set_budget(budget_bytes / 8 * 3);
        self.clips.set_budget(budget_bytes / 8);
    }

    pub fn stats(&self) -> SynthCacheStats {
        SynthCacheStats { geometry: self.geometry.stats(), textures: self.textures.stats(), clips: self.clips.stats() }
    }

    pub fn clear(&mut self) {
        self.geometry.clear();
        self.textures.clear();
        self.clips.clear();
        self.profiles = None;
    }

    /// The profiles of `profile_dirs` (and the built-in ones), loaded on first use and again
    /// whenever the directory list changes or the caches are cleared.
    pub fn profiles(&mut self) -> Arc<Profiles> {
        match &self.profiles {
            Some((dirs, p)) if *dirs == self.profile_dirs => p.clone(),
            _ => {
                let loaded = Arc::new(crate::design::load_profiles(&self.profile_dirs));
                self.profiles = Some((self.profile_dirs.clone(), loaded.clone()));
                loaded
            }
        }
    }

    /// Forget the loaded profiles so the next use reads the profile directories again.
    pub fn reload_profiles(&mut self) {
        self.profiles = None;
    }

    /// Compile the designed anatomy graph for a document under the built-in art direction, with
    /// the default profile directories (cheap; never cached).
    pub fn anatomy(doc: &CreatureDocument) -> Result<AnatomyGraph> {
        Self::anatomy_with(doc, crate::creature::builtin_art())
    }

    /// Compile the designed anatomy graph (revisions applied, every level) under a specific art
    /// direction, with the default profile directories.
    pub fn anatomy_with(doc: &CreatureDocument, art: &thrum_gen_core::ArtDirection) -> Result<AnatomyGraph> {
        Ok(crate::design::compile(doc, art, &crate::design::default_profiles(), LevelMask::ALL)?.graph)
    }

    /// The creature compiled with its design under this synthesizer's art direction and profiles:
    /// graph, default and revised design, overrides. No mesh is built.
    pub fn designed(&mut self, doc: &CreatureDocument, levels: LevelMask) -> Result<DesignedAnatomy> {
        doc.check_compatibility()?;
        let profiles = self.profiles();
        let art = self.art.as_ref().unwrap_or(crate::creature::builtin_art());
        crate::design::compile(doc, art, &profiles, levels)
    }

    fn geometry_for(&mut self, graph: AnatomyGraph, quality: MeshQuality, design_key: &str) -> Result<(Arc<Geometry>, String, bool)> {
        let graph_hash = content_hash(&graph)?;
        let key = format!("{GENERATOR_VERSION}|{}|{}|{design_key}", graph_hash.hex(), quality.name());
        if let Some(g) = self.geometry.get(&key) {
            return Ok((g, key, true));
        }
        let t0 = Instant::now();
        let (mut mesh, mesh_stats) = {
            let _z = thrum_gen_core::zone!("mesh");
            thrum_gen_mesh::synthesize_mesh_with_stats(&graph, quality)?
        };
        let mesh_ms = t0.elapsed().as_secs_f32() * 1000.0;
        let t1 = Instant::now();
        let rig = {
            let _z = thrum_gen_core::zone!("rig and skin");
            let rig = thrum_gen_rig::build_rig(&graph)?;
            thrum_gen_rig::skin_mesh(&mut mesh, &rig, &graph, 4)?;
            rig
        };
        let rig_ms = t1.elapsed().as_secs_f32() * 1000.0;
        let _zv = thrum_gen_core::zone!("validate mesh, rig, skin");
        let mut report = thrum_gen_mesh::validate_mesh(&mesh);
        // How the mesh was made (head cage used, or the fallback and why) belongs in the report.
        report.diagnostics.extend(mesh_stats.diagnostics.iter().cloned());
        let rig_diagnostics = thrum_gen_rig::validate_rig(&rig);
        let skin_diagnostics = thrum_gen_rig::validate_skin(&mesh, &rig);
        let bytes = approx_mesh_bytes(&mesh) + rig.bones.len() * 256;
        let geometry = Geometry {
            geometry_hash: mesh.geometry_hash(),
            rig_hash: rig.rig_hash(),
            graph_hash,
            graph,
            mesh,
            rig,
            report,
            rig_diagnostics,
            skin_diagnostics,
            mesh_ms,
            rig_ms,
        };
        Ok((self.geometry.insert(key.clone(), geometry, bytes), key, false))
    }

    /// The resolved marks of a creature: each anchor against the current anatomy; anchors on
    /// absent nodes are not drawn.
    fn marks(doc: &CreatureDocument, graph: &AnatomyGraph) -> Vec<(thrum_gen_core::FeatureAnchor, [f32; 3])> {
        let live = thrum_gen_anatomy::migrate_anchors(graph, &doc.material.marks);
        let mut marks = Vec::new();
        for anchor in live {
            if anchor.status == thrum_gen_core::AnchorStatus::Orphaned {
                continue;
            }
            if let Some(r) = thrum_gen_anatomy::resolve_anchor(graph, &anchor.node, &anchor.coord) {
                marks.push((anchor, r.position));
            }
        }
        marks
    }

    /// The material context the textures of `art` were baked with: the document's material
    /// descriptor over the anatomy graph with the design's surface overrides.
    pub fn material_context(doc: &CreatureDocument, art: &Artifacts) -> thrum_gen_material::MaterialContext {
        let graph = &art.geometry.graph;
        let surfaced = crate::design::surfaced_graph(graph, &art.overrides);
        let mgraph = surfaced.as_ref().unwrap_or(graph);
        thrum_gen_material::prepare(&doc.material, mgraph, &Self::marks(doc, graph))
    }

    /// Build (or fetch) everything derived from a creature document.
    pub fn synthesize(&mut self, doc: &CreatureDocument, opts: SynthOptions) -> Result<Artifacts> {
        doc.check_compatibility()?;
        if !(16..=4096).contains(&opts.texture_size) {
            return Err(OntogenError::new("synth.texture_size", "texture size must be between 16 and 4096"));
        }
        let _zone = thrum_gen_core::zone!("synthesize");
        let start = Instant::now();
        let designed = {
            let _z = thrum_gen_core::zone!("anatomy and design");
            self.designed(doc, opts.levels)?
        };
        let anatomy_ms = start.elapsed().as_secs_f32() * 1000.0;
        let DesignedAnatomy { graph, default, design, overrides, log, levels, profile } = designed;
        let head = crate::design::head_label(&log);
        let design_key = format!("{levels}|{head}|{}", profile.hash().short(16));
        let (geometry, geometry_key, geometry_cached) = self.geometry_for(graph, opts.quality, &design_key)?;

        let marks = Self::marks(doc, &geometry.graph);
        let surfaced = crate::design::surfaced_graph(&geometry.graph, &overrides);
        let mgraph: &AnatomyGraph = surfaced.as_ref().unwrap_or(&geometry.graph);
        let material_hash = content_hash(&doc.material)?;
        let surface_hash = content_hash(&overrides.surface)?;
        let mark_bytes: Vec<u8> = marks.iter().flat_map(|(_, p)| p.iter().flat_map(|v| v.to_le_bytes())).collect();
        let texture_key =
            format!("{geometry_key}|{}|{}|{}|{}", material_hash.hex(), hash_bytes(&mark_bytes).short(16), surface_hash.short(16), opts.texture_size);
        let texture_key = if opts.bake { texture_key } else { format!("{geometry_key}|unbaked") };
        let t2 = Instant::now();
        let (textures, textures_cached) = match self.textures.get(&texture_key) {
            Some(t) => (t, true),
            None if !opts.bake => (self.textures.insert(texture_key.clone(), BakedTextures::default(), 0), false),
            None => {
                let ctx = {
                    let _z = thrum_gen_core::zone!("material prepare");
                    thrum_gen_material::prepare(&doc.material, mgraph, &marks)
                };
                let t_prep = Instant::now();
                let _z = thrum_gen_core::zone!("texture bake");
                let (baked, bstats) = thrum_gen_material::bake_textures_stats(&ctx, &geometry.mesh, mgraph, opts.texture_size);
                if std::env::var_os("ONTOGEN_BAKE_STATS").is_some() {
                    eprintln!("bake {:?} prepare_before={:?} bake={:?}", bstats, t_prep.duration_since(t2), t_prep.elapsed());
                }
                let bytes = baked.base_color.rgba.len() + baked.metallic_roughness.rgba.len() + baked.fur.rgba.len();
                (self.textures.insert(texture_key.clone(), baked, bytes), false)
            }
        };
        let texture_ms = t2.elapsed().as_secs_f32() * 1000.0;

        let mut anim_params = thrum_gen_animation::default_params(&doc.animation.locomotion);
        for (k, v) in &doc.animation.params {
            anim_params.insert(k.clone(), v.to_f32());
        }
        // Individuals stand differently: a seed derived from the creature id (without a branch suffix).
        let base = doc.creature_id.split('~').next().unwrap_or(&doc.creature_id);
        let digest = hash_bytes(base.as_bytes());
        let stance_seed = u32::from_str_radix(digest.short(8), 16).unwrap_or(0) as f32 / u32::MAX as f32;
        anim_params.entry("stance.seed".to_string()).or_insert(stance_seed);
        // The creature's age reaches the life layer (youth livens, old age slows the face).
        anim_params.entry("state.growth".to_string()).or_insert(doc.development.growth.to_f32());
        anim_params.entry("state.elder".to_string()).or_insert(doc.development.elder.to_f32());
        // Generated creatures keep their standing height when they walk and take shorter steps
        // instead; a species or a request can still ask for a deeper crouch.
        if !doc.animation.params.contains_key("body_drop_max") {
            anim_params.insert("body_drop_max".to_string(), 0.07);
        }
        // Motion bindings of the revised design come last: a revision is the most specific say.
        for (k, v) in crate::design::motion_params(&overrides) {
            anim_params.insert(k, v);
        }
        let unrealized = crate::design::unrealized(&overrides);
        Ok(Artifacts {
            timings: Timings {
                anatomy_ms,
                mesh_ms: if geometry_cached { 0.0 } else { geometry.mesh_ms },
                rig_ms: if geometry_cached { 0.0 } else { geometry.rig_ms },
                texture_ms: if textures_cached { 0.0 } else { texture_ms },
                total_ms: start.elapsed().as_secs_f32() * 1000.0,
                geometry_cached,
                textures_cached,
            },
            geometry,
            textures,
            texture_key,
            geometry_key,
            anim_params,
            locomotion: doc.animation.locomotion.clone(),
            animations: doc.animation.animations.clone(),
            design: Arc::new(design),
            default_design: Arc::new(default),
            overrides: Arc::new(overrides),
            revision_head: log.head.clone(),
            levels,
            unrealized,
        })
    }

    /// Evaluate a pose for the creature (bind pose for `bind`).
    pub fn pose(art: &Artifacts, request: &AnimationRequest) -> Result<Pose> {
        if request.animation == "bind" && request.overrides.is_empty() && request.look_at.is_none() {
            return Ok(thrum_gen_rig::bind_pose(&art.geometry.rig));
        }
        if request.animation != "bind" && !art.animations.iter().any(|a| a == &request.animation) {
            return Err(OntogenError::new("animation.unsupported", format!("this creature's species does not support the `{}` animation", request.animation))
                .subject(request.animation.clone())
                .hint(format!("available: bind, {}", art.animations.join(", "))));
        }
        thrum_gen_animation::evaluate(&art.geometry.rig, &art.geometry.graph, &art.anim_params, request)
    }

    /// Bake (or fetch) a clip of one animation at `fps`.
    pub fn clip(&mut self, art: &Artifacts, animation: &str, fps: f32) -> Result<Arc<AnimationClip>> {
        if !art.animations.iter().any(|a| a == animation) {
            return Err(OntogenError::new("animation.unsupported", format!("animation `{animation}` is not available for this creature"))
                .subject(animation)
                .hint(format!("available: {}", art.animations.join(", "))));
        }
        let params_text: String = art.anim_params.iter().map(|(k, v)| format!("{k}={v};")).collect();
        let key = format!("{}|{animation}|{fps}|{}", art.geometry_key, hash_bytes(params_text.as_bytes()).short(16));
        if let Some(c) = self.clips.get(&key) {
            return Ok(c);
        }
        let clip = thrum_gen_animation::bake_clip(&art.geometry.rig, &art.geometry.graph, &art.anim_params, animation, fps)?;
        let bytes = clip.frames.len() * art.geometry.rig.bones.len() * 40;
        Ok(self.clips.insert(key, clip, bytes))
    }
}
