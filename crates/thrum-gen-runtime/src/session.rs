//! A runtime session: species lookup, in-memory creatures, the artifact
//! caches, the lazily created renderer, live (hot-reloadable) bindings and
//! view state. The CLI creates one per invocation; `ontogen serve` and the
//! studio keep one for their lifetime.

use crate::creature;
use crate::reload::LiveSet;
use crate::synth::{Artifacts, SynthOptions, Synthesizer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use thrum_gen_core::{AnimationRequest, ArtDirection, ContentHash, CreatureDocument, OntogenError, Result, SpeciesDefinition, TextureImage};
use thrum_gen_render::{
    Background, CameraSpec, CreatureGpuInput, CreatureHandle, LightingPreset, Overlays, RenderPassKind, Renderer, SceneCreature, SceneRequest,
};

/// Most automatic snapshots a session keeps; the least recently used are evicted beyond this.
pub const MAX_AUTO_SNAPSHOTS: usize = 512;

/// Most articulations a session keeps.
pub const MAX_ARTICULATIONS: usize = 16;

/// Most deformers (resolved deform specs bound to a geometry, with their fits) a session keeps.
pub const MAX_DEFORMERS: usize = 4;

/// Most compiled performances a session keeps.
pub const MAX_COMPILED: usize = 6;

/// A performance compiled against a body, shared by the session's cache and the command using it.
pub type SharedCompiled = Arc<thrum_gen_perform::CompiledPerformance>;

/// A deformer shared by the session's cache and the command using it.
pub type SharedDeformer = Arc<std::sync::Mutex<thrum_gen_deform::Deformer>>;

/// How a creature held in session memory came to be there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HandleKind {
    /// An immutable snapshot named `mem:<creature id>@<state hash prefix>`; evicted least recently used first.
    Auto,
    /// Stored under a name the caller chose with `out: "mem:<name>"`; replaced only by the caller, never evicted.
    Named,
    /// A hot-reloading creature, `live:<name>`; never evicted.
    Live,
}

struct Held {
    doc: CreatureDocument,
    kind: HandleKind,
    last_used: AtomicU64,
}

/// One creature held in session memory.
#[derive(Clone, Debug, Serialize)]
pub struct HandleInfo {
    pub handle: String,
    pub creature_id: String,
    pub tick: u64,
    pub state_hash: thrum_gen_core::ContentHash,
    pub kind: HandleKind,
}

/// The automatic handle of a creature state: `mem:<creature id>@<first 10 hex digits of the state hash>`.
pub fn snapshot_handle(doc: &CreatureDocument) -> String {
    let hash = doc.hashes.state.as_str();
    let hex = hash.strip_prefix("sha256:").unwrap_or(hash);
    let short: String = hex.chars().take(10).collect();
    format!("mem:{}@{short}", doc.creature_id)
}

fn is_path_like(name_or_path: &str) -> bool {
    name_or_path.ends_with(".json") || name_or_path.contains('/') || name_or_path.contains('\\')
}

/// Species definitions compiled into the binary so `--species quadruped` works anywhere.
pub const BUILTIN_SPECIES: &[(&str, &str)] = &[
    ("quadruped", include_str!("../../../assets/gen/species/quadruped.json")),
    ("biped", include_str!("../../../assets/gen/species/biped.json")),
    ("hexapod", include_str!("../../../assets/gen/species/hexapod.json")),
    ("serpent", include_str!("../../../assets/gen/species/serpent.json")),
];

/// Art direction files compiled into the binary so `--art default` works anywhere.
pub const BUILTIN_ART: &[(&str, &str)] = &[("default", include_str!("../../../assets/gen/art/default.json"))];

/// Which art direction is in force, for `art.show` and for artifact metadata.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ArtInfo {
    pub id: String,
    pub name: String,
    /// `builtin:default`, or the path the art direction was read from.
    pub source: String,
    pub hash: ContentHash,
}

/// An art direction that parsed and validated, with where it came from.
#[derive(Clone, Debug)]
pub struct LoadedArt {
    pub art: ArtDirection,
    pub source: String,
}

/// Parse and validate an art direction file's content; `origin` names it in errors.
pub fn parse_art_bytes(bytes: &[u8], origin: &str) -> Result<ArtDirection> {
    let art: ArtDirection = serde_json::from_slice(bytes).map_err(|e| {
        OntogenError::new("art.parse", format!("`{origin}` is not a valid art direction: {e}"))
            .subject(origin)
            .hint("see examples/art/default.json and docs/organism.md, section 4")
    })?;
    thrum_gen_core::diagnostics_to_result("art.invalid", &format!("the art direction `{origin}` is invalid"), thrum_gen_genetics::validate_art(&art))?;
    Ok(art)
}

/// Inspection state that must survive hot reloads and supervised restarts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewState {
    /// Creature being inspected (path or `mem:` handle).
    pub creature: Option<String>,
    pub camera: CameraSpec,
    pub animation: String,
    pub animation_time: f32,
    pub playing: bool,
    /// Timeline selection: the developmental tick being viewed (`None` = latest).
    pub timeline_tick: Option<u64>,
    /// Selected anatomical node or bone id.
    pub selection: Option<String>,
    pub pass: RenderPassKind,
    pub lighting: LightingPreset,
    pub overlays: Overlays,
    /// Second creature for side-by-side comparison.
    pub compare_with: Option<String>,
    pub gallery_seed_start: u64,
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState {
            creature: None,
            camera: CameraSpec::default(),
            animation: "idle".into(),
            animation_time: 0.0,
            playing: true,
            timeline_tick: None,
            selection: None,
            pass: RenderPassKind::Beauty,
            lighting: LightingPreset::default(),
            overlays: Overlays::default(),
            compare_with: None,
            gallery_seed_start: 1,
        }
    }
}

struct Upload {
    handle: CreatureHandle,
    last_used: u64,
}

/// One creature placed in a scene.
pub struct SceneItem<'a> {
    pub doc: &'a CreatureDocument,
    pub animation: AnimationRequest,
    /// Model-space translation (used for side-by-side layouts).
    pub offset: [f32; 3],
    pub highlight_bone: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderOptions {
    pub camera: CameraSpec,
    pub width: u32,
    pub height: u32,
    pub pass: RenderPassKind,
    pub lighting: LightingPreset,
    pub background: Background,
    pub overlays: Overlays,
    pub quality: thrum_gen_core::MeshQuality,
    pub texture_size: u32,
    /// Draw the creature as plain grey clay (no markings, matte, flat normals) to judge its form.
    pub clay: bool,
    /// Grow render-time shell fur from the fur map (beauty and silhouette passes; never on clay).
    pub fur: bool,
    /// Form levels to realize (docs/design-ir.md, section 5): `primary`, `primary+secondary` or
    /// `all`. Passed to synthesis as `SynthOptions::levels`.
    pub levels: thrum_gen_design::LevelMask,
    /// Blend shape weights set on top of the pose's own (`jaw_close`, `jaw_open`, `smile`, ...).
    pub morphs: BTreeMap<String, f32>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            camera: CameraSpec::default(),
            width: 1024,
            height: 1024,
            pass: RenderPassKind::Beauty,
            lighting: LightingPreset::default(),
            background: Background::default(),
            overlays: Overlays::default(),
            quality: thrum_gen_core::MeshQuality::Medium,
            texture_size: 1024,
            clay: false,
            fur: true,
            levels: thrum_gen_design::LevelMask::ALL,
            morphs: BTreeMap::new(),
        }
    }
}

/// What a render produced besides pixels.
#[derive(Clone, Debug, Serialize)]
pub struct RenderInfo {
    pub width: u32,
    pub height: u32,
    pub creatures: Vec<RenderedCreature>,
    pub render_ms: f32,
    pub readback_ms: f32,
    pub draw_calls: u32,
    pub triangles: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct RenderedCreature {
    pub creature_id: String,
    pub state_hash: thrum_gen_core::ContentHash,
    pub tick: u64,
    pub animation: String,
    pub time: f32,
    pub vertices: usize,
    pub triangles: usize,
    pub bones: usize,
    pub joint_limit_clamps: u32,
    pub synthesis: crate::synth::Timings,
}

pub struct Session {
    /// Recorded as the `source.origin` of events and in provenance.
    pub origin: String,
    pub synth: Synthesizer,
    renderer: Option<Renderer>,
    uploads: BTreeMap<String, Upload>,
    upload_clock: u64,
    /// Articulations by geometry key (see [`Session::articulation`]).
    articulations: BTreeMap<String, Arc<thrum_gen_rig::Articulation>>,
    /// Deformers by (geometry key, spec hash), oldest first (see [`Session::deformer`]).
    deformers: Vec<(String, SharedDeformer)>,
    /// Compiled performances by (geometry key, resolved performance hash, selection), oldest first.
    compiled: Vec<(String, SharedCompiled)>,
    /// Sample sets by (compile key, range, step), oldest first (see [`Session::samples_get`]).
    samples: Vec<(String, Arc<thrum_gen_observe::SampleSet>)>,
    /// Directories searched for `<name>.json` species definitions, in order.
    pub species_dirs: Vec<PathBuf>,
    memory: BTreeMap<String, Held>,
    memory_clock: AtomicU64,
    pub view: ViewState,
    pub live: LiveSet,
    /// Directory shaders are hot-reloaded from, when set.
    pub shader_dir: Option<PathBuf>,
    /// Directories searched for `<name>.json` art directions, in order.
    pub art_dirs: Vec<PathBuf>,
    /// Where the art direction in `synth.art` was read from; `None` for the built-in one.
    art_source: Option<String>,
    /// Texture size baked for evaluation renders and quality control (`eval.*`, `qc`).
    pub eval_texture_size: u32,
}

impl Session {
    pub fn new(origin: &str) -> Session {
        let mut species_dirs = Vec::new();
        if let Ok(dir) = std::env::var("ONTOGEN_SPECIES_DIR") {
            species_dirs.push(PathBuf::from(dir));
        }
        species_dirs.push(PathBuf::from("assets/gen/species"));
        let mut art_dirs = Vec::new();
        if let Ok(dir) = std::env::var("ONTOGEN_ART_DIR") {
            art_dirs.push(PathBuf::from(dir));
        }
        art_dirs.push(PathBuf::from("assets/gen/art"));
        Session {
            origin: origin.to_string(),
            synth: Synthesizer::default(),
            renderer: None,
            uploads: BTreeMap::new(),
            upload_clock: 0,
            articulations: BTreeMap::new(),
            deformers: Vec::new(),
            compiled: Vec::new(),
            samples: Vec::new(),
            species_dirs,
            memory: BTreeMap::new(),
            memory_clock: AtomicU64::new(0),
            view: ViewState::default(),
            live: LiveSet::default(),
            shader_dir: None,
            art_dirs,
            art_source: None,
            eval_texture_size: 256,
        }
    }

    pub fn created_by(&self) -> String {
        format!("ontogen-{} {}", self.origin, creature::BUILD)
    }

    // ------------------------------------------------------------- species

    /// Names of every species that can be referred to by name.
    pub fn species_names(&self) -> Vec<String> {
        let mut names: Vec<String> = BUILTIN_SPECIES.iter().map(|(n, _)| n.to_string()).collect();
        for dir in &self.species_dirs {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("json") {
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            names.push(stem.to_string());
                        }
                    }
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// Resolve a species. Anything ending in `.json` or containing a path separator is a file path.
    /// A bare name that matches a built-in species is always the built-in, whatever the working
    /// directory holds; any other bare name is looked up as `<name>.json` in `species_dirs`.
    pub fn load_species(&self, name_or_path: &str) -> Result<(SpeciesDefinition, String)> {
        if is_path_like(name_or_path) {
            let path = Path::new(name_or_path);
            return Ok((load_species_file(path)?, path.display().to_string()));
        }
        if let Some((_, text)) = BUILTIN_SPECIES.iter().find(|(n, _)| *n == name_or_path) {
            let species: SpeciesDefinition =
                serde_json::from_str(text).map_err(|e| OntogenError::new("species.parse", format!("built-in species `{name_or_path}`: {e}")))?;
            return Ok((species, format!("builtin:{name_or_path}")));
        }
        for dir in &self.species_dirs {
            let path = dir.join(format!("{name_or_path}.json"));
            if path.is_file() {
                return Ok((load_species_file(&path)?, path.display().to_string()));
            }
        }
        Err(OntogenError::new("species.not_found", format!("no species named or located at `{name_or_path}`"))
            .subject(name_or_path)
            .hint(format!("known species: {}; or pass a path to a species .json file", self.species_names().join(", "))))
    }

    // ------------------------------------------------------------------ art

    /// Names of every art direction that can be referred to by name.
    pub fn art_names(&self) -> Vec<String> {
        let mut names: Vec<String> = BUILTIN_ART.iter().map(|(n, _)| n.to_string()).collect();
        for dir in &self.art_dirs {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("json") {
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            names.push(stem.to_string());
                        }
                    }
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// Resolve an art direction. Anything ending in `.json` or containing a path separator is a
    /// file; `default` is the built-in one; any other bare name is `<name>.json` in `art_dirs`.
    pub fn load_art(&self, name_or_path: &str) -> Result<LoadedArt> {
        if is_path_like(name_or_path) {
            let path = Path::new(name_or_path);
            return Ok(LoadedArt { art: load_art_file(path)?, source: path.display().to_string() });
        }
        if let Some((_, text)) = BUILTIN_ART.iter().find(|(n, _)| *n == name_or_path) {
            return Ok(LoadedArt { art: parse_art_bytes(text.as_bytes(), &format!("builtin:{name_or_path}"))?, source: format!("builtin:{name_or_path}") });
        }
        for dir in &self.art_dirs {
            let path = dir.join(format!("{name_or_path}.json"));
            if path.is_file() {
                return Ok(LoadedArt { art: load_art_file(&path)?, source: path.display().to_string() });
            }
        }
        Err(OntogenError::new("art.not_found", format!("no art direction named or located at `{name_or_path}`"))
            .subject(name_or_path)
            .hint(format!("known art directions: {}; or pass a path to an art .json file", self.art_names().join(", "))))
    }

    /// Make an art direction the one every later synthesis uses. Canonical state is untouched.
    pub fn set_art(&mut self, loaded: LoadedArt) {
        self.synth.art = Some(loaded.art);
        self.art_source = Some(loaded.source);
    }

    /// The art direction in force: the one set with `set_art`, else the built-in one.
    pub fn active_art(&self) -> &ArtDirection {
        self.synth.art.as_ref().unwrap_or_else(|| creature::builtin_art())
    }

    pub fn art_info(&self) -> ArtInfo {
        let art = self.active_art();
        ArtInfo {
            id: art.id.clone(),
            name: art.name.clone(),
            source: self.art_source.clone().filter(|_| self.synth.art.is_some()).unwrap_or_else(|| "builtin:default".to_string()),
            hash: thrum_gen_core::content_hash(art).unwrap_or_default(),
        }
    }

    /// Run `f` with `art` as the session's art direction (`None`: the built-in one), restoring the
    /// previous one afterwards whatever `f` returns.
    pub fn with_art<T>(&mut self, art: Option<ArtDirection>, f: impl FnOnce(&mut Session) -> Result<T>) -> Result<T> {
        let previous = std::mem::replace(&mut self.synth.art, art);
        let out = f(self);
        self.synth.art = previous;
        out
    }

    /// Geometry and rig hashes of a creature at medium quality under the built-in art direction.
    /// These are the hashes a creature document records: a document never depends on a session's styling.
    pub fn canonical_geometry(&mut self, doc: &CreatureDocument) -> Result<(ContentHash, ContentHash)> {
        self.with_art(None, |s| {
            let art = s.synth.synthesize(doc, SynthOptions::new(thrum_gen_core::MeshQuality::Medium, 16))?;
            Ok((art.geometry.geometry_hash.clone(), art.geometry.rig_hash.clone()))
        })
    }

    // ----------------------------------------------------------- creatures

    fn tick_clock(&self) -> u64 {
        self.memory_clock.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn insert_held(&mut self, handle: String, doc: CreatureDocument, kind: HandleKind) {
        let stamp = self.tick_clock();
        self.memory.insert(handle, Held { doc, kind, last_used: AtomicU64::new(stamp) });
    }

    /// Keep a creature state in memory as an immutable snapshot and return its handle,
    /// `mem:<creature id>@<state hash prefix>`. A later state never replaces an earlier one.
    /// At most [`MAX_AUTO_SNAPSHOTS`] automatic snapshots are kept; the least recently used go first.
    pub fn remember(&mut self, doc: CreatureDocument) -> String {
        let handle = snapshot_handle(&doc);
        let kind = match self.memory.get(&handle) {
            Some(held) if held.kind != HandleKind::Auto => held.kind,
            _ => HandleKind::Auto,
        };
        self.insert_held(handle.clone(), doc, kind);
        while self.memory.values().filter(|h| h.kind == HandleKind::Auto).count() > MAX_AUTO_SNAPSHOTS {
            let victim = self
                .memory
                .iter()
                .filter(|(k, h)| h.kind == HandleKind::Auto && **k != handle)
                .min_by_key(|(_, h)| h.last_used.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone());
            match victim {
                Some(k) => {
                    self.memory.remove(&k);
                }
                None => break,
            }
        }
        handle
    }

    /// Store a creature under an explicit in-memory handle (`mem:` or `live:`), replacing what was there.
    pub fn put_memory(&mut self, handle: &str, doc: CreatureDocument) {
        let kind = if handle.starts_with("live:") { HandleKind::Live } else { HandleKind::Named };
        self.insert_held(handle.to_string(), doc, kind);
    }

    pub fn memory_handles(&self) -> Vec<String> {
        self.memory.keys().cloned().collect()
    }

    /// Every creature held in memory, ordered by handle.
    pub fn memory_info(&self) -> Vec<HandleInfo> {
        self.memory
            .iter()
            .map(|(handle, held)| HandleInfo {
                handle: handle.clone(),
                creature_id: held.doc.creature_id.clone(),
                tick: held.doc.development.tick,
                state_hash: held.doc.hashes.state.clone(),
                kind: held.kind,
            })
            .collect()
    }

    pub(crate) fn remove_memory(&mut self, handle: &str) -> bool {
        self.memory.remove(handle).is_some()
    }

    /// Release a creature held in memory. A handle that a live binding keeps current is refused.
    pub fn drop_handle(&mut self, handle: &str) -> Result<HandleInfo> {
        if self.live.handles().iter().any(|h| h == handle) {
            return Err(OntogenError::new("session.live_bound", format!("`{handle}` is kept current by a live binding"))
                .subject(handle)
                .hint("close the binding with `live.close` instead"));
        }
        let info = self.memory_info().into_iter().find(|i| i.handle == handle).ok_or_else(|| {
            OntogenError::new("creature.unknown_handle", format!("no creature is held in memory as `{handle}`"))
                .subject(handle)
                .hint(format!("handles in this session: {}", self.memory_handles().join(", ")))
        })?;
        self.memory.remove(handle);
        Ok(info)
    }

    /// Load a creature from a `mem:` handle or a standalone creature file.
    pub fn load_creature(&self, reference: &str) -> Result<CreatureDocument> {
        if reference.starts_with("mem:") || reference.starts_with("live:") {
            return match self.memory.get(reference) {
                Some(held) => {
                    held.last_used.store(self.tick_clock(), Ordering::Relaxed);
                    Ok(held.doc.clone())
                }
                None => Err(OntogenError::new("creature.unknown_handle", format!("no creature is held in memory as `{reference}`"))
                    .subject(reference)
                    .hint(format!("handles in this session: {}", self.memory_handles().join(", ")))),
            };
        }
        load_creature_file(Path::new(reference))
    }

    /// Store a creature. `out` as `mem:<name>` or `live:<name>` stores it under exactly that
    /// handle. `out` as a file path writes the file first and only then keeps an automatic
    /// snapshot in memory, so a failed write changes nothing. Without `out` an automatic
    /// snapshot is kept. Returns the handle and, when `out` was given, `out` itself.
    pub fn store_creature(&mut self, doc: &CreatureDocument, out: Option<&str>) -> Result<(String, Option<String>)> {
        match out {
            Some(handle) if handle.starts_with("mem:") || handle.starts_with("live:") => {
                let name = handle.split_once(':').map(|(_, n)| n).unwrap_or_default();
                if name.is_empty() {
                    return Err(OntogenError::new("session.invalid_handle", format!("`{handle}` has no name after the prefix"))
                        .subject(handle)
                        .hint("use `mem:<name>` or `live:<name>`"));
                }
                self.put_memory(handle, doc.clone());
                Ok((handle.to_string(), Some(handle.to_string())))
            }
            Some(path) => {
                save_creature_file(doc, Path::new(path))?;
                Ok((self.remember(doc.clone()), Some(path.to_string())))
            }
            None => Ok((self.remember(doc.clone()), None)),
        }
    }

    /// The articulation of a creature's geometry, derived once per geometry key. At most
    /// [`MAX_ARTICULATIONS`] are kept; beyond that the entry with the smallest key is dropped.
    pub fn articulation(&mut self, art: &Artifacts) -> Result<Arc<thrum_gen_rig::Articulation>> {
        if let Some(a) = self.articulations.get(&art.geometry_key) {
            return Ok(a.clone());
        }
        let g = &art.geometry;
        let articulation = Arc::new(thrum_gen_rig::articulate(&g.graph, &g.rig, Some(&g.mesh))?);
        if self.articulations.len() >= MAX_ARTICULATIONS {
            if let Some(first) = self.articulations.keys().next().cloned() {
                self.articulations.remove(&first);
            }
        }
        self.articulations.insert(art.geometry_key.clone(), articulation.clone());
        Ok(articulation)
    }

    /// The deformer of a creature's geometry under `spec`, built once per (geometry key, spec hash)
    /// and kept with its fit; at most [`MAX_DEFORMERS`] are kept, the oldest dropped first.
    pub fn deformer(&mut self, art: &Artifacts, articulation: &thrum_gen_rig::Articulation, spec: &thrum_gen_deform::DeformSpec) -> Result<SharedDeformer> {
        let key = format!("{}|{}", art.geometry_key, thrum_gen_deform::spec_hash(spec)?);
        if let Some(i) = self.deformers.iter().position(|(k, _)| *k == key) {
            let entry = self.deformers.remove(i);
            let shared = entry.1.clone();
            self.deformers.push(entry);
            return Ok(shared);
        }
        let g = &art.geometry;
        let deformer = thrum_gen_deform::Deformer::new(&g.mesh, &g.rig, articulation, spec)?;
        let shared: SharedDeformer = Arc::new(std::sync::Mutex::new(deformer));
        if self.deformers.len() >= MAX_DEFORMERS {
            self.deformers.remove(0);
        }
        self.deformers.push((key, shared.clone()));
        Ok(shared)
    }

    /// A compiled performance kept under `key`, marking it as the most recently used.
    pub fn compiled_get(&mut self, key: &str) -> Option<SharedCompiled> {
        let i = self.compiled.iter().position(|(k, _)| k == key)?;
        let entry = self.compiled.remove(i);
        let shared = entry.1.clone();
        self.compiled.push(entry);
        Some(shared)
    }

    /// Keep a compiled performance under `key`; at most [`MAX_COMPILED`] are kept, the oldest dropped first.
    pub fn compiled_put(&mut self, key: String, compiled: SharedCompiled) {
        self.compiled.retain(|(k, _)| *k != key);
        if self.compiled.len() >= MAX_COMPILED {
            self.compiled.remove(0);
        }
        self.compiled.push((key, compiled));
    }

    /// A sample set kept under `key` (compile key, range and step).
    pub fn samples_get(&mut self, key: &str) -> Option<Arc<thrum_gen_observe::SampleSet>> {
        let i = self.samples.iter().position(|(k, _)| k == key)?;
        let entry = self.samples.remove(i);
        let shared = entry.1.clone();
        self.samples.push(entry);
        Some(shared)
    }

    /// Keep a sample set under `key`; at most four are kept, the oldest dropped first.
    pub fn samples_put(&mut self, key: String, set: Arc<thrum_gen_observe::SampleSet>) {
        self.samples.retain(|(k, _)| *k != key);
        if self.samples.len() >= 4 {
            self.samples.remove(0);
        }
        self.samples.push((key, set));
    }

    // ------------------------------------------------------------ renderer

    /// The Vulkan renderer, created on first use. Canonical work never calls this.
    pub fn renderer(&mut self) -> Result<&mut Renderer> {
        if self.renderer.is_none() {
            let mut r = Renderer::new_headless()?;
            if let Some(dir) = self.shader_dir.clone() {
                // An invalid shader directory leaves the built-in shaders active; the next `live.poll` reports it.
                if let Err(e) = r.reload_shaders(&dir) {
                    self.note_shader_rejection(&dir, e);
                }
            }
            self.renderer = Some(r);
        }
        self.renderer.as_mut().ok_or_else(|| OntogenError::new("gpu.unavailable", "renderer could not be created"))
    }

    /// Install a renderer that shares the studio's device.
    pub fn set_renderer(&mut self, renderer: Renderer) {
        self.renderer = Some(renderer);
        self.uploads.clear();
    }

    pub fn has_renderer(&self) -> bool {
        self.renderer.is_some()
    }

    pub fn renderer_mut(&mut self) -> Option<&mut Renderer> {
        self.renderer.as_mut()
    }

    /// Upload (or reuse) the GPU copy of a creature's artifacts. Keyed by content, so a
    /// camera or animation change never re-uploads geometry.
    pub fn gpu_handle(&mut self, art: &Artifacts, clay: bool) -> Result<CreatureHandle> {
        self.gpu_handle_for(art, clay, None)
    }

    /// As [`Session::gpu_handle`], for the mesh and rig of a deformer: `deform` is its cache key
    /// (the spec hash) with the mesh and rig to upload in place of the artifacts' own.
    pub fn gpu_handle_for(
        &mut self,
        art: &Artifacts,
        clay: bool,
        deform: Option<(&str, &thrum_gen_core::MeshData, &thrum_gen_core::RigData)>,
    ) -> Result<CreatureHandle> {
        const MAX_UPLOADS: usize = 24;
        self.upload_clock += 1;
        let clock = self.upload_clock;
        let mut upload_key = if clay { format!("{}|clay", art.geometry_key) } else { art.texture_key.clone() };
        if let Some((key, _, _)) = deform {
            upload_key = format!("{upload_key}|deform:{key}");
        }
        if let Some(u) = self.uploads.get_mut(&upload_key) {
            u.last_used = clock;
            return Ok(u.handle);
        }
        if self.uploads.len() >= MAX_UPLOADS {
            let oldest = self.uploads.iter().min_by_key(|(_, u)| u.last_used).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                if let Some(u) = self.uploads.remove(&k) {
                    if let Some(r) = self.renderer.as_mut() {
                        r.remove_creature(u.handle);
                    }
                }
            }
        }
        let clay_textures = clay.then(|| {
            let flat = |px: [u8; 4]| TextureImage { width: 4, height: 4, rgba: px.repeat(16) };
            thrum_gen_core::BakedTextures {
                base_color: flat([168, 168, 168, 255]),
                metallic_roughness: flat([255, 235, 0, 255]),
                normal: flat([128, 128, 255, 255]),
                // Clay is the bare form: no fur.
                ..thrum_gen_core::BakedTextures::default()
            }
        });
        let textures = clay_textures.as_ref().unwrap_or(&art.textures);
        let renderer = self.renderer()?;
        let (mesh, rig) = match deform {
            Some((_, mesh, rig)) => (mesh, rig),
            None => (&art.geometry.mesh, &art.geometry.rig),
        };
        let handle = renderer.upload_creature(&CreatureGpuInput { mesh, textures, rig })?;
        self.uploads.insert(upload_key, Upload { handle, last_used: clock });
        Ok(handle)
    }

    /// Upload (or reuse) a static mesh with its own textures and rig under `key` (terrain and other
    /// scenery). Shares the creature uploads' cache and eviction.
    pub fn gpu_handle_static(
        &mut self,
        key: &str,
        mesh: &thrum_gen_core::MeshData,
        textures: &thrum_gen_core::BakedTextures,
        rig: &thrum_gen_core::RigData,
    ) -> Result<CreatureHandle> {
        const MAX_UPLOADS: usize = 24;
        self.upload_clock += 1;
        let clock = self.upload_clock;
        let upload_key = format!("static|{key}");
        if let Some(u) = self.uploads.get_mut(&upload_key) {
            u.last_used = clock;
            return Ok(u.handle);
        }
        if self.uploads.len() >= MAX_UPLOADS {
            let oldest = self.uploads.iter().min_by_key(|(_, u)| u.last_used).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                if let Some(u) = self.uploads.remove(&k) {
                    if let Some(r) = self.renderer.as_mut() {
                        r.remove_creature(u.handle);
                    }
                }
            }
        }
        let handle = self.renderer()?.upload_creature(&CreatureGpuInput { mesh, textures, rig })?;
        self.uploads.insert(upload_key, Upload { handle, last_used: clock });
        Ok(handle)
    }

    /// Build the scene request for a set of creatures without rendering it.
    pub fn build_scene(&mut self, items: &[SceneItem], opts: &RenderOptions) -> Result<(SceneRequest, Vec<RenderedCreature>)> {
        if items.is_empty() {
            return Err(OntogenError::new("render.empty_scene", "a render needs at least one creature"));
        }
        let synth_opts = SynthOptions::new(opts.quality, opts.texture_size).with_levels(opts.levels);
        // Clay is drawn with flat textures, so nothing baked would be seen.
        let synth_opts = if opts.clay { synth_opts.without_textures() } else { synth_opts };
        let mut creatures = Vec::new();
        let mut info = Vec::new();
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut style = None;
        for item in items {
            let art = self.synth.synthesize(item.doc, synth_opts)?;
            // The first creature's art direction styles the frame (ramp, outline).
            if style.is_none() {
                style = Some(thrum_gen_render::style_from_art(&art.geometry.graph.art));
            }
            let handle = self.gpu_handle(&art, opts.clay)?;
            let mut pose = Synthesizer::pose(&art, &item.animation)?;
            for (name, w) in &opts.morphs {
                pose.morphs.insert(name.clone(), *w);
            }
            let clamps = thrum_gen_rig::clamp_pose(&art.geometry.rig, &mut pose);
            let skin = thrum_gen_rig::skin_matrices(&art.geometry.rig, &pose);
            let world = thrum_gen_rig::world_matrices(&art.geometry.rig, &pose);
            let contacts =
                if opts.overlays.contacts { crate::diagnostics::posed_contact_points(&art.geometry.graph, &art.geometry.rig, &skin) } else { Vec::new() };
            let (bmin, bmax) = (art.geometry.graph.bounds_min, art.geometry.graph.bounds_max);
            for a in 0..3 {
                lo[a] = lo[a].min(bmin[a] + item.offset[a]);
                hi[a] = hi[a].max(bmax[a] + item.offset[a]);
            }
            lo[1] = lo[1].min(0.0);
            let mut model = [0.0f32; 16];
            model[0] = 1.0;
            model[5] = 1.0;
            model[10] = 1.0;
            model[15] = 1.0;
            model[12] = item.offset[0];
            model[13] = item.offset[1];
            model[14] = item.offset[2];
            let highlight_bone = match &item.highlight_bone {
                Some(id) => Some(
                    art.geometry
                        .rig
                        .bone_index(id)
                        .map(|i| i as u32)
                        .ok_or_else(|| OntogenError::new("render.unknown_bone", format!("no bone `{id}` in this creature's rig")).subject(id.clone()))?,
                ),
                None => None,
            };
            let mut sc = SceneCreature::new(handle);
            sc.skin_matrices = skin;
            sc.morphs = pose.morphs.clone();
            sc.bone_world_matrices = world;
            sc.model = model;
            sc.highlight_bone = highlight_bone;
            if opts.pass == RenderPassKind::Masses {
                let (volumes, points) = crate::diagnostics::debug_volumes(&art.geometry.graph);
                sc.debug_volumes = volumes;
                sc.debug_points = points;
            }
            sc.contact_points = contacts;
            creatures.push(sc);
            info.push(RenderedCreature {
                creature_id: item.doc.creature_id.clone(),
                state_hash: item.doc.hashes.state.clone(),
                tick: item.doc.development.tick,
                animation: item.animation.animation.clone(),
                time: item.animation.time,
                vertices: art.geometry.mesh.vertex_count(),
                triangles: art.geometry.mesh.triangle_count(),
                bones: art.geometry.rig.bones.len(),
                joint_limit_clamps: clamps,
                synthesis: art.timings,
            });
        }
        let scene = SceneRequest {
            creatures,
            camera: opts.camera,
            width: opts.width,
            height: opts.height,
            pass: opts.pass,
            lighting: opts.lighting,
            background: opts.background,
            overlays: opts.overlays,
            frame_bounds: Some((lo, hi)),
            style,
            fur: opts.fur && !opts.clay,
            heat: Default::default(),
        };
        Ok((scene, info))
    }

    /// Render creatures offscreen and read the image back.
    pub fn render(&mut self, items: &[SceneItem], opts: &RenderOptions) -> Result<(TextureImage, RenderInfo)> {
        let (scene, creatures) = self.build_scene(items, opts)?;
        let renderer = self.renderer()?;
        let image = renderer.render(&scene)?;
        let stats = renderer.stats();
        Ok((
            image,
            RenderInfo {
                width: opts.width,
                height: opts.height,
                creatures,
                render_ms: stats.last_render_ms,
                readback_ms: stats.last_readback_ms,
                draw_calls: stats.last_draw_calls,
                triangles: stats.last_triangles,
            },
        ))
    }
}

pub fn load_species_file(path: &Path) -> Result<SpeciesDefinition> {
    let bytes = std::fs::read(path)
        .map_err(|e| OntogenError::new("species.read", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))?;
    parse_species_bytes(&bytes, &path.display().to_string())
}

/// Parse a species definition from file content; `origin` names the file in errors.
pub fn parse_species_bytes(bytes: &[u8], origin: &str) -> Result<SpeciesDefinition> {
    serde_json::from_slice(bytes).map_err(|e| {
        OntogenError::new("species.parse", format!("`{origin}` is not a valid species definition: {e}")).subject(origin).hint("see schemas/species.schema.json")
    })
}

pub fn load_art_file(path: &Path) -> Result<ArtDirection> {
    let bytes =
        std::fs::read(path).map_err(|e| OntogenError::new("art.read", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))?;
    parse_art_bytes(&bytes, &path.display().to_string())
}

pub fn load_creature_file(path: &Path) -> Result<CreatureDocument> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| OntogenError::new("creature.read", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))?;
    let doc: CreatureDocument = serde_json::from_str(&text).map_err(|e| {
        OntogenError::new("creature.parse", format!("`{}` is not a valid creature document: {e}", path.display()))
            .subject(path.display().to_string())
            .hint("see schemas/creature.schema.json; interchange packages are read with `ontogen import`")
    })?;
    doc.check_compatibility()?;
    Ok(doc)
}

/// Write a file atomically (temporary sibling, then rename), creating parent directories.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| OntogenError::new("io.create_dir", format!("cannot create `{}`: {e}", parent.display())))?;
        }
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).map_err(|e| OntogenError::new("io.write", format!("cannot write `{}`: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        OntogenError::new("io.write", format!("cannot write `{}`: {e}", path.display()))
    })
}

pub fn save_creature_file(doc: &CreatureDocument, path: &Path) -> Result<()> {
    write_atomic(path, thrum_gen_core::pretty_json(doc)?.as_bytes())
}
