//! The session: one world, one renderer and all the state an agent or the studio
//! manipulates. Every operation, whether it arrives by JSON-RPC, the CLI or a studio
//! button, goes through [`Session::call`].
use crate::view::{sync_gpu, Overlays, SceneData};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Instant;
use thrum_core::camera::Camera;
use thrum_core::def::CreatureDef;
use thrum_live::{ReloadLog, ReloadStatus, Watcher};
use thrum_reference::ReferenceSet;
use thrum_render::{AdapterReport, Gpu, Lighting, RenderMode, Renderer};
use thrum_sim::{Recording, Sample, World};

#[derive(Clone, Debug, Serialize)]
pub struct ToolError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl ToolError {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self { code: -32602, message: msg.into(), data: Value::Null }
    }
    pub fn not_found(method: &str) -> Self {
        Self { code: -32601, message: format!("unknown tool `{method}`; call `tools.list` for the catalogue"), data: Value::Null }
    }
    pub fn failed(msg: impl Into<String>) -> Self {
        Self { code: -32000, message: msg.into(), data: Value::Null }
    }
    pub fn with(mut self, data: Value) -> Self {
        self.data = data;
        self
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

pub type ToolResult = Result<Value, ToolError>;

pub struct ToolSpec {
    /// Stable identifier, e.g. `creature.set_param`.
    pub id: &'static str,
    pub family: &'static str,
    pub summary: &'static str,
    pub schema: fn() -> Value,
    pub run: fn(&mut Session, Value) -> ToolResult,
}

pub fn schema_of<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null)
}

pub fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, ToolError> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v).map_err(|e| ToolError::invalid(format!("invalid parameters: {e}")))
}

#[macro_export]
macro_rules! tool {
    ($id:literal, $family:literal, $summary:literal, $params:ty, $f:expr) => {
        $crate::session::ToolSpec {
            id: $id,
            family: $family,
            summary: $summary,
            schema: || $crate::session::schema_of::<$params>(),
            run: |s, v| {
                let p: $params = $crate::session::parse(v)?;
                let f: fn(&mut $crate::session::Session, $params) -> $crate::session::ToolResult = $f;
                f(s, p)
            },
        }
    };
}

/// Parameters of tools that take none.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct NoParams {}

#[derive(Clone, Debug, Serialize)]
pub struct ToolCall {
    pub seq: u64,
    pub tick: u64,
    pub tool: String,
    pub params: String,
    pub ok: bool,
    pub ms: f32,
    pub summary: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ValidationFailure {
    pub seq: u64,
    pub tick: u64,
    pub source: String,
    pub errors: Vec<String>,
}

#[derive(Default)]
pub struct Perf {
    pub sim_ms: VecDeque<f32>,
    pub render_ms: VecDeque<f32>,
    pub frame_ms: VecDeque<f32>,
}

fn stats(v: &VecDeque<f32>) -> Value {
    if v.is_empty() {
        return json!({"samples": 0});
    }
    let mut s: Vec<f32> = v.iter().copied().collect();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mean = s.iter().sum::<f32>() / s.len() as f32;
    json!({"samples": s.len(), "mean_ms": mean, "median_ms": s[s.len() / 2], "p95_ms": s[(s.len() as f32 * 0.95) as usize % s.len()], "max_ms": s[s.len() - 1]})
}

impl Perf {
    pub fn push(q: &mut VecDeque<f32>, ms: f32) {
        q.push_back(ms);
        if q.len() > 600 {
            q.pop_front();
        }
    }
    pub fn report(&self) -> Value {
        json!({"simulation_tick": stats(&self.sim_ms), "render": stats(&self.render_ms), "studio_frame": stats(&self.frame_ms)})
    }
}

pub struct LoadedReference {
    pub path: PathBuf,
    pub set: ReferenceSet,
    pub images: BTreeMap<String, image::RgbaImage>,
}

/// A stored behaviour run that later runs can be compared against.
pub struct StoredRun {
    pub label: String,
    pub samples: BTreeMap<String, Vec<Sample>>,
    pub final_hash: String,
}

pub struct WatchEntry {
    pub path: PathBuf,
    pub kind: String,
}

pub struct Session {
    pub world: World,
    pub renderer: Renderer,
    pub adapter: AdapterReport,
    pub lighting: Lighting,
    pub camera: Camera,
    pub overlays: Overlays,
    pub mode: RenderMode,
    pub running: bool,
    pub uploaded: BTreeMap<String, (u64, u64)>,
    pub references: BTreeMap<String, LoadedReference>,
    pub recordings: BTreeMap<String, Recording>,
    pub runs: BTreeMap<String, StoredRun>,
    /// Open fit candidates and imported assets, kept as JSON-friendly records by the
    /// tool families that own them.
    pub fits: BTreeMap<String, crate::tools_reference::FitRecord>,
    pub reload_log: ReloadLog,
    pub tool_log: VecDeque<ToolCall>,
    pub tool_seq: u64,
    pub validation: VecDeque<ValidationFailure>,
    pub perf: Perf,
    /// Repository / asset root that relative input paths resolve against.
    pub root_dir: PathBuf,
    /// Directory relative output paths resolve against.
    pub out_dir: PathBuf,
    pub watcher: Option<Watcher>,
    pub watched: Vec<WatchEntry>,
    /// Where creature definitions were loaded from, by creature id.
    pub sources: BTreeMap<String, PathBuf>,
    /// Sink for WebSocket event streaming.
    pub events: Option<Sender<Value>>,
    pub trace_cursor: u64,
    /// Set by tools that want the host application to do something (frame a camera).
    pub started: Instant,
    /// The generator service behind the `gen` tool family; its runtime session is created on first use.
    pub generator: crate::tools_gen::GenState,
}

impl Session {
    pub fn new(gpu: &Gpu, root_dir: PathBuf, out_dir: PathBuf) -> Result<Session, ToolError> {
        let renderer = Renderer::new(&gpu.device, &gpu.queue).map_err(|e| ToolError::failed(e.to_string()))?;
        let lighting = Lighting::preset("studio").ok_or_else(|| ToolError::failed("missing studio lighting preset"))?;
        let (root_dir, out_dir) = (clean_path(root_dir), clean_path(out_dir));
        Ok(Session {
            world: World::new(),
            renderer,
            adapter: gpu.report.clone(),
            lighting,
            camera: Camera::default(),
            overlays: Overlays::default(),
            mode: RenderMode::Lit,
            running: false,
            uploaded: BTreeMap::new(),
            references: BTreeMap::new(),
            recordings: BTreeMap::new(),
            runs: BTreeMap::new(),
            fits: BTreeMap::new(),
            reload_log: ReloadLog::new(),
            tool_log: VecDeque::new(),
            tool_seq: 0,
            validation: VecDeque::new(),
            perf: Perf::default(),
            root_dir,
            out_dir,
            watcher: None,
            watched: Vec::new(),
            sources: BTreeMap::new(),
            events: None,
            trace_cursor: 0,
            started: Instant::now(),
            generator: Default::default(),
        })
    }

    /// Run a tool by id. Every call is logged in the tool history.
    pub fn call(&mut self, method: &str, params: Value) -> ToolResult {
        let t = Instant::now();
        let spec = crate::registry().iter().find(|s| s.id == method);
        let shown = {
            let s = params.to_string();
            if s.len() > 400 {
                format!("{}…", &s[..s.char_indices().take_while(|(i, _)| *i < 400).last().map(|(i, c)| i + c.len_utf8()).unwrap_or(0)])
            } else {
                s
            }
        };
        let result = match spec {
            Some(spec) => (spec.run)(self, params),
            None => Err(ToolError::not_found(method)),
        };
        let ms = t.elapsed().as_secs_f32() * 1e3;
        self.tool_seq += 1;
        let summary = match &result {
            Ok(v) => {
                let s = v.to_string();
                if s.len() > 160 {
                    format!("{}…", s.chars().take(160).collect::<String>())
                } else {
                    s
                }
            }
            Err(e) => e.message.clone(),
        };
        let call = ToolCall { seq: self.tool_seq, tick: self.world.tick, tool: method.to_string(), params: shown, ok: result.is_ok(), ms, summary };
        tracing::debug!(tool = method, ok = call.ok, ms, "tool call");
        self.emit(json!({"type": "tool", "call": &call}));
        self.tool_log.push_back(call);
        if self.tool_log.len() > 500 {
            self.tool_log.pop_front();
        }
        result
    }

    /// Send an event to WebSocket subscribers, if any.
    pub fn emit(&self, event: Value) {
        if let Some(tx) = &self.events {
            let _ = tx.send(event);
        }
    }

    pub fn fail_validation(&mut self, source: &str, errors: Vec<String>) {
        self.validation.push_back(ValidationFailure { seq: self.tool_seq, tick: self.world.tick, source: source.to_string(), errors });
        if self.validation.len() > 200 {
            self.validation.pop_front();
        }
    }

    pub fn in_path(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root_dir.join(p)
        }
    }

    pub fn out_path(&self, p: &str) -> Result<PathBuf, ToolError> {
        let p = Path::new(p);
        let full = if p.is_absolute() { p.to_path_buf() } else { self.out_dir.join(p) };
        if let Some(dir) = full.parent() {
            std::fs::create_dir_all(dir).map_err(|e| ToolError::failed(format!("cannot create {}: {e}", dir.display())))?;
        }
        Ok(full)
    }

    pub fn creature(&self, id: &str) -> Result<&thrum_sim::Creature, ToolError> {
        self.world
            .creature(id)
            .ok_or_else(|| ToolError::invalid(format!("unknown creature `{id}`; known: {:?}", self.world.creatures.iter().map(|c| &c.id).collect::<Vec<_>>())))
    }

    /// The only creature, or the named one.
    pub fn pick(&self, id: &Option<String>) -> Result<String, ToolError> {
        match id {
            Some(id) => self.creature(id).map(|c| c.id.clone()),
            None => match self.world.creatures.as_slice() {
                [c] => Ok(c.id.clone()),
                [] => Err(ToolError::invalid("no creature is loaded; call `creature.create` first")),
                _ => Err(ToolError::invalid("several creatures are loaded; pass `creature`")),
            },
        }
    }

    /// Advance the simulation one fixed tick, timing it, and stream new trace events.
    pub fn step(&mut self) {
        let t = Instant::now();
        self.world.step();
        Perf::push(&mut self.perf.sim_ms, t.elapsed().as_secs_f32() * 1e3);
        self.stream_trace();
    }

    pub fn stream_trace(&mut self) {
        if self.events.is_none() {
            self.trace_cursor = self.world.trace_dropped + self.world.trace.len() as u64;
            return;
        }
        let start = self.trace_cursor.saturating_sub(self.world.trace_dropped) as usize;
        for e in self.world.trace.iter().skip(start) {
            // Per-step motor chatter is available through `sim.trace`; the stream carries the causal story.
            if e.kind == "motor.step" || e.kind == "motor.plant" {
                continue;
            }
            self.emit(json!({"type": "trace", "event": e}));
        }
        self.trace_cursor = self.world.trace_dropped + self.world.trace.len() as u64;
    }

    /// Render the current world off-screen.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        camera: Camera,
        mode: RenderMode,
        width: u32,
        height: u32,
        overlays: &Overlays,
        only: Option<&str>,
        props: bool,
    ) -> Result<image::RgbaImage, ToolError> {
        let t = Instant::now();
        sync_gpu(&mut self.renderer, &self.world, &mut self.uploaded);
        let data = SceneData::capture(&self.world, overlays, only, props);
        let ground = mode != RenderMode::Silhouette;
        let scene = data.scene(camera, &self.lighting, mode, self.world.time(), ground);
        let img = self.renderer.render_image(&scene, width.clamp(16, 4096), height.clamp(16, 4096)).map_err(|e| ToolError::failed(e.to_string()))?;
        Perf::push(&mut self.perf.render_ms, t.elapsed().as_secs_f32() * 1e3);
        Ok(img)
    }

    /// Render arbitrary creature assets in their rest pose at the origin, alone, without
    /// touching the live world. Used to evaluate candidate definitions and to compare
    /// against reference images in a canonical pose.
    pub fn render_assets_rest(
        &mut self,
        def: &CreatureDef,
        assets: &thrum_sim::CreatureAssets,
        camera: Camera,
        mode: RenderMode,
        width: u32,
        height: u32,
    ) -> Result<image::RgbaImage, ToolError> {
        let t = Instant::now();
        let key = "__candidate__";
        let e = &def.materials.eye;
        let look = thrum_render::CreatureLook {
            sclera: thrum_core::mesh::srgb_to_linear(e.sclera),
            iris: thrum_core::mesh::srgb_to_linear(e.iris),
            pupil: thrum_core::mesh::srgb_to_linear(e.pupil),
            lid_color: assets.lid_color,
            eyes: assets.skeleton.eyes.iter().map(|e| [e.iris, e.pupil]).collect(),
            decals: assets.decals.iter().map(|d| (d.a.to_array(), d.b.to_array(), d.radius, d.color)).collect(),
            style: def.materials.style.as_deref().and_then(thrum_render::RenderMode::parse),
        };
        self.renderer.upload_creature(key, &assets.mesh, look);
        self.renderer.set_textures(key, crate::view::textures_of(assets).as_ref());
        let joints = vec![thrum_core::Mat4::IDENTITY; assets.skeleton.bones.len().max(1)];
        let eyes: Vec<thrum_core::skeleton::EyePose> =
            assets.skeleton.eyes.iter().map(|e| thrum_core::skeleton::EyePose { upper_lid: e.lid, ..Default::default() }).collect();
        let (lo, hi) = assets.mesh.bounds();
        let scene = thrum_render::Scene {
            camera,
            lighting: &self.lighting,
            mode,
            creatures: vec![thrum_render::CreatureDraw { key, joints: &joints, eyes: &eyes }],
            props: Vec::new(),
            lines: None,
            time: 0.0,
            show_ground: mode != RenderMode::Silhouette,
            reach: 1.0,
            focus: (lo + hi) * 0.5,
        };
        let img = self.renderer.render_image(&scene, width.clamp(16, 4096), height.clamp(16, 4096)).map_err(|e| ToolError::failed(e.to_string()));
        self.renderer.remove_creature(key);
        Perf::push(&mut self.perf.render_ms, t.elapsed().as_secs_f32() * 1e3);
        img
    }

    /// Render a live creature in its rest pose at the origin (canonical comparison pose).
    pub fn render_rest(&mut self, id: &str, camera: Camera, mode: RenderMode, width: u32, height: u32) -> Result<image::RgbaImage, ToolError> {
        let c = self.creature(id)?;
        let (def, assets) = (c.def.clone(), c.assets.clone());
        self.render_assets_rest(&def, &assets, camera, mode, width, height)
    }

    /// World-space bounds of a creature's current rest mesh placed at its root.
    pub fn creature_bounds(&self, id: &str) -> Result<(thrum_core::Vec3, thrum_core::Vec3), ToolError> {
        let c = self.creature(id)?;
        let (lo, hi) = c.assets.mesh.bounds();
        let corners = [lo, hi];
        let mut wlo = thrum_core::Vec3::splat(f32::MAX);
        let mut whi = thrum_core::Vec3::splat(f32::MIN);
        for x in 0..2 {
            for y in 0..2 {
                for z in 0..2 {
                    let p = c.frame.root.point(thrum_core::Vec3::new(corners[x].x, corners[y].y, corners[z].z));
                    wlo = wlo.min(p);
                    whi = whi.max(p);
                }
            }
        }
        // A physical body can roll or tumble away from its upright root: also enclose the bones
        // where they are, padded by half the body's thinnest extent.
        if c.physics.is_some() {
            let pad = 0.5 * (hi - lo).min_element().max(0.0);
            for w in c.frame.pose.world(&c.assets.skeleton) {
                let p = c.frame.root.point(w.t);
                wlo = wlo.min(p - thrum_core::Vec3::splat(pad));
                whi = whi.max(p + thrum_core::Vec3::splat(pad));
            }
        }
        Ok((wlo, whi))
    }

    /// Load a creature definition file, creating the creature or applying the file as
    /// a new revision of an existing one.
    pub fn load_creature_file(&mut self, path: &Path, author: &str) -> Result<Value, ToolError> {
        let text = std::fs::read_to_string(path).map_err(|e| ToolError::failed(format!("cannot read {}: {e}", path.display())))?;
        let def: CreatureDef = serde_json::from_str(&text).map_err(|e| ToolError::invalid(format!("{}: {e}", path.display())))?;
        let id = def.id.clone();
        let result = if self.world.creature(&id).is_some() {
            match self.world.apply_def(&id, def, &format!("reload {}", path.display()), author, vec![]) {
                Ok(r) => Ok(json!({"creature": id, "applied": r})),
                Err(e) => {
                    self.fail_validation(&path.display().to_string(), e.errors.clone());
                    Err(ToolError::failed(format!("definition rejected; the previous revision keeps running: {}", e.errors.join("; ")))
                        .with(json!({"errors": e.errors, "issues": e.issues})))
                }
            }
        } else {
            let n = self.world.creatures.len() as f32;
            match self.world.add_creature(def, thrum_core::Vec3::new(n * 0.9, 0.0, 0.0), 0.0) {
                Ok(c) => Ok(
                    json!({"creature": id, "created": true, "revision": c.revisions.head().id, "warnings": c.assets.blueprint.issues, "stats": c.assets.stats}),
                ),
                Err(e) => {
                    self.fail_validation(&path.display().to_string(), e.errors.clone());
                    Err(ToolError::failed(format!("definition rejected: {}", e.errors.join("; "))).with(json!({"errors": e.errors, "issues": e.issues})))
                }
            }
        };
        if result.is_ok() {
            self.sources.insert(id, path.to_path_buf());
        }
        result
    }

    pub fn watch(&mut self, path: &Path, kind: &str) -> Result<(), ToolError> {
        if self.watcher.is_none() {
            self.watcher = Some(Watcher::new(std::time::Duration::from_millis(60)).map_err(|e| ToolError::failed(e.to_string()))?);
        }
        let dir = if path.is_dir() { path.to_path_buf() } else { path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from(".")) };
        if let Some(w) = &mut self.watcher {
            w.watch(&dir, false).map_err(|e| ToolError::failed(e.to_string()))?;
        }
        if !self.watched.iter().any(|w| w.path == path) {
            self.watched.push(WatchEntry { path: path.to_path_buf(), kind: kind.to_string() });
        }
        Ok(())
    }

    /// Poll watched files and apply any changes. Safe to call every frame; edits take
    /// effect here, between simulation ticks. Returns the reload events produced.
    pub fn poll_reload(&mut self) -> Vec<Value> {
        let changes = match &mut self.watcher {
            Some(w) => w.poll(),
            None => return Vec::new(),
        };
        let mut out = Vec::new();
        for ch in changes {
            let Some(entry) = self.watched.iter().find(|w| same_file(&w.path, &ch.path) || (w.path.is_dir() && ch.path.starts_with(&w.path))) else { continue };
            let kind = if entry.path.is_dir() { kind_of(&ch.path).to_string() } else { entry.kind.clone() };
            let saved = std::fs::metadata(&ch.path).and_then(|m| m.modified()).ok();
            let (status, message, errors, revision, rebuilt) = self.reload_one(&ch.path, &kind);
            let latency = saved.and_then(|s| s.elapsed().ok()).map(|d| d.as_secs_f32() * 1e3).unwrap_or(0.0);
            let ev = self.reload_log.push(&ch.path.display().to_string(), &kind, status, &message, errors, latency, revision, rebuilt).clone();
            let v = serde_json::to_value(&ev).unwrap_or(Value::Null);
            tracing::info!(file = %ch.path.display(), kind = %kind, status = ?status, latency_ms = latency, "hot reload");
            self.emit(json!({"type": "reload", "event": v}));
            out.push(v);
        }
        out
    }

    fn reload_one(&mut self, path: &Path, kind: &str) -> (ReloadStatus, String, Vec<String>, Option<String>, Vec<String>) {
        match kind {
            "creature" => match self.load_creature_file(path, "file-watch") {
                Ok(v) => {
                    let applied = &v["applied"];
                    if applied["unchanged"].as_bool().unwrap_or(false) {
                        (ReloadStatus::Unchanged, "no effective change".into(), vec![], applied["revision"].as_str().map(String::from), vec![])
                    } else {
                        let rebuilt: Vec<String> =
                            applied["rebuilt"].as_array().map(|a| a.iter().filter_map(|x| x[0].as_str().map(String::from)).collect()).unwrap_or_default();
                        let rev = applied["revision"].as_str().or(v["revision"].as_str()).map(String::from);
                        (ReloadStatus::Applied, format!("creature `{}` updated", v["creature"].as_str().unwrap_or("?")), vec![], rev, rebuilt)
                    }
                }
                Err(e) => {
                    let errors = e.data["errors"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                        .unwrap_or_else(|| vec![e.message.clone()]);
                    (ReloadStatus::Rejected, e.message, errors, None, vec![])
                }
            },
            "shader" => {
                let src = match std::fs::read_to_string(path) {
                    Ok(s) => s,
                    Err(e) => return (ReloadStatus::Rejected, format!("cannot read shader: {e}"), vec![e.to_string()], None, vec![]),
                };
                let is_post = path.file_name().map(|n| n.to_string_lossy().contains("post")).unwrap_or(false);
                let r = if is_post { self.renderer.set_shaders(None, Some(&src)) } else { self.renderer.set_shaders(Some(&src), None) };
                match r {
                    Ok(()) => (ReloadStatus::Applied, "shader pipelines rebuilt".into(), vec![], None, vec!["pipelines".into()]),
                    Err(e) => {
                        self.fail_validation(&path.display().to_string(), vec![e.to_string()]);
                        (ReloadStatus::Rejected, "shader rejected; previous pipelines keep running".into(), vec![e.to_string()], None, vec![])
                    }
                }
            }
            "lighting" => {
                match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|s| serde_json::from_str::<Lighting>(&s).map_err(|e| e.to_string())) {
                    Ok(l) => {
                        self.lighting = l;
                        (ReloadStatus::Applied, "lighting updated".into(), vec![], None, vec!["lighting".into()])
                    }
                    Err(e) => (ReloadStatus::Rejected, "lighting file rejected; previous lighting kept".into(), vec![e], None, vec![]),
                }
            }
            "reference" => match ReferenceSet::load(path) {
                Ok(set) => {
                    let id = set.id.clone();
                    match crate::tools_reference::install_set(self, path, set) {
                        Ok(_) => (ReloadStatus::Applied, format!("reference set `{id}` reloaded"), vec![], None, vec!["reference".into()]),
                        Err(e) => (ReloadStatus::Rejected, e.message.clone(), vec![e.message], None, vec![]),
                    }
                }
                Err(e) => (ReloadStatus::Rejected, "reference set rejected".into(), vec![e.to_string()], None, vec![]),
            },
            other => (ReloadStatus::Unchanged, format!("no reload handler for kind `{other}`"), vec![], None, vec![]),
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Guess the reload kind of a file inside a watched directory.
pub fn kind_of(path: &Path) -> &'static str {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let parent = path.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name.ends_with(".wgsl") {
        "shader"
    } else if parent == "lighting" {
        "lighting"
    } else if name.ends_with(".reference.json") || parent == "references" {
        "reference"
    } else if name.ends_with(".json") {
        "creature"
    } else {
        "unknown"
    }
}

/// Strip the Windows verbatim prefix (`\?\`) that `canonicalize` adds: other programs
/// (Blender, Python) do not accept such paths.
pub fn clean_path(p: PathBuf) -> PathBuf {
    let text = p.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => p,
    }
}
