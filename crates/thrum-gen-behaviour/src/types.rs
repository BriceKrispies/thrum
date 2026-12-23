//! Public value types of the performer (docs/performer.md sections 4, 5, 7, 8 and 10).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::ContentHash;
use thrum_gen_intent::{Intention, IntentionTarget, PerformerEvent, Posture, Reason};
use thrum_gen_locomotion::StartState;
use thrum_gen_motion::{Slot, Style};
use thrum_gen_perform::Frame;

/// Whether the body is travelling (`thrum_gen_motion::MotionState`).
pub type Motion = thrum_gen_motion::MotionState;

/// The personality axes that shape the body, each `0..1` (0.5 is neutral).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Personality {
    #[serde(default = "half")]
    pub boldness: f32,
    #[serde(default = "half")]
    pub sociability: f32,
    #[serde(default = "half")]
    pub energy: f32,
    #[serde(default = "half")]
    pub curiosity: f32,
    #[serde(default = "half")]
    pub calm: f32,
    #[serde(default = "half")]
    pub affection: f32,
}

fn half() -> f32 {
    0.5
}

impl Default for Personality {
    fn default() -> Self {
        Personality { boldness: 0.5, sociability: 0.5, energy: 0.5, curiosity: 0.5, calm: 0.5, affection: 0.5 }
    }
}

/// The creature's condition when an instance is created: fatigue and emotion intensities, each
/// `0..1`, emotions by the names of `thrum_gen_core::Emotion`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    #[serde(default)]
    pub fatigue: f32,
    #[serde(default)]
    pub emotion: BTreeMap<String, f32>,
}

/// Which part of an instance the body slot is in. For tracing and the observatory only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseKind {
    Entering,
    Holding,
    Exiting,
    Transition,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentView {
    pub intention: String,
    pub capability: String,
    pub phase: PhaseKind,
}

/// The performer's own state, which the runtime reads to build the percept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerformerState {
    pub posture: Posture,
    pub motion: Motion,
    pub position: [f32; 3],
    /// Degrees.
    pub heading: f32,
    #[serde(default)]
    pub current: Option<CurrentView>,
}

impl PerformerState {
    /// Standing still at `position` facing `heading` degrees.
    pub fn standing(position: [f32; 3], heading: f32) -> PerformerState {
        PerformerState { posture: Posture::Standing, motion: Motion::Still, position, heading, current: None }
    }
}

/// Posture and motion after a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerformerStateSummary {
    pub posture: Posture,
    pub motion: Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepRole {
    Bridge,
    Serve,
}

/// One step of a selection: a capability (index into the repertoire) and its role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub capability: usize,
    pub role: StepRole,
}

/// One capability of a plan with everything bound.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityInstance {
    pub capability: String,
    /// Of the capability and the template it uses (the chosen variant's, when it has variants).
    pub capability_hash: ContentHash,
    pub slot: Slot,
    pub role: StepRole,
    pub variant: Option<usize>,
    /// Quantised to `(max - min) / 64` of each declared range.
    pub params: BTreeMap<String, f32>,
    /// Template slot name -> bound target.
    pub targets: BTreeMap<String, IntentionTarget>,
    /// After personality, condition, manner and the authored style.
    pub style: Style,
    /// Seconds, before tempo.
    pub blend_in: f32,
    /// The start state the instance was compiled from (quantised); the state at planning time
    /// until the instance starts.
    pub start: StartState,
}

/// A join between two instances of a slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    /// Index of the outgoing step in the plan, `None` when it belongs to an earlier plan or the
    /// slot was empty.
    pub from: Option<usize>,
    pub to: usize,
    /// Duration in `SIM_DT` steps.
    pub ticks: u32,
    /// When the outgoing instance stopped being driven.
    pub start_tick: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// The intention id.
    pub intention: String,
    /// Bridges first, the serving capability last.
    pub steps: Vec<CapabilityInstance>,
    /// Posture and motion after the last step.
    pub predicted: PerformerStateSummary,
    /// The tick the plan becomes active.
    pub adopt_tick: u64,
    /// The joins made so far, in order.
    pub transitions: Vec<Transition>,
}

/// Why an intention has no plan. Data carried by the `unserved` event, not an error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unserved {
    pub intention: Intention,
    pub reasons: Vec<Reason>,
}

/// What `intend` did.
#[derive(Clone, Debug, PartialEq)]
pub enum Intended {
    Planned(Plan),
    Amended(Plan),
    Duplicate,
    Unserved(Unserved),
}

/// Level of detail (docs/performer.md section 8.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Detail {
    #[default]
    Full,
    Reduced,
}

/// Current world positions of scene targets by name. Constant across the steps of one `tick`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveInputs {
    #[serde(default)]
    pub targets: BTreeMap<String, [f32; 3]>,
}

impl LiveInputs {
    pub fn none() -> LiveInputs {
        LiveInputs::default()
    }

    pub fn with(mut self, name: impl Into<String>, position: [f32; 3]) -> LiveInputs {
        self.targets.insert(name.into(), position);
        self
    }
}

/// One stepped frame of the performer with the events of the steps a `tick` ran.
#[derive(Clone, Debug, PartialEq)]
pub struct PerformerFrame {
    pub frame: Frame,
    pub state: PerformerState,
    pub events: Vec<PerformerEvent>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PerformerConfig {
    /// Issued with the id `auto.<n>` when the body slot has nothing to do.
    pub default_intention: Option<Intention>,
    /// The creature seed: variants and the seeds of instantiated performances.
    pub seed: u64,
    /// Ticks between `intend` and adoption.
    pub adopt_lead_ticks: u32,
    pub detail: Detail,
    /// Byte capacity of the compile cache.
    pub cache_bytes: usize,
    /// Reference lengths.
    pub aim_tolerance: f32,
    /// Reference lengths: a live target of a body travel instance that moves farther re-plans it.
    pub replan_distance: f32,
}

impl Default for PerformerConfig {
    fn default() -> Self {
        PerformerConfig {
            default_intention: None,
            seed: 0,
            adopt_lead_ticks: 0,
            detail: Detail::Full,
            cache_bytes: 64 << 20,
            aim_tolerance: 0.05,
            replan_distance: 0.5,
        }
    }
}

/// The posture of the motion crate's repertoire data for an intent posture.
pub fn motion_posture(p: Posture) -> thrum_gen_motion::Posture {
    match p {
        Posture::Standing => thrum_gen_motion::Posture::Standing,
        Posture::Sitting => thrum_gen_motion::Posture::Sitting,
        Posture::Lying => thrum_gen_motion::Posture::Lying,
    }
}

/// The intent posture of a repertoire posture.
pub fn intent_posture(p: thrum_gen_motion::Posture) -> Posture {
    match p {
        thrum_gen_motion::Posture::Standing => Posture::Standing,
        thrum_gen_motion::Posture::Sitting => Posture::Sitting,
        thrum_gen_motion::Posture::Lying => Posture::Lying,
    }
}

/// The exit rule as a mind sees it.
pub fn exit_for_mind(e: &thrum_gen_motion::ExitMode) -> thrum_gen_intent::ExitMode {
    match e {
        thrum_gen_motion::ExitMode::Play {} => thrum_gen_intent::ExitMode::Play {},
        thrum_gen_motion::ExitMode::Shorten { factor } => thrum_gen_intent::ExitMode::Shorten { factor: *factor },
        thrum_gen_motion::ExitMode::Skip {} => thrum_gen_intent::ExitMode::Skip {},
    }
}
