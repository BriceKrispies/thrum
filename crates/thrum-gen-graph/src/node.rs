//! Performances and their contracts (docs/performance-graph.md sections 3, 4 and 6).

use crate::condition::GraphCondition;
use crate::selector::Selector;
use crate::util::{const_default, is_default};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_motion::{Bind, PerformanceRef};

/// A performance of the graph: a motion template and what it needs and leaves behind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    /// `idle`, `rest`, `groom`, `attend`, `react`, ...
    pub family: String,
    pub kind: NodeKind,
    /// A motion template (inline or file + hash).
    pub performance: PerformanceRef,
    pub contract: Contract,
    /// Intention kinds (docs/performer.md).
    pub serves: Vec<String>,
    /// Intention fields to template parameters and slots.
    pub binds: Vec<Bind>,
    pub priority: i32,
    /// Style sheets this node responds to (section 7).
    pub styles: Vec<String>,
    /// For activities and idle actions (section 6).
    pub schedule: Option<Schedule>,
    /// A shared clock; activities only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<String>,
    /// Posture family to amplitude gain; activities only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub posture_gain: BTreeMap<String, f32>,
    pub notes: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// A persistent state of the whole body in one posture.
    Hold,
    /// A continuous behaviour that runs alongside a hold on its own clock.
    Activity,
    /// A discrete performance that borrows part or all of the body.
    Action,
    /// An action that may pre-empt anything below its priority.
    Reaction,
    /// A hold that owns the supports and the root and moves the root through the world.
    Travel,
}

impl NodeKind {
    /// The rank of the layer-order key: hold 0 (a running travel node is the hold while it
    /// runs), activity 1, action 2, reaction 3.
    pub fn rank(self) -> u8 {
        match self {
            NodeKind::Hold | NodeKind::Travel => 0,
            NodeKind::Activity => 1,
            NodeKind::Action => 2,
            NodeKind::Reaction => 3,
        }
    }
    /// True for the kinds that govern the body (a hold, or a travel, which is a hold in every respect).
    pub fn governs_body(self) -> bool {
        matches!(self, NodeKind::Hold | NodeKind::Travel)
    }
    /// True for kinds with no end of their own: they last until replaced or released.
    pub fn open_ended(self) -> bool {
        matches!(self, NodeKind::Hold | NodeKind::Activity | NodeKind::Travel)
    }
}

/// What a performance needs and leaves behind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    /// Any one must hold; empty means anywhere.
    pub entry: Vec<Entry>,
    /// Posture selector that must stay true while active (holds, activities).
    pub holds: Option<Selector>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub base: BaseMode,
    /// Declared claims; effective claims also include derived ones (section 4.2).
    pub claims: Vec<Claim>,
    /// States it may end in.
    pub exit: Vec<Exit>,
    pub interrupts: InterruptTable,
    /// Beats in which it may be left without counting as an interruption.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit_beats: Vec<String>,
    /// Beats at which a looping hold may be joined mid-loop.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub join_beats: Vec<String>,
    /// After being suspended or interrupted.
    pub resume: Resume,
    /// Persistent state changes.
    pub effects: Vec<Effect>,
    /// Timing relations to other active performances.
    pub sync: Vec<BeatSync>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseMode {
    /// The pose is the realised posture; the template contributes deltas over it.
    #[default]
    Realised,
    /// The template alone defines the pose.
    Template,
}

/// Where a performance may begin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Posture ids and families: `family:seated`, `sit`, `*`.
    pub posture: Selector,
    /// All must hold of the state (section 4.5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<GraphCondition>,
    /// Template parameters set when started through this entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bind: BTreeMap<String, f32>,
    /// The beat the template starts at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_beat: Option<String>,
}

/// Where the body is when the performance ends, per way of ending.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exit {
    pub posture: Selector,
    pub when: ExitWhen,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post: Vec<GraphCondition>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExitWhen {
    End {},
    Interrupted {},
    Beat { beat: String },
}

/// A claim on a resource of the body (section 4.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    /// A control or group, a support, `root`, `posture`, or `goal:look`.
    pub resource: Selector,
    pub mode: ClaimMode,
    /// Applies only during these beats; empty means the whole performance.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beats: Vec<String>,
    /// For `goal:` resources: which parts; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<GoalPart>,
    /// Support modes: at least this many of the matched supports; `None` means all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimMode {
    /// This performance alone drives the resource.
    Exclusive,
    /// Contributes on top of whatever else drives it.
    Additive,
    /// Only reads it.
    Shared,
    /// The support is off the ground and driven by this performance.
    SupportFree,
    /// The supports stay planted and bear load.
    SupportPlanted,
    /// The supports keep touching the ground without load.
    SupportResting,
}

impl ClaimMode {
    /// True for the three support modes.
    pub fn is_support(self) -> bool {
        matches!(self, ClaimMode::SupportFree | ClaimMode::SupportPlanted | ClaimMode::SupportResting)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalPart {
    Eyes,
    Head,
    Neck,
}

/// The one interruption type: nodes key it by beat id, relationships by phase id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterruptTable {
    pub default: InterruptPolicy,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub at: BTreeMap<String, InterruptPolicy>,
    /// A request below this priority never interrupts.
    #[serde(default, skip_serializing_if = "is_default")]
    pub min_priority: i32,
}

impl InterruptTable {
    /// Every policy of the table, the default first, then by key.
    pub fn policies(&self) -> impl Iterator<Item = (Option<&str>, &InterruptPolicy)> {
        std::iter::once((None, &self.default)).chain(self.at.iter().map(|(k, p)| (Some(k.as_str()), p)))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InterruptPolicy {
    /// Leave at once.
    Free {},
    /// The beat or phase completes first, bounded by `defaults.max_finish_s`.
    Finish {},
    /// As `finish`, but a reaction waits too; bounded by `defaults.max_protect_s`.
    Protect {},
    /// The named relationship is synthesised from the current state first.
    Recover { relationship: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Resume {
    None {},
    Restart {},
    Continue { max_age_s: f32, posture: Selector },
}

const_default! {
    (d_clamp, is_clamp, [f32; 2], [0.0, 1.0]),
    (d_tempo_window, is_tempo_window, [f32; 2], [0.8, 1.25]),
    (d_wait_max, is_wait_max, f32, 0.5),
    (d_mind_cooldown, is_mind_cooldown, f32, 2.0),
}

/// A small persistent fact kept by the runtime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    pub key: String,
    pub op: EffectOp,
    pub value: f32,
    /// When it applies.
    pub on: EffectOn,
    /// 0 means persistent; otherwise exponential decay toward 0.
    #[serde(default, skip_serializing_if = "is_default")]
    pub half_life_s: f32,
    #[serde(default = "d_clamp", skip_serializing_if = "is_clamp")]
    pub clamp: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectOp {
    Add,
    Set,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectOn {
    Start {},
    End {},
    Interrupted {},
    Beat { beat: String },
}

/// Aligns the start of this node beat with the start of another active node beat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeatSync {
    /// Node id of another active performance.
    pub with: String,
    /// This node beat.
    pub beat: String,
    /// That node beat.
    pub to: String,
    /// Tempo factors this node may use to meet it.
    #[serde(default = "d_tempo_window", skip_serializing_if = "is_tempo_window")]
    pub tempo_window: [f32; 2],
    /// Longest the start may be delayed.
    #[serde(default = "d_wait_max", skip_serializing_if = "is_wait_max")]
    pub wait_max_s: f32,
}

/// What the idle scheduler needs (section 6).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    /// Idle interval range between starts.
    pub every_s: [f32; 2],
    /// Only if these hold.
    pub when: Vec<GraphCondition>,
    /// Relative likelihood among candidates.
    pub weight: f32,
    pub cooldown_s: f32,
    /// The scheduler may propose it when it needs the hold to reorganise.
    #[serde(default, skip_serializing_if = "is_default")]
    pub allow_accommodation: bool,
    /// No scheduled start this long after a request from the mind.
    #[serde(default = "d_mind_cooldown", skip_serializing_if = "is_mind_cooldown")]
    pub mind_cooldown_s: f32,
}
