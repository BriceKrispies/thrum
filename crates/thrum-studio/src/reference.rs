//! Reference-image panel: load, evaluate, compare and fit, plus the comparison window.
use crate::state::{Compare, Tag, UiState};
use crate::widgets::{clip, AMBER, DIM, GREEN, RED};
use egui::load::SizedTexture;
use egui::{Button, ColorImage, ComboBox, RichText, TextureHandle, TextureOptions, Ui};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_tools::Session;

pub fn section(ui: &mut Ui, s: &Session, st: &mut UiState) {
    let creature = st.selected.clone();
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut st.reference.path).desired_width(ui.available_width() - 60.0).hint_text("references/name.reference.json"));
        if ui.button("Load").clicked() && !st.reference.path.trim().is_empty() {
            let path = st.reference.path.trim().to_string();
            st.act("reference.load", json!({"path": path, "creature": creature}));
        }
    });
    let sets: Vec<String> = s.references.keys().cloned().collect();
    if sets.is_empty() {
        ui.colored_label(DIM, "No reference set loaded.");
        return;
    }
    if !sets.contains(&st.reference.set) {
        st.reference.set = sets[0].clone();
        st.reference.view.clear();
    }
    ComboBox::from_id_salt("ref_set").selected_text(st.reference.set.as_str()).show_ui(ui, |ui| {
        for id in &sets {
            if ui.selectable_label(&st.reference.set == id, id).clicked() {
                st.reference.set = id.clone();
                st.reference.view.clear();
            }
        }
    });
    let set_id = st.reference.set.clone();
    let views: Vec<(String, f32)> = s.references.get(&set_id).map(|r| r.set.views.iter().map(|v| (v.id.clone(), v.opacity)).collect()).unwrap_or_default();
    let shown = if st.reference.view.is_empty() { "all views".to_string() } else { st.reference.view.clone() };
    ui.horizontal(|ui| {
        ui.label("View");
        ComboBox::from_id_salt("ref_view").selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(st.reference.view.is_empty(), "all views").clicked() {
                st.reference.view.clear();
            }
            for (v, _) in &views {
                if ui.selectable_label(&st.reference.view == v, v).clicked() {
                    st.reference.view = v.clone();
                }
            }
        });
    });
    if let Some((view, opacity)) = views.iter().find(|(v, _)| *v == st.reference.view).cloned() {
        let set = set_id.clone();
        let vid = view.clone();
        st.slider(ui, &format!("ref/{set_id}/{view}/opacity"), opacity, (0.0, 1.0), "opacity", "Overlay opacity of this reference view", &move |v| {
            ("reference.set_view".to_string(), json!({"set": set, "view": vid, "opacity": v}))
        });
    }
    ui.horizontal(|ui| {
        ui.label("Compare");
        for (mode, name) in [(Compare::Off, "off"), (Compare::SideBySide, "side by side"), (Compare::Overlay, "overlay"), (Compare::Difference, "difference")] {
            if ui.selectable_label(st.reference.compare == mode, name).clicked() {
                st.reference.compare = mode;
                st.reference.window_open = mode != Compare::Off && st.reference.eval.is_some();
            }
        }
    });
    let view_list: Value = if st.reference.view.is_empty() { Value::Null } else { json!([st.reference.view]) };
    ui.horizontal(|ui| {
        let ready = creature.is_some();
        if ui.add_enabled(ready, Button::new("Evaluate")).on_hover_text("Compare the creature's rest pose with the reference views").clicked() {
            st.act_tagged("reference.evaluate", json!({"set": set_id, "creature": creature, "views": view_list}), Tag::Evaluate);
        }
        if ui
            .add_enabled(ready, Button::new("Fit"))
            .on_hover_text("Search the size parameters for a better silhouette match; the creature is not changed until you retain the result")
            .clicked()
        {
            st.act_tagged("reference.fit", json!({"set": set_id, "creature": creature, "views": view_list}), Tag::Fit);
        }
        if st.reference.eval.is_some() && ui.button("Show images").clicked() {
            st.reference.window_open = true;
            if st.reference.compare == Compare::Off {
                st.reference.compare = Compare::SideBySide;
            }
        }
    });
    evaluation_table(ui, st);
    fit_panel(ui, st);
}

fn evaluation_table(ui: &mut Ui, st: &UiState) {
    let Some(eval) = &st.reference.eval else { return };
    ui.separator();
    ui.label(
        RichText::new(format!("Evaluation of `{}`  score {:.3}", eval["creature"].as_str().unwrap_or("?"), eval["score"].as_f64().unwrap_or(0.0))).strong(),
    );
    if let Some(w) = eval["single_view_warning"].as_str() {
        ui.colored_label(AMBER, clip(w, 100)).on_hover_text(w);
    }
    egui::Grid::new("ref_eval").striped(true).show(ui, |ui| {
        for h in ["view", "score", "IoU", "boundary px", "diagnosis"] {
            ui.label(RichText::new(h).color(DIM));
        }
        ui.end_row();
        for v in eval["views"].as_array().into_iter().flatten() {
            ui.label(v["view"].as_str().unwrap_or("?"));
            ui.label(format!("{:.3}", v["alignment_score"].as_f64().unwrap_or(0.0)));
            ui.label(format!("{:.3}", v["silhouette"]["iou"].as_f64().unwrap_or(0.0)));
            ui.label(format!("{:.1}", v["silhouette"]["boundary_mean"].as_f64().unwrap_or(0.0)));
            let diag = v["diagnosis"].as_str().unwrap_or("?");
            let col = if diag.eq_ignore_ascii_case("aligned") { GREEN } else { AMBER };
            ui.colored_label(col, diag).on_hover_text(v["diagnosis_text"].as_str().unwrap_or(""));
            ui.end_row();
        }
    });
}

fn fit_panel(ui: &mut Ui, st: &mut UiState) {
    let Some(fit) = st.reference.fit.clone() else { return };
    let id = fit["candidate"].as_str().unwrap_or("?").to_string();
    ui.separator();
    ui.label(RichText::new(format!("Fit candidate `{id}`")).strong());
    let (a, b) = (fit["initial"]["score"].as_f64().unwrap_or(0.0), fit["best"]["score"].as_f64().unwrap_or(0.0));
    let col = if b > a { GREEN } else { AMBER };
    ui.colored_label(col, format!("score {a:.3} -> {b:.3}   ({} evaluations)", fit["evals"].as_u64().unwrap_or(0)));
    if fit["regressed"].as_bool().unwrap_or(false) {
        ui.colored_label(RED, "the best candidate scored below the starting values");
    }
    egui::Grid::new("fit_changes").striped(true).show(ui, |ui| {
        for c in fit["changes"].as_array().into_iter().flatten() {
            ui.label(c["path"].as_str().unwrap_or("?"));
            ui.label(format!("{:.4}", c["from"].as_f64().unwrap_or(0.0)));
            ui.label("->");
            ui.label(format!("{:.4}", c["to"].as_f64().unwrap_or(0.0)));
            ui.end_row();
        }
    });
    if fit["changes"].as_array().map(|c| c.is_empty()).unwrap_or(true) {
        ui.colored_label(DIM, "no parameter change improved the score");
    }
    for v in fit["final_check"].as_array().into_iter().flatten() {
        ui.colored_label(
            DIM,
            format!(
                "{}: score {:.3} -> {:.3}   IoU {:.3} -> {:.3}",
                v["view"].as_str().unwrap_or("?"),
                v["before"]["score"].as_f64().unwrap_or(0.0),
                v["after"]["score"].as_f64().unwrap_or(0.0),
                v["before"]["iou"].as_f64().unwrap_or(0.0),
                v["after"]["iou"].as_f64().unwrap_or(0.0)
            ),
        );
    }
    let mut textures = std::mem::take(&mut st.reference.textures);
    if let Some(images) = fit["images"].as_object() {
        for (view, img) in images {
            if let Some(path) = img["before_after"].as_str() {
                before_after(ui, &mut textures, view, path);
            }
        }
    }
    st.reference.textures = textures;
    ui.horizontal(|ui| {
        if ui.button("Retain").on_hover_text("Apply to the live creature as a new revision").clicked() {
            st.act("reference.retain", json!({"candidate": id}));
            st.reference.fit = None;
        }
        if ui.button("Reject").clicked() {
            st.act("reference.reject", json!({"candidate": id}));
            st.reference.fit = None;
        }
    });
}

fn before_after(ui: &mut Ui, textures: &mut BTreeMap<String, TextureHandle>, view: &str, path: &str) {
    egui::CollapsingHeader::new(format!("before | after  ({view})")).id_salt(("fit_img", view)).default_open(false).show(ui, |ui| {
        show_image(ui, textures, path, ui.available_width());
    });
}

/// Draw a PNG file as an egui texture, loading it on first use.
fn show_image(ui: &mut Ui, textures: &mut BTreeMap<String, TextureHandle>, path: &str, max_w: f32) {
    if !textures.contains_key(path) {
        match image::open(path) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                let ci = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
                textures.insert(path.to_string(), ui.ctx().load_texture(path, ci, TextureOptions::LINEAR));
            }
            Err(e) => {
                ui.colored_label(RED, format!("cannot load {path}: {e}"));
                return;
            }
        }
    }
    if let Some(t) = textures.get(path) {
        let sz = t.size_vec2();
        let scale = (max_w / sz.x.max(1.0)).clamp(0.05, 4.0);
        ui.add(egui::Image::new(SizedTexture::new(t.id(), sz * scale)));
    }
}

/// The floating comparison window.
pub fn window(ctx: &egui::Context, _s: &Session, st: &mut UiState) {
    if !st.reference.window_open || st.reference.compare == Compare::Off {
        return;
    }
    let key = match st.reference.compare {
        Compare::Overlay => "overlay",
        Compare::Difference => "diff",
        _ => "side_by_side",
    };
    let Some(eval) = st.reference.eval.clone() else { return };
    let views = eval["views"].as_array().cloned().unwrap_or_default();
    let want = st.reference.view.clone();
    let mut open = true;
    let mut textures = std::mem::take(&mut st.reference.textures);
    egui::Window::new("Reference comparison").open(&mut open).default_size([780.0, 460.0]).resizable(true).show(ctx, |ui| {
        for v in views.iter().filter(|v| want.is_empty() || v["view"].as_str() == Some(want.as_str())) {
            ui.label(
                RichText::new(format!(
                    "{}  ({})  score {:.3}",
                    v["view"].as_str().unwrap_or("?"),
                    key.replace('_', " "),
                    v["alignment_score"].as_f64().unwrap_or(0.0)
                ))
                .strong(),
            );
            match v["images"][key].as_str() {
                Some(path) => show_image(ui, &mut textures, path, ui.available_width()),
                None => {
                    ui.colored_label(AMBER, "this evaluation wrote no comparison images");
                }
            }
            ui.separator();
        }
    });
    st.reference.textures = textures;
    if !open {
        st.reference.window_open = false;
    }
}
