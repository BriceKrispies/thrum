//! `stage.run` and `stage.explain`: the graph runtime (`thrum_gen_behaviour::stage`, docs/stage.md)
//! driven by a script of timed requests, with everything a reviewer needs to see what it did: the
//! event log, the hold and posture over time, the active set over time, per-request outcomes and
//! latencies, the bridges it synthesized, boundary measures at every switch, activity clock
//! continuity, exclusive-claim overlaps and planted-contact slide; the run baked as an ordinary
//! performance every `motion.*` command can render; and a lanes image.

use super::graph_cmds::load_graph;
use super::motion_compose::save_image;
use super::motion_plot::canvas;
use super::motion_support::{creature_params, subject, write_doc, EVAL_VERSION};
use super::pose_support::{analysis_options, prepare, tidy};
use super::{def, opt, req, CommandSpec, ParamSpec, Params, Ty};
use crate::image::{draw_line, draw_text, fill_rect};
use crate::session::Session;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use thrum_gen_behaviour::core::Place;
use thrum_gen_behaviour::stage::{ActiveView, Stage, StageConfig, StageEvent, StageFrame, StageInit, StageRequest, Start, TimedEvent};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_graph::{ClaimMode, PerformanceGraph};
use thrum_gen_motion::{MotionTemplate, PerformanceDocument, Scene, TemplateStore};
use thrum_gen_perform::{ContactPhase, GoalKind, GoalParams, GoalSubject, SolvePhase, SIM_DT};

/// Most events a result lists inline (the full log is in `events.json`).
const MAX_EVENTS_INLINE: usize = 240;

// ------------------------------------------------------------------ loading

/// The graph with the templates its nodes name, and the pinned hashes that differ.
struct Loaded {
    graph: PerformanceGraph,
    templates: TemplateStore,
    hashes: Vec<Value>,
}

fn load(graph_path: &str) -> Result<Loaded> {
    let graph = load_graph(graph_path)?;
    let base = Path::new(graph_path).parent().unwrap_or(Path::new("."));
    let mut templates = TemplateStore::new();
    let mut hashes = Vec::new();
    for n in &graph.performances {
        let thrum_gen_motion::PerformanceRef::File { path, hash } = &n.performance else { continue };
        if templates.get(path).is_some() {
            continue;
        }
        let full = base.join(path);
        let text = std::fs::read_to_string(&full)
            .map_err(|e| OntogenError::new("stage.unbound", format!("template `{}` of node `{}` cannot be read: {e}", full.display(), n.id)))?;
        let t: MotionTemplate = thrum_gen_motion::from_json(&text)
            .map_err(|e| OntogenError::new("stage.unbound", format!("template `{path}` of node `{}` is malformed: {}", n.id, e.message)))?;
        let actual = thrum_gen_motion::template_hash(&t)?;
        if actual.0 != *hash {
            hashes.push(json!({ "path": path, "pinned": hash, "actual": actual.0 }));
        }
        templates.insert(path.clone(), t)?;
    }
    Ok(Loaded { graph, templates, hashes })
}

/// One timed request of a script.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Timed {
    /// Seconds from the start.
    at: f64,
    request: StageRequest,
}

/// Everything that fixes a run, saved beside it so `stage.explain` can replay it.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct RunSpec {
    graph: String,
    creature: String,
    start: String,
    seed: u64,
    scheduler: bool,
    activities: Option<Vec<String>>,
    duration_s: f64,
    script: Vec<Timed>,
}

fn parse_start(s: &str) -> Result<Start> {
    if let Some(id) = s.strip_prefix("posture:") {
        return Ok(Start::Posture { id: id.to_string() });
    }
    if let Some(id) = s.strip_prefix("node:") {
        return Ok(Start::Node { id: id.to_string() });
    }
    Err(OntogenError::new("command.invalid_param", format!("`{s}` is neither `posture:<id>` nor `node:<id>`")).subject("start"))
}

fn tick_of(at: f64) -> u64 {
    (at / f64::from(SIM_DT)).round().max(0.0) as u64
}

// ------------------------------------------------------------------ recording

/// A support's contact in one step: id, state, resting, contact position, plant target.
type ContactRec = (String, ContactPhase, bool, [f32; 3], Option<[f32; 3]>);
/// Per activity: runs, clock violations, largest clock error, ticks running, ticks suspended, last (tick, clock).
type ClockRec = (u32, u32, f32, u32, u32, Option<(u64, f32)>);

/// What one step left, for the measures, the bake and the lanes.
struct Rec {
    frame: StageFrame,
    values: Vec<f32>,
    /// Per support: (state, contact position, plant target).
    contacts: Vec<ContactRec>,
    /// Per support effector: the limb goal target the solve aimed at.
    limb: BTreeMap<String, [f32; 3]>,
    rests: BTreeSet<String>,
    landmarks: Vec<[f32; 3]>,
    bones: Vec<[f32; 4]>,
    overlaps: Vec<String>,
    digest: u64,
}

fn fnv(h: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *h ^= u64::from(*b);
        *h = h.wrapping_mul(0x0100_0000_01b3);
    }
}

fn record(stage: &mut Stage, frame: StageFrame, landmark_names: &mut Vec<String>) -> Rec {
    let claims = stage.live_claims();
    let mut by: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (node, res, mode) in &claims {
        if matches!(mode, ClaimMode::Exclusive | ClaimMode::SupportFree) {
            by.entry(res.as_str()).or_default().insert(node.as_str());
        }
    }
    let overlaps: Vec<String> =
        by.iter().filter(|(_, n)| n.len() > 1).map(|(r, n)| format!("{r}: {}", n.iter().copied().collect::<Vec<_>>().join("+"))).collect();
    let rests_geo: Vec<(String, usize, [f32; 3])> = stage.relate().rests.values().map(|g| (g.id.clone(), g.bone, g.local.to_array())).collect();
    let out = stage.output().expect("a step has run");
    let art = stage.relate().art;
    let mut limb: BTreeMap<String, ([f32; 3], f32)> = BTreeMap::new();
    let mut rests = BTreeSet::new();
    for g in out.goals {
        match (&g.kind, &g.subject, &g.params) {
            (GoalKind::Rest, _, GoalParams::Rest { bone, local, .. }) => {
                if let Some((id, ..)) = rests_geo.iter().find(|(_, b, l)| *b == bone.index() && (0..3).all(|i| (l[i] - local[i]).abs() < 1e-4)) {
                    rests.insert(id.clone());
                }
            }
            (_, GoalSubject::Effector { id }, _) if g.phase == SolvePhase::Limbs => {
                let name = out.base.effector_name(*id).to_string();
                if art.support(&name).is_some() && limb.get(&name).is_none_or(|(_, w)| g.weight > *w) {
                    limb.insert(name, (g.target, g.weight));
                }
            }
            _ => {}
        }
    }
    let contacts = out
        .frame
        .contacts
        .iter()
        .filter_map(|c| {
            let name = out.base.effector_name(c.effector).to_string();
            art.support(&name)?;
            Some((name, c.state, c.resting, c.position, c.target))
        })
        .collect();
    if landmark_names.is_empty() {
        *landmark_names = out.observed.landmarks.keys().cloned().collect();
    }
    let landmarks = landmark_names.iter().map(|k| out.observed.landmarks.get(k).copied().unwrap_or([0.0; 3])).collect();
    let bones: Vec<[f32; 4]> = out.observed.bones.iter().map(|b| b.rotation).collect();
    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    for v in out.values {
        fnv(&mut digest, &v.to_bits().to_le_bytes());
    }
    for b in &out.frame.pose.locals {
        for x in b.rotation.iter().chain(b.translation.iter()) {
            fnv(&mut digest, &x.to_bits().to_le_bytes());
        }
    }
    Rec { values: out.values.to_vec(), contacts, limb: limb.into_iter().map(|(k, (t, _))| (k, t)).collect(), rests, landmarks, bones, overlaps, digest, frame }
}

/// A stage on the loaded graph and creature, as the spec says.
fn make_stage<'a>(spec: &RunSpec, loaded: &'a Loaded, subj: thrum_gen_perform::Subject<'a>, scene: &'a Scene) -> Result<Stage<'a>> {
    let init = StageInit { root: Place::IDENTITY, start: parse_start(&spec.start)?, seed: spec.seed, activities: spec.activities.clone() };
    let config = StageConfig { scheduler: spec.scheduler, ..StageConfig::default() };
    Stage::new(subj, &loaded.graph, &loaded.templates, scene, init, config)
}

/// Run a script for its duration; returns the per-step records, the requests refused at
/// submission, and the final digest.
fn run_script(stage: &mut Stage, spec: &RunSpec, from_tick: u64, keep: bool) -> Result<(Vec<Rec>, Vec<Value>, u64)> {
    let total = tick_of(spec.duration_s);
    let mut script = spec.script.clone();
    script.sort_by(|a, b| a.at.total_cmp(&b.at));
    let mut recs = Vec::new();
    let mut refused = Vec::new();
    let mut names = Vec::new();
    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    for k in from_tick..total {
        for t in script.iter().filter(|t| tick_of(t.at) == k) {
            if let Err(e) = stage.request(t.request.clone()) {
                refused.push(json!({ "tick": k, "request": t.request.id, "code": e.code, "message": e.message }));
            }
        }
        let f = stage.step()?;
        if keep {
            let r = record(stage, f, &mut names);
            fnv(&mut digest, &r.digest.to_le_bytes());
            recs.push(r);
        } else if let Some(out) = stage.output() {
            let mut d = 0xcbf2_9ce4_8422_2325u64;
            for v in out.values {
                fnv(&mut d, &v.to_bits().to_le_bytes());
            }
            for b in &out.frame.pose.locals {
                for x in b.rotation.iter().chain(b.translation.iter()) {
                    fnv(&mut d, &x.to_bits().to_le_bytes());
                }
            }
            fnv(&mut digest, &d.to_le_bytes());
        }
    }
    Ok((recs, refused, digest))
}

// ------------------------------------------------------------------ measures

fn dist(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn quat_angle_deg(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let d = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]).abs().min(1.0);
    2.0 * d.acos().to_degrees()
}

/// Per tick: the largest landmark step (L), the largest change of landmark velocity (L/s),
/// the largest bone rotation step (degrees) and the largest planted-contact move (L/s).
struct Series {
    step: Vec<f32>,
    dv: Vec<f32>,
    dv_at: Vec<usize>,
    joint: Vec<f32>,
    slide: Vec<(f32, String)>,
}

fn series(recs: &[Rec], l: f32) -> Series {
    let n = recs.len();
    let mut s = Series { step: vec![0.0; n], dv: vec![0.0; n], dv_at: vec![0; n], joint: vec![0.0; n], slide: vec![(0.0, String::new()); n] };
    for t in 1..n {
        let (a, b) = (&recs[t - 1], &recs[t]);
        s.step[t] = a.landmarks.iter().zip(&b.landmarks).map(|(p, q)| dist(p, q) / l).fold(0.0, f32::max);
        s.joint[t] = a.bones.iter().zip(&b.bones).map(|(p, q)| quat_angle_deg(p, q)).fold(0.0, f32::max);
        for (ca, cb) in a.contacts.iter().zip(&b.contacts) {
            let planted = |c: &ContactRec| c.1 == ContactPhase::Planted;
            if ca.0 == cb.0 && planted(ca) && planted(cb) {
                let v = dist(&ca.3, &cb.3) / l / SIM_DT;
                if v > s.slide[t].0 {
                    s.slide[t] = (v, cb.0.clone());
                }
            }
        }
        if t + 1 < n {
            let c = &recs[t + 1];
            for (i, ((p, q), r)) in a.landmarks.iter().zip(&b.landmarks).zip(&c.landmarks).enumerate() {
                let d = [r[0] - 2.0 * q[0] + p[0], r[1] - 2.0 * q[1] + p[1], r[2] - 2.0 * q[2] + p[2]];
                let v = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() / SIM_DT / l;
                if v > s.dv[t] {
                    s.dv[t] = v;
                    s.dv_at[t] = i;
                }
            }
        }
    }
    s
}

fn window_max(v: &[f32], from: i64, to: i64) -> (f32, usize) {
    let mut best = (0.0f32, 0usize);
    for t in from.max(0)..=to.min(v.len() as i64 - 1) {
        if v[t as usize] > best.0 {
            best = (v[t as usize], t as usize);
        }
    }
    best
}

/// The boundary measures at every tick where the composition switched (a start, an arrival,
/// an interruption, a suspension, a resume or an end), against the same measures over the
/// stretch just before as the noise floor of a step that is not a switch.
fn switch_measures(recs: &[Rec], s: &Series, names: &[String], first_tick: u64) -> Vec<Value> {
    let mut out = Vec::new();
    for (k, r) in recs.iter().enumerate() {
        let kinds: Vec<String> = r
            .frame
            .events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    StageEvent::Started { .. }
                        | StageEvent::Arrived { .. }
                        | StageEvent::Interrupted { .. }
                        | StageEvent::Suspended { .. }
                        | StageEvent::Resumed { .. }
                        | StageEvent::Ended { .. }
                )
            })
            .map(|e| match e {
                StageEvent::Started { node, .. } => format!("started:{node}"),
                StageEvent::Arrived { node, .. } => format!("arrived:{node}"),
                StageEvent::Interrupted { request, .. } => format!("interrupted:{request}"),
                StageEvent::Suspended { node, .. } => format!("suspended:{node}"),
                StageEvent::Resumed { node } => format!("resumed:{node}"),
                StageEvent::Ended { node, .. } => format!("ended:{node}"),
                _ => String::new(),
            })
            .collect();
        if kinds.is_empty() || k < 2 {
            continue;
        }
        let k = k as i64;
        let (dv, at) = window_max(&s.dv, k - 1, k + 2);
        let (dv_ref, _) = window_max(&s.dv, k - 30, k - 6);
        let (step, _) = window_max(&s.step, k, k + 2);
        let (step_ref, _) = window_max(&s.step, k - 30, k - 6);
        let (joint, _) = window_max(&s.joint, k, k + 2);
        let (joint_ref, _) = window_max(&s.joint, k - 30, k - 6);
        let mut teleport = 0.0f32;
        for t in k.max(1)..=(k + 2).min(recs.len() as i64 - 1) {
            teleport = teleport.max(s.slide[t as usize].0 * SIM_DT);
        }
        out.push(json!({
            "tick": first_tick + k as u64, "t": (first_tick + k as u64) as f32 * SIM_DT, "events": kinds,
            "velocity_jump_L_per_s": dv, "velocity_jump_landmark": names.get(s.dv_at[at]).cloned().unwrap_or_default(),
            "velocity_jump_ref_L_per_s": dv_ref,
            "position_step_L": step, "position_step_ref_L": step_ref,
            "joint_step_deg": joint, "joint_step_ref_deg": joint_ref,
            "planted_contact_move_L": teleport,
        }));
    }
    out
}

/// Each activity's clock against the tick count: one tick per step while it runs.
fn clock_measures(recs: &[Rec]) -> Value {
    let mut per: BTreeMap<String, ClockRec> = BTreeMap::new();
    for r in recs {
        for a in r.frame.active.iter().filter(|a| a.kind == thrum_gen_graph::NodeKind::Activity) {
            let e = per.entry(a.node.clone()).or_insert((0, 0, 0.0, 0, 0, None));
            match e.5 {
                Some((tick, clock)) if tick + 1 == r.frame.tick => {
                    let d = (a.clock_s - clock - SIM_DT).abs();
                    if d > 1e-4 {
                        e.1 += 1;
                    }
                    e.2 = e.2.max(d);
                }
                _ => e.0 += 1,
            }
            e.3 += 1;
            if !a.suspended.is_empty() {
                e.4 += 1;
            }
            e.5 = Some((r.frame.tick, a.clock_s));
        }
    }
    json!(per
        .into_iter()
        .map(|(k, (runs, bad, maxd, ticks, susp, _))| (
            k,
            json!({ "runs": runs, "clock_violations": bad, "max_clock_error_s": maxd, "ticks_running": ticks, "ticks_suspended": susp })
        ))
        .collect::<Map<String, Value>>())
}

// ------------------------------------------------------------------ timelines

fn segments<T: PartialEq + Clone>(recs: &[Rec], f: impl Fn(&Rec) -> Option<T>) -> Vec<(u64, u64, T)> {
    let mut out: Vec<(u64, u64, T)> = Vec::new();
    for r in recs {
        let v = f(r);
        match (v, out.last_mut()) {
            (Some(v), Some(last)) if last.2 == v && last.1 + 1 == r.frame.tick => last.1 = r.frame.tick,
            (Some(v), _) => out.push((r.frame.tick, r.frame.tick, v)),
            (None, _) => {}
        }
    }
    out
}

fn active_of<'r>(r: &'r Rec, node: &str) -> Option<&'r ActiveView> {
    r.frame.active.iter().find(|a| a.node == node)
}

// ------------------------------------------------------------------ lanes image

fn color(i: usize) -> [u8; 4] {
    let c = super::motion_compose::beat_color(i);
    [c[0], c[1], c[2], 230]
}

fn lanes_image(recs: &[Rec], events: &[TimedEvent], script: &[Timed], path: &Path) -> Result<()> {
    if recs.is_empty() {
        return Ok(());
    }
    let (t0, t1) = (recs[0].frame.tick, recs.last().map_or(1, |r| r.frame.tick + 1));
    let width = 1900i64;
    let label_w = 210i64;
    let row_h = 22i64;
    let top = 34i64;
    // Rows: hold, posture, bridge, bridge phases, each activity, each action, requests, events.
    let mut layer_nodes: Vec<(String, thrum_gen_graph::NodeKind)> = Vec::new();
    for r in recs {
        for a in r.frame.active.iter().skip(1) {
            if !layer_nodes.iter().any(|(n, _)| *n == a.node) {
                layer_nodes.push((a.node.clone(), a.kind));
            }
        }
    }
    layer_nodes.sort_by_key(|(n, k)| (k.rank(), n.clone()));
    let rows = 4 + layer_nodes.len() + 2;
    let h = top + rows as i64 * row_h + 40;
    let mut img = canvas(width as u32, h as u32);
    let px = |tick: u64| label_w + (((tick - t0) as f64 / (t1 - t0).max(1) as f64) * (width - label_w - 12) as f64).round() as i64;
    let fg = [230, 230, 230, 255];
    let dim = [90, 94, 104, 255];
    draw_text(&mut img, 6, 8, &format!("STAGE LANES  {:.2}s .. {:.2}s", t0 as f32 * SIM_DT, t1 as f32 * SIM_DT), 2, fg);
    let mut row = 0i64;
    let lane = |img: &mut thrum_gen_core::TextureImage, label: &str, row: i64| -> i64 {
        let y = top + row * row_h;
        draw_text(img, 6, y + 6, label, 1, fg);
        draw_line(img, label_w, y + row_h - 1, width - 12, y + row_h - 1, [40, 42, 50, 255]);
        y
    };
    // Hold.
    let y = lane(&mut img, "hold", row);
    let holds = segments(recs, |r| Some(r.frame.hold.clone()));
    let mut names: Vec<String> = Vec::new();
    let ci = |n: &str, names: &mut Vec<String>| -> usize {
        match names.iter().position(|x| x == n) {
            Some(i) => i,
            None => {
                names.push(n.to_string());
                names.len() - 1
            }
        }
    };
    for (a, b, n) in &holds {
        let c = color(ci(n, &mut names));
        fill_rect(&mut img, px(*a), y + 3, px(*b + 1), y + row_h - 4, c);
        draw_text(&mut img, px(*a) + 3, y + 7, n, 1, [10, 10, 10, 255]);
    }
    row += 1;
    // Measured posture.
    let y = lane(&mut img, "posture (measured)", row);
    for (a, b, (p, inside)) in segments(recs, |r| Some((r.frame.posture.clone(), r.frame.inside))) {
        let mut c = color(ci(&p, &mut names));
        if !inside {
            c[3] = 90;
        }
        fill_rect(&mut img, px(a), y + 3, px(b + 1), y + row_h - 4, c);
        if px(b + 1) - px(a) > 40 {
            draw_text(&mut img, px(a) + 3, y + 7, &format!("{p}{}", if inside { "" } else { "?" }), 1, [10, 10, 10, 255]);
        }
    }
    row += 1;
    // Bridges and their phases.
    let y = lane(&mut img, "bridge", row);
    for (a, b, rel) in segments(recs, |r| r.frame.bridge.as_ref().map(|x| format!("{} ({})", x.relationship, x.purpose))) {
        let c = color(ci(&rel, &mut names));
        fill_rect(&mut img, px(a), y + 3, px(b + 1), y + row_h - 4, c);
        draw_text(&mut img, px(a) + 3, y + 7, &rel, 1, [10, 10, 10, 255]);
    }
    row += 1;
    let y = lane(&mut img, "bridge phases", row);
    for (a, b, ph) in segments(recs, |r| r.frame.bridge.as_ref().map(|x| x.phases.join("+"))) {
        if ph.is_empty() {
            continue;
        }
        let c = color(ci(&ph, &mut names) + 3);
        fill_rect(&mut img, px(a), y + 3, px(b + 1), y + row_h - 4, c);
        if px(b + 1) - px(a) > 30 {
            draw_text(&mut img, px(a) + 2, y + 7, &ph, 1, [10, 10, 10, 255]);
        }
    }
    row += 1;
    // Layers: running solid, suspended dim, accommodating hatched.
    for (n, kind) in &layer_nodes {
        let y = lane(&mut img, &format!("{n} ({kind:?})").to_lowercase(), row);
        let c = color(ci(n, &mut names));
        for (a, b, (susp, beat)) in segments(recs, |r| active_of(r, n).map(|v| (v.suspended.join(","), v.beat.clone()))) {
            let mut cc = c;
            if !susp.is_empty() {
                cc = [120, 120, 128, 200];
            }
            fill_rect(&mut img, px(a), y + 3, px(b + 1), y + row_h - 4, cc);
            let label = if !susp.is_empty() { format!("suspended: {susp}") } else { beat.unwrap_or_default() };
            if px(b + 1) - px(a) > 50 && !label.is_empty() {
                draw_text(&mut img, px(a) + 3, y + 7, &label, 1, [10, 10, 10, 255]);
            }
        }
        row += 1;
    }
    // Requests.
    let y = lane(&mut img, "requests", row);
    for t in script {
        let x = px(tick_of(t.at).clamp(t0, t1));
        fill_rect(&mut img, x - 1, y + 2, x + 2, y + row_h - 3, [250, 215, 60, 255]);
        draw_text(&mut img, x + 4, y + 7, &t.request.id, 1, [250, 215, 60, 255]);
    }
    row += 1;
    // Events.
    let y = lane(&mut img, "events", row);
    for e in events {
        if e.tick < t0 || e.tick >= t1 {
            continue;
        }
        let c = match &e.event {
            StageEvent::Unsupported { .. } => [235, 70, 60, 255],
            StageEvent::Degraded { .. } => [235, 150, 60, 255],
            StageEvent::Interrupted { .. } => [240, 100, 200, 255],
            StageEvent::Started { .. } => [90, 220, 120, 255],
            StageEvent::Arrived { .. } => [80, 170, 250, 255],
            StageEvent::Ended { .. } => [170, 170, 180, 255],
            StageEvent::Suspended { .. } | StageEvent::Resumed { .. } => [200, 200, 90, 255],
            _ => dim,
        };
        let x = px(e.tick);
        fill_rect(&mut img, x, y + 3, x + 2, y + row_h - 4, c);
    }
    row += 1;
    // Time axis.
    let y = top + row * row_h + 4;
    let secs = ((t1 - t0) as f32 * SIM_DT).ceil() as u64;
    for s in 0..=secs {
        let tick = t0 + (s as f32 / SIM_DT) as u64;
        if tick > t1 {
            break;
        }
        let x = px(tick);
        draw_line(&mut img, x, top, x, y, [52, 54, 62, 255]);
        draw_text(&mut img, x - 4, y + 4, &format!("{}s", (t0 as f32 * SIM_DT).round() as u64 + s), 1, fg);
    }
    save_image(&img, path)?;
    Ok(())
}

// ------------------------------------------------------------------ the bake

fn at_ref(t: f32) -> Value {
    json!({ "beat": "run", "at": 0.0, "offset_s": t })
}

/// The run as an ordinary performance: dense channel keys of what the stage solved, a plant
/// over every stretch a support sat at one point, a reach to a moving scene target over every
/// stretch a support's limb goal moved (a swing), and the rests the base layer held.
fn bake(stage: &Stage, recs: &[Rec], every: usize, id: &str, brief: &str) -> Result<Value> {
    let names = stage.channel_names();
    let neutral = stage.channel_neutral();
    let ctx = stage.relate();
    let art = ctx.art;
    let picks: Vec<usize> = (0..recs.len()).step_by(every.max(1)).chain(std::iter::once(recs.len() - 1)).collect::<BTreeSet<_>>().into_iter().collect();
    let t_of = |k: usize| k as f32 * SIM_DT;
    let total = t_of(recs.len() - 1).max(SIM_DT);
    let mut tracks = Map::new();
    for (c, name) in names.iter().enumerate() {
        let vals: Vec<(f32, f32)> = picks.iter().map(|&k| (t_of(k), recs[k].values[c])).collect();
        let (lo, hi) = vals.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        if hi - lo < 1e-6 {
            if (vals[0].1 - neutral[c]).abs() > 1e-6 {
                tracks.insert(
                    name.clone(),
                    json!({ "keys": [ { "at": at_ref(0.0), "value": vals[0].1, "interp": { "kind": "linear" } } ], "extrapolate": "hold" }),
                );
            }
            continue;
        }
        let keys: Vec<Value> = vals.iter().map(|(t, v)| json!({ "at": at_ref(*t), "value": v, "interp": { "kind": "linear" } })).collect();
        tracks.insert(name.clone(), json!({ "keys": keys, "extrapolate": "hold" }));
    }
    let mut constraints: Vec<Value> = Vec::new();
    let mut targets: Vec<Value> = Vec::new();
    for s in &art.supports {
        let eff = &s.effector;
        // (planted?, resting, point) per pick.
        let mut run: Option<(bool, [f32; 3], f32, f32)> = None;
        let mut swing: Vec<(f32, [f32; 3])> = Vec::new();
        let flush_plant = |run: &mut Option<(bool, [f32; 3], f32, f32)>, constraints: &mut Vec<Value>| {
            if let Some((resting, p, a, b)) = run.take() {
                if b - a > 0.02 {
                    constraints.push(json!({ "id": format!("plant-{}", constraints.len()),
                        "spec": { "kind": "plant", "effector": eff, "at": { "kind": "point", "point": p }, "resting": resting },
                        "span": { "from": at_ref(a), "to": at_ref(b) }, "blend_in": 0.0, "blend_out": 0.0, "weight": 1.0, "priority": 10, "tolerance": 0.01 }));
                }
            }
        };
        let flush_swing = |swing: &mut Vec<(f32, [f32; 3])>, constraints: &mut Vec<Value>, targets: &mut Vec<Value>| {
            if swing.len() >= 2 {
                let tid = format!("swing-{}", targets.len());
                let (a, b) = (swing[0].0, swing[swing.len() - 1].0);
                targets.push(json!({ "id": tid, "position": swing[0].1, "radius": 0.01, "kind": "object",
                    "track": swing.iter().map(|(t, p)| json!({ "at": at_ref(*t), "position": p })).collect::<Vec<_>>() }));
                constraints.push(json!({ "id": format!("swing-{}", constraints.len()),
                    "spec": { "kind": "reach", "effector": eff, "target": { "kind": "scene", "id": tid }, "offset": [0.0, 0.0, 0.0] },
                    "span": { "from": at_ref(a), "to": at_ref(b) }, "blend_in": 0.0, "blend_out": 0.0, "weight": 1.0, "priority": 10, "tolerance": 0.01 }));
            }
            swing.clear();
        };
        for &k in &picks {
            let t = t_of(k);
            let c = recs[k].contacts.iter().find(|c| &c.0 == eff);
            let planted = c.filter(|c| c.1 == ContactPhase::Planted).map(|c| (c.2, c.4.unwrap_or(c.3)));
            match (planted, run.as_mut()) {
                (Some((r, p)), Some(cur)) if cur.0 == r && dist(&cur.1, &p) < 0.003 => {
                    cur.3 = t;
                    flush_swing(&mut swing, &mut constraints, &mut targets);
                }
                (Some((r, p)), _) => {
                    flush_plant(&mut run, &mut constraints);
                    flush_swing(&mut swing, &mut constraints, &mut targets);
                    run = Some((r, p, t, t));
                }
                (None, _) => {
                    flush_plant(&mut run, &mut constraints);
                    match recs[k].limb.get(eff) {
                        Some(p) => swing.push((t, *p)),
                        None => flush_swing(&mut swing, &mut constraints, &mut targets),
                    }
                }
            }
        }
        flush_plant(&mut run, &mut constraints);
        flush_swing(&mut swing, &mut constraints, &mut targets);
    }
    // Rests.
    let ids: BTreeSet<String> = recs.iter().flat_map(|r| r.rests.iter().cloned()).collect();
    for id in ids {
        let Some(g) = ctx.rests.get(&id) else { continue };
        let mut start: Option<f32> = None;
        for (i, &k) in picks.iter().enumerate() {
            let on = recs[k].rests.contains(&id);
            let t = t_of(k);
            if on && start.is_none() {
                start = Some(t);
            }
            let last = i + 1 == picks.len();
            if (!on || last) && start.is_some() {
                let a = start.take().unwrap_or(t);
                if t - a > 0.02 {
                    constraints.push(json!({ "id": format!("rest-{id}-{}", constraints.len()),
                        "spec": { "kind": "rest", "on": g.on, "offset_len": g.offset_bone_len, "radius_len": g.radius_len, "at": { "kind": "ground" } },
                        "span": { "from": at_ref(a), "to": at_ref(t) }, "blend_in": 0.0, "blend_out": 0.0, "weight": 1.0, "priority": 0, "tolerance": 0.01 }));
                }
            }
        }
    }
    let root = &stage.state().hold.realised.root;
    Ok(json!({
        "id": id, "name": id,
        "intent": { "brief": brief, "qualities": {}, "must_read": [] },
        "timing": { "beats": [ { "id": "run", "label": "run", "duration": { "kind": "fixed", "seconds": total }, "purpose": "the stage run, baked" } ],
                    "looping": false, "fps": 24.0 },
        "layers": [ { "id": "baked", "label": "stage output", "mode": "base", "level": "primary", "mask": [], "sources": [
            { "kind": "keys", "id": "baked", "tracks": Value::Object(tracks) } ] } ],
        "constraints": constraints,
        "dynamics": [],
        "policies": { "limits": [], "exceptions": [] },
        "style": { "id": "default", "values": {}, "notes": "" },
        "scene": { "id": "scene", "ground": { "kind": "flat", "height": 0 }, "surfaces": [], "targets": targets },
        "start": { "position": root.origin, "heading_deg": root.heading_deg },
        "binding": { "signature": art.signature, "proportion_key": art.proportion_key, "reference_length": art.reference_length, "requires": [] },
        "seed": 1
    }))
}

// ------------------------------------------------------------------ stage.run

fn io(e: std::io::Error, what: &Path) -> OntogenError {
    OntogenError::new("io.write_failed", format!("cannot write `{}`: {e}", what.display()))
}

fn stage_run(session: &mut Session, p: &Params) -> Result<Value> {
    let graph_path = p.need("graph")?.to_string();
    let creature = p.need("creature")?.to_string();
    let script: Vec<Timed> = match p.json("script") {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| OntogenError::new("command.invalid_param", format!("`script` is not a list of {{at, request}}: {e}")).subject("script"))?,
        None => Vec::new(),
    };
    let spec = RunSpec {
        graph: graph_path.clone(),
        creature: creature.clone(),
        start: p.str("start").unwrap_or("node:stand_idle").to_string(),
        seed: p.u64("seed").unwrap_or(7),
        scheduler: p.bool_or("scheduler", true),
        activities: p.list("activities"),
        duration_s: p.f64("duration").unwrap_or(10.0).clamp(SIM_DT as f64, 120.0),
        script,
    };
    let out_dir = PathBuf::from(p.need("out_dir")?);
    std::fs::create_dir_all(&out_dir).map_err(|e| io(e, &out_dir))?;
    let loaded = load(&graph_path)?;
    let prep = prepare(session, &creature, p.u64("tick"), analysis_options())?;
    let scene = Scene::default();
    let subj = subject(&prep);
    let l = prep.articulation.reference_length.max(1e-6);

    let wall = std::time::Instant::now();
    let mut stage = make_stage(&spec, &loaded, subj, &scene)?;
    let (recs, refused, digest) = run_script(&mut stage, &spec, 0, true)?;
    let run_ms = wall.elapsed().as_secs_f64() * 1e3;
    let events: Vec<TimedEvent> = stage.events().to_vec();
    let events_hash = thrum_gen_core::content_hash(&events)?.0;

    // Determinism: the same script on a fresh stage.
    let mut checks = Map::new();
    if p.bool_or("determinism", false) {
        let mut again = make_stage(&spec, &loaded, subj, &scene)?;
        let (_, _, d2) = run_script(&mut again, &spec, 0, false)?;
        let e2 = thrum_gen_core::content_hash(&again.events().to_vec())?.0;
        checks.insert(
            "determinism".into(),
            json!({ "digest_a": format!("{digest:016x}"), "digest_b": format!("{d2:016x}"),
            "events_a": events_hash, "events_b": e2, "identical": d2 == digest && e2 == events_hash }),
        );
    }
    // Snapshot and restore: run to the tick, snapshot, restore into a fresh stage, run on.
    if let Some(at) = p.f64("snapshot_at") {
        let k = tick_of(at);
        let mut a = make_stage(&spec, &loaded, subj, &scene)?;
        let cut = RunSpec { duration_s: k as f64 * f64::from(SIM_DT), ..spec.clone() };
        run_script(&mut a, &cut, 0, false)?;
        let snap = a.snapshot();
        let mut b = make_stage(&spec, &loaded, subj, &scene)?;
        b.restore(&snap)?;
        let (_, _, db) = run_script(&mut b, &spec, k, false)?;
        let (_, _, da) = run_script(&mut a, &spec, k, false)?;
        checks.insert(
            "snapshot_restore".into(),
            json!({ "tick": k, "bridge_in_flight": snap.state.bridge.is_some(),
            "pending": snap.state.pending.len(), "digest_continued": format!("{da:016x}"), "digest_restored": format!("{db:016x}"), "identical": da == db }),
        );
    }

    // Measures.
    let mut names = Vec::new();
    if let Some(out) = stage.output() {
        names = out.observed.landmarks.keys().cloned().collect();
    }
    let s = series(&recs, l);
    let switches = switch_measures(&recs, &s, &names, 0);
    let (slide_max, slide_at) = s.slide.iter().enumerate().fold((0.0f32, 0usize), |a, (i, x)| if x.0 > a.0 { (x.0, i) } else { a });
    let mut sorted: Vec<f32> = s.slide.iter().map(|x| x.0).collect();
    sorted.sort_by(f32::total_cmp);
    let slide_p99 = sorted.get(sorted.len().saturating_sub(1) * 99 / 100).copied().unwrap_or(0.0);
    let (dv_max, dv_tick) = window_max(&s.dv, 0, s.dv.len() as i64 - 1);
    let overlap_ticks: Vec<Value> =
        recs.iter().filter(|r| !r.overlaps.is_empty()).take(12).map(|r| json!({ "tick": r.frame.tick, "overlaps": r.overlaps })).collect();
    let overlap_count = recs.iter().filter(|r| !r.overlaps.is_empty()).count();
    let traces: Vec<String> = p.list("trace").unwrap_or_else(|| vec!["body:squash".into(), "torso:bend".into(), "head:yaw".into(), "tail:sway".into()]);
    let trace_idx: Vec<(String, usize)> = traces.iter().filter_map(|t| stage.channel_names().iter().position(|n| n == t).map(|i| (t.clone(), i))).collect();

    // Timelines.
    let posture_tl: Vec<Value> = segments(&recs, |r| Some((r.frame.posture.clone(), r.frame.inside, r.frame.hold.clone())))
        .into_iter()
        .map(|(a, b, (p, i, h))| json!({ "from_tick": a, "to_tick": b, "posture": p, "inside": i, "hold": h }))
        .collect();
    let mut layer_nodes: BTreeSet<String> = BTreeSet::new();
    for r in &recs {
        for a in r.frame.active.iter().skip(1) {
            layer_nodes.insert(a.node.clone());
        }
    }
    let active_tl: Vec<Value> = layer_nodes
        .iter()
        .flat_map(|n| {
            segments(&recs, |r| active_of(r, n).map(|v| v.suspended.join(",")))
                .into_iter()
                .map(|(a, b, susp)| json!({ "node": n, "from_tick": a, "to_tick": b, "suspended": susp }))
                .collect::<Vec<_>>()
        })
        .collect();
    let state = stage.state();
    let requests: Vec<Value> = state
        .outcomes
        .iter()
        .map(|o| {
            json!({ "request": o.request, "node": o.node, "origin": o.origin, "outcome": o.outcome, "arrival_tick": o.arrival_tick,
                "latency_ticks": o.started_tick.map(|s| s - o.arrival_tick), "started_tick": o.started_tick, "arrived_tick": o.arrived_tick,
                "ended_tick": o.ended_tick, "via": o.via,
                "reasons": o.reasons.iter().take(6).map(|r| json!({ "code": r.code, "element": r.element, "detail": r.detail, "shortfall_len": r.shortfall_len })).collect::<Vec<_>>() })
        })
        .collect();
    let bridges: Vec<Value> = state
        .bridges
        .iter()
        .map(|b| json!({ "tick": b.tick, "request": b.request, "relationship": b.relationship, "variant": b.variant, "destination": b.destination,
            "purpose": b.purpose, "start_class": b.start_class, "start": b.start_summary, "duration_s": b.duration_s,
            "phases": b.phases.iter().map(|ph| json!({ "phase": ph.phase, "act": ph.act, "from_s": ph.from_s, "to_s": ph.to_s, "skipped": ph.skipped })).collect::<Vec<_>>(),
            "considered_before": b.considered }))
        .collect();
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for e in &events {
        *counts.entry(e.event.kind()).or_insert(0) += 1;
    }
    let last = recs.last().map(|r| &r.frame);

    // Files.
    let events_path = out_dir.join("events.json");
    let log = json!({
        "events": events, "requests": requests, "bridges": bridges, "posture_timeline": posture_tl, "active_timeline": active_tl,
        "switches": switches, "clocks": clock_measures(&recs),
        "traces": trace_idx.iter().map(|(n, i)| (n.clone(), json!(recs.iter().map(|r| r.values[*i]).collect::<Vec<_>>()))).collect::<Map<String, Value>>(),
        "frames": recs.iter().map(|r| json!({ "tick": r.frame.tick, "hold": r.frame.hold, "posture": r.frame.posture, "inside": r.frame.inside,
            "bridge": r.frame.bridge.as_ref().map(|b| json!({ "relationship": b.relationship, "phases": b.phases, "progress": b.progress })), "hold_misses": r.frame.hold_misses,
            "active": r.frame.active.iter().map(|a| json!({ "node": a.node, "clock_s": a.clock_s, "local_s": a.local_s, "beat": a.beat, "suspended": a.suspended })).collect::<Vec<_>>(),
            "dv": s.dv.get((r.frame.tick) as usize), "dv_landmark": s.dv_at.get(r.frame.tick as usize).and_then(|i| names.get(*i)), "slide": s.slide.get(r.frame.tick as usize).map(|x| x.0) })).collect::<Vec<_>>(),
    });
    std::fs::write(&events_path, serde_json::to_string(&tidy(log))?).map_err(|e| io(e, &events_path))?;
    // Per tick and support: the contact phase, where the solved contact is and where the plant wants it.
    let contacts_doc = json!({
        "support_order": recs.first().map(|r| r.contacts.iter().map(|c| c.0.clone()).collect::<Vec<_>>()).unwrap_or_default(),
        "ticks": recs.iter().map(|r| r.contacts.iter().map(|c| json!([format!("{:?}", c.1), c.2, c.3, c.4])).collect::<Vec<_>>()).collect::<Vec<_>>(),
    });
    let contacts_path = out_dir.join("contacts.json");
    std::fs::write(&contacts_path, serde_json::to_string(&tidy(contacts_doc))?).map_err(|e| io(e, &contacts_path))?;
    std::fs::write(out_dir.join("script.json"), serde_json::to_string_pretty(&spec)?).map_err(|e| io(e, &out_dir))?;
    let mut files = Map::new();
    files.insert("events".into(), json!(events_path.display().to_string()));
    if p.bool_or("bake", true) && !recs.is_empty() {
        let doc = bake(&stage, &recs, p.u64("bake_every").unwrap_or(2) as usize, "stage-run", &format!("stage run of `{}`", out_dir.display()))?;
        let perf: thrum_gen_motion::Performance = thrum_gen_motion::from_value(doc)?;
        let path = out_dir.join("run.motion.json");
        write_doc(&path.display().to_string(), &PerformanceDocument::new(perf, EVAL_VERSION))?;
        files.insert("performance".into(), json!(path.display().to_string()));
    }
    if p.bool_or("lanes", true) {
        let path = out_dir.join("lanes.png");
        lanes_image(&recs, &events, &spec.script, &path)?;
        files.insert("lanes".into(), json!(path.display().to_string()));
    }

    let mut result = Map::new();
    result.insert(
        "summary".into(),
        json!({
            "duration_s": spec.duration_s, "ticks": recs.len(), "digest": format!("{digest:016x}"), "events_hash": events_hash,
            "final_hold": last.map(|f| f.hold.clone()), "final_posture": last.map(|f| f.posture.clone()), "final_inside": last.map(|f| f.inside),
            "final_class": last.map(|f| f.class), "final_hold_misses": last.map(|f| f.hold_misses.clone()), "event_counts": counts, "bridges": state.bridges.len(), "run_ms": run_ms,
            "unbound": stage.unbound(),
        }),
    );
    result.insert("checks".into(), Value::Object(checks));
    result.insert(
        "measures".into(),
        json!({
            "planted_slide_max_L_per_s": slide_max, "planted_slide_max_at": { "tick": slide_at, "support": s.slide.get(slide_at).map(|x| x.1.clone()) },
            "planted_slide_p99_L_per_s": slide_p99,
            "velocity_jump_max_L_per_s": dv_max, "velocity_jump_max_tick": dv_tick,
            "exclusive_overlap_ticks": overlap_count, "exclusive_overlaps": overlap_ticks,
            "clocks": clock_measures(&recs),
            "switches": switches.iter().take(60).cloned().collect::<Vec<_>>(),
        }),
    );
    result.insert("requests".into(), json!(requests));
    result.insert("refused_at_submission".into(), json!(refused));
    result.insert("bridges".into(), json!(bridges));
    result.insert("posture_timeline".into(), json!(posture_tl));
    result.insert("active_timeline".into(), json!(active_tl));
    result.insert("events".into(), json!(events.iter().take(MAX_EVENTS_INLINE).map(|e| json!({ "tick": e.tick, "event": e.event })).collect::<Vec<_>>()));
    result.insert("files".into(), Value::Object(files));
    if !loaded.hashes.is_empty() {
        result.insert("template_hashes".into(), json!(loaded.hashes));
    }
    Ok(tidy(Value::Object(result)))
}

// ------------------------------------------------------------------ stage.explain

fn stage_explain(session: &mut Session, p: &Params) -> Result<Value> {
    let at = p.need("state")?.to_string();
    let request: StageRequest = match (p.json("request"), p.str("node")) {
        (Some(v), _) => {
            serde_json::from_value(v.clone()).map_err(|e| OntogenError::new("command.invalid_param", format!("`request`: {e}")).subject("request"))?
        }
        (None, Some(n)) => StageRequest::node("explain", n),
        (None, None) => return Err(OntogenError::new("command.missing_param", "give `request` or `node`").subject("node")),
    };
    let (spec, tick) = if let Some(id) = at.strip_prefix("posture:") {
        let spec = RunSpec {
            graph: p.need("graph")?.to_string(),
            creature: p.need("creature")?.to_string(),
            start: format!("posture:{id}"),
            seed: 7,
            scheduler: false,
            activities: None,
            duration_s: 0.0,
            script: Vec::new(),
        };
        (spec, 1u64)
    } else if let Some(rest) = at.strip_prefix("run:") {
        let (dir, t) = rest.rsplit_once('@').ok_or_else(|| OntogenError::new("command.invalid_param", "`run:<dir>@<seconds>`").subject("state"))?;
        let t: f64 = t.parse().map_err(|_| OntogenError::new("command.invalid_param", format!("`{t}` is not seconds")).subject("state"))?;
        let text = std::fs::read_to_string(Path::new(dir).join("script.json"))
            .map_err(|e| OntogenError::new("io.read_failed", format!("no `script.json` in `{dir}`: {e}")))?;
        let spec: RunSpec = serde_json::from_str(&text)?;
        (spec, tick_of(t).max(1))
    } else {
        return Err(OntogenError::new("command.invalid_param", format!("`{at}` is neither `posture:<id>` nor `run:<dir>@<seconds>`")).subject("state"));
    };
    let loaded = load(&spec.graph)?;
    let prep = prepare(session, &spec.creature, p.u64("tick"), analysis_options())?;
    let scene = Scene::default();
    let subj = subject(&prep);
    let mut stage = make_stage(&spec, &loaded, subj, &scene)?;
    let cut = RunSpec { duration_s: tick as f64 * f64::from(SIM_DT), ..spec.clone() };
    run_script(&mut stage, &cut, 0, false)?;
    let st = stage.state();
    let state = json!({
        "tick": st.tick, "hold": st.hold.node, "hold_posture": st.hold.realised.posture,
        "measured": st.posture, "bridge": st.bridge.as_ref().map(|b| json!({ "relationship": b.relationship, "progress": b.local_ticks as f32 / b.duration_ticks.max(1) as f32 })),
        "activities": st.activities.iter().map(|a| json!({ "node": a.node, "suspended": a.causes })).collect::<Vec<_>>(),
        "actions": st.actions.iter().map(|a| json!({ "node": a.node, "stage": a.stage, "beat": a.beat })).collect::<Vec<_>>(),
    });
    let explained = stage.explain(&request)?;
    Ok(tidy(json!({ "state": state, "candidate": explained })))
}

// ------------------------------------------------------------------ registry

pub(super) fn specs() -> Vec<CommandSpec> {
    let mut run: Vec<ParamSpec> = vec![req("graph", Ty::Path, "Performance graph document (`*.graph.json`); node templates are read relative to it.")];
    run.extend(creature_params(true));
    run.extend([
        opt("script", Ty::Json, "Timed requests: `[{\"at\": seconds, \"request\": StageRequest}]` (docs/stage.md section 2.4)."),
        def("duration", Ty::F64, "10", "Seconds to run."),
        def("start", Ty::Str, "node:stand_idle", "`node:<hold id>` or `posture:<id>`."),
        def("seed", Ty::U64, "7", "Stage seed (the idle scheduler's draws)."),
        def("scheduler", Ty::Bool, "true", "Run the idle scheduler."),
        opt("activities", Ty::List, "Activities started at tick 0 (default: every activity with no schedule and no `serves`)."),
        req("out_dir", Ty::Path, "Directory for `run.motion.json`, `events.json`, `lanes.png` and `script.json`."),
        def("bake", Ty::Bool, "true", "Write the run as a baked performance."),
        def("bake_every", Ty::U64, "2", "Ticks between baked keys (2: 60 Hz)."),
        def("lanes", Ty::Bool, "true", "Write the lanes image."),
        def("determinism", Ty::Bool, "false", "Run the script a second time on a fresh stage and compare digests and event logs."),
        opt("snapshot_at", Ty::F64, "Also snapshot at this time, restore into a fresh stage, run on and compare digests."),
        opt("trace", Ty::List, "Channels whose composed value per tick goes into `events.json` (default body:squash, torso:bend, head:yaw, tail:sway)."),
    ]);
    let mut explain: Vec<ParamSpec> = vec![opt("graph", Ty::Path, "Graph document (for `posture:`).")];
    explain.extend(creature_params(false));
    explain.extend([
        req("state", Ty::Str, "`posture:<id>` (a stage started there), or `run:<dir>@<seconds>` (a `stage.run` directory replayed to that time)."),
        opt("node", Ty::Str, "The candidate node (a plain start request)."),
        opt("request", Ty::Json, "The candidate as a full StageRequest."),
    ]);
    vec![
        CommandSpec::new(
            "stage.run",
            "Run the graph runtime (the Stage) on a creature for a script of timed requests: holds, concurrent activities on their own clocks, actions with accommodation, reactions that pre-empt, bridges synthesized from the captured state, interruption by the tables, the idle scheduler. Writes the run as a baked performance, the event log and a lanes image, and reports per-request outcomes and latencies, the bridges, the posture and active set over time, and boundary measures at every switch.",
            run,
            "`summary`, `checks` (determinism, snapshot_restore), `measures` (planted slide, velocity jumps, exclusive overlaps, clocks, switches), `requests`, `bridges`, `posture_timeline`, `active_timeline`, `events`, `files`.",
            stage_run,
        ),
        CommandSpec::new(
            "stage.explain",
            "For a state (a stage started in a posture, or a stage.run directory replayed to a time) and a candidate node: the compatibility verdict against the whole active set with the claims that decide it, whether its `holds` is true, and what the Stage would do (compose, yield, accommodate, a continuous adoption, a bridge through which relationship, or unsupported with reasons).",
            explain,
            "`state` (hold, measured posture, bridge, activities, actions), `candidate` (node, verdict, deciding_claims, active_claims, would).",
            stage_explain,
        ),
    ]
}
