//! Measurement commands that read a sampled performance: `motion.trails`, `motion.timeline`,
//! `motion.curves`, `motion.derivatives`, `motion.rhythm`, `motion.pose_diff`
//! (docs/motion-api.md section 6). Contacts, plans, silhouettes and deformation are in
//! `motion_contact_cmds`.

use super::motion_frame_cmds::{call_params, load, look_of, need_output, parse_overlays, parse_pass, views_of, wants_images, Loaded, Stage};
use super::motion_obs::{
    analysis_base, cut, data_out, data_out_param, detail_params, frame_json, limit_of, num, nums, overrides_json, parse_frame, sample_cached, span_params,
    summary_only, thresholds_of, thresholds_param, watch_of, watch_params, whole_set, Emitter,
};
use super::motion_plot::{canvas, curves_image, draw_inset, draw_plan, timeline_image, Proj, LANDMARK_COLORS};
use super::motion_render::{matrix_of, transform_point, Fit, Grid, LegendItem};
use super::motion_support::{header, tidy, TimeCtx};
use super::{def, opt, with_call_art, CommandSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use thrum_gen_core::{OntogenError, Result, TextureImage};
use thrum_gen_observe::constants::STEP_S;
use thrum_gen_observe::{
    derivatives, detect_events, pose_diff, resolve_landmarks, rhythm, timeline, trail_overlay, trajectory, DerivativeSeries, PartSpec, Quantity, RhythmOptions,
    SampleSet, TimelineOptions, TrailColor, TrailFrame, TrailOverlayOptions, Trajectory, Which,
};
use thrum_gen_perform::sample;

fn head(l: &Loaded, p: &Params, intent: bool) -> Map<String, Value> {
    header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), intent)
}

// ------------------------------------------------------------------ trails

fn trail_json(t: &Trajectory, table: bool) -> Value {
    let curv: Vec<f32> = t.curvature.iter().flatten().copied().collect();
    let mut o = json!({
        "landmark": t.landmark, "samples": t.t.len(), "length_m": num(t.length_m), "length_L": num(t.length_l),
        "peak": t.peak, "moves": t.moves, "cusps": t.cusps, "notes": t.notes,
        "curvature": { "max": num(curv.iter().copied().fold(0.0, f32::max)), "mean": num(curv.iter().sum::<f32>() / curv.len().max(1) as f32), "unit": "1/L" },
    });
    if table {
        o["table"] = json!({ "t": nums(&t.t), "p": t.p, "speed": nums(&t.speed), "curvature": t.curvature });
    }
    o
}

fn motion_trails(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        need_output(p)?;
        let underlay_param = p.str("underlay");
        let want = wants_images(p);
        let gpu = want && underlay_param != Some("none");
        if gpu {
            s.renderer()?;
        }
        let l = load(s, p, gpu)?;
        // A terrain scene is drawn as a mesh, which a silhouette pass paints black: beauty then.
        let underlay = underlay_param.unwrap_or(if super::motion_render::scene_needs_mesh(&l.sel.perf.scene) { "beauty" } else { "silhouette" });
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let th = thresholds_of(p)?;
        let (from, to) = ctx.interval(p)?;
        let set = sample_cached(s, &l, from, to, th.get(STEP_S))?;
        let frame = parse_frame(p.json("frame"))?;
        let watch = watch_of(p, &["@default"])?;
        let names = resolve_landmarks(&l.prep.articulation, &watch.landmarks)?;
        let mut trajs = Vec::new();
        for n in &names {
            trajs.push(trajectory(&set, n, &frame, &th)?);
        }
        let table = p.flag("table");
        let limit = limit_of(p, 40);
        let mut result = head(&l, p, false);
        result.insert("frame".into(), frame_json(&frame));
        result.insert("from".into(), json!(from));
        result.insert("to".into(), json!(to));
        let rows: Vec<Value> = trajs.iter().map(|t| trail_json(t, table)).collect();
        let (rows, truncated) = cut(rows, limit);
        let mut result_trails = rows;
        if let Some(path) = data_out(p, &json!(result_trails))? {
            result.insert("data_out".into(), json!(path));
            for r in &mut result_trails {
                r.as_object_mut().map(|o| o.remove("table"));
            }
        }
        result.insert("trails".into(), json!(result_trails));
        result.insert("truncated".into(), json!(truncated));
        result.insert("thresholds".into(), overrides_json(&th));
        let mut em = Emitter::new(p);
        if want {
            let at = match p.str("at") {
                Some(a) => ctx.at(a)?,
                None => from,
            };
            let views = views_of(p, &l.sel.perf, "side,top", "side,top")?;
            if views.iter().any(|v| v.kind.is_follow()) {
                return Err(OntogenError::new("observe.camera_follow", "trails are drawn in a fixed camera")
                    .subject("views")
                    .hint("use fixed views: side, top, three-quarter"));
            }
            let size = p.ranged("size", 64, 2048)?.unwrap_or(768) as u32;
            // Without `fit` the camera frames the trails: their bounds, with the subject when they are
            // large against it and a margin of context when they are small.
            let fit = Fit::parse(p.str("fit").unwrap_or("interval"))?;
            let mut stage = Stage::new(s, p, &l, &ctx, fit, (from, to), &[at], gpu)?;
            let frame_at = sample(&l.compiled.compiled, at);
            let in_parent = matches!(frame, TrailFrame::Parent { .. });
            if p.str("fit").is_none() && !in_parent {
                let mut lo = [f32::INFINITY; 3];
                let mut hi = [f32::NEG_INFINITY; 3];
                for t in &trajs {
                    let map = frame_map(&set, &frame, t, at, &frame_at);
                    for q in &t.p {
                        let w = map(*q);
                        for a in 0..3 {
                            lo[a] = lo[a].min(w[a]);
                            hi[a] = hi[a].max(w[a]);
                        }
                    }
                }
                if lo[0].is_finite() {
                    let l_ref = l.prep.articulation.reference_length;
                    let diag = |b: ([f32; 3], [f32; 3])| ((0..3).map(|a| (b.1[a] - b.0[a]).powi(2)).sum::<f32>()).sqrt();
                    let tb = (lo, hi);
                    let cb = super::motion_render::frame_world_bounds(&l.prep, &frame_at);
                    let bounds = if diag(tb) < 0.6 * diag(cb) {
                        super::motion_render::expand(tb, 0.5 * l_ref)
                    } else {
                        let u = ([lo[0].min(cb.0[0]), lo[1].min(cb.0[1]), lo[2].min(cb.0[2])], [hi[0].max(cb.1[0]), hi[1].max(cb.1[1]), hi[2].max(cb.1[2])]);
                        super::motion_render::expand(u, 0.1 * l_ref)
                    };
                    stage.framing.fixed = bounds;
                }
            }
            let over = parse_overlays(&[])?;
            let look = look_of(p, parse_pass(if underlay == "beauty" { "beauty" } else { "silhouette" })?, &over)?;
            // Several landmarks are told apart by colour (and named in the legend); one is coloured by speed.
            let by_landmark = match p.str("color") {
                Some("landmark") => true,
                Some(_) => false,
                None => trajs.len() > 1,
            };
            let opts = TrailOverlayOptions {
                color: match p.str("color") {
                    Some("beat") => TrailColor::Beat,
                    Some("flat") => TrailColor::Flat,
                    _ => TrailColor::Speed,
                },
                tick_s: p.f32("tick_s").unwrap_or(1.0 / 24.0),
                speed_ref_l_s: p.f32("speed_ref").unwrap_or(3.0),
                keys: p.bool_or("keys", true),
                labels: true,
            };
            let mut plans: Vec<_> = trajs.iter().map(|t| trail_overlay(&set, t, &opts)).collect::<Result<_>>()?;
            // Beat starts and pose keys are marked once, on the first trail.
            for pl in plans.iter_mut().skip(1) {
                pl.markers.retain(|m| m.kind == "cusp");
            }
            let mut key_legend: Vec<(usize, String)> = Vec::new();
            let mut tiles: Vec<Option<TextureImage>> = Vec::new();
            for view in &views {
                let mut img = if gpu { stage.tile(s, p, None, at, &frame_at, view, &look, &over, size, false)? } else { canvas(size, size) };
                let shot = stage.shot(view, &frame_at, size);
                let pr = Proj::new(&img, &shot.camera, shot.bounds);
                let mut inset: Vec<(Vec<[f32; 3]>, [u8; 3])> = Vec::new();
                for (i, t) in trajs.iter().enumerate() {
                    let color = by_landmark.then(|| LANDMARK_COLORS[i % LANDMARK_COLORS.len()]);
                    if in_parent {
                        inset.push((t.p.clone(), color.unwrap_or(LANDMARK_COLORS[i % LANDMARK_COLORS.len()])));
                        continue;
                    }
                    let map = frame_map(&set, &frame, t, at, &frame_at);
                    let lg = draw_plan(&mut img, &pr, &plans[i], &*map, color);
                    if key_legend.is_empty() {
                        key_legend = lg;
                    }
                }
                if in_parent {
                    draw_inset(&mut img, &inset, &view.name, &format!("in {}", frame_name(&frame)));
                }
                tiles.push(Some(img));
            }
            let mut legend: Vec<LegendItem> = Vec::new();
            if by_landmark || in_parent {
                legend.extend(trajs.iter().enumerate().map(|(i, t)| LegendItem::Swatch(LANDMARK_COLORS[i % LANDMARK_COLORS.len()], t.landmark.clone())));
            } else {
                legend.extend([
                    LegendItem::Swatch([40, 70, 200], "slow".into()),
                    LegendItem::Swatch([250, 220, 50], "mid".into()),
                    LegendItem::Swatch([230, 50, 40], format!("{} L/s", opts.speed_ref_l_s)),
                ]);
            }
            legend.push(LegendItem::Marker("ring = pose key".into()));
            legend.extend(key_legend.iter().map(|(n, id)| LegendItem::Marker(format!("{n} {id}"))));
            let grid = Grid {
                tile: size,
                columns: views.len() as u32,
                rows: 1,
                row_heads: Vec::new(),
                col_heads: views.iter().map(|v| v.name.clone()).collect(),
                title: vec![format!("{} trails {:.2}..{:.2}s frame {}", l.sel.perf.name, from, to, frame_name(&frame))],
                legend,
            };
            let sheet = grid.compose(&tiles);
            let path = em.path(p.str("out"), "motion-trails.png");
            let id = em.write(
                &sheet,
                &path,
                "motion.trails",
                &json!({ "landmarks": names, "frame": frame_json(&frame), "from": from, "to": to, "views": views.iter().map(|v| &v.name).collect::<Vec<_>>(), "underlay": underlay, "color": p.str("color") }),
                &l.compiled.key,
                underlay,
                &["trails".to_string()],
                &[at],
                json!({ "views": views.iter().map(|v| &v.name).collect::<Vec<_>>() }),
                json!({ "trails": names.len() }),
            )?;
            result.insert("evidence".into(), json!(id));
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

fn frame_name(f: &TrailFrame) -> String {
    match f {
        TrailFrame::World {} => "world".into(),
        TrailFrame::Root {} => "root".into(),
        TrailFrame::Parent { control } => format!("parent:{control}"),
    }
}

/// How a trail taken in `frame` is moved into the world for drawing at `at`: a root-frame trail
/// through the root's matrix; a parent-frame trail anchored so its point at `at` sits on the
/// landmark's world position.
pub(super) fn frame_map(
    set: &SampleSet,
    frame: &TrailFrame,
    t: &Trajectory,
    at: f32,
    frame_at: &thrum_gen_perform::Frame,
) -> Box<dyn Fn([f32; 3]) -> [f32; 3]> {
    match frame {
        TrailFrame::World {} => Box::new(|p| p),
        TrailFrame::Root {} => {
            let m = matrix_of(&frame_at.root);
            Box::new(move |p| transform_point(&m, p))
        }
        TrailFrame::Parent { .. } => {
            let i = t.t.partition_point(|&x| x < at).min(t.t.len().saturating_sub(1));
            let here = t.p.get(i).copied().unwrap_or([0.0; 3]);
            let world = set.landmark_path(Which::All, &t.landmark, &TrailFrame::World {}).ok().and_then(|v| v.get(set.nearest(at)).copied()).unwrap_or(here);
            let off = [world[0] - here[0], world[1] - here[1], world[2] - here[2]];
            Box::new(move |p| [p[0] + off[0], p[1] + off[1], p[2] + off[2]])
        }
    }
}

// ------------------------------------------------------------------ timeline

fn motion_timeline(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let opts = TimelineOptions {
            from: (p.has("from") || p.has("beat")).then(|| ctx.interval(p).map(|i| i.0)).transpose()?,
            to: (p.has("to") || p.has("beat")).then(|| ctx.interval(p).map(|i| i.1)).transpose()?,
            fps: p.f32("fps"),
        };
        let mut rep = timeline(&l.sel.perf, &l.compiled.compiled, &opts)?;
        if let Some(rows) = p.list("rows") {
            let prefixes: Vec<&str> = rows
                .iter()
                .filter_map(|r| match r.as_str() {
                    "layers" => Some("layer:"),
                    "constraints" => Some("constraint:"),
                    "dynamics" => Some("dynamic:"),
                    "exceptions" => Some("exception:"),
                    "plan" => Some("plan:"),
                    _ => None,
                })
                .collect();
            rep.rows.retain(|r| prefixes.iter().any(|x| r.row.starts_with(x)) || r.row.starts_with("leap:") && prefixes.contains(&"plan:"));
            if !rows.iter().any(|r| r == "beats") {
                rep.beats.clear();
            }
        }
        let mut result = head(&l, p, true);
        let mut v = serde_json::to_value(&rep)?;
        if summary_only(p) {
            if let Some(rows) = v["rows"].as_array_mut() {
                for r in rows {
                    let n = r["spans"].as_array().map_or(0, Vec::len);
                    let m = r["marks"].as_array().map_or(0, Vec::len);
                    *r = json!({ "row": r["row"], "kind": r["kind"], "spans": n, "marks": m });
                }
            }
        }
        if let Some(o) = v.as_object() {
            result.extend(o.clone());
        }
        let mut em = Emitter::new(p);
        if p.bool_or("images", true) && p.has("out") {
            let width = p.u64("width").map_or((160.0 * rep.duration).clamp(960.0, 3200.0) as u32, |w| w as u32);
            let img = timeline_image(&rep, width);
            let path = em.path(p.str("out"), "motion-timeline.png");
            let id = em.write(
                &img,
                &path,
                "motion.timeline",
                &json!({ "from": opts.from, "to": opts.to, "fps": opts.fps, "rows": p.list("rows") }),
                &l.compiled.key,
                "timeline",
                &[],
                &[],
                Value::Null,
                json!({ "rows": rep.rows.len(), "beats": rep.beats.len() }),
            )?;
            result.insert("evidence".into(), json!(id));
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ derivatives and curves

fn parse_quantity(s: &str) -> Result<Quantity> {
    serde_json::from_value(json!(s)).map_err(|_| {
        OntogenError::new("command.invalid_param", format!("`{s}` is not a quantity"))
            .subject("quantity")
            .hint("speed, value, velocity, acceleration, jerk, displacement")
    })
}

/// The series of one subject, a landmark or else a channel.
fn series_of(set: &SampleSet, subject: &str, frame: &TrailFrame) -> Result<DerivativeSeries> {
    let art = set.compiled().articulation();
    let watch = if resolve_landmarks(art, &[subject.to_string()]).is_ok() {
        thrum_gen_observe::Watch { landmarks: vec![subject.to_string()], controls: vec![], region: None }
    } else {
        thrum_gen_observe::Watch { landmarks: vec![], controls: vec![subject.to_string()], region: None }
    };
    derivatives(set, &watch, frame)?
        .into_iter()
        .next()
        .ok_or_else(|| OntogenError::new("observe.subject", format!("nothing to plot for `{subject}`")).subject(subject))
}

fn motion_derivatives(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let th = thresholds_of(p)?;
        let (from, to) = ctx.interval(p)?;
        let step = p.f32("step").unwrap_or(1.0 / 60.0);
        let set = sample_cached(s, &l, from, to, step)?;
        let frame = parse_frame(p.json("frame"))?;
        let mut watch = watch_of(p, &["@default"])?;
        if !p.has("landmarks") {
            watch.landmarks = vec!["body".into(), "@default".into()];
            watch.landmarks.dedup();
        }
        let series = derivatives(&set, &watch, &frame)?;
        let events = detect_events(&set, &series, &th);
        let mut result = head(&l, p, false);
        result.insert("frame".into(), frame_json(&frame));
        let (ev, truncated) = cut(events.iter().map(|e| serde_json::to_value(e).unwrap_or(Value::Null)).collect(), limit_of(p, 50));
        result.insert("events".into(), json!(ev));
        result.insert("events_total".into(), json!(events.len()));
        result.insert("truncated".into(), json!(truncated));
        let peaks: Map<String, Value> = series
            .iter()
            .map(|s| {
                let mx = |v: &[f32]| v.iter().copied().fold(0.0, f32::max);
                (s.subject.clone(), json!({ "speed": num(mx(&s.velocity)), "acceleration": num(mx(&s.acceleration)), "jerk": num(mx(&s.jerk)), "unit": if s.kind == thrum_gen_observe::SubjectKind::Landmark { "L/s" } else { s.unit.as_str() } }))
            })
            .collect();
        result.insert("peaks".into(), Value::Object(peaks));
        if p.flag("series") {
            let vec = p.flag("vectors");
            let data: Map<String, Value> = series
                .iter()
                .map(|s| {
                    let mut o = json!({ "t": nums(&s.t), "displacement": nums(&s.displacement), "velocity": nums(&s.velocity), "acceleration": nums(&s.acceleration), "jerk": nums(&s.jerk), "unit": s.unit });
                    if vec {
                        o["velocity_vectors"] = json!(s.velocity_vectors);
                    }
                    (s.subject.clone(), o)
                })
                .collect();
            match data_out(p, &Value::Object(data.clone()))? {
                Some(path) => {
                    result.insert("data_out".into(), json!(path));
                }
                None => {
                    result.insert("series".into(), Value::Object(data));
                }
            }
        }
        result.insert("thresholds".into(), overrides_json(&th));
        Ok(tidy(Value::Object(result)))
    })
}

fn motion_curves(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let th = thresholds_of(p)?;
        let (from, to) = ctx.interval(p)?;
        let set = sample_cached(s, &l, from, to, th.get(STEP_S))?;
        let plots = p
            .json("plots")
            .and_then(Value::as_array)
            .ok_or_else(|| OntogenError::new("command.invalid_param", "`plots` must be a list of {subject, quantity, frame}").subject("plots"))?
            .clone();
        let mut all_series = Vec::new();
        let mut spec = Vec::new();
        for pl in &plots {
            let subject = pl["subject"].as_str().ok_or_else(|| OntogenError::new("command.invalid_param", "a plot needs a `subject`").subject("plots"))?;
            let q = parse_quantity(pl["quantity"].as_str().unwrap_or("speed"))?;
            let frame = parse_frame(pl.get("frame"))?;
            all_series.push(series_of(&set, subject, &frame)?);
            spec.push((q, frame));
        }
        let events = detect_events(&set, &all_series, &th);
        let mut panels = Vec::new();
        let mut titles = Vec::new();
        let mut info = Vec::new();
        for (i, sr) in all_series.iter().enumerate() {
            let panel = thrum_gen_observe::plot_panel(&set, &[(sr, spec[i].0)], None, &events);
            let v = &panel.series[0];
            let (lo, hi) = (v.v.iter().copied().fold(f32::INFINITY, f32::min), v.v.iter().copied().fold(f32::NEG_INFINITY, f32::max));
            let per_beat: Vec<Value> = set
                .declarations()
                .beats
                .iter()
                .map(|b| {
                    let vals: Vec<f32> = v.t.iter().zip(&v.v).filter(|(t, _)| **t >= b.from_s && **t <= b.to_s).map(|(_, x)| *x).collect();
                    json!({ "beat": b.id, "min": num(vals.iter().copied().fold(f32::INFINITY, f32::min)), "max": num(vals.iter().copied().fold(f32::NEG_INFINITY, f32::max)) })
                })
                .collect();
            let hash = thrum_gen_core::hash_bytes(format!("{:?}", v.v).as_bytes());
            info.push(json!({ "subject": sr.subject, "quantity": spec[i].0, "frame": frame_json(&spec[i].1), "unit": v.unit, "min": num(lo), "max": num(hi), "per_beat": per_beat, "series_hash": hash.short(10) }));
            titles.push(format!("{} {:?} [{}]", sr.subject, spec[i].0, v.unit).to_lowercase());
            panels.push(panel);
        }
        let mut result = head(&l, p, false);
        result.insert("panels".into(), json!(info));
        let (ev, truncated) = cut(
            events.iter().map(|e| json!({ "id": e.id, "subject": e.subject, "t": e.t, "label": e.label, "validator": e.validator })).collect(),
            limit_of(p, 40),
        );
        result.insert("events".into(), json!(ev));
        result.insert("truncated".into(), json!(truncated));
        let mut em = Emitter::new(p);
        if p.bool_or("images", true) {
            need_output(p)?;
            let at = p.str("at").map(|a| ctx.at(a)).transpose()?;
            let img = curves_image(&panels, at, &titles);
            let path = em.path(p.str("out"), "motion-curves.png");
            let id = em.write(
                &img,
                &path,
                "motion.curves",
                &json!({ "plots": plots, "from": from, "to": to, "at": at }),
                &l.compiled.key,
                "curves",
                &[],
                &at.into_iter().collect::<Vec<_>>(),
                Value::Null,
                json!({ "panels": info.len() }),
            )?;
            result.insert("evidence".into(), json!(id));
        }
        em.finish(&mut result)?;
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ rhythm and pose_diff

fn motion_rhythm(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let th = thresholds_of(p)?;
        let (from, to) = ctx.interval(p)?;
        let set = sample_cached(s, &l, from, to, th.get(STEP_S))?;
        let parts = match p.list("parts") {
            Some(sel) if !sel.is_empty() => {
                let names = resolve_landmarks(&l.prep.articulation, &sel)?;
                Some(names.into_iter().map(|n| PartSpec { part: n.clone(), landmark: n }).collect())
            }
            _ => None,
        };
        let pairs = p
            .json("pairs")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| Some((x.get(0)?.as_str()?.to_string(), x.get(1)?.as_str()?.to_string()))).collect())
            .unwrap_or_default();
        let frame = p.json("frame").map(|f| parse_frame(Some(f))).transpose()?;
        let rep = rhythm(&set, &RhythmOptions { parts, frame, pairs }, &th)?;
        let mut result = head(&l, p, false);
        let mut v = serde_json::to_value(&rep)?;
        if summary_only(p) {
            if let Some(parts) = v["parts"].as_array_mut() {
                for r in parts {
                    let peak = r["per_beat"].as_array().map(|b| b.iter().filter_map(|x| x["peak_speed_L_s"].as_f64()).fold(0.0, f64::max));
                    *r = json!({ "part": r["part"], "holds": r["holds"].as_array().map_or(0, Vec::len), "moves": r["moves"].as_array().map_or(0, Vec::len), "peak_speed_L_s": peak });
                }
            }
        }
        if let Some(o) = v.as_object() {
            result.extend(o.clone());
        }
        result.insert("signals".into(), json!(thrum_gen_observe::rhythm_signals(&rep, set.declarations())));
        result.insert("thresholds".into(), overrides_json(&th));
        Ok(tidy(Value::Object(result)))
    })
}

fn motion_pose_diff(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let th = thresholds_of(p)?;
        let set = whole_set(s, &l, &th)?;
        let at = |text: &str| -> Result<f32> {
            match set.declarations().pose_key(text) {
                Some(k) => Ok(k.t),
                None => ctx.at(text),
            }
        };
        let (a, b) = (at(p.need("a")?)?, at(p.need("b")?)?);
        let top = p.u64("top").unwrap_or(12) as usize;
        let diff = pose_diff(&set, a, b, top)?;
        let mut result = head(&l, p, false);
        if let Some(o) = serde_json::to_value(&diff)?.as_object() {
            result.extend(o.clone());
        }
        Ok(tidy(Value::Object(result)))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut trails = call_params("768");
    trails.extend(span_params());
    trails.extend(watch_params());
    trails.extend(detail_params());
    trails.push(thresholds_param());
    trails.push(data_out_param());
    trails.extend([
        opt("views", Ty::List, "Fixed views (no `follow:`); default `side,top`."),
        opt("fit", Ty::Enum(&["performance", "interval", "instant"]), "Bounds the camera is fitted to. Default: the trails' own bounds (with the subject when they are large against it, a margin of context when small)."),
        opt("color", Ty::Enum(&["speed", "beat", "flat", "landmark"]), "Trail colouring: `speed` (default for one landmark), `beat`, `flat`, or `landmark` (a distinct colour per landmark, named in the legend; default for several). A `parent:<control>` frame draws its trails in an inset panel in that frame."),
        def("speed_ref", Ty::F64, "3.0", "L/s at the top of the speed ramp."),
        def("tick_s", Ty::F64, "0.041667", "Seconds between ticks."),
        def("keys", Ty::Bool, "true", "Ring the pose keys."),
        opt(
            "underlay",
            Ty::Enum(&["silhouette", "beauty", "none"]),
            "The frame at `at` under the trails; `none` needs no GPU. Default silhouette, or beauty on terrain (a silhouette pass paints it black).",
        ),
        opt("at", Ty::Str, "Time of the underlay frame; default `from`."),
        def("table", Ty::Bool, "false", "Per-sample table (t, p, speed, curvature)."),
    ]);
    trails.retain(|x| x.name != "overlays");
    let mut timeline_p = analysis_base();
    timeline_p.extend(span_params());
    timeline_p.extend(detail_params());
    timeline_p.extend([
        opt("rows", Ty::List, "beats, layers, constraints, dynamics, exceptions, plan; default all."),
        opt("fps", Ty::F64, "Dope sheet: marks and spans also in frames, with a frame grid."),
        opt("width", Ty::U64, "Time axis width in pixels; default clamp(160 * duration, 960, 3200)."),
        opt("out", Ty::Path, "PNG to write."),
        def("images", Ty::Bool, "true", "`false` writes no image."),
        opt("out_dir", Ty::Path, "Directory receiving `evidence.json`."),
    ]);
    let analysis = |extra: Vec<super::ParamSpec>| {
        let mut v = analysis_base();
        v.extend(span_params());
        v.push(thresholds_param());
        v.extend(extra);
        v
    };
    let mut deriv = analysis(watch_params());
    deriv.extend(detail_params());
    deriv.push(data_out_param());
    deriv.extend([
        def("vectors", Ty::Bool, "false", "Vectors as well as magnitudes."),
        def("step", Ty::F64, "0.016667", "Grid step in seconds."),
        def("series", Ty::Bool, "false", "Include the per-sample series (use `data_out` for large ones)."),
    ]);
    let curves = analysis(vec![
        super::req("plots", Ty::Json, "`[{\"subject\": \"tail.tip\", \"quantity\": \"speed\", \"frame\": \"world\"}]`; quantity: speed, value, velocity, acceleration, jerk, displacement."),
        opt("at", Ty::Str, "A white vertical line at this time."),
        opt("out", Ty::Path, "PNG, 960 px wide panels of 160 px."),
        opt("out_dir", Ty::Path, "Directory receiving `evidence.json`."),
        def("images", Ty::Bool, "true", "`false` returns the numbers only."),
        opt("limit", Ty::U64, "Most events listed."),
    ]);
    let mut rhy = analysis(detail_params());
    rhy.extend([
        opt("parts", Ty::List, "Groups or landmarks; default eyes, head, trunk, feet, tail, ears."),
        opt("pairs", Ty::Json, "`[[\"tail.tip\", \"body\"]]` driver/follower pairs for lag."),
        opt("frame", Ty::Json, "One frame for the whole report; default each part against its parent."),
    ]);
    let mut pd = analysis_base();
    pd.push(thresholds_param());
    pd.extend([
        super::req("a", Ty::Str, "A time point or a pose key id."),
        super::req("b", Ty::Str, "A time point or a pose key id."),
        def("top", Ty::U64, "12", "Channels and landmarks listed."),
    ]);
    vec![
        CommandSpec::new(
            "motion.trails",
            "Where landmarks go: polylines with spacing ticks coloured by speed or beat, pose keys, cusps and beat starts marked, and the same data as numbers.",
            trails,
            "`{...header}`, `frame`, `from`, `to`, `trails` [{landmark, samples, length_m, length_L, peak, moves, cusps, notes, curvature, table?}], `thresholds`, `images`.",
            motion_trails,
        )
        .gpu(),
        CommandSpec::new(
            "motion.timeline",
            "Everything authored or planned, in time, by id: beats, layers, constraints, dynamics, exceptions and the plan's footfalls, as data and as an image composed on the CPU.",
            timeline_p,
            "`{...header}`, `duration`, `looping`, `fps`, `frame_grid`, `beats`, `rows` [{row, kind, spans, marks, holds}], `images`.",
            motion_timeline,
        ),
        CommandSpec::new(
            "motion.derivatives",
            "Displacement, velocity, acceleration and jerk of landmarks and channels, and the discontinuities among them as events labelled intended or unexplained.",
            deriv,
            "`{...header}`, `frame`, `events`, `peaks`, `series`, `thresholds`.",
            motion_derivatives,
        ),
        CommandSpec::new(
            "motion.curves",
            "Stacked time-series panels for landmarks and channels with beats, keys and events drawn over them.",
            curves,
            "`{...header}`, `panels`, `events`, `images`.",
            motion_curves,
        ),
        CommandSpec::new(
            "motion.rhythm",
            "The measurable signals behind rhythm and overlap: holds and moves per part, onset order, follower lag, anticipation, overshoot and settle, contrast.",
            rhy,
            "`{...header}`, `parts`, `onsets`, `followers`, `anticipation`, `contrast`, `twinning`, `signals`, `thresholds`.",
            motion_rhythm,
        ),
        CommandSpec::new(
            "motion.pose_diff",
            "How one pose differs from another: the channels and landmarks that moved most and the RMS rotation.",
            pd,
            "`{...header}`, `a`, `b`, `channels`, `landmarks`, `rms_deg`.",
            motion_pose_diff,
        ),
    ]
}
