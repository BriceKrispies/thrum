//! Running a performer: the tick loop, what is recorded while it runs and the measures read off
//! the record. `perform.run` and `perform.demo` both drive it; the images are in `perform_draw`.

use super::motion_compose::rms_rotation_deg;
use super::motion_render::matrix_of;
use super::motion_render::transform_point;
use super::pose_support::Prepared;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_behaviour::Performer;
use thrum_gen_behaviour::{frame_digest, Intended, LiveInputs, PerformerEvent, PerformerState, PhaseKind, Plan, SIM_DT};
use thrum_gen_core::Result;
use thrum_gen_intent::{Intention, Posture};
use thrum_gen_motion::{Scene, Slot};
use thrum_gen_perform::{ContactPhase, Frame};
use thrum_gen_rig::landmark_positions;

/// Simulation ticks per second.
pub(crate) fn tick_rate() -> u64 {
    (1.0 / SIM_DT).round() as u64
}

/// The tick a time in seconds falls on: `round(t * rate)`, half away from zero.
pub(crate) fn tick_of(t: f32) -> u64 {
    (t * tick_rate() as f32).round().max(0.0) as u64
}

/// Seconds at a tick.
pub(crate) fn secs(tick: u64) -> f32 {
    tick as f32 / tick_rate() as f32
}

/// Live target positions over time: each entry replaces the positions of the names it lists.
#[derive(Clone, Debug, Default)]
pub(crate) struct LiveScript {
    entries: Vec<(u64, BTreeMap<String, [f32; 3]>)>,
    next: usize,
    now: BTreeMap<String, [f32; 3]>,
}

impl LiveScript {
    pub fn new(mut entries: Vec<(u64, BTreeMap<String, [f32; 3]>)>) -> LiveScript {
        entries.sort_by_key(|e| e.0);
        LiveScript { entries, next: 0, now: BTreeMap::new() }
    }

    /// The positions in force at `tick`; ticks are asked in increasing order.
    pub fn at(&mut self, tick: u64) -> &BTreeMap<String, [f32; 3]> {
        while self.next < self.entries.len() && self.entries[self.next].0 <= tick {
            for (k, v) in &self.entries[self.next].1 {
                self.now.insert(k.clone(), *v);
            }
            self.next += 1;
        }
        &self.now
    }
}

/// One stored frame of a run, at the rate the images use.
#[derive(Clone)]
pub(crate) struct Sample {
    pub t: f32,
    pub frame: Frame,
    /// Planted support effectors.
    pub planted: Vec<String>,
    pub live: BTreeMap<String, [f32; 3]>,
    pub capability: Option<String>,
    pub phase: Option<PhaseKind>,
    pub posture: Posture,
    pub moving: bool,
    /// World positions of the landmarks asked for.
    pub landmarks: BTreeMap<String, [f32; 3]>,
}

impl Sample {
    pub fn root(&self) -> [f32; 3] {
        self.frame.root.translation
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TimedEvent {
    pub t: f32,
    pub event: PerformerEvent,
}

#[derive(Clone, Debug)]
pub(crate) struct Footfall {
    pub t: f32,
    pub effector: String,
    pub position: [f32; 3],
}

/// Mechanical findings read off every tick of a run.
#[derive(Clone, Debug, Default)]
pub(crate) struct Mechanics {
    /// Largest horizontal root speed, metres per second, and when.
    pub peak_speed: (f32, f32),
    /// Largest change of root speed between two ticks, metres per second squared, and when.
    pub peak_accel: (f32, f32),
    /// Largest rms bone rotation change between two ticks, degrees, and when.
    pub peak_pose_step: (f32, f32, Option<String>),
    /// The same, leaving out the first tick of each body transition (a declared join).
    pub peak_pose_step_excl: (f32, f32, Option<String>),
    /// Times of ticks whose pose step exceeds [`POP_DEG`].
    pub pose_pops: Vec<f32>,
    /// Times of ticks whose root moved more than [`POP_ROOT_L`] reference lengths.
    pub root_pops: Vec<f32>,
    /// Largest drift of a planted contact point in one tick, metres.
    pub slide_step_max: f32,
    /// When and on which effector that drift happened.
    pub slide_at: Option<(f32, String)>,
    /// When and on which effector the deepest ground penetration happened.
    pub below_at: Option<(f32, String)>,
    /// Summed drift of planted contact points, metres.
    pub slide_total: f32,
    /// Ticks with at least one planted contact point.
    pub planted_ticks: u64,
    /// Deepest a contact point went below the ground, metres.
    pub below_ground_max: f32,
    /// Highest a planted contact point stood above the ground, metres.
    pub planted_above_max: f32,
    /// Ticks with a contact point more than 1% of a reference length below the ground.
    pub below_ground_ticks: u64,
}

/// A pose step above this many degrees (rms over bones) in one tick is a pop.
pub(crate) const POP_DEG: f32 = 5.0;
/// A root move above this many reference lengths in one tick is a pop.
pub(crate) const POP_ROOT_L: f32 = 0.05;

/// What a run recorded.
pub(crate) struct Recorder {
    pub events: Vec<TimedEvent>,
    /// Every intention sent, when.
    pub intentions: Vec<(f32, Intention)>,
    pub plans: Vec<Value>,
    pub samples: Vec<Sample>,
    pub state_log: Vec<Value>,
    pub footfalls: Vec<Footfall>,
    /// Capabilities that performed an intention, in order of first appearance.
    pub served_by: BTreeMap<String, Vec<String>>,
    /// Body-slot holds of intentions: (from, to) seconds.
    pub holds: Vec<(f32, f32)>,
    pub mech: Mechanics,
    pub digest: u64,
    pub ticks: u64,
    pub final_state: Option<PerformerState>,
    pub ref_len: f32,
    hold_from: Option<f32>,
}

impl Recorder {
    pub fn new(ref_len: f32) -> Recorder {
        Recorder {
            events: Vec::new(),
            intentions: Vec::new(),
            plans: Vec::new(),
            samples: Vec::new(),
            state_log: Vec::new(),
            footfalls: Vec::new(),
            served_by: BTreeMap::new(),
            holds: Vec::new(),
            mech: Mechanics::default(),
            digest: 0xcbf2_9ce4_8422_2325,
            ticks: 0,
            final_state: None,
            ref_len,
            hold_from: None,
        }
    }

    /// Record an intention and what the performer made of it.
    pub fn note_intention(&mut self, t: f32, i: &Intention, outcome: &Intended) {
        self.intentions.push((t, i.clone()));
        let (verb, plan, reasons): (&str, Option<&Plan>, Option<&Vec<thrum_gen_intent::Reason>>) = match outcome {
            Intended::Planned(p) => ("planned", Some(p), None),
            Intended::Amended(p) => ("amended", Some(p), None),
            Intended::Duplicate => ("duplicate", None, None),
            Intended::Unserved(u) => ("unserved", None, Some(&u.reasons)),
        };
        self.plans.push(json!({
            "t": t, "intention": i.id, "kind": i.kind, "outcome": verb,
            "served": plan.is_some(),
            "plan": plan.map(|p| serde_json::to_value(p).unwrap_or(Value::Null)),
            "reasons": reasons,
            "chain": i.chain().iter().skip(1).map(|l| l.id.as_str()).collect::<Vec<_>>(),
        }));
    }

    /// The horizontal path of the stored samples.
    pub fn path_length(&self) -> f32 {
        self.samples.windows(2).map(|w| horizontal(w[0].root(), w[1].root())).sum()
    }

    /// Horizontal speed between neighbouring samples, with the time of the later one.
    pub fn speeds(&self) -> Vec<(f32, f32)> {
        self.samples.windows(2).map(|w| (w[1].t, horizontal(w[0].root(), w[1].root()) / (w[1].t - w[0].t).max(1e-6))).collect()
    }
}

pub(crate) fn horizontal(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn fold(h: u64, d: u64) -> u64 {
    (h.rotate_left(5) ^ d).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// How a run is stepped and what it keeps.
pub(crate) struct LoopSpec {
    pub ticks: u64,
    pub frames_fps: f32,
    pub state_every: f32,
    /// Landmarks traced in every stored sample (world positions).
    pub landmarks: Vec<String>,
    pub scene: Scene,
}

const SLOTS: [Slot; 4] = [Slot::Body, Slot::Attention, Slot::Expression, Slot::Reflex];

/// Step `performer` for `spec.ticks` ticks. Before tick `k`, `before` runs (it sends the
/// intentions due), then the live targets in force are given to the tick.
pub(crate) fn run_loop(
    performer: &mut Performer,
    prep: &Prepared,
    spec: &LoopSpec,
    live: &mut LiveScript,
    rec: &mut Recorder,
    before: &mut dyn FnMut(u64, &mut Performer, &mut Recorder) -> Result<()>,
) -> Result<()> {
    let rate = tick_rate();
    let stride = ((rate as f32 / spec.frames_fps.max(1.0)).round() as u64).max(1);
    let state_stride = ((spec.state_every * rate as f32).round() as u64).max(1);
    let l = rec.ref_len.max(1e-3);
    let rig = &prep.art.geometry.rig;
    let mut prev: Option<Frame> = None;
    let mut prev_speed = 0.0f32;
    let mut prev_phase: BTreeMap<String, (ContactPhase, [f32; 3])> = BTreeMap::new();
    let mut last_log: Option<(Option<String>, Option<PhaseKind>)> = None;
    for k in 0..spec.ticks {
        before(k, performer, rec)?;
        let positions = live.at(k).clone();
        let live_in = LiveInputs { targets: positions.clone() };
        let out = performer.tick(SIM_DT, &live_in)?;
        let t = secs(performer.clock());
        for e in out.events {
            rec.events.push(TimedEvent { t, event: e });
        }
        rec.digest = fold(rec.digest, frame_digest(&out.frame));
        rec.ticks += 1;
        let view = performer.slot_view(Slot::Body);
        let mut note_served = |id: &str, cap: &str, auto: bool| {
            if auto {
                return;
            }
            let list = rec.served_by.entry(id.to_string()).or_default();
            if list.last().map(String::as_str) != Some(cap) && !list.iter().any(|c| c == cap) {
                list.push(cap.to_string());
            }
        };
        for slot in SLOTS {
            if let Some(v) = performer.slot_view(slot) {
                note_served(&v.intention, &v.capability, v.auto);
            }
        }
        // Holds of the body slot, for intentions only.
        let holding = view.as_ref().is_some_and(|v| v.phase == PhaseKind::Holding && !v.auto);
        match (holding, rec.hold_from) {
            (true, None) => rec.hold_from = Some(t),
            (false, Some(from)) => {
                rec.holds.push((from, t));
                rec.hold_from = None;
            }
            _ => {}
        }
        // Contacts: footfalls, slide, ground.
        let contacts = performer.contacts();
        let mut any_planted = false;
        let mut planted = Vec::new();
        for (name, phase, pos) in &contacts {
            let ground = spec.scene.height(pos[0], pos[2]);
            let above = pos[1] - ground;
            if above < -0.01 * l {
                rec.mech.below_ground_ticks += 1;
            }
            if -above > rec.mech.below_ground_max {
                rec.mech.below_ground_max = -above;
                rec.mech.below_at = Some((t, name.clone()));
            }
            if *phase == ContactPhase::Planted {
                any_planted = true;
                planted.push(name.clone());
                rec.mech.planted_above_max = rec.mech.planted_above_max.max(above);
            }
            match prev_phase.get(name) {
                Some((ContactPhase::Planted, before_pos)) if *phase == ContactPhase::Planted => {
                    let d = dist3(*before_pos, *pos);
                    if d > rec.mech.slide_step_max {
                        rec.mech.slide_step_max = d;
                        rec.mech.slide_at = Some((t, name.clone()));
                    }
                    rec.mech.slide_total += d;
                }
                Some((p, _)) if *p != ContactPhase::Planted && *phase == ContactPhase::Planted => {
                    rec.footfalls.push(Footfall { t, effector: name.clone(), position: *pos });
                }
                None if *phase == ContactPhase::Planted => rec.footfalls.push(Footfall { t, effector: name.clone(), position: *pos }),
                _ => {}
            }
            prev_phase.insert(name.clone(), (*phase, *pos));
        }
        if any_planted {
            rec.mech.planted_ticks += 1;
        }
        let now = (view.as_ref().map(|v| v.capability.clone()), view.as_ref().map(|v| v.phase));
        let first_of_transition = now.1 == Some(PhaseKind::Transition) && last_log.as_ref().map(|l| l.1) != Some(Some(PhaseKind::Transition));
        // Pops between two ticks.
        if let Some(p) = &prev {
            let jump = dist3(p.root.translation, out.frame.root.translation);
            let speed = horizontal(p.root.translation, out.frame.root.translation) / SIM_DT;
            if speed > rec.mech.peak_speed.0 {
                rec.mech.peak_speed = (speed, t);
            }
            let accel = (speed - prev_speed).abs() / SIM_DT;
            if accel > rec.mech.peak_accel.0 {
                rec.mech.peak_accel = (accel, t);
            }
            prev_speed = speed;
            if jump > POP_ROOT_L * l {
                rec.mech.root_pops.push(t);
            }
            let step = rms_rotation_deg(&p.pose, &out.frame.pose);
            if step > rec.mech.peak_pose_step.0 {
                rec.mech.peak_pose_step = (step, t, view.as_ref().map(|v| v.capability.clone()));
            }
            if !first_of_transition && step > rec.mech.peak_pose_step_excl.0 {
                rec.mech.peak_pose_step_excl = (step, t, view.as_ref().map(|v| v.capability.clone()));
            }
            if step > POP_DEG {
                rec.mech.pose_pops.push(t);
            }
        }
        // The log of what the body is doing, at changes and at the state rate.
        if k % state_stride == 0 || last_log.as_ref() != Some(&now) {
            rec.state_log.push(json!({
                "t": t, "posture": out.state.posture, "motion": out.state.motion,
                "intention": view.as_ref().map(|v| v.intention.clone()), "capability": now.0, "phase": now.1,
            }));
        }
        last_log = Some(now);
        if k % stride == 0 || k + 1 == spec.ticks {
            let model = matrix_of(&out.frame.root);
            let lm = landmark_positions(&prep.articulation, rig, &out.frame.pose);
            let landmarks = spec.landmarks.iter().filter_map(|n| lm.get(n).map(|q| (n.clone(), transform_point(&model, *q)))).collect();
            rec.samples.push(Sample {
                t,
                frame: out.frame.clone(),
                planted,
                live: positions,
                capability: view.as_ref().map(|v| v.capability.clone()),
                phase: view.as_ref().map(|v| v.phase),
                posture: out.state.posture,
                moving: out.state.motion == thrum_gen_behaviour::Motion::Moving,
                landmarks,
            });
        }
        prev = Some(out.frame);
        rec.final_state = Some(out.state);
    }
    if let Some(from) = rec.hold_from.take() {
        rec.holds.push((from, secs(performer.clock())));
    }
    Ok(())
}

fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

// ------------------------------------------------------------------ output

pub(crate) fn event_json(e: &TimedEvent) -> Value {
    let mut v = serde_json::to_value(&e.event).unwrap_or(Value::Null);
    v["t"] = json!(e.t);
    v
}

fn first_times(times: &[f32], n: usize) -> Value {
    json!(times.iter().take(n).collect::<Vec<_>>())
}

/// The mechanical findings of a run.
pub(crate) fn mechanics_json(rec: &Recorder) -> Value {
    let m = &rec.mech;
    let l = rec.ref_len.max(1e-3);
    json!({
        "peak_root_speed_m_s": { "value": m.peak_speed.0, "t": m.peak_speed.1, "L_s": m.peak_speed.0 / l },
        "peak_root_accel_m_s2": { "value": m.peak_accel.0, "t": m.peak_accel.1, "L_s2": m.peak_accel.0 / l },
        "pose_step_deg": { "peak": m.peak_pose_step.0, "peak_excluding_transition_start": { "value": m.peak_pose_step_excl.0, "t": m.peak_pose_step_excl.1, "capability": m.peak_pose_step_excl.2 }, "t": m.peak_pose_step.1, "capability": m.peak_pose_step.2, "pop_threshold": POP_DEG,
            "pops": m.pose_pops.len(), "first": first_times(&m.pose_pops, 5) },
        "root_jumps": { "threshold_L": POP_ROOT_L, "count": m.root_pops.len(), "first": first_times(&m.root_pops, 5) },
        "slide": { "planted_ticks": m.planted_ticks, "step_max_m": m.slide_step_max, "at": m.slide_at, "total_m": m.slide_total },
        "ground": { "deepest_below_m": m.below_ground_max, "at": m.below_at, "ticks_below_1pct_L": m.below_ground_ticks, "planted_highest_above_m": m.planted_above_max },
        "footfalls": rec.footfalls.len(),
    })
}

/// Root samples once a second.
pub(crate) fn root_samples(rec: &Recorder, every: f32) -> Vec<Value> {
    let mut out = Vec::new();
    let mut next = 0.0f32;
    let speeds = rec.speeds();
    for (i, s) in rec.samples.iter().enumerate() {
        if s.t + 1e-4 >= next {
            let heading = super::motion_render::heading_deg(&s.frame.root);
            let speed = i.checked_sub(1).and_then(|k| speeds.get(k)).map(|v| v.1);
            out.push(json!({ "t": s.t, "position": s.root(), "heading_deg": heading, "speed_m_s": speed, "posture": s.posture,
                "moving": s.moving, "capability": s.capability, "phase": s.phase }));
            next = ((s.t + 1e-4) / every).floor() * every + every;
        }
    }
    out
}

/// `{from, to}` pairs as the events of an intention: the time of its first `started` event.
pub(crate) fn started_at(rec: &Recorder, id: &str) -> Option<f32> {
    rec.events.iter().find(|e| matches!(&e.event, PerformerEvent::Started { intention } if intention == id)).map(|e| e.t)
}

/// A fixed 16-digit hex digest.
pub(crate) fn digest_hex(d: u64) -> String {
    format!("{d:016x}")
}

// ------------------------------------------------------------------ measures

/// What differs between two creatures given the same mind, read off their records. `object` is the
/// target the mind watches and `moved_at` the time it moves.
pub(crate) fn measures(rec: &Recorder, object: &str, moved_at: f32, radius: f32) -> Value {
    let l = rec.ref_len.max(1e-3);
    let speeds = rec.speeds();
    let path = rec.path_length();
    let duration = rec.samples.last().map_or(0.0, |s| s.t);
    let moving: Vec<f32> = speeds.iter().map(|s| s.1).filter(|v| *v > 0.05 * l).collect();
    let dist = |s: &Sample| s.live.get(object).map(|o| horizontal(s.root(), *o));
    let first = rec.samples.first();
    let d0 = first.and_then(dist);
    let first_approach = d0.and_then(|d0| rec.samples.iter().find(|s| dist(s).is_some_and(|d| d0 - d > 0.25 * l)).map(|s| s.t));
    let at_move = rec.samples.iter().find(|s| s.t >= moved_at).and_then(dist);
    let retreat = at_move.map(|d| rec.samples.iter().filter(|s| s.t >= moved_at).filter_map(dist).fold(0.0f32, f32::max) - d);
    let retreat_start = at_move.and_then(|d| {
        let mut least = d;
        for s in rec.samples.iter().filter(|s| s.t >= moved_at) {
            let Some(now) = dist(s) else { continue };
            least = least.min(now);
            if now > least + 0.1 * l {
                return Some(s.t - moved_at);
            }
        }
        None
    });
    let before_move: Vec<f32> = rec.samples.iter().filter(|s| s.t < moved_at).filter_map(dist).collect();
    let stand_off = before_move.iter().copied().fold(f32::INFINITY, f32::min);
    let mut strides: Vec<f32> = Vec::new();
    let mut last_by: BTreeMap<&str, (f32, [f32; 3])> = BTreeMap::new();
    for f in &rec.footfalls {
        if let Some((t0, p0)) = last_by.get(f.effector.as_str()) {
            let d = horizontal(*p0, f.position);
            if f.t - t0 < 1.0 && d > 0.1 * l {
                strides.push(d);
            }
        }
        last_by.insert(f.effector.as_str(), (f.t, f.position));
    }
    let stride = (!strides.is_empty()).then(|| strides.iter().sum::<f32>() / strides.len() as f32);
    let min_dist = rec.samples.iter().filter_map(dist).fold(f32::INFINITY, f32::min);
    let heads: Vec<f32> = rec.samples.iter().filter_map(|s| s.landmarks.get("head").map(|h| h[1] - s.frame.root.translation[1])).collect();
    let mean_head = (!heads.is_empty()).then(|| heads.iter().sum::<f32>() / heads.len() as f32);
    let peak_after = speeds.iter().filter(|s| s.0 >= moved_at).map(|s| s.1).fold(0.0f32, f32::max);
    let hold_total: f32 = rec.holds.iter().map(|h| h.1 - h.0).sum();
    let reached = rec
        .events
        .iter()
        .find(|e| matches!(e.event, PerformerEvent::Reached { .. }))
        .and_then(|e| rec.samples.iter().find(|s| s.t >= e.t).and_then(dist).map(|d| (e.t, d)));
    json!({
        "path_length_m": path,
        "mean_speed_m_s": if duration > 0.0 { path / duration } else { 0.0 },
        "mean_moving_speed_m_s": if moving.is_empty() { 0.0 } else { moving.iter().sum::<f32>() / moving.len() as f32 },
        "peak_speed_after_event_m_s": peak_after,
        "mean_head_height_m": mean_head,
        "mean_head_height_L": mean_head.map(|h| h / l),
        "time_to_first_approach_s": first_approach,
        "retreat_distance_m": retreat,
        "time_to_retreat_start_s": retreat_start,
        "stride_length_m": stride,
        "stride_length_L": stride.map(|s| s / l),
        "stand_off_m": if stand_off.is_finite() { json!(stand_off) } else { Value::Null },
        "stand_off_surface_L": if stand_off.is_finite() { json!((stand_off - radius) / l) } else { Value::Null },
        "min_distance_to_object_m": if min_dist.is_finite() { json!(min_dist) } else { Value::Null },
        "first_reached": reached.map(|(t, d)| json!({ "t": t, "distance_m": d })),
        "holds": { "count": rec.holds.len(), "total_s": hold_total },
        "transitions": rec.state_log.iter().filter(|r| r["phase"] == "transition").count(),
    })
}
