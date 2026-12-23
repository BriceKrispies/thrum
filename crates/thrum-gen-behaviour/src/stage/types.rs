//! The value types of the stage (docs/stage.md sections 2, 9 and 12): what goes in, what comes
//! out, and the state that a snapshot carries. Everything here is serialisable; nothing compiled
//! is part of it.

use crate::core::Place;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_graph::{NodeKind, PostureClass};
use thrum_gen_motion::StartStateDoc;
use thrum_gen_perform::ControlSnapshot;
use thrum_gen_relate::{ChannelOffset, ClassifyMemory, PhaseTiming, RealisedPosture};

/// Schema of a snapshot.
pub const SNAPSHOT_SCHEMA: &str = "ontogen.stage_snapshot/1";

/// How the stage begins.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Start {
    /// Realise the posture and hold its first stable hold node (node-id order).
    Posture { id: String },
    /// Hold this node in the posture its `holds` selector names first.
    Node { id: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageInit {
    /// Yaw (radians) and ground position of the creature.
    pub root: Place,
    pub start: Start,
    pub seed: u64,
    /// Activities started at tick 0; `None`: every activity with no schedule and no `serves`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activities: Option<Vec<String>>,
}

/// Synthesis modes (docs/stage.md section 8.2). Only `allow` is implemented.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SynthesisMode {
    #[default]
    Allow,
    Cached,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageConfig {
    pub synthesis: SynthesisMode,
    pub scheduler: bool,
    pub max_activities: usize,
    pub max_actions: usize,
    pub max_pending: usize,
    pub max_resolutions_per_tick: usize,
    pub max_catchup_steps: u32,
    pub request_log_len: usize,
    pub pending_ttl_s: f32,
    pub cache_bytes: usize,
}

impl Default for StageConfig {
    fn default() -> Self {
        StageConfig {
            synthesis: SynthesisMode::Allow,
            scheduler: true,
            max_activities: 8,
            max_actions: 3,
            max_pending: 8,
            max_resolutions_per_tick: 2,
            max_catchup_steps: 24,
            request_log_len: 256,
            pending_ttl_s: 2.0,
            cache_bytes: 64 << 20,
        }
    }
}

/// What a request names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PerformRef {
    Node {
        id: String,
    },
    Family {
        id: String,
    },
    /// The best node whose `serves` lists the intention kind.
    Intention {
        intention: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestMode {
    #[default]
    Start,
    Stop,
    Replace,
}

/// One request to the stage (docs/stage.md section 2.4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageRequest {
    /// Unique among live requests.
    pub id: String,
    pub perform: PerformRef,
    /// Each 0..1.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub manner: BTreeMap<String, f32>,
    /// Default: the node's priority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(default)]
    pub mode: RequestMode,
    /// A relationship id, or `<id>/<variant>`, tried first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefer: Option<String>,
    /// Runs when this request's performance has ended (`<id>/then`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<Box<StageRequest>>,
}

impl StageRequest {
    /// A plain start of a node.
    pub fn node(id: impl Into<String>, node: impl Into<String>) -> StageRequest {
        StageRequest {
            id: id.into(),
            perform: PerformRef::Node { id: node.into() },
            manner: BTreeMap::new(),
            priority: None,
            mode: RequestMode::Start,
            prefer: None,
            then: None,
        }
    }
}

/// Where a request came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestOrigin {
    Mind,
    Scheduler,
    Chain,
    Init,
}

/// Why a request is refused, or what was degraded (docs/stage.md section 9.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageReason {
    /// `stage.*`, or `relate.<kind>` for a reason from synthesis or realisation.
    pub code: String,
    pub element: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub shortfall_len: f32,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remedies: Vec<String>,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

impl StageReason {
    pub fn new(code: &str, element: impl Into<String>, detail: impl Into<String>) -> StageReason {
        StageReason { code: code.to_string(), element: element.into(), shortfall_len: 0.0, detail: detail.into(), remedies: Vec::new() }
    }
    /// A reason of `thrum-gen-relate`, with its kind as the code.
    pub fn of_relate(r: &thrum_gen_relate::Reason) -> StageReason {
        let kind = serde_json::to_value(r.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        StageReason {
            code: format!("relate.{kind}"),
            element: r.element.clone(),
            shortfall_len: r.shortfall_len,
            detail: r.detail.clone(),
            remedies: r.remedies.iter().map(|m| m.text.clone()).collect(),
        }
    }
}

/// Events of one step, in the fixed order of docs/stage.md section 4.12.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StageEvent {
    Unsupported { request: String, reasons: Vec<StageReason> },
    Degraded { request: Option<String>, issues: Vec<StageReason> },
    Interrupted { request: String, by: String, policy: String, at_phase: String, fraction: f32, latency_ticks: u32, cut: bool },
    Scheduled { node: String, occurrence: u32 },
    Suspended { node: String, by: String },
    Started { request: String, node: String, via: Option<String> },
    Phase { node: String, phase: String },
    Resumed { node: String },
    Arrived { posture: String, node: String },
    Ended { request: Option<String>, node: String, satisfied: bool },
}

impl StageEvent {
    /// The position of the event's group in the order of section 4.12.
    pub fn order(&self) -> u8 {
        match self {
            StageEvent::Unsupported { .. } => 0,
            StageEvent::Degraded { .. } => 1,
            StageEvent::Interrupted { .. } => 2,
            StageEvent::Scheduled { .. } => 3,
            StageEvent::Suspended { .. } => 4,
            StageEvent::Started { .. } => 5,
            StageEvent::Phase { .. } => 6,
            StageEvent::Resumed { .. } => 7,
            StageEvent::Arrived { .. } => 8,
            StageEvent::Ended { .. } => 9,
        }
    }
    pub fn kind(&self) -> &'static str {
        match self {
            StageEvent::Unsupported { .. } => "unsupported",
            StageEvent::Degraded { .. } => "degraded",
            StageEvent::Interrupted { .. } => "interrupted",
            StageEvent::Scheduled { .. } => "scheduled",
            StageEvent::Suspended { .. } => "suspended",
            StageEvent::Started { .. } => "started",
            StageEvent::Phase { .. } => "phase",
            StageEvent::Resumed { .. } => "resumed",
            StageEvent::Arrived { .. } => "arrived",
            StageEvent::Ended { .. } => "ended",
        }
    }
}

/// An event with the tick of the step that raised it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimedEvent {
    pub tick: u64,
    #[serde(flatten)]
    pub event: StageEvent,
}

// ------------------------------------------------------------------ state

/// The hold: exactly one at all times; it owns the posture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoldState {
    pub node: String,
    /// The realised posture the hold's base is: the destination of the bridge that arrived, or
    /// the realisation at the start or at a continuous adoption.
    pub realised: RealisedPosture,
    /// Time in the hold's template, in ticks (wrapped by the template's loop span when sampled).
    pub local_ticks: u64,
    pub entered_tick: u64,
    pub request: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivityState {
    pub node: String,
    /// Own clock, in ticks, advanced by one every step from the start; unused when the node
    /// names a shared clock.
    pub clock_ticks: u64,
    /// 0..1 amplitude of the contribution.
    pub weight: f32,
    pub occurrence: u32,
    pub request: Option<String>,
    pub start_order: u64,
    pub started_tick: u64,
    /// Causes of a suspension: `posture`, or the node ids of claimants. Empty: contributing.
    pub causes: BTreeSet<String>,
    pub suspended_since: Option<u64>,
}

/// Where an action is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStage {
    /// The hold is reorganising for it (the accommodation bridge runs).
    Accommodating,
    Running,
    /// Its template has passed its last support-free beat; the return bridge runs.
    Returning,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionState {
    pub node: String,
    pub kind: NodeKind,
    pub local_ticks: u64,
    pub request: String,
    pub start_order: u64,
    pub priority: i32,
    pub stage: ActionStage,
    /// The beat whose `phase` event was raised last.
    pub beat: Option<String>,
    pub then: Option<Box<StageRequest>>,
    pub requested_tick: u64,
}

/// What a bridge is for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgePurpose {
    /// A hold change: `node` becomes the hold at arrival.
    Hold { node: String },
    /// The hold reorganises so that `action` can run.
    Accommodate { action: String },
    /// The hold returns to its own posture after `action`.
    Return { action: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeState {
    pub relationship: String,
    pub variant: Option<String>,
    pub destination: String,
    pub purpose: BridgePurpose,
    /// The state it was synthesized from (base layer only).
    pub start: StartStateDoc,
    /// The posture classes of the start state, for the report.
    pub start_class: String,
    pub local_ticks: u64,
    pub duration_ticks: u64,
    pub phases: Vec<PhaseTiming>,
    /// Phases whose `phase` event was raised.
    pub phases_raised: Vec<String>,
    pub request: String,
    pub started_tick: u64,
    /// The posture the bridge left (its origin, for the dwell rule).
    pub origin_posture: String,
    pub origin_hold: String,
    pub settle_s: f32,
    pub realised: RealisedPosture,
    /// A path: the posture the request is finally for, while this bridge only reaches an intermediate one.
    #[serde(default)]
    pub onward: Option<String>,
}

/// The hold reorganised for an action: the posture the hold stood in before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Accommodation {
    pub action: String,
    pub supports_free: Vec<String>,
    pub previous: RealisedPosture,
    pub since: u64,
    /// The next tick at which a failed return is resolved again.
    pub next_try: u64,
}

/// A request accepted and not yet admitted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub request: StageRequest,
    pub seq: u64,
    pub origin: RequestOrigin,
    pub accepted_tick: u64,
    /// Not decided before this tick (a leave tick or the end of a dwell window).
    pub not_before: u64,
    /// The tick at which the request first arrived, for latencies.
    pub arrival_tick: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScheduleEntry {
    pub due: u64,
    pub occurrence: u32,
    pub cooldown_until: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SchedulerState {
    pub nodes: BTreeMap<String, ScheduleEntry>,
    pub quiet_until: u64,
    /// The tick of the last admitted request from the mind.
    pub mind_tick: Option<u64>,
}

/// An inertial offset of one channel, with the tick of the switch that set it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OffsetEntry {
    pub offset: ChannelOffset,
    pub since: u64,
}

/// What became of one request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RequestOutcome {
    pub request: String,
    pub node: String,
    pub origin: RequestOrigin,
    pub arrival_tick: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_tick: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrived_tick: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_tick: Option<u64>,
    /// `pending`, `started`, `arrived`, `ended`, `satisfied`, `unsupported`, `interrupted`, `superseded`.
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<StageReason>,
}

/// A bridge the stage synthesized.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeRecord {
    pub tick: u64,
    pub request: String,
    pub relationship: String,
    pub variant: Option<String>,
    pub destination: String,
    pub purpose: String,
    /// `<best posture>:<support states P/R/F/S>:<origin>`.
    pub start_class: String,
    pub start_summary: serde_json::Value,
    pub duration_s: f32,
    pub phases: Vec<PhaseTiming>,
    /// Candidates tried before this one, with why they failed.
    pub considered: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AcceptedRequest {
    pub tick: u64,
    pub seq: u64,
    pub request: StageRequest,
}

/// The whole state of a stage (docs/stage.md section 2.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageState {
    pub tick: u64,
    pub seq: u64,
    pub start_order: u64,
    pub root: Place,
    pub hold: HoldState,
    pub activities: Vec<ActivityState>,
    pub actions: Vec<ActionState>,
    pub bridge: Option<BridgeState>,
    pub accommodation: Option<Accommodation>,
    pub clocks: BTreeMap<String, u64>,
    pub offsets: BTreeMap<String, OffsetEntry>,
    pub pending: Vec<Pending>,
    /// Submitted since the last step.
    pub inbox: Vec<Pending>,
    /// The last three outputs (composed channels with offsets), oldest first.
    pub previous: Vec<ControlSnapshot>,
    /// Dense base values (bridge or hold, without activities and offsets) of the last three steps.
    pub base_previous: Vec<Vec<f32>>,
    pub classify: ClassifyMemory,
    pub scheduler: SchedulerState,
    pub log: Vec<AcceptedRequest>,
    pub outcomes: Vec<RequestOutcome>,
    pub bridges: Vec<BridgeRecord>,
    /// The best classified posture of the last step and whether it was inside.
    pub posture: Option<(String, bool)>,
    /// Effects of completed performances.
    pub effects: BTreeMap<String, f32>,
    /// The follower bank: bone, position, velocity.
    pub followers: Vec<(u32, [f32; 3], [f32; 3])>,
    /// Display weight of the followers, 0..1, moved continuously.
    pub follower_weight: f32,
    /// Each support's contact in the last solved frame (what a capture outside a bridge reads).
    pub contacts: Vec<thrum_gen_motion::SupportStartDoc>,
}

/// One layer of the active set, as shown.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActiveView {
    pub node: String,
    pub kind: NodeKind,
    /// An activity's clock, seconds.
    pub clock_s: f32,
    /// A hold's or action's local time, seconds.
    pub local_s: f32,
    pub beat: Option<String>,
    pub weight: f32,
    pub suspended: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeView {
    pub relationship: String,
    pub variant: Option<String>,
    pub phases: Vec<String>,
    pub progress: f32,
    pub purpose: String,
}

/// A contact of the solved frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactView {
    pub support: String,
    /// `planted`, `resting`, `swing` or `free`.
    pub state: String,
    pub position: [f32; 3],
}

/// What one step produced (docs/stage.md section 9.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageFrame {
    pub tick: u64,
    pub hold: String,
    pub hold_posture: String,
    /// The best classified posture, whether it is inside, and its class.
    pub posture: String,
    pub inside: bool,
    pub class: PostureClass,
    pub active: Vec<ActiveView>,
    pub bridge: Option<BridgeView>,
    pub contacts: Vec<ContactView>,
    /// Why the measured state is not inside the hold's own posture (empty when it is).
    pub hold_misses: Vec<String>,
    pub cost: StepCost,
    pub events: Vec<StageEvent>,
}

/// The cost of a step, as counts (docs/stage.md section 8.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StepCost {
    pub sources: u32,
    pub channels_sampled: u32,
    pub solves: u32,
    pub syntheses: u32,
    pub compiles: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageSnapshot {
    pub schema: String,
    pub graph_hash: String,
    pub signature: String,
    pub state: StageState,
}
