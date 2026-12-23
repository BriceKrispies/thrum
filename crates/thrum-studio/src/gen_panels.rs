//! Generator workspace: the studio's counterpart of the panels of the vendored `thrum-gen-studio`
//! (species and seed, development timeline, explain, anatomy, mesh, rig, material, animation,
//! diagnostics and critique). It is shown for a generated creature.
//!
//! Reads are tool calls made by [`refresh`] when the creature, its generator document or its head
//! revision changes, and by the Refresh button. Actions are queued with `UiState::act_tagged` and
//! run through `Session::call` after the frame. This module computes no generator results itself.
use crate::state::{Tag, UiState};
use crate::widgets::{clip, AMBER, DIM, RED};
use egui::{Button, CollapsingHeader, Color32, ComboBox, Grid, RichText, ScrollArea, TextEdit, Ui};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use thrum_sim::Creature;
use thrum_tools::Session;

/// How one event parameter is typed in the event form.
#[derive(Clone, Copy)]
enum Kind {
    Text,
    Float,
    Int,
}

/// (parameter name, default text, type).
type Param = (&'static str, &'static str, Kind);

/// The event kinds the vendored studio's event form offers, with the parameters each takes.
const EVENT_KINDS: [(&str, &[Param]); 10] = [
    ("time_advance", &[("ticks", "50", Kind::Int)]),
    ("growth", &[("amount", "0.1", Kind::Float)]),
    ("nutrition", &[("quality", "1.0", Kind::Float), ("duration", "50", Kind::Int)]),
    ("environment", &[("factor", "cold", Kind::Text), ("intensity", "0.5", Kind::Float), ("duration", "50", Kind::Int)]),
    ("activity", &[("activity", "swimming", Kind::Text), ("intensity", "0.5", Kind::Float), ("duration", "50", Kind::Int)]),
    ("injury", &[("target", "torso", Kind::Text), ("injury", "scar", Kind::Text), ("severity", "0.5", Kind::Float)]),
    ("recovery", &[("injury_id", "", Kind::Text), ("amount", "0.1", Kind::Float)]),
    ("conditioning", &[("behavior", "bold", Kind::Text), ("strength", "0.5", Kind::Float)]),
    ("cosmetic", &[("target", "torso", Kind::Text), ("cosmetic", "marking", Kind::Text), ("color", "#3060d0", Kind::Text), ("size", "0.03", Kind::Float)]),
    ("rare_activation", &[("feature", "", Kind::Text)]),
];

/// Result slots whose command writes a creature document; their `out` becomes the last document.
const DOCUMENT_SLOTS: [&str; 5] = ["generate", "advance", "rewind", "branch", "event"];

/// Mesh statistics shown from `mesh.stats`: (label, JSON pointer).
const MESH_ROWS: [(&str, &str); 13] = [
    ("valid", "/valid"),
    ("vertices", "/report/vertices"),
    ("triangles", "/report/triangles"),
    ("components", "/report/connected_components"),
    ("non-manifold edges", "/report/non_manifold_edges"),
    ("boundary edges", "/report/boundary_edges"),
    ("degenerate triangles", "/report/degenerate_triangles"),
    ("self-intersections", "/report/self_intersections"),
    ("area m2", "/report/surface_area"),
    ("volume m3", "/report/volume"),
    ("rig bones", "/rig/bones"),
    ("geometry hash", "/geometry_hash"),
    ("rig hash", "/rig_hash"),
];

const NO_DOCUMENT: &str = "This creature has no saved generator document, so the runtime commands have nothing to read. Generate a document below.";

/// A row of the findings table.
#[derive(Clone)]
struct Finding {
    source: String,
    severity: String,
    code: String,
    message: String,
}

/// The generator panels' cached reads and last action results.
pub struct GenPanels {
    /// (creature id, generator document, head revision) that the cached reads describe.
    key: Option<(String, String, String)>,
    /// Failures of the reads of the current key.
    errors: Vec<String>,
    /// `gen.inspect` of the document, all sections.
    inspect: Value,
    /// `gen.timeline` of the document.
    timeline: Value,
    /// `anatomy.nodes` of the document (through `gen.command`).
    anatomy: Value,
    /// `animation.info` of the document (through `gen.command`).
    animation: Value,
    /// `creature.definition` of the live creature, used to build a loadable copy.
    definition: Value,
    /// The `generator` section of `creature.inspect`.
    creature_diag: Value,
    species: Vec<String>,
    species_loaded: bool,
    species_pick: String,
    seed: String,
    advance_ticks: String,
    rewind_tick: String,
    branch_label: String,
    branch_at: String,
    allow_reorder: bool,
    event_kind: usize,
    event_fields: BTreeMap<String, String>,
    explain_param: String,
    selected_tick: Option<u64>,
    anim_clip: String,
    anim_time: String,
    mesh_quality: String,
    /// Latest result of each action or button, by slot name. Document results carry `studio_out`.
    results: BTreeMap<String, Value>,
    /// Output-relative path of the last document a generator action wrote.
    last_doc: Option<String>,
}

impl Default for GenPanels {
    fn default() -> Self {
        Self {
            key: None,
            errors: Vec::new(),
            inspect: Value::Null,
            timeline: Value::Null,
            anatomy: Value::Null,
            animation: Value::Null,
            definition: Value::Null,
            creature_diag: Value::Null,
            species: Vec::new(),
            species_loaded: false,
            species_pick: String::new(),
            seed: "0".into(),
            advance_ticks: "50".into(),
            rewind_tick: String::new(),
            branch_label: "branch".into(),
            branch_at: String::new(),
            allow_reorder: false,
            event_kind: 0,
            event_fields: BTreeMap::new(),
            explain_param: String::new(),
            selected_tick: None,
            anim_clip: String::new(),
            anim_time: "0".into(),
            mesh_quality: "medium".into(),
            results: BTreeMap::new(),
            last_doc: None,
        }
    }
}

impl GenPanels {
    /// Keep the result of a generator action. `out` is the output-relative path the action was
    /// asked to write, or empty.
    pub fn record(&mut self, slot: &str, out: &str, mut value: Value) {
        if !out.is_empty() {
            if let Some(map) = value.as_object_mut() {
                map.insert("studio_out".into(), json!(out));
            }
            if DOCUMENT_SLOTS.contains(&slot) {
                self.last_doc = Some(out.to_string());
            }
        }
        self.results.insert(slot.to_string(), value);
    }
}

/// One queued call: the tool, its parameters and how to file its result.
struct Action {
    method: &'static str,
    params: Value,
    tag: Tag,
}

fn gen_action(actions: &mut Vec<Action>, method: &'static str, params: Value, slot: &str, out: &str) {
    actions.push(Action { method, params, tag: Tag::Gen(slot.to_string(), out.to_string()) });
}

/// A runtime command through `gen.command`.
fn command(actions: &mut Vec<Action>, name: &str, params: Value, slot: &str, out: &str) {
    gen_action(actions, "gen.command", json!({"name": name, "params": params}), slot, out);
}

/// Output-relative path for a generator action's document or image.
fn out_rel(stem: &str, frame: u64, ext: &str) -> String {
    format!("generator/{stem}-{frame}.{ext}")
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn severity_color(severity: &str) -> Color32 {
    let s = severity.to_lowercase();
    if s.contains("error") {
        RED
    } else if s.contains("warn") {
        AMBER
    } else {
        DIM
    }
}

/// Walk a result and collect every object that has a `code` and a `message`.
fn collect_findings(source: &str, v: &Value, out: &mut Vec<Finding>) {
    match v {
        Value::Array(items) => {
            for item in items {
                collect_findings(source, item, out);
            }
        }
        Value::Object(map) => {
            let code = map.get("code").and_then(Value::as_str);
            let message = map.get("message").and_then(Value::as_str);
            if let (Some(code), Some(message)) = (code, message) {
                let severity = map.get("severity").or_else(|| map.get("level")).map(text).unwrap_or_default();
                out.push(Finding { source: source.to_string(), severity, code: code.to_string(), message: message.to_string() });
                return;
            }
            for item in map.values() {
                collect_findings(source, item, out);
            }
        }
        _ => {}
    }
}

/// A read through the studio's quiet tool path. A failure is kept for the panel and yields null.
fn read(s: &mut Session, errors: &mut Vec<String>, method: &str, params: Value) -> Value {
    match crate::app::quiet_result(s, method, params) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("{method}: {}", e.message));
            Value::Null
        }
    }
}

/// Re-read the generator data when the creature, its document or its head revision changes.
/// Called once per frame before the panels draw; it issues calls only on a change.
pub fn refresh(s: &mut Session, st: &mut UiState) {
    let Some(id) = st.selected.clone() else { return };
    let Some((doc, head)) =
        s.world.creature(&id).and_then(|c| c.def.generator.as_ref().map(|g| (g.document.clone().unwrap_or_default(), c.revisions.head().id.clone())))
    else {
        st.gen.key = None;
        return;
    };
    let key = (id.clone(), doc.clone(), head);
    if st.gen.key.as_ref() == Some(&key) {
        return;
    }
    st.gen.key = Some(key);
    let mut errors = Vec::new();
    if !st.gen.species_loaded {
        let list = read(s, &mut errors, "gen.species_list", json!({}));
        st.gen.species = list["species"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str().map(str::to_string)).collect()).unwrap_or_default();
        if st.gen.species_pick.is_empty() {
            st.gen.species_pick = st.gen.species.first().cloned().unwrap_or_default();
        }
        st.gen.species_loaded = true;
    }
    if doc.is_empty() {
        st.gen.inspect = Value::Null;
        st.gen.timeline = Value::Null;
        st.gen.anatomy = Value::Null;
        st.gen.animation = Value::Null;
    } else {
        st.gen.inspect = read(s, &mut errors, "gen.inspect", json!({"creature": doc}));
        st.gen.timeline = read(s, &mut errors, "gen.timeline", json!({"creature": doc}));
        st.gen.anatomy = read(s, &mut errors, "gen.command", json!({"name": "anatomy.nodes", "params": {"creature": doc}}));
        st.gen.animation = read(s, &mut errors, "gen.command", json!({"name": "animation.info", "params": {"creature": doc}}));
    }
    let inspected = read(s, &mut errors, "creature.inspect", json!({"creature": id}));
    st.gen.creature_diag = inspected["generator"].clone();
    st.gen.definition = read(s, &mut errors, "creature.definition", json!({"creature": id}));
    st.gen.errors = errors;
}

/// The Generator workspace for a generated creature.
pub fn show(ui: &mut Ui, s: &Session, c: &Creature, st: &mut UiState) {
    let doc = c.def.generator.as_ref().and_then(|g| g.document.clone()).unwrap_or_default();
    let mut actions: Vec<Action> = Vec::new();
    ui.horizontal(|ui| {
        if ui.button("Refresh").on_hover_text("Read the generator data again").clicked() {
            st.gen.key = None;
            st.gen.species_loaded = false;
        }
        let shown = if doc.is_empty() { "no saved generator document".to_string() } else { doc.clone() };
        ui.colored_label(DIM, clip(&shown, 60)).on_hover_text(&shown);
    });
    for e in &st.gen.errors {
        ui.colored_label(AMBER, clip(e, 110)).on_hover_text(e);
    }

    CollapsingHeader::new("Species and seed").id_salt("gen_species").default_open(true).show(ui, |ui| species_section(ui, s, st, &mut actions));
    CollapsingHeader::new("Development timeline").id_salt("gen_timeline").default_open(true).show(ui, |ui| timeline_section(ui, st, &doc, &mut actions));
    CollapsingHeader::new("Explain").id_salt("gen_explain").default_open(false).show(ui, |ui| explain_section(ui, st, &doc, &mut actions));
    CollapsingHeader::new("Anatomy and mesh").id_salt("gen_anatomy").default_open(false).show(ui, |ui| anatomy_section(ui, st, &doc, &mut actions));
    CollapsingHeader::new("Material").id_salt("gen_material").default_open(false).show(ui, |ui| material_section(ui, st, &doc, &mut actions));
    CollapsingHeader::new("Animation").id_salt("gen_animation").default_open(false).show(ui, |ui| animation_section(ui, st, &doc, &mut actions));
    CollapsingHeader::new("Diagnostics and critique")
        .id_salt("gen_diagnostics")
        .default_open(false)
        .show(ui, |ui| diagnostics_section(ui, st, &doc, &mut actions));

    for a in actions {
        st.act_tagged(a.method, a.params, a.tag);
    }
}

fn species_section(ui: &mut Ui, s: &Session, st: &mut UiState, actions: &mut Vec<Action>) {
    let names = st.gen.species.clone();
    ui.horizontal(|ui| {
        ui.label("Species");
        let shown = if st.gen.species_pick.is_empty() { "choose".to_string() } else { st.gen.species_pick.clone() };
        ComboBox::from_id_salt("gen_species_pick").selected_text(shown).show_ui(ui, |ui| {
            for name in &names {
                if ui.selectable_label(&st.gen.species_pick == name, name).clicked() {
                    st.gen.species_pick = name.clone();
                }
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label("Seed");
        ui.add(TextEdit::singleline(&mut st.gen.seed).desired_width(120.0));
        if ui.button("Random").on_hover_text("A seed derived from the frame counter").clicked() {
            st.gen.seed = (st.frame.wrapping_mul(2_654_435_761) % 1_000_000).to_string();
        }
    });
    let out = out_rel("generate", st.frame, "json");
    let seed = st.gen.seed.trim().parse::<u64>().ok();
    let species = st.gen.species_pick.clone();
    ui.horizontal(|ui| {
        let ready = seed.is_some() && !species.is_empty();
        if ui.add_enabled(ready, Button::new("Generate")).on_hover_text("gen.generate, stored in the output directory").clicked() {
            if let Some(seed) = seed {
                gen_action(actions, "gen.generate", json!({"species": species, "seed": seed, "out": out.clone()}), "generate", &out);
            }
        }
        if seed.is_none() {
            ui.colored_label(AMBER, "the seed must be an unsigned whole number");
        }
    });
    if let Some(last) = st.gen.last_doc.clone() {
        ui.separator();
        let definition = st.gen.definition.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("last document: {last}")).monospace().size(11.0));
            if ui
                .add_enabled(!definition.is_null(), Button::new("Load as creature"))
                .on_hover_text("Create a creature from this document, under a new id")
                .clicked()
            {
                match load_definition(s, &definition, &last, &st.frame.to_string()) {
                    Some(def) => actions.push(Action { method: "creature.create", params: json!({"def": def}), tag: Tag::Load }),
                    None => st.err("the creature definition is not available to load"),
                }
            }
        });
    }
}

/// A copy of the live definition whose generator document is `out_rel`, under a new id.
fn load_definition(s: &Session, definition: &Value, out_rel: &str, suffix: &str) -> Option<Value> {
    let mut def = definition.clone();
    let base = def.get("id")?.as_str()?.to_string();
    let full = s.out_dir.join(out_rel);
    let doc = full.strip_prefix(&s.root_dir).map(|p| p.to_path_buf()).unwrap_or_else(|_| full.clone());
    let doc_text = doc.to_string_lossy().replace('\\', "/");
    let map = def.as_object_mut()?;
    map.insert("id".into(), json!(format!("{base}~{suffix}")));
    let generator = map.get_mut("generator")?.as_object_mut()?;
    generator.insert("document".into(), json!(doc_text));
    Some(def)
}

fn timeline_section(ui: &mut Ui, st: &mut UiState, doc: &str, actions: &mut Vec<Action>) {
    if doc.is_empty() {
        ui.colored_label(DIM, NO_DOCUMENT);
        return;
    }
    let entries: Vec<Value> = st.gen.timeline["timeline"].as_array().cloned().unwrap_or_default();
    ui.label(RichText::new(format!("{} events", entries.len())).strong());
    ScrollArea::vertical().id_salt("gen_timeline_scroll").max_height(180.0).show(ui, |ui| {
        Grid::new("gen_timeline").striped(true).spacing([10.0, 2.0]).show(ui, |ui| {
            for h in ["tick", "event", "changes", "features activated"] {
                ui.label(RichText::new(h).color(DIM));
            }
            ui.end_row();
            for e in &entries {
                let tick = e["tick"].as_u64();
                let selected = tick.is_some() && st.gen.selected_tick == tick;
                if ui.selectable_label(selected, text(&e["tick"])).on_hover_text("select this tick for rewind and branch").clicked() {
                    st.gen.selected_tick = tick;
                    if let Some(t) = tick {
                        st.gen.rewind_tick = t.to_string();
                    }
                }
                ui.label(text(&e["type"]));
                ui.label(e["phenotype_changes"].as_object().map_or(0, |m| m.len()).to_string());
                let features: Vec<String> = e["features_activated"].as_array().map(|a| a.iter().map(text).collect()).unwrap_or_default();
                let joined = features.join(", ");
                ui.label(clip(&joined, 60)).on_hover_text(&joined);
                ui.end_row();
            }
        });
    });
    if let Some(t) = st.gen.selected_tick {
        if let Some(e) = entries.iter().find(|e| e["tick"].as_u64() == Some(t)) {
            ui.label(RichText::new(format!("tick {t}: phenotype changes")).strong());
            if let Some(changes) = e["phenotype_changes"].as_object() {
                Grid::new("gen_timeline_changes").striped(true).num_columns(2).show(ui, |ui| {
                    for (k, v) in changes {
                        ui.label(RichText::new(k).color(DIM));
                        ui.label(clip(&text(v), 90)).on_hover_text(text(v));
                        ui.end_row();
                    }
                });
            }
        }
    }

    ui.separator();
    let out = out_rel("advance", st.frame, "json");
    let ticks = st.gen.advance_ticks.trim().parse::<u64>().ok();
    ui.horizontal(|ui| {
        ui.label("advance");
        ui.add(TextEdit::singleline(&mut st.gen.advance_ticks).desired_width(70.0));
        ui.label("ticks");
        if ui.add_enabled(ticks.is_some(), Button::new("Advance")).clicked() {
            if let Some(n) = ticks {
                gen_action(actions, "gen.advance", json!({"creature": doc, "ticks": n, "out": out.clone()}), "advance", &out);
            }
        }
    });

    let out = out_rel("rewind", st.frame, "json");
    let rewind = st.gen.rewind_tick.trim().parse::<u64>().ok();
    ui.horizontal(|ui| {
        ui.label("rewind to tick");
        ui.add(TextEdit::singleline(&mut st.gen.rewind_tick).desired_width(70.0));
        if ui.add_enabled(rewind.is_some(), Button::new("Rewind")).on_hover_text("Produce the creature as it was at this tick").clicked() {
            if let Some(t) = rewind {
                gen_action(actions, "gen.rewind", json!({"creature": doc, "tick": t, "out": out.clone()}), "rewind", &out);
            }
        }
    });

    let out = out_rel("branch", st.frame, "json");
    let at = if st.gen.branch_at.trim().is_empty() { Some(None) } else { st.gen.branch_at.trim().parse::<u64>().ok().map(Some) };
    ui.horizontal(|ui| {
        ui.label("branch");
        ui.add(TextEdit::singleline(&mut st.gen.branch_label).desired_width(90.0)).on_hover_text("label of the new history");
        ui.label("at tick");
        ui.add(TextEdit::singleline(&mut st.gen.branch_at).desired_width(70.0)).on_hover_text("empty for the current tick");
        let ready = at.is_some() && !st.gen.branch_label.trim().is_empty();
        if ui.add_enabled(ready, Button::new("Branch")).clicked() {
            if let Some(at_tick) = at {
                let mut params = json!({"creature": doc, "label": st.gen.branch_label.trim(), "out": out.clone()});
                if let Some(t) = at_tick {
                    params["at_tick"] = json!(t);
                }
                gen_action(actions, "gen.branch", params, "branch", &out);
            }
        }
    });

    ui.separator();
    ui.label(RichText::new("Append event").strong());
    let k = st.gen.event_kind % EVENT_KINDS.len();
    let (kind, params) = EVENT_KINDS[k];
    ui.horizontal_wrapped(|ui| {
        ComboBox::from_id_salt("gen_event_kind").selected_text(kind).show_ui(ui, |ui| {
            for (i, (name, _)) in EVENT_KINDS.iter().enumerate() {
                if ui.selectable_label(k == i, *name).clicked() {
                    st.gen.event_kind = i;
                }
            }
        });
        for &(key, default, _) in params {
            let v = st.gen.event_fields.entry(key.to_string()).or_insert_with(|| default.to_string());
            ui.add(TextEdit::singleline(v).desired_width(80.0)).on_hover_text(key);
        }
    });
    ui.checkbox(&mut st.gen.allow_reorder, "allow events before the current tick");
    let event = build_event(kind, params, &st.gen.event_fields);
    ui.horizontal(|ui| {
        match &event {
            Ok(_) => {}
            Err(e) => {
                ui.colored_label(AMBER, e);
            }
        }
        let out = out_rel("event", st.frame, "json");
        if ui.add_enabled(event.is_ok(), Button::new("Append event")).clicked() {
            if let Ok(ev) = &event {
                let mut params = json!({"creature": doc, "events": [ev.clone()], "out": out.clone()});
                if st.gen.allow_reorder {
                    params["allow_reorder"] = json!(true);
                }
                gen_action(actions, "gen.event_append", params, "event", &out);
            }
        }
    });
    result_line(ui, st, "event");
}

/// The event as `{ "type", "params" }`, from the form's text fields.
fn build_event(kind: &str, params: &[Param], fields: &BTreeMap<String, String>) -> Result<Value, String> {
    let mut map = Map::new();
    for &(key, default, how) in params {
        let raw = fields.get(key).map(String::as_str).unwrap_or(default).trim();
        let value = match how {
            Kind::Text => json!(raw),
            Kind::Float => {
                let f = raw.parse::<f64>().ok().filter(|f| f.is_finite()).ok_or_else(|| format!("{key} must be a number"))?;
                json!(f)
            }
            Kind::Int => json!(raw.parse::<u64>().map_err(|_| format!("{key} must be a whole number"))?),
        };
        map.insert(key.to_string(), value);
    }
    Ok(json!({"type": kind, "params": map}))
}

fn explain_section(ui: &mut Ui, st: &mut UiState, doc: &str, actions: &mut Vec<Action>) {
    if doc.is_empty() {
        ui.colored_label(DIM, NO_DOCUMENT);
        return;
    }
    let ids = phenotype_ids(&st.gen.inspect);
    ui.horizontal(|ui| {
        ui.label("parameter");
        ui.add(TextEdit::singleline(&mut st.gen.explain_param).desired_width(200.0).hint_text("phenotype id"));
        ComboBox::from_id_salt("gen_explain_pick").selected_text("pick").show_ui(ui, |ui| {
            for id in &ids {
                if ui.selectable_label(&st.gen.explain_param == id, id).clicked() {
                    st.gen.explain_param = id.clone();
                }
            }
        });
    });
    let param = st.gen.explain_param.trim().to_string();
    if ui.add_enabled(!param.is_empty(), Button::new("Explain")).on_hover_text("gen.explain: contributions to this parameter").clicked() {
        gen_action(actions, "gen.explain", json!({"creature": doc, "param": param}), "explain", "");
    }
    let Some(v) = st.gen.results.get("explain").cloned() else { return };
    ui.separator();
    let rows = ["contributions", "ledger", "entries"].iter().find_map(|k| v[*k].as_array().cloned());
    match rows {
        Some(rows) => {
            Grid::new("gen_explain_rows").striped(true).spacing([10.0, 2.0]).show(ui, |ui| {
                for row in &rows {
                    let line = match row.as_object() {
                        Some(map) => map.iter().map(|(k, v)| format!("{k}={}", text(v))).collect::<Vec<_>>().join("  "),
                        None => text(row),
                    };
                    ui.label(clip(&line, 150)).on_hover_text(&line);
                    ui.end_row();
                }
            });
        }
        None => json_block(ui, "gen_explain_json", &v),
    }
}

/// Ids of the phenotype parameters in an inspect result (an object keyed by id, or a list).
fn phenotype_ids(inspect: &Value) -> Vec<String> {
    match &inspect["phenotype"] {
        Value::Object(map) => map.keys().cloned().collect(),
        Value::Array(items) => items.iter().filter_map(|e| e["id"].as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

fn anatomy_section(ui: &mut Ui, st: &mut UiState, doc: &str, actions: &mut Vec<Action>) {
    if doc.is_empty() {
        ui.colored_label(DIM, NO_DOCUMENT);
        return;
    }
    let nodes: Vec<Value> = st.gen.anatomy["nodes"].as_array().cloned().unwrap_or_default();
    if nodes.is_empty() {
        ui.colored_label(DIM, "No anatomy nodes.");
    } else {
        let mut children: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut roots = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            match n["parent"].as_str() {
                Some(p) => children.entry(p.to_string()).or_default().push(i),
                None => roots.push(i),
            }
        }
        ScrollArea::vertical().id_salt("gen_anatomy_tree").max_height(220.0).show(ui, |ui| {
            for root in roots {
                anatomy_tree(ui, &nodes, &children, root);
            }
        });
    }

    ui.separator();
    let quality = st.gen.mesh_quality.clone();
    ui.horizontal(|ui| {
        ComboBox::from_id_salt("gen_mesh_quality").selected_text(quality.clone()).show_ui(ui, |ui| {
            for q in ["low", "medium", "high"] {
                if ui.selectable_label(st.gen.mesh_quality == q, q).clicked() {
                    st.gen.mesh_quality = q.to_string();
                }
            }
        });
        if ui.button("Measure mesh").on_hover_text("mesh.stats: geometry, rig and skin measures").clicked() {
            command(actions, "mesh.stats", json!({"creature": doc, "quality": quality}), "mesh", "");
        }
    });
    if let Some(m) = st.gen.results.get("mesh") {
        Grid::new("gen_mesh_stats").striped(true).num_columns(2).show(ui, |ui| {
            for (label, pointer) in MESH_ROWS {
                ui.label(RichText::new(label).color(DIM));
                ui.label(m.pointer(pointer).map(text).unwrap_or_else(|| "-".into()));
                ui.end_row();
            }
        });
    }

    ui.separator();
    ui.label(RichText::new("Debug images").strong());
    ui.colored_label(DIM, "Rendered by the runtime into the output directory; the path is shown.");
    ui.horizontal_wrapped(|ui| {
        for (label, overlays, slot) in [
            ("Render mesh, skeleton and joint axes", "wireframe,skeleton,joint_axes", "render-mesh"),
            ("Render normals and contacts", "normals,contacts", "render-contacts"),
        ] {
            if ui.button(label).clicked() {
                let out = out_rel(slot, st.frame, "png");
                command(actions, "render", json!({"creature": doc, "out": out.clone(), "overlays": overlays}), slot, &out);
            }
        }
    });
    result_line(ui, st, "render-mesh");
    result_line(ui, st, "render-contacts");
    if !st.gen.inspect["rig"].is_null() {
        CollapsingHeader::new("Rig").id_salt("gen_rig").default_open(false).show(ui, |ui| json_block(ui, "gen_rig_json", &st.gen.inspect["rig"]));
    }
}

fn anatomy_tree(ui: &mut Ui, nodes: &[Value], children: &BTreeMap<String, Vec<usize>>, index: usize) {
    let node = &nodes[index];
    let id = node["id"].as_str().unwrap_or("?");
    let length = node["length_m"].as_f64().unwrap_or(0.0);
    ui.label(format!("{id}  [{} / {}]  {length:.2} m", text(&node["kind"]), text(&node["role"])));
    if let Some(kids) = children.get(id) {
        ui.indent(id, |ui| {
            for &k in kids {
                anatomy_tree(ui, nodes, children, k);
            }
        });
    }
}

fn material_section(ui: &mut Ui, st: &mut UiState, doc: &str, actions: &mut Vec<Action>) {
    if doc.is_empty() {
        ui.colored_label(DIM, NO_DOCUMENT);
        return;
    }
    let m = st.gen.inspect["material"].clone();
    if m.is_null() {
        ui.colored_label(DIM, "No material data in the inspection.");
    } else {
        Grid::new("gen_material").striped(true).num_columns(2).show(ui, |ui| {
            let pattern = format!("{} scale {} contrast {}", text(&m["pattern"]["kind"]), text(&m["pattern"]["scale"]), text(&m["pattern"]["contrast"]));
            let rows = [
                ("palette", text(&m["palette"])),
                ("pattern", pattern),
                ("surface", text(&m["surface"])),
                ("coat", text(&m["coat"])),
                ("greying", text(&m["greying"])),
                ("sheen", text(&m["sheen"])),
                ("roughness", text(&m["roughness"])),
                ("base", text(&m["base"])),
                ("belly", text(&m["belly"])),
                ("accent", text(&m["accent"])),
                ("feature", text(&m["feature"])),
                ("eye", text(&m["eye"])),
            ];
            for (k, v) in rows {
                ui.label(RichText::new(k).color(DIM));
                ui.label(clip(&v, 60)).on_hover_text(&v);
                ui.end_row();
            }
        });
        let marks: Vec<String> = m["marks"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|mk| {
                        format!(
                            "{} on {} size {} strength {} {}",
                            text(&mk["kind"]),
                            text(&mk["node"]),
                            text(&mk["size"]),
                            text(&mk["strength"]),
                            text(&mk["color"])
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !marks.is_empty() {
            ui.label(RichText::new(format!("Marks ({})", marks.len())).strong());
            for line in marks {
                ui.label(RichText::new(line).small());
            }
        }
    }
    ui.separator();
    let out = out_rel("render-material", st.frame, "png");
    if ui.button("Render material view").on_hover_text("render: plain view of the material").clicked() {
        command(actions, "render", json!({"creature": doc, "out": out.clone()}), "render-material", &out);
    }
    result_line(ui, st, "render-material");
}

fn animation_section(ui: &mut Ui, st: &mut UiState, doc: &str, actions: &mut Vec<Action>) {
    if doc.is_empty() {
        ui.colored_label(DIM, NO_DOCUMENT);
        return;
    }
    let clips: Vec<Value> = st.gen.animation["animations"].as_array().cloned().unwrap_or_default();
    if clips.is_empty() {
        ui.colored_label(DIM, "No animation clips reported.");
    } else {
        Grid::new("gen_clips").striped(true).spacing([10.0, 2.0]).show(ui, |ui| {
            for h in ["clip", "stride m", "cycle s", "speed m/s", "duty"] {
                ui.label(RichText::new(h).color(DIM));
            }
            ui.end_row();
            for e in &clips {
                let name = text(&e["animation"]);
                if ui.selectable_label(st.gen.anim_clip == name, &name).clicked() {
                    st.gen.anim_clip = name.clone();
                }
                let g = &e["gait"];
                ui.label(format!("{:.3}", g["stride_length"].as_f64().unwrap_or(0.0)));
                ui.label(format!("{:.3}", g["cycle_seconds"].as_f64().unwrap_or(0.0)));
                ui.label(format!("{:.3}", g["speed"].as_f64().unwrap_or(0.0)));
                ui.label(format!("{:.2}", g["duty"].as_f64().unwrap_or(0.0)));
                ui.end_row();
            }
        });
    }
    if !st.gen.inspect["animation"].is_null() {
        CollapsingHeader::new("Animation inspection").id_salt("gen_anim_inspect").default_open(false).show(ui, |ui| {
            json_block(ui, "gen_anim_json", &st.gen.inspect["animation"]);
        });
    }
    ui.separator();
    let time = st.gen.anim_time.trim().parse::<f64>().ok().filter(|t| t.is_finite());
    let clip_name = st.gen.anim_clip.trim().to_string();
    ui.horizontal(|ui| {
        ui.label("clip");
        ui.add(TextEdit::singleline(&mut st.gen.anim_clip).desired_width(120.0));
        ui.label("time s");
        ui.add(TextEdit::singleline(&mut st.gen.anim_time).desired_width(60.0));
        let ready = time.is_some() && !clip_name.is_empty();
        if ui.add_enabled(ready, Button::new("Render frame")).on_hover_text("render at this clip and time").clicked() {
            if let Some(t) = time {
                let out = out_rel("render-frame", st.frame, "png");
                command(actions, "render", json!({"creature": doc, "out": out.clone(), "animation": clip_name, "time": t}), "render-frame", &out);
            }
        }
    });
    result_line(ui, st, "render-frame");
}

fn diagnostics_section(ui: &mut Ui, st: &mut UiState, doc: &str, actions: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(!doc.is_empty(), Button::new("Validate")).on_hover_text("validate: the creature's checks").clicked() {
            command(actions, "validate", json!({"creature": doc, "quality": "medium"}), "validate", "");
        }
        if ui.add_enabled(!doc.is_empty(), Button::new("Run QC")).on_hover_text("qc: five groups of checks, without a render").clicked() {
            command(actions, "qc", json!({"creature": doc, "render": false}), "qc", "");
        }
        if ui.add_enabled(!doc.is_empty(), Button::new("Critique")).on_hover_text("critique: needs a GPU adapter").clicked() {
            command(actions, "critique", json!({"creature": doc}), "critique", "");
        }
    });

    let mut rows = Vec::new();
    let mut items = Vec::new();
    collect_findings("creature", &st.gen.creature_diag["diagnostics"]["items"], &mut items);
    rows.append(&mut items);
    for slot in ["validate", "qc", "critique", "mesh"] {
        if let Some(v) = st.gen.results.get(slot) {
            collect_findings(slot, v, &mut rows);
        }
    }
    ui.label(RichText::new(format!("Findings ({})", rows.len())).strong());
    if rows.is_empty() {
        ui.colored_label(DIM, "No findings.");
    } else {
        ScrollArea::vertical().id_salt("gen_findings").max_height(260.0).show(ui, |ui| {
            Grid::new("gen_findings_grid").striped(true).spacing([10.0, 2.0]).show(ui, |ui| {
                for h in ["source", "severity", "code", "message"] {
                    ui.label(RichText::new(h).color(DIM));
                }
                ui.end_row();
                for f in rows.iter().take(300) {
                    ui.label(&f.source);
                    let sev = if f.severity.is_empty() { "-" } else { f.severity.as_str() };
                    ui.colored_label(severity_color(&f.severity), sev);
                    ui.label(&f.code);
                    ui.label(clip(&f.message, 90)).on_hover_text(&f.message);
                    ui.end_row();
                }
            });
        });
    }
    for slot in ["validate", "qc", "critique"] {
        result_line(ui, st, slot);
    }
}

/// The output path of a slot's last result, when it wrote one.
fn result_line(ui: &mut Ui, st: &UiState, slot: &str) {
    if let Some(out) = st.gen.results.get(slot).and_then(|v| v["studio_out"].as_str()) {
        ui.label(RichText::new(format!("{slot}: {out}")).monospace().size(11.0)).on_hover_text(out);
    }
}

fn json_block(ui: &mut Ui, id: &str, v: &Value) {
    ScrollArea::vertical().id_salt(id).max_height(200.0).show(ui, |ui| {
        ui.label(RichText::new(serde_json::to_string_pretty(v).unwrap_or_default()).monospace().size(11.0));
    });
}
