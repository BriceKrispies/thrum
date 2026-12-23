//! The performance and its elements (docs/motion-ir.md sections 2, 3, 5, 6, 7, 9 and 11).
//!
//! Serialisation follows section 1.1: structs deny unknown fields, data-carrying enums are
//! internally tagged by `kind`, fields marked *default* in the contract may be omitted and are
//! left out of canonical output at their default.

use crate::scene::Scene;
use crate::style::Style;
use crate::time::{Ease, EmotionKey, Span, TimeRef, Timing};
use crate::track::{Interp, Track};
use crate::util::{is_false, is_zero, is_zero_i32, is_zero_u64};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Performance {
    /// Slug, stable for the life of the document.
    pub id: String,
    pub name: String,
    pub intent: Intent,
    pub timing: Timing,
    /// Bottom first.
    pub layers: Vec<Layer>,
    pub constraints: Vec<Constraint>,
    pub dynamics: Vec<Dynamic>,
    pub style: Style,
    pub policies: Policies,
    pub scene: Scene,
    /// World position and heading at t = 0.
    pub start: Placement,
    pub binding: Binding,
    /// Seed of every deterministic irregularity, at most 2^53.
    pub seed: u64,
    /// Where the body is and how it moves at t = 0 when the performance continues a captured
    /// state; `None` starts at rest at `start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_state: Option<crate::start::StartStateDoc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub position: [f32; 3],
    pub heading_deg: f32,
}

// ----- Intent (section 3) -----

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub brief: String,
    /// Each `0..1`.
    pub qualities: BTreeMap<String, f32>,
    pub must_read: Vec<ReadTarget>,
    #[serde(default)]
    pub camera: Option<ShotCamera>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arcs: Vec<Arc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadTarget {
    pub id: String,
    pub beat: String,
    pub statement: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotCamera {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub distance_heights: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arc {
    pub id: String,
    pub label: String,
    pub span: Span,
}

// ----- Layers and sources (section 5) -----

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerMode {
    Base,
    Add,
    Override,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionLevel {
    Primary,
    Secondary,
    Tertiary,
}

fn unit_weight() -> Track {
    Track { keys: Vec::new(), extrapolate: Default::default() }
}

/// True for the omitted layer weight: a track without keys, which stands for the constant 1.
pub fn is_unit_weight(t: &Track) -> bool {
    t.keys.is_empty()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub id: String,
    pub label: String,
    pub mode: LayerMode,
    pub level: MotionLevel,
    /// Channel patterns; empty = every channel.
    pub mask: Vec<String>,
    /// `0..1` over time. Omitted, it is a track with no keys, which samples as the constant 1
    /// (a keyed constant needs a beat to anchor its key).
    #[serde(default = "unit_weight", skip_serializing_if = "is_unit_weight")]
    pub weight: Track,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mute: bool,
    /// Style keys this layer ignores.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub style_exempt: Vec<String>,
    pub sources: Vec<Source>,
}

impl Layer {
    /// The layer weight at `t` given its keys' resolved times.
    pub fn weight_at(&self, times: &[f32], t: f32) -> f32 {
        if self.weight.keys.is_empty() {
            1.0
        } else {
            self.weight.sample(times, t)
        }
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// Pose-to-pose blocking: whole poses on the beat timeline.
    Poses(PoseSource),
    /// Explicit curves on individual channels.
    Keys(KeySource),
    /// A named procedural cycle over a span.
    Cycle(CycleSource),
    /// A reusable expressive gesture.
    Gesture(GestureSource),
    /// Travel, planned by locomotion.
    Locomotion(LocomotionSource),
    /// Individual authored steps.
    Steps(StepsSource),
    /// An authored jump with a ballistic flight.
    Leap(LeapSource),
    /// A legacy animation sampled over a span.
    Legacy(LegacySource),
}

impl Source {
    pub fn id(&self) -> &str {
        match self {
            Source::Poses(s) => &s.id,
            Source::Keys(s) => &s.id,
            Source::Cycle(s) => &s.id,
            Source::Gesture(s) => &s.id,
            Source::Locomotion(s) => &s.id,
            Source::Steps(s) => &s.id,
            Source::Leap(s) => &s.id,
            Source::Legacy(s) => &s.id,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Source::Poses(_) => "poses",
            Source::Keys(_) => "keys",
            Source::Cycle(_) => "cycle",
            Source::Gesture(_) => "gesture",
            Source::Locomotion(_) => "locomotion",
            Source::Steps(_) => "steps",
            Source::Leap(_) => "leap",
            Source::Legacy(_) => "legacy",
        }
    }

    /// The span and blend fields of a source that has them.
    pub fn span_fields(&self) -> Option<(&Option<Span>, f32, f32)> {
        match self {
            Source::Poses(s) => Some((&s.span, s.blend_in, s.blend_out)),
            Source::Keys(s) => Some((&s.span, s.blend_in, s.blend_out)),
            Source::Cycle(s) => Some((&s.span, s.blend_in, s.blend_out)),
            Source::Legacy(s) => Some((&s.span, s.blend_in, s.blend_out)),
            Source::Locomotion(s) => Some((&s.span, s.blend_in, s.blend_out)),
            Source::Gesture(_) | Source::Steps(_) | Source::Leap(_) => None,
        }
    }

    /// Mutable span and blend fields of a source that has them.
    pub fn span_fields_mut(&mut self) -> Option<(&mut Option<Span>, &mut f32, &mut f32)> {
        match self {
            Source::Poses(s) => Some((&mut s.span, &mut s.blend_in, &mut s.blend_out)),
            Source::Keys(s) => Some((&mut s.span, &mut s.blend_in, &mut s.blend_out)),
            Source::Cycle(s) => Some((&mut s.span, &mut s.blend_in, &mut s.blend_out)),
            Source::Legacy(s) => Some((&mut s.span, &mut s.blend_in, &mut s.blend_out)),
            Source::Locomotion(s) => Some((&mut s.span, &mut s.blend_in, &mut s.blend_out)),
            Source::Gesture(_) | Source::Steps(_) | Source::Leap(_) => None,
        }
    }
}

// ----- Pose sources (section 6.3) -----

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoseRole {
    Key,
    Breakdown,
    Anticipation,
    Overshoot,
    Settle,
    Hold,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseSource {
    pub id: String,
    #[serde(default)]
    pub span: Option<Span>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_in: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_out: f32,
    /// `None` = the first key by time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub keys: Vec<PoseKey>,
}

impl PoseSource {
    pub fn key(&self, id: &str) -> Option<&PoseKey> {
        self.keys.iter().find(|k| k.id == id)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseKey {
    pub id: String,
    pub at: TimeRef,
    pub role: PoseRole,
    /// Channel id -> value; partial poses are allowed.
    pub pose: BTreeMap<String, f32>,
    /// Toward the next pose key.
    pub interp: Interp,
    /// Channel pattern -> interpolation override.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channel_interp: BTreeMap<String, Interp>,
    /// Channel pattern -> seconds late (+) or early (-).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub offsets: BTreeMap<String, f32>,
    /// Id of a key in this source that `pose` is relative to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub goals: Vec<PoseGoal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub style_exempt: Vec<String>,
    /// Why this pose exists.
    pub note: String,
}

fn is_world(s: &Space) -> bool {
    matches!(s, Space::World {})
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseGoal {
    /// An effector control id or a landmark name.
    pub control_or_landmark: String,
    pub target: TargetRef,
    #[serde(default, skip_serializing_if = "is_world")]
    pub space: Space,
    /// `0..1`.
    pub weight: f32,
}

// ----- Key sources, cycles, gestures, legacy (section 6.4) -----

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeySource {
    pub id: String,
    #[serde(default)]
    pub span: Option<Span>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_in: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_out: f32,
    pub tracks: BTreeMap<String, Track>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CycleSource {
    pub id: String,
    #[serde(default)]
    pub span: Option<Span>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_in: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_out: f32,
    pub cycle: String,
    pub params: BTreeMap<String, ParamValue>,
    /// Channel patterns, for cycles that take them (`noise`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
    /// Spans in which the cycle fades out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suppress: Vec<Span>,
    /// Mixed into the cycle's random stream, at most 2^53.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub seed: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamValue {
    Value {
        value: f32,
    },
    /// The parameter ramps over time.
    Track {
        track: Track,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GestureSource {
    pub id: String,
    pub at: TimeRef,
    pub gesture: String,
    pub duration: f32,
    #[serde(default)]
    pub target: Option<TargetRef>,
    pub params: BTreeMap<String, f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacySource {
    pub id: String,
    #[serde(default)]
    pub span: Option<Span>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_in: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_out: f32,
    pub animation: String,
    pub params: BTreeMap<String, f32>,
    #[serde(default)]
    pub emotion: Option<EmotionKey>,
}

// ----- Locomotion (section 6.5) -----

fn is_tangent(f: &Facing) -> bool {
    matches!(f, Facing::Tangent {})
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocomotionSource {
    pub id: String,
    /// `None`: the span is derived from the plan.
    #[serde(default)]
    pub span: Option<Span>,
    /// The start when `span` is `None`; exactly one of `span` and `from`.
    #[serde(default)]
    pub from: Option<TimeRef>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_in: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_out: f32,
    /// `auto`, or a mode name from docs/locomotion.md.
    pub mode: String,
    pub path: Path,
    pub speed: SpeedProfile,
    #[serde(default, skip_serializing_if = "is_tangent")]
    pub facing: Facing,
    /// Degrees per second, overrides the yaw-rate limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_rate: Option<f32>,
    pub gait: BTreeMap<String, f32>,
    pub pins: Vec<FootfallPin>,
    pub end: EndState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Path {
    pub points: Vec<PathPoint>,
    pub smooth: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathPoint {
    pub at: TargetRef,
    #[serde(default)]
    pub facing_deg: Option<f32>,
}

/// Metres per second and metres per second squared.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeedProfile {
    pub cruise: f32,
    pub accel: f32,
    pub decel: f32,
    pub start: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Facing {
    /// Along the path, rate-limited.
    Tangent {},
    /// A world heading, rate-limited.
    Fixed { deg: f32 },
    /// Faces a target while travelling, rate-limited.
    Target { target: TargetRef },
    /// A keyed heading in degrees, not rate-limited.
    Track { track: Track },
}

impl Default for Facing {
    fn default() -> Self {
        Facing::Tangent {}
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EndState {
    Stop { square: bool },
    Continue {},
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootfallPin {
    pub support: String,
    pub index: u32,
    #[serde(default)]
    pub position: Option<[f32; 2]>,
    #[serde(default)]
    pub time: Option<TimeRef>,
    #[serde(default)]
    pub hold_until: Option<TimeRef>,
}

// ----- Steps and leaps (section 6.6) -----

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepsSource {
    pub id: String,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    /// A support effector id.
    pub support: String,
    /// Lift-off (unless `start` says otherwise).
    pub at: TimeRef,
    /// Lift-off relative to the plan's start or to another step of the source, in place of `at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<StepTrigger>,
    /// Seconds of swing, > 0.
    pub duration: f32,
    pub to: StepTarget,
    /// Swing height in len; 0 = the default swing height.
    pub lift: f32,
    /// Horizontal progress of the swing.
    pub ease: Ease,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_until: Option<TimeRef>,
    /// The foot slides along the ground to its target with no lift: a contact that moves.
    #[serde(default, skip_serializing_if = "crate::util::is_false")]
    pub drag: bool,
    /// The contact the step ends in.
    #[serde(default, skip_serializing_if = "StepEnd::is_planted")]
    pub end: StepEnd,
}

/// A step's lift-off relative to something else, seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepTrigger {
    /// `offset` seconds after the plan's start.
    AfterStart { offset: f32 },
    /// `offset` seconds after another step's lift-off.
    AfterLift { step: String, offset: f32 },
    /// `offset` seconds after another step's touch-down.
    AfterTouchDown { step: String, offset: f32 },
}

/// The contact a step ends in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepEnd {
    /// Planted and bearing weight.
    #[default]
    Planted,
    /// On the ground and held without slip, but not bearing weight.
    Resting,
}

impl StepEnd {
    pub fn is_planted(&self) -> bool {
        *self == StepEnd::Planted
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepTarget {
    /// A world point on the scene ground.
    Ground { x: f32, z: f32 },
    /// Displacement of the contact point in len, in the root frame at lift-off.
    Relative { dx: f32, dz: f32 },
    /// The support's rest place under the root at landing.
    Rest {},
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeapSource {
    pub id: String,
    /// The moment the last support leaves the ground.
    pub takeoff: TimeRef,
    pub landing: Landing,
    /// Len above the body's height at take-off, > 0.
    pub apex: f32,
    /// 1 = ballistic; > 1 floats longer.
    pub hang: f32,
    /// Support pattern -> seconds before take-off it leaves.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub push: BTreeMap<String, f32>,
    /// Support pattern -> seconds after landing it touches.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub land: BTreeMap<String, f32>,
    /// `0..1`, how far supports fold in flight.
    pub tuck: f32,
    /// Landing compression depth in len.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Landing {
    /// Len, in the root frame at take-off.
    Displacement { dx: f32, dz: f32, turn_deg: f32 },
    /// Land with the root at the target's ground point.
    Target { target: TargetRef },
}

// ----- Constraints and dynamics (section 7) -----

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Constraint {
    pub id: String,
    pub spec: ConstraintSpec,
    pub span: Span,
    pub blend_in: f32,
    pub blend_out: f32,
    /// `0..1`.
    pub weight: f32,
    /// Orders constraints within a solve phase.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub priority: i32,
    /// Error above which a finding is raised.
    pub tolerance: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConstraintSpec {
    Plant {
        effector: String,
        at: PlantAt,
        /// Held on the ground without slip but not bearing weight: excluded from balance and
        /// loads, free to lift without a shift of weight.
        #[serde(default, skip_serializing_if = "is_false")]
        resting: bool,
    },
    /// A contact patch on a part that is not an effector (a haunch, the belly, the chin) held on
    /// the ground by moving the body.
    Rest {
        /// A landmark name or `bone:<id>`.
        on: String,
        /// Offset of the patch's centre from the landmark, in the landmark bone's frame, in `L`.
        #[serde(default)]
        offset_len: [f32; 3],
        /// Radius of the patch, in `L`; its lowest point is the centre minus the radius.
        radius_len: f32,
        at: RestAt,
    },
    Reach {
        effector: String,
        target: TargetRef,
        offset: [f32; 3],
    },
    LookAt {
        target: TargetRef,
        head_share: f32,
        eyes: bool,
        #[serde(default, skip_serializing_if = "Lead::is_default")]
        lead: Lead,
    },
    Keep {
        landmark: String,
        space: Space,
    },
    Balance {
        margin: f32,
    },
    Aim {
        control: String,
        target: TargetRef,
        axis: [f32; 3],
    },
    Level {
        control: String,
        axes: [bool; 3],
    },
}

/// Where a rest holds its patch: on the ground under it (height only), where it is at the span
/// start, or at a world point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RestAt {
    Ground {},
    Current {},
    World { position: [f32; 3] },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlantAt {
    /// Where the effector is at span start.
    Current {},
    /// A world point.
    Point { point: [f32; 3] },
    /// That point on the scene ground.
    Ground { x: f32, z: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lead {
    pub eyes_s: f32,
    pub head_s: f32,
    pub neck_s: f32,
}

impl Default for Lead {
    fn default() -> Self {
        Lead { eyes_s: 0.0, head_s: 0.08, neck_s: 0.16 }
    }
}

impl Lead {
    pub fn is_default(&self) -> bool {
        *self == Lead::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dynamic {
    pub id: String,
    /// A chain, orient or joint control id.
    pub target: String,
    pub level: MotionLevel,
    /// `0.1..30`.
    pub frequency_hz: f32,
    /// `0.05..4`; below 1 overshoots.
    pub damping: f32,
    /// `0..2`.
    pub gain: f32,
    /// `0..1`.
    pub falloff: f32,
    /// `0..1`.
    pub drag: f32,
    /// `0..1`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gravity: f32,
    #[serde(default)]
    pub span: Option<Span>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_in: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blend_out: f32,
}

// ----- Targets and spaces (section 7.1) -----

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TargetRef {
    /// A named scene target (or a template slot).
    Scene { id: String },
    /// A world point (or a point in the naming element's space).
    Point { point: [f32; 3] },
    /// A landmark of this creature.
    Landmark { id: String },
    /// A landmark plus an offset in reference lengths, in the root frame.
    Relative { anchor: String, offset_len: [f32; 3] },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Space {
    World {},
    Root {},
    Body {},
    Landmark { id: String },
}

impl Default for Space {
    fn default() -> Self {
        Space::World {}
    }
}

// ----- Policies (section 9) -----

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policies {
    pub limits: Vec<LimitPolicy>,
    pub exceptions: Vec<Exception>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitPolicy {
    pub id: String,
    pub channels: Vec<String>,
    pub mode: LimitMode,
    #[serde(default)]
    pub span: Option<Span>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LimitMode {
    /// The soft knee.
    Clamp {},
    /// The knee on a range widened by `excess` of its width, > 0.
    Allow { excess: f32 },
    /// No limit.
    Free {},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExceptionKind {
    HangTime,
    OverCompress,
    BreakLimit,
    Slide,
    Penetrate,
    Imbalance,
    Snap,
    Stretch,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    pub id: String,
    pub span: Span,
    pub kind: ExceptionKind,
    /// Controls or landmarks it covers; empty = whole body.
    pub subjects: Vec<String>,
    pub reason: String,
}

// ----- Binding (section 11) -----

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub proportion_key: Option<String>,
    #[serde(default)]
    pub reference_length: Option<f32>,
    pub requires: Vec<Requirement>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Requirement {
    /// A specific control id.
    Control { id: String },
    /// At least `min` controls in an articulation group.
    Role { role: String, min: u32 },
}

// ----- Lookups -----

impl Performance {
    pub fn beat_index(&self, id: &str) -> Option<usize> {
        self.timing.beats.iter().position(|b| b.id == id)
    }

    /// The source with `id` and the index of its layer.
    pub fn source(&self, id: &str) -> Option<(usize, &Source)> {
        self.layers.iter().enumerate().find_map(|(li, l)| l.sources.iter().find(|s| s.id() == id).map(|s| (li, s)))
    }

    pub fn source_mut(&mut self, id: &str) -> Option<&mut Source> {
        self.layers.iter_mut().flat_map(|l| l.sources.iter_mut()).find(|s| s.id() == id)
    }

    pub fn pose_source(&self, id: &str) -> Option<&PoseSource> {
        match self.source(id) {
            Some((_, Source::Poses(p))) => Some(p),
            _ => None,
        }
    }

    pub fn layer(&self, id: &str) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    /// Every source in layer order.
    pub fn sources(&self) -> impl Iterator<Item = &Source> {
        self.layers.iter().flat_map(|l| l.sources.iter())
    }
}
