//! The bottom panel: variation gallery, validation and diagnostics, hot-reload status.

use super::widgets::{diagnostics_list, kv, text_of};
use crate::state::{AppState, Level};
use egui::{Color32, RichText, Ui};
use thrum_gen_runtime::reload::ReloadStatus;

pub fn draw(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        for (id, name) in [("gallery", "Variation gallery"), ("diagnostics", "Validation and diagnostics"), ("reload", "Hot reload")] {
            ui.selectable_value(&mut app.fields.bottom_tab, id.to_string(), name);
        }
        let errors = app.log.iter().filter(|e| e.level == Level::Error).count();
        if errors > 0 {
            ui.label(RichText::new(format!("{errors} logged failures")).color(Color32::from_rgb(235, 90, 90)));
        }
    });
    ui.separator();
    match app.fields.bottom_tab.as_str() {
        "diagnostics" => diagnostics(ui, app),
        "reload" => reload(ui, app),
        _ => gallery(ui, app),
    }
}

fn gallery(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        let count = app.fields.gallery_count.clamp(1, 48);
        ui.label("Count");
        ui.add(egui::DragValue::new(&mut app.fields.gallery_count).range(1..=48));
        ui.label("Tick");
        ui.add(egui::DragValue::new(&mut app.fields.gallery_ticks).range(0..=100_000));
        if ui.button("\u{25c0} Previous").clicked() {
            let start = app.session.view.gallery_seed_start;
            app.session.view.gallery_seed_start = start.saturating_sub(count as u64);
        }
        ui.label(format!("seeds {}..{}", app.session.view.gallery_seed_start, app.session.view.gallery_seed_start + count as u64 - 1));
        if ui.button("Next \u{25b6}").clicked() {
            app.session.view.gallery_seed_start += count as u64;
        }
        ui.label(format!("species {}", app.fields.species));
    });
    app.step_gallery();
    let mut chosen: Option<String> = None;
    egui::ScrollArea::vertical().id_salt("gallery_scroll").show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for thumb in app.gallery.thumbs.iter_mut() {
                if thumb.texture.is_none() {
                    if let Some(img) = &thumb.image {
                        let color = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba);
                        thumb.texture = Some(ui.ctx().load_texture(format!("gallery-{}", thumb.seed), color, egui::TextureOptions::LINEAR));
                    }
                }
                ui.vertical(|ui| {
                    match (&thumb.texture, &thumb.error) {
                        (Some(tex), _) => {
                            let response = ui.add(egui::Image::new((tex.id(), egui::vec2(120.0, 120.0))).sense(egui::Sense::click()));
                            if response.clicked() {
                                chosen = thumb.handle.clone();
                            }
                            response.on_hover_text("Click to select this creature");
                        }
                        (None, Some(error)) => {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(120.0, 120.0), egui::Sense::hover());
                            ui.painter().rect_stroke(rect, 3.0, egui::Stroke::new(1.0, Color32::from_rgb(235, 90, 90)), egui::StrokeKind::Inside);
                            ui.label(RichText::new(error.chars().take(60).collect::<String>()).small());
                        }
                        (None, None) => {
                            ui.allocate_exact_size(egui::vec2(120.0, 120.0), egui::Sense::hover());
                        }
                    }
                    ui.label(format!("seed {}", thumb.seed));
                });
            }
        });
    });
    if let Some(handle) = chosen {
        app.select(&handle);
    }
}

fn diagnostics(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        if ui.button("Validate").clicked() {
            app.validate();
        }
        if ui.button("Clear log").clicked() {
            app.log.clear();
        }
    });
    egui::ScrollArea::vertical().id_salt("diag_scroll").show(ui, |ui| {
        if let Some(v) = app.results.validate.clone() {
            let c = &v["creature"];
            ui.label(
                RichText::new(format!("Validation of {}: {}", text_of(&c["summary"]["creature_id"]), if c["valid"] == true { "valid" } else { "invalid" }))
                    .strong(),
            );
            diagnostics_list(ui, &c["diagnostics"]);
            if !c["geometry"].is_null() {
                let g = &c["geometry"];
                kv(
                    ui,
                    "geometry",
                    format!(
                        "{} vertices, {} triangles, {} components, {} non-manifold, {} boundary, {} degenerate, {} self-intersections",
                        text_of(&g["vertices"]),
                        text_of(&g["triangles"]),
                        text_of(&g["components"]),
                        text_of(&g["non_manifold_edges"]),
                        text_of(&g["boundary_edges"]),
                        text_of(&g["degenerate_triangles"]),
                        text_of(&g["self_intersections"])
                    ),
                );
            }
            ui.separator();
        }
        ui.label(RichText::new("Command log (newest first)").strong());
        if app.log.is_empty() {
            ui.label(RichText::new("no failures").weak());
        }
        for entry in app.log.iter().rev() {
            let color = if entry.level == Level::Error { Color32::from_rgb(235, 90, 90) } else { Color32::from_rgb(140, 170, 210) };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&entry.command).strong());
                ui.label(RichText::new(&entry.code).monospace().color(color));
                if entry.count > 1 {
                    ui.label(format!("(x{})", entry.count));
                }
                ui.label(&entry.message);
            });
            if !entry.subjects.is_empty() {
                ui.label(RichText::new(format!("   subjects: {}", entry.subjects.join(", "))).weak());
            }
            if let Some(hint) = &entry.hint {
                ui.label(RichText::new(format!("   hint: {hint}")).weak());
            }
            for d in &entry.diagnostics {
                ui.label(RichText::new(format!("   {:?} {}: {}", d.severity, d.code, d.message)).small());
            }
        }
    });
}

fn reload(ui: &mut Ui, app: &mut AppState) {
    let files = app.session.live.watched_files();
    if files.is_empty() {
        ui.label("Nothing is watched. Use \"Open live\" or \"Watch shaders\" in the species panel.");
        return;
    }
    ui.label(RichText::new(format!("Watching {} files", files.len())).strong());
    for f in &files {
        ui.label(RichText::new(f).monospace().small());
    }
    ui.separator();
    egui::ScrollArea::vertical().id_salt("reload_scroll").show(ui, |ui| {
        if app.session.live.log.is_empty() {
            ui.label("no reloads yet");
        }
        for ev in app.session.live.log.iter().rev().take(40) {
            let (label, color) = match ev.status {
                ReloadStatus::Applied => ("applied", Color32::from_rgb(110, 200, 130)),
                ReloadStatus::Rejected => ("rejected", Color32::from_rgb(235, 90, 90)),
                ReloadStatus::Missing => ("missing", Color32::from_rgb(235, 170, 80)),
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("#{}", ev.generation)).strong());
                ui.label(RichText::new(label).color(color).strong());
                ui.label(format!("{:?}", ev.kind));
                ui.label(RichText::new(&ev.path).monospace().small());
            });
            if let Some(c) = &ev.compatibility {
                ui.label(RichText::new(format!("   compatibility: {c:?}")).small());
            }
            if !ev.changed.is_empty() {
                ui.label(RichText::new(format!("   changed: {:?}", ev.changed)).small());
            }
            if !ev.invalidated.is_empty() {
                ui.label(RichText::new(format!("   invalidated: {:?}", ev.invalidated)).small());
            }
            for c in &ev.creatures {
                ui.label(
                    RichText::new(format!(
                        "   {}: {} -> {}{}",
                        c.handle,
                        c.state_hash_before.short(10),
                        c.state_hash_after.short(10),
                        if c.topology_changed { " (topology changed)" } else { "" }
                    ))
                    .small(),
                );
            }
            if let Some(e) = &ev.error {
                ui.label(RichText::new(format!("   {}: {}", e.code, e.message)).color(color).small());
                if let Some(h) = &e.hint {
                    ui.label(RichText::new(format!("   hint: {h}")).weak().small());
                }
            }
        }
    });
}
