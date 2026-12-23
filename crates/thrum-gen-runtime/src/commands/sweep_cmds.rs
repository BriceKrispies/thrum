//! Authoring aids for matching a reference: `revise sweep` renders one parameter at several values
//! side by side (nothing is written), and `design search` finds the parts, parameters, relations
//! and modules a phrase such as "ear thickness" is about.

use super::capture_cmds::{body_view_frame, body_view_names, camera};
use super::design_cmds::{author_of, check_proposal, known_part, tick_param, with_log};
use super::handlers::{creature_param, quality, summary, QUALITIES};
use super::render_cmds::{at_tick, save_png};
use super::{art_param, def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::design as d;
use crate::image::{contact_sheet, draw_text, fill, sheet_size, Tile};
use crate::session::{RenderOptions, SceneItem, Session};
use crate::synth::SynthOptions;
use serde_json::{json, Value};
use std::path::Path;
use thrum_gen_core::{AnimationRequest, CreatureDocument, OntogenError, Result, TextureImage};
use thrum_gen_design::{LevelMask, ProposedRevision, RevisionOp};
use thrum_gen_render::{Background, LightingPreset, RenderPassKind};

/// Most values one sweep renders.
const MAX_VALUES: usize = 12;

/// How a sweep pass is drawn: `beauty`, `clay`, or any render pass by name.
fn pass_of(name: &str) -> Result<(RenderPassKind, bool)> {
    match name {
        "beauty" => Ok((RenderPassKind::Beauty, false)),
        "clay" => Ok((RenderPassKind::Beauty, true)),
        other => RenderPassKind::parse(other).map(|k| (k, false)).ok_or_else(|| {
            OntogenError::new("command.invalid_param", format!("unknown pass `{other}`"))
                .subject("passes")
                .hint("passes: beauty, clay, silhouette, semantic, normals, depth, albedo, tissue, zones, masses")
        }),
    }
}

fn rejected_tile(w: u32, h: u32) -> TextureImage {
    let mut img = TextureImage::new(w, h);
    fill(&mut img, [70, 40, 40, 255]);
    draw_text(&mut img, 8, (h / 2) as i64, "REJECTED", 2, [240, 220, 220, 255]);
    img
}

fn slug(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

fn revise_sweep(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| sweep_inner(s, p))
}

fn sweep_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
    let base = session.synth.designed(&doc, LevelMask::ALL)?;
    let part = known_part(&base.design, p.need("part")?)?;
    let param = p.need("param")?.to_string();
    let current = base.design.part(&part).and_then(|x| x.params.get(&param)).map(|q| q.value).ok_or_else(|| {
        OntogenError::new("design.param_unknown", format!("part `{part}` has no parameter `{param}`"))
            .subjects([part.to_string(), format!("{part}#{param}")])
            .hint("`design part --part <id>` lists its parameters")
    })?;
    let values = p.numbers("values").unwrap_or_default();
    if values.is_empty() || values.len() > MAX_VALUES {
        return Err(OntogenError::new("command.invalid_param", format!("`values` needs 1 to {MAX_VALUES} numbers, got {}", values.len())).subject("values"));
    }
    let scale = p.str("mode") == Some("scale");
    let view = p.str("view").unwrap_or("three-quarter-front");
    if !body_view_names().any(|v| v == view) {
        return Err(OntogenError::new("command.invalid_param", format!("unknown view `{view}`"))
            .subject("view")
            .hint(format!("views: {}", body_view_names().collect::<Vec<_>>().join(", "))));
    }
    let passes: Vec<String> = p.list("passes").filter(|v| !v.is_empty()).unwrap_or_else(|| vec!["beauty".into(), "clay".into()]);
    let kinds = passes.iter().map(|x| pass_of(x)).collect::<Result<Vec<_>>>()?;
    let size = (p.ranged("width", 64, 2048)?.unwrap_or(384) as u32, p.ranged("height", 64, 2048)?.unwrap_or(384) as u32);
    sheet_size(size.0, size.1, (values.len() + 1) * kinds.len(), (values.len() + 1) as u32, true)?;
    let out = p.need("out")?.to_string();
    let synth = SynthOptions::new(quality(p), p.ranged("texture_size", 16, 4096)?.unwrap_or(512) as u32);

    // One framing for every column, from the current creature, so the renders compare.
    let current_art = session.synth.synthesize(&doc, synth)?;
    let (lo, hi) = match p.str("focus") {
        Some(focus) => d::focus_bounds(&current_art.geometry.mesh, focus).ok_or_else(|| {
            OntogenError::new("render.unknown_part", format!("no part `{focus}` has vertices in this creature"))
                .subject(focus.to_string())
                .hint(current_art.geometry.mesh.part_ids.join(", "))
        })?,
        None => (current_art.geometry.report.bounds_min, current_art.geometry.report.bounds_max),
    };
    let frame = body_view_frame(lo, hi, view).expect("a known view");
    let render = |s: &mut Session, creature: &CreatureDocument, pass: RenderPassKind, clay: bool| -> Result<TextureImage> {
        let mut o = RenderOptions { camera: camera(&frame), width: size.0, height: size.1, pass, clay, ..RenderOptions::default() };
        o.lighting = LightingPreset::Studio;
        o.background = Background::Studio;
        o.quality = synth.quality;
        o.texture_size = synth.texture_size;
        let item = SceneItem { doc: creature, animation: AnimationRequest::default(), offset: [0.0; 3], highlight_bone: None };
        Ok(s.render(&[item], &o)?.0)
    };

    // Column 0 is the creature as it is; then one column per value.
    let mut columns: Vec<(String, Option<CreatureDocument>, Value)> = Vec::new();
    columns.push((
        format!("current {current:.3}"),
        Some(doc.clone()),
        json!({ "value": current, "current": true, "accepted": true, "geometry_hash": current_art.geometry.geometry_hash,
            "realized": d::anatomy_measure(&base.design, &current_art.geometry.graph, &part) }),
    ));
    let allow = d::allow_with_mirrors(p.list("allow_identity_change").unwrap_or_default());
    for &v in &values {
        let op = if scale {
            RevisionOp::ScaleParam { part: part.clone(), param: param.clone(), factor: v }
        } else {
            RevisionOp::SetParam { part: part.clone(), param: param.clone(), value: v }
        };
        let proposed = ProposedRevision {
            ops: vec![op],
            reason: format!("sweep {part}#{param}"),
            author: author_of(session, p),
            resolves: Vec::new(),
            allow_identity_change: allow.clone(),
        };
        let label = if scale { format!("x{v}") } else { format!("{param}={v}") };
        match check_proposal(session, &doc, &base, proposed)? {
            Ok((log, design)) => {
                let candidate = with_log(&doc, &log)?;
                let art = session.synth.synthesize(&candidate, synth)?;
                let resolved = design.part(&part).and_then(|x| x.params.get(&param)).map(|q| q.value);
                let row = json!({ "value": v, "resolved": resolved, "accepted": true, "ops": log.revisions.last().map(|r| &r.ops),
                    "geometry_hash": art.geometry.geometry_hash, "realized": d::anatomy_measure(&design, &art.geometry.graph, &part) });
                columns.push((label, Some(candidate), row));
            }
            Err(rejection) => {
                let row = json!({ "value": v, "accepted": false, "findings": rejection.findings,
                    "subjects": d::finding_subjects(&rejection.findings) });
                columns.push((format!("{label} rejected"), None, row));
            }
        }
    }

    // A row per pass, a column per value.
    let mut tiles = Vec::new();
    for ((kind, clay), pass) in kinds.iter().zip(&passes) {
        for (label, candidate, _) in &columns {
            let image = match candidate {
                Some(c) => render(session, c, *kind, *clay)?,
                None => rejected_tile(size.0, size.1),
            };
            tiles.push(Tile { image, label: format!("{label} {pass}") });
        }
    }
    let title = format!("{} {part} {param} ({view})", doc.creature_id);
    let sheet = contact_sheet(&tiles, columns.len() as u32, &title)?;
    let stem = format!("sweep-{}-{}", slug(part.as_str()), slug(&param));
    let dir = Path::new(&out);
    let sheet_path = dir.join(format!("{stem}.png"));
    let hash = save_png(&sheet, &sheet_path)?;
    let rows: Vec<Value> = columns
        .into_iter()
        .map(|(label, _, mut row)| {
            row["label"] = json!(label);
            row
        })
        .collect();
    let table = json!({ "creature": doc.creature_id, "part": part, "param": param, "mode": if scale { "scale" } else { "set" },
        "view": view, "passes": passes, "focus": p.str("focus"), "columns": rows });
    let table_path = dir.join(format!("{stem}.json"));
    crate::session::write_atomic(&table_path, thrum_gen_core::pretty_json(&table)?.as_bytes())?;
    Ok(json!({
        "sheet": sheet_path.display().to_string(), "sheet_hash": hash, "table": table_path.display().to_string(),
        "columns": table["columns"], "written": false, "creature": summary(&doc),
    }))
}

// ------------------------------------------------------------------ design search

fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).map(|t| t.to_lowercase()).collect()
}

/// Every token occurs in the haystack.
fn matches(tokens: &[String], hay: &str) -> bool {
    let hay = hay.to_lowercase();
    tokens.iter().all(|t| hay.contains(t.as_str()))
}

fn design_search(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let query = p.need("query")?;
        let words = tokens(query);
        if words.is_empty() {
            return Err(OntogenError::new("command.invalid_param", "the query is empty").subject("query"));
        }
        let doc = at_tick(s.load_creature(p.need("creature")?)?, p.u64("tick"))?;
        let dz = s.synth.designed(&doc, LevelMask::ALL)?;
        let limit = p.ranged("limit", 1, 1000)?.unwrap_or(50) as usize;
        let mut parts = Vec::new();
        let mut params = Vec::new();
        for part in dz.design.plan.parts.values() {
            let head = format!("{} {} {} {}", part.id, part.module, part.class.name(), part.level.name());
            if matches(&words, &head) {
                parts.push(json!({ "id": part.id, "module": part.module, "class": part.class, "level": part.level }));
            }
            for (name, q) in &part.params {
                let hay = format!("{head} {name} {} {:?}", q.binding, q.unit);
                if matches(&words, &hay) {
                    params.push(json!({ "part": part.id, "param": name, "match": format!("{}: {name}", part.id), "value": q.value,
                        "range": [q.range.lo(), q.range.hi()], "unit": q.unit, "source": q.source, "binding": q.binding.to_string(),
                        "module": part.module }));
                }
            }
        }
        let relations: Vec<Value> = dz
            .design
            .plan
            .relations
            .iter()
            .filter(|r| {
                let fields: Vec<String> = r.kind.numeric_fields().iter().map(|(f, _)| f.to_string()).collect();
                matches(&words, &format!("{} {} {}", r.id, r.kind.name(), fields.join(" ")))
            })
            .map(|r| json!({ "id": r.id, "kind": r.kind, "a": r.a, "b": r.b }))
            .collect();
        let modules: Vec<Value> = d::modules()
            .iter()
            .filter(|m| {
                let names: Vec<&str> = m.all_params().map(|x| x.name.as_str()).collect();
                matches(&words, &format!("{} {}", m.id, names.join(" ")))
            })
            .map(|m| json!({ "id": m.id, "params": m.all_params().map(|x| x.name.as_str()).collect::<Vec<_>>() }))
            .collect();
        let total = parts.len() + params.len() + relations.len() + modules.len();
        let cut = |mut v: Vec<Value>| {
            v.truncate(limit);
            v
        };
        Ok(json!({ "query": query, "tokens": words, "count": total, "params": cut(params), "parts": cut(parts),
            "relations": cut(relations), "modules": cut(modules), "creature": summary(&doc) }))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(
            "revise.sweep",
            "Render one design parameter at several values side by side, to pick the value that best matches a reference: each value is checked as a revision of the current design (nothing is written), rendered at one fixed framing, and measured. Writes a labelled contact sheet (a row per pass, a column per value, the current creature first) and a JSON table.",
            vec![
                creature_param(),
                req("part", Ty::Str, "Part id, e.g. `head/ear.left` (mirrored parts move together)."),
                req("param", Ty::Str, "Parameter of that part (`design part --part <id>` lists them)."),
                req("values", Ty::Numbers, "Values to try (1 to 12): parameter values, or factors with `mode scale`."),
                def("mode", Ty::Enum(&["set", "scale"]), "set", "`set`: each value replaces the parameter; `scale`: each value multiplies it."),
                def("view", Ty::Str, "three-quarter-front", "Body view to render (front, rear, left, right, three-quarter-front, three-quarter-rear, top)."),
                opt("focus", Ty::Str, "Frame on this part's realized bounds (a mesh part id or prefix, e.g. `head`) instead of the whole body."),
                def("passes", Ty::List, "beauty,clay", "Passes, one row each: beauty, clay, or a render pass (silhouette, semantic, normals, ...)."),
                req("out", Ty::Path, "Directory for `sweep-<part>-<param>.png` and `.json` (created if missing)."),
                opt("allow_identity_change", Ty::List, "Identity keys the trial revisions may move (see `revise apply`)."),
                opt("width", Ty::U64, "Tile width (64..2048). Default 384."),
                opt("height", Ty::U64, "Tile height (64..2048). Default 384."),
                def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
                opt("texture_size", Ty::U64, "Baked texture size (16..4096). Default 512."),
                tick_param(),
                art_param(),
            ],
            "`sheet` (path), `sheet_hash`, `table` (path), `columns`: [{label, value, resolved, accepted, ops, geometry_hash, realized {volume_m3, centroid, extent, ...}} or {value, accepted: false, findings, subjects}], `written: false`, `creature`.",
            revise_sweep,
        )
        .gpu(),
        CommandSpec::new(
            "design.search",
            "Find the parts, parameters, relations and construction modules a phrase is about: every word of the query must occur in the part id, module, region class, form level, parameter name, binding, relation id or kind (\"ear thickness\" finds `head/ear.left: thickness`).",
            vec![
                creature_param(),
                req("query", Ty::Str, "Words to look for, e.g. `ear thickness`, `haunch`, `tail taper`."),
                opt("limit", Ty::U64, "Most entries per list (1..1000). Default 50."),
                tick_param(),
                art_param(),
            ],
            "`params`: [{part, param, match, value, range, unit, source, binding, module}], `parts`, `relations`, `modules`, `count`, `tokens`, `creature`.",
            design_search,
        ),
    ]
}
