//! `motion.contacts`, `motion.plan`, `motion.silhouette` and `motion.deformation`
//! (docs/motion-api.md sections 6.3 and 6.4).

use super::deform_cmds;
use super::motion_frame_cmds::{call_params, load, look_of, need_output, parse_overlays, parse_pass, views_of, wants_images, Loaded, Stage};
use super::motion_obs::{
    analysis_base, cut, data_out_param, detail_params, limit_of, num, overrides_json, span_params, summary_only, thresholds_of, thresholds_param, whole_set,
    Emitter,
};
use super::motion_plot::{footfall_diagram, footfall_map_image};
use super::motion_render::{beat_color, border, control_state, render_frame, tile_label, time_lines, Fit, Grid, Look};
use super::motion_support::{header, tidy, TimeCtx};
use super::pose_support::DeformDraw;
use super::{def, opt, with_call_art, CommandSpec, Params, Ty};
use crate::session::Session;
use crate::silhouette::{analyse, descriptor_distance, Mask};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result, TextureImage};
use thrum_gen_observe::constants::STEP_S;
use thrum_gen_observe::{contacts, deformation, footfall_map, plan_footfalls, vertex_scalars, ContactReport, DeformationOptions, HeatScalar, Which};
use thrum_gen_perform::sample;
use thrum_gen_render::{HeatRange, RenderPassKind};

fn head(l: &Loaded, p: &Params, intent: bool) -> Map<String, Value> {
    header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), intent)
}

// ------------------------------------------------------------------ contacts

/// The footfall diagram and map images of a contact report, written through `em`.
#[allow(clippy::too_many_arguments)]
fn footfall_images(
    l: &Loaded,
    set: &thrum_gen_observe::SampleSet,
    report: &ContactReport,
    th: &thrum_gen_observe::Thresholds,
    em: &mut Emitter,
    diagram: Option<&str>,
    map: Option<&str>,
    default_dir: bool,
) -> Result<Vec<String>> {
    let c = &l.compiled.compiled;
    let mut ids = Vec::new();
    let planned: Vec<(String, f32, f32)> = plan_footfalls(c).iter().map(|f| (f.footfall.support.clone(), f.footfall.touch_down, f.footfall.lift_off)).collect();
    if diagram.is_some() || default_dir {
        let img = footfall_diagram(report, &planned, c.duration());
        let path = em.path(diagram, "footfall-diagram.png");
        ids.push(em.write(
            &img,
            &path,
            "motion.contacts",
            &json!({ "image": "diagram" }),
            &l.compiled.key,
            "diagram",
            &[],
            &[],
            Value::Null,
            json!({ "supports": report.supports.len() }),
        )?);
    }
    if map.is_some() || default_dir {
        let fm = footfall_map(set, report, th)?;
        let root = set.landmark_path(Which::Grid, "root", &thrum_gen_observe::TrailFrame::World {})?;
        let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        let pts = root.iter().copied().chain(fm.discs.iter().map(|d| d.center)).chain(fm.discs.iter().filter_map(|d| d.planned));
        for q in pts {
            lo = [lo[0].min(q[0]), lo[1].min(q[2])];
            hi = [hi[0].max(q[0]), hi[1].max(q[2])];
        }
        let m = 1.0 * set.reference_length();
        let foot = if lo[0].is_finite() { [lo[0] - m, lo[1] - m, hi[0] + m, hi[1] + m] } else { [-1.0, -1.0, 1.0, 1.0] };
        let img = footfall_map_image(&fm, &l.sel.perf.scene, foot, &root, 1000);
        let path = em.path(map, "footfall-map.png");
        ids.push(em.write(
            &img,
            &path,
            "motion.contacts",
            &json!({ "image": "map" }),
            &l.compiled.key,
            "map",
            &[],
            &[],
            Value::Null,
            json!({ "footfalls": fm.discs.len(), "off_plan": fm.discs.iter().filter(|d| d.off_plan).count() }),
        )?);
    }
    Ok(ids)
}

fn motion_contacts(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let th = thresholds_of(p)?;
        let set = whole_set(s, &l, &th)?;
        let effectors = p.list("effectors").filter(|v| !v.iter().any(|x| x == "@supports") && !v.is_empty());
        let report = contacts(&set, effectors.as_deref(), &th)?;
        let mut v = serde_json::to_value(&report)?;
        let full = p.str("detail") == Some("full");
        let series = p.flag("series");
        if let Some(sup) = v["supports"].as_array_mut() {
            for e in sup.iter_mut() {
                if !series {
                    e.as_object_mut().map(|o| o.remove("series"));
                }
                if !full {
                    if let Some(sp) = e["spans"].as_array_mut() {
                        sp.retain(|x| x["status"] != "holds");
                    }
                }
            }
        }
        let mut result = head(&l, p, false);
        if let Some(o) = v.as_object() {
            result.extend(o.clone());
        }
        let unl: Vec<Value> =
            report.supports.iter().filter(|x| !x.unlabelled.is_empty()).map(|x| json!({ "effector": x.effector, "spans": x.unlabelled })).collect();
        let dis: Vec<Value> = report
            .supports
            .iter()
            .filter(|x| !x.solver_disagreement.is_empty())
            .map(|x| json!({ "effector": x.effector, "t": x.solver_disagreement }))
            .collect();
        result.insert("unlabelled".into(), json!(unl));
        result.insert("solver_disagreement".into(), json!(dis));
        result.insert("thresholds".into(), overrides_json(&th));
        let mut em = Emitter::new(p);
        if p.bool_or("images", true) && (p.has("diagram") || p.has("map") || p.has("out_dir")) {
            let ids = footfall_images(&l, &set, &report, &th, &mut em, p.str("diagram"), p.str("map"), p.has("out_dir"))?;
            result.insert("evidence".into(), json!(ids));
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ plan

fn motion_plan(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let c = &l.compiled.compiled;
        let want = p.str("source");
        if let Some(w) = want {
            if c.plan(w).is_none() {
                let ids: Vec<String> = c.plans().map(|x| x.source.clone()).collect();
                return Err(OntogenError::new("motion.unknown_source", format!("`{w}` is not a travelling source of this performance"))
                    .subject(w)
                    .hint(format!("sources with plans: {}", ids.join(", "))));
            }
        }
        let mut plans = Vec::new();
        for pl in c.plans().filter(|x| want.is_none_or(|w| w == x.source)) {
            let fh = thrum_gen_core::hash_bytes(serde_json::to_string(&pl.footfalls)?.as_bytes());
            let mut o = json!({
                "source": pl.source, "mechanism": pl.mechanism, "mode": pl.mode, "gait": pl.gait, "duration": num(pl.duration),
                "distance_m": num(pl.distance), "end": pl.end, "footfalls": pl.footfalls, "footfall_count": pl.footfalls.len(),
                "footfall_hash": fh.short(12), "issues": pl.issues,
                "root_summary": { "samples": pl.root.len(), "from": pl.root.first().map(|r| r.position), "to": pl.root.last().map(|r| r.position),
                    "peak_speed": num(pl.root.iter().map(|r| r.speed).fold(0.0, f32::max)),
                    "heading_deg": [pl.root.first().map(|r| num(r.heading.to_degrees())), pl.root.last().map(|r| num(r.heading.to_degrees()))] },
            });
            if p.flag("root") {
                o["root"] = json!(pl.root);
            }
            if p.flag("tracks") {
                o["tracks"] = json!(pl.tracks);
            }
            if p.flag("end_state") {
                o["end_state"] = json!(pl.end_state);
            }
            if summary_only(p) {
                o.as_object_mut().map(|m| m.remove("footfalls"));
            }
            plans.push(o);
        }
        let derived: Vec<Value> = l
            .sel
            .perf
            .timing
            .beats
            .iter()
            .filter_map(|b| {
                let d = serde_json::to_value(&b.duration).ok()?;
                (!d.is_number()).then(|| {
                    let secs = c.beats().iter().find(|r| r.id == b.id).map(|r| r.end - r.start);
                    json!({ "beat": b.id, "duration": d, "duration_s": secs })
                })
            })
            .collect();
        let mut result = head(&l, p, false);
        result.insert("plans".into(), json!(plans));
        result.insert("derived_beats".into(), json!(derived));
        result.insert("modes".into(), json!(thrum_gen_locomotion::modes(c.articulation())));
        let mut em = Emitter::new(p);
        if p.bool_or("images", true) && p.has("map") {
            let th = thrum_gen_observe::Thresholds::defaults();
            let set = whole_set(s, &l, &th)?;
            let report = contacts(&set, None, &th)?;
            let ids = footfall_images(&l, &set, &report, &th, &mut em, None, p.str("map"), false)?;
            result.insert("evidence".into(), json!(ids));
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ silhouette

const MEASURES: [&str; 9] = ["coverage", "aspect", "hull_fill", "lobes", "negative_space", "twinning", "leg_gap", "waist_ratio", "mean_prominence"];

fn measure_values(mask: &Mask, twin: Option<f32>, want: &[String]) -> (BTreeMap<String, Value>, Vec<f32>) {
    let mut out = BTreeMap::new();
    let mut desc = Vec::new();
    if let Some(st) = analyse(mask) {
        desc = st.descriptor();
        let all: [(&str, Value); 9] = [
            ("coverage", json!(num(st.coverage))),
            ("aspect", json!(num(st.aspect))),
            ("hull_fill", json!(num(st.hull_fill))),
            ("lobes", json!(st.protrusion_count)),
            ("negative_space", json!(num(1.0 - st.hull_fill))),
            ("twinning", json!(twin.map(num))),
            ("leg_gap", json!(num(st.leg_gap))),
            ("waist_ratio", json!(num(st.waist_ratio))),
            ("mean_prominence", json!(num(st.mean_prominence))),
        ];
        for (k, v) in all {
            if want.is_empty() || want.iter().any(|w| w == k) {
                out.insert(k.to_string(), v);
            }
        }
    }
    (out, desc)
}

fn motion_silhouette(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        need_output(p)?;
        let want_img = wants_images(p);
        // Silhouette measures read the rendered silhouette, so this always draws.
        s.renderer()?;
        let l = load(s, p, true)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let c = &l.compiled.compiled;
        let measures = p.list("measures").unwrap_or_default();
        for m in &measures {
            if !MEASURES.contains(&m.as_str()) {
                return Err(OntogenError::new("command.invalid_param", format!("`{m}` is not a measure"))
                    .subject("measures")
                    .hint(format!("measures: {}", MEASURES.join(", "))));
            }
        }
        let times = ctx.time_set(p.json("times").unwrap_or(&json!("keys")), 0.0, ctx.duration())?;
        if times.len() > 64 {
            return Err(OntogenError::new("observe.times", "at most 64 times").subject("times").hint("pass `times` with fewer instants"));
        }
        let views = views_of(p, &l.sel.perf, "shot,side,top", "three-quarter,side,top")?;
        let size = p.ranged("size", 64, 2048)?.unwrap_or(256) as u32;
        let over = parse_overlays(&[])?;
        let look = look_of(p, parse_pass("silhouette")?, &over)?;
        let stage = Stage::new(s, p, &l, &ctx, Fit::Performance, (0.0, ctx.duration()), &times, true)?;
        let mut tiles: Vec<Option<TextureImage>> = Vec::new();
        let mut rows: Vec<Value> = Vec::new();
        let mut series: BTreeMap<String, Vec<(f32, f32)>> = BTreeMap::new();
        for view in &views {
            let mut prev: Option<Vec<f32>> = None;
            for &t in &times {
                let frame = sample(c, t);
                let mut img = stage.tile(s, p, None, t, &frame, view, &look, &over, size, false)?;
                let mask = Mask::from_silhouette(&img);
                let twin = thrum_gen_observe::twinning(c, &frame.channels);
                let (m, desc) = measure_values(&mask, twin, &measures);
                let change = prev.as_ref().filter(|_| !desc.is_empty()).map(|a| num(descriptor_distance(a, &desc)));
                for (k, v) in &m {
                    if let Some(x) = v.as_f64() {
                        series.entry(k.clone()).or_default().push((t, x as f32));
                    }
                }
                let info = ctx.info(t);
                rows.push(json!({ "t": t, "view": view.name, "beat": info["beat"], "key": info["key"], "measures": m, "change": change }));
                if !desc.is_empty() {
                    prev = Some(desc);
                }
                if p.bool_or("labels", true) {
                    tile_label(&mut img, &time_lines(&info), (size / 220).clamp(1, 3));
                    let b = l.sel.perf.timing.beats.iter().position(|b| Some(b.id.as_str()) == info["beat"].as_str()).unwrap_or(0);
                    border(&mut img, beat_color(b), 2);
                }
                tiles.push(Some(img));
            }
        }
        let summary: Map<String, Value> = series
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| {
                let mn = v.iter().copied().fold((0.0, f32::INFINITY), |a, x| if x.1 < a.1 { x } else { a });
                let mx = v.iter().copied().fold((0.0, f32::NEG_INFINITY), |a, x| if x.1 > a.1 { x } else { a });
                (k.clone(), json!({ "min": num(mn.1), "max": num(mx.1), "at_min": mn.0, "at_max": mx.0 }))
            })
            .collect();
        let touched: Vec<String> = times.iter().filter_map(|t| ctx.info(*t)["beat"].as_str().map(str::to_string)).collect();
        let must_read: Vec<Value> = l
            .sel
            .perf
            .intent
            .must_read
            .iter()
            .filter(|r| touched.contains(&r.beat))
            .map(|r| json!({ "id": r.id, "beat": r.beat, "statement": r.statement }))
            .collect();
        let mut result = head(&l, p, false);
        result.insert("tiles".into(), if summary_only(p) { json!(null) } else { json!(rows) });
        result.insert("summary".into(), Value::Object(summary));
        result.insert("must_read".into(), json!(must_read));
        let mut em = Emitter::new(p);
        if want_img {
            let grid = Grid {
                tile: size,
                columns: times.len() as u32,
                rows: views.len() as u32,
                row_heads: views.iter().map(|v| v.name.clone()).collect(),
                col_heads: times.iter().map(|t| format!("{t:.2}s")).collect(),
                title: vec![format!("{} silhouettes", l.sel.perf.name)],
                legend: Vec::new(),
            };
            let img = grid.compose(&tiles);
            let path = em.path(p.str("out"), "motion-silhouette.png");
            let id = em.write(
                &img,
                &path,
                "motion.silhouette",
                &json!({ "times": times, "views": views.iter().map(|v| &v.name).collect::<Vec<_>>(), "size": size }),
                &l.compiled.key,
                "silhouette",
                &[],
                &times,
                Value::Null,
                json!({ "tiles": rows.len() }),
            )?;
            result.insert("evidence".into(), json!(id));
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ deformation

fn parse_scalar(s: &str) -> Result<(HeatScalar, HeatRange)> {
    match s {
        "area_ratio" => Ok((HeatScalar::AreaRatio, HeatRange { lo: 0.5, mid: 1.0, hi: 1.5 })),
        "edge_stretch" => Ok((HeatScalar::EdgeStretch, HeatRange { lo: 0.5, mid: 1.0, hi: 2.0 })),
        "displacement_from_lbs" => Ok((HeatScalar::DisplacementFromLbs, HeatRange { lo: -0.01, mid: 0.0, hi: 0.05 })),
        other => Err(OntogenError::new("command.invalid_param", format!("`{other}` is not a heat scalar")).subject("scalar")),
    }
}

fn motion_deformation(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let heat_n = p.u64("heat").unwrap_or(3) as usize;
        let draw = wants_images(p) && heat_n > 0;
        if draw {
            s.renderer()?;
        }
        let l = load(s, p, draw)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let th = thresholds_of(p)?;
        let set = whole_set(s, &l, &th)?;
        let (hash, deformer) = deform_cmds_deformer(s, p, &l)?;
        let bands = match p.json("bands") {
            Some(v) => Some(
                serde_json::from_value(v.clone())
                    .map_err(|e| OntogenError::new("command.invalid_param", format!("`bands` is not a MetricOptions: {e}")).subject("bands"))?,
            ),
            None => None,
        };
        let opts = DeformationOptions { step: p.f32("step"), parts: p.list("parts").unwrap_or_default(), bands, heat: Some(heat_n) };
        let report = {
            let g = deform_cmds::lock(&deformer)?;
            deformation(&set, &g, &opts)?
        };
        let mut result = head(&l, p, false);
        let (findings, truncated) = cut(report.findings.iter().map(|f| serde_json::to_value(f).unwrap_or(Value::Null)).collect(), limit_of(p, 30));
        result.insert("findings".into(), json!(findings));
        result.insert("truncated".into(), json!(truncated));
        result.insert("poses".into(), json!(report.poses.len()));
        if p.flag("series") {
            result.insert("series".into(), json!(report.series));
        } else {
            let worst: Vec<Value> = report
                .series
                .iter()
                .filter_map(|sr| {
                    let (i, v) = sr.v.iter().copied().enumerate().max_by(|a, b| (a.1 - 1.0).abs().total_cmp(&(b.1 - 1.0).abs()))?;
                    Some(json!({ "part": sr.part, "metric": sr.metric, "worst": num(v), "t": sr.t.get(i), "band": sr.band }))
                })
                .collect();
            result.insert("series".into(), json!(worst));
        }
        result.insert("heat".into(), json!(report.heat));
        let mut em = Emitter::new(p);
        if draw && !report.heat.is_empty() {
            let (scalar, range) = parse_scalar(p.str("scalar").unwrap_or("area_ratio"))?;
            let size = p.ranged("size", 64, 2048)?.unwrap_or(320) as u32;
            let over = parse_overlays(&[])?;
            let look = Look::new(RenderPassKind::Heat, thrum_gen_render::LightingPreset::default(), false, false, over.render);
            let views = views_of(p, &l.sel.perf, "shot,side", "three-quarter,side")?;
            let times: Vec<f32> = report.heat.iter().map(|h| h.t).collect();
            let stage = Stage::new(s, p, &l, &ctx, Fit::Performance, (0.0, ctx.duration()), &times, true)?;
            let mut tiles: Vec<Option<TextureImage>> = Vec::new();
            for h in &report.heat {
                let scalars = {
                    let g = deform_cmds::lock(&deformer)?;
                    vertex_scalars(&set, &g, h.t, scalar, None)?
                };
                let frame = sample(&l.compiled.compiled, h.t);
                let state = control_state(&l.compiled.compiled, &frame);
                for view in &views {
                    let shot = stage.shot(view, &frame, size);
                    let g = deform_cmds::lock(&deformer)?;
                    let mut dd = DeformDraw::runtime(&g, &hash, &state);
                    dd.scalars = scalars.clone();
                    dd.heat = range;
                    let mut img = render_frame(s, &l.prep, &l.compiled.compiled, stage.scene.as_ref(), &frame, &state, &look, &shot, Some(&dd))?;
                    drop(g);
                    tile_label(&mut img, &[format!("t={:.3}s", h.t), h.finding.chars().take(40).collect()], (size / 220).clamp(1, 3));
                    tiles.push(Some(img));
                }
            }
            let grid = Grid {
                tile: size,
                columns: views.len() as u32,
                rows: report.heat.len() as u32,
                row_heads: report.heat.iter().map(|h| format!("{:.2}s", h.t)).collect(),
                col_heads: views.iter().map(|v| v.name.clone()).collect(),
                title: vec![format!("{} deformation heat: {}", l.sel.perf.name, p.str("scalar").unwrap_or("area_ratio"))],
                legend: Vec::new(),
            };
            let img = grid.compose(&tiles);
            let path = em.path(p.str("out"), "motion-deformation.png");
            let id = em.write(
                &img,
                &path,
                "motion.deformation",
                &json!({ "heat": times, "scalar": p.str("scalar") }),
                &l.compiled.key,
                "heat",
                &[],
                &times,
                Value::Null,
                json!({ "findings": report.findings.len() }),
            )?;
            result.insert("evidence".into(), json!(id));
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

/// The deformer of a call: the `deform` document's, or the recommended spec for this body.
pub(super) fn deform_cmds_deformer(s: &mut Session, p: &Params, l: &Loaded) -> Result<(String, crate::session::SharedDeformer)> {
    if let Some(d) = super::motion_frame_cmds::deforming(s, p, l)? {
        return Ok((d.hash, d.deformer));
    }
    let g = &l.prep.art.geometry;
    let spec = thrum_gen_deform::DeformSpec::recommended(&l.prep.articulation, &g.mesh, &g.rig);
    let hash = thrum_gen_deform::spec_hash(&spec)?;
    let deformer = s.deformer(&l.prep.art, &l.prep.articulation, &spec)?;
    Ok((hash, deformer))
}

pub fn specs() -> Vec<CommandSpec> {
    let base = |gpu: bool| {
        let mut v = if gpu { call_params("256") } else { analysis_base() };
        v.push(thresholds_param());
        v
    };
    let mut contacts_p = base(false);
    contacts_p.extend(span_params());
    contacts_p.extend(detail_params());
    contacts_p.extend([
        opt("effectors", Ty::List, "Effector ids or `@supports`; default every support."),
        def("series", Ty::Bool, "false", "Per-sample clearance, slip, error and state."),
        opt("diagram", Ty::Path, "PNG of the footfall diagram."),
        opt("map", Ty::Path, "PNG of the footfall map (top view over the footprint, terrain shaded)."),
        opt("out_dir", Ty::Path, "Directory receiving both images and `evidence.json`."),
        def("images", Ty::Bool, "true", "`false` writes no image."),
    ]);
    let mut plan_p = base(false);
    plan_p.extend(detail_params());
    plan_p.extend([
        opt("source", Ty::Str, "A source id; default every travelling source."),
        def("root", Ty::Bool, "false", "Include the root samples."),
        def("tracks", Ty::Bool, "false", "Include the generated channel tracks."),
        def("end_state", Ty::Bool, "false", "Include the `StartState` a following source would begin from."),
        opt("map", Ty::Path, "PNG of the footfalls over the terrain."),
        opt("out_dir", Ty::Path, "Directory receiving `evidence.json`."),
        def("images", Ty::Bool, "true", "`false` writes no image."),
    ]);
    let mut sil = base(true);
    sil.extend(detail_params());
    sil.extend([
        opt("times", Ty::Json, "A time set; default `keys`."),
        opt("views", Ty::List, "Default `shot,side,top`."),
        opt("measures", Ty::List, "coverage, aspect, hull_fill, lobes, negative_space, twinning, leg_gap, waist_ratio, mean_prominence; default all."),
    ]);
    let mut def_p = base(true);
    def_p.extend(span_params());
    def_p.extend(detail_params());
    def_p.extend([
        opt("step", Ty::F64, "Seconds between poses; omitted: pose-key times and channel extremes."),
        opt("parts", Ty::List, "Part ids; default all."),
        opt("bands", Ty::Json, "Overrides of the deform `MetricOptions`."),
        def("heat", Ty::U64, "3", "Heat renders at the times of that many worst findings; 0 for none."),
        def("scalar", Ty::Enum(&["area_ratio", "edge_stretch", "displacement_from_lbs"]), "area_ratio", "The heat map's scalar."),
        def("series", Ty::Bool, "false", "The per-pose series of every part and metric."),
    ]);
    def_p.retain(|x| x.name != "overlays");
    let _ = data_out_param;
    let _ = STEP_S;
    vec![
        CommandSpec::new(
            "motion.contacts",
            "Every support's contact record measured from landmark positions and the scene's ground: spans, status, violations, footfalls and unlabelled resting contact; with a footfall diagram and map.",
            contacts_p,
            "`{...header}`, `supports`, `footfalls`, `unlabelled`, `solver_disagreement`, `summary`, `thresholds`, `images`.",
            motion_contacts,
        ),
        CommandSpec::new(
            "motion.plan",
            "What the world-event sources plan: mechanism, mode, gait, root summary, footfalls with times and places, issues, derived beats and the modes the body can do.",
            plan_p,
            "`{...header}`, `plans`, `derived_beats`, `modes`, `images`.",
            motion_plan,
        ),
        CommandSpec::new(
            "motion.silhouette",
            "Silhouette sheets at chosen times with the readability measures of each tile and the beats' must-read targets; never a verdict.",
            sil,
            "`{...header}`, `tiles`, `summary`, `must_read`, `images`.",
            motion_silhouette,
        )
        .gpu(),
        CommandSpec::new(
            "motion.deformation",
            "Per-part surface metrics over the performance's own poses: the series, the findings, and heat maps at the worst moments.",
            def_p,
            "`{...header}`, `series`, `findings`, `heat`, `images`.",
            motion_deformation,
        )
        .gpu(),
    ]
}
