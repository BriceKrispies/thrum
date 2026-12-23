//! The left side panel: seed and species, overview, anatomy, traits, development, mesh and material.

use super::widgets::{bar, diagnostics_list, kv, num, section, short_hash, swatch, text_of};
use crate::state::{path, AppState};
use egui::{RichText, Ui};
use serde_json::Value;
use std::collections::BTreeMap;
use thrum_gen_render::RenderPassKind;

pub fn draw(ui: &mut Ui, app: &mut AppState) {
    section(ui, app, "species", "Seed and species", true, seed_and_species);
    section(ui, app, "overview", "Creature overview", true, overview);
    section(ui, app, "anatomy", "Anatomical graph", true, anatomy);
    section(ui, app, "traits", "Genetic traits", false, traits);
    section(ui, app, "development", "Developmental state", false, development);
    section(ui, app, "mesh", "Mesh and rig debug", false, mesh);
    section(ui, app, "material", "Material", false, material);
}

fn seed_and_species(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        ui.label("Species");
        let names = app.species_names.clone();
        egui::ComboBox::from_id_salt("species_combo").selected_text(app.fields.species.clone()).show_ui(ui, |ui| {
            for name in names {
                ui.selectable_value(&mut app.fields.species, name.clone(), name);
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label("or path");
        ui.text_edit_singleline(&mut app.fields.species);
    });
    ui.horizontal(|ui| {
        ui.label("Seed");
        if ui.button("\u{2212}").clicked() {
            app.fields.seed = app.fields.seed.saturating_sub(1);
        }
        ui.add(egui::DragValue::new(&mut app.fields.seed));
        if ui.button("+").clicked() {
            app.fields.seed = app.fields.seed.saturating_add(1);
        }
        if ui.button("Random").clicked() {
            app.fields.seed = app.random_seed();
        }
    });
    if ui.button("Generate").clicked() {
        app.generate();
    }
    ui.separator();
    ui.label(RichText::new("Open live (hot reload)").strong());
    ui.horizontal(|ui| {
        ui.label("species file");
        ui.text_edit_singleline(&mut app.fields.live_species);
    });
    ui.horizontal(|ui| {
        ui.label("events file");
        ui.text_edit_singleline(&mut app.fields.live_events);
    });
    ui.horizontal(|ui| {
        if ui.button("Open live").clicked() {
            app.open_live();
        }
        ui.label("seed above");
    });
    ui.horizontal(|ui| {
        ui.label("shaders dir");
        ui.text_edit_singleline(&mut app.fields.shaders);
    });
    if ui.button("Watch shaders").clicked() {
        let dir = app.fields.shaders.clone();
        app.open_shaders(&dir);
    }
}

fn overview(ui: &mut Ui, app: &mut AppState) {
    let Some(c) = app.caches.inspect.as_ref().map(|c| c.value["creature"].clone()) else {
        ui.label("no creature");
        return;
    };
    kv(ui, "id", text_of(&c["creature_id"]));
    kv(ui, "species", format!("{} r{}", text_of(&c["species"]["id"]), text_of(&c["species"]["revision"])));
    kv(ui, "seed", text_of(&c["seed"]));
    kv(ui, "tick", text_of(&c["tick"]));
    kv(ui, "stage", text_of(&c["stage"]));
    bar(ui, "growth", num(&c["growth"]), 0.0, 1.0);
    kv(ui, "height / length", format!("{:.3} m / {:.3} m", num(&c["height_m"]), num(&c["length_m"])));
    let features: Vec<String> = c["features"].as_array().map(|a| a.iter().map(text_of).collect()).unwrap_or_default();
    kv(ui, "features", if features.is_empty() { "none".to_string() } else { features.join(", ") });
    kv(ui, "palette / pattern", format!("{} / {}", text_of(&c["palette"]), text_of(&c["pattern"])));
    kv(ui, "events", text_of(&c["event_count"]));
    kv(ui, "nodes / bones", format!("{} / {}", text_of(&c["nodes"]), text_of(&c["bones"])));
    kv(ui, "state hash", short_hash(&c["state_hash"]));
    match c["branched_from"].as_object() {
        Some(b) => {
            kv(ui, "branched from", format!("{} at tick {}", text_of(&b["creature_id"]), text_of(&b["tick"])));
        }
        None => kv(ui, "branched from", "-"),
    }
}

fn anatomy(ui: &mut Ui, app: &mut AppState) {
    let Some(nodes) = app.caches.anatomy.as_ref().and_then(|c| path(&c.value, "nodes").as_array().cloned()) else {
        ui.label("no anatomy");
        return;
    };
    let mut children: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut roots = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        match n["parent"].as_str() {
            Some(p) => children.entry(p.to_string()).or_default().push(i),
            None => roots.push(i),
        }
    }
    let selected = app.session.view.selection.clone();
    let mut clicked: Option<String> = None;
    for root in roots {
        tree(ui, &nodes, &children, root, selected.as_deref(), &mut clicked);
    }
    if let Some(id) = clicked {
        app.select_node(Some(id));
    }
    if let Some(node) = selected.as_deref().and_then(|s| nodes.iter().find(|n| n["id"] == s)) {
        ui.separator();
        node_details(ui, node);
        if ui.button("Clear selection").clicked() {
            app.select_node(None);
        }
    }
}

fn tree(ui: &mut Ui, nodes: &[Value], children: &BTreeMap<String, Vec<usize>>, index: usize, selected: Option<&str>, clicked: &mut Option<String>) {
    let node = &nodes[index];
    let id = node["id"].as_str().unwrap_or("?");
    let label = format!("{id}  [{} / {}]  {:.2} m", text_of(&node["kind"]), text_of(&node["role"]), num(&node["length_m"]));
    if ui.selectable_label(selected == Some(id), label).clicked() {
        *clicked = Some(id.to_string());
    }
    if let Some(kids) = children.get(id) {
        ui.indent(id, |ui| {
            for &k in kids {
                tree(ui, nodes, children, k, selected, clicked);
            }
        });
    }
}

fn node_details(ui: &mut Ui, node: &Value) {
    ui.label(RichText::new(format!("Selected: {}", text_of(&node["id"]))).strong());
    kv(ui, "structure", text_of(&node["structure"]));
    kv(ui, "category / side", format!("{} / {}", text_of(&node["category"]), text_of(&node["side"])));
    kv(ui, "parent", format!("{} at {}", text_of(&node["parent"]), text_of(&node["attach_anchor"])));
    kv(ui, "stiffness / blend / truncation", format!("{:.2} / {:.3} / {:.2}", num(&node["stiffness"]), num(&node["blend"]), num(&node["truncation"])));
    if let Some(segments) = node["segments"].as_array() {
        ui.label("Segments and joints");
        for s in segments {
            let j = &s["joint"];
            ui.label(
                RichText::new(format!(
                    "{}: {} ({}) min {} max {}",
                    text_of(&s["id"]),
                    text_of(&j["role"]),
                    text_of(&j["kind"]),
                    vec3(&j["min_deg"]),
                    vec3(&j["max_deg"])
                ))
                .small(),
            );
        }
    }
    if let Some(anchors) = node["anchors"].as_object() {
        if !anchors.is_empty() {
            ui.label(format!("Anchors: {}", anchors.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
    }
    if let Some(list) = node["feature_anchors"].as_array() {
        for a in list {
            ui.label(
                RichText::new(format!(
                    "feature anchor {} ({}) t={} angle={} size={} {}",
                    text_of(&a["id"]),
                    text_of(&a["kind"]),
                    text_of(&a["coord"]["t"]),
                    text_of(&a["coord"]["angle"]),
                    text_of(&a["size"]),
                    text_of(&a["status"])
                ))
                .small(),
            );
        }
    }
}

fn vec3(v: &Value) -> String {
    let a: Vec<String> = v.as_array().map(|a| a.iter().map(|x| format!("{:.0}", num(x))).collect()).unwrap_or_default();
    format!("({})", a.join(", "))
}

fn traits(ui: &mut Ui, app: &mut AppState) {
    let Some(list) = app.caches.inspect.as_ref().and_then(|c| c.value["traits"].as_array().cloned()) else {
        ui.label("no traits");
        return;
    };
    egui::Grid::new("traits_grid").num_columns(4).striped(true).show(ui, |ui| {
        ui.label(RichText::new("trait").strong());
        ui.label(RichText::new("value in range").strong());
        ui.label(RichText::new("category").strong());
        ui.label("");
        ui.end_row();
        for t in &list {
            let (v, lo, hi) = (num(&t["value"]), num(&t["min"]), num(&t["max"]));
            ui.label(text_of(&t["id"]));
            let fraction = if hi > lo { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(fraction).text(format!("{v:.3}  ({lo:.2}..{hi:.2})")).desired_width(180.0));
            ui.label(text_of(&t["category"]));
            ui.label(RichText::new(text_of(&t["description"])).weak().small());
            ui.end_row();
        }
    });
}

fn development(ui: &mut Ui, app: &mut AppState) {
    let Some(d) = app.caches.inspect.as_ref().map(|c| c.value["development"].clone()) else {
        ui.label("no creature");
        return;
    };
    kv(ui, "stage", text_of(&d["stage"]));
    kv(ui, "tick", text_of(&d["tick"]));
    bar(ui, "maturation", num(&d["maturation"]), 0.0, 1.0);
    bar(ui, "growth", num(&d["growth"]), 0.0, 1.0);
    bar(ui, "elder", num(&d["elder"]), 0.0, 1.0);
    ui.separator();
    ui.label(RichText::new("Temporary").strong());
    bar(ui, "nutrition", num(&d["nutrition"]), 0.0, 2.0);
    kv(ui, "nutrition hold (ticks)", text_of(&d["temporary"]["nutrition_hold"]));
    if let Some(exposure) = d["temporary"]["exposure"].as_object() {
        for (k, v) in exposure {
            bar(ui, &format!("exposure {k}"), num(v), 0.0, 1.0_f64.max(num(v)));
        }
    }
    ui.separator();
    ui.label(RichText::new("Persistent").strong());
    bar(ui, "nourishment", num(&d["nourishment"]), -1.0, 1.0);
    if let Some(a) = d["persistent"]["adaptations"].as_object() {
        for (k, v) in a {
            bar(ui, &format!("adapt {k}"), num(v), 0.0, 1.0);
        }
    }
    if let Some(c) = d["persistent"]["conditioning"].as_object() {
        for (k, v) in c {
            bar(ui, &format!("condition {k}"), num(v), -1.0, 1.0);
        }
    }
    ui.separator();
    ui.label(RichText::new("Permanent").strong());
    match d["permanent"]["features"].as_object() {
        Some(f) if !f.is_empty() => {
            for (k, v) in f {
                kv(ui, &format!("feature {k}"), format!("active since tick {}", text_of(&v["tick"])));
            }
        }
        _ => kv(ui, "features", "none"),
    }
    if let Some(list) = d["permanent"]["injuries"].as_array() {
        for i in list {
            kv(
                ui,
                &format!("injury {}", text_of(&i["target"])),
                format!("{} severity {} healed {} (tick {})", text_of(&i["injury"]), text_of(&i["severity"]), text_of(&i["healed"]), text_of(&i["tick"])),
            );
        }
    }
    if let Some(list) = d["permanent"]["anchors"].as_array() {
        for a in list {
            kv(ui, &format!("anchor {}", text_of(&a["kind"])), format!("on {} ({})", text_of(&a["node"]), text_of(&a["status"])));
        }
    }
    if let Some(list) = d["permanent"]["removed"].as_array() {
        if !list.is_empty() {
            kv(ui, "removed", list.iter().map(text_of).collect::<Vec<_>>().join(", "));
        }
    }
    if let Some(t) = d["permanent"]["truncated"].as_object() {
        for (k, v) in t {
            kv(ui, &format!("truncated {k}"), format!("{} of its length left", text_of(v)));
        }
    }
}

fn mesh(ui: &mut Ui, app: &mut AppState) {
    ui.horizontal(|ui| {
        ui.label("Pass");
        egui::ComboBox::from_id_salt("pass_combo").selected_text(app.session.view.pass.name()).show_ui(ui, |ui| {
            for p in RenderPassKind::ALL {
                ui.selectable_value(&mut app.session.view.pass, p, p.name());
            }
        });
    });
    let o = &mut app.session.view.overlays;
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut o.wireframe, "wireframe");
        ui.checkbox(&mut o.skeleton, "skeleton");
        ui.checkbox(&mut o.joint_axes, "joint axes");
        ui.checkbox(&mut o.normals, "normals");
        ui.checkbox(&mut o.contacts, "contacts");
    });
    ui.horizontal(|ui| {
        ui.label("Quality");
        egui::ComboBox::from_id_salt("quality_combo").selected_text(app.fields.quality.clone()).show_ui(ui, |ui| {
            for q in ["low", "medium", "high"] {
                ui.selectable_value(&mut app.fields.quality, q.to_string(), q);
            }
        });
    });
    app.ensure_mesh();
    let Some(m) = app.caches.mesh.as_ref().map(|c| c.value.clone()) else { return };
    if m.is_null() {
        ui.label("mesh statistics unavailable (see the diagnostics log)");
        return;
    }
    let r = &m["report"];
    kv(ui, "valid", text_of(&m["valid"]));
    kv(ui, "vertices / triangles", format!("{} / {}", text_of(&r["vertices"]), text_of(&r["triangles"])));
    kv(ui, "components", text_of(&r["connected_components"]));
    kv(ui, "non-manifold / boundary edges", format!("{} / {}", text_of(&r["non_manifold_edges"]), text_of(&r["boundary_edges"])));
    kv(ui, "degenerate triangles", text_of(&r["degenerate_triangles"]));
    kv(ui, "self-intersections", text_of(&r["self_intersections"]));
    kv(ui, "area / volume", format!("{:.4} m2 / {:.5} m3", num(&r["surface_area"]), num(&r["volume"])));
    kv(ui, "bones", text_of(&m["rig"]["bones"]));
    kv(ui, "geometry hash", short_hash(&m["geometry_hash"]));
    kv(ui, "rig hash", short_hash(&m["rig_hash"]));
    let t = &m["timings_ms"];
    kv(
        ui,
        "timings (ms)",
        format!(
            "anatomy {:.1}, mesh {:.1}, rig {:.1}, texture {:.1}, total {:.1}{}",
            num(&t["anatomy_ms"]),
            num(&t["mesh_ms"]),
            num(&t["rig_ms"]),
            num(&t["texture_ms"]),
            num(&t["total_ms"]),
            if t["geometry_cached"] == true { " (cached)" } else { "" }
        ),
    );
    ui.label(RichText::new("Findings").strong());
    diagnostics_list(ui, &r["diagnostics"]);
    diagnostics_list(ui, &m["rig"]["diagnostics"]);
    diagnostics_list(ui, &m["skin"]["diagnostics"]);
    ui.label(RichText::new("Cache").strong());
    if let Some(cache) = m["cache"].as_object() {
        for (k, v) in cache {
            ui.label(RichText::new(format!("{k}: {}", compact(v))).monospace().small());
        }
    }
}

fn compact(v: &Value) -> String {
    match v {
        Value::Object(m) => m.iter().map(|(k, v)| format!("{k}={}", text_of(v))).collect::<Vec<_>>().join(" "),
        other => text_of(other),
    }
}

fn material(ui: &mut Ui, app: &mut AppState) {
    let Some(m) = app.caches.inspect.as_ref().map(|c| c.value["material"].clone()) else {
        ui.label("no creature");
        return;
    };
    if m.is_null() {
        return;
    }
    kv(ui, "palette", text_of(&m["palette"]));
    for part in ["base", "belly", "accent", "feature", "eye"] {
        swatch(ui, part, &m[part]);
    }
    let p = &m["pattern"];
    kv(ui, "pattern", format!("{} scale {} contrast {}", text_of(&p["kind"]), text_of(&p["scale"]), text_of(&p["contrast"])));
    kv(ui, "surface", text_of(&m["surface"]));
    bar(ui, "coat", num(&m["coat"]), 0.0, 1.0);
    bar(ui, "greying", num(&m["greying"]), 0.0, 1.0);
    bar(ui, "sheen", num(&m["sheen"]), 0.0, 1.0);
    bar(ui, "roughness", num(&m["roughness"]), 0.0, 1.0);
    if let Some(marks) = m["marks"].as_array() {
        ui.label(RichText::new(format!("Marks ({})", marks.len())).strong());
        for mark in marks {
            let line = format!(
                "{} on {} size {} strength {} {}",
                text_of(&mark["kind"]),
                text_of(&mark["node"]),
                text_of(&mark["size"]),
                text_of(&mark["strength"]),
                text_of(&mark["color"])
            );
            ui.label(RichText::new(line).small());
        }
    }
}
