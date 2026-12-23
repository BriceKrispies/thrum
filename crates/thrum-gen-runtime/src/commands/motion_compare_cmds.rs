//! `motion.compare`, `motion.variations` and `motion.retarget` (docs/motion-api.md sections 5.5
//! and 7.3): revisions side by side under identical cameras and times.

use super::motion_cmds::{diff_json, json_or_path, prep_of, try_compile};
use super::motion_diag_cmds::{delta_json, step_of};
use super::motion_frame_cmds::{call_params, load, look_of, need_output, parse_overlays, parse_pass, views_of, wants_images, Loaded, Stage};
use super::motion_obs::{analysis_base, call, cut, detail_params, limit_of, num, sample_for, thresholds_of, thresholds_param, Emitter};
use super::motion_plot::{draw_plan, Proj};
use super::motion_render::{border, tile_label, time_lines, Fit, Grid, LegendItem};
use super::motion_support::{compile_cached, head_of, header, perf_at, revision_id, subject, tidy, write_params, write_result, Selected, TimeCtx};
use super::{def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use thrum_gen_core::{Author, AuthorKind, OntogenError, Result, RevisionId, TextureImage};
use thrum_gen_motion::{apply, branch as make_branch, resolve, resolved_hash, MotionOp, Performance, PerformanceDocument, RevisionDraft};
use thrum_gen_observe::{
    diagnose, diff_motion, expand_variations, resolve_landmarks, rhythm, rhythm_signals, trail_overlay, trajectory, Align, DiffOptions, RhythmOptions,
    SampleSet, Signal, Thresholds, TrailColor, TrailFrame, TrailOverlayOptions, VariationSet, REVISION_COLORS,
};
use thrum_gen_perform::{sample, SubjectEvaluator};

/// A revision of the loaded document as a loaded performance on the same body.
pub(super) fn variant(s: &mut Session, l: &Loaded, doc: &PerformanceDocument, branch: &str, id: &RevisionId, perf: Performance) -> Result<Loaded> {
    let compiled = compile_cached(s, &l.prep, &perf, &l.compiled.select)?;
    let hash = resolved_hash(&perf)?.0;
    Ok(Loaded {
        path: l.path.clone(),
        sel: Selected { doc: doc.clone(), branch: branch.to_string(), head: id.clone(), perf, hash },
        prep: l.prep.clone(),
        compiled,
    })
}

/// The loaded performance at a selector (branch, revision or `root`) of the same document.
pub(super) fn at_selector(s: &mut Session, l: &Loaded, sel: &str) -> Result<Loaded> {
    let id = revision_id(&l.sel.doc, sel)?;
    let perf = perf_at(&l.sel.doc, &l.sel.branch, &id)?;
    variant(s, l, &l.sel.doc.clone(), &l.sel.branch.clone(), &id, perf)
}

fn set_of(s: &mut Session, l: &Loaded, step: f32) -> Result<Arc<SampleSet>> {
    sample_for(s, &l.compiled.key, &l.sel.perf, &l.compiled.compiled, 0.0, l.compiled.compiled.duration(), step)
}

fn signal_map(signals: &[Signal]) -> BTreeMap<String, f32> {
    signals.iter().map(|x| (format!("{}@{}", x.name, x.subject), x.value)).collect()
}

fn signals_of(set: &SampleSet, th: &Thresholds) -> Result<Vec<Signal>> {
    let rep = rhythm(set, &RhythmOptions::default(), th)?;
    Ok(rhythm_signals(&rep, set.declarations()))
}

fn rev_color(i: usize) -> [u8; 3] {
    REVISION_COLORS[i % REVISION_COLORS.len()]
}

// ------------------------------------------------------------------ compare

fn align_of(p: &Params) -> Align {
    if p.str("align") == Some("beats") {
        Align::Beats
    } else {
        Align::Absolute
    }
}

/// The time in `other` that matches `t` of `base` at the same beat fraction.
fn beat_mapped(base: &Loaded, other: &Loaded, t: f32) -> f32 {
    let (Ok(cb), Ok(co)) = (TimeCtx::new(&base.sel.perf, Some(&base.compiled.compiled)), TimeCtx::new(&other.sel.perf, Some(&other.compiled.compiled))) else {
        return t;
    };
    let (beat, frac) = cb.beat_at(t);
    let (bb, bo) = (base.compiled.compiled.beats(), other.compiled.compiled.beats());
    match (bb.iter().find(|b| b.id == beat), bo.iter().find(|b| b.id == beat)) {
        (Some(_), Some(o)) => (o.start + frac * (o.end - o.start)).min(co.duration()),
        _ => t.min(co.duration()),
    }
    .max(0.0)
}

/// One sheet of several revisions under identical cameras and times: a row per view and revision,
/// a column per time, each revision's tiles in its own colour.
#[allow(clippy::too_many_arguments)]
pub(super) fn compare_sheet_image(
    s: &mut Session,
    p: &Params,
    loads: &[Loaded],
    labels: &[String],
    times_a: &[f32],
    align: Align,
    views: &[super::motion_render::ViewSpec],
    size: u32,
) -> Result<TextureImage> {
    let ctxs: Vec<TimeCtx> = loads.iter().map(|x| TimeCtx::new(&x.sel.perf, Some(&x.compiled.compiled))).collect::<Result<_>>()?;
    let over = parse_overlays(&[])?;
    let look = look_of(p, parse_pass("beauty")?, &over)?;
    let mut stages: Vec<Stage> = Vec::new();
    for (i, l) in loads.iter().enumerate() {
        stages.push(Stage::new(s, p, l, &ctxs[i], Fit::Performance, (0.0, ctxs[i].duration()), &[], true)?);
    }
    let mut lo = stages[0].framing.fixed.0;
    let mut hi = stages[0].framing.fixed.1;
    for st in &stages {
        for a in 0..3 {
            lo[a] = lo[a].min(st.framing.fixed.0[a]);
            hi[a] = hi[a].max(st.framing.fixed.1[a]);
        }
    }
    for st in &mut stages {
        st.framing.fixed = (lo, hi);
    }
    let colors: Vec<[u8; 3]> = (0..loads.len()).map(rev_color).collect();
    let mut tiles: Vec<Option<TextureImage>> = Vec::new();
    for view in views {
        for (i, l) in loads.iter().enumerate() {
            for &ta in times_a {
                let t = if i == 0 {
                    ta
                } else if align == Align::Beats {
                    beat_mapped(&loads[0], l, ta)
                } else {
                    ta.min(ctxs[i].duration() - 1e-3).max(0.0)
                };
                let frame = sample(&l.compiled.compiled, t);
                let mut img = stages[i].tile(s, p, None, t, &frame, view, &look, &over, size, false)?;
                tile_label(&mut img, &time_lines(&ctxs[i].info(t)), (size / 220).clamp(1, 3));
                border(&mut img, colors[i], 3);
                tiles.push(Some(img));
            }
        }
    }
    let grid = Grid {
        tile: size,
        columns: times_a.len() as u32,
        rows: (views.len() * loads.len()) as u32,
        row_heads: views.iter().flat_map(|v| labels.iter().map(move |sel| format!("{} {}", v.name, sel.chars().take(10).collect::<String>()))).collect(),
        col_heads: times_a.iter().map(|t| format!("{t:.2}s")).collect(),
        title: vec![format!("{}: {}", loads[0].sel.perf.name, labels.join(" vs "))],
        legend: labels.iter().enumerate().map(|(i, x)| LegendItem::Swatch(colors[i], x.clone())).collect(),
    };
    Ok(grid.compose(&tiles))
}

/// What `motion.revise.preview` adds when a creature is given: the diagnostics delta by finding id
/// (unless `quick`) and, with `out_dir`, a before | after comparison sheet.
#[allow(clippy::too_many_arguments)]
pub(super) fn preview_extras(
    s: &mut Session,
    p: &Params,
    prep: &super::pose_support::Prepared,
    head_c: &super::motion_support::Compiled,
    after_c: &super::motion_support::Compiled,
    doc: &PerformanceDocument,
    next: &PerformanceDocument,
    branch: &str,
    before: &Performance,
    after: &Performance,
    new_head: &RevisionId,
    result: &mut Map<String, Value>,
) -> Result<()> {
    let th = thresholds_of(p)?;
    if !p.flag("quick") {
        let step = step_of(p, &th)?;
        let sa = sample_for(s, &head_c.key, before, &head_c.compiled, 0.0, head_c.compiled.duration(), step)?;
        let sb = sample_for(s, &after_c.key, after, &after_c.compiled, 0.0, after_c.compiled.duration(), step)?;
        let (ra, rb) = (diagnose(&sa, &th)?, diagnose(&sb, &th)?);
        let d = thrum_gen_observe::delta(&ra, &rb);
        let mut v = delta_json(&d);
        v["counts"] = json!({ "fixed": d.fixed.len(), "introduced": d.introduced.len(), "unchanged": d.unchanged.len() });
        v["signal"] = json!({ "before": ra.summary.signal, "after": rb.summary.signal });
        v["top_after"] = json!(rb.summary.top);
        result.insert("diagnostics_delta".into(), v);
    }
    if p.bool_or("images", true) && p.has("out_dir") {
        s.renderer()?;
        let mk = |perf: &Performance, c: &super::motion_support::Compiled, d: &PerformanceDocument, head: &RevisionId| -> Result<Loaded> {
            Ok(Loaded {
                path: p.str("performance").unwrap_or("").to_string(),
                sel: Selected { doc: d.clone(), branch: branch.to_string(), head: head.clone(), perf: perf.clone(), hash: resolved_hash(perf)?.0 },
                prep: prep.clone(),
                compiled: super::motion_support::Compiled { compiled: c.compiled.clone(), key: c.key.clone(), select: c.select.clone() },
            })
        };
        let loads = vec![mk(before, head_c, doc, &head_of(doc, branch))?, mk(after, after_c, next, new_head)?];
        let dur = loads[0].compiled.compiled.duration().max(loads[1].compiled.compiled.duration());
        let ctx = TimeCtx::new(&loads[0].sel.perf, Some(&loads[0].compiled.compiled))?;
        let times: Vec<f32> = ctx.time_set(p.json("times").unwrap_or(&json!("uniform:8")), 0.0, dur)?.into_iter().map(|t| t.min(dur - 1e-3).max(0.0)).collect();
        let views = views_of(p, &loads[0].sel.perf, "shot,side", "three-quarter,side")?;
        let size = p.ranged("size", 64, 2048)?.unwrap_or(256) as u32;
        let labels = vec!["before".to_string(), "after".to_string()];
        let sheet = compare_sheet_image(s, p, &loads, &labels, &times, Align::Absolute, &views, size)?;
        let mut em = Emitter::new(p);
        let path = em.path(None, "revise-preview.png");
        let id = em.write(
            &sheet,
            &path,
            "motion.revise.preview",
            &json!({ "times": times, "head": head_of(doc, branch).as_str() }),
            &loads[0].compiled.key,
            "beauty",
            &[],
            &times,
            Value::Null,
            json!({ "frames": times.len() }),
        )?;
        result.insert("evidence".into(), json!(id));
        em.finish(result)?;
    }
    Ok(())
}

fn motion_compare(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let kinds = p.list("kinds").unwrap_or_else(|| vec!["sheet".into()]);
        let want = wants_images(p) && !kinds.is_empty();
        if want {
            s.renderer()?;
        }
        let l0 = load(s, p, want)?;
        let th = thresholds_of(p)?;
        let step = step_of(p, &th)?;
        let mut selectors: Vec<String> = vec![p.need("a")?.to_string(), p.need("b")?.to_string()];
        selectors.extend(p.list("more").unwrap_or_default().into_iter().take(4));
        let mut loads: Vec<Loaded> = Vec::new();
        for sel in &selectors {
            loads.push(at_selector(s, &l0, sel)?);
        }
        let sets: Vec<Arc<SampleSet>> = loads.iter().map(|l| set_of(s, l, step)).collect::<Result<_>>()?;
        let landmarks = p.list("landmarks").unwrap_or_else(|| vec!["@default".into()]);
        let names = resolve_landmarks(&l0.prep.articulation, &landmarks)?;
        let opts = DiffOptions { align: align_of(p), landmarks: names.clone(), thresholds: th.clone(), diagnostics: true, rhythm: true };
        let diff = diff_motion(&sets[0], &sets[1], &opts)?;
        let mut v = serde_json::to_value(&diff)?;
        let limit = limit_of(p, 12);
        let mut truncated = 0usize;
        let summary = p.str("detail") == Some("summary");
        for k in ["landmarks", "events", "contacts", "rhythm", "attribution", "signals"] {
            if let Some(a) = v[k].as_array().cloned() {
                let (kept, n) = cut(a, if summary { 5 } else { limit });
                truncated += n;
                v[k] = json!(kept);
            }
        }
        let mut result = header(&loads[0].path, &loads[0].sel, p.str("creature"), Some(&loads[0].compiled), false);
        result.insert("a".into(), json!(selectors[0]));
        result.insert("b".into(), json!(selectors[1]));
        if let Some(o) = v.as_object() {
            for (k, x) in o {
                if !["a", "b"].contains(&k.as_str()) {
                    result.insert(k.clone(), x.clone());
                }
            }
        }
        if diff.identical {
            result.insert("landmarks".into(), json!([]));
        }
        if let Some(d) = &diff.diagnostics {
            result.insert("diagnostics".into(), delta_json(d));
        }
        result.insert("truncated".into(), json!(truncated));
        if selectors.len() > 2 {
            let mut others = Vec::new();
            for (i, sel) in selectors.iter().enumerate().skip(2) {
                let d = diff_motion(&sets[0], &sets[i], &opts)?;
                others.push(json!({ "selector": sel, "identical": d.identical, "duration_delta": d.duration_delta, "landmarks": d.landmarks.len(), "signals": d.signals.len(),
                    "diagnostics": d.diagnostics.as_ref().map(|x| json!({ "fixed": x.fixed.len(), "introduced": x.introduced.len() })) }));
            }
            result.insert("more".into(), json!(others));
        }
        let mut em = Emitter::new(p);
        if want {
            need_output(p)?;
            let size = p.ranged("size", 64, 2048)?.unwrap_or(256) as u32;
            let views = views_of(p, &loads[0].sel.perf, "shot,side", "three-quarter,side")?;
            let dur = loads[0].compiled.compiled.duration();
            let ctx_a = TimeCtx::new(&loads[0].sel.perf, Some(&loads[0].compiled.compiled))?;
            let times_a: Vec<f32> =
                ctx_a.time_set(p.json("times").unwrap_or(&json!("uniform:8")), 0.0, dur)?.into_iter().map(|t| t.min(dur - 1e-3).max(0.0)).collect();
            let ctxs: Vec<TimeCtx> = loads.iter().map(|x| TimeCtx::new(&x.sel.perf, Some(&x.compiled.compiled))).collect::<Result<_>>()?;
            let over = parse_overlays(&[])?;
            let at = match p.str("at") {
                Some(a) => ctxs[0].at(a)?,
                None => 0.0,
            };
            let mut stages: Vec<Stage> = Vec::new();
            for (i, l) in loads.iter().enumerate() {
                stages.push(Stage::new(s, p, l, &ctxs[i], Fit::Performance, (0.0, ctxs[i].duration()), &[], true)?);
            }
            // One camera for every revision: the union of their fitted bounds.
            let mut lo = stages[0].framing.fixed.0;
            let mut hi = stages[0].framing.fixed.1;
            for st in &stages {
                for a in 0..3 {
                    lo[a] = lo[a].min(st.framing.fixed.0[a]);
                    hi[a] = hi[a].max(st.framing.fixed.1[a]);
                }
            }
            for st in &mut stages {
                st.framing.fixed = (lo, hi);
            }
            let colors: Vec<[u8; 3]> = (0..loads.len()).map(rev_color).collect();
            if kinds.iter().any(|k| k == "sheet") {
                let sheet = compare_sheet_image(s, p, &loads, &selectors, &times_a, align_of(p), &views, size)?;
                let path = em.path(p.str("out"), "compare.png");
                let id = em.write(
                    &sheet,
                    &path,
                    "motion.compare",
                    &json!({ "selectors": selectors, "times": times_a, "views": views.iter().map(|v| &v.name).collect::<Vec<_>>(), "align": p.str("align") }),
                    &loads[0].compiled.key,
                    "beauty",
                    &[],
                    &times_a,
                    Value::Null,
                    json!({ "revisions": loads.len() }),
                )?;
                result.insert("evidence".into(), json!(id));
            }
            if kinds.iter().any(|k| k == "trails") {
                let mut tiles: Vec<Option<TextureImage>> = Vec::new();
                let frame_a = sample(&loads[0].compiled.compiled, at);
                for view in &views {
                    let mut img = stages[0].tile(s, p, None, at, &frame_a, view, &look_of(p, parse_pass("silhouette")?, &over)?, &over, size * 2, false)?;
                    let shot = stages[0].shot(view, &frame_a, size * 2);
                    let pr = Proj::new(&img, &shot.camera, shot.bounds);
                    for (i, set) in sets.iter().enumerate() {
                        for n in names.iter().take(6) {
                            let t = trajectory(set, n, &TrailFrame::World {}, &th)?;
                            let mut plan = trail_overlay(
                                set,
                                &t,
                                &TrailOverlayOptions { color: TrailColor::Flat, tick_s: 1e3, keys: false, labels: false, ..Default::default() },
                            )?;
                            for pl in &mut plan.polylines {
                                for vx in &mut pl.vertices {
                                    vx.color = colors[i];
                                }
                            }
                            plan.markers.clear();
                            let _ = draw_plan(&mut img, &pr, &plan, &|q| q, None);
                        }
                    }
                    tiles.push(Some(img));
                }
                let grid = Grid {
                    tile: size * 2,
                    columns: views.len() as u32,
                    rows: 1,
                    row_heads: vec![],
                    col_heads: views.iter().map(|v| v.name.clone()).collect(),
                    title: vec![format!("trails: {}", selectors.join(" vs "))],
                    legend: selectors.iter().enumerate().map(|(i, x)| LegendItem::Swatch(colors[i], x.clone())).collect(),
                };
                let sheet = grid.compose(&tiles);
                let path = em.path(None, "compare-trails.png");
                let id = em.write(
                    &sheet,
                    &path,
                    "motion.compare",
                    &json!({ "selectors": selectors, "kind": "trails" }),
                    &loads[0].compiled.key,
                    "silhouette",
                    &["trails".to_string()],
                    &[at],
                    Value::Null,
                    json!({ "landmarks": names.len() }),
                )?;
                result.insert("evidence_trails".into(), json!(id));
            }
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ variations

fn author_of(s: &Session, p: &Params) -> Author {
    let kind = match p.str("author_kind") {
        Some("human") => AuthorKind::Human,
        Some("agent") => AuthorKind::Agent,
        _ => AuthorKind::Tool,
    };
    Author { kind, name: p.str("author").map_or_else(|| s.origin.clone(), str::to_string) }
}

fn next_set_id(doc: &PerformanceDocument) -> String {
    let max = doc.log.heads.keys().filter_map(|b| b.strip_prefix("var-")?.split('-').next()?.parse::<u32>().ok()).max().unwrap_or(0);
    format!("var-{}", max + 1)
}

fn motion_variations(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let want = wants_images(p);
        if want {
            s.renderer()?;
        }
        let l = load(s, p, want)?;
        let th = thresholds_of(p)?;
        let step = step_of(p, &th)?;
        let mut alts = json_or_path(
            p.json("alternatives").ok_or_else(|| OntogenError::new("command.missing_param", "`alternatives` is required").subject("alternatives"))?,
            "alternatives",
        )?;
        // Times written as strings (`beat:notice:0.5`, `key:...`) in the alternatives' ops go through the
        // same grammar as `motion.revise.*`.
        let ctx0 = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        if let Some(list) = alts.as_array_mut() {
            for alt in list {
                if let Some(ops) = alt.get_mut("change").and_then(|c| c.get_mut("ops")).and_then(Value::as_array_mut) {
                    let mut log = Vec::new();
                    for (i, op) in ops.iter_mut().enumerate() {
                        super::motion_time::convert_op_times(&ctx0, op, i, &mut log)?;
                    }
                }
            }
        }
        let mut doc = l.sel.doc.clone();
        let base = l.sel.head.clone();
        let set_id = next_set_id(&doc);
        let vset = VariationSet {
            id: set_id.clone(),
            base: base.clone(),
            alternatives: serde_json::from_value(alts)
                .map_err(|e| OntogenError::new("motion.revision", format!("`alternatives` is malformed: {e}")).subject("alternatives"))?,
            times: thrum_gen_observe::Times::Uniform { count: 6 },
            views: p.list("views").unwrap_or_else(|| vec!["shot".into(), "side".into()]),
            focus: p.str("focus").map(str::to_string),
        };
        let cands = expand_variations(&l.sel.perf, &vset)
            .map_err(|e| OntogenError::new("motion.revision", e.message.clone()).with_diagnostics(e.diagnostics.clone()))?;
        let evaluator = SubjectEvaluator::new(subject(&l.prep));
        let author = author_of(s, p);
        let base_set = set_of(s, &l, step)?;
        let base_report = diagnose(&base_set, &th)?;
        let base_signals = signal_map(&signals_of(&base_set, &th)?);
        let mut rows = Vec::new();
        let mut loaded: Vec<(String, Loaded)> = Vec::new();
        for c in &cands {
            let mut trial = doc.clone();
            let outcome = make_branch(&mut trial, &c.branch, &base).and_then(|_| {
                apply(
                    &mut trial,
                    &c.branch,
                    Some(&base),
                    &author,
                    &RevisionDraft { reason: format!("variation: {}", c.label), addresses: p.list("addresses").unwrap_or_default(), ops: c.ops.clone() },
                    Some(&evaluator),
                )
            });
            match outcome {
                Err(e) => rows.push(json!({ "label": c.label, "accepted": false, "branch": c.branch, "rejected": if e.diagnostics.is_empty() { json!([{ "code": e.code, "message": e.message, "hint": e.hint }]) } else { json!(e.diagnostics) } })),
                Ok(applied) => {
                    let perf = resolve(&trial, &c.branch)?;
                    let lv = match variant(s, &l, &trial, &c.branch, &applied.revision, perf.clone()) {
                        Ok(x) => x,
                        Err(e) => {
                            rows.push(json!({ "label": c.label, "accepted": false, "branch": c.branch, "rejected": [{ "code": e.code, "message": e.message }] }));
                            continue;
                        }
                    };
                    let set = set_of(s, &lv, step)?;
                    let rep = diagnose(&set, &th)?;
                    let d = thrum_gen_observe::delta(&base_report, &rep);
                    let sig = signal_map(&signals_of(&set, &th)?);
                    let mut changed: Vec<(String, f32, f32)> = sig.iter().filter_map(|(k, v)| {
                        let b = base_signals.get(k).copied().unwrap_or(0.0);
                        ((v - b).abs() > 1e-3 * b.abs().max(1.0)).then(|| (k.clone(), b, *v))
                    }).collect();
                    changed.sort_by(|a, b| (b.2 - b.1).abs().total_cmp(&(a.2 - a.1).abs()));
                    changed.truncate(12);
                    rows.push(json!({ "label": c.label, "accepted": true, "branch": c.branch, "revision": applied.revision.as_str(),
                        "diff": diff_json(&l.sel.perf, &perf, 8)?["summary"].clone(),
                        "diagnostics": { "introduced": d.introduced, "fixed": d.fixed, "counts": d.counts_after },
                        "signals": changed.iter().map(|(k, b, v)| (k.clone(), json!({ "base": num(*b), "value": num(*v) }))).collect::<Map<_, _>>() }));
                    loaded.push((c.label.clone(), lv));
                    doc = trial;
                }
            }
        }
        let mut result = header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), false);
        result.insert("set".into(), json!({ "id": set_id, "base": base.as_str(), "alternatives": cands.len() }));
        result.insert("candidates".into(), json!(rows));
        let mut em = Emitter::new(p);
        if want && !loaded.is_empty() {
            let size = p.ranged("size", 64, 2048)?.unwrap_or(256) as u32;
            let views = views_of(p, &l.sel.perf, "shot,side", "three-quarter,side")?;
            let ctx0 = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
            let all: Vec<(&str, &Loaded)> = std::iter::once(("base", &l)).chain(loaded.iter().map(|(a, b)| (a.as_str(), b))).collect();
            let ctxs: Vec<TimeCtx> = all.iter().map(|(_, x)| TimeCtx::new(&x.sel.perf, Some(&x.compiled.compiled))).collect::<Result<_>>()?;
            let over = parse_overlays(&[])?;
            let look = look_of(p, parse_pass("beauty")?, &over)?;
            let mut stages: Vec<Stage> = Vec::new();
            for (i, (_, x)) in all.iter().enumerate() {
                stages.push(Stage::new(s, p, x, &ctxs[i], Fit::Performance, (0.0, ctxs[i].duration()), &[], true)?);
            }
            let (mut lo, mut hi) = (stages[0].framing.fixed.0, stages[0].framing.fixed.1);
            for st in &stages {
                for a in 0..3 {
                    lo[a] = lo[a].min(st.framing.fixed.0[a]);
                    hi[a] = hi[a].max(st.framing.fixed.1[a]);
                }
            }
            for st in &mut stages {
                st.framing.fixed = (lo, hi);
            }
            let dur = ctx0.duration();
            let times: Vec<f32> = ctx0.time_set(p.json("times").unwrap_or(&json!("uniform:6")), 0.0, dur)?.into_iter().map(|t| t.min(dur - 1e-3)).collect();
            let mut tiles: Vec<Option<TextureImage>> = Vec::new();
            for view in &views {
                for (i, (_, x)) in all.iter().enumerate() {
                    for &t in &times {
                        let t = t.min(ctxs[i].duration() - 1e-3);
                        let frame = sample(&x.compiled.compiled, t);
                        let mut img = stages[i].tile(s, p, None, t, &frame, view, &look, &over, size, false)?;
                        tile_label(&mut img, &[format!("{t:.2}s")], (size / 220).clamp(1, 3));
                        border(&mut img, rev_color(i), 3);
                        tiles.push(Some(img));
                    }
                }
            }
            let grid = Grid {
                tile: size,
                columns: times.len() as u32,
                rows: (views.len() * all.len()) as u32,
                row_heads: views.iter().flat_map(|v| all.iter().map(move |(a, _)| format!("{} {}", v.name, a.chars().take(10).collect::<String>()))).collect(),
                col_heads: times.iter().map(|t| format!("{t:.2}s")).collect(),
                title: vec![format!("{} variations {}", l.sel.perf.name, set_id)],
                legend: all.iter().enumerate().map(|(i, (a, _))| LegendItem::Swatch(rev_color(i), (*a).to_string())).collect(),
            };
            let sheet = grid.compose(&tiles);
            let path = em.path(p.str("out_sheet"), "variations.png");
            let id = em.write(
                &sheet,
                &path,
                "motion.variations",
                &json!({ "set": set_id, "labels": all.iter().map(|(a, _)| *a).collect::<Vec<_>>() }),
                &l.compiled.key,
                "beauty",
                &[],
                &times,
                Value::Null,
                json!({ "alternatives": all.len() - 1 }),
            )?;
            result.insert("evidence".into(), json!(id));
        }
        em.finish(&mut result)?;
        let accepted = rows.iter().filter(|r| r["accepted"] == true).count();
        let dry = p.flag("dry");
        let mut payload = Map::new();
        payload.insert("accepted_count".into(), json!(accepted));
        let before = super::motion_support::doc_hash(&l.sel.doc)?;
        let written = write_result(&doc, p, Some(&before), payload)?;
        if let Some(o) = written.as_object() {
            for (k, v) in o {
                if !dry || k != "out" {
                    result.insert(k.clone(), v.clone());
                }
            }
        }
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ retarget

fn motion_retarget(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let sel = super::motion_support::load_selected(p)?;
        let prep = prep_of(s, p)?.ok_or_else(|| OntogenError::new("command.missing_param", "`creature` is required").subject("creature"))?;
        let compiled = try_compile(s, &prep, &sel, p)?;
        let mut result = Map::new();
        result.insert("performance".into(), json!(sel.perf.id));
        result.insert("revision".into(), json!(sel.head.as_str()));
        result.insert("branch".into(), json!(sel.branch));
        result.insert("creature".into(), json!(p.str("creature")));
        let th = Thresholds::defaults();
        let mut proposals = Vec::new();
        match &compiled {
            Err(e) => {
                result.insert("class".into(), json!("invalid"));
                result.insert("error".into(), super::motion_cmds::error_json(e));
                result.insert("issues".into(), json!([]));
            }
            Ok(c) => {
                let b = c.compiled.binding();
                result.insert("class".into(), json!(b.class));
                result.insert("issues".into(), json!(b.issues.iter().map(|i| json!({ "kind": i.kind, "element": i.element, "name": i.name, "severity": i.severity, "detail": i.reason, "required": i.required })).collect::<Vec<_>>()));
                result.insert("signature".into(), json!({ "authored": b.authored_signature, "actual": b.signature }));
                proposals = thrum_gen_observe::propose(&sel.perf, b, &prep.articulation);
                result.insert(
                    "proposed".into(),
                    json!(proposals
                        .iter()
                        .map(|x| json!({ "issue": format!("{:?}:{}:{}", x.issue.kind, x.issue.element, x.issue.name), "ops": x.ops, "note": x.note }))
                        .collect::<Vec<_>>()),
                );
                // Diagnostics before and after, when the original body is given.
                if let Some(from) = p.str("from_creature") {
                    let mut pp = serde_json::Map::new();
                    for k in ["performance", "branch", "revision"] {
                        if let Some(v) = p.str(k) {
                            pp.insert(k.into(), json!(v));
                        }
                    }
                    pp.insert("creature".into(), json!(from));
                    pp.insert("quality".into(), json!("low"));
                    let l_old = {
                        let params = {
                            let specs = super::registry();
                            let spec =
                                specs.iter().find(|c| c.name == "motion.diagnose").ok_or_else(|| OntogenError::new("command.unknown", "motion.diagnose"))?;
                            Params::build(spec, &pp)?
                        };
                        load(s, &params, false)?
                    };
                    let step = 1.0 / p.f32("rate").unwrap_or(60.0);
                    let old_set = set_of(s, &l_old, step)?;
                    let new_set = sample_for(s, &c.key, &sel.perf, &c.compiled, 0.0, c.compiled.duration(), step)?;
                    let (ro, rn) = (diagnose(&old_set, &th)?, diagnose(&new_set, &th)?);
                    let d = thrum_gen_observe::delta(&ro, &rn);
                    result.insert("diagnostics".into(), json!({ "original": ro.findings.iter().map(|f| &f.id).collect::<Vec<_>>(), "retargeted": rn.findings.iter().map(|f| &f.id).collect::<Vec<_>>(), "introduced_by_binding": d.introduced }));
                }
            }
        }
        // Apply: every proposed op together, as one revision.
        let mut written = false;
        if p.flag("apply") && !proposals.is_empty() {
            let mut doc = sel.doc.clone();
            let ops: Vec<MotionOp> = proposals.iter().flat_map(|x| x.ops.clone()).collect();
            let ev = SubjectEvaluator::new(subject(&prep));
            let author = author_of(s, p);
            let applied = apply(
                &mut doc,
                &sel.branch,
                Some(&head_of(&sel.doc, &sel.branch)),
                &author,
                &RevisionDraft { reason: format!("retarget to {}", p.str("creature").unwrap_or("new body")), addresses: vec![], ops },
                Some(&ev),
            )?;
            let before = super::motion_support::doc_hash(&sel.doc)?;
            let r = write_result(&doc, p, Some(&before), Map::new())?;
            result.insert("applied".into(), json!({ "revision": applied.revision.as_str(), "ops": applied.performance.sources().count() }));
            written = r["written"].as_bool().unwrap_or(false);
            result.insert("out".into(), r["out"].clone());
        }
        result.insert("written".into(), json!(written));
        let mut em = Emitter::new(p);
        if p.bool_or("images", true) && p.has("out_dir") {
            if let Some(from) = p.str("from_creature") {
                let mk = |creature: &str| json!({ "performance": p.str("performance"), "creature": creature, "branch": sel.branch, "times": "uniform:6", "views": ["shot", "side"], "size": 256, "out_dir": p.str("out_dir"), "quality": "low" });
                for (name, creature) in [("before", from), ("after", p.str("creature").unwrap_or(from))] {
                    let mut params = mk(creature);
                    params["out"] = json!(format!("{}/retarget-{name}.png", p.str("out_dir").unwrap_or(".")));
                    let r = call(s, "motion.sheet", params)?;
                    if let Some(a) = r["images"].as_array() {
                        em.manifest.extend(a.iter().cloned());
                    }
                }
            }
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut cmp = call_params("256");
    cmp.retain(|x| !["overlays", "deform", "performance"].contains(&x.name));
    cmp.insert(0, req("performance", Ty::Path, "The document the selectors refer to."));
    cmp.extend(detail_params());
    cmp.extend([
        thresholds_param(),
        req("a", Ty::Str, "Baseline: a branch, a revision or `root`."),
        req("b", Ty::Str, "Compared."),
        opt("more", Ty::List, "Up to four further selectors, each compared with `a`."),
        def("align", Ty::Enum(&["absolute", "beats"]), "absolute", "`beats` compares pose for pose at equal beat fractions."),
        opt("times", Ty::Json, "Time set for the images; `{\"kind\": \"uniform\", \"count\": 8}`."),
        opt("views", Ty::List, "Default `shot,side`."),
        opt("landmarks", Ty::List, "Default `@default`."),
        opt("kinds", Ty::List, "Any of `sheet`, `trails`; default `sheet`."),
        opt("at", Ty::Str, "Time of the trails underlay."),
        def("rate", Ty::F64, "60", "Sampling rate for the numbers."),
    ]);
    cmp.retain(|x| !["revision", "branch"].contains(&x.name) || x.name == "branch");
    let mut var = call_params("256");
    var.retain(|x| !["overlays", "deform", "out"].contains(&x.name));
    var.extend(write_params());
    var.extend([
        thresholds_param(),
        req("alternatives", Ty::Json, "`[{label, change}]` (or a path); `change` is `{kind: ops, ops}` or `{kind: sweep, target, values}`."),
        opt("times", Ty::Json, "Default `{\"kind\": \"uniform\", \"count\": 6}`."),
        opt("views", Ty::List, "Default `shot,side`."),
        opt("addresses", Ty::List, "Copied to every candidate revision."),
        opt("out_sheet", Ty::Path, "Where the comparison sheet goes (default `<out_dir>/variations.png`)."),
        opt("author", Ty::Str, "Author name."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "tool", "Kind of author."),
        def("rate", Ty::F64, "60", "Sampling rate for the numbers."),
    ]);
    let mut ret = analysis_base();
    ret.retain(|x| x.name != "layers");
    ret.push(super::motion_support::layers_param());
    ret.extend(write_params());
    ret.extend([
        opt("from_creature", Ty::Path, "The body it was authored on; needed for the before-and-after sheet and the diagnostic comparison."),
        def("rate", Ty::F64, "60", "Diagnostics rate."),
        def("apply", Ty::Bool, "false", "Apply the proposed ops as one revision."),
        opt("out_dir", Ty::Path, "Write the before and after sheets here."),
        def("images", Ty::Bool, "true", "`false` writes no image."),
        opt("author", Ty::Str, "Author name."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "tool", "Kind of author."),
    ]);
    vec![
        CommandSpec::new(
            "motion.compare",
            "Two or more revisions under identical conditions: what changed in the document, what changed in the motion, which findings were fixed or introduced and which authored element accounts for each difference.",
            cmp,
            "`{...header}`, `a`, `b`, `align`, `duration_delta`, `elements`, `landmarks`, `events`, `contacts`, `rhythm`, `attribution`, `unattributed`, `diagnostics`, `signals`, `identical`, `images`.",
            motion_compare,
        )
        .gpu(),
        CommandSpec::new(
            "motion.variations",
            "Try two to twelve alternatives as candidate branches `var-<n>-<label>` under identical conditions and tabulate the differences; one comparison sheet.",
            var,
            "`set`, `candidates` [{label, accepted, branch, revision, diff, diagnostics, signals}], `images`, `out`, `written`.",
            motion_variations,
        )
        .gpu()
        .stateful(),
        CommandSpec::new(
            "motion.retarget",
            "Bind a performance to another body: the binding report, proposed ops for the mechanical issues and the difference in diagnostics; with `apply`, one revision of all proposals.",
            ret,
            "`class`, `issues`, `proposed`, `diagnostics`, `images`, `written`.",
            motion_retarget,
        )
        .gpu()
        .stateful(),
    ]
}
