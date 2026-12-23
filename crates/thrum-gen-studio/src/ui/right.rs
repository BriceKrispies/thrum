//! The right side panel: timeline, event editor, animation, camera, comparison and export.

use super::widgets::{choice, json_block, kv, num, section, text_of};
use crate::editor_state::BackgroundChoice;
use crate::eventform::{EventType, COSMETIC_KINDS, INJURY_KINDS};
use crate::state::{path, AppState};
use egui::{RichText, Ui};
use serde_json::Value;
use thrum_gen_render::LightingPreset;

pub fn draw(ui: &mut Ui, app: &mut AppState) {
    section(ui, app, "timeline", "Event timeline", true, timeline);
    section(ui, app, "events", "Event creation and editing", false, event_editor);
    section(ui, app, "animation", "Animation", true, animation);
    section(ui, app, "camera", "Camera and lighting", true, camera);
    section(ui, app, "comparison", "Comparison", false, comparison);
    section(ui, app, "export", "Export", false, export);
}

fn timeline(ui: &mut Ui, app: &mut AppState) {
    let Some(latest_tick) = app.latest_doc().map(|d| d.development.tick) else {
        ui.label("no creature");
        return;
    };
    let scrubbed = app.session.view.timeline_tick;
    ui.horizontal(|ui| {
        ui.label("Tick");
        let response = ui.add(egui::Slider::new(&mut app.scrub_value, 0..=latest_tick));
        if response.drag_stopped() {
            if let Some(t) = app.scrub.release(app.scrub_value) {
                app.set_scrub(t);
            }
        } else if let Some(t) = app.scrub.frame(app.scrub_value) {
            if scrubbed != Some(t) && !(scrubbed.is_none() && t >= latest_tick) {
                app.set_scrub(t);
            }
        }
        if ui.button("Latest").clicked() {
            app.scrub_value = latest_tick;
            app.set_scrub(latest_tick);
        }
    });
    match scrubbed {
        Some(t) => {
            ui.label(RichText::new(format!("Showing tick {t} of {latest_tick} (a rewound copy; the creature is unchanged)")).italics());
        }
        None => {
            ui.label(RichText::new(format!("Showing the latest state (tick {latest_tick})")).weak());
        }
    }
    app.ensure_timeline();
    let Some(tl) = app.caches.timeline.as_ref().map(|c| c.value.clone()) else { return };
    let entries = path(&tl, "timeline").as_array().cloned().unwrap_or_default();
    if entries.is_empty() {
        ui.label("no events yet");
        return;
    }
    egui::ScrollArea::vertical().id_salt("timeline_list").max_height(170.0).show(ui, |ui| {
        for (i, e) in entries.iter().enumerate() {
            let changes = e["phenotype_changes"].as_object().map_or(0, |m| m.len());
            let features: Vec<String> = e["features_activated"].as_array().map(|a| a.iter().map(text_of).collect()).unwrap_or_default();
            let mut line = format!("#{i}  t{}  {}  ({changes} changes)", text_of(&e["tick"]), text_of(&e["type"]));
            if !features.is_empty() {
                line.push_str(&format!("  + {}", features.join(", ")));
            }
            if ui.selectable_label(app.selected_event == Some(i), line).clicked() {
                app.selected_event = Some(i);
            }
        }
    });
    let Some(entry) = app.selected_event.and_then(|i| entries.get(i)) else { return };
    ui.separator();
    ui.label(RichText::new(format!("Event {}", text_of(&entry["id"]))).strong());
    ui.label(RichText::new(compact_json(&entry["event"]["params"])).monospace().small());
    kv(ui, "after", format!("tick {}, stage {}", text_of(&entry["tick_after"]), text_of(&entry["stage_after"])));
    if let Some(changes) = entry["phenotype_changes"].as_object() {
        egui::Grid::new("event_effects").num_columns(3).striped(true).show(ui, |ui| {
            for (param, change) in changes {
                ui.label(param);
                ui.label(format!("{} \u{2192} {}", text_of(&change[0]), text_of(&change[1])));
                if ui.small_button("Explain").clicked() {
                    app.explain(param);
                }
                ui.end_row();
            }
        });
    }
    if let Some((param, explanation)) = app.results.explain.clone() {
        ui.separator();
        ui.label(RichText::new(format!("Why `{param}` has its value")).strong());
        json_block(ui, "explain_json", &explanation, 220.0);
    }
}

fn compact_json(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

fn slider(ui: &mut Ui, label: &str, value: &mut f64, range: std::ops::RangeInclusive<f64>) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::Slider::new(value, range));
    });
}

fn event_editor(ui: &mut Ui, app: &mut AppState) {
    if app.shown.is_none() {
        ui.label("no creature");
        return;
    }
    let options = app.form_options();
    ui.horizontal(|ui| {
        ui.label("Type");
        egui::ComboBox::from_id_salt("event_type").selected_text(app.editor.form.kind.name()).show_ui(ui, |ui| {
            for kind in EventType::ALL {
                ui.selectable_value(&mut app.editor.form.kind, kind, kind.name());
            }
        });
    });
    let f = &mut app.editor.form;
    match f.kind {
        EventType::TimeAdvance => {
            ui.horizontal(|ui| {
                ui.label("ticks");
                ui.add(egui::DragValue::new(&mut f.ticks).range(1..=100_000));
            });
        }
        EventType::Growth => slider(ui, "amount", &mut f.amount, -1.0..=1.0),
        EventType::Nutrition => {
            slider(ui, "quality (1 neutral)", &mut f.quality, 0.0..=2.0);
            ui.horizontal(|ui| {
                ui.label("duration");
                ui.add(egui::DragValue::new(&mut f.duration).range(1..=100_000));
            });
        }
        EventType::Environment => {
            ui.horizontal(|ui| {
                ui.label("factor");
                choice(ui, "form_factor", &mut f.factor, &options.factors);
            });
            slider(ui, "intensity", &mut f.intensity, 0.0..=1.0);
            ui.horizontal(|ui| {
                ui.label("duration");
                ui.add(egui::DragValue::new(&mut f.duration).range(1..=100_000));
            });
        }
        EventType::Activity => {
            ui.horizontal(|ui| {
                ui.label("activity");
                choice(ui, "form_activity", &mut f.activity, &options.activities);
            });
            slider(ui, "intensity", &mut f.intensity, 0.0..=1.0);
            ui.horizontal(|ui| {
                ui.label("duration");
                ui.add(egui::DragValue::new(&mut f.duration).range(1..=100_000));
            });
        }
        EventType::Injury => {
            ui.horizontal(|ui| {
                ui.label("target");
                choice(ui, "form_target", &mut f.target, &options.nodes);
            });
            ui.horizontal(|ui| {
                ui.label("injury");
                let kinds: Vec<String> = INJURY_KINDS.iter().map(|s| s.to_string()).collect();
                choice(ui, "form_injury", &mut f.injury, &kinds);
            });
            slider(ui, "severity", &mut f.severity, 0.0..=1.0);
            position_fields(ui, f);
        }
        EventType::Recovery => {
            ui.horizontal(|ui| {
                ui.label("injury event");
                choice(ui, "form_injury_id", &mut f.injury_id, &options.injuries);
            });
            slider(ui, "amount", &mut f.amount, 0.0..=1.0);
        }
        EventType::Conditioning => {
            ui.horizontal(|ui| {
                ui.label("behavior");
                choice(ui, "form_behavior", &mut f.behavior, &options.behaviors);
            });
            slider(ui, "strength", &mut f.strength, -1.0..=1.0);
        }
        EventType::Cosmetic => {
            ui.horizontal(|ui| {
                ui.label("target");
                choice(ui, "form_target", &mut f.target, &options.nodes);
            });
            ui.horizontal(|ui| {
                ui.label("cosmetic");
                let kinds: Vec<String> = COSMETIC_KINDS.iter().map(|s| s.to_string()).collect();
                choice(ui, "form_cosmetic", &mut f.cosmetic, &kinds);
            });
            ui.horizontal(|ui| {
                ui.label("colour");
                ui.text_edit_singleline(&mut f.color);
            });
            slider(ui, "size (m)", &mut f.size, 0.005..=0.3);
            position_fields(ui, f);
        }
        EventType::RareActivation => {
            ui.horizontal(|ui| {
                ui.label("feature");
                let pool = if options.rare_features.is_empty() { &options.features } else { &options.rare_features };
                choice(ui, "form_feature", &mut f.feature, pool);
            });
        }
    }
    app.editor.sync_text();
    ui.label("Event JSON (editable)");
    ui.add(egui::TextEdit::multiline(&mut app.editor.text).font(egui::TextStyle::Monospace).desired_rows(6).desired_width(f32::INFINITY));
    ui.horizontal(|ui| {
        if ui.button("Apply").clicked() {
            app.apply_event_text();
        }
        if ui.button("Advance 50").clicked() {
            app.advance(50);
        }
        if ui.button("Advance 200").clicked() {
            app.advance(200);
        }
    });
    if let Some(report) = app.results.apply.as_ref().map(|r| r["report"].clone()) {
        let applied = report["applied"].as_array().map_or(0, Vec::len);
        let no_effect = report["no_effect"].as_array().map_or(0, Vec::len);
        let features: Vec<String> = report["features_activated"].as_array().map(|a| a.iter().map(text_of).collect()).unwrap_or_default();
        ui.label(
            RichText::new(format!(
                "last apply: {applied} applied, {no_effect} without effect, now tick {}, features activated: {}",
                text_of(&report["tick"]),
                if features.is_empty() { "none".to_string() } else { features.join(", ") }
            ))
            .small(),
        );
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Branch label");
        ui.text_edit_singleline(&mut app.fields.branch_label);
    });
    let at = app.session.view.timeline_tick.map_or("the current tick".to_string(), |t| format!("tick {t}"));
    if ui.button(format!("Branch here ({at})")).clicked() {
        app.branch_here();
    }
}

fn position_fields(ui: &mut Ui, f: &mut crate::eventform::EventForm) {
    ui.checkbox(&mut f.use_position, "explicit position on the node");
    if f.use_position {
        slider(ui, "t (root to tip)", &mut f.at_t, 0.0..=1.0);
        slider(ui, "angle (turns)", &mut f.at_angle, 0.0..=1.0);
        slider(ui, "depth", &mut f.at_depth, 0.0..=1.0);
    }
}

fn animation(ui: &mut Ui, app: &mut AppState) {
    if app.shown.is_none() {
        ui.label("no creature");
        return;
    }
    app.ensure_animation();
    let clips = app.animations();
    ui.horizontal(|ui| {
        ui.label("Clip");
        let current = app.session.view.animation.clone();
        egui::ComboBox::from_id_salt("anim_combo").selected_text(current).show_ui(ui, |ui| {
            for (name, _) in &clips {
                ui.selectable_value(&mut app.session.view.animation, name.clone(), name);
            }
        });
        let label = if app.session.view.playing { "Pause" } else { "Play" };
        if ui.button(label).clicked() {
            app.session.view.playing = !app.session.view.playing;
        }
    });
    let duration = app.clip_duration().max(0.01);
    ui.horizontal(|ui| {
        ui.label("Time");
        ui.add(egui::Slider::new(&mut app.session.view.animation_time, 0.0..=duration).suffix(" s"));
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut app.fields.speed_override, "speed override");
        ui.add_enabled(app.fields.speed_override, egui::Slider::new(&mut app.fields.speed, 0.0..=8.0).suffix(" m/s"));
    });
    ui.horizontal(|ui| {
        ui.label("Turn");
        ui.add(egui::Slider::new(&mut app.fields.turn, -1.0..=1.0));
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut app.fields.look_at, "look at");
        let t = &mut app.fields.look_target;
        ui.add_enabled_ui(app.fields.look_at, |ui| {
            ui.add(egui::DragValue::new(&mut t[0]).speed(0.02).prefix("x "));
            ui.add(egui::DragValue::new(&mut t[1]).speed(0.02).prefix("y "));
            ui.add(egui::DragValue::new(&mut t[2]).speed(0.02).prefix("z "));
        });
    });
    if app.fields.look_at {
        ui.label(RichText::new("Ctrl + left-drag in the viewport moves the look-at target.").weak().small());
    }
    ui.horizontal(|ui| {
        ui.label("Expression");
        egui::ComboBox::from_id_salt("expr_combo").selected_text(app.fields.expression.clone()).show_ui(ui, |ui| {
            for e in ["alert", "happy", "shy", "shake"] {
                ui.selectable_value(&mut app.fields.expression, e.to_string(), e);
            }
        });
        ui.label(RichText::new("(used by the `express` clip)").weak().small());
    });
    ui.horizontal(|ui| {
        ui.label("Emotion");
        let shown = if app.fields.emotion.is_empty() { "none".to_string() } else { app.fields.emotion.clone() };
        egui::ComboBox::from_id_salt("emotion_combo").selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(&mut app.fields.emotion, String::new(), "none");
            for e in ["neutral", "curiosity", "happiness", "fear", "anger", "fatigue", "affection", "alertness"] {
                ui.selectable_value(&mut app.fields.emotion, e.to_string(), e);
            }
        });
        ui.add_enabled(!app.fields.emotion.is_empty(), egui::Slider::new(&mut app.fields.emotion_intensity, 0.0..=1.0).text("intensity"));
    });
    let name = app.session.view.animation.clone();
    let gait = app
        .caches
        .animation
        .as_ref()
        .and_then(|c| path(&c.value, "animations").as_array().and_then(|a| a.iter().find(|e| e["animation"] == name.as_str()).map(|e| e["gait"].clone())));
    if let Some(g) = gait.filter(|g| !g.is_null()) {
        ui.separator();
        ui.label(RichText::new("Gait").strong());
        kv(ui, "stride length", format!("{:.3} m", num(&g["stride_length"])));
        kv(ui, "cycle", format!("{:.3} s", num(&g["cycle_seconds"])));
        kv(ui, "natural speed", format!("{:.3} m/s", num(&g["speed"])));
        kv(ui, "duty factor", format!("{:.2}", num(&g["duty"])));
        if let Some(feet) = g["foot_phases"].as_array() {
            for f in feet {
                kv(ui, &format!("foot {}", text_of(&f[0])), format!("touch-down phase {:.2}", num(&f[1])));
            }
        }
    }
    if let Some(info) = app.caches.animation.as_ref().map(|c| c.value["locomotion"].clone()) {
        if !info.is_null() {
            kv(ui, "locomotion", text_of(&info));
        }
    }
}

fn camera(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal_wrapped(|ui| {
        for (name, yaw, pitch) in
            [("Front", 0.0, 0.0), ("Side", 90.0, 0.0), ("Rear", 180.0, 0.0), ("3/4", 35.0, 15.0), ("Rear 3/4", 145.0, 15.0), ("Top", 0.0, 89.0)]
        {
            if ui.button(name).clicked() {
                app.camera.set_view(yaw, pitch);
            }
        }
    });
    ui.horizontal(|ui| {
        let mut ortho = app.camera.is_orthographic();
        if ui.checkbox(&mut ortho, "orthographic").changed() {
            app.camera.set_orthographic(ortho);
        }
        if ui.button("Frame").clicked() {
            app.frame_camera();
        }
    });
    if !app.camera.is_orthographic() {
        let mut fov = app.camera.fov_deg();
        ui.horizontal(|ui| {
            ui.label("FOV");
            if ui.add(egui::Slider::new(&mut fov, 5.0..=120.0).suffix("\u{b0}")).changed() {
                app.camera.set_fov_deg(fov);
            }
        });
    }
    kv(ui, "orbit", format!("yaw {:.1}\u{b0} pitch {:.1}\u{b0} distance {:.2} m", app.camera.yaw_deg, app.camera.pitch_deg, app.camera.distance));
    ui.horizontal(|ui| {
        ui.label("Lighting");
        egui::ComboBox::from_id_salt("light_combo").selected_text(format!("{:?}", app.session.view.lighting)).show_ui(ui, |ui| {
            for (preset, name) in
                [(LightingPreset::Studio, "Studio"), (LightingPreset::Soft, "Soft"), (LightingPreset::Dramatic, "Dramatic"), (LightingPreset::Flat, "Flat")]
            {
                ui.selectable_value(&mut app.session.view.lighting, preset, name);
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label("Background");
        for (choice, name) in [(BackgroundChoice::Studio, "studio"), (BackgroundChoice::Solid, "colour"), (BackgroundChoice::Transparent, "transparent")] {
            ui.selectable_value(&mut app.fields.background, choice, name);
        }
        if app.fields.background == BackgroundChoice::Solid {
            ui.color_edit_button_rgb(&mut app.fields.background_color);
        }
    });
    let o = &mut app.session.view.overlays;
    ui.horizontal(|ui| {
        ui.checkbox(&mut o.ground, "ground");
        ui.checkbox(&mut o.grid, "grid");
        ui.checkbox(&mut o.shadows, "shadows");
    });
    ui.label(RichText::new("Viewport: left-drag orbits, right/middle-drag pans, wheel zooms, double-click frames.").weak().small());
}

fn comparison(ui: &mut Ui, app: &mut AppState) {
    let handles = app.session.memory_handles();
    let current = app.session.view.compare_with.clone();
    ui.horizontal(|ui| {
        ui.label("Compare with");
        egui::ComboBox::from_id_salt("compare_combo").selected_text(current.clone().unwrap_or_else(|| "none".into())).width(190.0).show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), "none").clicked() {
                app.set_compare(None);
            }
            for h in &handles {
                if ui.selectable_label(current.as_deref() == Some(h.as_str()), h).clicked() {
                    app.set_compare(Some(h.clone()));
                }
            }
        });
    });
    if current.is_none() {
        ui.label(RichText::new("Branch a creature, or pick another, to show both side by side.").weak());
        return;
    }
    app.ensure_compare();
    let Some(c) = app.caches.compare.as_ref().map(|c| c.value.clone()) else { return };
    if c.is_null() {
        ui.label("comparison unavailable (see the diagnostics log)");
        return;
    }
    kv(ui, "same species / genome / state", format!("{} / {} / {}", text_of(&c["same_species"]), text_of(&c["same_genome"]), text_of(&c["same_state"])));
    kv(ui, "shared event prefix", text_of(&c["shared_event_prefix"]));
    kv(ui, "topology / material differ", format!("{} / {}", text_of(&c["topology_differs"]), text_of(&c["material_differs"])));
    if let Some(changes) = c["phenotype_changes"].as_object() {
        ui.label(RichText::new(format!("Phenotype changes ({})", changes.len())).strong());
        egui::Grid::new("compare_grid").num_columns(4).striped(true).show(ui, |ui| {
            ui.label("parameter");
            ui.label("shown");
            ui.label("other");
            ui.label("delta");
            ui.end_row();
            for (k, v) in changes {
                ui.label(k);
                ui.label(text_of(&v["a"]));
                ui.label(text_of(&v["b"]));
                ui.label(text_of(&v["delta"]));
                ui.end_row();
            }
        });
    }
    for (key, label) in [("nodes_only_in_a", "nodes only in the shown creature"), ("nodes_only_in_b", "nodes only in the other")] {
        if let Some(list) = c[key].as_array().filter(|l| !l.is_empty()) {
            kv(ui, label, list.iter().map(text_of).collect::<Vec<_>>().join(", "));
        }
    }
}

fn export(ui: &mut Ui, app: &mut AppState) {
    if app.shown.is_none() {
        ui.label("no creature");
        return;
    }
    ui.horizontal(|ui| {
        ui.label("GLB");
        ui.text_edit_singleline(&mut app.fields.glb_path);
        if ui.button("Export").clicked() {
            let out = app.fields.glb_path.clone();
            app.export("glb", &out);
        }
    });
    ui.horizontal(|ui| {
        ui.label("Package dir");
        ui.text_edit_singleline(&mut app.fields.dir_path);
        if ui.button("Export").clicked() {
            let out = app.fields.dir_path.clone();
            app.export("dir", &out);
        }
    });
    ui.horizontal(|ui| {
        ui.label("Package ZIP");
        ui.text_edit_singleline(&mut app.fields.zip_path);
        if ui.button("Export").clicked() {
            let out = app.fields.zip_path.clone();
            app.export("bundle", &out);
        }
    });
    if let Some(r) = app.results.export.clone() {
        ui.label(RichText::new("Last export").strong());
        kv(ui, "format / out", format!("{} {}", text_of(&r["format"]), text_of(&r["out"])));
        let validation = if r["validation"].is_null() { &r["current"]["validation"] } else { &r["validation"] };
        kv(ui, "valid", text_of(&validation["valid"]));
        kv(ui, "mesh valid", text_of(&r["mesh_valid"]));
        kv(
            ui,
            "errors / warnings",
            format!("{} / {}", validation["errors"].as_array().map_or(0, Vec::len), validation["warnings"].as_array().map_or(0, Vec::len)),
        );
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Screenshot");
        ui.text_edit_singleline(&mut app.fields.screenshot_path);
    });
    ui.horizontal(|ui| {
        ui.label("size");
        ui.add(egui::DragValue::new(&mut app.fields.screenshot_size).range(64..=4096));
        if ui.button("Headless screenshot").clicked() {
            app.screenshot_3d();
        }
    });
    if let Some(r) = app.results.screenshot.clone() {
        kv(ui, "wrote", format!("{} ({}x{})", text_of(&r["out"]), text_of(&r["width"]), text_of(&r["height"])));
        kv(ui, "png hash", text_of(&r["png_hash"]));
        let c = &r["render"]["creatures"][0];
        kv(ui, "vertices / triangles / bones", format!("{} / {} / {}", text_of(&c["vertices"]), text_of(&c["triangles"]), text_of(&c["bones"])));
        kv(ui, "joint-limit clamps", text_of(&c["joint_limit_clamps"]));
    }
}
