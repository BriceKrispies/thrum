//! Small drawing helpers shared by the panels.

use crate::state::AppState;
use egui::{Color32, RichText, Ui};
use serde_json::Value;

/// A collapsible section whose open state is kept in `AppState::panels` (and so in the state file).
pub fn section(ui: &mut Ui, app: &mut AppState, id: &str, title: &str, default_open: bool, body: impl FnOnce(&mut Ui, &mut AppState)) {
    let open = app.panels.get(id).copied().unwrap_or(default_open);
    let response = egui::CollapsingHeader::new(RichText::new(title).strong()).id_salt(id).open(Some(open)).show(ui, |ui| body(ui, app));
    if response.header_response.clicked() {
        app.panels.insert(id.to_string(), !open);
    }
}

pub fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

pub fn text_of(v: &Value) -> String {
    match v {
        Value::Null => "-".to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => format!("{f:.3}"),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// `label: value` on one line.
pub fn kv(ui: &mut Ui, key: &str, value: impl Into<String>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{key}:")).weak());
        ui.label(value.into());
    });
}

/// A labelled horizontal bar showing `value` within `min..max`.
pub fn bar(ui: &mut Ui, label: &str, value: f64, min: f64, max: f64) {
    let fraction = if max > min { ((value - min) / (max - min)).clamp(0.0, 1.0) as f32 } else { 0.0 };
    ui.horizontal(|ui| {
        ui.add_sized([120.0, 18.0], egui::Label::new(label).truncate());
        ui.add(egui::ProgressBar::new(fraction).text(format!("{value:.3}")).desired_width(170.0));
    });
}

/// A colour swatch for a colour given as three `0..1` sRGB values.
pub fn swatch(ui: &mut Ui, label: &str, rgb: &Value) {
    let c: Vec<f64> = rgb.as_array().map(|a| a.iter().map(num).collect()).unwrap_or_default();
    let byte = |i: usize| (c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8;
    let color = Color32::from_rgb(byte(0), byte(1), byte(2));
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 16.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 3.0, color);
        ui.label(format!("{label}  #{:02x}{:02x}{:02x}", byte(0), byte(1), byte(2)));
    });
}

fn severity_color(severity: &str) -> Color32 {
    match severity.to_ascii_lowercase().as_str() {
        s if s.contains("error") => Color32::from_rgb(235, 90, 90),
        s if s.contains("warn") => Color32::from_rgb(230, 180, 70),
        _ => Color32::from_rgb(140, 170, 210),
    }
}

/// A list of diagnostics in the command layer's JSON form (severity, code, message, subjects, hint).
pub fn diagnostics_list(ui: &mut Ui, list: &Value) {
    let Some(items) = list.as_array() else { return };
    if items.is_empty() {
        ui.label(RichText::new("no findings").weak());
    }
    for d in items {
        let severity = d["severity"].as_str().unwrap_or("info");
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(severity).color(severity_color(severity)).strong());
            ui.label(RichText::new(d["code"].as_str().unwrap_or("")).monospace());
            ui.label(d["message"].as_str().unwrap_or(""));
        });
        let subjects: Vec<&str> = d["subjects"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        if !subjects.is_empty() {
            ui.label(RichText::new(format!("   subjects: {}", subjects.join(", "))).weak());
        }
        if let Some(hint) = d["hint"].as_str() {
            ui.label(RichText::new(format!("   hint: {hint}")).weak());
        }
    }
}

/// A dropdown over `options` that edits `value`; falls back to a text box when there are no options.
pub fn choice(ui: &mut Ui, id: &str, value: &mut String, options: &[String]) {
    if options.is_empty() {
        ui.text_edit_singleline(value);
        return;
    }
    egui::ComboBox::from_id_salt(id).selected_text(value.clone()).show_ui(ui, |ui| {
        for o in options {
            ui.selectable_value(value, o.clone(), o);
        }
    });
}

/// The last `n` characters of a hash for display.
pub fn short_hash(v: &Value) -> String {
    let s = v.as_str().unwrap_or("");
    let hex = s.strip_prefix("sha256:").unwrap_or(s);
    hex.chars().take(12).collect()
}

/// Pretty-printed JSON in a bounded, scrollable monospace block.
pub fn json_block(ui: &mut Ui, id: &str, value: &Value, height: f32) {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    egui::ScrollArea::both().id_salt(id).max_height(height).show(ui, |ui| {
        ui.label(RichText::new(text).monospace().small());
    });
}
