//! UI state that lives between frames, and the machinery that turns UI intents into
//! `Session::call`s executed after the egui pass.
use crate::stim::Armed;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};
use thrum_core::trace::TraceEvent;
use thrum_tools::ToolResult;

/// Slider drags apply at most this often; the last value is applied on release.
pub const THROTTLE: Duration = Duration::from_millis(150);

/// What to do with the result of a call.
#[derive(Clone, Debug)]
pub enum Tag {
    None,
    /// An edit identified by `key`: on failure the control snaps back to the live value.
    Edit(String),
    /// A creature load: select the new creature and frame it.
    Load,
    Evaluate,
    Fit,
    /// A generator call. The result is kept under the slot name; a non-empty output path names
    /// the document or image the call wrote, relative to the output directory.
    Gen(String, String),
}

/// A call to run after the UI pass.
pub struct Pending {
    pub method: String,
    pub params: Value,
    pub tag: Tag,
}

/// A value being edited (slider drag, colour picker) and not yet applied.
pub struct Edit {
    pub value: [f32; 3],
    pub dirty: bool,
    pub last_sent: Instant,
    pub touched: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Timeline,
    Trace,
    Tools,
    HotReload,
    Logs,
    Performance,
}

impl Tab {
    pub const ALL: [(Tab, &'static str); 6] = [
        (Tab::Timeline, "Timeline"),
        (Tab::Trace, "Trace"),
        (Tab::Tools, "Tool history"),
        (Tab::HotReload, "Hot reload"),
        (Tab::Logs, "Logs"),
        (Tab::Performance, "Performance"),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    Off,
    SideBySide,
    Overlay,
    Difference,
}

/// Camera changes made with the mouse; applied directly to the session camera after the pass.
pub struct CamInput {
    pub yaw: f32,
    pub pitch: f32,
    pub pan: egui::Vec2,
    pub zoom: f32,
    pub viewport_h: f32,
}

impl Default for CamInput {
    fn default() -> Self {
        Self { yaw: 0.0, pitch: 0.0, pan: egui::Vec2::ZERO, zoom: 1.0, viewport_h: 1.0 }
    }
}

#[derive(Default)]
pub struct Plots {
    pub speed: VecDeque<f32>,
    pub height: VecDeque<f32>,
    pub fear: VecDeque<f32>,
    pub arousal: VecDeque<f32>,
    pub last_tick: u64,
    pub creature: String,
}

impl Plots {
    pub const CAP: usize = 300;
    pub fn push(&mut self, speed: f32, height: f32, fear: f32, arousal: f32) {
        for (q, v) in [(&mut self.speed, speed), (&mut self.height, height), (&mut self.fear, fear), (&mut self.arousal, arousal)] {
            q.push_back(v);
            if q.len() > Self::CAP {
                q.pop_front();
            }
        }
    }
    pub fn clear(&mut self) {
        self.speed.clear();
        self.height.clear();
        self.fear.clear();
        self.arousal.clear();
    }
}

/// One morphology parameter as shown in the sliders.
#[derive(Clone)]
pub struct ParamRow {
    pub path: String,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub value: f32,
    pub doc: String,
}

#[derive(Default)]
pub struct ParamCache {
    /// (creature id, head revision id)
    pub key: (String, String),
    /// (part id, part kind, rows). For a generated creature these are the generator's groups:
    /// (`genome`, `shape`) and (`material`, `material`).
    pub parts: Vec<(String, String, Vec<ParamRow>)>,
    /// The creature is generated: `parts` holds generator groups, not morphology parts.
    pub generated: bool,
}

#[derive(Clone)]
pub struct RevRow {
    pub id: String,
    pub seq: u64,
    pub message: String,
    pub changed: Vec<String>,
    pub is_head: bool,
}

#[derive(Default)]
pub struct RevCache {
    pub key: (String, String, usize),
    pub rows: Vec<RevRow>,
}

pub struct RefState {
    pub path: String,
    pub set: String,
    pub view: String,
    pub eval: Option<Value>,
    pub fit: Option<Value>,
    pub compare: Compare,
    pub window_open: bool,
    pub textures: BTreeMap<String, egui::TextureHandle>,
}

impl Default for RefState {
    fn default() -> Self {
        Self {
            path: String::new(),
            set: String::new(),
            view: String::new(),
            eval: None,
            fit: None,
            compare: Compare::SideBySide,
            window_open: false,
            textures: BTreeMap::new(),
        }
    }
}

pub struct TimelineState {
    pub window_secs: f32,
    /// How far the right edge lags behind the current tick.
    pub offset_ticks: f32,
    pub show_steps: bool,
    pub selected: Option<TraceEvent>,
}

impl Default for TimelineState {
    fn default() -> Self {
        Self { window_secs: 20.0, offset_ticks: 0.0, show_steps: false, selected: None }
    }
}

pub struct UiState {
    pub selected: Option<String>,
    pub load_path: String,
    pub follow: bool,
    pub armed: Option<Armed>,
    /// Last status line and whether it is an error.
    pub status: Option<(String, bool)>,
    pub pending: Vec<Pending>,
    pub cam: CamInput,
    /// Size in pixels the viewport texture should have, from the previous layout.
    pub vp_px: [u32; 2],
    pub vp_tex: Option<egui::TextureId>,
    pub edits: BTreeMap<String, Edit>,
    pub edit_errors: BTreeMap<String, String>,
    pub last_apply: Option<Value>,
    pub explain: Value,
    pub explain_frame: u64,
    pub explain_creature: String,
    pub plots: Plots,
    pub params: ParamCache,
    pub revs: RevCache,
    pub frame: u64,
    pub tab: Tab,
    pub timeline: TimelineState,
    pub trace_filter: String,
    pub logs: Value,
    pub logs_at: Option<Instant>,
    pub reference: RefState,
    pub gen: crate::gen_panels::GenPanels,
    pub counter: u32,
    pub fps: f32,
}

impl UiState {
    pub fn new() -> Self {
        Self {
            selected: None,
            load_path: "creatures/tansy.json".into(),
            follow: true,
            armed: None,
            status: None,
            pending: Vec::new(),
            cam: CamInput::default(),
            vp_px: [0, 0],
            vp_tex: None,
            edits: BTreeMap::new(),
            edit_errors: BTreeMap::new(),
            last_apply: None,
            explain: Value::Null,
            explain_frame: 0,
            explain_creature: String::new(),
            plots: Plots::default(),
            params: ParamCache::default(),
            revs: RevCache::default(),
            frame: 0,
            tab: Tab::Timeline,
            timeline: TimelineState::default(),
            trace_filter: String::new(),
            logs: Value::Null,
            logs_at: None,
            reference: RefState::default(),
            gen: crate::gen_panels::GenPanels::default(),
            counter: 0,
            fps: 0.0,
        }
    }

    /// Queue a call.
    pub fn act(&mut self, method: &str, params: Value) {
        self.pending.push(Pending { method: method.to_string(), params, tag: Tag::None });
    }

    pub fn act_tagged(&mut self, method: &str, params: Value, tag: Tag) {
        self.pending.push(Pending { method: method.to_string(), params, tag });
    }

    pub fn ok(&mut self, text: impl Into<String>) {
        self.status = Some((text.into(), false));
    }

    pub fn err(&mut self, text: impl Into<String>) {
        let t = text.into();
        tracing::warn!("{t}");
        self.status = Some((t, true));
    }

    /// A slider whose value is applied through `make`, throttled while dragging.
    #[allow(clippy::too_many_arguments)]
    pub fn slider(&mut self, ui: &mut egui::Ui, key: &str, live: f32, range: (f32, f32), label: &str, hover: &str, make: &dyn Fn(f32) -> (String, Value)) {
        let mut v = self.edits.get(key).map(|e| e.value[0]).unwrap_or(live);
        let mut resp = ui.add(egui::Slider::new(&mut v, range.0..=range.1).text(label));
        if !hover.is_empty() {
            resp = resp.on_hover_text(hover);
        }
        let now = Instant::now();
        if resp.changed() {
            let e = self.edits.entry(key.to_string()).or_insert(Edit { value: [v, 0.0, 0.0], dirty: false, last_sent: now - THROTTLE, touched: now });
            e.value[0] = v;
            e.dirty = true;
            e.touched = now;
        }
        let dragging = resp.dragged();
        let mut send = None;
        if let Some(e) = self.edits.get_mut(key) {
            if e.dirty && (!dragging || e.last_sent.elapsed() >= THROTTLE) {
                send = Some(e.value[0]);
                e.dirty = false;
                e.last_sent = now;
            }
        }
        if let Some(v) = send {
            let (m, p) = make(v);
            self.act_tagged(&m, p, Tag::Edit(key.to_string()));
        }
        if let Some(e) = self.edits.get(key) {
            if !e.dirty && !dragging && e.touched.elapsed() > Duration::from_millis(250) {
                self.edits.remove(key);
            }
        }
        if let Some(err) = self.edit_errors.get(key) {
            ui.colored_label(egui::Color32::from_rgb(235, 90, 80), err.as_str());
        }
    }

    /// A colour button applied through `make`, throttled like a slider.
    pub fn color(&mut self, ui: &mut egui::Ui, key: &str, live: [f32; 3], label: &str, make: &dyn Fn([f32; 3]) -> (String, Value)) {
        let mut c = self.edits.get(key).map(|e| e.value).unwrap_or(live);
        let changed = ui
            .horizontal(|ui| {
                let r = ui.color_edit_button_rgb(&mut c).changed();
                ui.label(label);
                r
            })
            .inner;
        let now = Instant::now();
        if changed {
            let e = self.edits.entry(key.to_string()).or_insert(Edit { value: c, dirty: false, last_sent: now - THROTTLE, touched: now });
            e.value = c;
            e.dirty = true;
            e.touched = now;
        }
        let mut send = None;
        if let Some(e) = self.edits.get_mut(key) {
            if e.dirty && e.last_sent.elapsed() >= THROTTLE {
                send = Some(e.value);
                e.dirty = false;
                e.last_sent = now;
            }
        }
        if let Some(v) = send {
            let (m, p) = make(v);
            self.act_tagged(&m, p, Tag::Edit(key.to_string()));
        }
        if let Some(e) = self.edits.get(key) {
            if !e.dirty && e.touched.elapsed() > Duration::from_millis(600) {
                self.edits.remove(key);
            }
        }
        if let Some(err) = self.edit_errors.get(key) {
            ui.colored_label(egui::Color32::from_rgb(235, 90, 80), err.as_str());
        }
    }

    /// Handle the result of a call made for the UI.
    pub fn handle_result(&mut self, method: &str, tag: Tag, result: ToolResult) {
        match (result, tag) {
            (Err(e), tag) => {
                if let Tag::Edit(key) = &tag {
                    self.edits.remove(key);
                    self.edit_errors.insert(key.clone(), e.message.clone());
                }
                self.err(format!("{method}: {}", e.message));
            }
            (Ok(v), Tag::Edit(key)) => {
                self.edit_errors.remove(&key);
                if v.get("rebuilt").is_some() {
                    self.last_apply = Some(v);
                }
            }
            (Ok(v), Tag::Load) => {
                if let Some(id) = v["creature"].as_str() {
                    self.selected = Some(id.to_string());
                    self.act("camera.set", json!({"view": "three_quarter", "creature": id}));
                    self.ok(format!("loaded `{id}`"));
                }
            }
            (Ok(v), Tag::Evaluate) => {
                self.reference.textures.clear();
                let score = v["score"].as_f64().unwrap_or(0.0);
                self.reference.eval = Some(v);
                self.reference.window_open = self.reference.compare != Compare::Off;
                self.ok(format!("reference evaluated, score {score:.3}"));
            }
            (Ok(v), Tag::Fit) => {
                self.reference.textures.clear();
                let id = v["candidate"].as_str().unwrap_or("?").to_string();
                self.reference.fit = Some(v);
                self.ok(format!("fit candidate `{id}` ready: retain or reject it"));
            }
            (Ok(v), Tag::Gen(slot, out)) => {
                self.gen.record(&slot, &out, v);
                self.ok(format!("{method}: ok"));
            }
            (Ok(v), Tag::None) => {
                if v.get("rebuilt").is_some() {
                    self.last_apply = Some(v.clone());
                }
                if let Some(notes) = v.get("migration_notes").and_then(|n| n.as_array()).filter(|a| !a.is_empty()) {
                    let text: Vec<String> = notes.iter().map(|n| n.as_str().map(String::from).unwrap_or_else(|| n.to_string())).collect();
                    self.ok(format!("{method}: {}", text.join("; ")));
                } else {
                    self.ok(format!("{method}: ok"));
                }
            }
        }
    }
}
