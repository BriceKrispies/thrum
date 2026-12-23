//! The `supports` strategy (docs/motion-relationships.md section 5.2): a choreography of phases
//! lowered to an ordinary performance. Phase times come from the timing graph, each act becomes
//! channel tracks, steps, plants and rests, and the result starts from the captured state.
//!
//! Lowering table (act: what it becomes in the performance):
//!
//! | act | lowering |
//! |---|---|
//! | `anticipate` | `body:move.y` rises and returns, `body:pitch` tips toward the head and returns |
//! | `shift_weight` | `body:move.x` and `body:move.z` move the centre of mass toward the centroid of the `onto` contacts |
//! | `feet` | one `steps` entry per support (stagger, lift, drag, ending planted or resting), the foot's `pitch` and `swivel` follow the swing |
//! | `move_body` | `body:move.*`, `body:roll` to the destination; `body:pitch` leads or lags by `lead` |
//! | `pivot` | `body:pitch` and `body:roll` to the destination while the rests hold the patches on the ground |
//! | `rest` / `unrest` | a `rest` constraint from the phase start to the end, or closed at the phase |
//! | `shape` | every channel of each chain from its value to the destination, with delay, overshoot and settle |
//! | `settle` | a damped dip and return of `body:move.y` after the destination is reached |
//! | `hold` | nothing; the phase takes its time |
//!
//! | `release` | the support's stance ends in a zero-length step and its effector rises to the free pose |
//! | `rock` | `attitude:shift` alternates, the unloaded hind support advances one step per half cycle |
//! | `slide` | the selected supports drag to the target (a `drag` step) |
//! | `fold` / `unfold` | the support is released, its effector channels move toward the destination's (or to the reach ratio asked for) |
//! | `turn` | `root:heading` to the target, every support steps to its rest place under the turned root |
//! | `follow` | a follower element over the phase |
//! | `reach` | the support is released and a `reach` constraint holds the effector on the target |
//! | `perform` | the layers of a performance file, times mapped into the phase |
//!
//! `stop` is not lowered by this strategy (it needs the locomotion planner's stop) and is named in the report.

use crate::capture::{capture, expanded_channels, observe_channels, state_of_realised, PhysicalState, StateOrigin};
use crate::context::{support_indices, RelateContext};
use crate::measure::RootFrame;
use crate::realise::{realise_attempt, RealisedPosture};
use crate::reason::{Reason, ReasonKind};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_graph::{
    resolve_phase_ops, Act, BodyLead, BodyTarget, DestinationOverrides, GraphCondition, Mechanism, PhaseSpec, PivotTo, RelPlace, Relationship, ResolveEnv,
    Selector, ShapeTarget, SupportPlace, SupportState, Trigger, TurnTo, Want,
};
use thrum_gen_motion::{Ease, Performance, Placement, SupportStateDoc};

/// Seconds the bridge keeps still after its last motion.
const TAIL_S: f32 = 0.35;
/// Shortest phase, seconds.
const MIN_PHASE_S: f32 = 0.08;
/// Seconds of foot swing at least.
const MIN_SWING_S: f32 = 0.16;
/// Samples of the body path used to find a contact and to check the bridge.
const SAMPLES: usize = 96;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhaseTiming {
    pub phase: String,
    pub act: String,
    pub from_s: f32,
    pub to_s: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub value: f32,
    pub limit: f32,
    pub passed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SynthesisReport {
    pub choices: Vec<String>,
    pub checks: Vec<Check>,
    pub warnings: Vec<String>,
}

pub struct Bridge {
    pub performance: Performance,
    pub phases: Vec<PhaseTiming>,
    pub report: SynthesisReport,
    pub destination: RealisedPosture,
    pub duration_s: f32,
}

// ------------------------------------------------------------------ tracks

/// A channel's value over time: keys with the ease toward the next key.
#[derive(Clone, Debug, Default)]
struct Curve {
    keys: Vec<(f32, f32, Ease)>,
}

impl Curve {
    fn sample(&self, t: f32) -> f32 {
        let k = &self.keys;
        match k.len() {
            0 => 0.0,
            _ if t <= k[0].0 => k[0].1,
            n if t >= k[n - 1].0 => k[n - 1].1,
            _ => {
                let i = k.partition_point(|x| x.0 <= t) - 1;
                let (a, b) = (&k[i], &k[i + 1]);
                let u = ((t - a.0) / (b.0 - a.0).max(1e-6)).clamp(0.0, 1.0);
                a.1 + (b.1 - a.1) * a.2.apply(u)
            }
        }
    }
    /// Move from the value at `t0` to `v1` at `t1`; keys inside the span are replaced.
    fn segment(&mut self, t0: f32, t1: f32, v1: f32, ease: Ease) {
        let t1 = t1.max(t0 + 0.01);
        let v0 = self.sample(t0);
        self.keys.retain(|k| k.0 < t0 - 1e-4 || k.0 > t1 + 1e-4);
        self.keys.push((t0, v0, ease));
        self.keys.push((t1, v1, Ease::Smooth {}));
        self.keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        // A later key that was relative to the old value would jump; keep the track continuous by
        // holding `v1` up to the next key that follows.
        self.keys.dedup_by(|b, a| {
            (b.0 - a.0).abs() < 1e-4 && {
                a.1 = b.1;
                true
            }
        });
    }
}

struct Plan {
    curves: BTreeMap<String, Curve>,
    start: BTreeMap<String, f32>,
    rates: BTreeMap<String, f32>,
}

impl Plan {
    fn value(&self, ch: &str, t: f32) -> f32 {
        self.curves.get(ch).map_or_else(|| self.start.get(ch).copied().unwrap_or(0.0), |c| c.sample(t))
    }
    fn curve(&mut self, ch: &str) -> &mut Curve {
        let v = self.start.get(ch).copied().unwrap_or(0.0);
        self.curves.entry(ch.to_string()).or_insert_with(|| Curve { keys: vec![(0.0, v, Ease::Smooth {})] })
    }
    fn go(&mut self, ch: &str, t0: f32, t1: f32, v1: f32, ease: &Ease) {
        self.curve(ch).segment(t0, t1, v1, ease.clone());
    }
    /// All channels at `t`.
    fn channels(&self, t: f32) -> BTreeMap<String, f32> {
        let mut m = self.start.clone();
        for (k, c) in &self.curves {
            m.insert(k.clone(), c.sample(t));
        }
        m
    }
}

// ------------------------------------------------------------------ style

fn style_of(rel: &Relationship, variant: Option<&str>) -> BTreeMap<String, f32> {
    let mut s: BTreeMap<String, f32> = [("tempo", 1.0), ("weight", 0.0), ("anticipation", 1.0), ("settle", 1.0), ("overshoot", 1.0), ("rel.care", 0.5)]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    if let Some(v) = variant.and_then(|v| rel.variants.get(v)) {
        s.extend(v.style.iter().map(|(k, v)| (k.clone(), *v)));
    }
    s
}

// ------------------------------------------------------------------ conditions

struct Eval<'a> {
    ctx: &'a RelateContext<'a>,
    state: &'a PhysicalState,
    dest: &'a RealisedPosture,
    style: &'a BTreeMap<String, f32>,
}

impl Eval<'_> {
    fn supports(&self, sel: &Selector) -> Vec<usize> {
        let env = ResolveEnv::new(self.ctx.art).with_rests(self.ctx.graph.rest_ids());
        support_indices(self.ctx.art, &env, sel).0
    }
    fn holds(&self, c: &GraphCondition) -> bool {
        let m = &self.state.measured;
        match c {
            GraphCondition::Loaded { select, load } => {
                let ix = self.supports(select);
                !ix.is_empty() && ix.iter().all(|&i| m.supports.get(i).is_some_and(|s| s.load >= load[0] && s.load <= load[1]))
            }
            GraphCondition::Planted { select, min } => {
                self.supports(select).iter().filter(|&&i| m.supports.get(i).is_some_and(|s| s.state == SupportState::Planted)).count() as u32 >= *min
            }
            GraphCondition::SupportAt { select, within_len, .. } => {
                let ix = self.supports(select);
                !ix.is_empty()
                    && ix.iter().all(|&i| match (m.supports.get(i), self.dest.supports.get(i)) {
                        (Some(a), Some(b)) => (a.fore_aft_len - b.fore_aft_len).hypot(a.lateral_len - b.lateral_len) <= *within_len,
                        _ => false,
                    })
            }
            GraphCondition::Style { key, range } => {
                let v = self.style.get(key).copied().unwrap_or(0.0);
                v >= range[0] && v <= range[1]
            }
            GraphCondition::Not { condition } => !self.holds(condition),
            _ => false,
        }
    }
}

// ------------------------------------------------------------------ the synthesis

struct Rt {
    id: String,
    start: f32,
    dur: f32,
    skipped: Option<String>,
}

fn ease_json(e: &Ease) -> Value {
    serde_json::to_value(e).unwrap_or(Value::Null)
}

fn tref(beat_len: f32, t: f32) -> Value {
    json!({ "beat": "bridge", "at": (t / beat_len).clamp(0.0, 1.0) })
}

/// One step the bridge plans, for the contact schedule the reach repair reads.
#[derive(Clone, Debug)]
struct StepRec {
    support: usize,
    lift: f32,
    land: f32,
    to: Vec3,
    /// A dragged step: the foot stays on the ground and moves along it from `from`.
    drag: bool,
    from: Vec3,
    /// The contact it ends in is a rest (no weight).
    resting: bool,
}

/// Everything the acts add to the performance.
struct Build {
    plan: Plan,
    steps: Vec<Value>,
    recs: Vec<StepRec>,
    stepping: BTreeSet<usize>,
    rest_spans: Vec<(String, f32, Option<f32>)>,
    covered: BTreeSet<String>,
    body_start: Option<f32>,
    report: SynthesisReport,
    dynamics: Vec<Value>,
    constraints: Vec<Value>,
    performs: Vec<(f32, f32, Value, Vec<String>)>,
    released: BTreeMap<usize, f32>,
    /// Each release as (support, the time it leaves the ground).
    release_log: Vec<(usize, f32)>,
    /// Channels of a support's own orientation that a step already moves.
    oriented: BTreeSet<String>,
}

fn doc_of<'a>(state: &'a PhysicalState, effector: &str) -> Option<&'a SupportStateDoc> {
    state.start.supports.iter().find(|d| d.support == effector).map(|d| &d.state)
}

/// Where a support is on the ground at the start, or where its swing lands.
fn doc_point(d: &SupportStateDoc) -> Option<Vec3> {
    match d {
        SupportStateDoc::Planted { position } | SupportStateDoc::Resting { position } => Some(Vec3::from_array(*position)),
        SupportStateDoc::Swinging { to, .. } => Some(Vec3::from_array(*to)),
        SupportStateDoc::Free { .. } => None,
    }
}

/// Seconds until a swing in progress at the start lands.
fn swing_left(d: &SupportStateDoc) -> f32 {
    match d {
        SupportStateDoc::Swinging { progress, duration, .. } => {
            let dur = if *duration > 0.0 { *duration } else { 0.3 };
            ((1.0 - progress.clamp(0.0, 1.0)) * dur).max(0.02)
        }
        _ => 0.0,
    }
}

fn clampf(x: f32, a: f32, b: f32) -> f32 {
    x.max(a).min(b)
}

/// Catmull-Rom through `(at, value)` points, flat at both ends.
fn spline(points: &[(f32, f32)], u: f32) -> f32 {
    let n = points.len();
    if n == 0 {
        return 0.0;
    }
    if u <= points[0].0 {
        return points[0].1;
    }
    if u >= points[n - 1].0 {
        return points[n - 1].1;
    }
    let i = points.partition_point(|p| p.0 <= u).saturating_sub(1).min(n - 2);
    let (a, b) = (points[i], points[i + 1]);
    let h = (b.0 - a.0).max(1e-6);
    let slope = |k: usize| -> f32 {
        if k == 0 || k == n - 1 {
            0.0
        } else {
            (points[k + 1].1 - points[k - 1].1) / (points[k + 1].0 - points[k - 1].0).max(1e-6)
        }
    };
    let t = (u - a.0) / h;
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * a.1 + (t3 - 2.0 * t2 + t) * h * slope(i) + (-2.0 * t3 + 3.0 * t2) * b.1 + (t3 - t2) * h * slope(i + 1)
}

impl Build {
    /// Where support `i` is on the ground at time `t`, from its start or the last step landed by then.
    fn start_point_before(&self, ev: &Eval, i: usize, t: f32) -> Option<Vec3> {
        if let Some(r) = self.recs.iter().filter(|r| r.support == i && r.land <= t + 1e-4).max_by(|a, z| a.land.total_cmp(&z.land)) {
            return Some(r.to);
        }
        doc_of(ev.state, &ev.ctx.art.supports[i].effector).and_then(doc_point)
    }

    fn start_point(&self, ev: &Eval, i: usize) -> Option<Vec3> {
        if let Some(r) = self.recs.iter().rev().find(|r| r.support == i) {
            return Some(r.to);
        }
        doc_of(ev.state, &ev.ctx.art.supports[i].effector).and_then(doc_point)
    }

    /// Earliest a new step of support `i` may lift.
    fn free_from(&self, ev: &Eval, i: usize) -> f32 {
        let mut t = doc_of(ev.state, &ev.ctx.art.supports[i].effector).map_or(0.0, swing_left);
        if let Some(r) = self.recs.iter().filter(|r| r.support == i).map(|r| r.land).reduce(f32::max) {
            t = t.max(r + 0.02);
        }
        t
    }

    /// Add one step; returns the (lift, land) times used.
    #[allow(clippy::too_many_arguments)]
    fn add_step(
        &mut self,
        ev: &Eval,
        i: usize,
        lift_t: f32,
        swing: f32,
        to: Vec3,
        lift: f32,
        ease: &Ease,
        drag: bool,
        end: &str,
        hold_until: Option<f32>,
    ) -> (f32, f32) {
        let eff = &ev.ctx.art.supports[i].effector;
        let lift_t = lift_t.max(self.free_from(ev, i)).max(0.0);
        let swing = swing.max(MIN_SWING_S);
        let mut o = json!({
            "id": format!("step-{}", self.steps.len()), "support": eff,
            "at": { "beat": "bridge", "at": 0.0 }, "duration": swing,
            "to": { "kind": "ground", "x": to.x, "z": to.z },
            "lift": lift, "ease": ease_json(ease), "drag": drag, "end": end,
            "_start": lift_t, "_end": lift_t + swing,
        });
        if let Some(h) = hold_until {
            o["_hold"] = json!(h);
        }
        self.steps.push(o);
        let from = self.start_point_before(ev, i, lift_t).unwrap_or(to);
        self.recs.push(StepRec { support: i, lift: lift_t, land: lift_t + swing, to, drag, from, resting: end == "resting" });
        self.stepping.insert(i);
        (lift_t, lift_t + swing)
    }

    /// The foot's own orientation channels (`pitch`, `roll`, `swivel`) are relative to the limb, so a
    /// foot that is flat on the ground with the limb folded and one that is flat with the limb
    /// straight have different values. While the foot is in the air the limb unfolds only a little,
    /// so the channels keep their values until it lands; on the ground the solver aligns the sole,
    /// and the channels move to the destination's there. Interpolating through the swing instead
    /// turns the sole toward the sky halfway (docs/motion-relationships.md, as built).
    fn orient(&mut self, ev: &Eval, i: usize, _lift_t: f32, land_t: f32, dest_value: &dyn Fn(&str) -> f32, ease: &Ease) {
        let eff = ev.ctx.art.supports[i].effector.clone();
        for c in ["pitch", "swivel", "roll"] {
            let ch = format!("{eff}:{c}");
            let want = dest_value(&ch);
            let have = self.plan.value(&ch, land_t);
            if (want - have).abs() <= 1e-3 {
                continue;
            }
            self.plan.go(&ch, land_t, land_t + 0.2, want, ease);
            self.covered.insert(ch.clone());
            self.oriented.insert(ch);
        }
    }

    /// Before a loaded support lifts at `lift_t` the weight is moved onto the supports that stay (the
    /// doc's implicit weight shift): the centre of mass goes 70 % of the way to the centroid of the
    /// other held contacts over the 0.25 s before the lift. Returns the lift time, pushed back when
    /// there was no time to shift.
    fn unload(&mut self, ev: &Eval, i: usize, lift_t: f32) -> f32 {
        let ctx = ev.ctx;
        let art = ctx.art;
        if !ev.state.measured.supports.get(i).is_some_and(|m| m.state == SupportState::Planted && m.load > 0.08) {
            return lift_t;
        }
        let frame = RootFrame { origin: ev.state.start.root.position, heading_deg: ev.state.start.root.heading_deg };
        let t_shift = 0.25f32;
        let lift_t = lift_t.max(t_shift);
        let t_a = lift_t - t_shift;
        let mut others: Vec<Vec3> = Vec::new();
        for (j, _) in art.supports.iter().enumerate() {
            if j == i || self.released.contains_key(&j) {
                continue;
            }
            if ev.state.measured.supports.get(j).is_some_and(|m| m.capacity && matches!(m.state, SupportState::Planted | SupportState::Resting)) {
                if let Some(p) = self.start_point_before(ev, j, lift_t) {
                    others.push(p);
                }
            }
        }
        if others.len() < 2 {
            return lift_t;
        }
        let obs = observe_channels(ctx, &self.plan.channels(lift_t), &frame, false);
        let Some(com) = obs.com else { return lift_t };
        let me = self.start_point_before(ev, i, lift_t).unwrap_or(Vec3::from_array(com));
        let mut all: Vec<[f32; 2]> = others.iter().map(|p| [p.x, p.z]).collect();
        all.push([me.x, me.z]);
        let loads = thrum_gen_perform::measure::contact_loads([com[0], com[2]], &all);
        if loads.last().copied().unwrap_or(0.0) <= 0.08 {
            return lift_t;
        }
        let centroid = others.iter().copied().sum::<Vec3>() / others.len() as f32;
        let d = (centroid - Vec3::from_array(com)) * unload_fraction(com, me, &others, 0.3, 0.075);
        let local = frame.rotation().inverse() * Vec3::new(d.x, 0.0, d.z) / ctx.l;
        for (ch, dv) in [("body:move.x", local.x), ("body:move.z", local.z)] {
            let v0 = self.plan.value(ch, t_a);
            self.plan.go(ch, t_a, lift_t, v0 + dv, &Ease::Smooth {});
            self.covered.insert(ch.to_string());
        }
        self.report.choices.push(format!(
            "{} is unloaded before it lifts: the weight moves {:.2} L toward the other contacts between {t_a:.2} s and {lift_t:.2} s",
            art.supports[i].effector,
            Vec3::new(d.x, 0.0, d.z).length() / ctx.l
        ));
        lift_t
    }

    /// The orientation channels of a foot that stays on the ground (a slide) move to the
    /// destination's over the slide itself.
    fn orient_over(&mut self, ev: &Eval, i: usize, t0: f32, t1: f32, dest_value: &dyn Fn(&str) -> f32, ease: &Ease) {
        let eff = ev.ctx.art.supports[i].effector.clone();
        for c in ["pitch", "swivel", "roll"] {
            let ch = format!("{eff}:{c}");
            let want = dest_value(&ch);
            let have = self.plan.value(&ch, t0);
            if (want - have).abs() <= 1e-3 {
                continue;
            }
            self.plan.go(&ch, t0, t1, want, ease);
            self.covered.insert(ch.clone());
            self.oriented.insert(ch);
        }
    }

    /// The support leaves the ground at `t0` and, by `t1`, is up at its free pose (the
    /// destination's where the destination keeps it free, else raised).
    fn release(&mut self, ev: &Eval, i: usize, t0: f32, t1: f32, dest_value: &dyn Fn(&str) -> f32, dest_free: bool) {
        let eff = ev.ctx.art.supports[i].effector.clone();
        if self.released.contains_key(&i) {
            return;
        }
        let Some(from) = self.start_point(ev, i) else { return };
        let dur = (t1 - t0).max(0.12);
        // A zero-length step whose landing contact is released at once: the stance ends.
        let (lift_t, land_t) = self.add_step(ev, i, t0, dur, from, 0.01, &Ease::Smooth {}, false, "planted", None);
        if let Some(o) = self.steps.last_mut().and_then(|s| s.as_object_mut()) {
            o.insert("_hold".into(), json!(land_t));
        }
        let raise = ev.ctx.graph.defaults.free_lift_len * 2.5;
        for c in ["pos.x", "pos.y", "pos.z", "pitch"] {
            let ch = format!("{eff}:{c}");
            let have = self.plan.value(&ch, lift_t);
            let want = if dest_free {
                dest_value(&ch)
            } else if c == "pos.y" {
                have + raise
            } else {
                have
            };
            if (want - have).abs() > 1e-4 {
                self.plan.go(&ch, lift_t, land_t, want, &Ease::Smooth {});
            } else {
                self.plan.curve(&ch);
            }
            self.covered.insert(ch.clone());
            self.oriented.insert(ch);
        }
        self.released.insert(i, land_t);
        self.release_log.push((i, lift_t));
    }
}

/// How far toward the centroid of the other contacts the centre of mass has to go for the load of
/// the support that lifts to fall to `want`: the smallest fraction in `[from, 1.6]`, searched in steps.
fn unload_fraction(com: [f32; 3], me: Vec3, others: &[Vec3], from: f32, want: f32) -> f32 {
    if others.len() < 2 {
        return from;
    }
    let centroid = others.iter().copied().sum::<Vec3>() / others.len() as f32;
    let mut all: Vec<[f32; 2]> = others.iter().map(|p| [p.x, p.z]).collect();
    all.push([me.x, me.z]);
    let mut f = from;
    while f <= 1.6 {
        let c = [com[0] + (centroid.x - com[0]) * f, com[2] + (centroid.z - com[2]) * f];
        let load = thrum_gen_perform::measure::contact_loads(c, &all).last().copied().unwrap_or(1.0);
        if load <= want {
            return f;
        }
        f += 0.05;
    }
    1.6
}

/// Why a phase has nothing to do from this state, if it has not.
fn noop_reason(
    ev: &Eval,
    p: &PhaseSpec,
    dest: &RealisedPosture,
    dest_value: &dyn Fn(&str) -> f32,
    rests_open: &[String],
    plan: &Plan,
    t_start: f32,
) -> Option<String> {
    let ctx = ev.ctx;
    let art = ctx.art;
    let l = ctx.l;
    let env = ResolveEnv::new(art).with_rests(ctx.graph.rest_ids());
    // The body as the earlier phases leave it at the start of this one.
    let have = |ch: &str| plan.value(ch, t_start);
    match &p.act {
        Act::Feet { steps } => {
            let mut any = false;
            for f in steps {
                for i in support_indices(art, &env, &f.select).0 {
                    if let Some(t) = foot_target(ev, dest, i, &f.to) {
                        let doc = doc_of(ev.state, &art.supports[i].effector);
                        if doc.and_then(doc_point).is_none_or(|c| (c - t).length() / l > f.tolerance_len) {
                            any = true;
                        }
                    }
                }
            }
            (!any).then(|| "every foot is already in place".to_string())
        }
        Act::Rest { rests } => {
            let ids: Vec<String> = if rests.is_empty() { dest.rests.iter().filter(|r| r.required).map(|r| r.id.clone()).collect() } else { rests.clone() };
            let open = ids.iter().any(|id| !rests_open.contains(id) && !ev.state.measured.rest(id).is_some_and(|r| r.touching));
            (!open).then(|| "the rests already touch".to_string())
        }
        Act::Unrest { rests } => {
            let touching = rests_open.iter().any(|id| rests.is_empty() || rests.contains(id));
            (!touching).then(|| "no rest touches".to_string())
        }
        Act::MoveBody { to, .. } => {
            let (dy, dz, dx) = match to {
                BodyTarget::Offset { move_len, .. } => (move_len[1], move_len[2], move_len[0]),
                _ => (
                    dest_value("body:move.y") - have("body:move.y"),
                    dest_value("body:move.z") - have("body:move.z"),
                    dest_value("body:move.x") - have("body:move.x"),
                ),
            };
            let dp = dest_value("body:pitch") - have("body:pitch");
            (dy.abs() < 0.015 && dz.abs() < 0.015 && dx.abs() < 0.015 && dp.abs() < 1.0).then(|| "the body is already there".to_string())
        }
        Act::Pivot { pitch, .. } => match pitch {
            PivotTo::Destination {} if (dest_value("body:pitch") - have("body:pitch")).abs() < 1.0 => Some("already at the destination pitch".to_string()),
            PivotTo::Keep {} => Some("keeps the pitch".to_string()),
            _ => None,
        },
        Act::Shape { chains } => {
            let mut any = false;
            for ct in chains {
                for chain in ct.select.resolve(&env, Want::Chains).ids {
                    let prefix = format!("{chain}:");
                    let mut names: BTreeSet<String> = ev.state.start.channels.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
                    names.extend(dest.control.keys().filter(|k| k.starts_with(&prefix)).cloned());
                    if let ShapeTarget::Pose { values } = &ct.to {
                        names.extend(values.keys().cloned());
                    }
                    for ch in names {
                        let want = match &ct.to {
                            ShapeTarget::Pose { values } if values.contains_key(&ch) => values[&ch],
                            ShapeTarget::Curl { amount } if ch.ends_with(":curl") => *amount,
                            _ => dest_value(&ch),
                        };
                        if (want - have(&ch)).abs() > 1e-3 {
                            any = true;
                        }
                    }
                }
            }
            (!any).then(|| "the chains are already shaped".to_string())
        }
        Act::Release { supports } => {
            let ix = support_indices(art, &env, supports).0;
            let up = ix
                .iter()
                .any(|&i| ev.state.measured.supports.get(i).is_some_and(|m| matches!(m.state, SupportState::Planted | SupportState::Resting) && m.touching));
            (!up).then(|| "the supports are already free".to_string())
        }
        Act::Turn { to, .. } => {
            let want = turn_target(ev, to, dest);
            want.is_none_or(|w| wrap(w - ev.state.start.root.heading_deg).abs() < 2.0).then(|| "already aligned".to_string())
        }
        _ => None,
    }
}

fn wrap(a: f32) -> f32 {
    let mut d = a % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    d
}

fn turn_target(ev: &Eval, to: &TurnTo, _dest: &RealisedPosture) -> Option<f32> {
    let h = ev.state.start.root.heading_deg;
    match to {
        TurnTo::Destination {} => Some(h),
        TurnTo::Heading { deg } => Some(*deg),
        TurnTo::By { deg } => Some(h + deg),
        TurnTo::Target { target } => {
            let p = match target {
                thrum_gen_motion::TargetRef::Point { point } => Some(Vec3::from_array(*point)),
                thrum_gen_motion::TargetRef::Scene { id } => ev.ctx.scene.targets.iter().find(|t| &t.id == id).map(|t| Vec3::from_array(t.position)),
                _ => None,
            }?;
            let r = Vec3::from_array(ev.state.start.root.position);
            Some((p.x - r.x).atan2(p.z - r.z).to_degrees())
        }
    }
}

/// Where the destination (or the relative place asked for) puts support `i`.
fn foot_target(ev: &Eval, dest: &RealisedPosture, i: usize, to: &RelPlace) -> Option<Vec3> {
    let art = ev.ctx.art;
    let l = ev.ctx.l;
    let s = &art.supports[i];
    let want = dest.supports.get(i)?;
    let cur = doc_of(ev.state, &s.effector).and_then(doc_point);
    Some(match to {
        RelPlace::Destination {} => Vec3::from_array(want.position),
        RelPlace::Current {} => return None,
        RelPlace::RestPlace {} => Vec3::new(s.rest[0], 0.0, s.rest[2]),
        RelPlace::Relative { dx, dz } => {
            // Displacement in the root frame at the start of the act.
            let rf = RootFrame { origin: ev.state.start.root.position, heading_deg: ev.state.start.root.heading_deg };
            let d = rf.rotation() * Vec3::new(*dx, 0.0, *dz) * l;
            cur.map_or(Vec3::from_array(want.position), |c| c + Vec3::new(d.x, 0.0, d.z))
        }
        RelPlace::Under { dx, dz, .. } => Vec3::from_array(want.position) + Vec3::new(*dx, 0.0, *dz) * l,
    })
}

/// Synthesise a bridge from a captured state to a posture through a relationship's choreography.
pub fn synthesize(
    ctx: &RelateContext,
    state: &PhysicalState,
    rel: &Relationship,
    variant: Option<&str>,
    destination: &thrum_gen_graph::Posture,
) -> std::result::Result<Bridge, Vec<Reason>> {
    synthesize_styled(ctx, state, rel, variant, destination, &BTreeMap::new())
}

/// Whether a condition of a relationship's `when` list holds for a state, the posture being the
/// destination (`SupportAt`) and the style the effective one.
pub(crate) fn condition_holds(ctx: &RelateContext, state: &PhysicalState, dest: &RealisedPosture, style: &BTreeMap<String, f32>, c: &GraphCondition) -> bool {
    Eval { ctx, state, dest, style }.holds(c)
}

/// [`synthesize`] with style values laid over the variant's (a request's manner).
pub fn synthesize_styled(
    ctx: &RelateContext,
    state: &PhysicalState,
    rel: &Relationship,
    variant: Option<&str>,
    destination: &thrum_gen_graph::Posture,
    style_extra: &BTreeMap<String, f32>,
) -> std::result::Result<Bridge, Vec<Reason>> {
    let art = ctx.art;
    let Mechanism::Choreography { phases: base_phases } = &rel.mechanism else {
        return Err(vec![Reason::new(
            format!("relationship {}", rel.id),
            ReasonKind::Unsupported,
            0.0,
            format!("the `supports` strategy needs a choreography, this relationship has a `{}` mechanism", rel.mechanism.kind()),
        )]);
    };
    let var = match variant {
        Some(v) => Some(rel.variants.get(v).ok_or_else(|| {
            vec![Reason::new(
                format!("relationship {}", rel.id),
                ReasonKind::Unsupported,
                0.0,
                format!("no variant `{v}`; variants: {}", rel.variants.keys().cloned().collect::<Vec<_>>().join(", ")),
            )]
        })?),
        None => None,
    };
    let resolved = resolve_phase_ops(base_phases, var.map_or(&[][..], |v| &v.phases[..]))
        .map_err(|p| vec![Reason::new(format!("relationship {}", rel.id), ReasonKind::ValidationFailed, 0.0, p.join("; "))])?;
    let mut style = style_of(rel, variant);
    style.extend(style_extra.iter().map(|(k, v)| (k.clone(), *v)));
    let mut report = SynthesisReport { choices: Vec::new(), checks: Vec::new(), warnings: Vec::new() };
    if let Some(v) = variant {
        report.choices.push(format!(
            "variant `{v}`: style {:?}",
            style.iter().filter(|(k, v)| style_of(rel, None).get(*k).is_none_or(|d| *d != **v)).collect::<Vec<_>>()
        ));
    }

    // Destination: the posture realised from the captured root, with the supports the relationship
    // keeps planted held where they are, or as near as the destination's placement band allows
    // (a support held outside its band steps to the band's edge).
    let env = ResolveEnv::new(art).with_rests(ctx.graph.rest_ids());
    let mut overrides: DestinationOverrides = rel.destination.clone();
    let band_of = |i: usize| -> Option<([f32; 2], [f32; 2])> {
        let by = |bands: &[SupportPlace]| bands.iter().find(|b| support_indices(art, &env, &b.select).0.contains(&i)).map(|b| (b.fore_aft_len, b.lateral_len));
        by(&rel.destination.placement).or_else(|| by(&destination.placement))
    };
    let mut pinned: Vec<SupportPlace> = Vec::new();
    for sel in &rel.constraints.keep_planted {
        for i in support_indices(art, &env, sel).0 {
            let Some(m) = state.measured.supports.get(i) else { continue };
            if !matches!(m.state, SupportState::Planted | SupportState::Resting) {
                continue;
            }
            let id = Selector::parse(&art.supports[i].effector).map_err(|e| vec![Reason::new("keep_planted", ReasonKind::ValidationFailed, 0.0, e.message)])?;
            let (fa, lat) = match band_of(i) {
                Some((fa, lat)) => (clampf(m.fore_aft_len, fa[0], fa[1]), clampf(m.lateral_len, lat[0], lat[1])),
                None => (m.fore_aft_len, m.lateral_len),
            };
            pinned.push(SupportPlace { select: id, fore_aft_len: [fa - 0.005, fa + 0.005], lateral_len: [lat - 0.005, lat + 0.005] });
        }
    }
    let root = Placement { position: state.start.root.position, heading_deg: state.start.root.heading_deg };
    overrides.placement.extend(pinned.iter().cloned());
    let mut attempt = realise_attempt(ctx, destination, &overrides, &root);
    if !attempt.reasons.is_empty() && !pinned.is_empty() {
        // The held places cannot all be had: let the destination place those supports.
        report.choices.push(format!(
            "the planted supports cannot all stay where they are ({}); the destination places them",
            attempt.reasons.first().map_or(String::new(), |r| r.detail.clone())
        ));
        let relaxed = DestinationOverrides { placement: rel.destination.placement.clone(), ..overrides.clone() };
        attempt = realise_attempt(ctx, destination, &relaxed, &root);
    }
    if !attempt.reasons.is_empty() {
        return Err(attempt.reasons);
    }
    let dest = attempt.realised;
    let dest_channels = expanded_channels(ctx, &dest.control);
    let neutral = |ch: &str| art.channel(ch).map_or(0.0, |(_, c)| c.neutral);
    let mut start_channels = state.start.channels.clone();
    for k in dest_channels.keys() {
        start_channels.entry(k.clone()).or_insert_with(|| neutral(k));
    }
    let dest_value = |ch: &str| dest_channels.get(ch).copied().unwrap_or_else(|| neutral(ch));
    let ev = Eval { ctx, state, dest: &dest, style: &style };

    // Timing: phase durations are shares of the nominal length, the tempo scales the lot.
    let tempo = style.get("tempo").copied().unwrap_or(1.0).max(0.2);
    let t0_len = 0.5 * (rel.timing.duration_s[0] + rel.timing.duration_s[1]) / tempo;
    let mut rts: Vec<Rt> = Vec::new();
    let mut b = Build {
        plan: Plan { curves: BTreeMap::new(), start: start_channels.clone(), rates: state.start.rates.clone() },
        steps: Vec::new(),
        recs: Vec::new(),
        stepping: BTreeSet::new(),
        rest_spans: Vec::new(),
        covered: BTreeSet::new(),
        body_start: None,
        report: SynthesisReport { choices: Vec::new(), checks: Vec::new(), warnings: Vec::new() },
        dynamics: Vec::new(),
        constraints: Vec::new(),
        performs: Vec::new(),
        released: BTreeMap::new(),
        release_log: Vec::new(),
        oriented: BTreeSet::new(),
    };
    // Rests already touching are held until something lets them go.
    let initial_rests: Vec<String> =
        state.measured.rests.iter().filter(|r| r.touching && r.load > 0.02 && ctx.rests.contains_key(&r.id)).map(|r| r.id.clone()).collect();
    for id in &initial_rests {
        b.rest_spans.push((id.clone(), 0.0, None));
    }
    if !initial_rests.is_empty() {
        report.choices.push(format!("rests touching at the start, held until released: {}", initial_rests.join(", ")));
    }
    // The body path of the start state: how much the body has to move, against the whole move.
    let find = |rts: &[Rt], id: &str| rts.iter().position(|r| r.id == id);
    let mut timings: Vec<PhaseTiming> = Vec::new();
    for p in &resolved.phases {
        let open: Vec<String> = b.rest_spans.iter().filter(|r| r.2.is_none()).map(|r| r.0.clone()).collect();
        // Start time.
        let start = match &p.start {
            Trigger::Start { delay_s } => *delay_s,
            Trigger::With { phase, offset_s } => find(&rts, phase).map_or(0.0, |i| rts[i].start) + offset_s,
            Trigger::After { phase, at, offset_s } => find(&rts, phase).map_or(0.0, |i| rts[i].start + at * rts[i].dur) + offset_s,
            Trigger::Event { event, offset_s } => {
                let t = if let Some(rest) = event.strip_prefix("contact:") {
                    contact_time(ctx, &b.plan, rest, &rts, &start_channels, &state.start.root).unwrap_or_else(|| {
                        report.warnings.push(format!("event `{event}` never happens on the body path; the phase starts at the end of the last phase"));
                        rts.iter().map(|r| r.start + r.dur).fold(0.0, f32::max)
                    })
                } else if let Some(sup) = event.strip_prefix("land:") {
                    b.recs.iter().filter(|r| art.supports[r.support].effector == sup).map(|r| r.land).reduce(f32::max).unwrap_or(0.0)
                } else if let Some(sup) = event.strip_prefix("lift:") {
                    b.recs.iter().filter(|r| art.supports[r.support].effector == sup).map(|r| r.lift).reduce(f32::min).unwrap_or(0.0)
                } else {
                    report.warnings.push(format!("event `{event}` is not known to the `supports` strategy"));
                    0.0
                };
                t + offset_s
            }
        };
        let start = start.max(0.0);
        let (skip_reason, dur) = if resolved.skipped.contains(&p.id) {
            (Some("skipped by the variant".to_string()), 0.0)
        } else if !p.gate.iter().all(|g| ev.holds(g)) {
            (Some("gate not met".to_string()), 0.0)
        } else if !p.skip_if.is_empty() && p.skip_if.iter().all(|c| ev.holds(c)) {
            (Some("nothing remains to do".to_string()), 0.0)
        } else if let Some(why) = noop_reason(&ev, p, &dest, &dest_value, &open, &b.plan, start) {
            (Some(why), 0.0)
        } else {
            let d = match &p.act {
                Act::Hold { seconds } => *seconds / tempo,
                Act::MoveBody { .. } => p.share * t0_len * work_of(&ev, &dest_value),
                _ => p.share * t0_len,
            };
            (None, d.max(MIN_PHASE_S))
        };
        let end = start + dur;
        timings.push(PhaseTiming { phase: p.id.clone(), act: p.act.kind().to_string(), from_s: start, to_s: end, skipped: skip_reason.clone() });
        rts.push(Rt { id: p.id.clone(), start, dur, skipped: skip_reason.clone() });
        if let Some(why) = &skip_reason {
            report.choices.push(format!("phase `{}` {why}", p.id));
            continue;
        }
        lower(&ev, p, start, end, &dest, &dest_value, &mut b);
    }
    report.choices.append(&mut b.report.choices);
    report.warnings.append(&mut b.report.warnings);

    // Channels that differ from the destination and that no phase drives blend over the span of
    // the body's move, so the bridge ends in the posture.
    let body_from = b.body_start.unwrap_or(0.0);
    let total_motion = rts.iter().map(|r| r.start + r.dur).fold(0.0, f32::max);
    let end_of_move = rts.iter().filter(|r| r.skipped.is_none()).map(|r| r.start + r.dur).fold(0.0, f32::max).max(body_from + MIN_PHASE_S);
    let step_channels: BTreeSet<String> =
        b.stepping.iter().flat_map(|&i| ["pos.x", "pos.y", "pos.z"].map(|c| format!("{}:{c}", art.supports[i].effector))).collect();
    let support_orient: BTreeSet<String> = art.supports.iter().flat_map(|s| ["pitch", "roll", "swivel"].map(|c| format!("{}:{c}", s.effector))).collect();
    let mut late = 0usize;
    let mut wanted: BTreeMap<String, f32> = dest_channels.clone();
    for k in start_channels.keys() {
        wanted.entry(k.clone()).or_insert_with(|| neutral(k));
    }
    let span_move = (end_of_move - body_from).max(MIN_PHASE_S);
    for (ch, &want) in &wanted {
        if b.covered.contains(ch) || step_channels.contains(ch) || (ch.starts_with("body:") && b.plan.curves.contains_key(ch)) {
            continue;
        }
        let have = start_channels.get(ch).copied().unwrap_or_else(|| neutral(ch));
        if (have - want).abs() > 1e-4 {
            if support_orient.contains(ch) {
                // A foot that stays planted turns onto its sole early and onto its side late.
                let (a, z) = if want.abs() < have.abs() { (body_from, body_from + 0.4 * span_move) } else { (end_of_move - 0.3 * span_move, end_of_move) };
                b.plan.go(ch, a, z, want, &Ease::Smooth {});
            } else {
                b.plan.go(ch, body_from, end_of_move, want, &Ease::Smooth {});
            }
            late += 1;
        }
    }
    if late > 0 {
        report.choices.push(format!("{late} channels no phase drives blend over the body's move ({body_from:.2} s to {end_of_move:.2} s)"));
    }
    // Body channels that a phase moved must land on the destination.
    for ch in dest_channels.keys().filter(|k| k.starts_with("body:")) {
        if let Some(c) = b.plan.curves.get(ch) {
            let (last_t, last) = c.keys.last().map_or((0.0, 0.0), |k| (k.0, k.1));
            if (last - dest_value(ch)).abs() > 1e-3 {
                // Nothing moved it back (a weight shift, an anticipation): it returns to the destination's value.
                let t1 = last_t.max(end_of_move) + 0.35;
                b.plan.go(ch, last_t.max(end_of_move - 0.35).max(0.0), t1, dest_value(ch), &Ease::Smooth {});
                report.choices.push(format!("`{ch}` ended at {last:.3}; it returns to the destination's {:.3} by {t1:.2} s", dest_value(ch)));
            }
        }
    }

    // Rests held from the start that the destination does not keep are released when the body
    // starts to rise, unless an `unrest` phase already did.
    let required: BTreeSet<String> = dest.rests.iter().filter(|r| r.required).map(|r| r.id.clone()).collect();
    let release_at = body_from + 0.25 * span_move;
    for (id, _, to) in b.rest_spans.iter_mut() {
        if to.is_none() && !required.contains(id) {
            *to = Some(release_at);
        }
    }

    let d_total = (total_motion.max(b.plan.curves.values().flat_map(|c| c.keys.last().map(|k| k.0)).fold(0.0, f32::max)) + TAIL_S).max(0.5);
    let d_total = b.steps.iter().filter_map(|s| s["_end"].as_f64()).fold(d_total, |a, x| a.max(x as f32 + TAIL_S));

    // A rest the destination does not keep is let go when the body's own path lifts the patch off
    // the ground (plus a blend): releasing it earlier or later makes the body pop by the patch's
    // clearance at that moment, because the constraint holds the patch down against the path.
    {
        let frame = RootFrame { origin: ev.state.start.root.position, heading_deg: ev.state.start.root.heading_deg };
        let n = ((d_total * 60.0) as usize).max(2);
        for (id, _, to) in b.rest_spans.iter_mut() {
            if required.contains(id) || to.is_none() {
                continue;
            }
            let Some(g) = ctx.rests.get(id) else { continue };
            let mut t_clear = None;
            for k in 0..=n {
                let t = d_total * k as f32 / n as f32;
                let obs = observe_channels(ctx, &b.plan.channels(t), &frame, false);
                let Some(c) = crate::measure::rest_centre(ctx, &obs, id) else { break };
                let clr = (c.y - g.radius_len * ctx.l - ctx.scene.height(c.x, c.z)) / ctx.l;
                if clr > 2.0 * g.tolerance_len && t > 0.0 {
                    t_clear = Some(t);
                    break;
                }
            }
            if let Some(t) = t_clear {
                *to = Some((t + 0.1).min(d_total));
            }
        }
    }

    // Reach between keys: sample the composed path and lower or raise the body where a planted
    // support would be pulled out of its reach shell.
    // Patches the creator fixed by hand: keys at a fraction of a phase, applied after the phases are lowered.
    for patch in &rel.patches {
        let Some(t) = timings.iter().find(|t| t.phase == patch.phase && t.skipped.is_none()) else {
            report.warnings.push(format!("patch `{}` names phase `{}`, which does not run here; it is not applied", patch.id, patch.phase));
            continue;
        };
        for e in &patch.edits {
            match e {
                thrum_gen_graph::PatchEdit::Key { channel, at, value, base, .. } => {
                    let tt = t.from_s + at.clamp(0.0, 1.0) * (t.to_s - t.from_s);
                    let origin = match base {
                        thrum_gen_graph::PatchBase::Destination => dest_value(channel),
                        thrum_gen_graph::PatchBase::Start => start_channels.get(channel).copied().unwrap_or_else(|| neutral(channel)),
                        thrum_gen_graph::PatchBase::Neutral => neutral(channel),
                    };
                    let have0 = start_channels.get(channel).copied().unwrap_or_else(|| neutral(channel));
                    let curve = b.plan.curves.entry(channel.clone()).or_default();
                    if curve.keys.is_empty() {
                        curve.keys.push((0.0, have0, Ease::Smooth {}));
                    }
                    curve.keys.retain(|k| (k.0 - tt).abs() > 1e-3);
                    curve.keys.push((tt, origin + value, Ease::Smooth {}));
                    curve.keys.sort_by(|a, z| a.0.total_cmp(&z.0));
                    b.covered.insert(channel.clone());
                    report.choices.push(format!("patch `{}` sets `{channel}` to {:.3} at {tt:.2} s", patch.id, origin + value));
                }
                other => {
                    report.warnings.push(format!("patch `{}`: `{other:?}` retimes or drops a generated key, which has no stable name; not applied", patch.id))
                }
            }
        }
    }
    adjust_contacts(&ev, &mut b, &dest, d_total, &mut report);
    repair_reach(&ev, &mut b, d_total, &mut report);

    // Constraints: plants for every support that does not step, rests from their phase.
    let mut constraints: Vec<Value> = Vec::new();
    let span = |a: f32, z: f32| json!({ "from": tref(d_total, a), "to": tref(d_total, z) });
    let swinging_start = art.supports.iter().any(|s| matches!(doc_of(state, &s.effector), Some(SupportStateDoc::Swinging { .. })));
    // The steps source plans from its first lift, so every contact the capture has on the ground is
    // held by a plant until then (and for the whole bridge when nothing steps): the bridge begins
    // with each contact exactly where it was captured.
    let first_lift_any = b.recs.iter().map(|r| r.lift).fold(f32::INFINITY, f32::min);
    for (i, s) in art.supports.iter().enumerate() {
        let steps_exist = !b.steps.is_empty() || swinging_start;
        let own_lift = b.recs.iter().filter(|r| r.support == i).map(|r| r.lift).fold(f32::INFINITY, f32::min);
        let hold_to = if !steps_exist {
            d_total
        } else if swinging_start {
            continue;
        } else if own_lift.is_finite() {
            own_lift
        } else {
            first_lift_any + 0.02
        };
        if hold_to < 0.02 {
            continue;
        }
        let Some(doc) = state.start.supports.iter().find(|d| d.support == s.effector) else { continue };
        let (pos, resting) = match &doc.state {
            SupportStateDoc::Planted { position } => (*position, false),
            SupportStateDoc::Resting { position } => (*position, true),
            _ => continue,
        };
        constraints.push(json!({ "id": format!("plant-{}", constraints.len()),
            "spec": { "kind": "plant", "effector": s.effector, "at": { "kind": "point", "point": pos }, "resting": resting },
            "span": span(0.0, hold_to.min(d_total)), "blend_in": 0.0, "blend_out": 0.0, "weight": 1.0, "priority": 10, "tolerance": 0.01 }));
    }
    for (id, from, to) in &b.rest_spans {
        if to.unwrap_or(d_total) - from < 0.04 {
            continue;
        }
        let Some(g) = ctx.rests.get(id) else {
            report.warnings.push(format!("rest `{id}` is not on this body"));
            continue;
        };
        constraints.push(json!({ "id": format!("rest-{id}"),
            "spec": { "kind": "rest", "on": g.on, "offset_len": g.offset_bone_len, "radius_len": g.radius_len, "at": { "kind": "ground" } },
            "span": span(*from, to.unwrap_or(d_total)), "blend_in": 0.1f32.min(0.45 * (to.unwrap_or(d_total) - from)), "blend_out": 0.1f32.min(0.45 * (to.unwrap_or(d_total) - from)),
            "weight": 1.0, "priority": 0, "tolerance": 0.01 }));
    }
    for c in &b.constraints {
        let mut c = c.clone();
        let (f, t) = (c["_from"].as_f64().unwrap_or(0.0) as f32, c["_to"].as_f64().unwrap_or(d_total as f64) as f32);
        if let Some(o) = c.as_object_mut() {
            o.remove("_from");
            o.remove("_to");
            o.insert("span".into(), span(f, t.min(d_total)));
        }
        constraints.push(c);
    }

    // Tracks, with the captured rate carried in as the opening tangent. A channel the phases do
    // not drive keeps moving the way it was and eases to rest (a decay key), so a bridge entered
    // from a moving body continues the motion and inertialization absorbs only the residual.
    const DECAY_S: f32 = 0.2;
    let mut tracks = serde_json::Map::new();
    let mut carried = 0usize;
    let rate_channels: Vec<String> = b
        .plan
        .rates
        .iter()
        .filter(|(ch, r)| {
            r.abs() > 1e-3 && !b.plan.curves.contains_key(*ch) && !ch.starts_with("root:") && b.plan.start.contains_key(*ch) && !step_channels.contains(*ch)
        })
        .map(|(ch, _)| ch.clone())
        .collect();
    for ch in &rate_channels {
        let v = b.plan.start.get(ch).copied().unwrap_or(0.0);
        let r = b.plan.rates.get(ch).copied().unwrap_or(0.0);
        b.plan.curves.insert(ch.clone(), Curve { keys: vec![(0.0, v, Ease::Smooth {}), (DECAY_S, v + 0.5 * r * DECAY_S, Ease::Smooth {})] });
        carried += 1;
    }
    if carried > 0 {
        report.choices.push(format!("{carried} channels that no phase drives keep the rate they had and ease to rest over {DECAY_S} s"));
    }
    for (ch, c) in &b.plan.curves {
        let mut keys: Vec<Value> = Vec::new();
        let rate = b.plan.rates.get(ch).copied().unwrap_or(0.0);
        let mut ks = c.keys.clone();
        // Decay key between the first two keys when the first key is the start and the next is far.
        if rate.abs() > 1e-3 && ks.len() > 1 && ks[0].0 < 1e-4 && !rate_channels.contains(ch) {
            let gap = ks[1].0 - ks[0].0;
            if gap > 2.0 * 0.05 {
                let tau = (0.5 * gap).min(DECAY_S);
                let v = ks[0].1 + 0.5 * rate * tau;
                ks.insert(1, (tau, v, ks[0].2.clone()));
            }
        }
        let n = ks.len();
        for (i, (t, v, e)) in ks.iter().enumerate() {
            let interp = if i == 0 && rate.abs() > 1e-4 && n > 1 {
                json!({ "kind": "hermite", "out": { "kind": "slope", "value": rate }, "in": { "kind": "flat" } })
            } else {
                json!({ "kind": "ease", "ease": ease_json(e) })
            };
            keys.push(json!({ "at": tref(d_total, *t), "value": v, "interp": interp }));
        }
        tracks.insert(ch.clone(), json!({ "keys": keys, "extrapolate": "hold" }));
    }
    let steps_clean: Vec<Value> = b
        .steps
        .iter()
        .cloned()
        .map(|mut s| {
            if let Some(o) = s.as_object_mut() {
                let t = o.remove("_start").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                o.remove("_end");
                if let Some(h) = o.remove("_hold").and_then(|v| v.as_f64()) {
                    o.insert("hold_until".into(), tref(d_total, h as f32));
                }
                o.insert("at".into(), tref(d_total, t));
            }
            s
        })
        .collect();
    let mut layers: Vec<Value> = Vec::new();
    if !steps_clean.is_empty() || swinging_start {
        layers.push(json!({ "id": "feet", "label": "feet", "mode": "base", "level": "primary", "mask": [], "sources": [
            { "kind": "steps", "id": "steps", "steps": steps_clean } ] }));
    }
    layers.push(json!({ "id": "path", "label": "body and chains", "mode": "base", "level": "primary", "mask": [], "sources": [
        { "kind": "keys", "id": "path", "tracks": Value::Object(tracks) } ] }));
    for (k, (f, t, doc, mask)) in b.performs.iter().enumerate() {
        match perform_layers(doc, *f, *t, d_total, mask, k) {
            Ok(mut ls) => layers.append(&mut ls),
            Err(e) => report.warnings.push(e),
        }
    }

    check_release_balance(&ev, &b, &mut report);
    // A check on the body path: the lowest the rests come, the largest reach of a planted foot.
    check_path(ctx, &b.plan, &state.start.root, d_total, state.measured.body_height, &mut report, &dest);

    let mut doc = performance_json(
        ctx,
        state,
        &format!("bridge-{}{}", rel.id, variant.map_or(String::new(), |v| format!("-{v}"))),
        &format!("{} {}: {} to {}", rel.id, variant.unwrap_or("default"), state_name(state), destination.id),
        d_total,
        layers,
        constraints,
        true,
    );
    if !b.dynamics.is_empty() {
        let mut dy = doc["dynamics"].as_array().cloned().unwrap_or_default();
        for d in &b.dynamics {
            let mut d = d.clone();
            let (f, t) = (d["_from"].as_f64().unwrap_or(0.0) as f32, d["_to"].as_f64().unwrap_or(d_total as f64) as f32);
            if let Some(o) = d.as_object_mut() {
                o.remove("_from");
                o.remove("_to");
                o.insert("span".into(), span(f, t.min(d_total)));
                o.insert("blend_in".into(), json!(0.05));
                o.insert("blend_out".into(), json!(0.05));
            }
            dy.push(d);
        }
        doc["dynamics"] = Value::Array(dy);
    }
    let performance =
        thrum_gen_motion::from_value(doc).map_err(|e| vec![Reason::new(format!("relationship {}", rel.id), ReasonKind::ValidationFailed, 0.0, e.message)])?;
    // Hand-over: the destination the hold takes over keeps every touching support where the
    // bridge actually leaves it (the landing of its last step, or the captured contact it never
    // left), so the hold's plants continue the bridge's and nothing shifts on arrival.
    let mut dest = dest;
    let mut moved: Vec<String> = Vec::new();
    for (i, d) in dest.supports.iter_mut().enumerate() {
        if !matches!(d.state, SupportState::Planted | SupportState::Resting) || b.released.contains_key(&i) {
            continue;
        }
        let end = b
            .recs
            .iter()
            .filter(|r| r.support == i)
            .max_by(|a, z| a.land.total_cmp(&z.land))
            .map(|r| r.to)
            .or_else(|| doc_of(state, &art.supports[i].effector).and_then(doc_point));
        if let Some(e) = end {
            let shift = (e - Vec3::from_array(d.position)).length() / ctx.l;
            if shift > 1e-4 {
                moved.push(format!("{} {:.4} L", d.support, shift));
            }
            d.position = [e.x, d.position[1], e.z];
        }
    }
    if !moved.is_empty() {
        report.choices.push(format!("the hold takes over from where the bridge leaves the feet (shift from the realised place: {})", moved.join(", ")));
    }
    Ok(Bridge { performance, phases: timings, report, destination: dest, duration_s: d_total })
}

/// How much of the whole body move remains from this state, `0.3..1`: a move that has little
/// left to do takes a small slice of the nominal time.
fn work_of(ev: &Eval, dest_value: &dyn Fn(&str) -> f32) -> f32 {
    let have = |ch: &str| ev.state.start.channels.get(ch).copied().unwrap_or_else(|| ev.ctx.art.channel(ch).map_or(0.0, |(_, c)| c.neutral));
    let dy = (dest_value("body:move.y") - have("body:move.y")).abs() / 0.3;
    let dz = (dest_value("body:move.z") - have("body:move.z")).abs() / 0.3;
    let dx = (dest_value("body:move.x") - have("body:move.x")).abs() / 0.3;
    let dp = (dest_value("body:pitch") - have("body:pitch")).abs() / 20.0;
    clampf(dx.max(dy).max(dz).max(dp), 0.3, 1.0)
}

fn state_name(state: &PhysicalState) -> String {
    match &state.origin {
        StateOrigin::Posture { posture } => posture.clone(),
        StateOrigin::Pose {} => "a captured state".to_string(),
    }
}

/// Follow-through for the tail and the ears, the same on a bridge and on its baseline.
fn followers(art: &thrum_gen_rig::Articulation) -> Vec<Value> {
    let mut out = Vec::new();
    for c in art.group("tail") {
        out.push(json!({ "id": format!("follow-{c}"), "target": c, "level": "secondary", "frequency_hz": 2.4, "damping": 0.45,
            "gain": 1.0, "falloff": 0.6, "drag": 0.6, "gravity": 0.2, "span": null }));
    }
    for c in art.group("ears") {
        out.push(json!({ "id": format!("follow-{c}"), "target": c, "level": "secondary", "frequency_hz": 3.0, "damping": 0.4,
            "gain": 1.0, "falloff": 0.6, "drag": 0.8, "gravity": 0.3, "span": null }));
    }
    out
}

/// The performance document of a bridge or a baseline.
#[allow(clippy::too_many_arguments)]
fn performance_json(
    ctx: &RelateContext,
    state: &PhysicalState,
    id: &str,
    brief: &str,
    duration: f32,
    layers: Vec<Value>,
    constraints: Vec<Value>,
    with_start_state: bool,
) -> Value {
    let art = ctx.art;
    let mut doc = json!({
        "id": id, "name": id,
        "intent": { "brief": brief, "qualities": {}, "must_read": [] },
        "timing": { "beats": [ { "id": "bridge", "label": "bridge", "duration": { "kind": "fixed", "seconds": duration }, "purpose": "the transition" } ],
                    "looping": false, "fps": 24.0 },
        "layers": layers, "constraints": constraints, "dynamics": followers(art),
        "policies": { "limits": [], "exceptions": [] },
        "style": { "id": "default", "values": {}, "notes": "" },
        "scene": { "id": "scene", "ground": { "kind": "flat", "height": 0 }, "surfaces": [], "targets": [] },
        "start": { "position": state.start.root.position, "heading_deg": state.start.root.heading_deg },
        "binding": { "signature": art.signature, "proportion_key": art.proportion_key, "reference_length": art.reference_length, "requires": [] },
        "seed": 1
    });
    if with_start_state {
        doc["start_state"] = serde_json::to_value(&state.start).unwrap_or(Value::Null);
    }
    doc
}

/// The layers of a performance document placed inside a phase: every time `s` seconds into the
/// fragment becomes `t0 + s * (t1 - t0) / length`; masks are intersected with `mask`.
fn perform_layers(doc: &Value, t0: f32, t1: f32, d_total: f32, mask: &[String], k: usize) -> std::result::Result<Vec<Value>, String> {
    let base = doc.get("base").unwrap_or(doc);
    let beats = base["timing"]["beats"].as_array().ok_or("the performed fragment has no beats")?;
    let mut starts: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    let mut total = 0.0f32;
    for b in beats {
        let d = b["duration"]["seconds"].as_f64().ok_or("the performed fragment has a beat that is not a fixed duration")? as f32;
        starts.insert(b["id"].as_str().unwrap_or("").to_string(), (total, d));
        total += d;
    }
    let scale = (t1 - t0) / total.max(1e-3);
    let map = |r: &Value| -> Option<Value> {
        let (s, d) = starts.get(r["beat"].as_str()?).copied()?;
        let sec = s + r["at"].as_f64().unwrap_or(0.0) as f32 * d + r["offset_s"].as_f64().unwrap_or(0.0) as f32;
        Some(tref(d_total, t0 + sec * scale))
    };
    let mut out = Vec::new();
    for (li, layer) in base["layers"].as_array().ok_or("the performed fragment has no layers")?.iter().enumerate() {
        let mut layer = layer.clone();
        layer["id"] = json!(format!("perform{k}-{}", layer["id"].as_str().unwrap_or("layer")));
        layer["mode"] = json!("add");
        if !mask.is_empty() {
            layer["mask"] = json!(mask);
        }
        let _ = li;
        let mut ok = true;
        if let Some(sources) = layer["sources"].as_array_mut() {
            for src in sources {
                if let Some(keys) = src.get_mut("keys").and_then(|v| v.as_array_mut()) {
                    for key in keys {
                        match map(&key["at"]) {
                            Some(r) => key["at"] = r,
                            None => ok = false,
                        }
                    }
                }
                if let Some(tr) = src.get_mut("tracks").and_then(|v| v.as_object_mut()) {
                    for (_, t) in tr.iter_mut() {
                        if let Some(keys) = t.get_mut("keys").and_then(|v| v.as_array_mut()) {
                            for key in keys {
                                match map(&key["at"]) {
                                    Some(r) => key["at"] = r,
                                    None => ok = false,
                                }
                            }
                        }
                    }
                }
                src["span"] = Value::Null;
            }
        }
        if ok {
            out.push(layer);
        } else {
            return Err("a time of the performed fragment names a beat it does not have".into());
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ events and checks

/// The first time the body path brings the rest within its tolerance of the ground.
fn contact_time(ctx: &RelateContext, plan: &Plan, rest: &str, rts: &[Rt], start: &BTreeMap<String, f32>, root: &Placement) -> Option<f32> {
    let g = ctx.rests.get(rest)?;
    let end = rts.iter().map(|r| r.start + r.dur).fold(0.0, f32::max);
    if end <= 0.0 {
        return None;
    }
    let frame = RootFrame { origin: root.position, heading_deg: root.heading_deg };
    for k in 0..=SAMPLES {
        let t = end * k as f32 / SAMPLES as f32;
        let mut ch = start.clone();
        ch.extend(plan.channels(t));
        let obs = observe_channels(ctx, &ch, &frame, false);
        let c = crate::measure::rest_centre(ctx, &obs, rest)?;
        let clr = c.y - g.radius_len * ctx.l - ctx.scene.height(c.x, c.z);
        if clr <= g.tolerance_len * ctx.l {
            return Some(t);
        }
    }
    None
}

/// Before a loaded support lifts, the weight must be off it: at the lift time the minimum-norm load
/// of the lifting support (computed with it still in the set) and the margin of the centre of mass
/// inside the polygon of the supports that stay, both against the world positions the other
/// supports are held at.
fn check_release_balance(ev: &Eval, b: &Build, report: &mut SynthesisReport) {
    let ctx = ev.ctx;
    let art = ctx.art;
    let frame = RootFrame { origin: ev.state.start.root.position, heading_deg: ev.state.start.root.heading_deg };
    for &(i, lift_t) in &b.release_log {
        let Some(me) = b.start_point_before(ev, i, lift_t) else { continue };
        let mut others: Vec<[f32; 2]> = Vec::new();
        for (j, s) in art.supports.iter().enumerate() {
            if j == i {
                continue;
            }
            // Held contacts only: planted or resting at the start (or landed by a step) and not released before.
            if b.release_log.iter().any(|&(k, t)| k == j && t <= lift_t) {
                continue;
            }
            if let Some(p) = b.start_point_before(ev, j, lift_t) {
                if ev.state.measured.supports.get(j).is_some_and(|m| m.capacity) {
                    others.push([p.x, p.z]);
                }
            }
            let _ = s;
        }
        if others.len() < 2 {
            continue;
        }
        let obs = observe_channels(ctx, &b.plan.channels(lift_t), &frame, false);
        let Some(com) = obs.com else { continue };
        let c = [com[0], com[2]];
        let mut all = others.clone();
        all.push([me.x, me.z]);
        let loads = thrum_gen_perform::measure::contact_loads(c, &all);
        let load = loads.last().copied().unwrap_or(1.0);
        let margin = thrum_gen_perform::measure::com_margin(c, &thrum_gen_perform::measure::support_polygon(&others)) / ctx.l;
        let eff = &art.supports[i].effector;
        report.checks.push(Check {
            name: format!("load on {eff} when it lifts at {lift_t:.2} s (share of weight)"),
            value: load,
            limit: 0.08,
            passed: load <= 0.08,
        });
        report.checks.push(Check {
            name: format!("centre of mass inside the polygon of the remaining supports when {eff} lifts (L)"),
            value: margin,
            limit: 0.02,
            passed: margin >= 0.02,
        });
    }
}

fn check_path(ctx: &RelateContext, plan: &Plan, root: &Placement, d: f32, start_height: f32, report: &mut SynthesisReport, dest: &RealisedPosture) {
    let frame = RootFrame { origin: root.position, heading_deg: root.heading_deg };
    let mut min_body = f32::MAX;
    for k in 0..=SAMPLES {
        let t = d * k as f32 / SAMPLES as f32;
        let obs = observe_channels(ctx, &plan.channels(t), &frame, false);
        if let Some(b) = obs.landmarks.get("body") {
            min_body = min_body.min((b[1] - ctx.scene.height(b[0], b[2])) / ctx.art.body.height.max(1e-6));
        }
    }
    let want = dest.measured.body_height.min(start_height);
    report.checks.push(Check {
        name: "lowest body height over the path (fraction of bind)".into(),
        value: min_body,
        limit: want - 0.05,
        passed: min_body >= want - 0.05,
    });
}

/// Reach repair between keys (docs/motion-relationships.md section 5.2, step 5): the composed path
/// is sampled at 1/60 s; where a planted support would be pulled past `0.97 reach_max` (or pushed
/// inside `1.03 reach_min`) the body is lowered (raised) at the worst sample by a smooth bump on
/// `body:move.y`, at most `REPAIR_MAX` in all, up to three passes, each re-sampling.
fn repair_reach(ev: &Eval, b: &mut Build, d: f32, report: &mut SynthesisReport) {
    let ctx = ev.ctx;
    let art = ctx.art;
    let frame = RootFrame { origin: ev.state.start.root.position, heading_deg: ev.state.start.root.heading_deg };
    let contact_at = |b: &Build, i: usize, t: f32| -> Option<Vec3> {
        let eff = &art.supports[i].effector;
        let mut own: Vec<&StepRec> = b.recs.iter().filter(|r| r.support == i).collect();
        own.sort_by(|a, z| a.lift.total_cmp(&z.lift));
        let doc = doc_of(ev.state, eff);
        let released = b.released.get(&i).copied();
        let mut point = doc.and_then(doc_point);
        let mut free_until = doc.map_or(0.0, swing_left);
        if let Some(h) = released {
            if t >= h - 0.3 {
                return None;
            }
        }
        for r in own {
            if t < r.lift {
                break;
            }
            if t < r.land {
                if r.drag {
                    let u = ((t - r.lift) / (r.land - r.lift).max(1e-4)).clamp(0.0, 1.0);
                    return Some(r.from + (r.to - r.from) * Ease::Smooth {}.apply(u));
                }
                return None;
            }
            point = Some(r.to);
            free_until = 0.0;
        }
        if t < free_until {
            return None;
        }
        point
    };
    let n = ((d * 60.0) as usize).max(2);
    let mut spent = 0.0f32;
    let mut worst_after = 0.0f32;
    for pass in 0..=REPAIR_PASSES {
        let mut worst: Option<(f32, f32, f32, usize)> = None; // (excess_m, t, direction, support)
        let mut worst_ratio = 0.0f32;
        for k in 0..=n {
            let t = d * k as f32 / n as f32;
            let ch = b.plan.channels(t);
            let obs = observe_channels(ctx, &ch, &frame, false);
            for (i, s) in art.supports.iter().enumerate() {
                let Some(o) = obs.supports.iter().find(|o| o.effector == s.effector) else { continue };
                // Resting supports are not loaded.
                if ev.dest.supports.get(i).is_some_and(|d| d.state == SupportState::Resting) && t > d * 0.7 {
                    continue;
                }
                let Some(c) = contact_at(b, i, t) else { continue };
                let a = Vec3::from_array(o.attach);
                let dist = (c - a).length();
                let hi = 0.97 * o.reach_max;
                let lo = 1.03 * o.reach_min;
                worst_ratio = worst_ratio.max(dist / o.reach_max.max(1e-6));
                let (excess, dir) = if dist > hi {
                    (dist - hi, -1.0)
                } else if dist < lo {
                    (lo - dist, 1.0)
                } else {
                    continue;
                };
                if worst.is_none_or(|w| excess > w.0) {
                    worst = Some((excess, t, dir, i));
                }
            }
        }
        worst_after = worst_ratio;
        let Some((excess, t, dir, i)) = worst else { break };
        if pass == REPAIR_PASSES || spent >= REPAIR_MAX {
            report.warnings.push(format!("reach: `{}` is {:.3} m outside its shell at {t:.2} s after {pass} repair passes", art.supports[i].effector, excess));
            break;
        }
        // The body channel's gain on this support's attachment height.
        let ch0 = b.plan.channels(t);
        let mut ch1 = ch0.clone();
        ch1.insert("body:move.y".into(), ch0.get("body:move.y").copied().unwrap_or(0.0) + 0.02);
        let a0 = observe_channels(ctx, &ch0, &frame, false);
        let a1 = observe_channels(ctx, &ch1, &frame, false);
        let (Some(o0), Some(o1)) =
            (a0.supports.iter().find(|o| o.effector == art.supports[i].effector), a1.supports.iter().find(|o| o.effector == art.supports[i].effector))
        else {
            break;
        };
        let c = contact_at(b, i, t).unwrap_or(Vec3::from_array(o0.contact));
        let d0 = (c - Vec3::from_array(o0.attach)).length();
        let d1 = (c - Vec3::from_array(o1.attach)).length();
        let gain = (d1 - d0) / 0.02;
        if gain.abs() < 1e-4 {
            break;
        }
        // Moving the body so the distance changes by `-dir * excess` for too far.
        let delta = clampf(if dir < 0.0 { -excess / gain } else { excess / gain }, -REPAIR_MAX, REPAIR_MAX);
        spent += delta.abs();
        let cur = b.plan.value("body:move.y", t);
        let w = 0.12f32;
        let (ta, tb) = ((t - w).max(0.0), (t + w).min(d));
        if tb - ta < 0.1 {
            break;
        }
        let t = t.clamp(ta + 0.04, tb - 0.04);
        let (va, vb) = (b.plan.value("body:move.y", ta), b.plan.value("body:move.y", tb));
        let cv = b.plan.curve("body:move.y");
        cv.keys.retain(|k| k.0 < ta - 1e-4 || k.0 > tb + 1e-4);
        cv.keys.push((ta, va, Ease::Smooth {}));
        cv.keys.push((t, cur + delta, Ease::Smooth {}));
        cv.keys.push((tb, vb, Ease::Smooth {}));
        cv.keys.sort_by(|x, z| x.0.total_cmp(&z.0));
        b.covered.insert("body:move.y".into());
        report
            .choices
            .push(format!("reach repair: `body:move.y` {delta:+.3} at {t:.2} s ({:.3} m outside the shell of `{}`)", excess, art.supports[i].effector));
    }
    report.checks.push(Check { name: "largest reach ratio of a planted support".into(), value: worst_after, limit: 0.97, passed: worst_after <= 0.99 });
}

/// Contact-preserving foot adjustment: where a planted support would be pulled out of its reach
/// shell by the body's path, the foot slides along the ground (a dragged step, no lift, so the
/// contact is kept) toward its destination place, early enough and far enough that it stays inside
/// the shell for the rest of its stance. Supports that are free, released or in flight are not
/// touched. Up to `ADJUST_PASSES` adjustments, each re-sampling the path.
fn adjust_contacts(ev: &Eval, b: &mut Build, dest: &RealisedPosture, d: f32, report: &mut SynthesisReport) {
    let ctx = ev.ctx;
    let art = ctx.art;
    let frame = RootFrame { origin: ev.state.start.root.position, heading_deg: ev.state.start.root.heading_deg };
    let n = ((d * 60.0) as usize).max(2);
    let times: Vec<f32> = (0..=n).map(|k| d * k as f32 / n as f32).collect();
    for _pass in 0..ADJUST_PASSES {
        // The limb attachments over time, per support: (attach, 0.97 reach_max, 1.03 reach_min).
        let attach: Vec<Vec<Option<(Vec3, f32, f32)>>> = times
            .iter()
            .map(|&t| {
                let obs = observe_channels(ctx, &b.plan.channels(t), &frame, false);
                art.supports
                    .iter()
                    .map(|s| {
                        obs.supports.iter().find(|o| o.effector == s.effector).map(|o| (Vec3::from_array(o.attach), 0.97 * o.reach_max, 1.03 * o.reach_min))
                    })
                    .collect()
            })
            .collect();
        let excess = |i: usize, k: usize, p: Vec3| -> f32 {
            match attach[k][i] {
                Some((a, hi, lo)) => {
                    let dist = (p - a).length();
                    (dist - hi).max(lo - dist).max(0.0)
                }
                None => 0.0,
            }
        };
        // The earliest violation of a held stance: (excess, support, sample, stance from, stance to, point, resting).
        let mut found: Option<(f32, usize, usize, f32, f32, Vec3, bool)> = None;
        for (i, _) in art.supports.iter().enumerate() {
            if b.released.contains_key(&i) || ev.dest.supports.get(i).is_some_and(|x| x.state == SupportState::Free) {
                continue;
            }
            let doc = doc_of(ev.state, &art.supports[i].effector);
            let Some(p0) = doc.and_then(doc_point) else { continue };
            if matches!(doc, Some(SupportStateDoc::Swinging { .. })) {
                continue;
            }
            let mut own: Vec<&StepRec> = b.recs.iter().filter(|r| r.support == i).collect();
            own.sort_by(|a, z| a.lift.total_cmp(&z.lift));
            let mut stances: Vec<(f32, f32, Vec3, bool)> = Vec::new();
            let mut from = 0.0f32;
            let mut point = p0;
            let mut resting = matches!(doc, Some(SupportStateDoc::Resting { .. }));
            for r in &own {
                stances.push((from, r.lift, point, resting));
                from = r.land;
                point = r.to;
                resting = r.resting;
            }
            stances.push((from, d, point, resting));
            for (a, z, p, rest) in stances {
                if z - a < 0.1 {
                    continue;
                }
                for (k, &t) in times.iter().enumerate() {
                    if t < a + 0.02 || t > z {
                        continue;
                    }
                    let ex = excess(i, k, p);
                    if ex > 0.004 {
                        if found.as_ref().is_none_or(|f| t < times[f.2] - 1e-6) {
                            found = Some((ex, i, k, a, z, p, rest));
                        }
                        break;
                    }
                }
            }
        }
        let Some((ex0, i, k, a, z, p, rest)) = found else { break };
        let t_bad = times[k];
        // The goal is where the destination wants the foot; the foot slides toward it as far as the
        // rest of its stance needs.
        let goal = dest.supports.get(i).map_or(p, |x| Vec3::new(x.position[0], p.y, x.position[2]));
        let dur = 0.3f32;
        let lift = (t_bad - dur).max(a + 0.02);
        let land = (lift + dur).min(z - 0.02);
        if land - lift < 0.1 {
            report.warnings.push(format!("contact adjustment: `{}` has no time to slide before {t_bad:.2} s", art.supports[i].effector));
            break;
        }
        let worst_for = |f: f32| -> f32 {
            let q = p + (goal - p) * f;
            let mut w = 0.0f32;
            for (kk, &t) in times.iter().enumerate() {
                if t < lift || t > z {
                    continue;
                }
                let pos = if t < land {
                    let u = ((t - lift) / (land - lift)).clamp(0.0, 1.0);
                    p + (q - p) * Ease::Smooth {}.apply(u)
                } else {
                    q
                };
                w = w.max(excess(i, kk, pos));
            }
            w
        };
        let mut best = (worst_for(0.0), 0.0f32);
        for step in 1..=20 {
            let f = step as f32 / 20.0;
            let w = worst_for(f);
            if w < best.0 - 1e-5 {
                best = (w, f);
            }
            if w <= 0.002 {
                best = (w, f);
                break;
            }
        }
        if best.1 <= 0.0 || best.0 >= ex0 - 1e-4 {
            report.warnings.push(format!(
                "contact adjustment: `{}` is {:.3} m outside its reach shell at {t_bad:.2} s and sliding toward its place does not help",
                art.supports[i].effector, ex0
            ));
            break;
        }
        let to = p + (goal - p) * best.1;
        b.add_step(ev, i, lift, land - lift, to, 0.0, &Ease::Smooth {}, true, if rest { "resting" } else { "planted" }, None);
        report.choices.push(format!(
            "contact adjustment: `{}` slides {:.2} L toward its place between {lift:.2} s and {land:.2} s ({ex0:.3} m outside its reach shell at {t_bad:.2} s otherwise, {:.3} m after)",
            art.supports[i].effector,
            (to - p).length() / ctx.l,
            best.0
        ));
    }
}

const ADJUST_PASSES: usize = 8;

/// Passes of the reach repair.
const REPAIR_PASSES: usize = 3;
/// The most the repair moves `body:move.y` in all.
const REPAIR_MAX: f32 = 0.2;

// ------------------------------------------------------------------ lowering of one act

fn lower(ev: &Eval, p: &PhaseSpec, t0: f32, t1: f32, dest: &RealisedPosture, dest_value: &dyn Fn(&str) -> f32, b: &mut Build) {
    let ctx = ev.ctx;
    let art = ctx.art;
    let l = ctx.l;
    let dur = t1 - t0;
    let ease = &p.ease;
    let style = ev.style;
    let env = ResolveEnv::new(art).with_rests(ctx.graph.rest_ids());
    match &p.act {
        Act::Anticipate { amount } => {
            let a = amount * style.get("anticipation").copied().unwrap_or(1.0);
            for (ch, d) in [("body:move.y", 0.06 * a), ("body:pitch", -4.0 * a)] {
                let v0 = b.plan.value(ch, t0);
                b.plan.go(ch, t0, t0 + 0.5 * dur, v0 + d, ease);
                b.plan.go(ch, t0 + 0.5 * dur, t1, v0, ease);
            }
        }
        Act::ShiftWeight { off, onto, amount } => {
            let r = onto.resolve(&env, Want::Contacts);
            let mut pts: Vec<Vec3> = Vec::new();
            for id in &r.ids {
                if let Some(rest) = id.strip_prefix("rest:") {
                    if let Some(m) = ev.state.measured.rest(rest) {
                        pts.push(Vec3::from_array(m.centre));
                    }
                } else if let Some(i) = art.supports.iter().position(|s| &s.effector == id) {
                    if let Some(pt) = b.start_point(ev, i) {
                        pts.push(pt);
                    } else if let Some(d) = dest.supports.get(i).filter(|d| matches!(d.state, SupportState::Planted | SupportState::Resting)) {
                        // A foot that is in the air will be set down at its destination place: the weight goes to the
                        // centroid of the contacts it will have.
                        pts.push(Vec3::new(d.position[0], d.position[1], d.position[2]));
                    }
                }
            }
            let rf = RootFrame { origin: ev.state.start.root.position, heading_deg: ev.state.start.root.heading_deg };
            let obs = observe_channels(ctx, &b.plan.channels(t0), &rf, false);
            if let (Some(com), false) = (obs.com, pts.is_empty()) {
                let centroid = pts.iter().copied().sum::<Vec3>() / pts.len() as f32;
                // The weight has to be off the supports that lift next: go as far as that takes.
                let mut f = *amount;
                for i in support_indices(art, &env, off).0 {
                    if ev.state.measured.supports.get(i).is_some_and(|m| m.state == SupportState::Planted && m.load > 0.08) {
                        if let Some(me) = b.start_point(ev, i) {
                            let others: Vec<Vec3> = pts.iter().copied().filter(|p| (*p - me).length() > 1e-4).collect();
                            f = f.max(unload_fraction(com, me, &others, *amount, 0.075));
                        }
                    }
                }
                let lifting: Vec<(usize, Vec3)> = support_indices(art, &env, off)
                    .0
                    .into_iter()
                    .filter(|&i| ev.state.measured.supports.get(i).is_some_and(|m| m.state == SupportState::Planted && m.load > 0.08))
                    .filter_map(|i| b.start_point(ev, i).map(|p| (i, p)))
                    .collect();
                let base = (b.plan.value("body:move.x", t0), b.plan.value("body:move.z", t0));
                let mut d = Vec3::ZERO;
                // The pose moves the centre of mass too: check the load at the end of the shift and go on until it is off.
                for _ in 0..5 {
                    d = (centroid - Vec3::from_array(com)) * f;
                    let local = rf.rotation().inverse() * Vec3::new(d.x, 0.0, d.z) / l;
                    for (ch, v0, dv) in [("body:move.x", base.0, local.x), ("body:move.z", base.1, local.z)] {
                        b.plan.go(ch, t0, t1, v0 + dv, ease);
                    }
                    let Some((_, me)) = lifting.first().copied() else { break };
                    let end = observe_channels(ctx, &b.plan.channels(t1), &rf, false);
                    let Some(c1) = end.com else { break };
                    let others: Vec<Vec3> = pts.iter().copied().filter(|p| (*p - me).length() > 1e-4).collect();
                    let mut all: Vec<[f32; 2]> = others.iter().map(|p| [p.x, p.z]).collect();
                    all.push([me.x, me.z]);
                    let load = thrum_gen_perform::measure::contact_loads([c1[0], c1[2]], &all).last().copied().unwrap_or(0.0);
                    if load <= 0.075 || f >= 2.2 {
                        break;
                    }
                    f += 0.1;
                }
                b.report.choices.push(format!(
                    "phase `{}` moves the weight {:.3} L toward the {} contacts",
                    p.id,
                    Vec3::new(d.x, 0.0, d.z).length() / l,
                    r.ids.len()
                ));
            }
        }
        Act::Feet { steps: fs } => {
            for fstep in fs {
                feet(ev, b, p, fstep, t0, t1, dest, dest_value);
            }
        }
        Act::Slide { select, to, drag } => {
            let fstep = thrum_gen_graph::FootStep {
                select: select.clone(),
                to: to.clone(),
                start: Trigger::Start { delay_s: 0.0 },
                stagger_s: 0.0,
                lift: 0.0,
                ease: ease.clone(),
                drag: *drag,
                tolerance_len: 0.02,
            };
            feet(ev, b, p, &fstep, t0, t1, dest, dest_value);
        }
        Act::MoveBody { to, lead, via } => {
            b.body_start.get_or_insert(t0);
            let (pitch_from, pitch_to, y_from) = match lead {
                BodyLead::Rear | BodyLead::Head => (t0, t0 + 0.7 * dur, t0),
                BodyLead::Front => (t0 + 0.3 * dur, t1, t0),
                BodyLead::Together => (t0, t1, t0),
            };
            let (tx, ty, tz, tp) = match to {
                BodyTarget::Offset { move_len, pitch_deg } => (
                    b.plan.value("body:move.x", t0) + move_len[0],
                    b.plan.value("body:move.y", t0) + move_len[1],
                    b.plan.value("body:move.z", t0) + move_len[2],
                    b.plan.value("body:pitch", t0) + pitch_deg,
                ),
                BodyTarget::Height { fraction } => {
                    let y0 = b.plan.value("body:move.y", t0);
                    (
                        b.plan.value("body:move.x", t0),
                        y0 + (dest_value("body:move.y") - y0) * fraction,
                        b.plan.value("body:move.z", t0),
                        b.plan.value("body:pitch", t0),
                    )
                }
                BodyTarget::Destination {} => (dest_value("body:move.x"), dest_value("body:move.y"), dest_value("body:move.z"), dest_value("body:pitch")),
            };
            let targets: [(&str, f32, f32); 4] = [
                ("body:move.x", tx, b.plan.value("body:move.x", t0)),
                ("body:move.y", ty, b.plan.value("body:move.y", t0)),
                ("body:move.z", tz, b.plan.value("body:move.z", t0)),
                ("body:roll", dest_value("body:roll"), b.plan.value("body:roll", t0)),
            ];
            for (ch, v1, v0) in targets {
                let pts: Vec<(f32, f32)> = std::iter::once((0.0, 0.0))
                    .chain(via.iter().filter_map(|v| {
                        let f = match ch {
                            "body:move.y" => v.height,
                            "body:move.z" => v.fore_aft_len,
                            _ => None,
                        }?;
                        Some((v.at, f))
                    }))
                    .chain(std::iter::once((1.0, 1.0)))
                    .collect();
                if pts.len() > 2 {
                    path_along(&mut b.plan, ch, y_from, t1, v0, v1, &pts, ease);
                } else {
                    b.plan.go(ch, y_from, t1, v1, ease);
                }
                b.covered.insert(ch.to_string());
            }
            let p0 = b.plan.value("body:pitch", t0);
            let bulge: Vec<(f32, f32)> =
                std::iter::once((0.0, 0.0)).chain(via.iter().filter_map(|v| v.pitch_deg.map(|d| (v.at, d)))).chain(std::iter::once((1.0, 0.0))).collect();
            let (pf, pt) = (pitch_from, pitch_to.max(pitch_from + 0.05));
            if bulge.len() > 2 {
                let pts: Vec<(f32, f32)> = (0..=24)
                    .map(|k| {
                        let u = k as f32 / 24.0;
                        (u, p0 + (tp - p0) * ease.apply(u) + spline(&bulge, u))
                    })
                    .collect();
                let cv = b.plan.curve("body:pitch");
                let v0 = cv.sample(pf);
                cv.keys.retain(|k| k.0 < pf - 1e-4);
                cv.keys.push((pf, v0, Ease::Linear {}));
                for (u, v) in pts.iter().skip(1) {
                    cv.keys.push((pf + u * (pt - pf), *v, Ease::Linear {}));
                }
            } else {
                b.plan.go("body:pitch", pf, pt, tp, ease);
            }
            b.covered.insert("body:pitch".into());
            b.report.choices.push(format!("phase `{}`: lead {lead:?}, {} via points, the body channels reach the destination by {t1:.2} s", p.id, via.len()));
        }
        Act::Pivot { pitch, .. } => {
            let target = match pitch {
                PivotTo::Destination {} => Some(dest_value("body:pitch")),
                PivotTo::By { deg } => Some(b.plan.value("body:pitch", t0) + deg),
                PivotTo::Keep {} => None,
            };
            if let Some(v) = target {
                b.plan.go("body:pitch", t0, t1, v, ease);
                b.covered.insert("body:pitch".into());
            }
        }
        Act::Rest { rests } => {
            let ids: Vec<String> = if rests.is_empty() { dest.rests.iter().filter(|r| r.required).map(|r| r.id.clone()).collect() } else { rests.clone() };
            for id in ids {
                if !b.rest_spans.iter().any(|r| r.0 == id && r.2.is_none()) {
                    b.rest_spans.push((id, t0, None));
                }
            }
        }
        Act::Unrest { rests } => {
            for r in b.rest_spans.iter_mut().filter(|r| r.2.is_none() && (rests.is_empty() || rests.contains(&r.0))) {
                r.2 = Some(t1);
            }
        }
        Act::Shape { chains } => {
            for ct in chains {
                let cs = ct.select.resolve(&env, Want::Chains).ids;
                let overshoot = ct.overshoot * style.get("overshoot").copied().unwrap_or(1.0);
                let a = t0 + ct.delay * dur;
                let settle_s = ct.settle * style.get("settle").copied().unwrap_or(1.0) * dur;
                for chain in cs {
                    let prefix = format!("{chain}:");
                    let mut names: BTreeSet<String> = b.plan.start.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
                    let override_values: BTreeMap<String, f32> = match &ct.to {
                        ShapeTarget::Pose { values } => values.iter().map(|(k, v)| (k.clone(), *v)).collect(),
                        _ => BTreeMap::new(),
                    };
                    names.extend(override_values.keys().cloned());
                    names.extend(dest.control.keys().filter(|k| k.starts_with(&prefix)).cloned());
                    for ch in names {
                        let want = match (&ct.to, override_values.get(&ch)) {
                            (_, Some(v)) => *v,
                            (ShapeTarget::Curl { amount }, _) if ch.ends_with(":curl") => *amount,
                            _ => dest_value(&ch),
                        };
                        let have = b.plan.value(&ch, a);
                        if (want - have).abs() < 1e-4 {
                            b.covered.insert(ch);
                            continue;
                        }
                        let peak = want + overshoot * (want - have);
                        if overshoot.abs() > 1e-3 && settle_s > 0.0 {
                            b.plan.go(&ch, a, t1, peak, &ct.ease);
                            b.plan.go(&ch, t1, t1 + settle_s, want, &ct.ease);
                        } else {
                            b.plan.go(&ch, a, t1, want, &ct.ease);
                        }
                        b.covered.insert(ch);
                    }
                }
            }
        }
        Act::Settle { amount, time_s, targets } => {
            let body = targets.iter().any(|t| t.to_string() == "body") || targets.is_empty();
            if body {
                let tt = (time_s * style.get("settle").copied().unwrap_or(1.0)).max(dur);
                let w = 1.0 + style.get("weight").copied().unwrap_or(0.0);
                let y = b.plan.value("body:move.y", t0);
                let dip = amount * 0.05 * w;
                b.plan.go("body:move.y", t0, t0 + 0.25 * tt, y - dip, &Ease::Out { power: 2.0 });
                b.plan.go("body:move.y", t0 + 0.25 * tt, t0 + 0.6 * tt, y + 0.25 * dip, &Ease::Smooth {});
                b.plan.go("body:move.y", t0 + 0.6 * tt, t0 + tt, y, &Ease::Smooth {});
            }
        }
        Act::Release { supports } => {
            for i in support_indices(art, &env, supports).0 {
                let dest_free = dest.supports.get(i).is_some_and(|d| d.state == SupportState::Free);
                b.release(ev, i, t0, t1, dest_value, dest_free);
                b.report.choices.push(format!("{} is released at {t0:.2} s", art.supports[i].effector));
            }
        }
        Act::Fold { select, ratio } | Act::Unfold { select, ratio } => {
            let fold = matches!(p.act, Act::Fold { .. });
            for i in support_indices(art, &env, select).0 {
                let eff = art.supports[i].effector.clone();
                let m = &ev.state.measured.supports[i];
                if m.load > 0.04 && m.state == SupportState::Planted && !b.released.contains_key(&i) {
                    b.report.warnings.push(format!("phase `{}`: {eff} bears {:.2} of the weight and is not folded", p.id, m.load));
                    continue;
                }
                let r_dest = dest.supports.get(i).map_or(m.reach_ratio, |d| d.reach_ratio);
                let lambda = match ratio {
                    Some(r) if (m.reach_ratio - r_dest).abs() > 1e-3 => clampf((m.reach_ratio - r) / (m.reach_ratio - r_dest), 0.0, 1.5),
                    _ => 1.0,
                };
                if m.touching {
                    b.release(ev, i, t0, t0 + 0.4 * dur, dest_value, false);
                }
                for c in ["pos.x", "pos.y", "pos.z"] {
                    let ch = format!("{eff}:{c}");
                    let have = b.plan.value(&ch, t0 + 0.4 * dur);
                    let want = have + (dest_value(&ch) - ev.state.start.channels.get(&ch).copied().unwrap_or(0.0)) * lambda;
                    let want = if (dest_value(&ch) - have).abs() < 1e-4 { have } else { want };
                    let from = if m.touching { t0 + 0.4 * dur } else { t0 };
                    b.plan.go(&ch, from, t1, have + (want - have), ease);
                    b.covered.insert(ch.clone());
                    b.oriented.insert(ch);
                }
                b.report.choices.push(format!("{eff} {} toward reach ratio {:.2}", if fold { "folds" } else { "unfolds" }, ratio.unwrap_or(r_dest)));
            }
        }
        Act::Rock { cycles, amplitude, advance_len } => {
            let hind: Vec<usize> = support_indices(art, &env, &Selector::parse("girdle:last").unwrap_or_else(|_| unreachable!())).0;
            let n = (*cycles).max(1) as usize * 2;
            let half = dur / n as f32;
            let sh = "attitude:shift";
            for c in 0..n {
                let sign = if c % 2 == 0 { 1.0 } else { -1.0 };
                b.plan.go(sh, t0 + c as f32 * half, t0 + (c as f32 + 0.5) * half, sign * *amplitude, &Ease::Smooth {});
                b.plan.go(sh, t0 + (c as f32 + 0.5) * half, t0 + (c as f32 + 1.0) * half, 0.0, &Ease::Smooth {});
                // The unloaded hind support (the side opposite the shift) advances.
                if *advance_len != 0.0 && hind.len() == 2 {
                    let i = if sign > 0.0 { hind[1] } else { hind[0] };
                    if let Some(from) = b.start_point(ev, i) {
                        let rf = RootFrame { origin: ev.state.start.root.position, heading_deg: ev.state.start.root.heading_deg };
                        let d = rf.rotation() * Vec3::new(0.0, 0.0, *advance_len * l);
                        let to = from + Vec3::new(d.x, 0.0, d.z);
                        b.add_step(ev, i, t0 + (c as f32 + 0.25) * half, 0.5 * half, to, 0.0, &Ease::Smooth {}, false, "planted", None);
                    }
                }
            }
            b.covered.insert(sh.to_string());
            b.report.choices.push(format!("phase `{}` rocks {cycles} cycles, advancing the unloaded hind support {advance_len} L per half cycle", p.id));
        }
        Act::Turn { to, rate_dps } => {
            let Some(target) = turn_target(ev, to, dest) else { return };
            let h0 = ev.state.start.root.heading_deg;
            let delta = wrap(target - h0);
            let dur = match rate_dps {
                Some(r) if *r > 1.0 => (delta.abs() / r).max(dur),
                _ => dur,
            };
            if art.channel("root:heading").is_some() {
                b.plan.go("root:heading", t0, t0 + dur, h0 + delta, ease);
                b.covered.insert("root:heading".into());
                // Every support steps to its rest place under the turned root, diagonal pairs in turn.
                let n = art.supports.len();
                for (k, i) in (0..n).enumerate() {
                    let pair = if (art.supports[i].girdle as usize + k) % 2 == 0 { 0.0 } else { 0.5 };
                    let from = t0 + pair * dur;
                    let to = Vec3::new(art.supports[i].rest[0], 0.0, art.supports[i].rest[2]);
                    // The planner lands it at its rest place under the root at landing.
                    let (lt, ld) = b.add_step(ev, i, from, 0.5 * dur, to, 0.0, &Ease::Smooth {}, false, "planted", None);
                    if let Some(o) = b.steps.last_mut().and_then(|s| s.as_object_mut()) {
                        o.insert("to".into(), json!({ "kind": "rest" }));
                    }
                    let _ = (lt, ld);
                }
                b.report.choices.push(format!("phase `{}` turns the root {delta:+.0} degrees to heading {:.0}", p.id, h0 + delta));
            } else {
                b.report.warnings.push(format!("phase `{}`: this body has no `root:heading` channel; the turn is skipped", p.id));
            }
        }
        Act::Follow { target, frequency_hz, damping, gain, drag } => {
            let chains = Selector::parse(target).map(|s| s.resolve(&env, Want::Chains).ids).unwrap_or_default();
            let targets = if chains.is_empty() { vec![target.clone()] } else { chains };
            for tg in targets {
                b.dynamics.push(json!({ "id": format!("{}-{tg}", p.id), "target": tg, "level": "secondary",
                    "frequency_hz": frequency_hz.unwrap_or(2.4), "damping": damping.unwrap_or(0.45), "gain": gain.unwrap_or(1.0),
                    "falloff": 0.6, "drag": drag.unwrap_or(0.6), "gravity": 0.2, "_from": t0, "_to": t1 }));
            }
        }
        Act::Reach { effector, to, hold_s } => {
            if let Some(i) = art.supports.iter().position(|s| &s.effector == effector) {
                b.release(ev, i, t0, t0 + 0.4 * dur, dest_value, false);
            }
            b.constraints.push(json!({ "id": format!("{}-reach", p.id),
                "spec": { "kind": "reach", "effector": effector, "target": to, "offset": [0.0, 0.0, 0.0] },
                "_from": t0, "_to": t1 + hold_s, "blend_in": 0.1, "blend_out": 0.1, "weight": 1.0, "priority": 5, "tolerance": 0.02 }));
        }
        Act::Perform { performance, mask } => match performance {
            thrum_gen_motion::PerformanceRef::File { path, .. } => {
                match std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
                    Some(doc) => b.performs.push((t0, t1, doc, mask.clone())),
                    None => b.report.warnings.push(format!("phase `{}`: cannot read the performance `{path}`", p.id)),
                }
            }
            thrum_gen_motion::PerformanceRef::Inline { .. } => {
                b.report.warnings.push(format!("phase `{}`: an inline template is not lowered by the `supports` strategy", p.id))
            }
        },
        Act::Hold { .. } => {}
        other => b.report.warnings.push(format!("phase `{}`: the act `{}` is not lowered by the `supports` strategy and is skipped", p.id, other.kind())),
    }
}

/// A channel moves from `v0` to `v1` over `[t0, t1]` along the fractions `pts` (`(u, fraction)`),
/// smoothly through them: dense keys of a spline through the points, the ease on the time.
#[allow(clippy::too_many_arguments)]
fn path_along(plan: &mut Plan, ch: &str, t0: f32, t1: f32, v0: f32, v1: f32, pts: &[(f32, f32)], ease: &Ease) {
    let cv = plan.curve(ch);
    let start = cv.sample(t0);
    cv.keys.retain(|k| k.0 < t0 - 1e-4);
    cv.keys.push((t0, start, Ease::Linear {}));
    let n = 24;
    for k in 1..=n {
        let u = k as f32 / n as f32;
        let f = spline(pts, ease.apply(u));
        cv.keys.push((t0 + u * (t1 - t0), v0 + (v1 - v0) * f, Ease::Linear {}));
    }
}

/// One `FootStep` of a `feet` act.
#[allow(clippy::too_many_arguments)]
fn feet(
    ev: &Eval,
    b: &mut Build,
    _p: &PhaseSpec,
    fstep: &thrum_gen_graph::FootStep,
    t0: f32,
    t1: f32,
    dest: &RealisedPosture,
    dest_value: &dyn Fn(&str) -> f32,
) {
    let ctx = ev.ctx;
    let art = ctx.art;
    let l = ctx.l;
    let dur = t1 - t0;
    let env = ResolveEnv::new(art).with_rests(ctx.graph.rest_ids());
    let ix = support_indices(art, &env, &fstep.select).0;
    let n = ix.len();
    let care = ev.style.get("rel.care").copied().unwrap_or(0.5);
    for (k, &i) in ix.iter().enumerate() {
        let s = &art.supports[i];
        let Some(want) = dest.supports.get(i) else { continue };
        let Some(target) = foot_target(ev, dest, i, &fstep.to) else { continue };
        let cur = b.start_point(ev, i);
        if let Some(c) = cur {
            if (c - target).length() / l <= fstep.tolerance_len {
                continue;
            }
        }
        let delay = match &fstep.start {
            Trigger::Start { delay_s } => *delay_s,
            Trigger::With { offset_s, .. } | Trigger::After { offset_s, .. } | Trigger::Event { offset_s, .. } => *offset_s,
        };
        let mut lift_t = t0 + delay + k as f32 * fstep.stagger_s;
        let swing = (dur - delay - fstep.stagger_s * (n.saturating_sub(1)) as f32).clamp(MIN_SWING_S, 0.8);
        let end = if want.state == SupportState::Resting { "resting" } else { "planted" };
        let lift = fstep.lift * (0.5 + care);
        // A foot that bears no weight slides (the contact is kept, the sole stays on the ground and
        // nothing flips); one that bears weight is unloaded first, then lifted.
        let m_start = ev.state.measured.supports.get(i);
        let unloaded = m_start.is_some_and(|m| m.state == SupportState::Resting || (m.state == SupportState::Planted && m.load <= 0.04));
        let slide = fstep.drag > 0.5 || (unloaded && b.recs.iter().all(|r| r.support != i));
        if !slide {
            lift_t = b.unload(ev, i, lift_t);
        }
        let (lt, ld) = b.add_step(ev, i, lift_t, swing, target, lift, &fstep.ease, slide, end, None);
        // The foot turns onto or off its side around the swing, only on the step that places it.
        if matches!(fstep.to, RelPlace::Destination {}) {
            if slide {
                // A foot that slides keeps its sole on the ground: its orientation channels follow the slide.
                b.orient_over(ev, i, lt, ld, dest_value, &fstep.ease);
            } else {
                b.orient(ev, i, lt, ld, dest_value, &fstep.ease);
            }
        }
        b.report.choices.push(format!(
            "{} steps {:.2} L to {} at {lt:.2} s ({:.2} s swing)",
            s.effector,
            cur.map_or(0.0, |c| (target - c).length() / l),
            if matches!(fstep.to, RelPlace::Destination {}) { "its destination" } else { "its target" },
            ld - lt,
        ));
    }
}

// ------------------------------------------------------------------ the baseline

/// The legacy cross-fade between the same two states: every channel eased from its value to the
/// destination's over the same length, the rests of the destination held from the middle, no
/// steps: the feet slide with the channels.
pub fn baseline(ctx: &RelateContext, state: &PhysicalState, destination: &RealisedPosture, duration_s: f32) -> std::result::Result<Performance, Vec<Reason>> {
    let art = ctx.art;
    let dest_channels = expanded_channels(ctx, &destination.control);
    let mut names: BTreeSet<String> = dest_channels.keys().cloned().collect();
    names.extend(state.start.channels.keys().cloned());
    let neutral = |ch: &str| art.channel(ch).map_or(0.0, |(_, c)| c.neutral);
    let mut tracks = serde_json::Map::new();
    for ch in names {
        let a = state.start.channels.get(&ch).copied().unwrap_or_else(|| neutral(&ch));
        let b = dest_channels.get(&ch).copied().unwrap_or_else(|| neutral(&ch));
        if (a - b).abs() < 1e-5 {
            continue;
        }
        tracks.insert(
            ch,
            json!({ "keys": [
                { "at": tref(duration_s, 0.0), "value": a, "interp": { "kind": "ease", "ease": { "kind": "smooth" } } },
                { "at": tref(duration_s, duration_s * 0.85), "value": b, "interp": { "kind": "ease", "ease": { "kind": "smooth" } } } ],
                "extrapolate": "hold" }),
        );
    }
    let mut constraints = Vec::new();
    for r in destination.rests.iter().filter(|r| r.required) {
        if let Some(g) = ctx.rests.get(&r.id) {
            constraints.push(json!({ "id": format!("rest-{}", r.id),
                "spec": { "kind": "rest", "on": g.on, "offset_len": g.offset_bone_len, "radius_len": g.radius_len, "at": { "kind": "ground" } },
                "span": { "from": tref(duration_s, duration_s * 0.5), "to": tref(duration_s, duration_s) },
                "blend_in": 0.2, "blend_out": 0.0, "weight": 1.0, "priority": 0, "tolerance": 0.01 }));
        }
    }
    let layers = vec![json!({ "id": "path", "label": "cross-fade", "mode": "base", "level": "primary", "mask": [], "sources": [
        { "kind": "keys", "id": "path", "tracks": Value::Object(tracks) } ] })];
    let doc =
        performance_json(ctx, state, &format!("baseline-{}", destination.posture), "the legacy channel cross-fade", duration_s, layers, constraints, true);
    thrum_gen_motion::from_value(doc).map_err(|e| vec![Reason::new("baseline", ReasonKind::ValidationFailed, 0.0, e.message)])
}

/// A state from a realised posture, for callers that begin a bridge in a posture.
pub fn capture_realised(ctx: &RelateContext, r: &RealisedPosture) -> PhysicalState {
    capture(ctx, state_of_realised(ctx, r), StateOrigin::Posture { posture: r.posture.clone() })
}
