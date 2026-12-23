//! `motion.diagnose` and `motion.capture` (docs/motion-api.md section 7.1), and the diagnosis
//! helpers the composites share.

use super::motion_contact_cmds::deform_cmds_deformer;
use super::motion_frame_cmds::{call_params, load, look_of, need_output, parse_overlays, parse_pass, views_of, wants_images, Loaded, Stage};
use super::motion_obs::{analysis_base, cut, limit_of, num, nums, overrides_json, sample_cached, sample_for, thresholds_of, thresholds_param, Emitter};
use super::motion_plot::{curves_image, draw_discs, draw_plan, Proj};
use super::motion_render::{beat_color, border, tile_label, time_lines, Fit, Grid};
use super::motion_support::{compile_cached, header, perf_at, revision_id, tidy, TimeCtx};
use super::{def, opt, with_call_art, CommandSpec, Params, Ty};
use crate::image::blit;
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use thrum_gen_core::{OntogenError, Result, Severity, TextureImage};
use thrum_gen_motion::Performance;
use thrum_gen_observe::constants::STEP_S;
use thrum_gen_observe::{
    contact_discs, contacts, deep_attribution, delta, derivatives, detect_events, diagnose, diagnose_with_deform, evidence_plan, find_finding, trail_overlay,
    trajectory, with_deep, AblationCache, CaptureOptions, DeformationOptions, Delta, DiagnosisReport, MotionFinding, SampleSet, Thresholds, TrailFrame,
    TrailOverlayOptions, Watch,
};
use thrum_gen_perform::{compile, sample, CompileOptions};

fn head(l: &Loaded, p: &Params) -> Map<String, Value> {
    header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), false)
}

fn sev_rank(s: Severity) -> u8 {
    match s {
        Severity::Info => 0,
        Severity::Warning => 1,
        _ => 2,
    }
}

fn want_deform(p: &Params) -> bool {
    !matches!(p.json("deform"), None | Some(Value::Bool(false)) | Some(Value::Null))
}

/// The grid step of a call: `rate` Hz (24..240), default the observatory's step.
pub(super) fn step_of(p: &Params, th: &Thresholds) -> Result<f32> {
    match p.f32("rate") {
        Some(r) if (24.0..=240.0).contains(&r) => Ok(1.0 / r),
        Some(r) => Err(OntogenError::new("command.invalid_param", format!("rate {r} Hz is outside 24..240")).subject("rate")),
        None => Ok(th.get(STEP_S)),
    }
}

/// Diagnose the loaded performance, applying `validators`, `min_severity`, `deform` and `attribute`.
pub(super) fn diagnosis(s: &mut Session, l: &Loaded, p: &Params, th: &Thresholds) -> Result<(Arc<SampleSet>, DiagnosisReport)> {
    let step = step_of(p, th)?;
    let set = sample_for(s, &l.compiled.key, &l.sel.perf, &l.compiled.compiled, 0.0, l.compiled.compiled.duration(), step)?;
    let mut report = if want_deform(p) {
        let (_, deformer) = deform_cmds_deformer(s, p, l)?;
        let g = super::deform_cmds::lock(&deformer)?;
        diagnose_with_deform(&set, th, &g, &DeformationOptions::default())?
    } else {
        diagnose(&set, th)?
    };
    if let Some(v) = p.list("validators").filter(|v| !v.is_empty()) {
        report.findings.retain(|f| v.iter().any(|w| f.validator == *w || w.strip_suffix(".*").is_some_and(|fam| f.validator.starts_with(&format!("{fam}.")))));
    }
    if let Some(m) = p.str("min_severity") {
        let min = match m {
            "error" => 2,
            "warning" => 1,
            _ => 0,
        };
        report.findings.retain(|f| sev_rank(f.severity) >= min);
    }
    if p.str("attribute") == Some("deep") {
        let mut cache = AblationCache::default();
        let recompile =
            |perf: &Performance| compile(perf, &super::motion_support::subject(&l.prep), &CompileOptions { select: l.compiled.select.clone(), start: None });
        for f in report.findings.iter_mut().filter(|f| f.severity != Severity::Info).take(12) {
            if let Ok(deep) = deep_attribution(&set, f, th, &recompile, Some(&mut cache)) {
                *f = with_deep(f.clone(), &deep);
            }
        }
    }
    Ok((set, report))
}

/// The diagnosis of another revision or branch of the same document, compiled on the same body.
pub(super) fn diagnosis_of_selector(s: &mut Session, l: &Loaded, sel: &str, p: &Params, th: &Thresholds) -> Result<DiagnosisReport> {
    let id = revision_id(&l.sel.doc, sel)?;
    let perf = perf_at(&l.sel.doc, &l.sel.branch, &id)?;
    let c = compile_cached(s, &l.prep, &perf, &l.compiled.select)?;
    let set = sample_for(s, &c.key, &perf, &c.compiled, 0.0, c.compiled.duration(), step_of(p, th)?)?;
    diagnose(&set, th)
}

pub(super) fn delta_json(d: &Delta) -> Value {
    json!({ "fixed": d.fixed, "introduced": d.introduced, "unchanged": d.unchanged, "introduced_findings": d.introduced_findings,
        "counts_before": d.counts_before, "counts_after": d.counts_after })
}

fn sev_name(s: Severity) -> &'static str {
    match s {
        Severity::Info => "info",
        Severity::Warning => "warning",
        _ => "error",
    }
}

/// The report as the result of `motion.diagnose` (without the header): the summary first (what needs
/// attention and the five that matter), then findings grouped one per control and validator with
/// counts, each group listing its worst finding. `full` lists every finding.
pub(super) fn report_json(report: &DiagnosisReport, limit: usize, summary_only: bool, full: bool) -> Map<String, Value> {
    let mut by_validator: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_severity: BTreeMap<String, usize> = BTreeMap::new();
    for f in &report.findings {
        *by_validator.entry(f.validator.clone()).or_default() += 1;
        *by_severity.entry(sev_name(f.severity).to_string()).or_default() += 1;
    }
    // One group per (validator, control): its findings across beats.
    let mut groups: BTreeMap<(String, String), Vec<&MotionFinding>> = BTreeMap::new();
    for f in &report.findings {
        let control = f.subject.first().map_or("", |x| x.split('/').next().unwrap_or(x)).to_string();
        groups.entry((f.validator.clone(), control)).or_default().push(f);
    }
    let mut rows: Vec<(u8, usize, Value, &MotionFinding)> = groups
        .iter()
        .map(|((validator, control), fs)| {
            let worst = fs.iter().copied().max_by_key(|f| sev_rank(f.severity)).unwrap_or(fs[0]);
            let (from, to) = fs.iter().fold((f32::INFINITY, 0.0f32), |(a, b), f| (a.min(f.interval.from_s), b.max(f.interval.to_s)));
            let beats: Vec<&String> = fs.iter().flat_map(|f| f.interval.beats.iter()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
            let row = json!({ "validator": validator, "control": control, "count": fs.len(), "severity": sev_name(worst.severity),
                "from_s": from, "to_s": to, "beats": beats, "worst": { "id": worst.id, "summary": worst.summary }, "ids": fs.iter().map(|f| &f.id).collect::<Vec<_>>(),
                "responsible": worst.responsible });
            (sev_rank(worst.severity), fs.len(), row, worst)
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let total_groups = rows.len();
    let (grouped, truncated) = cut(rows, limit);
    let mut o = Map::new();
    o.insert("summary".into(), json!(report.summary));
    o.insert("schema".into(), json!(report.schema));
    o.insert("rate".into(), json!(report.rate));
    o.insert("samples".into(), json!(report.samples));
    o.insert("counts".into(), json!({ "by_validator": by_validator, "by_severity": by_severity, "total": report.findings.len(), "groups": total_groups }));
    if summary_only {
        o.insert("groups".into(), json!([]));
        o.insert("findings".into(), json!([]));
    } else if full {
        o.insert("groups".into(), json!(grouped.iter().map(|g| g.2.clone()).collect::<Vec<_>>()));
        o.insert("findings".into(), json!(report.findings));
    } else {
        o.insert("groups".into(), json!(grouped.iter().map(|g| g.2.clone()).collect::<Vec<_>>()));
        o.insert("findings".into(), json!(grouped.iter().map(|g| g.3).collect::<Vec<_>>()));
    }
    o.insert("truncated".into(), json!(truncated));
    o.insert("total".into(), json!(report.findings.len()));
    o.insert("passed".into(), json!(report.summary.error == 0));
    o
}

fn motion_diagnose(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let th = thresholds_of(p)?;
        let (_, report) = diagnosis(s, &l, p, &th)?;
        let mut result = head(&l, p);
        result.insert("creature_geometry".into(), json!(report.creature_geometry));
        result.extend(report_json(&report, limit_of(p, 20), p.str("detail") == Some("summary"), p.str("detail") == Some("full")));
        result.insert("thresholds".into(), json!(report.thresholds));
        result.insert("overridden".into(), overrides_json(&th));
        if let Some(against) = p.str("against") {
            let before = diagnosis_of_selector(s, &l, against, p, &th)?;
            result.insert("delta".into(), delta_json(&delta(&before, &report)));
            result.insert("against".into(), json!(against));
        }
        if let Some(path) = p.str("out").or(p.str("data_out")) {
            super::motion_support::write_text(path, &serde_json::to_string_pretty(&report)?)?;
            result.insert("files".into(), json!([{ "path": path, "kind": "json" }]));
        }
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ capture

fn parse_overlay_name(n: &str) -> Result<&'static str> {
    Ok(match n {
        "contact" => "contact",
        "trail" => "trail",
        "heat" => "heat",
        "com" => "com",
        "loop" => "loop",
        other => {
            return Err(OntogenError::new("observe.overlay", format!("`{other}` is not a capture overlay"))
                .subject("overlay")
                .hint("contact, trail, heat, com, loop"))
        }
    })
}

fn motion_capture(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        need_output(p)?;
        let want = wants_images(p);
        if want {
            s.renderer()?;
        }
        let l = load(s, p, want)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let th = thresholds_of(p)?;
        let (set, report) = diagnosis(s, &l, p, &th)?;
        let opts = CaptureOptions {
            margin: p.f32("margin"),
            times: match p.json("times") {
                Some(v) => Some(ctx.time_set(v, 0.0, ctx.duration())?),
                None => None,
            },
        };
        let (plan, label, finding): (thrum_gen_observe::EvidencePlan, String, Option<MotionFinding>) = if let Some(id) = p.str("finding") {
            let f = find_finding(&report, id)?.clone();
            (evidence_plan(&set, &f, &opts)?, id.to_string(), Some(f))
        } else {
            // An event or an interval: a plan of our own over the watched landmarks.
            let (watch, interval, label) = if let Some(ev) = p.str("event") {
                let w = Watch { landmarks: vec!["body".into(), "@default".into()], controls: vec![], region: None };
                let series = derivatives(&set, &w, &TrailFrame::World {})?;
                let events = detect_events(&set, &series, &th);
                let e = events.iter().find(|e| e.id == ev).ok_or_else(|| {
                    OntogenError::new("observe.finding_stale", format!("no event `{ev}` on this revision"))
                        .subject(ev)
                        .hint("run `motion.derivatives` on this revision")
                })?;
                (Watch { landmarks: vec![e.subject.clone()], controls: vec![], region: None }, [e.interval[0], e.interval[1]], ev.to_string())
            } else {
                let iv = p.numbers("interval").filter(|v| v.len() == 2).ok_or_else(|| {
                    OntogenError::new("command.missing_param", "give `finding`, `event` or `interval`").subjects(["finding", "event", "interval"])
                })?;
                let landmarks = p.list("landmarks").unwrap_or_else(|| vec!["@default".into()]);
                (Watch { landmarks, controls: p.list("controls").unwrap_or_default(), region: None }, [iv[0], iv[1]], format!("{:.2}..{:.2}s", iv[0], iv[1]))
            };
            let margin = p.f32("margin").unwrap_or_else(|| 0.25f32.max(0.2 * (interval[1] - interval[0])));
            let padded = [(interval[0] - margin).max(0.0), (interval[1] + margin).min(ctx.duration())];
            let names = thrum_gen_observe::resolve_landmarks(&l.prep.articulation, &watch.landmarks)?;
            let mut lo = [f32::INFINITY; 3];
            let mut hi = [f32::NEG_INFINITY; 3];
            for n in &names {
                for q in set.landmark_path(thrum_gen_observe::Which::All, n, &TrailFrame::World {})? {
                    for a in 0..3 {
                        lo[a] = lo[a].min(q[a]);
                        hi[a] = hi[a].max(q[a]);
                    }
                }
            }
            let m = 0.6 * set.reference_length();
            let times = opts.times.clone().unwrap_or_else(|| (0..8).map(|i| padded[0] + (padded[1] - padded[0]) * i as f32 / 7.0).collect());
            let plan = thrum_gen_observe::EvidencePlan {
                finding: label.clone(),
                validator: "interval".into(),
                interval,
                padded,
                watch: Watch { landmarks: names, ..watch },
                times,
                family: "other".into(),
                overlays: vec!["trail".into()],
                strip: vec!["speed".into()],
                fit_box: [[lo[0] - m, lo[1] - m, lo[2] - m], [hi[0] + m, hi[1] + m, hi[2] + m]],
                slice: None,
                evidence: Vec::new(),
                covered_by: None,
            };
            (plan, label, None)
        };
        let overlay = match p.str("overlay") {
            Some(o) => vec![parse_overlay_name(o)?.to_string()],
            None => plan.overlays.clone(),
        };
        let mut result = head(&l, p);
        result.insert("finding".into(), json!(finding.as_ref().map(|f| &f.id)));
        result.insert("label".into(), json!(label));
        result.insert("interval".into(), json!(plan.interval));
        result.insert("padded".into(), json!(plan.padded));
        result.insert("watch".into(), json!(plan.watch));
        result.insert("times".into(), nums(&plan.times));
        result.insert("slice".into(), json!(plan.slice));
        result.insert("evidence".into(), json!(plan.evidence));
        result.insert("covered_by".into(), json!(plan.covered_by));
        result.insert("overlays".into(), json!(overlay));
        result.insert("title".into(), json!(format!("capture {label}: {} {:.2}..{:.2}s", plan.validator, plan.interval[0], plan.interval[1])));
        let mut em = Emitter::new(p);
        if want {
            let size = p.ranged("size", 64, 2048)?.unwrap_or(320) as u32;
            let views = views_of(p, &l.sel.perf, "shot,side,top", "three-quarter,side,top")?;
            let over = parse_overlays(&[])?;
            let look = look_of(p, parse_pass("beauty")?, &over)?;
            let mut stage = Stage::new(s, p, &l, &ctx, Fit::Performance, (0.0, ctx.duration()), &plan.times, true)?;
            stage.framing.fixed = (plan.fit_box[0], plan.fit_box[1]);
            let creport = if overlay.iter().any(|o| o == "contact") { Some(contacts(&set, None, &th)?) } else { None };
            let mut trails = Vec::new();
            if overlay.iter().any(|o| o == "trail" || o == "loop") {
                let sub = sample_cached(s, &l, plan.padded[0], plan.padded[1], set.step)?;
                for n in &plan.watch.landmarks {
                    if let Ok(t) = trajectory(&sub, n, &TrailFrame::World {}, &th) {
                        trails.push((trail_overlay(&sub, &t, &TrailOverlayOptions::default())?, n.clone()));
                    }
                }
            }
            let mut tiles: Vec<Option<TextureImage>> = Vec::new();
            for view in &views {
                for &t in &plan.times {
                    let frame = sample(&l.compiled.compiled, t);
                    let mut img = stage.tile(s, p, None, t, &frame, view, &look, &over, size, false)?;
                    let shot = stage.shot(view, &frame, size);
                    let pr = Proj::new(&img, &shot.camera, shot.bounds);
                    for (tp, _) in &trails {
                        let _ = draw_plan(&mut img, &pr, tp, &|q| q, None);
                    }
                    if let Some(r) = &creport {
                        draw_discs(&mut img, &pr, &contact_discs(&set, r, t)?);
                    }
                    if overlay.iter().any(|o| o == "com") {
                        let com = set.landmark_path(thrum_gen_observe::Which::All, "com", &TrailFrame::World {})?;
                        if let Some(c) = com.get(set.nearest(t)) {
                            super::motion_plot::draw_world_ring(&mut img, &pr, *c, [0.0, 1.0, 0.0], 0.03, [250, 230, 80]);
                            super::motion_plot::draw_world_ring(&mut img, &pr, [c[0], 0.0, c[2]], [0.0, 1.0, 0.0], 0.03, [250, 230, 80]);
                        }
                    }
                    let info = ctx.info(t);
                    tile_label(&mut img, &time_lines(&info), (size / 220).clamp(1, 3));
                    let b = l.sel.perf.timing.beats.iter().position(|b| Some(b.id.as_str()) == info["beat"].as_str()).unwrap_or(0);
                    border(&mut img, beat_color(b), 2);
                    tiles.push(Some(img));
                }
            }
            let grid = Grid {
                tile: size,
                columns: plan.times.len() as u32,
                rows: views.len() as u32,
                row_heads: views.iter().map(|v| v.name.clone()).collect(),
                col_heads: Vec::new(),
                title: vec![result["title"].as_str().unwrap_or("").to_string(), format!("overlays: {}", overlay.join(", "))],
                legend: Vec::new(),
            };
            let mut sheet = grid.compose(&tiles);
            // The numeric strip: speed of the first watched landmark over the padded interval.
            let sub = sample_cached(s, &l, plan.padded[0], plan.padded[1], set.step)?;
            let w = Watch { landmarks: plan.watch.landmarks.iter().take(2).cloned().collect(), controls: vec![], region: None };
            if let Ok(series) = derivatives(&sub, &w, &TrailFrame::World {}) {
                let events = detect_events(&sub, &series, &th);
                let panels: Vec<_> =
                    series.iter().map(|sr| thrum_gen_observe::plot_panel(&sub, &[(sr, thrum_gen_observe::Quantity::Speed)], None, &events)).collect();
                let titles: Vec<String> = series.iter().map(|sr| format!("{} speed [L/s]", sr.subject)).collect();
                if !panels.is_empty() {
                    let strip = curves_image(&panels, None, &titles);
                    let (w2, h2) = (sheet.width.max(strip.width), sheet.height + strip.height);
                    let mut all = super::motion_plot::canvas(w2, h2);
                    blit(&mut all, &sheet, 0, 0);
                    blit(&mut all, &strip, 0, sheet.height);
                    sheet = all;
                }
            }
            let path = em.path(p.str("out"), "motion-capture.png");
            let id = em.write(
                &sheet,
                &path,
                "motion.capture",
                &json!({ "label": label, "times": plan.times, "overlays": overlay }),
                &l.compiled.key,
                "beauty",
                &overlay,
                &plan.times,
                json!({ "fit_box": plan.fit_box }),
                json!({ "interval": plan.interval }),
            )?;
            result.insert("image".into(), json!(id));
        }
        em.finish(&mut result)?;
        let _ = (num as fn(f32) -> Value, compile_cached as fn(_, _, _, _) -> _);
        Ok(tidy(Value::Object(result)))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut d = analysis_base();
    d.push(thresholds_param());
    d.extend(super::motion_obs::detail_params());
    d.extend([
        def("rate", Ty::F64, "60", "Sampling rate in Hz, 24..240; declared change instants are always added."),
        opt("validators", Ty::List, "Validator ids or `family.*` patterns; default all except `deform.*`."),
        def("min_severity", Ty::Enum(&["info", "warning", "error"]), "info", "Lowest severity listed."),
        opt("against", Ty::Str, "A revision selector: adds `delta` (fixed, introduced, unchanged) against it."),
        def("attribute", Ty::Enum(&["recorded", "deep"]), "recorded", "`deep` also re-evaluates with candidate elements removed."),
        opt("deform", Ty::Json, "`true` measures the deform validators against the recommended spec; a path against that deform document. Costly."),
        opt("out", Ty::Path, "Write the whole report (every finding) as JSON."),
        super::motion_obs::data_out_param(),
    ]);
    let mut c = call_params("320");
    c.extend([
        thresholds_param(),
        opt("finding", Ty::Str, "A finding id (`fnd-...`) of this revision."),
        opt("event", Ty::Str, "An event id (`ev-...`) of `motion.derivatives`."),
        opt("interval", Ty::List, "`[from_s, to_s]`; with `landmarks`."),
        opt("landmarks", Ty::List, "Watched landmarks for an `interval`."),
        opt("controls", Ty::List, "Watched controls for an `interval`."),
        opt("margin", Ty::F64, "Seconds added each side; default max(0.25, 0.2 * interval)."),
        opt("times", Ty::Json, "A time set; default 8 uniform plus the evidence times."),
        opt("overlay", Ty::Str, "Override: contact, trail, heat, com, loop."),
        opt("views", Ty::List, "Default `shot` or `three-quarter`, `side`, `top`."),
        def("rate", Ty::F64, "60", "Sampling rate in Hz."),
    ]);
    c.retain(|x| x.name != "overlays");
    vec![
        CommandSpec::new(
            "motion.diagnose",
            "The mechanical validators over the sampled performance: each finding names its subject, interval, evidence, beats and responsible authoring elements, with independent suggested ops.",
            d,
            "`{...header}`, `summary`, `counts`, `findings`, `passed`, `delta`, `thresholds`, `truncated`.",
            motion_diagnose,
        ),
        CommandSpec::new(
            "motion.capture",
            "Focused evidence for one finding, event or interval: a sheet fitted to the subject with the overlay of the validator's family and a strip of the numbers.",
            c,
            "`{...header}`, `finding`, `interval`, `padded`, `watch`, `times`, `slice`, `evidence`, `covered_by`, `title`, `images`.",
            motion_capture,
        )
        .gpu(),
    ]
}
