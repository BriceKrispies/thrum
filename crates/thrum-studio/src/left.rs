//! Left panel: creature list and editing sections.
use crate::state::{ParamRow, UiState};
use crate::stim::{self, Armed, Rel};
use crate::widgets::{clip, AMBER, DIM, RED};
use egui::{Button, CollapsingHeader, RichText, Ui};
use serde_json::{json, Value};
use thrum_core::blueprint::Severity;
use thrum_core::def::TRAIT_NAMES;
use thrum_core::world::Terrain;
use thrum_sim::Creature;
use thrum_tools::Session;

pub fn show(ui: &mut Ui, s: &Session, st: &mut UiState) {
    egui::Panel::left("left").default_size(340.0).size_range(270.0..=560.0).resizable(true).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            CollapsingHeader::new("Creature").default_open(true).show(ui, |ui| creature_section(ui, s, st));
            let sel = st.selected.clone().and_then(|id| s.world.creature(&id));
            if let Some(c) = sel {
                let title = if c.def.generator.is_some() { "Generator" } else { "Morphology" };
                CollapsingHeader::new(title).default_open(true).show(ui, |ui| morphology(ui, c, st));
                CollapsingHeader::new("Personality").default_open(false).show(ui, |ui| personality(ui, c, st));
                CollapsingHeader::new("Materials").default_open(false).show(ui, |ui| materials(ui, c, st));
                CollapsingHeader::new("Revisions").default_open(false).show(ui, |ui| revisions(ui, c, st));
                if c.def.generator.is_some() {
                    CollapsingHeader::new("Generator workspace").default_open(true).show(ui, |ui| crate::gen_panels::show(ui, s, c, st));
                }
            }
            CollapsingHeader::new("Stimuli").default_open(true).show(ui, |ui| stimuli(ui, s, st));
            CollapsingHeader::new("Environment").default_open(false).show(ui, |ui| environment(ui, s, st));
            CollapsingHeader::new("Reference").default_open(false).show(ui, |ui| crate::reference::section(ui, s, st));
        });
    });
}

fn creature_section(ui: &mut Ui, s: &Session, st: &mut UiState) {
    if s.world.creatures.is_empty() {
        ui.colored_label(DIM, "No creature loaded. Enter a definition path below.");
    }
    for c in &s.world.creatures {
        let sel = st.selected.as_deref() == Some(c.id.as_str());
        ui.horizontal(|ui| {
            if ui.selectable_label(sel, &c.id).clicked() {
                st.selected = Some(c.id.clone());
            }
            ui.colored_label(DIM, format!("{}  ·  {} bones", c.intent.intent_id, c.assets.skeleton.bones.len()));
            if let Some(src) = &c.override_source {
                ui.colored_label(AMBER, format!("imported: {}", clip(src, 24)));
            }
        });
    }
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut st.load_path).desired_width(ui.available_width() - 60.0).hint_text("creatures/name.json"));
        if ui.button("Load").clicked() {
            let path = st.load_path.trim().to_string();
            if !path.is_empty() {
                st.act_tagged("creature.create", json!({"path": path}), crate::state::Tag::Load);
            }
        }
    });
    let cid = st.selected.clone();
    // Rebuild and rig regeneration rebuild morphology parts; a generated creature has none.
    let part_based = cid.as_ref().and_then(|id| s.world.creature(id)).map(|c| c.def.generator.is_none()).unwrap_or(false);
    ui.horizontal_wrapped(|ui| {
        let has = cid.is_some();
        if ui.add_enabled(has, Button::new("Save")).on_hover_text("Write the live definition back to its file").clicked() {
            st.act("creature.save", json!({"creature": cid}));
        }
        if part_based && ui.add_enabled(has, Button::new("Rebuild")).on_hover_text("Rebuild geometry, rig, weights and paint").clicked() {
            st.act("creature.rebuild", json!({"creature": cid}));
        }
        if part_based && ui.add_enabled(has, Button::new("Regenerate rig")).clicked() {
            st.act("creature.regenerate_rig", json!({"creature": cid}));
        }
        if ui.add_enabled(has, Button::new("Remove")).clicked() {
            st.act("creature.remove", json!({"creature": cid}));
        }
    });
}

fn unit_of(doc: &str) -> Option<&str> {
    let end = doc.rfind(')')?;
    let start = doc[..end].rfind('(')?;
    let u = &doc[start + 1..end];
    (end + 1 == doc.len() && !u.is_empty() && u.len() <= 6 && !u.contains(' ')).then_some(u)
}

fn morphology(ui: &mut Ui, c: &Creature, st: &mut UiState) {
    let cid = c.id.clone();
    let parts = std::mem::take(&mut st.params.parts);
    for (pid, kind, rows) in &parts {
        CollapsingHeader::new(format!("{pid}  ({})", kind.to_lowercase())).id_salt(("part", pid)).default_open(false).show(ui, |ui| {
            for row in rows {
                param_slider(ui, st, &cid, row);
            }
        });
    }
    st.params.parts = parts;

    if let Some(rep) = st.last_apply.clone() {
        ui.separator();
        rebuild_report(ui, &rep);
    }
    if c.def.generator.is_some() {
        // A generated creature's checks are its generator's diagnostics.
        ui.separator();
        let diags = &c.assets.gen_diagnostics;
        if diags.is_empty() {
            ui.colored_label(DIM, "No generator diagnostics.");
        } else {
            ui.label(RichText::new(format!("Generator diagnostics ({})", diags.len())).strong());
            for d in diags {
                ui.colored_label(AMBER, format!("{:?}  {}", d.severity, d.code)).on_hover_text(&d.message);
                ui.colored_label(DIM, format!("    {}", clip(&d.message, 90)));
            }
        }
        return;
    }
    let issues = &c.assets.blueprint.issues;
    ui.separator();
    if issues.is_empty() {
        ui.colored_label(DIM, "No constraint issues.");
    } else {
        ui.label(RichText::new(format!("Constraint issues ({})", issues.len())).strong());
        for i in issues {
            let (col, tag) = match i.severity {
                Severity::Error => (RED, "error"),
                Severity::Warning => (AMBER, "warning"),
            };
            ui.colored_label(col, format!("{tag}  {}  ({})", i.code, i.part)).on_hover_text(&i.message);
            ui.colored_label(DIM, format!("    {}", clip(&i.message, 90)));
        }
    }
}

fn param_slider(ui: &mut Ui, st: &mut UiState, cid: &str, row: &ParamRow) {
    let label = match unit_of(&row.doc) {
        Some(u) => format!("{} [{u}]", row.name),
        None => row.name.clone(),
    };
    let key = format!("{cid}/{}", row.path);
    let path = row.path.clone();
    let creature = cid.to_string();
    st.slider(ui, &key, row.value, (row.min, row.max), &label, &row.doc, &move |v| {
        ("creature.set_param".to_string(), json!({"creature": creature, "path": path, "value": v}))
    });
}

fn rebuild_report(ui: &mut Ui, rep: &Value) {
    ui.label(RichText::new("Last rebuild").strong());
    if rep["unchanged"].as_bool().unwrap_or(false) {
        ui.colored_label(DIM, "no effective change");
        return;
    }
    if let Some(ch) = rep["changed"].as_array() {
        let names: Vec<&str> = ch.iter().filter_map(|c| c.as_str()).collect();
        if !names.is_empty() {
            ui.colored_label(DIM, format!("changed: {}", names.join(", ")));
        }
    }
    match &rep["rebuilt"] {
        Value::Array(a) => {
            for r in a {
                let (n, ms) = (r[0].as_str().unwrap_or("?"), r[1].as_f64().unwrap_or(0.0));
                ui.label(format!("  {n}  {ms:.1} ms"));
            }
        }
        Value::Object(m) => {
            for (n, ms) in m {
                ui.label(format!("  {n}  {:.1} ms", ms.as_f64().unwrap_or(0.0)));
            }
        }
        _ => {}
    }
    if let Some(t) = rep["total_ms"].as_f64() {
        ui.label(format!("total {t:.1} ms"));
    }
}

fn personality(ui: &mut Ui, c: &Creature, st: &mut UiState) {
    for t in TRAIT_NAMES {
        let live = c.def.personality.get(t).unwrap_or(0.5);
        let key = format!("{}/personality.{t}", c.id);
        let (creature, path) = (c.id.clone(), format!("personality.{t}"));
        st.slider(ui, &key, live, (0.0, 1.0), t, "", &move |v| ("creature.set_param".to_string(), json!({"creature": creature, "path": path, "value": v})));
    }
}

fn materials(ui: &mut Ui, c: &Creature, st: &mut UiState) {
    let id = c.id.clone();
    if let Some(body) = c.def.materials.surfaces.get("body") {
        let cid = id.clone();
        st.color(ui, &format!("{id}/mat.body"), body.color, "body colour", &move |v| {
            ("creature.set_material".to_string(), json!({"creature": cid, "color": v}))
        });
        let cid = id.clone();
        st.slider(ui, &format!("{id}/mat.rough"), body.roughness, (0.0, 1.0), "roughness", "", &move |v| {
            ("creature.set_material".to_string(), json!({"creature": cid, "roughness": v}))
        });
    } else {
        ui.colored_label(DIM, "No `body` surface in this definition.");
    }
    let cid = id.clone();
    st.color(ui, &format!("{id}/mat.iris"), c.def.materials.eye.iris, "eye iris", &move |v| {
        ("creature.set_material".to_string(), json!({"creature": cid, "eye": {"iris": v}}))
    });
    let cid = id.clone();
    st.color(ui, &format!("{id}/mat.nose"), c.def.materials.nose_color, "nose", &move |v| {
        ("creature.set_material".to_string(), json!({"creature": cid, "nose_color": v}))
    });
}

fn revisions(ui: &mut Ui, c: &Creature, st: &mut UiState) {
    let cid = c.id.clone();
    ui.horizontal(|ui| {
        if ui.add_enabled(c.revisions.can_undo(), Button::new("Undo")).clicked() {
            st.act("revision.undo", json!({"creature": cid}));
        }
        if ui.add_enabled(c.revisions.can_redo(), Button::new("Redo")).clicked() {
            st.act("revision.redo", json!({"creature": cid}));
        }
        ui.colored_label(DIM, format!("{} revisions", st.revs.rows.len()));
    });
    let rows = std::mem::take(&mut st.revs.rows);
    egui::ScrollArea::vertical().id_salt("revs").max_height(170.0).show(ui, |ui| {
        for r in rows.iter().rev() {
            ui.horizontal(|ui| {
                let head = if r.is_head { "●" } else { " " };
                ui.label(RichText::new(format!("{head} #{}", r.seq)).monospace());
                let resp = ui.label(clip(&r.message, 34));
                if !r.changed.is_empty() {
                    resp.on_hover_text(format!("changed: {}", r.changed.join(", ")));
                }
                if !r.is_head && ui.small_button("checkout").clicked() {
                    st.act("revision.checkout", json!({"creature": cid, "revision": r.id}));
                }
            });
        }
    });
    st.revs.rows = rows;
    let rejected: Vec<_> = c.revisions.rejected().collect();
    if !rejected.is_empty() {
        CollapsingHeader::new(RichText::new(format!("Rejected candidates ({})", rejected.len())).color(RED)).id_salt("rejected").show(ui, |ui| {
            for r in rejected.iter().rev().take(20) {
                ui.label(format!("#{}  {}  ({})", r.seq, clip(&r.message, 40), r.author));
                for e in &r.errors {
                    ui.colored_label(RED, format!("    {}", clip(e, 110))).on_hover_text(e);
                }
            }
        });
    }
}

fn stimuli(ui: &mut Ui, s: &Session, st: &mut UiState) {
    let Some(c) = st.selected.clone().and_then(|id| s.world.creature(&id)) else {
        ui.colored_label(DIM, "Select a creature to aim stimuli at.");
        return;
    };
    let rel = Rel::new(c.feedback.pos, c.feedback.yaw);
    let world = &s.world;
    let mut calls: Vec<(String, Value)> = Vec::new();
    let mut n = st.counter;
    let mut next = |prefix: &str| {
        n += 1;
        format!("{prefix}-{n}")
    };
    ui.horizontal_wrapped(|ui| {
        if ui.button("Ball ahead").clicked() {
            calls.push(stim::appear(world, &next("ball"), "ball", rel.at(1.0, 0.0), 0.04, [0.9, 0.3, 0.2]));
        }
        if ui.button("Ball to the side").clicked() {
            calls.push(stim::appear(world, &next("ball"), "ball", rel.at(0.4, 0.9), 0.04, [0.9, 0.3, 0.2]));
        }
        if ui.button("Approaching ball").on_hover_text("Appears 2.5 m ahead and rolls towards the creature at 0.5 m/s").clicked() {
            let id = next("ball");
            calls.push(stim::appear(world, &id, "ball", rel.at(2.5, 0.0), 0.04, [0.9, 0.3, 0.2]));
            calls.push(stim::mover(&id, rel.pos, 0.5));
        }
        if ui.button("Food").clicked() {
            calls.push(stim::appear(world, &next("food"), "food", rel.at(0.7, 0.15), 0.03, [0.4, 0.75, 0.25]));
        }
        if ui.button("Sound").clicked() {
            calls.push(stim::sound(rel.at(1.2, -0.8), 0.8, "clap"));
        }
        if ui.button("Startle").clicked() {
            calls.push(stim::startle(rel.at(0.8, 0.0), 0.9));
        }
        let part = c
            .def
            .morphology
            .parts
            .iter()
            .find(|p| p.id.contains("head"))
            .or(c.def.morphology.parts.first())
            .map(|p| p.id.clone())
            .unwrap_or_else(|| "head".to_string());
        if ui.button("Pat").clicked() {
            calls.push(stim::touch(&c.id, &part, 0.6, true));
        }
        if ui.button("Poke").clicked() {
            calls.push(stim::touch(&c.id, &part, 0.8, false));
        }
        if ui.add_enabled(!world.objects.is_empty(), Button::new("Remove objects")).clicked() {
            for o in &world.objects {
                calls.push(stim::remove(&o.id));
            }
        }
    });
    st.counter = n;
    for (m, p) in calls {
        st.act(&m, p);
    }
    ui.horizontal(|ui| {
        ui.label("Click to place:");
        for (a, name) in [(Armed::Ball, "ball"), (Armed::Food, "food"), (Armed::Sound, "sound")] {
            if ui.selectable_label(st.armed == Some(a), name).clicked() {
                st.armed = if st.armed == Some(a) { None } else { Some(a) };
            }
        }
    });
    if !world.objects.is_empty() {
        ui.colored_label(DIM, format!("{} objects in the world", world.objects.len()));
    }
}

fn environment(ui: &mut Ui, s: &Session, st: &mut UiState) {
    st.slider(ui, "env/light", s.world.env.light, (0.0, 1.0), "light", "Ambient light; low light shortens sight", &|v| {
        ("env.set".to_string(), json!({"light": v}))
    });
    st.slider(ui, "env/noise", s.world.env.noise, (0.0, 1.0), "noise", "Background noise; masks quiet sounds", &|v| {
        ("env.set".to_string(), json!({"noise": v}))
    });
    let flat = matches!(s.world.env.terrain, Terrain::Flat);
    ui.horizontal(|ui| {
        ui.label("Terrain");
        if ui.selectable_label(flat, "flat").clicked() && !flat {
            st.act("env.set", json!({"terrain": {"type": "flat"}}));
        }
        if ui.selectable_label(!flat, "hills").clicked() && flat {
            st.act("env.set", json!({"terrain": {"type": "hills", "amplitude": 0.05, "scale": 0.9, "seed": 7}}));
        }
    });
}
