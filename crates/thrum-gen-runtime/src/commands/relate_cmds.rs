//! `relate.sweep`: interrupt a running bridge at several fractions and synthesise from the captured
//! state toward other targets (docs/motion-relationships.md section 7). Per case it writes the
//! spliced performance (the first bridge up to the cut, then the new bridge), a film strip and the
//! boundary measures at the cut, and the same for the legacy alternative (a cross-fade from the cut
//! state to the start of the target's canned bridge) as a negative control.

use super::graph_cmds::{load_graph, measured_summary, resolve_to};
use super::motion_support::{compile_cached, creature_params, parse_select, performance_params, read_doc, select_doc, write_doc, EVAL_VERSION};
use super::pose_support::{analysis_options, prepare, tidy};
use super::{def, opt, req, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_graph::{DestinationOverrides, PerformanceGraph};
use thrum_gen_motion::{PerformanceDocument, Placement, Scene};
use thrum_gen_perform::{observe, sample, snapshot_at, start_state_at, start_state_doc_at, CompiledPerformance, StartState, SupportStartState, SIM_DT};
use thrum_gen_relate::{
    capture, capture_realised, expanded_channels, inertialize, observe_channels, realise_attempt, state_of_realised, synthesize, InertialContext,
    PhysicalState, RelateContext, RootFrame, StateOrigin,
};

/// Sample spacing of a baked performance, seconds.
const BAKE_DT: f32 = 1.0 / 60.0;
/// Seconds of the legacy cross-fade.
const LEGACY_FADE_S: f32 = 0.3;

// ------------------------------------------------------------------ baking

/// One stretch of a spliced performance.
enum Piece {
    /// Seconds `from..to` of a compiled performance, and its document (constraints, dynamics).
    Perf { compiled: Arc<CompiledPerformance>, doc: Value, from: f32, to: f32 },
    /// A cross-fade between two channel sets with no contacts.
    Fade { from: BTreeMap<String, f32>, to: BTreeMap<String, f32>, dur: f32 },
}

impl Piece {
    fn len(&self) -> f32 {
        match self {
            Piece::Perf { from, to, .. } => to - from,
            Piece::Fade { dur, .. } => *dur,
        }
    }
}

/// Seconds a time reference of a document names (fixed beats only).
fn ref_seconds(doc: &Value, r: &Value) -> Option<f32> {
    let mut start = 0.0f32;
    for b in doc["timing"]["beats"].as_array()? {
        let d = b["duration"]["seconds"].as_f64()? as f32;
        if b["id"] == r["beat"] {
            return Some(start + r["at"].as_f64().unwrap_or(0.0) as f32 * d + r["offset_s"].as_f64().unwrap_or(0.0) as f32);
        }
        start += d;
    }
    None
}

fn ref_seconds_splice(r: &Value) -> f32 {
    r["offset_s"].as_f64().unwrap_or(0.0) as f32
}

fn at_ref(t: f32) -> Value {
    json!({ "beat": "splice", "at": 0.0, "offset_s": t })
}

/// Bake pieces into one performance document: dense channel keys, the contacts as plants and the
/// rests and followers of each piece mapped into the spliced time.
fn bake(pieces: &[Piece], id: &str, brief: &str, template: &Value, neutral: &dyn Fn(&str) -> f32) -> Result<(Value, f32)> {
    let total: f32 = pieces.iter().map(Piece::len).sum();
    let n = (total / BAKE_DT).ceil() as usize;
    let mut series: BTreeMap<String, Vec<(f32, f32)>> = BTreeMap::new();
    type ContactSample = (f32, Option<(bool, [f32; 3])>);
    let mut contacts: BTreeMap<String, Vec<ContactSample>> = BTreeMap::new();
    let mut offset = 0.0f32;
    let mut starts: Vec<f32> = Vec::new();
    for p in pieces {
        starts.push(offset);
        offset += p.len();
    }
    let channels_of = |t: f32| -> (BTreeMap<String, f32>, Option<StartState>) {
        let mut k = pieces.len() - 1;
        for (i, s) in starts.iter().enumerate() {
            if t + 1e-6 >= *s {
                k = i;
            }
        }
        let local = (t - starts[k]).clamp(0.0, pieces[k].len());
        match &pieces[k] {
            Piece::Perf { compiled, from, .. } => {
                let tt = from + local;
                (snapshot_at(compiled, tt).channels, Some(start_state_at(compiled, tt)))
            }
            Piece::Fade { from, to, dur } => {
                let u = (local / dur.max(1e-3)).clamp(0.0, 1.0);
                let s = u * u * (3.0 - 2.0 * u);
                let names: BTreeSet<&String> = from.keys().chain(to.keys()).collect();
                (
                    names
                        .into_iter()
                        .map(|n| {
                            let a = from.get(n).copied().unwrap_or_else(|| neutral(n));
                            let b = to.get(n).copied().unwrap_or_else(|| neutral(n));
                            (n.clone(), a + (b - a) * s)
                        })
                        .collect(),
                    None,
                )
            }
        }
    };
    for k in 0..=n {
        let t = (k as f32 * BAKE_DT).min(total);
        let (ch, st) = channels_of(t);
        for (name, v) in ch {
            series.entry(name).or_default().push((t, v));
        }
        if let Some(st) = st {
            for s in st.supports {
                let c = match s.state {
                    SupportStartState::Planted { position } => Some((false, position)),
                    SupportStartState::Resting { position } => Some((true, position)),
                    _ => None,
                };
                contacts.entry(s.support).or_default().push((t, c));
            }
        } else {
            for v in contacts.values_mut() {
                v.push((t, None));
            }
        }
    }
    // Tracks: constants as one key, the rest as dense splines.
    let mut tracks = Map::new();
    for (name, pts) in &series {
        let (lo, hi) = pts.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        if hi - lo < 1e-6 {
            if (pts[0].1 - neutral(name)).abs() > 1e-6 {
                tracks.insert(
                    name.clone(),
                    json!({ "keys": [ { "at": at_ref(0.0), "value": pts[0].1, "interp": { "kind": "linear" } } ], "extrapolate": "hold" }),
                );
            }
            continue;
        }
        let keys: Vec<Value> = pts.iter().map(|(t, v)| json!({ "at": at_ref(*t), "value": v, "interp": { "kind": "spline", "tension": 0.0 } })).collect();
        tracks.insert(name.clone(), json!({ "keys": keys, "extrapolate": "hold" }));
    }
    // Contacts: a plant over every stretch a support sits at one point.
    let mut constraints: Vec<Value> = Vec::new();
    for (eff, samples) in &contacts {
        let mut run: Option<(bool, [f32; 3], f32, f32)> = None;
        let flush = |run: &mut Option<(bool, [f32; 3], f32, f32)>, constraints: &mut Vec<Value>| {
            if let Some((resting, pos, a, b)) = run.take() {
                if b - a > 0.02 {
                    constraints.push(json!({ "id": format!("plant-{}", constraints.len()),
                        "spec": { "kind": "plant", "effector": eff, "at": { "kind": "point", "point": pos }, "resting": resting },
                        "span": { "from": at_ref(a), "to": at_ref(b) }, "blend_in": 0.0, "blend_out": 0.0, "weight": 1.0, "priority": 10, "tolerance": 0.01 }));
                }
            }
        };
        for (t, c) in samples {
            match (c, run.as_mut()) {
                (Some((r, p)), Some(cur)) if cur.0 == *r && (0..3).all(|i| (cur.1[i] - p[i]).abs() < 0.003) => cur.3 = *t,
                (Some((r, p)), _) => {
                    flush(&mut run, &mut constraints);
                    run = Some((*r, *p, *t, *t));
                }
                (None, _) => flush(&mut run, &mut constraints),
            }
        }
        flush(&mut run, &mut constraints);
    }
    // Rests and followers of each piece.
    let mut dynamics: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (p, s0) in pieces.iter().zip(&starts) {
        let Piece::Perf { doc, from, to, .. } = p else { continue };
        let map = |r: &Value| -> Option<f32> { Some((ref_seconds(doc, r)? - from).clamp(0.0, to - from) + s0) };
        for c in doc["constraints"].as_array().into_iter().flatten() {
            if c["spec"]["kind"] != "rest" {
                continue;
            }
            let (Some(a), Some(b)) = (ref_seconds(doc, &c["span"]["from"]), ref_seconds(doc, &c["span"]["to"])) else { continue };
            if b <= *from || a >= *to {
                continue;
            }
            let (a, b) = (map(&c["span"]["from"]).unwrap_or(*s0), map(&c["span"]["to"]).unwrap_or(*s0));
            let mut c = c.clone();
            c["id"] = json!(format!("{}-{}", c["id"].as_str().unwrap_or("rest"), constraints.len()));
            if b - a < 0.02 {
                continue;
            }
            // A rest that carries across the cut is one constraint, not a fade out and a fade in.
            let on = c["spec"]["on"].clone();
            if let Some(prev) = constraints.iter_mut().rev().find(|x| x["spec"]["kind"] == "rest" && x["spec"]["on"] == on) {
                let pb = ref_seconds_splice(&prev["span"]["to"]);
                if (a - pb).abs() < 0.02 {
                    prev["span"]["to"] = at_ref(b);
                    prev["blend_out"] = c["blend_out"].clone();
                    continue;
                }
            }
            for k in ["blend_in", "blend_out"] {
                let v = c[k].as_f64().unwrap_or(0.0) as f32;
                c[k] = json!(v.min(0.45 * (b - a)));
            }
            c["span"] = json!({ "from": at_ref(a), "to": at_ref(b) });
            constraints.push(c);
        }
        for d in doc["dynamics"].as_array().into_iter().flatten() {
            let mut d = d.clone();
            if !d["span"].is_null() {
                let (Some(a), Some(b)) = (map(&d["span"]["from"]), map(&d["span"]["to"])) else { continue };
                d["span"] = json!({ "from": at_ref(a), "to": at_ref(b) });
                d["id"] = json!(format!("{}-{}", d["id"].as_str().unwrap_or("dyn"), dynamics.len()));
            } else if !seen.insert(d["id"].as_str().unwrap_or("").to_string()) {
                continue;
            }
            dynamics.push(d);
        }
    }
    let mut doc = template.clone();
    doc["id"] = json!(id);
    doc["name"] = json!(id);
    doc["intent"]["brief"] = json!(brief);
    doc["timing"] = json!({ "beats": [ { "id": "splice", "label": "splice", "duration": { "kind": "fixed", "seconds": total }, "purpose": "the spliced transition" } ],
                            "looping": false, "fps": 24.0 });
    doc["layers"] = json!([ { "id": "baked", "label": "baked channels", "mode": "base", "level": "primary", "mask": [], "sources": [
        { "kind": "keys", "id": "baked", "tracks": Value::Object(tracks) } ] } ]);
    doc["constraints"] = Value::Array(constraints);
    doc["dynamics"] = Value::Array(dynamics);
    Ok((doc, total))
}

// ------------------------------------------------------------------ measures

/// Landmark positions, bone rotations and contact states at `t`, from a compiled performance.
struct Pose {
    landmarks: BTreeMap<String, [f32; 3]>,
    bones: Vec<[f32; 4]>,
    contacts: BTreeMap<String, (String, [f32; 3])>,
}

fn pose_at(c: &CompiledPerformance, t: f32) -> Pose {
    let f = sample(c, t);
    let o = observe(c, &f);
    Pose {
        landmarks: o.landmarks.clone(),
        bones: o.bones.iter().map(|b| b.rotation).collect(),
        contacts: o.supports.iter().map(|s| (s.effector.clone(), (format!("{:?}{}", s.state, if s.resting { "+rest" } else { "" }), s.contact))).collect(),
    }
}

fn dist(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn quat_angle_deg(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let d = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]).abs().min(1.0);
    2.0 * d.acos().to_degrees()
}

/// Mean distance of landmarks `a` from landmarks `b`, in reference lengths.
fn mean_dist(a: &BTreeMap<String, [f32; 3]>, b: &BTreeMap<String, [f32; 3]>, l: f32) -> f32 {
    let mut s = 0.0;
    let mut n = 0.0;
    for (k, p) in a {
        if let Some(q) = b.get(k) {
            s += dist(p, q) / l;
            n += 1.0;
        }
    }
    if n > 0.0 {
        s / n
    } else {
        0.0
    }
}

/// The boundary measures at a cut at `tc` of a spliced performance.
fn boundary(
    c: &CompiledPerformance,
    tc: f32,
    l: f32,
    neutral: &BTreeMap<String, [f32; 3]>,
    canonical: &BTreeMap<String, [f32; 3]>,
    dest: &BTreeMap<String, [f32; 3]>,
) -> Value {
    let d = 0.5 * SIM_DT;
    let (m3, m1, p1, p3) = (pose_at(c, tc - 3.0 * d), pose_at(c, tc - d), pose_at(c, tc + d), pose_at(c, tc + 3.0 * d));
    let mut pos_jump = 0.0f32;
    let mut vel_jump = 0.0f32;
    let (mut pos_lm, mut vel_lm) = (String::new(), String::new());
    for (k, a) in &m1.landmarks {
        let (Some(b), Some(m), Some(z)) = (p1.landmarks.get(k), m3.landmarks.get(k), p3.landmarks.get(k)) else { continue };
        let j = dist(b, a) / l;
        if j > pos_jump {
            pos_jump = j;
            pos_lm = k.clone();
        }
        let v_before = [(a[0] - m[0]) / (2.0 * d), (a[1] - m[1]) / (2.0 * d), (a[2] - m[2]) / (2.0 * d)];
        let v_after = [(z[0] - b[0]) / (2.0 * d), (z[1] - b[1]) / (2.0 * d), (z[2] - b[2]) / (2.0 * d)];
        let vj = dist(&v_before, &v_after) / l;
        if vj > vel_jump {
            vel_jump = vj;
            vel_lm = k.clone();
        }
    }
    let joint_step = m1.bones.iter().zip(&p1.bones).map(|(a, b)| quat_angle_deg(a, b)).fold(0.0f32, f32::max);
    let mut changes = Vec::new();
    let mut teleport = 0.0f32;
    for (eff, (sa, pa)) in &m1.contacts {
        if let Some((sb, pb)) = p1.contacts.get(eff) {
            if sa != sb {
                changes.push(json!({ "support": eff, "before": sa, "after": sb }));
            }
            if sa.starts_with("Planted") && sb.starts_with("Planted") {
                teleport = teleport.max(dist(pa, pb) / l);
            }
        }
    }
    let at = |t: f32| pose_at(c, t).landmarks;
    let (p0, p25) = (at(tc), at(tc + 0.25));
    let progress = |target: &BTreeMap<String, [f32; 3]>| mean_dist(&p0, target, l) - mean_dist(&p25, target, l);
    json!({
        "cut_s": tc,
        "max_position_jump_L": pos_jump, "position_jump_landmark": pos_lm,
        "max_velocity_jump_L_per_s": vel_jump, "velocity_jump_landmark": vel_lm,
        "max_joint_step_deg": joint_step,
        "contact_changes": changes, "planted_contact_teleport_L": teleport,
        "first_0_25s": {
            "toward_neutral_L": progress(neutral),
            "toward_canonical_start_L": progress(canonical),
            "toward_destination_L": progress(dest),
        },
        "distance_at_cut_L": { "to_neutral": mean_dist(&p0, neutral, l), "to_canonical_start": mean_dist(&p0, canonical, l), "to_destination": mean_dist(&p0, dest, l) },
    })
}

// ------------------------------------------------------------------ images

#[allow(clippy::too_many_arguments)]
fn render_strip(session: &mut Session, p: &Params, creature: &str, perf: &Path, times: &str, out: &Path, columns: usize, size: u64) -> Result<()> {
    let mut params = json!({
        "performance": perf.display().to_string(), "creature": creature, "times": times, "views": [p.str("view").unwrap_or("side")],
        "size": size, "columns": columns, "max_px": 4096, "out": out.display().to_string(),
        "quality": p.str("quality").unwrap_or("medium"), "texture_size": p.u64("texture_size").unwrap_or(512),
        "fur": p.bool_or("fur", true), "lighting": p.str("lighting").unwrap_or("studio"), "labels": true, "legend": false
    });
    if let Some(t) = p.u64("tick") {
        params["tick"] = json!(t);
    }
    super::run(session, "motion.sheet", params)?;
    Ok(())
}

// ------------------------------------------------------------------ the command

fn parse_list(p: &Params, name: &str, default: &str) -> Vec<String> {
    p.list(name).unwrap_or_else(|| default.split(',').map(str::to_string).collect())
}

fn safe(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

fn relate_sweep(session: &mut Session, p: &Params) -> Result<Value> {
    let graph: PerformanceGraph = load_graph(p.need("graph")?)?;
    let creature = p.need("creature")?.to_string();
    let prep = prepare(session, &creature, p.u64("tick"), analysis_options())?;
    let out_dir = PathBuf::from(p.need("out_dir")?);
    std::fs::create_dir_all(&out_dir).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", out_dir.display())))?;
    let fractions: Vec<f32> = parse_list(p, "at", "0.1,0.25,0.5,0.75,0.9")
        .iter()
        .map(|s| s.trim().parse::<f32>().map_err(|_| OntogenError::new("command.invalid_param", format!("`{s}` is not a fraction")).subject("at")))
        .collect::<Result<_>>()?;
    let mut targets = p.list("targets").ok_or_else(|| OntogenError::new("command.invalid_param", "`targets` is required").subject("targets"))?;
    let images = p.bool_or("images", true);
    let control = p.bool_or("control", true);
    let neutral_posture = p.str("neutral").unwrap_or("stand").to_string();
    let columns = p.u64("columns").unwrap_or(12) as usize;
    let size = p.u64("size").unwrap_or(256);

    // The running bridge.
    let path = p.need("performance")?.to_string();
    let sel = select_doc(read_doc(&path)?, p)?;
    let select = parse_select(None, &sel.perf)?;
    let first = compile_cached(session, &prep, &sel.perf, &select)?;
    let d1 = first.compiled.duration();
    let first_doc: Value = serde_json::to_value(&sel.perf)?;

    let default_scene = Scene::default();
    let ctx = RelateContext::new(&prep.articulation, &prep.art.geometry.rig, &default_scene, &graph);
    let l = ctx.l;
    let root0 = Placement { position: sel.perf.start.position, heading_deg: sel.perf.start.heading_deg };
    let neutral_lm = {
        let frame = RootFrame { origin: root0.position, heading_deg: root0.heading_deg };
        observe_channels(&ctx, &BTreeMap::new(), &frame, false).landmarks
    };
    let neutral_value = |n: &str| ctx.art.channel(n).map_or(0.0, |(_, c)| c.neutral);
    let template: Value = {
        // The envelope of a performance document, from the running bridge.
        let mut t = first_doc.clone();
        t["constraints"] = json!([]);
        t["dynamics"] = json!([]);
        t.as_object_mut().map(|o| o.remove("start_state"));
        t
    };

    // `all`: every relationship that can start from where the running bridge started, from `*`,
    // or from an origin of this bridge (the requests that make a bridge from a hold).
    if targets.iter().any(|t| t == "all") {
        let start = ctx.art.supports.len();
        let _ = start;
        let from_posture = sel.perf.start_state.as_ref().map(|_| ()).and(None::<String>);
        let _ = from_posture;
        let begin_state = capture(&ctx, start_state_doc_at(&first.compiled, 0.0), StateOrigin::Pose {});
        let inside: Vec<String> =
            thrum_gen_relate::classify_plain(&ctx, &begin_state.measured).iter().filter(|m| m.inside).map(|m| m.posture.clone()).collect();
        let bridge_rel = std::path::Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .and_then(|n| n.split('.').next().map(str::to_string))
            .unwrap_or_default();
        let mut all: Vec<String> = Vec::new();
        for r in &graph.relationships {
            let origin_ok = r.from.to_string().starts_with("bridge:") || r.from.to_string().starts_with("phase:");
            let by_posture = graph.postures.iter().any(|x| inside.contains(&x.id) && r.from.matches_named(&x.id, Some(&x.family)));
            if by_posture || matches!(r.from, thrum_gen_graph::Selector::Any) || (origin_ok && r.from.to_string().contains(&bridge_rel)) {
                all.push(r.id.clone());
            }
        }
        targets.retain(|t| t != "all");
        for a in all {
            if !targets.contains(&a) {
                targets.push(a);
            }
        }
    }
    let page_size = p.u64("page_size").map_or(usize::MAX, |v| v.max(1) as usize);
    let page = p.u64("page").unwrap_or(0) as usize;
    let total_cases = targets.len() * fractions.len();
    let mut case_index = 0usize;
    let mut cases: Vec<Value> = Vec::new();
    for target in &targets {
        let (rel_id, variant) = match target.split_once(':') {
            Some((r, v)) => (r.to_string(), Some(v.to_string())),
            None => (target.clone(), None),
        };
        let rel = graph
            .relationship(&rel_id)
            .ok_or_else(|| OntogenError::new("relate.unknown_relationship", format!("the graph has no relationship `{rel_id}`")).subject(rel_id.clone()))?;
        let to = resolve_to(&graph, rel, p.str(&format!("to.{rel_id}")))?;
        // The canned bridge of the target: from the first posture its `from` selector names.
        let canon_posture =
            graph.postures.iter().find(|x| rel.from.matches_named(&x.id, Some(&x.family)) && x.id != to.id).or_else(|| graph.posture(&neutral_posture));
        let canon = canon_posture.map(|cp| {
            let a = realise_attempt(&ctx, cp, &DestinationOverrides::default(), &root0);
            (cp.id.clone(), a.realised)
        });
        let canon_lm =
            canon.as_ref().map_or_else(BTreeMap::new, |(_, r)| observe_channels(&ctx, &expanded_channels(&ctx, &r.control), &r.root, false).landmarks);
        let tdir = out_dir.join(safe(target));
        std::fs::create_dir_all(&tdir).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", tdir.display())))?;
        for &frac in &fractions {
            case_index += 1;
            if page_size != usize::MAX && ((case_index - 1) / page_size != page) {
                continue;
            }
            let tc = frac * d1;
            let name = format!("at{:03}", (frac * 100.0).round() as i32);
            let cdir = tdir.join(&name);
            std::fs::create_dir_all(&cdir).ok();
            let mut case = Map::new();
            case.insert("target".into(), json!(target));
            case.insert("fraction".into(), json!(frac));
            case.insert("cut_s".into(), json!(tc));
            // Capture and synthesise.
            let doc = start_state_doc_at(&first.compiled, tc);
            let state: PhysicalState = capture(&ctx, doc.clone(), StateOrigin::Pose {});
            case.insert("captured".into(), measured_summary(&state.measured));
            let bridge = match synthesize(&ctx, &state, rel, variant.as_deref(), to) {
                Ok(b) => b,
                Err(reasons) => {
                    case.insert("error".into(), json!(reasons.iter().take(4).map(|r| format!("{} ({})", r.detail, r.element)).collect::<Vec<_>>().join("; ")));
                    cases.push(Value::Object(case));
                    continue;
                }
            };
            let bridge_path = cdir.join("bridge.motion.json");
            write_doc(&bridge_path.display().to_string(), &PerformanceDocument::new(bridge.performance.clone(), EVAL_VERSION))?;
            case.insert("bridge".into(), json!(bridge_path.display().to_string()));
            case.insert("bridge_duration_s".into(), json!(bridge.duration_s));
            case.insert("phases".into(), json!(bridge.phases));
            case.insert("report".into(), json!(bridge.report));
            let second = compile_cached(session, &prep, &bridge.performance, &select)?;
            let second_doc: Value = serde_json::to_value(&bridge.performance)?;

            // Spliced performance.
            let pieces = vec![
                Piece::Perf { compiled: first.compiled.clone(), doc: first_doc.clone(), from: 0.0, to: tc },
                Piece::Perf { compiled: second.compiled.clone(), doc: second_doc.clone(), from: 0.0, to: second.compiled.duration() },
            ];
            let (sdoc, total) = bake(
                &pieces,
                &format!("splice-{rel_id}-{name}"),
                &format!("{} interrupted at {:.0} %: {rel_id}", sel.perf.id, frac * 100.0),
                &template,
                &neutral_value,
            )?;
            let splice_path = cdir.join("splice.motion.json");
            let splice_perf: thrum_gen_motion::Performance = thrum_gen_motion::from_value(sdoc.clone())?;
            write_doc(&splice_path.display().to_string(), &PerformanceDocument::new(splice_perf.clone(), EVAL_VERSION))?;
            let spliced = compile_cached(session, &prep, &splice_perf, &select)?;
            let dest_lm = observe_channels(&ctx, &expanded_channels(&ctx, &bridge.destination.control), &bridge.destination.root, false).landmarks;
            let mut m = boundary(&spliced.compiled, tc, l, &neutral_lm, &canon_lm, &dest_lm);
            // The offsets the stage's inertialization would carry at the cut: the previous output is the first
            // bridge, the new source the second; a bridge starts at the capture, so they are the rate mismatch alone.
            let ictx = InertialContext {
                settle_s: rel.timing.settle_s.unwrap_or(graph.defaults.inertial_settle_s),
                root_slack_m: 10.0,
                half_body_m: 0.5 * l,
                ..Default::default()
            };
            let prev = [tc - 2.0 * SIM_DT, tc - SIM_DT, tc].map(|t| snapshot_at(&first.compiled, t));
            let newer = snapshot_at(&second.compiled, 0.0);
            let off = inertialize(&prev, SIM_DT, &newer, &ictx);
            let (mx0, mv0) = off.channels.values().fold((0.0f32, 0.0f32), |a, o| (a.0.max(o.x0.abs()), a.1.max(o.v0.abs())));
            m["inertial_offset_at_cut"] = json!({ "max_channel_offset": mx0, "max_channel_rate_offset": mv0, "dropped": off.dropped });
            m["splice_duration_s"] = json!(total);
            // The same measure on the running bridge alone at the same time: the noise floor of a cut that is not one.
            let uncut = boundary(&first.compiled, tc, l, &neutral_lm, &canon_lm, &dest_lm);
            m["uncut_reference"] = json!({
                "max_position_jump_L": uncut["max_position_jump_L"], "max_velocity_jump_L_per_s": uncut["max_velocity_jump_L_per_s"],
                "max_joint_step_deg": uncut["max_joint_step_deg"] });
            case.insert("splice".into(), json!(splice_path.display().to_string()));
            case.insert("measures".into(), m);

            // The legacy alternative.
            if control {
                if let Some((cid, canon_r)) = &canon {
                    let canon_state = capture_realised(&ctx, canon_r);
                    if let Ok(cb) = synthesize(&ctx, &canon_state, rel, variant.as_deref(), to) {
                        let cc = compile_cached(session, &prep, &cb.performance, &select)?;
                        let cdoc: Value = serde_json::to_value(&cb.performance)?;
                        let fade_to = state_of_realised(&ctx, canon_r).channels;
                        let pieces = vec![
                            Piece::Perf { compiled: first.compiled.clone(), doc: first_doc.clone(), from: 0.0, to: tc },
                            Piece::Fade { from: doc.channels.clone(), to: fade_to, dur: LEGACY_FADE_S },
                            Piece::Perf { compiled: cc.compiled.clone(), doc: cdoc, from: 0.0, to: cc.compiled.duration() },
                        ];
                        let (ldoc, ltotal) = bake(
                            &pieces,
                            &format!("legacy-{rel_id}-{name}"),
                            "legacy: cross-fade to the canned start, then the canned bridge",
                            &template,
                            &neutral_value,
                        )?;
                        let lperf: thrum_gen_motion::Performance = thrum_gen_motion::from_value(ldoc)?;
                        let lpath = cdir.join("control.motion.json");
                        write_doc(&lpath.display().to_string(), &PerformanceDocument::new(lperf.clone(), EVAL_VERSION))?;
                        let lc = compile_cached(session, &prep, &lperf, &select)?;
                        let mut lm = boundary(&lc.compiled, tc, l, &neutral_lm, &canon_lm, &dest_lm);
                        // The cross-fade has no contacts, so measure the opening of the fade itself too.
                        lm["canned_start"] = json!(cid);
                        lm["splice_duration_s"] = json!(ltotal);
                        case.insert("control".into(), json!(lpath.display().to_string()));
                        case.insert("control_measures".into(), lm);
                    }
                }
            }

            // Images.
            if images {
                let n = columns.max(2);
                let strip = cdir.join("strip.png");
                render_strip(session, p, &creature, &splice_path, &format!("uniform:{n}"), &strip, n, size)?;
                case.insert("strip".into(), json!(strip.display().to_string()));
                if case.contains_key("control") {
                    let cs = cdir.join("control-strip.png");
                    render_strip(session, p, &creature, &cdir.join("control.motion.json"), &format!("uniform:{n}"), &cs, n, size)?;
                    case.insert("control_strip".into(), json!(cs.display().to_string()));
                }
                if (frac - 0.5).abs() < 1e-3 || p.bool_or("cut_strips", false) {
                    let fps = 24.0f32;
                    let t_a = (tc - 0.3).max(0.0);
                    let times: Vec<String> = (0..=((0.6 * fps) as i32)).map(|k| format!("{:.4}", (t_a + k as f32 / fps).min(total))).collect();
                    let cs = cdir.join("cut-strip.png");
                    render_strip(session, p, &creature, &splice_path, &times.join(","), &cs, 5, size.max(320))?;
                    case.insert("cut_strip".into(), json!(cs.display().to_string()));
                }
            }
            cases.push(Value::Object(case));
        }
    }
    let mut result = Map::new();
    let errors = cases.iter().filter(|c| c.get("error").is_some()).count();
    let mut worst: Option<(f64, String)> = None;
    for c in &cases {
        if let Some(j) = c["measures"]["max_position_jump_L"].as_f64() {
            if worst.as_ref().is_none_or(|w| j > w.0) {
                worst = Some((j, format!("{} at {}", c["target"].as_str().unwrap_or(""), c["fraction"])));
            }
        }
    }
    result.insert(
        "summary".into(),
        json!({ "targets": targets, "fractions": fractions, "cases_total": total_cases, "cases_in_page": cases.len(), "page": page,
            "page_size": if page_size == usize::MAX { Value::Null } else { json!(page_size) }, "synthesis_failures": errors,
            "next": if page_size != usize::MAX && (page + 1) * page_size < total_cases { json!(page + 1) } else { Value::Null },
            "worst_position_jump": worst.map(|w| json!({ "L": w.0, "case": w.1 })) }),
    );
    result.insert("performance".into(), json!(path));
    result.insert("duration_s".into(), json!(d1));
    result.insert("cases".into(), Value::Array(cases));
    let report = out_dir.join("measures.json");
    std::fs::write(&report, serde_json::to_string_pretty(&result)?).ok();
    result.insert("measures".into(), json!(report.display().to_string()));
    Ok(tidy(Value::Object(result)))
}

pub(super) fn specs() -> Vec<CommandSpec> {
    let mut params: Vec<ParamSpec> = vec![req("graph", Ty::Path, "Performance graph document (`*.graph.json`).")];
    params.extend(performance_params());
    params.extend(creature_params(true));
    params.extend([
        req("targets", Ty::List, "What to synthesise toward from each captured state: `<relationship>`, `<relationship>:<variant>`, or `all` (every relationship that can start from where the running bridge started, from `*`, or from an origin of this bridge)."),
        opt("page_size", Ty::U64, "Cases computed per call; `summary.next` names the next page."),
        opt("page", Ty::U64, "Page of cases to compute (0 first)."),
        def("at", Ty::List, "0.1,0.25,0.5,0.75,0.9", "Fractions of the running bridge's duration to interrupt at."),
        req("out_dir", Ty::Path, "Directory for `<target>/at<percent>/` files and `measures.json`."),
        def("control", Ty::Bool, "true", "Also build the legacy alternative: a cross-fade to the start of the target's canned bridge, then that bridge."),
        def("neutral", Ty::Str, "stand", "The posture whose canned start the control uses when the target relationship starts anywhere."),
        def("images", Ty::Bool, "true", "Render a film strip per case (needs a GPU)."),
        def("cut_strips", Ty::Bool, "false", "Also render the larger strip around the cut for every fraction (always for 0.5)."),
        def("view", Ty::Str, "side", "View of the strips."),
        def("columns", Ty::U64, "12", "Frames per strip."),
        def("size", Ty::U64, "256", "Edge of a strip frame in pixels."),
        def("quality", Ty::Str, "medium", "Mesh quality of the renders."),
        def("texture_size", Ty::U64, "512", "Baked texture size of the renders."),
        def("fur", Ty::Bool, "true", "Render-time fur."),
        def("lighting", Ty::Str, "studio", "Lighting preset."),
    ]);
    vec![CommandSpec::new(
        "relate.sweep",
        "Interrupt a running bridge at fractions of its duration: capture the state, synthesise from it toward each target, splice the two bridges into one performance, render a film strip and measure the boundary at the cut (position and velocity jumps, joint step, contact changes, progress toward neutral, the canned start and the destination in the first 0.25 s), with the legacy cross-fade as a negative control.",
        params,
        "`performance`, `duration_s`, `cases` [{target, fraction, cut_s, captured, bridge, phases, report, splice, measures, control, control_measures, strip, control_strip, cut_strip}], `measures`.",
        relate_sweep,
    )
    .gpu()]
}
