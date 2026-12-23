//! Right panel: live internal state, motor diagnostics and anatomy.
use crate::state::UiState;
use crate::widgets::{bar, clip, intent_color, kv, plot, ACCENT, AMBER, DIM, GREEN, RED};
use egui::{CollapsingHeader, Color32, RichText, Ui};
use thrum_sim::Creature;
use thrum_tools::Session;

pub fn show(ui: &mut Ui, s: &Session, st: &mut UiState) {
    egui::Panel::right("right").default_size(340.0).size_range(270.0..=560.0).resizable(true).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let Some(c) = st.selected.clone().and_then(|id| s.world.creature(&id)) else {
                ui.colored_label(DIM, "No creature selected.");
                return;
            };
            ui.heading(&c.id);
            CollapsingHeader::new("Internal state").default_open(true).show(ui, |ui| internal(ui, c, st));
            CollapsingHeader::new("Motor diagnostics").default_open(true).show(ui, |ui| motor(ui, c, st));
            CollapsingHeader::new("Anatomy").default_open(false).show(ui, |ui| anatomy(ui, c));
        });
    });
}

fn internal(ui: &mut Ui, c: &Creature, st: &UiState) {
    let m = c.mind.state();
    bar(ui, "arousal", m.arousal, 0.0, 1.0, Color32::from_rgb(235, 160, 70));
    bar(ui, "fear", m.fear, 0.0, 1.0, RED);
    bar(ui, "fatigue", m.fatigue, 0.0, 1.0, Color32::from_rgb(130, 140, 200));
    bar(ui, "curiosity", m.curiosity, 0.0, 1.0, ACCENT);
    bar(ui, "attention", m.attention, 0.0, 1.0, Color32::from_rgb(190, 130, 235));
    bar(ui, "mood", m.mood, -1.0, 1.0, GREEN);

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("intent").color(DIM));
        ui.label(RichText::new(&c.intent.intent_id).strong().color(intent_color(&c.intent.intent_id)));
        ui.colored_label(DIM, format!("for {:.1} s", m.intent_time));
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("focus").color(DIM));
        ui.label(c.intent.focus_id.clone().or_else(|| m.focus.clone()).unwrap_or_else(|| "none".to_string()));
    });

    if let Some(u) = st.explain["utilities"].as_object() {
        ui.add_space(4.0);
        ui.label(RichText::new("Intent utilities").strong());
        let mut rows: Vec<(&String, f32)> = u.iter().map(|(k, v)| (k, v.as_f64().unwrap_or(0.0) as f32)).collect();
        rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let hi = rows.iter().map(|r| r.1).fold(1.0, f32::max);
        let lo = rows.iter().map(|r| r.1).fold(0.0, f32::min);
        for (name, v) in rows {
            let active = *name == c.intent.intent_id;
            let col = intent_color(name);
            bar(ui, &clip(&if active { format!("> {name}") } else { name.clone() }, 11), v, lo, hi, if active { col } else { col.gamma_multiply(0.55) });
        }
    }

    ui.add_space(4.0);
    ui.label(RichText::new(format!("Percepts ({})", m.percepts.len())).strong());
    if m.percepts.is_empty() {
        ui.colored_label(DIM, "nothing perceived");
    } else {
        egui::Grid::new("percepts").striped(true).spacing([8.0, 2.0]).show(ui, |ui| {
            for h in ["id", "dist m", "vis", "famil.", "threat", "interest"] {
                ui.label(RichText::new(h).color(DIM));
            }
            ui.end_row();
            for p in m.percepts.values() {
                ui.label(clip(&p.id, 14)).on_hover_text(&p.id);
                ui.label(format!("{:.2}", p.distance));
                ui.label(if p.visible { "yes" } else { "no" });
                ui.label(format!("{:.2}", p.familiarity));
                let t = ui.label(format!("{:.2}", p.threat));
                if p.threat > 0.5 {
                    t.on_hover_text("high threat");
                }
                ui.label(format!("{:.2}", p.interest));
                ui.end_row();
            }
        });
    }
}

fn motor(ui: &mut Ui, c: &Creature, st: &UiState) {
    let d = &c.frame.diag;
    egui::Grid::new("motor").num_columns(2).spacing([14.0, 2.0]).show(ui, |ui| {
        kv(ui, "speed", format!("{:.3} m/s  ({:.0}% of top)", d.speed, d.speed_frac * 100.0));
        kv(ui, "yaw rate", format!("{:.2} rad/s", d.yaw_rate));
        kv(ui, "body height", format!("{:+.4} m", d.body_height));
        kv(ui, "breath", format!("{:.2}", d.breath));
        kv(ui, "blink", format!("{:.2}", d.blink));
        kv(ui, "foot slide", format!("{:.4} m", d.foot_slide));
        kv(ui, "penetration", format!("{:.4} m", d.penetration));
        kv(ui, "joint limit excess", format!("{:.3} rad", d.limit_excess));
        kv(ui, "max joint speed", format!("{:.2} rad/s", d.max_joint_speed));
        kv(ui, "max joint accel", format!("{:.1} rad/s2", d.max_joint_accel));
        kv(ui, "balance margin", format!("{:+.4} m", d.balance_margin));
        kv(ui, "gaze error", d.gaze_error.map(|e| format!("{:.1} deg", e.to_degrees())).unwrap_or_else(|| "no focus".to_string()));
        kv(ui, "body accel", format!("{:.2} m/s2", d.body_accel));
    });
    if d.foot_slide > 0.003 || d.penetration > 0.002 {
        ui.colored_label(AMBER, "foot slide or penetration above tolerance");
    }
    ui.add_space(4.0);
    ui.label(RichText::new(format!("Legs ({} swinging)", d.swinging)).strong());
    for ct in &d.contacts {
        let (txt, col) = if ct.planted { ("planted", GREEN) } else { ("swing", AMBER) };
        ui.horizontal(|ui| {
            ui.add_sized([86.0, 16.0], egui::Label::new(clip(&ct.leg, 13)));
            ui.colored_label(col, txt);
            ui.colored_label(DIM, format!("ext {:.2}{}", ct.extension, if ct.reached { "" } else { "  unreached" }));
        });
    }
    if !d.events.is_empty() {
        ui.colored_label(DIM, format!("events: {}", d.events.join(", ")));
    }
    ui.add_space(6.0);
    ui.label(RichText::new(format!("Last {} ticks", st.plots.speed.len())).strong());
    plot(ui, "speed m/s", &st.plots.speed, ACCENT, None);
    plot(ui, "body height m", &st.plots.height, Color32::from_rgb(235, 215, 90), None);
    plot(ui, "fear", &st.plots.fear, RED, Some((0.0, 1.0)));
    plot(ui, "arousal", &st.plots.arousal, Color32::from_rgb(235, 160, 70), Some((0.0, 1.0)));
}

fn anatomy(ui: &mut Ui, c: &Creature) {
    let sk = &c.assets.skeleton;
    let st = &c.assets.stats;
    egui::Grid::new("mesh_stats").num_columns(2).show(ui, |ui| {
        kv(ui, "vertices", st.vertices.to_string());
        kv(ui, "triangles", st.triangles.to_string());
        kv(ui, "field grid", format!("{} x {} x {}", st.grid[0], st.grid[1], st.grid[2]));
        kv(ui, "cell size", format!("{:.4} m", st.cell_size));
        kv(ui, "field / mesh", format!("{:.1} / {:.1} ms", st.field_ms, st.mesh_ms));
        kv(ui, "bones", sk.bones.len().to_string());
        kv(ui, "eyes / proxies", format!("{} / {}", sk.eyes.len(), sk.proxies.len()));
        kv(ui, "decals", c.assets.decals.len().to_string());
    });
    if let Some(g) = c.def.generator.as_ref() {
        egui::Grid::new("generator_stats").num_columns(2).show(ui, |ui| {
            kv(ui, "generator", "generated");
            kv(ui, "species", clip(&g.species, 40));
            kv(ui, "seed", g.seed.to_string());
            kv(ui, "overrides", g.overrides.len().to_string());
            kv(ui, "diagnostics", c.assets.gen_diagnostics.len().to_string());
        });
    }
    CollapsingHeader::new(format!("Chains ({})", sk.chains.len())).id_salt("chains").show(ui, |ui| {
        for ch in &sk.chains {
            ui.label(format!("{}  {:?}  {:?}  {} bones", ch.id, ch.kind, ch.side, ch.bones.len()));
        }
    });
    CollapsingHeader::new(format!("Bones ({})", sk.bones.len())).id_salt("bones").show(ui, |ui| {
        let mut depth = vec![0usize; sk.bones.len()];
        for (i, b) in sk.bones.iter().enumerate() {
            depth[i] = b.parent.map(|p| depth.get(p as usize).copied().unwrap_or(0) + 1).unwrap_or(0);
        }
        egui::ScrollArea::both().id_salt("bone_tree").max_height(260.0).show(ui, |ui| {
            for (i, b) in sk.bones.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add_space(depth[i].min(12) as f32 * 11.0);
                    ui.label(&b.name);
                    ui.colored_label(DIM, format!("{:?}  {:.1} cm", b.role, b.length * 100.0));
                });
            }
        });
    });
}
