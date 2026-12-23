//! `graph.postures` and `graph.classify`: the performance graph on a creature
//! (docs/performance-graph.md sections 2.1 and 2.2). A posture is realised on the body, measured
//! back and classified; the realised state is written as an ordinary performance so every
//! `motion.*` command can render and diagnose it.

use super::handlers::QUALITIES;
use super::motion_compose::{border, save_image, tile_label, Grid};
use super::motion_render::heading_deg;
use super::motion_support::{compile_cached, creature_params, detail_params, load_selected, parse_select, performance_params, write_doc, EVAL_VERSION};
use super::pose_support::{analysis_options, prepare, tidy};
use super::{def, opt, req, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use thrum_gen_core::{has_errors, OntogenError, Result, TextureImage};
use thrum_gen_graph::{load_document, resolve_active, validate, DestinationOverrides, PerformanceGraph};
use thrum_gen_motion::{PerformanceDocument, Placement, Scene};
use thrum_gen_perform::{observe, sample, start_state_doc_at, SIM_DT};
use thrum_gen_relate::{
    baseline, capture, capture_realised, classify_plain, measure_state, posture_performance, realise_attempt, synthesize, Measured, PostureMatch, Previous,
    RelateContext, RootFrame, StateOrigin, StateView,
};

/// Most postures one call realises.
const MAX_POSTURES: usize = 64;

pub(super) fn load_graph(path: &str) -> Result<PerformanceGraph> {
    let doc = load_document(Path::new(path))?;
    let graph = resolve_active(&doc)?;
    let findings = validate(&graph);
    if has_errors(&findings) {
        let first = findings.iter().find(|f| f.severity == thrum_gen_core::Severity::Error);
        return Err(OntogenError::new(
            "graph.invalid",
            format!("`{path}` does not validate: {}", first.map_or(String::new(), |f| format!("{}: {}", f.code, f.message))),
        )
        .subject(path)
        .hint("fix the structural findings of the graph document before realising its postures"));
    }
    Ok(graph)
}

fn matches_json(m: &[PostureMatch], n: usize) -> Value {
    json!(m
        .iter()
        .take(n)
        .map(|m| json!({ "posture": m.posture, "inside": m.inside, "distance": m.distance, "pose_distance": m.pose_distance, "misses": m.misses }))
        .collect::<Vec<_>>())
}

pub(super) fn measured_summary(m: &Measured) -> Value {
    json!({
        "body_height": m.body_height, "body_height_len": m.body_height_len, "fore_aft_len": m.fore_aft_len, "lateral_len": m.lateral_len,
        "pitch_deg": m.pitch_deg, "roll_deg": m.roll_deg, "balance_margin_len": m.balance_margin_len,
        "supports": m.supports.iter().map(|s| json!({
            "support": s.support, "state": s.state, "touching": s.touching, "reach_ratio": s.reach_ratio, "load": s.load,
            "clearance_len": s.clearance_len })).collect::<Vec<_>>(),
        "rests_touching": m.rests.iter().filter(|r| r.touching).map(|r| json!({ "id": r.id, "load": r.load })).collect::<Vec<_>>(),
    })
}

// ------------------------------------------------------------------ graph.postures

fn downscale(img: &TextureImage, size: u32) -> TextureImage {
    let mut out = TextureImage::new(size, size);
    let (sw, sh) = (img.width as f32, img.height as f32);
    for y in 0..size {
        for x in 0..size {
            let (x0, x1) = ((x as f32 * sw / size as f32) as u32, (((x + 1) as f32 * sw / size as f32).ceil() as u32).min(img.width));
            let (y0, y1) = ((y as f32 * sh / size as f32) as u32, (((y + 1) as f32 * sh / size as f32).ceil() as u32).min(img.height));
            let mut acc = [0.0f32; 4];
            let mut n = 0.0f32;
            for sy in y0..y1.max(y0 + 1).min(img.height) {
                for sx in x0..x1.max(x0 + 1).min(img.width) {
                    let i = ((sy * img.width + sx) * 4) as usize;
                    for (c, a) in acc.iter_mut().enumerate() {
                        *a += f32::from(img.rgba[i + c]);
                    }
                    n += 1.0;
                }
            }
            let o = ((y * size + x) * 4) as usize;
            for (c, a) in acc.iter().enumerate() {
                out.rgba[o + c] = if n > 0.0 { (a / n).round() as u8 } else { 0 };
            }
        }
    }
    out
}

fn graph_postures(session: &mut Session, p: &Params) -> Result<Value> {
    let graph_path = p.need("graph")?.to_string();
    let creature = p.need("creature")?.to_string();
    let graph = load_graph(&graph_path)?;
    let prep = prepare(session, &creature, p.u64("tick"), analysis_options())?;
    let scene = Scene::default();
    let ctx = RelateContext::new(&prep.articulation, &prep.art.geometry.rig, &scene, &graph);
    let root = Placement { position: [0.0, 0.0, 0.0], heading_deg: 0.0 };

    let wanted = p.list("posture");
    let mut ids: Vec<String> = graph.postures.iter().map(|x| x.id.clone()).collect();
    if let Some(w) = &wanted {
        for id in w {
            if !ids.contains(id) {
                return Err(OntogenError::new("graph.unknown_posture", format!("the graph has no posture `{id}`"))
                    .subject(id.clone())
                    .hint(format!("postures: {}", ids.join(", "))));
            }
        }
        ids.retain(|id| w.contains(id));
    }
    ids.truncate(MAX_POSTURES);

    let out_dir = p.str("out_dir").map(PathBuf::from);
    let images = p.flag("images");
    if images && out_dir.is_none() {
        return Err(OntogenError::new("command.missing_param", "`images` needs `out_dir`")
            .subject("out_dir")
            .hint("pass a directory for the performances and images"));
    }
    if let Some(d) = &out_dir {
        std::fs::create_dir_all(d).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", d.display())))?;
    }
    let detail = p.str("detail").unwrap_or("standard").to_string();
    let limit = p.u64("limit").map(|v| v as usize).unwrap_or(usize::MAX);
    let views = p.list("views").filter(|v| !v.is_empty()).unwrap_or_else(|| vec!["side".into(), "three-quarter".into()]);
    let size = p.ranged("size", 64, 2048)?.unwrap_or(768);

    let mut rows: Vec<Value> = Vec::new();
    let mut tiles: Vec<Option<TextureImage>> = Vec::new();
    let (mut ok, mut failed, mut as_itself) = (0u32, 0u32, 0u32);
    for id in &ids {
        let Some(posture) = graph.posture(id) else { continue };
        let attempt = realise_attempt(&ctx, posture, &DestinationOverrides::default(), &root);
        let r = &attempt.realised;
        let matches = classify_plain(&ctx, &r.measured);
        let itself = matches.first().is_some_and(|m| m.posture == *id && m.inside);
        let success = attempt.reasons.is_empty();
        if success {
            ok += 1;
        } else {
            failed += 1;
        }
        if itself {
            as_itself += 1;
        }
        let mut row = Map::new();
        row.insert("posture".into(), json!(id));
        row.insert("ok".into(), json!(success));
        row.insert("classifies_as_itself".into(), json!(itself));
        row.insert("class".into(), json!(posture.class));
        row.insert("measured".into(), measured_summary(&r.measured));
        row.insert("residuals".into(), json!(r.residuals));
        row.insert("classification".into(), json!({ "best": matches.first().map(|m| m.posture.clone()), "inside": matches.iter().filter(|m| m.inside).map(|m| m.posture.clone()).collect::<Vec<_>>(),
            "matches": matches_json(&matches, if detail == "summary" { 1 } else { 3 }) }));
        let reasons: Vec<Value> = attempt.reasons.iter().take(limit).map(|x| json!(x)).collect();
        row.insert("reasons".into(), json!(reasons));
        if attempt.reasons.len() > reasons.len() {
            row.insert("truncated".into(), json!(attempt.reasons.len() - reasons.len()));
        }
        if detail != "summary" {
            row.insert("body".into(), json!(r.body));
            row.insert(
                "supports".into(),
                json!(r
                    .supports
                    .iter()
                    .map(|s| json!({ "support": s.support, "state": s.state, "position": s.position, "fore_aft_len": s.fore_aft_len,
                    "lateral_len": s.lateral_len, "reach_ratio": s.reach_ratio, "load": s.load }))
                    .collect::<Vec<_>>()),
            );
            row.insert("rests".into(), json!(r.rests));
        }
        if detail == "full" {
            row.insert("control".into(), json!(r.control));
        }

        if let Some(dir) = &out_dir {
            let perf = posture_performance(&ctx, r)?;
            let doc = PerformanceDocument::new(perf, EVAL_VERSION);
            let path = dir.join(format!("{id}.motion.json"));
            write_doc(&path.display().to_string(), &doc)?;
            row.insert("performance".into(), json!(path.display().to_string()));
            if images {
                let mut files = Vec::new();
                for view in &views {
                    let png = dir.join(format!("{id}-{view}.png"));
                    let mut params = json!({
                        "performance": path.display().to_string(), "creature": creature, "at": "0.5", "views": [view], "size": size,
                        "out": png.display().to_string(), "quality": p.str("quality").unwrap_or("high"),
                        "texture_size": p.u64("texture_size").unwrap_or(1024), "fur": p.bool_or("fur", true),
                        "lighting": p.str("lighting").unwrap_or("studio"), "labels": false, "legend": false, "fit": "instant"
                    });
                    if let Some(t) = p.u64("tick") {
                        params["tick"] = json!(t);
                    }
                    super::run(session, "motion.frame", params)?;
                    files.push(png.display().to_string());
                    if p.has("sheet") {
                        let bytes = std::fs::read(&png).map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{}`: {e}", png.display())))?;
                        let img = thrum_gen_export::decode_png(&bytes)?;
                        let tile_px = p.ranged("sheet_tile", 64, 1024)?.unwrap_or(384) as u32;
                        let mut t = downscale(&img, tile_px);
                        let m = &r.measured;
                        let lines = vec![
                            format!("{id} {view}"),
                            format!("{} h{:.2} p{:.0} m{:.2}", if success { "ok" } else { "FAILED" }, m.body_height, m.pitch_deg, m.balance_margin_len),
                        ];
                        tile_label(&mut t, &lines, (tile_px / 190).clamp(1, 3));
                        border(&mut t, if success { [90, 190, 110] } else { [220, 80, 70] }, 2);
                        tiles.push(Some(t));
                    }
                }
                row.insert("images".into(), json!(files));
            }
        }
        rows.push(Value::Object(row));
    }

    let mut result = Map::new();
    result.insert("graph".into(), json!({ "id": graph.id, "path": graph_path }));
    result.insert(
        "creature".into(),
        json!({ "reference": creature, "reference_length_m": ctx.art.reference_length, "supports": ctx.art.supports.iter().map(|s| s.effector.clone()).collect::<Vec<_>>() }),
    );
    result.insert("summary".into(), json!({ "postures": rows.len(), "ok": ok, "failed": failed, "classify_as_themselves": as_itself }));
    result.insert("postures".into(), Value::Array(rows));
    if p.has("sheet") && images && !tiles.is_empty() {
        let tile_px = p.ranged("sheet_tile", 64, 1024)?.unwrap_or(384) as u32;
        let per_row = views.len() as u32 * 2;
        let columns = per_row.max(1);
        let rows_n = (tiles.len() as u32).div_ceil(columns);
        let grid = Grid {
            tile: tile_px,
            columns,
            rows: rows_n,
            row_heads: Vec::new(),
            col_heads: Vec::new(),
            title: vec![
                format!("{} on {}", graph.id, creature.rsplit(['/', '\\']).next().unwrap_or(&creature)),
                format!("{ok} ok, {failed} failed of {}", ids.len()),
            ],
            legend: Vec::new(),
        };
        let sheet = grid.compose(&tiles);
        let path = PathBuf::from(p.need("sheet")?);
        save_image(&sheet, &path)?;
        result.insert("sheet".into(), json!(path.display().to_string()));
    }
    Ok(tidy(Value::Object(result)))
}

// ------------------------------------------------------------------ graph.classify

fn graph_classify(session: &mut Session, p: &Params) -> Result<Value> {
    let graph = load_graph(p.need("graph")?)?;
    let sel = load_selected(p)?;
    let creature = p.need("creature")?.to_string();
    let prep = prepare(session, &creature, p.u64("tick"), analysis_options())?;
    let select = parse_select(p.json("layers"), &sel.perf)?;
    let compiled = compile_cached(session, &prep, &sel.perf, &select)?;
    let c = &compiled.compiled;
    let t = p.f32("at").unwrap_or(0.0).max(0.0);
    let frame = sample(c, t);
    let obs = observe(c, &frame);
    let root = RootFrame { origin: frame.root.translation, heading_deg: heading_deg(&frame.root) };
    let control = c.channels_named(&frame.channels);
    let t0 = (t - SIM_DT).max(0.0);
    let (prev_frame, prev_obs);
    let previous = if t - t0 > 0.0 {
        prev_frame = sample(c, t0);
        prev_obs = observe(c, &prev_frame);
        Some(Previous { observed: &prev_obs, root: RootFrame { origin: prev_frame.root.translation, heading_deg: heading_deg(&prev_frame.root) }, dt: t - t0 })
    } else {
        None
    };
    let ctx = RelateContext::new(&prep.articulation, &prep.art.geometry.rig, c.scene(), &graph);
    let view = StateView { observed: &obs, root, control: Some(&control), previous };
    let measured = measure_state(&ctx, &view, None);
    let matches = classify_plain(&ctx, &measured);
    let n = p.u64("limit").map(|v| v as usize).unwrap_or(5);
    let best = matches.first();
    let class = best.and_then(|b| graph.posture(&b.posture)).map(|x| x.class);
    Ok(tidy(json!({
        "performance": sel.perf.id, "at": t, "graph": graph.id,
        "best": best.map(|b| b.posture.clone()), "inside": best.is_some_and(|b| b.inside), "class": class,
        "matches": matches_json(&matches, n),
        "measured": measured_summary(&measured),
    })))
}

// ------------------------------------------------------------------ relate.synthesize

/// The destination posture of a relationship: `to` when given, else the first posture its `to`
/// selector names.
pub(super) fn resolve_to<'a>(graph: &'a PerformanceGraph, rel: &thrum_gen_graph::Relationship, to: Option<&str>) -> Result<&'a thrum_gen_graph::Posture> {
    match to {
        Some(id) => {
            graph.posture(id).ok_or_else(|| OntogenError::new("graph.unknown_posture", format!("the graph has no posture `{id}`")).subject(id.to_string()))
        }
        None => graph.postures.iter().find(|x| rel.to.matches_named(&x.id, Some(&x.family))).ok_or_else(|| {
            OntogenError::new("relate.no_destination", format!("no posture matches the `to` selector `{}` of `{}`", rel.to, rel.id)).subject(rel.id.clone())
        }),
    }
}

fn parse_at(text: &str) -> Result<(String, f32)> {
    let (path, t) = text
        .rsplit_once('@')
        .ok_or_else(|| OntogenError::new("command.invalid_param", format!("`{text}` is not `performance:<file>@<seconds>`")).subject("from"))?;
    let t = t.parse::<f32>().map_err(|_| OntogenError::new("command.invalid_param", format!("`{t}` is not a time in seconds")).subject("from"))?;
    Ok((path.to_string(), t))
}

fn relate_synthesize(session: &mut Session, p: &Params) -> Result<Value> {
    let graph = load_graph(p.need("graph")?)?;
    let creature = p.need("creature")?.to_string();
    let prep = prepare(session, &creature, p.u64("tick"), analysis_options())?;
    let rel = graph.relationship(p.need("relationship")?).ok_or_else(|| {
        OntogenError::new("relate.unknown_relationship", format!("the graph has no relationship `{}`", p.str("relationship").unwrap_or("")))
            .subject("relationship")
            .hint(format!("relationships: {}", graph.relationships.iter().map(|r| r.id.clone()).collect::<Vec<_>>().join(", ")))
    })?;
    let from = p.need("from")?.to_string();
    let default_scene = Scene::default();
    let root = Placement { position: [0.0, 0.0, 0.0], heading_deg: 0.0 };

    // The starting state.
    let mut start_doc = None;
    if let Some(rest) = from.strip_prefix("performance:") {
        let (path, t) = parse_at(rest)?;
        let sel = super::motion_support::select_doc(super::motion_support::read_doc(&path)?, p)?;
        let select = parse_select(None, &sel.perf)?;
        let compiled = compile_cached(session, &prep, &sel.perf, &select)?;
        start_doc = Some(start_state_doc_at(&compiled.compiled, t));
    }
    let ctx = RelateContext::new(&prep.articulation, &prep.art.geometry.rig, &default_scene, &graph);
    let state = match (&start_doc, from.strip_prefix("posture:")) {
        (Some(doc), _) => capture(&ctx, doc.clone(), StateOrigin::Pose {}),
        (None, Some(id)) => {
            let posture = graph
                .posture(id)
                .ok_or_else(|| OntogenError::new("graph.unknown_posture", format!("the graph has no posture `{id}`")).subject(id.to_string()))?;
            let a = realise_attempt(&ctx, posture, &DestinationOverrides::default(), &root);
            capture_realised(&ctx, &a.realised)
        }
        _ => {
            return Err(
                OntogenError::new("command.invalid_param", format!("`{from}` is neither `posture:<id>` nor `performance:<file>@<seconds>`")).subject("from")
            )
        }
    };

    // The destination posture.
    let to = resolve_to(&graph, rel, p.str("to"))?;

    let bridge = synthesize(&ctx, &state, rel, p.str("variant"), to).map_err(|reasons| {
        OntogenError::new(
            "relate.synthesis_failed",
            format!(
                "`{}` cannot be synthesised to `{}`: {}",
                rel.id,
                to.id,
                reasons.iter().take(4).map(|r| format!("{} ({})", r.detail, r.element)).collect::<Vec<_>>().join("; ")
            ),
        )
        .subject(rel.id.clone())
    })?;
    let out = p.need("out")?.to_string();
    super::relate_author_cmds::write_bridge(
        std::path::Path::new(&out),
        &bridge,
        &rel.id,
        p.str("variant"),
        &from,
        &to.id,
        &super::graph_support::graph_hash(&graph),
    )?;
    let mut result = Map::new();
    result.insert("relationship".into(), json!(rel.id));
    result.insert("variant".into(), json!(p.str("variant")));
    result.insert("from".into(), json!(from));
    result.insert("to".into(), json!(to.id));
    result.insert("out".into(), json!(out));
    result.insert("duration_s".into(), json!(bridge.duration_s));
    result.insert("phases".into(), json!(bridge.phases));
    result.insert("report".into(), json!(bridge.report));
    result.insert("start".into(), measured_summary(&state.measured));
    result.insert("destination".into(), measured_summary(&bridge.destination.measured));
    if let Some(path) = p.str("baseline") {
        let base = baseline(&ctx, &state, &bridge.destination, bridge.duration_s)
            .map_err(|r| OntogenError::new("relate.baseline_failed", r.first().map_or(String::new(), |x| x.detail.clone())))?;
        write_doc(path, &PerformanceDocument::new(base, EVAL_VERSION))?;
        result.insert("baseline".into(), json!(path));
    }
    Ok(tidy(Value::Object(result)))
}

// ------------------------------------------------------------------ registry

pub(super) fn specs() -> Vec<CommandSpec> {
    let mut posture_params: Vec<ParamSpec> = vec![req("graph", Ty::Path, "Performance graph document (`*.graph.json`); its active branch head.")];
    posture_params.extend(creature_params(true));
    posture_params.extend(detail_params());
    posture_params.extend([
        opt("posture", Ty::List, "Realise only these posture ids; default every posture of the graph."),
        opt("out_dir", Ty::Path, "Directory for one `<posture>.motion.json` performance per posture (the realised posture, as a still), and for the images."),
        def("images", Ty::Bool, "false", "Render each realised posture (needs `out_dir` and a GPU) with `motion.frame`."),
        def("views", Ty::List, "side,three-quarter", "Views rendered per posture."),
        def("size", Ty::U64, "768", "Edge of each rendered image in pixels, 64..2048."),
        opt("sheet", Ty::Path, "Write one labelled contact sheet of every rendered posture here (needs `images`)."),
        def("sheet_tile", Ty::U64, "384", "Edge of a contact-sheet tile in pixels, 64..1024."),
        def("quality", Ty::Enum(QUALITIES), "high", "Mesh quality of the renders."),
        def("texture_size", Ty::U64, "1024", "Baked texture size of the renders."),
        def("fur", Ty::Bool, "true", "Render-time fur."),
        def("lighting", Ty::Enum(&["studio", "soft", "dramatic", "flat", "turnaround"]), "studio", "Lighting preset of the renders."),
    ]);
    let mut classify_params = vec![req("graph", Ty::Path, "Performance graph document (`*.graph.json`); its active branch head.")];
    classify_params.extend(performance_params());
    classify_params.extend(creature_params(true));
    classify_params.extend([
        def("at", Ty::F64, "0", "Time in seconds in the performance."),
        super::motion_support::layers_param(),
        opt("limit", Ty::U64, "Most matches listed (default 5)."),
    ]);
    let mut synth_params: Vec<ParamSpec> = vec![req("graph", Ty::Path, "Performance graph document (`*.graph.json`).")];
    synth_params.extend(creature_params(true));
    synth_params.extend([
        req("relationship", Ty::Str, "Relationship id in the graph."),
        req("from", Ty::Str, "The starting state: `posture:<id>` (the posture realised on the creature) or `performance:<file>@<seconds>`."),
        opt("to", Ty::Str, "Destination posture id; default the first posture the `to` selector of the relationship names."),
        opt("variant", Ty::Str, "A variant of the relationship."),
        req("out", Ty::Path, "The bridge performance file to write (`*.motion.json`)."),
        opt("baseline", Ty::Path, "Also write the channel cross-fade between the same states, of the same length, here."),
    ]);
    vec![
        CommandSpec::new(
            "relate.synthesize",
            "Synthesise the transition from a state to a posture through a relationship's choreography (the `supports` strategy): phase timings, weight shift, foot steps, body path, rests and chain shapes as an ordinary performance that starts from the captured state; optionally the channel cross-fade baseline.",
            synth_params,
            "`relationship`, `variant`, `from`, `to`, `out`, `duration_s`, `phases` [{phase, act, from_s, to_s, skipped}], `report` {choices, checks, warnings}, `start`, `destination`, `baseline`.",
            relate_synthesize,
        ),
        CommandSpec::new(
            "graph.postures",
            "Realise every posture of a performance graph on a creature: per posture whether it holds, the reasons and shortfalls where it does not, the measured body height, pitch, balance and support states, and whether the realised state classifies as itself. Optionally writes each realised posture as a performance and renders the postures with a labelled contact sheet.",
            posture_params,
            "`graph`, `creature`, `summary` {postures, ok, failed, classify_as_themselves}, `postures` [{posture, ok, classifies_as_itself, class, measured, residuals, classification, reasons, body, supports, rests, performance, images}], `sheet`.",
            graph_postures,
        )
        .gpu(),
        CommandSpec::new(
            "graph.classify",
            "Classify a state of a performance, a time of a motion file, against the postures of a graph: which postures it is inside, how far from each, and the measured body height, pitch, balance and support states.",
            classify_params,
            "`performance`, `at`, `best`, `inside`, `class`, `matches` [{posture, inside, distance, pose_distance, misses}], `measured`.",
            graph_classify,
        ),
    ]
}
