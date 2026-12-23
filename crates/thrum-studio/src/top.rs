//! Top bar: menus, run controls, recording, render mode, lighting, overlays, follow.
use crate::state::UiState;
use crate::widgets::{AMBER, DIM, RED};
use egui::{Align, Button, ComboBox, Layout, RichText, Ui};
use serde_json::{json, Value};
use thrum_core::camera::VIEW_NAMES;
use thrum_render::{Lighting, RenderMode};
use thrum_tools::Session;

pub fn show(ui: &mut Ui, s: &Session, st: &mut UiState) {
    let cid: Value = st.selected.clone().map(Value::String).unwrap_or(Value::Null);
    // Rebuild and rig regeneration act on morphology parts, which a generated creature does not have.
    let part_based = st.selected.clone().and_then(|id| s.world.creature(&id)).map(|c| c.def.generator.is_none()).unwrap_or(false);
    egui::Panel::top("top").show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Save creature").clicked() {
                    st.act("creature.save", json!({"creature": cid}));
                    ui.close();
                }
                if part_based && ui.button("Rebuild geometry and rig").clicked() {
                    st.act("creature.rebuild", json!({"creature": cid}));
                    ui.close();
                }
                if part_based && ui.button("Regenerate rig").clicked() {
                    st.act("creature.regenerate_rig", json!({"creature": cid}));
                    ui.close();
                }
                if ui.button("Save snapshot").clicked() {
                    st.act("sim.snapshot_save", json!({"path": "snapshot.json"}));
                    ui.close();
                }
            });
            ui.menu_button("Simulation", |ui| {
                if ui.button(if s.running { "Pause  (Space)" } else { "Run  (Space)" }).clicked() {
                    st.act(if s.running { "sim.stop" } else { "sim.start" }, json!({}));
                    ui.close();
                }
                if ui.button("Step one tick  (.)").clicked() {
                    st.act("sim.step", json!({"ticks": 1}));
                    ui.close();
                }
                if ui.button("Reset world").clicked() {
                    st.act("sim.reset", json!({}));
                    ui.close();
                }
            });
            ui.menu_button("View", |ui| {
                if ui.button("Frame creature  (F)").clicked() {
                    st.act("camera.set", json!({"view": "three_quarter", "creature": cid}));
                    ui.close();
                }
                for (i, name) in VIEW_NAMES.iter().enumerate() {
                    if ui.button(format!("{}  ({})", name.replace('_', " "), i + 1)).clicked() {
                        st.act("camera.set", json!({"view": name, "creature": cid}));
                        ui.close();
                    }
                }
            });
        });

        ui.horizontal(|ui| {
            if ui.button(if s.running { "Pause" } else { "Run" }).on_hover_text("Space").clicked() {
                st.act(if s.running { "sim.stop" } else { "sim.start" }, json!({}));
            }
            if ui.button("Step").on_hover_text("Advance one tick (.)").clicked() {
                st.act("sim.step", json!({"ticks": 1}));
            }
            if ui.button("Step x60").on_hover_text("Advance one second").clicked() {
                st.act("sim.step", json!({"ticks": 60}));
            }
            if ui.button("Reset").on_hover_text("Back to tick 0; creatures keep their definitions").clicked() {
                st.act("sim.reset", json!({}));
            }
            ui.separator();
            if s.world.is_recording() {
                if ui.button(RichText::new("Stop rec").color(RED)).clicked() {
                    st.act("sim.record_stop", json!({"name": "last"}));
                }
            } else if ui.button("Record").clicked() {
                st.act("sim.record_start", json!({}));
            }
            if ui
                .add_enabled(s.recordings.contains_key("last"), Button::new("Replay"))
                .on_hover_text("Re-run the last recording and adopt the result")
                .clicked()
            {
                st.act("sim.replay", json!({"name": "last", "adopt": true}));
                st.act("sim.start", json!({}));
            }
            ui.separator();
            ui.monospace(format!("tick {:>6}   t {:>7.2} s", s.world.tick, s.world.time()));
            if s.world.is_recording() {
                ui.label(RichText::new("REC").color(RED).strong());
            }
            if !s.running {
                ui.label(RichText::new("paused").color(AMBER));
            }
            ui.separator();
            ui.label(RichText::new(format!("{:.0} fps", st.fps)).color(DIM));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{}  [{}]", s.adapter.name, s.adapter.backend)).color(DIM));
            });
        });

        ui.horizontal_wrapped(|ui| {
            ui.label("Render");
            ComboBox::from_id_salt("render_mode").selected_text(s.mode.name()).show_ui(ui, |ui| {
                for m in RenderMode::ALL {
                    if ui.selectable_label(s.mode == m, m.name()).clicked() {
                        st.act("render.set_mode", json!({"mode": m.name()}));
                    }
                }
            });
            ui.label("Lighting");
            ComboBox::from_id_salt("lighting").selected_text(s.lighting.name.as_str()).show_ui(ui, |ui| {
                for p in Lighting::PRESETS {
                    if ui.selectable_label(s.lighting.name == p, p).clicked() {
                        st.act("env.set", json!({"lighting": p}));
                    }
                }
            });
            ui.separator();
            ui.label("Overlays");
            let mut o = s.overlays;
            let mut changed = false;
            for (label, flag) in [
                ("skeleton", &mut o.skeleton),
                ("axes", &mut o.joint_axes),
                ("collision", &mut o.collision),
                ("gaze", &mut o.gaze),
                ("contacts", &mut o.contacts),
                ("velocity", &mut o.velocity),
                ("percepts", &mut o.percepts),
                ("intent", &mut o.intent),
                ("balance", &mut o.balance),
            ] {
                changed |= ui.toggle_value(flag, label).changed();
            }
            if changed {
                st.act("overlays.set", json!({"overlays": serde_json::to_value(o).unwrap_or(Value::Null)}));
            }
            ui.separator();
            ui.toggle_value(&mut st.follow, "follow").on_hover_text("Keep the camera on the selected creature");
        });
    });
}
