//! Public value types of evaluation (docs/motion-evaluation.md sections 1 and 8).

use serde::{Deserialize, Serialize};
use thrum_gen_core::{AnatomyGraph, Pose, RigData, Transform};
use thrum_gen_motion::MotionLevel;
use thrum_gen_rig::Articulation;

/// What a performance is compiled against.
#[derive(Clone, Copy)]
pub struct Subject<'a> {
    pub graph: &'a AnatomyGraph,
    pub rig: &'a RigData,
    pub articulation: &'a Articulation,
}

/// Which layers, constraints, dynamics and style take part in a compile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Select {
    pub layers: LayerSelect,
    pub dynamics: bool,
    pub constraints: bool,
    pub style: bool,
    /// Soft self-collision avoidance (docs/motion-evaluation.md section 6.7); `None` or a
    /// strength of 0 is the plain solve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collide: Option<thrum_gen_rig::CollideOptions>,
}

impl Default for Select {
    fn default() -> Self {
        Select { layers: LayerSelect::All {}, dynamics: true, constraints: true, style: true, collide: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayerSelect {
    All {},
    Only { ids: Vec<String> },
    Without { ids: Vec<String> },
    Levels { levels: Vec<MotionLevel> },
}

impl LayerSelect {
    /// True when the layer takes part.
    pub fn includes(&self, id: &str, level: MotionLevel) -> bool {
        match self {
            LayerSelect::All {} => true,
            LayerSelect::Only { ids } => ids.iter().any(|i| i == id),
            LayerSelect::Without { ids } => !ids.iter().any(|i| i == id),
            LayerSelect::Levels { levels } => levels.contains(&level),
        }
    }
}

/// Compile inputs besides the performance and the subject.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompileOptions {
    pub select: Select,
    /// A moving start; `None`: at rest at `Performance.start`.
    pub start: Option<thrum_gen_locomotion::StartState>,
}

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub struct $name(pub u32);
        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id_type!(
    /// A bound channel: an index into the dense control state.
    ChannelId
);
id_type!(
    /// An effector or chain control that goals and contacts refer to.
    EffectorId
);
id_type!(
    /// A bone of the rig, by index.
    BoneId
);
id_type!(
    /// An interned [`Origin`].
    OriginId
);
id_type!(
    /// An interned landmark name.
    LandmarkId
);
id_type!(
    /// A control of the articulation, by index in `Articulation::controls`.
    ControlId
);

/// The authored element a generated key, goal, plant or track comes from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub element: String,
    pub kind: String,
    pub phase: Option<String>,
}

/// The control state at a time, before the pose solve.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlFrame {
    pub time: f32,
    /// After layers, style, drivers and attitude expansion; indexed by [`ChannelId`].
    pub values: Vec<f32>,
    /// World placement of the creature.
    pub root: Transform,
    /// Constraint and pose-goal goals active at `time`.
    pub goals: Vec<ActiveGoal>,
    /// Follower states at `time`.
    pub followers: Vec<FollowerSample>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SolvePhase {
    Body,
    Limbs,
    Aims,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalKind {
    Plant,
    Reach,
    PoseGoal,
    LookAt,
    Keep,
    Balance,
    Aim,
    Level,
    Stance,
    Swing,
    Rest,
}

/// What a goal acts on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoalSubject {
    Effector { id: EffectorId },
    Landmark { id: LandmarkId },
    Control { id: ControlId },
    Bones { bones: Vec<BoneId> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveGoal {
    pub origin: OriginId,
    pub phase: SolvePhase,
    pub kind: GoalKind,
    pub subject: GoalSubject,
    /// World position; a world direction target for aims.
    pub target: [f32; 3],
    /// Effective weight at the frame's time.
    pub weight: f32,
    pub priority: i32,
    pub tolerance: f32,
    /// Everything else the solve needs for this goal's kind, so a goal can be solved without the
    /// compiled element it came from (`origin` is then only reported).
    #[serde(default)]
    pub params: GoalParams,
}

impl ActiveGoal {
    /// The origin given to goals moved between compiled performances: it names no element.
    pub const FOREIGN: OriginId = OriginId(u32::MAX);
}

/// One part of a look (neck, head or eyes) with its lead applied: the target as the solve at the
/// goal's time sees it, and the part's weight relative to the goal's weight.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeadPart {
    pub target: [f32; 3],
    pub weight_scale: f32,
}

/// The kind-specific parameters of an [`ActiveGoal`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoalParams {
    /// Nothing beyond the target and weight (plants and stances outside a release, reaches,
    /// pose goals, keeps).
    None {},
    /// A plant in its blend-out: the world offset `P - u(t_r)` carried with the foot.
    Release { offset: [f32; 3] },
    /// A look: the head's share of the turn, whether the eyes take part, and each part with its
    /// lead applied (`None` while that part's delayed fade is 0).
    LookAt { head_share: f32, eyes: bool, neck: Option<LeadPart>, head: Option<LeadPart>, gaze: Option<LeadPart> },
    /// Aim the `axis` of the last of `bones` at the target.
    Aim { bones: Vec<BoneId>, axis: [f32; 3] },
    /// Keep the world orientation captured at the start: `rotation` of the last of `bones`, or
    /// for the body its world yaw, pitch and roll in degrees.
    Level { bones: Vec<BoneId>, axes: [bool; 3], rotation: Option<[f32; 4]>, body_angles: Option<[f32; 3]> },
    /// Shrink the support region by `margin` reference lengths.
    Balance { margin: f32 },
    /// A plant or stance that holds its support without bearing weight; `release` as in
    /// `Release`.
    Resting { release: Option<[f32; 3]> },
    /// A rest: the patch centre at `local` (metres) in `bone`'s frame with `radius` (metres),
    /// its lowest point held on the ground and, with `hold`, its horizontal position there.
    Rest { bone: BoneId, local: [f32; 3], radius: f32, hold: Option<[f32; 3]> },
}

impl Default for GoalParams {
    fn default() -> Self {
        GoalParams::None {}
    }
}

/// One follower bone's state: its position in the dynamic's drag frame and its display weight.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowerSample {
    pub dynamic: OriginId,
    pub bone: BoneId,
    pub position: [f32; 3],
    pub weight: f32,
}

/// The state of the creature at a time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub time: f32,
    pub root: Transform,
    /// Model space, one local transform per bone; `morphs` holds `face:shape.*` by morph name.
    pub pose: Pose,
    /// The control state that was solved, by [`ChannelId`].
    pub channels: Vec<f32>,
    pub contacts: Vec<ContactState>,
    pub notes: Vec<SolveNote>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactPhase {
    Planted,
    Swing,
    Free,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactState {
    pub effector: EffectorId,
    pub state: ContactPhase,
    /// The element that plants it.
    pub constraint: Option<OriginId>,
    /// World target of the plant.
    pub target: Option<[f32; 3]>,
    /// World position of the contact point.
    pub position: [f32; 3],
    /// Metres to the target (0 when free).
    pub error: f32,
    /// Metres from the contact point to the blended target the solver aimed at (0 without
    /// goals): near 0 for a lowered plant that slides, large for one the limb cannot hold.
    pub target_error: f32,
    /// On the ground and held without slip, but not bearing weight (a resting plant or a
    /// non-bearing footfall): excluded from balance and loads.
    #[serde(default)]
    pub resting: bool,
    /// Moving along the ground in a planned slide: exempt from the no-slip rule of a plant.
    #[serde(default)]
    pub sliding: bool,
    /// Metres per second while planted.
    pub slip: f32,
    /// Height of the contact point (on the sole) above the ground under it, metres; negative is
    /// penetration, about 0 for a foot standing on the ground.
    pub clearance: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoteCode {
    #[serde(rename = "limit.clamp")]
    LimitClamp,
    #[serde(rename = "reach.unreachable")]
    ReachUnreachable,
    #[serde(rename = "constraint.conflict")]
    ConstraintConflict,
    #[serde(rename = "solve.limit_vs_plant")]
    LimitVsPlant,
    /// A pair of proxies still overlapping beyond its allowance after the correction:
    /// `bone` and `other` are the pair, `wanted` the allowed overlap and `got` the overlap, metres.
    #[serde(rename = "collide.penetration")]
    SelfPenetration,
}

impl NoteCode {
    pub fn as_str(self) -> &'static str {
        match self {
            NoteCode::LimitClamp => "limit.clamp",
            NoteCode::ReachUnreachable => "reach.unreachable",
            NoteCode::ConstraintConflict => "constraint.conflict",
            NoteCode::LimitVsPlant => "solve.limit_vs_plant",
            NoteCode::SelfPenetration => "collide.penetration",
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SolveNote {
    pub code: NoteCode,
    pub origin: Option<OriginId>,
    pub bone: Option<BoneId>,
    /// The second bone of a pair (`collide.penetration`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<BoneId>,
    pub effector: Option<EffectorId>,
    /// Degrees for clamps, metres for reach and contact errors.
    pub wanted: f32,
    pub got: f32,
}

/// The `Debug` text is what it was before `other` existed whenever `other` is `None`, so hashes
/// taken over it do not change for a solve without the self-collision correction.
impl std::fmt::Debug for SolveNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("SolveNote");
        d.field("code", &self.code).field("origin", &self.origin).field("bone", &self.bone);
        if self.other.is_some() {
            d.field("other", &self.other);
        }
        d.field("effector", &self.effector).field("wanted", &self.wanted).field("got", &self.got).finish()
    }
}

/// What each layer, source, style transform, driver, expansion, constraint or follower did to a
/// channel (or a landmark) at a time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Explanation {
    pub channel: String,
    pub time: f32,
    pub value: f32,
    pub neutral: f32,
    pub contributions: Vec<Contribution>,
}

/// One entry of an [`Explanation`]. For a channel, `value` is the amount the entry added to the
/// channel, so `neutral` plus the values of all entries is the channel's value; entries that
/// only inform (style factors applied inside source values, overrides of the bones) carry 0.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contribution {
    pub layer: String,
    pub source: String,
    pub origin: Option<Origin>,
    pub kind: String,
    pub value: f32,
    pub weight: f32,
    pub note: String,
}
