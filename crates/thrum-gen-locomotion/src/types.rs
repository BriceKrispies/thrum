//! The data of a plan (docs/locomotion.md section 1): start states, plans, root samples,
//! footfalls, gait summaries and issues, with the time convention of plan tracks.
//!
//! Serialisation follows the motion documents: structs deny unknown fields, data-carrying enums
//! are internally tagged with `kind` in snake_case, nothing is flattened.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_motion::{Anchor, Extrapolate, Interp, Key, Placement, ResolvedBeat, TimeRef, Timeline, Track};

/// Gravity, m/s^2.
pub const G: f32 = 9.81;
/// Spacing of root samples and of the keys of generated tracks, seconds.
pub const SAMPLE_DT: f32 = 1.0 / 60.0;
/// Shortest stance and shortest swing, seconds (L8).
pub const MIN_PHASE: f32 = 0.08;
/// The beat id every key of a plan track is anchored to. A plan track's key at absolute time `t`
/// is `TimeRef { beat: PLAN_BEAT, at: 0, offset_s: t }`; [`plan_timeline`] resolves it.
pub const PLAN_BEAT: &str = "plan";

/// Where the creature is, and how it is moving, when a plan starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartState {
    /// Position and heading in the world; `position[1]` is the root height.
    pub root: Placement,
    /// Ground-plane velocity `(x, z)`, m/s.
    pub velocity: [f32; 2],
    /// rad/s.
    pub yaw_rate: f32,
    /// One per support; a missing support is planted at its rest place.
    pub supports: Vec<SupportStart>,
    /// `None` when the creature is not in a gait (standing, or after a leap).
    #[serde(default)]
    pub gait: Option<GaitState>,
}

impl StartState {
    /// At rest at `root`, every support planted at its rest place.
    pub fn at_rest(root: Placement) -> StartState {
        StartState { root, velocity: [0.0; 2], yaw_rate: 0.0, supports: Vec::new(), gait: None }
    }

    pub fn support(&self, effector: &str) -> Option<&SupportStartState> {
        self.supports.iter().find(|s| s.support == effector).map(|s| &s.state)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportStart {
    pub support: String,
    pub state: SupportStartState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SupportStartState {
    Planted {
        position: [f32; 3],
    },
    /// `progress` is `0..1` along the swing from `from` to `to`; `lift` (metres) and `duration`
    /// (seconds) describe that swing, 0 for the defaults.
    Swinging {
        from: [f32; 3],
        to: [f32; 3],
        progress: f32,
        #[serde(default, skip_serializing_if = "is_zero")]
        lift: f32,
        #[serde(default, skip_serializing_if = "is_zero")]
        duration: f32,
    },
    /// In the air, not in a swing.
    Free {
        position: [f32; 3],
    },
    /// On the ground and held without slip, but not bearing weight: it may lift without a shift
    /// of weight.
    Resting {
        position: [f32; 3],
    },
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn is_true(v: &bool) -> bool {
    *v
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GaitState {
    /// The plan's `mode` that produced the clocks.
    pub mode: String,
    /// `(support, theta)`: the phase integrator of each support, in cycles.
    pub clocks: Vec<(String, f32)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionPlan {
    pub source: String,
    /// `legged`, `undulate`, `steps` or `leap`.
    pub mechanism: String,
    /// The resolved mode name; `auto` while the pattern follows the speed.
    pub mode: String,
    pub gait: GaitSummary,
    /// Seconds from `t0` to the end of the plan, settle interval included.
    pub duration: f32,
    /// Every 1/60 s from `t0` to `t0 + duration` (the last sample at exactly the end).
    pub root: Vec<RootSample>,
    pub footfalls: Vec<Footfall>,
    /// Body, chain, joint and effector channels; keys in absolute seconds (see [`PLAN_BEAT`]).
    pub tracks: BTreeMap<String, Track>,
    pub issues: Vec<PlanIssue>,
    pub distance: f32,
    pub end: RootSample,
    pub end_state: StartState,
    /// Contacts that move: a support dragged along the ground. They are not footfalls, and slip
    /// checks exempt them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slides: Vec<Slide>,
}

/// A support sliding along the ground from `start` to `end` over `[from, to]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slide {
    pub support: String,
    pub from: f32,
    pub to: f32,
    pub start: [f32; 3],
    pub end: [f32; 3],
}

impl MotionPlan {
    /// The footfalls of one support, in index order.
    pub fn footfalls_of<'a>(&'a self, support: &'a str) -> impl Iterator<Item = &'a Footfall> + 'a {
        self.footfalls.iter().filter(move |f| f.support == support)
    }

    /// True when an issue with `code` was raised.
    pub fn has_issue(&self, code: &str) -> bool {
        self.issues.iter().any(|i| i.code == code)
    }

    /// The root sample nearest to `t`.
    pub fn root_at(&self, t: f32) -> Option<&RootSample> {
        self.root.iter().min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootSample {
    pub t: f32,
    /// `x`, `z` on the ground plane; `y` is the root height `H(t)`.
    pub position: [f32; 3],
    /// Unbounded, radians; 0 faces +Z.
    pub heading: f32,
    /// Ground-plane speed, m/s.
    pub speed: f32,
    /// rad/s.
    pub yaw_rate: f32,
    /// Arc length along the path, metres.
    pub arc: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Footfall {
    /// Effector control id.
    pub support: String,
    /// Per support, from 0 (the initial stance).
    pub index: u32,
    pub touch_down: f32,
    /// The plan's end for a final stance.
    pub lift_off: f32,
    /// World, on the ground.
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub pinned: bool,
    /// Why the planner moved it from the nominal place.
    #[serde(default)]
    pub adjusted: Option<String>,
    /// The contact carries weight; false for a resting contact (held without slip, not bearing).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub bearing: bool,
}

/// Pattern, stride, cycle, duty and phase per support at cruise, with the stance drop and the
/// stride fit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GaitSummary {
    /// The named pattern nearest to the gait at cruise (`walk`, `trot`, `run`, `pace`, `bound`),
    /// `slither`, or empty for plans without a gait.
    pub pattern: String,
    /// Metres per cycle.
    pub stride: f32,
    /// Seconds.
    pub cycle: f32,
    pub duty: f32,
    /// Cruise speed, m/s.
    pub speed: f32,
    /// `(support, touch-down phase relative to the reference support)`, cycles in `0..1`.
    pub phases: Vec<(String, f32)>,
    /// The stance drop of the reference body, metres.
    #[serde(default)]
    pub drop: f32,
    /// The drop as a share of the mean attachment height.
    #[serde(default)]
    pub drop_fraction: f32,
    /// The factor (at most 1) the stride was fitted by so stances stay within reach.
    #[serde(default = "one")]
    pub stride_fit: f32,
    /// The bob kept at cruise after the reach cap, peak-to-peak, in `L`.
    #[serde(default)]
    pub bounce: f32,
    /// The drop the body keeps at the end of a stop so every planted support stays within reach,
    /// metres (0 when the legs reach at full height).
    #[serde(default)]
    pub drop_end: f32,
}

fn one() -> f32 {
    1.0
}

impl Default for GaitSummary {
    fn default() -> Self {
        GaitSummary {
            pattern: String::new(),
            stride: 0.0,
            cycle: 0.0,
            duty: 0.0,
            speed: 0.0,
            phases: Vec::new(),
            drop: 0.0,
            drop_fraction: 0.0,
            stride_fit: 1.0,
            bounce: 0.0,
            drop_end: 0.0,
        }
    }
}

/// A problem on a plan that still evaluates (docs/locomotion.md section 10).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanIssue {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub subjects: Vec<String>,
    /// The time the issue refers to, seconds.
    #[serde(default)]
    pub time: Option<f32>,
    /// The measure of the issue: a shortfall in metres, a reduction factor, an arc length.
    #[serde(default)]
    pub value: Option<f32>,
}

impl PlanIssue {
    pub fn new(code: &str, message: impl Into<String>) -> PlanIssue {
        PlanIssue { code: code.to_string(), message: message.into(), subjects: Vec::new(), time: None, value: None }
    }
    pub fn subject(mut self, s: impl Into<String>) -> PlanIssue {
        self.subjects.push(s.into());
        self
    }
    pub fn at(mut self, t: f32) -> PlanIssue {
        self.time = Some(t);
        self
    }
    pub fn value(mut self, v: f32) -> PlanIssue {
        self.value = Some(v);
        self
    }
}

/// One mode a body can use, the mechanism that provides it, and why it applies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeInfo {
    pub mechanism: String,
    pub mode: String,
    pub reason: String,
}

// ------------------------------------------------------------------ plan time

/// The key time of a plan track key at absolute `seconds`.
pub fn plan_time(seconds: f32) -> TimeRef {
    TimeRef { beat: PLAN_BEAT.to_string(), at: 0.0, offset_s: seconds, anchor: Anchor::Start }
}

/// A timeline with the single beat [`PLAN_BEAT`] from 0 to `end` seconds, against which plan
/// track keys resolve to their absolute times.
pub fn plan_timeline(end: f32) -> Timeline {
    let end = if end.is_finite() && end > 0.0 { end } else { 1.0 };
    Timeline { beats: vec![ResolvedBeat { id: PLAN_BEAT.to_string(), start: 0.0, duration: end, warp: Default::default() }], total: end }
}

/// Absolute key times of a plan track.
pub fn plan_key_times(track: &Track) -> Vec<f32> {
    track.keys.iter().map(|k| k.at.offset_s).collect()
}

/// A plan track sampled at absolute time `t`.
pub fn sample_plan_track(track: &Track, t: f32) -> f32 {
    track.sample(&plan_key_times(track), t)
}

/// A linear track through `(times[k], values[k])`, holding its end values. A key whose value
/// equals both neighbours is dropped; the curve is unchanged by that.
pub(crate) fn linear_track(times: &[f32], values: &[f32]) -> Track {
    let n = times.len().min(values.len());
    let mut keys = Vec::with_capacity(n);
    for k in 0..n {
        if k > 0 && k + 1 < n && values[k - 1] == values[k] && values[k + 1] == values[k] {
            continue;
        }
        keys.push(Key { at: plan_time(times[k]), value: values[k], interp: Interp::Linear {} });
    }
    Track { keys, extrapolate: Extrapolate::Hold }
}

/// Wrap an angle to `[-pi, pi)`.
pub(crate) fn wrap_pi(a: f32) -> f32 {
    let t = std::f32::consts::TAU;
    (a + std::f32::consts::PI).rem_euclid(t) - std::f32::consts::PI
}

/// Wrap a phase difference to `[-0.5, 0.5)`.
pub(crate) fn wrap_half(x: f32) -> f32 {
    (x + 0.5).rem_euclid(1.0) - 0.5
}

pub(crate) fn frac(x: f32) -> f32 {
    x - x.floor()
}

pub(crate) fn smooth(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

pub(crate) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The world `(x, z)` of a root-frame point `(px, pz)` under a root at `(x, z)` with `heading`.
pub(crate) fn root_to_world(x: f32, z: f32, heading: f32, px: f32, pz: f32) -> [f32; 2] {
    let (s, c) = heading.sin_cos();
    [x + px * c + pz * s, z - px * s + pz * c]
}

/// The root-frame `(x, z)` of a world point under a root at `(x, z)` with `heading`.
pub(crate) fn world_to_root(x: f32, z: f32, heading: f32, wx: f32, wz: f32) -> [f32; 2] {
    let (s, c) = heading.sin_cos();
    let (dx, dz) = (wx - x, wz - z);
    [dx * c - dz * s, dx * s + dz * c]
}

/// The heading (radians, 0 along +Z) of a ground-plane direction.
pub(crate) fn heading_of(dx: f32, dz: f32) -> f32 {
    dx.atan2(dz)
}

/// Times of the output samples from `t0` to `t0 + duration`: every [`SAMPLE_DT`], plus the end.
pub(crate) fn sample_times(t0: f32, duration: f32) -> Vec<f32> {
    let n = (duration / SAMPLE_DT - 1e-4).ceil().max(0.0) as usize;
    let mut out: Vec<f32> = (0..n).map(|k| t0 + k as f32 * SAMPLE_DT).collect();
    out.push(t0 + duration.max(0.0));
    out
}
