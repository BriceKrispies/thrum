//! Application state, independent of winit and wgpu: the session, the values of the UI, cached
//! command results and a log of failures. Every change to a creature goes through
//! `thrum_gen_runtime::run` or a `Session` method.

use crate::args::Options;
use crate::camera::OrbitCamera;
use crate::editor_state::{self, BackgroundChoice, EditorState, LiveBinding, UiFields};
use crate::eventform::{EventForm, FormOptions};
use crate::scrub::ScrubDebounce;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use thrum_gen_core::{AnimationRequest, CreatureDocument, Diagnostic, MeshQuality, OntogenError, TextureImage};
use thrum_gen_render::{Background, CameraSpec, RenderPassKind, SceneRequest};
use thrum_gen_runtime::session::save_creature_file;
use thrum_gen_runtime::{run, RenderOptions, SceneItem, Session};

/// Entries kept in the rolling log.
pub const LOG_CAP: usize = 60;
/// The viewport re-reads the inspected creature from the session at this frame interval.
pub const SYNC_INTERVAL_FRAMES: u64 = 30;
/// Texture size baked for the viewport.
pub const VIEWPORT_TEXTURE_SIZE: u32 = 512;
/// Edge length of gallery thumbnails in pixels.
pub const THUMB_SIZE: u32 = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Info,
}

/// One entry of the rolling log: a failed command (with its structured error) or a notice.
#[derive(Clone, Debug)]
pub struct LogEntry {
    pub level: Level,
    pub command: String,
    pub code: String,
    pub message: String,
    pub subjects: Vec<String>,
    pub hint: Option<String>,
    pub diagnostics: Vec<Diagnostic>,
    /// How many times in a row this exact failure was recorded.
    pub count: u32,
}

/// A cached command result and the key of the state it describes.
#[derive(Clone, Debug)]
pub struct Cached {
    pub key: String,
    pub value: Value,
}

#[derive(Default)]
pub struct Caches {
    pub inspect: Option<Cached>,
    pub anatomy: Option<Cached>,
    pub timeline: Option<Cached>,
    pub mesh: Option<Cached>,
    pub animation: Option<Cached>,
    pub compare: Option<Cached>,
}

/// The creature being looked at: the latest state of the selected creature, and what is displayed,
/// which is an earlier state while the timeline is scrubbed.
pub struct Shown {
    pub handle: String,
    pub latest: CreatureDocument,
    pub shown_handle: String,
    pub shown: CreatureDocument,
    pub shown_tick: Option<u64>,
}

#[derive(Default)]
pub struct Results {
    pub validate: Option<Value>,
    pub export: Option<Value>,
    pub screenshot: Option<Value>,
    pub apply: Option<Value>,
    pub explain: Option<(String, Value)>,
}

#[derive(Default)]
pub struct EventEditor {
    pub form: EventForm,
    pub text: String,
    synced: Option<EventForm>,
    options: Option<(String, FormOptions)>,
}

impl EventEditor {
    /// Rewrite the JSON preview when the form changed since it was last generated.
    pub fn sync_text(&mut self) {
        if self.synced.as_ref() != Some(&self.form) {
            self.text = serde_json::to_string_pretty(&self.form.to_json()).unwrap_or_default();
            self.synced = Some(self.form.clone());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GalleryKey {
    pub species: String,
    pub start: u64,
    pub ticks: u64,
    pub count: usize,
}

pub struct Thumb {
    pub seed: u64,
    pub handle: Option<String>,
    pub image: Option<TextureImage>,
    pub error: Option<String>,
    pub texture: Option<egui::TextureHandle>,
}

#[derive(Default)]
pub struct Gallery {
    pub key: Option<GalleryKey>,
    pub thumbs: Vec<Thumb>,
    next: usize,
}

pub struct AppState {
    pub session: Session,
    pub fields: UiFields,
    pub panels: BTreeMap<String, bool>,
    pub camera: OrbitCamera,
    camera_ready: bool,
    pub shown: Option<Shown>,
    pub compare_doc: Option<(String, CreatureDocument)>,
    pub caches: Caches,
    pub results: Results,
    pub editor: EventEditor,
    pub log: VecDeque<LogEntry>,
    pub species_names: Vec<String>,
    pub scrub: ScrubDebounce,
    pub scrub_value: u64,
    pub selected_event: Option<usize>,
    pub gallery: Gallery,
    pub live: Option<LiveBinding>,
    pub shaders_dir: Option<String>,
    pub frame: u64,
    pub restart_requested: bool,
    rewinds: BTreeMap<(String, u64), String>,
}

fn quality_of(name: &str) -> MeshQuality {
    MeshQuality::parse(name).unwrap_or(MeshQuality::Medium)
}

/// Dotted lookup in a JSON value: `path(&v, "creature.tick")`.
pub fn path<'a>(value: &'a Value, dotted: &str) -> &'a Value {
    let mut cur = value;
    for part in dotted.split('.') {
        cur = match cur {
            Value::Array(a) => part.parse::<usize>().ok().and_then(|i| a.get(i)).unwrap_or(&Value::Null),
            other => other.get(part).unwrap_or(&Value::Null),
        };
    }
    cur
}

impl AppState {
    pub fn new(session: Session) -> AppState {
        let mut app = AppState {
            session,
            fields: UiFields::default(),
            panels: BTreeMap::new(),
            camera: OrbitCamera::default(),
            camera_ready: false,
            shown: None,
            compare_doc: None,
            caches: Caches::default(),
            results: Results::default(),
            editor: EventEditor::default(),
            log: VecDeque::new(),
            species_names: Vec::new(),
            scrub: ScrubDebounce::default(),
            scrub_value: 0,
            selected_event: None,
            gallery: Gallery::default(),
            live: None,
            shaders_dir: None,
            frame: 0,
            restart_requested: false,
            rewinds: BTreeMap::new(),
        };
        app.refresh_species();
        app
    }

    // ------------------------------------------------------------------- log

    fn push_log(&mut self, entry: LogEntry) {
        if let Some(last) = self.log.back_mut() {
            if last.level == entry.level && last.command == entry.command && last.code == entry.code && last.message == entry.message {
                last.count += 1;
                return;
            }
        }
        if self.log.len() >= LOG_CAP {
            self.log.pop_front();
        }
        self.log.push_back(entry);
    }

    pub fn record_error(&mut self, command: &str, e: &OntogenError) {
        self.push_log(LogEntry {
            level: Level::Error,
            command: command.to_string(),
            code: e.code.clone(),
            message: e.message.clone(),
            subjects: e.subjects.clone(),
            hint: e.hint.clone(),
            diagnostics: e.diagnostics.clone(),
            count: 1,
        });
    }

    pub fn notice(&mut self, message: impl Into<String>) {
        self.push_log(LogEntry {
            level: Level::Info,
            command: "studio".into(),
            code: "studio.notice".into(),
            message: message.into(),
            subjects: Vec::new(),
            hint: None,
            diagnostics: Vec::new(),
            count: 1,
        });
    }

    /// Run a command; a failure goes to the log and yields `None`.
    pub fn cmd(&mut self, name: &str, params: Value) -> Option<Value> {
        match run(&mut self.session, name, params) {
            Ok(v) => Some(v),
            Err(e) => {
                self.record_error(name, &e);
                None
            }
        }
    }

    // ------------------------------------------------------------- selection

    pub fn latest_handle(&self) -> Option<&str> {
        self.shown.as_ref().map(|s| s.handle.as_str())
    }

    pub fn latest_doc(&self) -> Option<&CreatureDocument> {
        self.shown.as_ref().map(|s| &s.latest)
    }

    /// Make `handle` the inspected creature and show its latest state.
    pub fn select(&mut self, handle: &str) {
        self.session.view.creature = Some(handle.to_string());
        self.session.view.timeline_tick = None;
        self.session.view.selection = None;
        self.selected_event = None;
        self.sync();
    }

    pub fn set_compare(&mut self, handle: Option<String>) {
        self.session.view.compare_with = handle;
        self.sync_compare();
    }

    pub fn set_scrub(&mut self, tick: u64) {
        let latest = self.latest_doc().map(|d| d.development.tick).unwrap_or(0);
        self.session.view.timeline_tick = if tick >= latest { None } else { Some(tick) };
        self.sync();
    }

    pub fn select_node(&mut self, node: Option<String>) {
        self.session.view.selection = node;
    }

    /// Bone shown in the weights pass: the first bone of the selected node, or the selected bone.
    pub fn highlight_bone(&self) -> Option<String> {
        if self.session.view.pass != RenderPassKind::Weights {
            return None;
        }
        let selected = self.session.view.selection.as_deref()?;
        if selected.contains('/') {
            return Some(selected.to_string());
        }
        let nodes = path(&self.caches.anatomy.as_ref()?.value, "nodes").as_array()?;
        let node = nodes.iter().find(|n| n["id"] == json!(selected))?;
        node["segments"].as_array()?.first()?["id"].as_str().map(str::to_string)
    }

    /// Bring `shown` in line with the session: reload the selected creature, apply the timeline
    /// selection, refresh the cheap cached results. Called after every change and periodically.
    pub fn sync(&mut self) {
        let Some(handle) = self.session.view.creature.clone() else {
            self.shown = None;
            return;
        };
        let latest = match self.session.load_creature(&handle) {
            Ok(d) => d,
            Err(e) => {
                self.record_error("load", &e);
                self.shown = None;
                return;
            }
        };
        let latest_changed = self
            .shown
            .as_ref()
            .is_none_or(|s| s.handle != handle || s.latest.hashes.state != latest.hashes.state || s.latest.creature_id != latest.creature_id);
        if latest_changed {
            self.rewinds.clear();
        }
        let wanted = self.session.view.timeline_tick.filter(|t| *t < latest.development.tick);
        if self.session.view.timeline_tick != wanted {
            self.session.view.timeline_tick = wanted;
        }
        let unchanged = !latest_changed && self.shown.as_ref().is_some_and(|s| s.shown_tick == wanted);
        if unchanged {
            self.sync_compare();
            return;
        }
        let (shown_handle, shown) = match wanted {
            None => (handle.clone(), latest.clone()),
            Some(tick) => match self.rewind_handle(&handle, &latest, tick).and_then(|h| self.session.load_creature(&h).ok().map(|d| (h, d))) {
                Some(found) => found,
                None => {
                    self.session.view.timeline_tick = None;
                    (handle.clone(), latest.clone())
                }
            },
        };
        let shown_tick = self.session.view.timeline_tick;
        self.scrub_value = shown.development.tick;
        self.shown = Some(Shown { handle, latest, shown_handle, shown, shown_tick });
        self.ensure_camera();
        self.ensure_inspect();
        self.ensure_anatomy();
        self.ensure_timeline();
        self.sync_compare();
    }

    /// The creature at `tick` as a separate in-memory handle. `rewind` stores its result as
    /// `mem:<creature id>`, which is the slot the inspected creature usually occupies, so whatever
    /// was there is put back afterwards.
    fn rewind_handle(&mut self, handle: &str, latest: &CreatureDocument, tick: u64) -> Option<String> {
        let key = (format!("{handle}|{}", latest.hashes.state), tick);
        if let Some(found) = self.rewinds.get(&key) {
            return Some(found.clone());
        }
        let slot = format!("mem:{}", latest.creature_id);
        // `rewind` stores its result as an immutable snapshot and names it in `handle`.
        let result = self.cmd("rewind", json!({ "creature": handle, "tick": tick }))?;
        let rewound = self.session.load_creature(result["handle"].as_str()?).ok()?;
        let rewound_handle = format!("{slot}@t{tick}");
        self.session.put_memory(&rewound_handle, rewound);
        self.rewinds.insert(key, rewound_handle.clone());
        Some(rewound_handle)
    }

    fn sync_compare(&mut self) {
        let Some(handle) = self.session.view.compare_with.clone() else {
            self.compare_doc = None;
            return;
        };
        match self.session.load_creature(&handle) {
            Ok(doc) => self.compare_doc = Some((handle, doc)),
            Err(e) => {
                self.record_error("compare", &e);
                self.compare_doc = None;
                self.session.view.compare_with = None;
            }
        }
    }

    fn ensure_camera(&mut self) {
        if self.camera_ready {
            return;
        }
        let Some(shown) = &self.shown else { return };
        let (height, length) = (shown.latest.morphology.height.to_f32(), shown.latest.morphology.length.to_f32());
        self.camera = OrbitCamera::from_spec(&self.session.view.camera).unwrap_or_else(|| OrbitCamera::framing(height, length));
        self.camera_ready = true;
        self.session.view.camera = self.camera.to_spec();
    }

    /// Re-aim the camera at the displayed creature.
    pub fn frame_camera(&mut self) {
        if let Some(shown) = &self.shown {
            let keep = self.camera.projection;
            self.camera = OrbitCamera::framing(shown.shown.morphology.height.to_f32(), shown.shown.morphology.length.to_f32());
            self.camera.projection = keep;
            self.camera_ready = true;
        }
    }

    // ---------------------------------------------------------- cached results

    fn shown_key(&self) -> Option<(String, String)> {
        let s = self.shown.as_ref()?;
        Some((s.shown_handle.clone(), format!("{}|{}", s.shown_handle, s.shown.hashes.state)))
    }

    fn fetch(&mut self, command: &str, creature: &str, extra: Value) -> Value {
        let mut params = extra;
        params["creature"] = json!(creature);
        self.cmd(command, params).unwrap_or(Value::Null)
    }

    pub fn ensure_inspect(&mut self) {
        let Some((handle, key)) = self.shown_key() else { return };
        if self.caches.inspect.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let value = self.fetch("inspect", &handle, json!({}));
        self.caches.inspect = Some(Cached { key, value });
    }

    pub fn ensure_anatomy(&mut self) {
        let Some((handle, key)) = self.shown_key() else { return };
        if self.caches.anatomy.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let value = self.fetch("anatomy.nodes", &handle, json!({}));
        self.caches.anatomy = Some(Cached { key, value });
    }

    /// The timeline always describes the latest state: scrubbing moves within it.
    pub fn ensure_timeline(&mut self) {
        let Some(s) = self.shown.as_ref() else { return };
        let key = format!("{}|{}", s.handle, s.latest.hashes.state);
        if self.caches.timeline.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let handle = s.handle.clone();
        let value = self.fetch("timeline", &handle, json!({}));
        self.caches.timeline = Some(Cached { key, value });
    }

    pub fn ensure_mesh(&mut self) {
        let Some((handle, key)) = self.shown_key() else { return };
        let key = format!("{key}|{}", self.fields.quality);
        if self.caches.mesh.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let quality = self.fields.quality.clone();
        let value = self.fetch("mesh.stats", &handle, json!({ "quality": quality }));
        self.caches.mesh = Some(Cached { key, value });
    }

    pub fn ensure_animation(&mut self) {
        let Some((handle, key)) = self.shown_key() else { return };
        if self.caches.animation.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let value = self.fetch("animation.info", &handle, json!({}));
        self.caches.animation = Some(Cached { key, value });
    }

    pub fn ensure_compare(&mut self) {
        let (Some((handle, key)), Some((other, other_doc))) = (self.shown_key(), self.compare_doc.as_ref()) else {
            self.caches.compare = None;
            return;
        };
        let key = format!("{key}|{other}|{}", other_doc.hashes.state);
        if self.caches.compare.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let other = other.clone();
        let value = self.cmd("compare", json!({ "a": handle, "b": other })).unwrap_or(Value::Null);
        self.caches.compare = Some(Cached { key, value });
    }

    /// Selector values for the event form, refreshed when the creature's state changes.
    pub fn form_options(&mut self) -> FormOptions {
        let Some(s) = self.shown.as_ref() else { return FormOptions::default() };
        let key = format!("{}|{}", s.handle, s.latest.hashes.state);
        if let Some((k, opts)) = &self.editor.options {
            if *k == key {
                return opts.clone();
            }
        }
        let nodes: Vec<String> = self
            .caches
            .anatomy
            .as_ref()
            .and_then(|c| path(&c.value, "nodes").as_array().map(|a| a.iter().filter_map(|n| n["id"].as_str().map(str::to_string)).collect()))
            .unwrap_or_default();
        let opts = FormOptions::from_doc(&s.latest, nodes);
        self.editor.options = Some((key, opts.clone()));
        opts
    }

    // --------------------------------------------------------------- actions

    pub fn refresh_species(&mut self) {
        if let Some(list) = self.cmd("species.list", json!({})) {
            self.species_names =
                path(&list, "species").as_array().map(|a| a.iter().filter_map(|s| s["name"].as_str().map(str::to_string)).collect()).unwrap_or_default();
        }
    }

    /// What the Generate button does: generate from the species and seed fields and select the result.
    pub fn generate(&mut self) -> bool {
        let params = json!({ "species": self.fields.species, "seed": self.fields.seed });
        match self.cmd("generate", params).and_then(|r| r["handle"].as_str().map(str::to_string)) {
            Some(handle) => {
                self.select(&handle);
                true
            }
            None => false,
        }
    }

    /// A seed for the Random button: SplitMix64 over the frame counter and the current seed (no
    /// clock or operating-system randomness involved).
    pub fn random_seed(&self) -> u64 {
        let mut z = self.frame.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ self.fields.seed.rotate_left(17);
        z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % 1_000_000
    }

    pub fn advance(&mut self, ticks: u64) -> bool {
        let Some(handle) = self.latest_handle().map(str::to_string) else { return false };
        match self.cmd("advance", json!({ "creature": handle, "ticks": ticks })).and_then(|r| r["handle"].as_str().map(str::to_string)) {
            Some(new_handle) => {
                self.select_keep_view(&new_handle);
                true
            }
            None => false,
        }
    }

    /// Select a creature produced from the current one (events applied): keep the node selection.
    fn select_keep_view(&mut self, handle: &str) {
        let selection = self.session.view.selection.clone();
        self.select(handle);
        self.session.view.selection = selection;
    }

    /// Apply the JSON in the event editor to the inspected creature.
    pub fn apply_event_text(&mut self) -> bool {
        let Some(handle) = self.latest_handle().map(str::to_string) else { return false };
        let events: Value = match serde_json::from_str(&self.editor.text) {
            Ok(v) => v,
            Err(e) => {
                self.record_error(
                    "event.apply",
                    &OntogenError::new("event.parse", format!("the event JSON is not valid: {e}")).hint("fix the text, or edit the form to regenerate it"),
                );
                return false;
            }
        };
        match self.cmd("event.apply", json!({ "creature": handle, "events": events })) {
            Some(result) => {
                let new_handle = result["handle"].as_str().map(str::to_string);
                self.results.apply = Some(result);
                if let Some(h) = new_handle {
                    self.select_keep_view(&h);
                }
                true
            }
            None => false,
        }
    }

    /// Start a branch from the scrubbed tick (or the current one) and compare it with the original.
    pub fn branch_here(&mut self) -> bool {
        let Some(original) = self.latest_handle().map(str::to_string) else { return false };
        let mut params = json!({ "creature": original, "label": self.fields.branch_label });
        if let Some(tick) = self.session.view.timeline_tick {
            params["at_tick"] = json!(tick);
        }
        match self.cmd("branch", params).and_then(|r| r["handle"].as_str().map(str::to_string)) {
            Some(branch) => {
                self.select(&branch);
                self.set_compare(Some(original));
                true
            }
            None => false,
        }
    }

    pub fn explain(&mut self, param: &str) {
        let Some(handle) = self.latest_handle().map(str::to_string) else { return };
        if let Some(v) = self.cmd("explain", json!({ "creature": handle, "param": param })) {
            self.results.explain = Some((param.to_string(), v));
        }
    }

    pub fn validate(&mut self) {
        let Some(handle) = self.latest_handle().map(str::to_string) else { return };
        let quality = self.fields.quality.clone();
        self.results.validate = self.cmd("validate", json!({ "creature": handle, "quality": quality }));
    }

    /// `format` is `glb`, `dir` or `bundle` (a ZIP).
    pub fn export(&mut self, format: &str, out: &str) {
        let Some(handle) = self.latest_handle().map(str::to_string) else { return };
        let quality = self.fields.quality.clone();
        self.results.export = self.cmd("export", json!({ "creature": handle, "format": format, "out": out, "quality": quality }));
    }

    /// Parameters of the `render` command that reproduce the current view.
    pub fn render_params(&self, creature: &str, out: &str) -> Value {
        let view = &self.session.view;
        let o = &view.overlays;
        let mut overlays = Vec::new();
        for (on, name) in [
            (o.grid, "grid"),
            (o.wireframe, "wireframe"),
            (o.skeleton, "skeleton"),
            (o.joint_axes, "joint_axes"),
            (o.normals, "normals"),
            (o.contacts, "contacts"),
        ] {
            if on {
                overlays.push(name);
            }
        }
        let mut hide = Vec::new();
        if !o.ground {
            hide.push("ground");
        }
        if !o.shadows {
            hide.push("shadows");
        }
        let background = match self.fields.background {
            BackgroundChoice::Studio => "studio".to_string(),
            BackgroundChoice::Transparent => "transparent".to_string(),
            BackgroundChoice::Solid => {
                let c = self.fields.background_color.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
                format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
            }
        };
        let size = self.fields.screenshot_size.clamp(16, 4096);
        let mut params = json!({
            "creature": creature, "out": out, "width": size, "height": size,
            "pass": view.pass.name(), "lighting": serde_json::to_value(view.lighting).unwrap_or(Value::Null),
            "background": background, "overlays": overlays, "hide": hide,
            "quality": self.fields.quality, "texture_size": 1024,
            "animation": view.animation, "time": view.animation_time, "turn": self.fields.turn,
        });
        if let CameraSpec::Orbit { target, yaw_deg, pitch_deg, distance, projection } = self.camera.to_spec() {
            params["camera_target"] = json!(target);
            params["yaw"] = json!(yaw_deg);
            params["pitch"] = json!(pitch_deg);
            params["distance"] = json!(distance);
            match projection {
                thrum_gen_render::Projection::Perspective { fov_y_deg } => params["fov"] = json!(fov_y_deg),
                thrum_gen_render::Projection::Orthographic { .. } => params["projection"] = json!("orthographic"),
            }
        }
        if self.fields.speed_override {
            params["speed"] = json!(self.fields.speed);
        }
        if self.fields.look_at {
            params["look_at"] = json!(self.fields.look_target);
        }
        if view.animation == "express" {
            params["expression"] = json!(self.fields.expression);
        }
        if !self.fields.emotion.is_empty() {
            params["emotion"] = json!(self.fields.emotion);
            params["emotion_intensity"] = json!(self.fields.emotion_intensity);
        }
        if let Some(bone) = self.highlight_bone() {
            params["highlight_bone"] = json!(bone);
        }
        params
    }

    /// Headless screenshot of the displayed creature through the `render` command.
    pub fn screenshot_3d(&mut self) {
        let Some(handle) = self.shown.as_ref().map(|s| s.shown_handle.clone()) else { return };
        let params = self.render_params(&handle, &self.fields.screenshot_path.clone());
        self.results.screenshot = self.cmd("render", params);
    }

    pub fn open_live(&mut self) -> bool {
        let species = self.fields.live_species.trim().to_string();
        if species.is_empty() {
            self.record_error("live.open", &OntogenError::new("live.missing_species", "give the path of a species file to watch"));
            return false;
        }
        let events = Some(self.fields.live_events.trim().to_string()).filter(|e| !e.is_empty());
        self.open_live_binding(LiveBinding { name: "main".into(), species, events, seed: self.fields.seed }, true)
    }

    fn open_live_binding(&mut self, binding: LiveBinding, select: bool) -> bool {
        let mut params = json!({ "species": binding.species, "seed": binding.seed, "name": binding.name, "select": select });
        if let Some(events) = &binding.events {
            params["events"] = json!(events);
        }
        if self.cmd("live.open", params).is_none() {
            return false;
        }
        self.live = Some(binding);
        if select {
            self.sync();
        }
        true
    }

    pub fn open_shaders(&mut self, dir: &str) {
        match self.session.live_shaders(Path::new(dir)) {
            Ok(_) => self.shaders_dir = Some(dir.to_string()),
            Err(e) => self.record_error("live.shaders", &e),
        }
    }

    /// Process file changes reported by the watcher. Returns true when anything was reloaded.
    pub fn poll_live(&mut self) -> bool {
        if self.session.live.watched_files().is_empty() {
            return false;
        }
        let events = self.session.live_poll();
        if events.is_empty() {
            return false;
        }
        for ev in &events {
            if ev.status == thrum_gen_runtime::reload::ReloadStatus::Rejected {
                if let Some(err) = &ev.error {
                    self.record_error("live.poll", err);
                }
            }
        }
        self.sync();
        self.refresh_species();
        true
    }

    // -------------------------------------------------------------- animation

    /// Names and durations of the clips the displayed creature supports.
    pub fn animations(&self) -> Vec<(String, f64)> {
        let Some(c) = &self.caches.animation else { return Vec::new() };
        path(&c.value, "animations")
            .as_array()
            .map(|a| a.iter().map(|e| (e["animation"].as_str().unwrap_or("").to_string(), e["duration_s"].as_f64().unwrap_or(0.0))).collect())
            .unwrap_or_default()
    }

    pub fn clip_duration(&self) -> f32 {
        let name = &self.session.view.animation;
        self.animations().iter().find(|(n, _)| n == name).map_or(0.0, |(_, d)| *d as f32)
    }

    pub fn animation_request(&self) -> AnimationRequest {
        let view = &self.session.view;
        AnimationRequest {
            animation: view.animation.clone(),
            time: view.animation_time,
            speed: self.fields.speed_override.then_some(self.fields.speed),
            turn: self.fields.turn,
            look_at: self.fields.look_at.then_some(self.fields.look_target),
            expression: (view.animation == "express").then(|| self.fields.expression.clone()),
            overrides: BTreeMap::new(),
            emotion: (!self.fields.emotion.is_empty())
                .then(|| thrum_gen_core::Emotion { name: self.fields.emotion.clone(), intensity: self.fields.emotion_intensity.clamp(0.0, 1.0) }),
            points_of_interest: Vec::new(),
        }
    }

    /// One frame of bookkeeping: hot reload, animation time, periodic resynchronisation.
    pub fn tick(&mut self, dt: f32) {
        self.frame += 1;
        let pending = self.session.live.has_pending();
        if pending || self.frame % SYNC_INTERVAL_FRAMES == 0 {
            self.poll_live();
        }
        if self.frame % SYNC_INTERVAL_FRAMES == 0 {
            self.sync();
        }
        self.ensure_animation();
        if self.session.view.playing {
            let duration = self.clip_duration();
            let mut t = self.session.view.animation_time + dt;
            if duration > 0.0 {
                t %= duration;
            } else if t > 1.0e6 {
                t = 0.0;
            }
            self.session.view.animation_time = t;
        }
        if self.camera_ready {
            self.session.view.camera = self.camera.to_spec();
        }
    }

    // ------------------------------------------------------------------ scene

    pub fn render_options(&self, width: u32, height: u32) -> RenderOptions {
        let view = &self.session.view;
        RenderOptions {
            clay: false,
            fur: true,
            camera: view.camera,
            width,
            height,
            pass: view.pass,
            lighting: view.lighting,
            background: match self.fields.background {
                BackgroundChoice::Studio => Background::Studio,
                BackgroundChoice::Transparent => Background::Transparent,
                BackgroundChoice::Solid => Background::Solid(self.fields.background_color),
            },
            overlays: view.overlays,
            quality: quality_of(&self.fields.quality),
            texture_size: VIEWPORT_TEXTURE_SIZE,
            levels: Default::default(),
            morphs: BTreeMap::new(),
        }
    }

    /// Everything the viewport image depends on, as text. The host re-renders only when it changes,
    /// so a paused, untouched view costs no GPU work.
    pub fn scene_key(&mut self, width: u32, height: u32) -> String {
        let shader_generation = self.session.renderer_mut().map_or(0, |r| r.stats().shader_generation);
        let shown = match &self.shown {
            Some(s) => format!("{}|{}", s.shown_handle, s.shown.hashes.state),
            None => String::new(),
        };
        let other = match &self.compare_doc {
            Some((h, d)) => format!("{h}|{}", d.hashes.state),
            None => String::new(),
        };
        let view = &self.session.view;
        format!(
            "{width}x{height}|{shown}|{other}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{:?}|{shader_generation}",
            view.camera,
            view.pass,
            view.lighting,
            view.overlays,
            self.animation_request(),
            self.fields.background,
            self.fields.background_color,
            self.fields.quality,
            self.highlight_bone()
        )
    }

    /// The scene for the viewport: the displayed creature, plus the comparison creature beside it.
    /// Synthesis hits the content-addressed cache, so only the skin matrices change while playing.
    pub fn build_viewport_scene(&mut self, width: u32, height: u32) -> Option<SceneRequest> {
        let opts = self.render_options(width.max(1), height.max(1));
        let animation = self.animation_request();
        let highlight = self.highlight_bone();
        let shown = self.shown.as_ref()?;
        let mut items = vec![SceneItem { doc: &shown.shown, animation: animation.clone(), offset: [0.0; 3], highlight_bone: highlight.clone() }];
        if let Some((_, other)) = &self.compare_doc {
            let larger = shown.shown.morphology.length.to_f32().max(other.morphology.length.to_f32());
            let off = 0.6 * larger;
            items[0].offset = [-off, 0.0, 0.0];
            items.push(SceneItem { doc: other, animation, offset: [off, 0.0, 0.0], highlight_bone: None });
        }
        match self.session.build_scene(&items, &opts) {
            Ok((scene, _)) => Some(scene),
            Err(e) => {
                self.record_error("render", &e);
                None
            }
        }
    }

    // ---------------------------------------------------------------- gallery

    fn gallery_wanted(&self) -> GalleryKey {
        GalleryKey {
            species: self.fields.species.clone(),
            start: self.session.view.gallery_seed_start,
            ticks: self.fields.gallery_ticks,
            count: self.fields.gallery_count.clamp(1, 48),
        }
    }

    /// Render the next missing thumbnail (one per call, so the window stays responsive). The grid
    /// restarts only when the species, start seed, tick or count changed.
    pub fn step_gallery(&mut self) {
        let wanted = self.gallery_wanted();
        if self.gallery.key.as_ref() != Some(&wanted) {
            self.gallery.thumbs =
                (0..wanted.count as u64).map(|i| Thumb { seed: wanted.start + i, handle: None, image: None, error: None, texture: None }).collect();
            self.gallery.key = Some(wanted.clone());
            self.gallery.next = 0;
        }
        let index = self.gallery.next;
        if index >= self.gallery.thumbs.len() {
            return;
        }
        self.gallery.next += 1;
        let seed = self.gallery.thumbs[index].seed;
        match self.render_thumb(&wanted, seed) {
            Ok((handle, image)) => {
                let thumb = &mut self.gallery.thumbs[index];
                thumb.handle = Some(handle);
                thumb.image = Some(image);
            }
            Err(message) => self.gallery.thumbs[index].error = Some(message),
        }
    }

    fn render_thumb(&mut self, key: &GalleryKey, seed: u64) -> Result<(String, TextureImage), String> {
        let fail = |e: &OntogenError| format!("{}: {}", e.code, e.message);
        let generated = run(&mut self.session, "generate", json!({ "species": key.species, "seed": seed })).map_err(|e| {
            let message = fail(&e);
            self.record_error("generate", &e);
            message
        })?;
        let mut handle = generated["handle"].as_str().unwrap_or_default().to_string();
        if key.ticks > 0 {
            let advanced = run(&mut self.session, "advance", json!({ "creature": handle, "ticks": key.ticks })).map_err(|e| {
                let message = fail(&e);
                self.record_error("advance", &e);
                message
            })?;
            handle = advanced["handle"].as_str().unwrap_or_default().to_string();
        }
        let doc = self.session.load_creature(&handle).map_err(|e| fail(&e))?;
        let opts = RenderOptions {
            camera: CameraSpec::default(),
            width: THUMB_SIZE,
            height: THUMB_SIZE,
            quality: MeshQuality::Low,
            texture_size: 128,
            ..RenderOptions::default()
        };
        let item = SceneItem { doc: &doc, animation: AnimationRequest::default(), offset: [0.0; 3], highlight_bone: None };
        let (scene, _) = self.session.build_scene(&[item], &opts).map_err(|e| fail(&e))?;
        let renderer = self.session.renderer_mut().ok_or_else(|| "gpu.unavailable: the session has no renderer".to_string())?;
        let image = renderer.render(&scene).map_err(|e| fail(&e))?;
        Ok((handle, image))
    }

    // ------------------------------------------------------- editor state file

    /// Snapshot of everything needed to come back to this view. `mem:` creatures are written next
    /// to the state file and referenced by path.
    pub fn editor_state(&mut self, window: [u32; 2], state_file: &Path) -> EditorState {
        let dir = state_file.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut view = self.session.view.clone();
        view.creature = self.persistable(view.creature.as_deref(), &dir.join("studio-creature.json"));
        view.compare_with = self.persistable(view.compare_with.as_deref(), &dir.join("studio-compare.json"));
        EditorState {
            version: editor_state::STATE_VERSION,
            view,
            live: self.live.clone(),
            shaders_dir: self.shaders_dir.clone(),
            window,
            panels: self.panels.clone(),
            fields: self.fields.clone(),
        }
    }

    fn persistable(&mut self, reference: Option<&str>, file: &Path) -> Option<String> {
        let reference = reference?;
        if !reference.starts_with("mem:") {
            return Some(reference.to_string());
        }
        let saved = self.session.load_creature(reference).and_then(|doc| save_creature_file(&doc, file));
        match saved {
            Ok(()) => Some(file.display().to_string()),
            Err(e) => {
                self.record_error("state.save", &e);
                None
            }
        }
    }

    pub fn save_state(&mut self, window: [u32; 2], state_file: &Path) {
        let snapshot = self.editor_state(window, state_file);
        if let Err(e) = editor_state::write(state_file, &snapshot) {
            self.record_error("state.save", &e);
        }
    }

    /// Load a creature file into session memory and return its handle.
    fn load_into_memory(&mut self, reference: &str) -> Option<String> {
        if reference.starts_with("mem:") || reference.starts_with("live:") {
            return self.session.load_creature(reference).ok().map(|_| reference.to_string());
        }
        self.session.load_creature(reference).ok().map(|doc| self.session.remember(doc))
    }

    /// Apply a saved editor state. A creature file that is gone is replaced by a freshly generated
    /// default creature; nothing here fails the start.
    pub fn restore(&mut self, state: EditorState) {
        self.fields = state.fields;
        self.panels = state.panels;
        self.session.view = state.view.clone();
        self.session.view.creature = None;
        self.session.view.compare_with = None;
        self.camera_ready = false;
        if let Some(binding) = state.live {
            if !self.open_live_binding(binding.clone(), false) {
                self.notice(format!("could not reopen the live binding to `{}`", binding.species));
            }
        }
        if let Some(dir) = state.shaders_dir {
            self.open_shaders(&dir);
        }
        let creature = state.view.creature.as_deref().and_then(|r| self.load_into_memory(r));
        match creature {
            Some(handle) => {
                self.select(&handle);
                self.session.view.timeline_tick = state.view.timeline_tick;
                self.session.view.selection = state.view.selection.clone();
                self.session.view.animation_time = state.view.animation_time;
                if let Some(other) = state.view.compare_with.as_deref().and_then(|r| self.load_into_memory(r)) {
                    self.set_compare(Some(other));
                }
                self.sync();
            }
            None => {
                if let Some(missing) = &state.view.creature {
                    self.notice(format!("the saved creature `{missing}` is gone; generated a default creature instead"));
                }
                self.generate();
            }
        }
    }

    /// Start-up: restore the saved state, then apply the command-line options on top.
    pub fn startup(&mut self, opts: &Options, restored: Option<EditorState>) {
        if let Some(state) = restored {
            self.restore(state);
        }
        if let Some(species) = &opts.species {
            self.fields.species = species.clone();
        }
        if let Some(seed) = opts.seed {
            self.fields.seed = seed;
        }
        if let Some(dir) = &opts.shaders {
            self.fields.shaders = dir.clone();
            self.open_shaders(dir);
        }
        if let Some(species) = &opts.live {
            self.fields.live_species = species.clone();
            self.fields.live_events = opts.events.clone().unwrap_or_default();
            self.open_live();
        } else if let Some(file) = &opts.creature {
            match self.session.load_creature(file) {
                Ok(doc) => {
                    let handle = self.session.remember(doc);
                    self.select(&handle);
                }
                Err(e) => self.record_error("load", &e),
            }
        } else if opts.species.is_some() || opts.seed.is_some() {
            self.generate();
        }
        if self.shown.is_none() {
            self.generate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headless() -> AppState {
        let mut session = Session::new("studio-test");
        session.species_dirs.clear();
        AppState::new(session)
    }

    #[test]
    fn a_failing_action_is_logged_with_its_error_and_leaves_the_selection_alone() {
        let mut app = headless();
        assert!(app.generate());
        let selected = app.session.view.creature.clone();
        app.fields.species = "no-such-species".into();
        assert!(!app.generate());
        assert_eq!(app.session.view.creature, selected);
        let entry = app.log.back().expect("the failure is logged");
        assert_eq!(entry.level, Level::Error);
        assert_eq!(entry.command, "generate");
        assert_eq!(entry.code, "species.not_found");
        assert_eq!(entry.subjects, vec!["no-such-species".to_string()]);
        assert!(entry.hint.is_some());
    }
    #[test]
    fn the_saved_state_brings_back_the_same_creature_camera_and_timeline() {
        let dir = std::env::temp_dir().join(format!("thrum-gen-studio-restore-{}", std::process::id()));
        let file = dir.join("state.json");
        let mut app = headless();
        assert!(app.generate());
        assert!(app.advance(120));
        app.set_scrub(40);
        app.camera.orbit(25.0, 10.0);
        app.session.view.camera = app.camera.to_spec();
        app.session.view.animation = "walk".into();
        app.panels.insert("timeline".into(), true);
        let state_hash = app.latest_doc().map(|d| d.hashes.state.clone());
        app.save_state([1000, 700], &file);
        assert!(app.log.is_empty(), "{:?}", app.log);

        let saved = editor_state::read(&file).expect("readable").expect("present");
        assert_eq!(saved.window, [1000, 700]);
        assert!(saved.view.creature.as_deref().is_some_and(|c| c.ends_with("studio-creature.json")));

        let mut fresh = headless();
        fresh.restore(saved);
        assert_eq!(fresh.latest_doc().map(|d| d.hashes.state.clone()), state_hash);
        assert_eq!(fresh.session.view.timeline_tick, Some(40));
        assert_eq!(fresh.shown.as_ref().map(|s| s.shown.development.tick), Some(40));
        assert_eq!(fresh.session.view.animation, "walk");
        assert_eq!(fresh.session.view.camera, app.session.view.camera);
        assert_eq!(fresh.panels.get("timeline"), Some(&true));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
