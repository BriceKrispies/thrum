//! `relate.resolve`, `relate.inspect`, `relate.compare`, `relate.variants`, `relate.try`,
//! `relate.adopt` and `relate.adapt` (docs/relationship-observatory.md section 4.5): the commands
//! an author or an agent uses to see why a transition is what it is, change it and see what the
//! change did.

use super::graph_cmds::resolve_to;
use super::graph_support::{
    author_of, author_params, bounded, creature_req_params, doc_hash, graph_hash, graph_of_selector, graph_params, header, read_graph, required_creature,
    templates_for, unknown, write_params, write_result, GraphRef,
};
use super::motion_compose::save_image;
use super::motion_support::{tidy, write_doc, EVAL_VERSION};
use super::relate_analysis::{compile_and_analyse, contact_spans, counts_by_validator, findings_value, frames_of, Analysis};
use super::relate_state::{parse_state, start_class_of, state_json, StateRef};
use super::{def, opt, req, CommandSpec, ParamSpec, Params, Ty};
use crate::image::{draw_text, fill_rect};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use thrum_gen_core::{OntogenError, Result, TextureImage};
use thrum_gen_graph::{
    apply, preview, AuthoredGate, BridgePatch, Context, GraphDraft, GraphOp, PatchBase, PatchEdit, PerformanceGraph, Relationship, SupportState,
};
use thrum_gen_motion::{Interp, PerformanceDocument, PerformanceRef};
use thrum_gen_observe::continuity::RelationFinding;
use thrum_gen_perform::SIM_DT;
use thrum_gen_relate::{
    check_graph, classify_plain, resolve, synthesize_styled, Bridge, Outcome, PhysicalState, RelateContext, RequestInfo, Resolution, ResolveCache,
    ResolveOptions, Target,
};

// ------------------------------------------------------------------ helpers

fn style_param(p: &Params) -> Result<BTreeMap<String, f32>> {
    match p.json("style") {
        None => Ok(BTreeMap::new()),
        Some(v) => {
            let v = super::graph_support::json_value(v, "style")?;
            serde_json::from_value(v)
                .map_err(|e| OntogenError::new("command.invalid_param", format!("`style` is an object of style keys to numbers: {e}")).subject("style"))
        }
    }
}

fn rel_of<'a>(graph: &'a PerformanceGraph, id: &str) -> Result<&'a Relationship> {
    graph.relationship(id).ok_or_else(|| unknown("relationship", id, &graph.relationships.iter().map(|r| r.id.clone()).collect::<Vec<_>>()))
}

/// Synthesise `rel` from `state` toward `to` (default the first posture the `to` selector names).
fn synth(
    ctx: &RelateContext,
    graph: &PerformanceGraph,
    rel_id: &str,
    variant: Option<&str>,
    state: &PhysicalState,
    to: Option<&str>,
    style: &BTreeMap<String, f32>,
) -> Result<Bridge> {
    let rel = rel_of(graph, rel_id)?;
    let dest = resolve_to(graph, rel, to)?;
    synthesize_styled(ctx, state, rel, variant, dest, style).map_err(|reasons| {
        let mut e = OntogenError::new(
            "relate.synthesis_failed",
            format!(
                "`{}` cannot be synthesised to `{}`: {}",
                rel.id,
                dest.id,
                reasons.iter().take(4).map(|r| format!("{} ({})", r.detail, r.element)).collect::<Vec<_>>().join("; ")
            ),
        )
        .subject(rel.id.clone());
        let remedies: Vec<String> = reasons.iter().flat_map(|r| r.remedies.iter().map(|x| x.text.clone())).take(3).collect();
        if !remedies.is_empty() {
            e = e.hint(format!("remedies: {}", remedies.join("; ")));
        }
        e
    })
}

fn bridge_file(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.motion.json"))
}

/// Write the bridge as a performance and its sidecar of synthesis metadata.
pub(super) fn write_bridge(path: &Path, bridge: &Bridge, rel: &str, variant: Option<&str>, from: &str, to: &str, graph_hash: &str) -> Result<()> {
    let doc = PerformanceDocument::new(bridge.performance.clone(), EVAL_VERSION);
    write_doc(&path.display().to_string(), &doc)?;
    let stem = path.file_name().map(|n| n.to_string_lossy().replace(".motion.json", "")).unwrap_or_default();
    let side = path.with_file_name(format!("{stem}.bridge.json"));
    let v = json!({ "schema": "ontogen.bridge/1", "relationship": rel, "variant": variant, "from": from, "to": to, "graph_hash": graph_hash,
        "phases": bridge.phases, "report": bridge.report, "duration_s": bridge.duration_s, "synthesized_hash": thrum_gen_motion::resolved_hash(&bridge.performance).map(|h| h.0).unwrap_or_default() });
    std::fs::write(&side, serde_json::to_string_pretty(&v)?)
        .map_err(|e| OntogenError::new("io.write_failed", format!("cannot write `{}`: {e}", side.display())))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_strip(session: &mut Session, p: &Params, creature: &str, perf: &Path, out: &Path, count: usize, size: u64, view: &str) -> Result<()> {
    let mut params = json!({
        "performance": perf.display().to_string(), "creature": creature, "times": format!("uniform:{count}"), "views": [view], "size": size, "columns": count,
        "max_px": 4096, "out": out.display().to_string(), "quality": p.str("quality").unwrap_or("medium"), "texture_size": p.u64("texture_size").unwrap_or(512),
        "fur": p.bool_or("fur", true), "lighting": p.str("lighting").unwrap_or("studio"), "labels": true, "legend": false
    });
    if let Some(t) = p.u64("tick") {
        params["tick"] = json!(t);
    }
    super::run(session, "motion.sheet", params)?;
    Ok(())
}

fn load_image(path: &Path) -> Result<TextureImage> {
    let bytes = std::fs::read(path).map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{}`: {e}", path.display())))?;
    thrum_gen_export::decode_png(&bytes)
}

/// Stack images vertically, each under a heading line.
fn stack(images: &[(String, TextureImage)], out: &Path) -> Result<()> {
    let w = images.iter().map(|i| i.1.width).max().unwrap_or(1);
    let head = 14u32;
    let h: u32 = images.iter().map(|i| i.1.height + head).sum();
    let mut sheet = TextureImage::new(w, h);
    for px in sheet.rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[20, 22, 26, 255]);
    }
    let mut y = 0u32;
    for (label, img) in images {
        draw_text(&mut sheet, 4, i64::from(y) + 3, label, 1, [235, 235, 235, 255]);
        y += head;
        for row in 0..img.height {
            let (s, d) = ((row * img.width * 4) as usize, (((y + row) * w) * 4) as usize);
            sheet.rgba[d..d + (img.width * 4) as usize].copy_from_slice(&img.rgba[s..s + (img.width * 4) as usize]);
        }
        y += img.height;
    }
    save_image(&sheet, out)?;
    Ok(())
}

/// Phase lanes and the contact timeline of a bridge as one image.
fn lanes_image(bridge: &Bridge, a: &Analysis, w: u32) -> TextureImage {
    let rows = bridge.phases.len() + a.contacts.iter().map(|c| c.support.clone()).collect::<BTreeSet<_>>().len() + 2;
    let h = (rows as u32) * 16 + 24;
    let mut img = TextureImage::new(w, h);
    for px in img.rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[20, 22, 26, 255]);
    }
    let left = 150i64;
    let scale = (i64::from(w) - left - 10) as f32 / a.duration_s.max(0.1);
    let x_of = |t: f32| left + (t * scale) as i64;
    let mut y = 4i64;
    for (i, ph) in bridge.phases.iter().enumerate() {
        draw_text(&mut img, 4, y + 2, &format!("{} {}", ph.phase, ph.act), 1, [235, 235, 235, 255]);
        if ph.skipped.is_none() {
            let c = super::motion_compose::beat_color(i);
            fill_rect(&mut img, x_of(ph.from_s), y, x_of(ph.to_s).max(x_of(ph.from_s) + 2), y + 12, [c[0], c[1], c[2], 255]);
        } else {
            draw_text(&mut img, left + 2, y + 2, "skipped", 1, [150, 150, 150, 255]);
        }
        y += 16;
    }
    y += 6;
    let supports: BTreeSet<String> = a.contacts.iter().map(|c| c.support.clone()).collect();
    for s in &supports {
        draw_text(&mut img, 4, y + 2, s.rsplit_once('/').map_or(s.as_str(), |x| x.0), 1, [200, 200, 200, 255]);
        for c in a.contacts.iter().filter(|c| &c.support == s) {
            let col = match c.state.as_str() {
                "planted" => [60, 200, 90, 255],
                "resting" => [110, 150, 190, 255],
                "swing" => [240, 190, 40, 255],
                _ => [90, 90, 100, 255],
            };
            fill_rect(&mut img, x_of(c.from_s), y, x_of(c.to_s).max(x_of(c.from_s) + 1), y + 12, col);
        }
        y += 16;
    }
    for f in a.findings.iter().filter(|f| f.at_s > 0.0) {
        fill_rect(&mut img, x_of(f.at_s), 0, x_of(f.at_s) + 1, i64::from(h), [230, 50, 50, 255]);
    }
    img
}

// ------------------------------------------------------------------ relate.resolve

fn target_of(text: &str) -> Target {
    match text.split_once(':') {
        Some(("node", id)) => Target::Node { id: id.to_string() },
        Some(("posture", id)) => Target::Posture { id: id.to_string() },
        _ => Target::Posture { id: text.to_string() },
    }
}

fn explain_text(res: &thrum_gen_relate::Resolved) -> String {
    let mut t = String::new();
    for (i, c) in res.considered.iter().enumerate() {
        let what = c.relationship.clone().unwrap_or_else(|| format!("({:?})", c.origin).to_lowercase());
        let outcome = match &c.outcome {
            Outcome::Chosen {} => "CHOSEN".to_string(),
            Outcome::Passed { reasons } => {
                format!("passed over: {}", reasons.first().map_or(String::new(), |r| format!("{} [{:?}]", r.detail, r.kind)))
            }
            Outcome::CachedNegative { key } => format!("known to fail (cached {key})"),
            Outcome::NotTried { why } => format!("not tried: {why}"),
        };
        t.push_str(&format!(
            "{:>2}. {:<9} {:<18} to {:<10} {:>5} units  {outcome}\n",
            i + 1,
            format!("{:?}", c.origin).to_lowercase(),
            what,
            c.destination,
            c.units
        ));
    }
    t.push_str(&format!("resolution: {}   work: {} units over {} candidates", res.resolution.class(), res.work.units, res.work.candidates));
    t
}

fn relate_resolve(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let ctx = body.context(&g.graph);
    let sref = parse_state(session, &body, &ctx, &g.graph, p.need("state")?, p)?;
    let target = target_of(p.need("target")?);
    let req_info = RequestInfo {
        id: "relate.resolve".into(),
        kind: if matches!(target, Target::Node { .. }) { "action".into() } else { "posture".into() },
        priority: p.u64("priority").map_or(0, |v| v as i32),
        reaction: p.flag("reaction"),
        manner: style_param(p)?,
        prefer: p.str("prefer").map(str::to_string),
        variant: p.str("variant").map(str::to_string),
    };
    let mut cache = ResolveCache::new();
    let opts = ResolveOptions { origin: sref.origin.clone(), analytic_only: p.flag("analytic"), ..Default::default() };
    let res = resolve(&ctx, &mut cache, &sref.state, &target, &req_info, &opts);
    let mut r = header(&g);
    let limit = p.u64("limit").map_or(30, |v| v as usize);
    let class = thrum_gen_observe::coverage::class_of(&res.resolution);
    r.insert(
        "summary".into(),
        json!({ "resolution": res.resolution.class(), "relationship": class.relationship(), "class": class, "candidates": res.work.candidates, "work_units": res.work.units,
            "passed_over": res.considered.iter().filter(|c| matches!(c.outcome, Outcome::Passed { .. } | Outcome::CachedNegative { .. })).count() }),
    );
    r.insert("state".into(), state_json(&ctx, &sref));
    r.insert("target".into(), json!(p.str("target")));
    r.insert("resolution".into(), serde_json::to_value(&res.resolution)?);
    r.insert("text".into(), json!(explain_text(&res)));
    let (rows, cut) = bounded(res.considered.iter().map(|c| serde_json::to_value(c).unwrap_or(Value::Null)).collect(), limit);
    r.insert("considered".into(), json!(rows));
    if cut > 0 {
        r.insert("truncated".into(), json!({ "considered": cut }));
    }
    r.insert("work".into(), json!(res.work));
    r.insert(
        "cache".into(),
        json!({ "negative_entries": cache.negative_len(), "negative_hits": cache.negative_hits, "realisations_reused": cache.realise_hits }),
    );
    if let (Some(out), Some(b)) = (p.str("out"), &res.bridge) {
        let rel = match &res.resolution {
            Resolution::Bridge { plan } => plan.relationship.clone().unwrap_or_default(),
            Resolution::Path { steps, .. } => steps.first().and_then(|s| s.relationship.clone()).unwrap_or_default(),
            _ => String::new(),
        };
        write_bridge(Path::new(out), b, &rel, None, p.str("state").unwrap_or(""), &b.destination.posture, &graph_hash(&g.graph))?;
        r.insert("bridge".into(), json!(out));
    }
    if let Resolution::Unsupported { reasons } = &res.resolution {
        r.insert("reasons".into(), json!(reasons));
    }
    Ok(tidy(Value::Object(r)))
}

// ------------------------------------------------------------------ relate.inspect

fn bridge_from_file(ctx: &RelateContext, graph: &PerformanceGraph, path: &str, p: &Params) -> Result<(Bridge, String, Option<String>, String)> {
    let sel = super::motion_support::select_doc(super::motion_support::read_doc(path)?, p)?;
    let stem = path.replace(".motion.json", "");
    let side: Value = std::fs::read_to_string(format!("{stem}.bridge.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or_else(|| {
        OntogenError::new("relate.bridge", format!("`{path}` has no `{stem}.bridge.json` sidecar: it was not written by `relate.synthesize`"))
            .subject(path.to_string())
            .hint("synthesise it with `relate.synthesize` (or pass `relationship` and `state` instead of `bridge`)")
    })?;
    let to = side["to"].as_str().unwrap_or("").to_string();
    let posture = graph.posture(&to).ok_or_else(|| unknown("posture", &to, &graph.postures.iter().map(|x| x.id.clone()).collect::<Vec<_>>()))?;
    let root = thrum_gen_motion::Placement { position: [0.0; 3], heading_deg: 0.0 };
    let a = thrum_gen_relate::realise_attempt(ctx, posture, &Default::default(), &root);
    let phases = serde_json::from_value(side["phases"].clone()).unwrap_or_default();
    let report = serde_json::from_value(side["report"].clone()).unwrap_or(thrum_gen_relate::SynthesisReport {
        choices: Vec::new(),
        checks: Vec::new(),
        warnings: Vec::new(),
    });
    let edited = side["synthesized_hash"].as_str().is_some_and(|h| thrum_gen_motion::resolved_hash(&sel.perf).map(|x| x.0 != h).unwrap_or(false));
    let bridge = Bridge { performance: sel.perf, phases, report, destination: a.realised, duration_s: side["duration_s"].as_f64().unwrap_or(1.0) as f32 };
    Ok((
        bridge,
        side["relationship"].as_str().unwrap_or("").to_string(),
        side["variant"].as_str().map(str::to_string),
        if edited { "edited".into() } else { "as synthesized".into() },
    ))
}

fn relate_inspect(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let ctx = body.context(&g.graph);
    let (bridge, rel_id, variant, provenance, start, sref_json): (Bridge, String, Option<String>, String, Option<StateRef>, Value);
    if let Some(path) = p.str("bridge") {
        let (b, r, v, prov) = bridge_from_file(&ctx, &g.graph, path, p)?;
        bridge = b;
        rel_id = r;
        variant = v;
        provenance = prov;
        start = None;
        sref_json = Value::Null;
    } else {
        let rid = p.need("relationship")?.to_string();
        let sref = parse_state(session, &body, &ctx, &g.graph, p.need("state")?, p)?;
        bridge = synth(&ctx, &g.graph, &rid, p.str("variant"), &sref.state, p.str("to"), &style_param(p)?)?;
        sref_json = state_json(&ctx, &sref);
        rel_id = rid;
        variant = p.str("variant").map(str::to_string);
        provenance = "synthesized".into();
        start = Some(sref);
    }
    let best =
        start.as_ref().map(|s| classify_plain(&ctx, &s.state.measured).first().map_or("none".into(), |m| m.posture.clone())).unwrap_or_else(|| "file".into());
    let start_class = start.as_ref().map_or_else(|| format!("{best}:canonical:free"), |s| start_class_of(&s.state, &best, &s.origin));
    let (compiled, a) = compile_and_analyse(session, &body, &ctx, &bridge, &rel_id, &start_class, None)?;
    let limit = p.u64("limit").map_or(20, |v| v as usize);
    let (fv, cut) = findings_value(&a.findings, limit);
    let mut r = header(&g);
    let worst = a.findings.iter().min_by_key(|f| (f.severity != "error", f.id.clone())).map(|f| f.summary.clone());
    r.insert("summary".into(), json!({ "relationship": rel_id, "variant": variant, "arrives": bridge.destination.posture, "duration_s": bridge.duration_s, "provenance": provenance,
        "phases": bridge.phases.iter().filter(|x| x.skipped.is_none()).count(), "findings": a.findings.len(), "by_validator": counts_by_validator(&a.findings), "worst": worst,
        "start_state_class": start_class,
        "checks_failed": bridge.report.checks.iter().filter(|c| !c.passed).count() }));
    if !sref_json.is_null() {
        r.insert("start".into(), sref_json);
    }
    r.insert("phases".into(), json!(bridge.phases));
    r.insert("acts".into(), json!(bridge.report.choices.iter().take(40).collect::<Vec<_>>()));
    r.insert("report".into(), json!({ "checks": bridge.report.checks, "warnings": bridge.report.warnings }));
    r.insert("boundaries".into(), json!(a.boundaries));
    r.insert("continuity".into(), json!({ "ik_worst_joint_step_deg": a.ik_worst_joint_step_deg, "ik_worst_at_s": a.ik_worst_at_s, "swivel_rate_dps": a.swivel_rate_dps,
        "arrival_distance_L": a.arrival_distance_len, "arrival_speed_L_s": a.arrival_speed_len_s, "note": "constants are provisional until calibrated (thrum_gen_observe::continuity)" }));
    r.insert("contacts".into(), json!(a.contacts.iter().filter(|c| c.to_s > c.from_s || c.state != "free").collect::<Vec<_>>()));
    r.insert("findings".into(), fv);
    if cut > 0 {
        r.insert("truncated".into(), json!({ "findings": cut }));
    }
    if p.bool_or("images", false) {
        let dir = PathBuf::from(p.need("out_dir")?);
        std::fs::create_dir_all(&dir).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", dir.display())))?;
        let name = format!("{rel_id}{}", variant.as_deref().map_or(String::new(), |v| format!("-{v}")));
        let perf_path = bridge_file(&dir, &name);
        write_bridge(&perf_path, &bridge, &rel_id, variant.as_deref(), p.str("state").unwrap_or("file"), &bridge.destination.posture, &graph_hash(&g.graph))?;
        let creature = p.need("creature")?.to_string();
        let mut files = Map::new();
        let view = p.str("view").unwrap_or("side").to_string();
        let strip = dir.join(format!("{name}-strip.png"));
        render_strip(session, p, &creature, &perf_path, &strip, p.u64("columns").map_or(10, |v| v as usize), p.u64("size").unwrap_or(280), &view)?;
        files.insert("strip".into(), json!(strip.display().to_string()));
        let lanes = dir.join(format!("{name}-lanes.png"));
        save_image(&lanes_image(&bridge, &a, 900), &lanes)?;
        files.insert("lanes".into(), json!(lanes.display().to_string()));
        let trails = dir.join(format!("{name}-trails.png"));
        let tr = super::run(
            session,
            "motion.trails",
            json!({ "performance": perf_path.display().to_string(), "creature": creature, "out": trails.display().to_string(), "views": [view] }),
        );
        match tr {
            Ok(_) => {
                files.insert("trails".into(), json!(trails.display().to_string()));
            }
            Err(e) => {
                files.insert("trails_error".into(), json!(e.message));
            }
        }
        files.insert("bridge".into(), json!(perf_path.display().to_string()));
        r.insert("images".into(), Value::Object(files));
    }
    let _ = compiled;
    Ok(tidy(Value::Object(r)))
}

// ------------------------------------------------------------------ relate.compare

struct Side {
    label: String,
    revision: Option<String>,
    variant: Option<String>,
}

fn parse_side(text: &str) -> Result<Side> {
    let mut s = Side { label: text.to_string(), revision: None, variant: None };
    for part in text.split(',').map(str::trim).filter(|x| !x.is_empty() && *x != "head") {
        match part.split_once(':') {
            Some(("rev", sel)) => s.revision = Some(sel.to_string()),
            Some(("variant", v)) => s.variant = Some(v.to_string()),
            _ => {
                return Err(OntogenError::new("command.invalid_param", format!("`{part}` is not `head`, `rev:<selector>` or `variant:<name>`"))
                    .subject(text.to_string())
                    .hint("a side is `head`, `rev:<selector>` and/or `variant:<name>`, comma separated, e.g. `rev:head~1,variant:relaxed`"))
            }
        }
    }
    Ok(s)
}

fn mean_lm(a: &thrum_gen_perform::Observed, b: &thrum_gen_perform::Observed, l: f32) -> f32 {
    let (mut s, mut n) = (0.0f32, 0.0f32);
    for (k, pa) in &a.landmarks {
        if let Some(pb) = b.landmarks.get(k) {
            s += ((pa[0] - pb[0]).powi(2) + (pa[1] - pb[1]).powi(2) + (pa[2] - pb[2]).powi(2)).sqrt() / l;
            n += 1.0;
        }
    }
    if n > 0.0 {
        s / n
    } else {
        0.0
    }
}

/// Piecewise-linear map from A's time to B's through the start and end of every phase both run.
fn warp_anchors(a: &Bridge, b: &Bridge) -> Vec<(f32, f32)> {
    let mut anchors = vec![(0.0f32, 0.0f32)];
    for pa in a.phases.iter().filter(|x| x.skipped.is_none()) {
        if let Some(pb) = b.phases.iter().find(|x| x.phase == pa.phase && x.skipped.is_none()) {
            anchors.push((pa.from_s, pb.from_s));
            anchors.push((pa.to_s, pb.to_s));
        }
    }
    anchors.push((a.duration_s, b.duration_s));
    anchors.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.total_cmp(&y.1)));
    let mut out: Vec<(f32, f32)> = Vec::new();
    for x in anchors {
        match out.last() {
            Some(l) if x.0 <= l.0 + 1e-4 || x.1 < l.1 => {}
            _ => out.push(x),
        }
    }
    out
}

fn warp(anchors: &[(f32, f32)], t: f32) -> f32 {
    for w in anchors.windows(2) {
        if t <= w[1].0 {
            let u = ((t - w[0].0) / (w[1].0 - w[0].0).max(1e-6)).clamp(0.0, 1.0);
            return w[0].1 + u * (w[1].1 - w[0].1);
        }
    }
    anchors.last().map_or(t, |a| a.1)
}

fn channel_peak(frames: &[thrum_gen_observe::continuity::Frame], ch: &str, upto: f32) -> f32 {
    let v0 = frames.first().and_then(|f| f.channels.get(ch)).copied().unwrap_or(0.0);
    frames.iter().filter(|f| f.t <= upto).map(|f| (f.channels.get(ch).copied().unwrap_or(0.0) - v0).abs()).fold(0.0, f32::max)
}

fn contact_sequence(a: &Analysis) -> Vec<String> {
    let mut ev: Vec<(f32, String)> = a
        .contacts
        .iter()
        .filter(|c| c.from_s > 0.0)
        .map(|c| (c.from_s, format!("{}->{}", c.support.rsplit_once('/').map_or(c.support.as_str(), |x| x.0), c.state)))
        .collect();
    ev.sort_by(|x, y| x.0.total_cmp(&y.0));
    ev.into_iter().map(|x| x.1).collect()
}

#[allow(clippy::too_many_arguments)]
fn compare_bridges(
    session: &mut Session,
    body: &super::graph_support::Body,
    ctx_a: &RelateContext,
    ctx_b: &RelateContext,
    a: &Bridge,
    b: &Bridge,
    rel_a: &str,
    rel_b: &str,
    start_class: &str,
    images: Option<(&Params, &Path, &str)>,
) -> Result<Value> {
    let (ca, an_a) = compile_and_analyse(session, body, ctx_a, a, rel_a, start_class, None)?;
    let (cb, an_b) = compile_and_analyse(session, body, ctx_b, b, rel_b, start_class, None)?;
    let fa = frames_of(&ca.compiled, 0.0, an_a.duration_s);
    let fb = frames_of(&cb.compiled, 0.0, an_b.duration_s);
    let l = ctx_a.l;
    let anchors = warp_anchors(a, b);
    let mut sum = 0.0f32;
    let mut worst = (0.0f32, 0.0f32);
    for f in &fa {
        let tb = warp(&anchors, f.t);
        let k = ((tb / SIM_DT).round() as usize).min(fb.len() - 1);
        let d = mean_lm(&f.obs, &fb[k].obs, l);
        sum += d;
        if d > worst.0 {
            worst = (d, f.t);
        }
    }
    let mean = sum / fa.len().max(1) as f32;
    let ant = |fr: &[thrum_gen_observe::continuity::Frame], dur: f32| {
        channel_peak(fr, "body:move.y", 0.35 * dur).max(channel_peak(fr, "body:pitch", 0.35 * dur) / 90.0)
    };
    let over = |fr: &[thrum_gen_observe::continuity::Frame], dur: f32| {
        let end = fr.last().and_then(|f| f.channels.get("body:move.y")).copied().unwrap_or(0.0);
        fr.iter().filter(|f| f.t >= 0.75 * dur).map(|f| (f.channels.get("body:move.y").copied().unwrap_or(0.0) - end).abs()).fold(0.0, f32::max)
    };
    let order = |x: &Bridge| {
        let mut v: Vec<&thrum_gen_relate::PhaseTiming> = x.phases.iter().filter(|p| p.skipped.is_none()).collect();
        v.sort_by(|p, q| p.from_s.total_cmp(&q.from_s).then(p.phase.cmp(&q.phase)));
        v.into_iter().map(|p| p.phase.clone()).collect::<Vec<_>>()
    };
    let (oa, ob) = (order(a), order(b));
    let (sa, sb) = (contact_sequence(&an_a), contact_sequence(&an_b));
    let arrival = match (fa.last(), fb.last()) {
        (Some(x), Some(y)) => mean_lm(&x.obs, &y.obs, l),
        _ => 0.0,
    };
    let ids = |f: &[RelationFinding]| f.iter().map(|x| x.id.clone()).collect::<BTreeSet<_>>();
    let (ia, ib) = (ids(&an_a.findings), ids(&an_b.findings));
    let row = |f: &RelationFinding| json!({ "id": f.id, "validator": f.validator, "severity": f.severity, "summary": f.summary, "at_s": f.at_s, "relationship": f.relationship });
    let fixed: Vec<Value> = an_a.findings.iter().filter(|f| !ib.contains(&f.id)).map(row).collect();
    let introduced: Vec<Value> = an_b.findings.iter().filter(|f| !ia.contains(&f.id)).map(row).collect();
    let (da, db) = (ant(&fa, an_a.duration_s), ant(&fb, an_b.duration_s));
    let (oa_amp, ob_amp) = (over(&fa, an_a.duration_s), over(&fb, an_b.duration_s));
    let amp_diff = (da - db).abs() > 0.01 || (oa_amp - ob_amp).abs() > 0.01;
    let non_temporal = [mean > 0.01, amp_diff, oa != ob, sa != sb].iter().filter(|x| **x).count();
    let mut r = Map::new();
    r.insert(
        "summary".into(),
        json!({ "identical_start": true, "start_state_class": start_class, "duration_s": { "a": a.duration_s, "b": b.duration_s },
            "path_residual_L": { "mean": mean, "max": worst.0, "at_a_s": worst.1, "after": "time-warped per shared phase" },
            "non_temporal_differences": non_temporal, "tempo_only": non_temporal == 0,
            "same_destination": arrival < 0.02, "arrival_difference_L": arrival,
            "findings": { "fixed": fixed.len(), "introduced": introduced.len(), "unchanged": ia.intersection(&ib).count() } }),
    );
    r.insert("anticipation_amplitude".into(), json!({ "a": da, "b": db, "after": "largest body:move.y or pitch move in the first 35 percent" }));
    r.insert("overshoot".into(), json!({ "a": oa_amp, "b": ob_amp, "after": "largest body:move.y excursion from its final value after 75 percent" }));
    r.insert("order_of_acts".into(), json!({ "a": oa, "b": ob, "same": oa == ob }));
    r.insert("contact_events".into(), json!({ "a": sa, "b": sb, "same": sa == sb }));
    r.insert("phases".into(), json!({ "a": a.phases, "b": b.phases }));
    r.insert("findings_fixed".into(), json!(fixed));
    r.insert("findings_introduced".into(), json!(introduced));
    if let Some((p, dir, name)) = images {
        std::fs::create_dir_all(dir).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", dir.display())))?;
        let creature = p.need("creature")?.to_string();
        let (pa, pb) = (bridge_file(dir, &format!("{name}-a")), bridge_file(dir, &format!("{name}-b")));
        write_bridge(&pa, a, rel_a, None, "compare", &a.destination.posture, "")?;
        write_bridge(&pb, b, rel_b, None, "compare", &b.destination.posture, "")?;
        let (sa_, sb_) = (dir.join(format!("{name}-a-strip.png")), dir.join(format!("{name}-b-strip.png")));
        let view = p.str("view").unwrap_or("side").to_string();
        let (cols, size) = (p.u64("columns").map_or(10, |v| v as usize), p.u64("size").unwrap_or(240));
        render_strip(session, p, &creature, &pa, &sa_, cols, size, &view)?;
        render_strip(session, p, &creature, &pb, &sb_, cols, size, &view)?;
        let sheet = dir.join(format!("{name}-sheet.png"));
        stack(
            &[
                (format!("A  {}   {:.2} s   findings {}", rel_a, a.duration_s, an_a.findings.len()), load_image(&sa_)?),
                (format!("B  {}   {:.2} s   findings {}", rel_b, b.duration_s, an_b.findings.len()), load_image(&sb_)?),
                ("lanes A".into(), lanes_image(a, &an_a, 900)),
                ("lanes B".into(), lanes_image(b, &an_b, 900)),
            ],
            &sheet,
        )?;
        r.insert("sheet".into(), json!(sheet.display().to_string()));
    }
    Ok(Value::Object(r))
}

fn compare_params() -> Vec<ParamSpec> {
    vec![
        req("relationship", Ty::Str, "Relationship id compared."),
        req(
            "state",
            Ty::Str,
            "The start state both sides are synthesised from (`posture:<id>`, `performance:<file>@<t>`, `pose:<json>`, `bridge:<rel>>>target@fraction`).",
        ),
        opt("to", Ty::Str, "Destination posture (default the first the `to` selector names)."),
        opt("bridge_from", Ty::Str, "For a `bridge:` state: the state it is synthesised from."),
        opt("out_dir", Ty::Path, "Directory for the sheet (strips of both sides and the phase lanes)."),
        def("images", Ty::Bool, "false", "Render the side-by-side sheet (needs `out_dir` and a GPU)."),
        def("view", Ty::Str, "side", "View of the strips."),
        def("columns", Ty::U64, "10", "Frames per strip."),
        def("size", Ty::U64, "240", "Edge of a frame in pixels."),
        def("quality", Ty::Str, "medium", "Mesh quality of the renders."),
    ]
}

fn relate_compare(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let (sa, sb) = (parse_side(p.str("a").unwrap_or("head"))?, parse_side(p.need("b")?)?);
    let (rev_a, graph_a) = match &sa.revision {
        Some(s) => graph_of_selector(&g, s)?,
        None => (g.at.clone(), g.graph.clone()),
    };
    let (rev_b, graph_b) = match &sb.revision {
        Some(s) => graph_of_selector(&g, s)?,
        None => (g.at.clone(), g.graph.clone()),
    };
    let (ctx_a, ctx_b) = (body.context(&graph_a), body.context(&graph_b));
    let sref = parse_state(session, &body, &ctx_a, &graph_a, p.need("state")?, p)?;
    let rid = p.need("relationship")?;
    let style = style_param(p)?;
    let ba = synth(&ctx_a, &graph_a, rid, sa.variant.as_deref().or(p.str("variant")), &sref.state, p.str("to"), &style)?;
    let bb = synth(&ctx_b, &graph_b, rid, sb.variant.as_deref().or(p.str("variant")), &sref.state, p.str("to"), &style)?;
    let best = classify_plain(&ctx_a, &sref.state.measured).first().map_or("none".into(), |m| m.posture.clone());
    let sc = start_class_of(&sref.state, &best, &sref.origin);
    let dir = p.str("out_dir").map(PathBuf::from);
    let imgs = if p.flag("images") {
        Some(dir.as_deref().ok_or_else(|| OntogenError::new("command.missing_param", "`images` needs `out_dir`").subject("out_dir"))?)
    } else {
        None
    };
    let cmp = compare_bridges(session, &body, &ctx_a, &ctx_b, &ba, &bb, rid, rid, &sc, imgs.map(|d| (p, d, rid)))?;
    let mut r = header(&g);
    r.insert("a".into(), json!({ "side": sa.label, "revision": rev_a.as_str(), "variant": sa.variant, "graph_hash": graph_hash(&graph_a) }));
    r.insert("b".into(), json!({ "side": sb.label, "revision": rev_b.as_str(), "variant": sb.variant, "graph_hash": graph_hash(&graph_b) }));
    r.insert("state".into(), state_json(&ctx_a, &sref));
    if let Value::Object(m) = cmp {
        for (k, v) in m {
            r.insert(k, v);
        }
    }
    Ok(tidy(Value::Object(r)))
}

// ------------------------------------------------------------------ relate.try

fn relate_try(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    if p.has("revision") {
        return Err(OntogenError::new("graph.revision", "`relate.try` applies ops to a branch head; `revision` is not allowed").subject("revision"));
    }
    let body = required_creature(session, p)?;
    let (ops_raw, reason0, addresses0) = parse_ops_param(p)?;
    let draft = GraphDraft {
        reason: p.str("reason").map(str::to_string).or(reason0).unwrap_or_default(),
        addresses: p.list("addresses").unwrap_or(addresses0),
        ops: ops_raw,
    };
    let (store, _) = templates_for(&g.graph, &g.path, None);
    let cx = Context { repertoires: None, templates: if g.graph.performances.is_empty() { None } else { Some(&store) } };
    let pv = preview(&g.doc, &g.branch, Some(&g.head), &draft, &cx)?;
    let mut r = header(&g);
    r.insert(
        "scratch".into(),
        json!("the ops are applied to an in-memory copy of the branch head; nothing is written unless `commit` is true and the result is accepted"),
    );
    r.insert("accepted".into(), json!(pv.valid()));
    if !pv.valid() {
        r.insert("diagnostics".into(), json!(super::graph_support::findings_json(&pv.findings, 30).0));
        r.insert("committed".into(), json!(false));
        return Ok(tidy(Value::Object(r)));
    }
    let (ctx_a, ctx_b) = (body.context(&g.graph), body.context(&pv.graph));
    let sref = parse_state(session, &body, &ctx_a, &g.graph, p.need("state")?, p)?;
    let rid = p.need("relationship")?;
    let style = style_param(p)?;
    let variant = p.str("variant");
    let ba = synth(&ctx_a, &g.graph, rid, variant, &sref.state, p.str("to"), &style)?;
    let bb = synth(&ctx_b, &pv.graph, rid, variant, &sref.state, p.str("to"), &style);
    let best = classify_plain(&ctx_a, &sref.state.measured).first().map_or("none".into(), |m| m.posture.clone());
    let sc = start_class_of(&sref.state, &best, &sref.origin);
    r.insert(
        "diff".into(),
        json!({ "summary": pv.diff.summary, "changed": pv.diff.changed.iter().map(|c| json!({ "id": c.element, "fields": c.fields })).collect::<Vec<_>>(),
        "added": pv.diff.added.iter().map(|c| &c.element).collect::<Vec<_>>(), "removed": pv.diff.removed.iter().map(|c| &c.element).collect::<Vec<_>>() }),
    );
    r.insert("state".into(), state_json(&ctx_a, &sref));
    let bb = match bb {
        Ok(b) => b,
        Err(e) => {
            r.insert("synthesis_after".into(), json!({ "ok": false, "error": e.message }));
            r.insert("committed".into(), json!(false));
            return Ok(tidy(Value::Object(r)));
        }
    };
    let dir = p.str("out_dir").map(PathBuf::from);
    let imgs = if p.flag("images") { dir.as_deref() } else { None };
    let cmp = compare_bridges(session, &body, &ctx_a, &ctx_b, &ba, &bb, rid, rid, &sc, imgs.map(|d| (p, d, rid)))?;
    let introduced = cmp["findings_introduced"].as_array().map_or(0, |a| a.len());
    if let Value::Object(m) = cmp {
        for (k, v) in m {
            r.insert(k, v);
        }
    }
    let commit = p.flag("commit");
    let may = introduced == 0 || p.flag("allow_regressions");
    if commit && !may {
        r.insert("committed".into(), json!(false));
        r.insert("commit_refused".into(), json!(format!("the change introduces {introduced} finding(s); pass `allow_regressions` to commit anyway")));
        return Ok(tidy(Value::Object(r)));
    }
    if commit {
        let author = author_of(session, p);
        let mut next = g.doc.clone();
        let applied = apply(&mut next, &g.branch, Some(&g.head), &author, &draft, &cx)?;
        r.insert("committed".into(), json!(true));
        r.insert("revision".into(), json!({ "id": applied.revision.as_str(), "reason": draft.reason, "addresses": draft.addresses }));
        let before = doc_hash(&g.doc)?;
        return write_result(&next, p, Some(&before), r);
    }
    r.insert("committed".into(), json!(false));
    r.insert("written".into(), json!(false));
    Ok(tidy(Value::Object(r)))
}

fn parse_ops_param(p: &Params) -> Result<(Vec<GraphOp>, Option<String>, Vec<String>)> {
    let raw = match (p.json("ops"), p.str("ops_file")) {
        (Some(v), _) => super::graph_support::json_value(v, "ops")?,
        (None, Some(f)) => super::graph_support::json_value(&Value::String(f.to_string()), "ops_file")?,
        _ => return Err(OntogenError::new("command.missing_param", "pass `ops` (a JSON list of graph ops) or `ops_file`").subject("ops")),
    };
    let (list, reason, addresses) = match raw {
        Value::Array(a) => (a, None, Vec::new()),
        Value::Object(mut o) if o.contains_key("ops") => (
            o.remove("ops").and_then(|v| v.as_array().cloned()).unwrap_or_default(),
            o.get("reason").and_then(|r| r.as_str()).map(str::to_string),
            o.get("addresses").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
        ),
        v @ Value::Object(_) => (vec![v], None, Vec::new()),
        _ => return Err(OntogenError::new("command.invalid_param", "`ops` is a list of op objects tagged by `op`").subject("ops")),
    };
    let mut ops = Vec::new();
    for (i, v) in list.into_iter().enumerate() {
        ops.push(serde_json::from_value::<GraphOp>(v).map_err(|e| {
            OntogenError::new("graph.revision", format!("op {i} does not parse: {e}"))
                .subject(format!("op:{i}"))
                .hint("`graph.vocabulary` topic `ops` lists the ops")
        })?);
    }
    Ok((ops, reason, addresses))
}

// ------------------------------------------------------------------ relate.variants

fn relate_variants(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let rid = p.need("relationship")?;
    let rel = rel_of(&g.graph, rid)?;
    let mut r = header(&g);
    let mut rows: Vec<Value> = vec![json!({ "variant": null, "style": rel_style(rel, None) })];
    for (name, v) in &rel.variants {
        rows.push(json!({ "variant": name, "style": v.style, "phase_ops": v.phases.len() }));
    }
    if p.has("state") && p.has("creature") {
        let body = required_creature(session, p)?;
        let ctx = body.context(&g.graph);
        let sref = parse_state(session, &body, &ctx, &g.graph, p.need("state")?, p)?;
        let base = synth(&ctx, &g.graph, rid, None, &sref.state, p.str("to"), &BTreeMap::new())?;
        let (cb, ab) = compile_and_analyse(session, &body, &ctx, &base, rid, "variants", None)?;
        let fb = frames_of(&cb.compiled, 0.0, ab.duration_s);
        for row in rows.iter_mut() {
            let v = row["variant"].as_str().map(str::to_string);
            match synth(&ctx, &g.graph, rid, v.as_deref(), &sref.state, p.str("to"), &BTreeMap::new()) {
                Ok(b) => {
                    let (c, a) = compile_and_analyse(session, &body, &ctx, &b, rid, "variants", None)?;
                    let f = frames_of(&c.compiled, 0.0, a.duration_s);
                    let arrival = match (f.last(), fb.last()) {
                        (Some(x), Some(y)) => mean_lm(&x.obs, &y.obs, ctx.l),
                        _ => 0.0,
                    };
                    row["duration_s"] = json!(b.duration_s);
                    row["phases_run"] = json!(b.phases.iter().filter(|x| x.skipped.is_none()).count());
                    row["findings"] = json!(a.findings.len());
                    row["arrival_difference_L"] = json!(arrival);
                    row["same_destination"] = json!(arrival < 0.02);
                    row["contacts"] = json!(contact_spans(&f).len());
                }
                Err(e) => row["error"] = json!(e.message),
            }
        }
        r.insert("state".into(), state_json(&ctx, &sref));
    }
    r.insert("relationship".into(), json!(rid));
    r.insert("variants".into(), json!(rows));
    Ok(tidy(Value::Object(r)))
}

fn rel_style(rel: &Relationship, v: Option<&str>) -> Value {
    let _ = (rel, v);
    json!({})
}

// ------------------------------------------------------------------ relate.adopt

fn relate_adopt(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let ctx = body.context(&g.graph);
    let path = p.need("bridge")?;
    let rid = p.need("relationship")?;
    let rel = rel_of(&g.graph, rid)?;
    // The edited bridge and the bridge the graph makes today from the same start.
    let (edited, _, variant, provenance) = bridge_from_file(&ctx, &g.graph, path, p)?;
    let stem = path.replace(".motion.json", "");
    let side: Value = std::fs::read_to_string(format!("{stem}.bridge.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let from = side["from"].as_str().unwrap_or("").to_string();
    let sref = parse_state(session, &body, &ctx, &g.graph, &from, p)?;
    let fresh = synth(&ctx, &g.graph, rid, variant.as_deref(), &sref.state, Some(&edited.destination.posture), &BTreeMap::new())?;
    let (ce, ae) = compile_and_analyse(session, &body, &ctx, &edited, rid, "adopt", None)?;
    let (cf, af) = compile_and_analyse(session, &body, &ctx, &fresh, rid, "adopt", None)?;
    let (fe, ff) = (frames_of(&ce.compiled, 0.0, ae.duration_s.min(fresh.duration_s)), frames_of(&cf.compiled, 0.0, af.duration_s.min(fresh.duration_s)));
    // Where do the two differ? Per phase, per channel, at five fractions.
    let mut patches: Vec<BridgePatch> = Vec::new();
    let mut touched_phases: BTreeSet<String> = BTreeSet::new();
    let mut crossing = false;
    let mut notes = Vec::new();
    for (k, ph) in fresh.phases.iter().enumerate().filter(|(_, x)| x.skipped.is_none()) {
        let mut edits: Vec<PatchEdit> = Vec::new();
        for frac in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let t = ph.from_s + frac * (ph.to_s - ph.from_s);
            let i = ((t / SIM_DT).round() as usize).min(fe.len().min(ff.len()).saturating_sub(1));
            for (ch, vf) in &ff[i].channels {
                let ve = fe[i].channels.get(ch).copied().unwrap_or(*vf);
                if (ve - vf).abs() > 0.02 {
                    let dest = fresh.destination.control.get(ch).copied().unwrap_or(0.0);
                    let _ = dest;
                    // A value relative to the neutral pose: the delta the hand edit made.
                    edits.push(PatchEdit::Key { channel: ch.clone(), at: frac, value: ve, base: PatchBase::Neutral, interp: Interp::Spline { tension: 0.0 } });
                    let _ = k;
                }
            }
        }
        if !edits.is_empty() {
            touched_phases.insert(ph.phase.clone());
            patches.push(BridgePatch { id: format!("hand-{}", ph.phase), phase: ph.phase.clone(), edits, note: "adopted from an edited bridge".into() });
        }
    }
    if edited.phases.len() != fresh.phases.len() || (edited.duration_s - fresh.duration_s).abs() > 1.0 {
        crossing = true;
        notes.push("the edited bridge has a different phase structure or length".to_string());
    }
    let as_mode = p.str("as").unwrap_or("auto");
    let use_patches = match as_mode {
        "patches" => true,
        "authored" => false,
        _ => !crossing && !patches.is_empty(),
    };
    let ops: Vec<GraphOp> = if patches.is_empty() {
        Vec::new()
    } else if use_patches {
        patches.iter().map(|b| GraphOp::AddPatch { relationship: rid.to_string(), patch: b.clone() }).collect()
    } else {
        // An authored clip: the edited performance as a template, gated on the start it was authored from.
        let template = thrum_gen_motion::MotionTemplate {
            schema: "ontogen.motion-template/1".into(),
            id: format!("{rid}-authored"),
            params: BTreeMap::new(),
            slots: Vec::new(),
            performance: serde_json::to_value(&edited.performance)?,
        };
        let m = &sref.state.measured;
        let gate = AuthoredGate {
            posture: thrum_gen_graph::Selector::parse(&classify_plain(&ctx, m).first().map_or("*".into(), |x| x.posture.clone()))?,
            control: m.control.clone(),
            support_states: m.supports.iter().map(|s| (s.support.clone(), s.state)).collect::<BTreeMap<String, SupportState>>(),
            max_pose: 0.25,
            max_body_len: 0.15,
        };
        let phases = edited
            .phases
            .iter()
            .filter(|x| x.skipped.is_none())
            .map(|x| thrum_gen_graph::BeatPhase { beat: "bridge".into(), phase: x.phase.clone() })
            .take(1)
            .collect();
        vec![GraphOp::SetAuthored { relationship: rid.to_string(), performance: PerformanceRef::Inline { template: Box::new(template) }, gate, phases }]
    };
    let mut r = header(&g);
    r.insert("summary".into(), json!({ "relationship": rid, "provenance": provenance, "mode": if ops.is_empty() { "nothing to adopt" } else if use_patches { "patches" } else { "authored clip with gate" },
        "phases_touched": touched_phases, "patches": patches.len(), "notes": notes, "has_patches_already": rel.patches.len() }));
    r.insert("ops".into(), serde_json::to_value(&ops)?);
    if ops.is_empty() {
        r.insert("written".into(), json!(false));
        return Ok(tidy(Value::Object(r)));
    }
    let draft = GraphDraft {
        reason: p.str("reason").map(str::to_string).unwrap_or_else(|| format!("adopt the hand-edited bridge of `{rid}`")),
        addresses: p.list("addresses").unwrap_or_default(),
        ops,
    };
    let (store, _) = templates_for(&g.graph, &g.path, None);
    let cx = Context { repertoires: None, templates: if g.graph.performances.is_empty() { None } else { Some(&store) } };
    let pv = preview(&g.doc, &g.branch, Some(&g.head), &draft, &cx)?;
    r.insert("accepted".into(), json!(pv.valid()));
    if !pv.valid() {
        r.insert("diagnostics".into(), json!(super::graph_support::findings_json(&pv.findings, 20).0));
        r.insert("written".into(), json!(false));
        return Ok(tidy(Value::Object(r)));
    }
    // Re-run continuity on what the graph now makes.
    let after_ctx = body.context(&pv.graph);
    if let Ok(b2) = synth(&after_ctx, &pv.graph, rid, variant.as_deref(), &sref.state, Some(&edited.destination.posture), &BTreeMap::new()) {
        let (_, a2) = compile_and_analyse(session, &body, &after_ctx, &b2, rid, "adopt", None)?;
        r.insert(
            "continuity_after".into(),
            json!({ "findings": a2.findings.len(), "by_validator": counts_by_validator(&a2.findings), "duration_s": b2.duration_s }),
        );
    }
    if p.flag("dry") {
        r.insert("written".into(), json!(false));
        return Ok(tidy(Value::Object(r)));
    }
    let author = author_of(session, p);
    let mut next = g.doc.clone();
    let applied = apply(&mut next, &g.branch, Some(&g.head), &author, &draft, &cx)?;
    r.insert("head".into(), json!(applied.revision.as_str()));
    let before = doc_hash(&g.doc)?;
    write_result(&next, p, Some(&before), r)
}

// ------------------------------------------------------------------ relate.adapt

fn relate_adapt(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let ctx = body.context(&g.graph);
    let binding = check_graph(&ctx);
    let art = &body.prep.articulation;
    let mut rows = Vec::new();
    let mut cache = ResolveCache::new();
    for rel in &g.graph.relationships {
        let from = super::relate_state::first_from_posture(&g.graph, rel);
        let to = resolve_to(&g.graph, rel, None).ok();
        let (Some(from), Some(to)) = (from, to) else {
            rows.push(json!({ "relationship": rel.id, "status": "skipped", "why": "its from or to selector names no posture" }));
            continue;
        };
        let Some(st) = thrum_gen_relate::canonical_posture_state(&ctx, &mut cache, from) else {
            rows.push(json!({ "relationship": rel.id, "status": "start_unrealisable", "from": from.id }));
            continue;
        };
        match synthesize_styled(&ctx, &st, rel, None, to, &BTreeMap::new()) {
            Ok(b) => {
                let failed: Vec<String> = b.report.checks.iter().filter(|c| !c.passed).map(|c| c.name.clone()).collect();
                rows.push(json!({ "relationship": rel.id, "status": if failed.is_empty() { "ok" } else { "checks_failed" }, "from": from.id, "to": to.id, "failed_checks": failed, "warnings": b.report.warnings.len() }));
            }
            Err(rs) => rows.push(json!({ "relationship": rel.id, "status": "fails", "from": from.id, "to": to.id, "reasons": rs.iter().take(3).map(|r| &r.detail).collect::<Vec<_>>(),
                "remedies": rs.iter().flat_map(|r| r.remedies.iter().map(|x| x.text.clone())).take(3).collect::<Vec<_>>() })),
        }
    }
    let changed =
        g.graph.binding.signature.as_deref() != Some(art.signature.as_str()) || g.graph.binding.proportion_key.as_deref() != Some(art.proportion_key.as_str());
    let mut r = header(&g);
    r.insert("summary".into(), json!({ "binding_class": binding.class, "body_changed_since_authoring": changed, "postures_ok": binding.postures.iter().filter(|x| x.realisable).count(), "postures": binding.postures.len(),
        "relationships_ok": rows.iter().filter(|x| x["status"] == "ok").count(), "relationships": rows.len() }));
    r.insert("postures".into(), json!(binding.postures.iter().filter(|x| !x.realisable).collect::<Vec<_>>()));
    r.insert("relationships".into(), json!(rows));
    if p.flag("apply") {
        let ops = vec![GraphOp::SetBinding {
            binding: thrum_gen_motion::Binding {
                signature: Some(art.signature.clone()),
                proportion_key: Some(art.proportion_key.clone()),
                reference_length: Some(art.reference_length),
                requires: g.graph.binding.requires.clone(),
            },
        }];
        let draft = GraphDraft {
            reason: p.str("reason").map(str::to_string).unwrap_or_else(|| "adapt the binding to the changed body".into()),
            addresses: Vec::new(),
            ops,
        };
        let cx = Context::default();
        let author = author_of(session, p);
        let mut next = g.doc.clone();
        let applied = apply(&mut next, &g.branch, Some(&g.head), &author, &draft, &cx)?;
        r.insert("applied".into(), json!({ "head": applied.revision.as_str(), "binding": "signature, proportion key and reference length recorded; postures and relationships that fail are listed above and not changed" }));
        let before = doc_hash(&g.doc)?;
        return write_result(&next, p, Some(&before), r);
    }
    r.insert("written".into(), json!(false));
    Ok(tidy(Value::Object(r)))
}

#[allow(dead_code)]
fn _unused(_: &GraphRef) -> (Vec<ParamSpec>, Vec<ParamSpec>) {
    (author_params(), write_params())
}

// ------------------------------------------------------------------ registry

pub(super) fn specs() -> Vec<CommandSpec> {
    let with = |mut a: Vec<ParamSpec>, b: Vec<ParamSpec>| -> Vec<ParamSpec> {
        a.extend(b);
        a
    };
    let style = || opt("style", Ty::Json, "Style overrides laid over the effective style: keys of `graph.vocabulary` topic `style`.");
    let render = || -> Vec<ParamSpec> {
        vec![
            opt("out_dir", Ty::Path, "Directory for images and bridge files."),
            def("images", Ty::Bool, "false", "Render images (needs `out_dir` and a GPU)."),
            def("view", Ty::Str, "side", "View of the strips."),
            def("columns", Ty::U64, "10", "Frames per strip."),
            def("size", Ty::U64, "280", "Edge of a frame in pixels."),
            def("quality", Ty::Str, "medium", "Mesh quality of the renders."),
        ]
    };
    let no_rev = |v: Vec<ParamSpec>| -> Vec<ParamSpec> { v.into_iter().filter(|p| p.name != "revision").collect() };
    vec![
        CommandSpec::new(
            "relate.resolve",
            "Resolve a target from a state: already there, an explicit or authored relationship, the continuity test, rules by specificity, the generic reconfiguration, a path through at most two intermediate postures, or unsupported with reasons and remedies. Shows every candidate considered, why each was accepted or rejected, and the work charged.",
            with(with(graph_params(), creature_req_params()), vec![
                req("state", Ty::Str, "Start state: `posture:<id>`, `pose:<json>`, `performance:<file>@<t>`, `node:<id>`, `bridge:<rel>[:<variant>]>><target>@<fraction>` (mid-bridge: selects rules with `bridge:` and `phase:` origins)."),
                req("target", Ty::Str, "`posture:<id>`, `node:<id>` or a bare id."),
                opt("bridge_from", Ty::Str, "For a `bridge:` state: the state it is synthesised from."),
                opt("prefer", Ty::Str, "A relationship id, or `<id>/<variant>`, tried first."),
                opt("variant", Ty::Str, "A variant of the chosen relationship."),
                style(),
                opt("priority", Ty::U64, "Request priority."),
                def("reaction", Ty::Bool, "false", "Resolve as a reaction: the best immediate candidate only."),
                def("analytic", Ty::Bool, "false", "Stop at the pre-checks and the continuity test: no synthesis."),
                opt("out", Ty::Path, "Write the chosen bridge here (with its sidecar)."),
                opt("limit", Ty::U64, "Most candidates listed."),
            ]),
            "the header, `summary`, `state`, `resolution`, `text`, `considered` [{relationship, origin, destination, outcome, units}], `work`, `cache`, `bridge`, `reasons`.",
            relate_resolve,
        ),
        CommandSpec::new(
            "relate.inspect",
            "Everything about one bridge: phases with timings, the acts lowered, the start state, boundary and continuity measures at every phase join, the contact timeline, the findings with stable ids, and (with images) a film strip, trails and phase lanes. From a relationship and a state, or from a `bridge` file written by `relate.synthesize`.",
            with(with(with(graph_params(), creature_req_params()), render()), vec![
                opt("bridge", Ty::Path, "A bridge file (`*.motion.json` with its `.bridge.json` sidecar); excludes `relationship` and `state`."),
                opt("relationship", Ty::Str, "Relationship id."), opt("state", Ty::Str, "Start state reference."), opt("to", Ty::Str, "Destination posture."), opt("variant", Ty::Str, "Variant."),
                opt("bridge_from", Ty::Str, "For a `bridge:` state: the state it is synthesised from."), style(), opt("limit", Ty::U64, "Most findings listed."),
            ]),
            "the header, `summary`, `start`, `phases`, `acts`, `report`, `boundaries`, `continuity`, `contacts`, `findings`, `images` {strip, lanes, trails, bridge}.",
            relate_inspect,
        ),
        CommandSpec::new(
            "relate.compare",
            "Two variants or two revisions of a relationship from an identical start: time-warped per shared phase, then the non-temporal differences (path shape residual, anticipation amplitude, overshoot, order of acts, contact events), the arrival difference, the findings fixed and introduced and a side-by-side sheet.",
            with(with(with(graph_params(), creature_req_params()), compare_params()), vec![opt("a", Ty::Str, "Side A: `head` (default), `rev:<selector>`, `variant:<name>`, comma separated."), req("b", Ty::Str, "Side B, as `a`."), opt("variant", Ty::Str, "Variant both sides use unless a side names one."), style()]),
            "the header, `a`, `b`, `state`, `summary` {path_residual_L, non_temporal_differences, tempo_only, same_destination, findings}, `anticipation_amplitude`, `overshoot`, `order_of_acts`, `contact_events`, `findings_fixed`, `findings_introduced`, `sheet`.",
            relate_compare,
        ),
        CommandSpec::new(
            "relate.variants",
            "The variants of a relationship; with a state, each synthesised from it with duration, phases run, findings and whether it arrives where the default does.",
            with(with(graph_params(), vec![req("relationship", Ty::Str, "Relationship id."), opt("state", Ty::Str, "Start state reference."), opt("to", Ty::Str, "Destination posture."), opt("bridge_from", Ty::Str, "For a `bridge:` state.")]), super::motion_support::creature_params(false)),
            "the header, `relationship`, `variants` [{variant, style, duration_s, findings, same_destination}].",
            relate_variants,
        ),
        CommandSpec::new(
            "relate.try",
            "Try a change: apply ops to an in-memory copy of the branch head, synthesise the relationship from the given state on both, compare (findings fixed and introduced, non-temporal differences, sheet) and commit only when told and when it introduces no finding.",
            with(with(with(no_rev(graph_params()), creature_req_params()), author_params()), with(with(compare_params(), render()), vec![
                opt("ops", Ty::Json, "Graph ops to try."), opt("ops_file", Ty::Path, "A JSON file holding the ops."), opt("variant", Ty::Str, "Variant to synthesise."), style(),
                def("commit", Ty::Bool, "false", "Append the revision when the result is accepted."), def("allow_regressions", Ty::Bool, "false", "Commit even when findings are introduced."),
                opt("out", Ty::Path, "With `commit`: where to write the document (default in place)."), def("dry", Ty::Bool, "false", "With `commit`: everything except the write."),
            ])),
            "the header, `scratch`, `accepted`, `diff`, `state`, `summary`, `findings_fixed`, `findings_introduced`, `sheet`, `committed`, `revision`.",
            relate_try,
        )
        .varying(),
        CommandSpec::new(
            "relate.adopt",
            "Bring a hand-edited bridge file back into the graph: as patches (keys at fractions of a phase) where the edits are phase-local, otherwise as an authored clip with a gate on the start it was authored from; then re-run continuity on what the graph now makes.",
            with(with(with(no_rev(graph_params()), creature_req_params()), author_params()), with(vec![req("bridge", Ty::Path, "The edited bridge (`*.motion.json` with its sidecar)."), req("relationship", Ty::Str, "Relationship the bridge belongs to."),
                def("as", Ty::Enum(&["auto", "patches", "authored"]), "auto", "How to store the edits."), opt("bridge_from", Ty::Str, "State the bridge was synthesised from (default: its sidecar's).")], write_params())),
            "the header, `summary`, `ops`, `accepted`, `continuity_after`, `head`, `out`, `written`.",
            relate_adopt,
        )
        .varying(),
        CommandSpec::new(
            "relate.adapt",
            "Re-validate a graph on a changed body: re-realise every posture, re-synthesise every relationship from its canonical start and list what fails with remedies; `apply` records the new binding.",
            with(with(no_rev(graph_params()), creature_req_params()), with(with(author_params(), write_params()), vec![def("apply", Ty::Bool, "false", "Record the new binding in a revision.")])),
            "the header, `summary`, `postures` (those that fail), `relationships` [{relationship, status}], `applied`.",
            relate_adapt,
        )
        .varying(),
    ]
}
