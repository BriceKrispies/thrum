//! Relationships: how the body gets from one performance or posture to another
//! (docs/motion-relationships.md section 3).

use crate::condition::GraphCondition;
use crate::node::InterruptTable;
use crate::posture::{ReachBand, SupportPlace, SupportState};
use crate::selector::Selector;
use crate::util::{const_default, is_default};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_motion::{Ease, ExceptionKind, Interp, PerformanceRef, Requirement, TargetRef};

const_default! {
    (d_continuous_body, is_continuous_body, f32, 0.15),
    (d_continuous_pose, is_continuous_pose, f32, 0.25),
    (d_tolerance, is_tolerance, f32, 0.03),
    (d_max_pose, is_max_pose, f32, 0.25),
    (d_max_body, is_max_body, f32, 0.15),
}

/// A rule or an explicit connection between two states of the graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relationship {
    pub id: String,
    /// Postures, families, nodes, or origins: `bridge:<relationship>`, `phase:<relationship>.<phase>`;
    /// `*` is any state, including mid-transition.
    pub from: Selector,
    /// Postures, families, nodes; `*` only for recovery.
    pub to: Selector,
    /// Measured predicates the start state must satisfy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<GraphCondition>,
    pub mechanism: Mechanism,
    /// Overrides of the realised destination.
    #[serde(default, skip_serializing_if = "is_default")]
    pub destination: DestinationOverrides,
    pub constraints: Constraints,
    pub timing: RelTiming,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variants: BTreeMap<String, Variant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<BridgePatch>,
    /// Keyed by phase id.
    pub interrupts: InterruptTable,
    /// Among relationships that match equally specifically.
    pub priority: i32,
    /// What the body must have (docs/motion-ir.md section 11).
    pub requires: Vec<Requirement>,
    /// What the transition should communicate.
    pub intent: String,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mechanism {
    Compose {},
    Continuous {
        #[serde(default = "d_continuous_body", skip_serializing_if = "is_continuous_body")]
        max_body_len: f32,
        #[serde(default = "d_continuous_pose", skip_serializing_if = "is_continuous_pose")]
        max_pose: f32,
    },
    Choreography {
        phases: Vec<PhaseSpec>,
    },
    Authored {
        performance: PerformanceRef,
        gate: AuthoredGate,
        phases: Vec<BeatPhase>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback: Option<Box<Mechanism>>,
    },
}

impl Mechanism {
    /// The name of the mechanism as written in the `kind` tag.
    pub fn kind(&self) -> &'static str {
        match self {
            Mechanism::Compose {} => "compose",
            Mechanism::Continuous { .. } => "continuous",
            Mechanism::Choreography { .. } => "choreography",
            Mechanism::Authored { .. } => "authored",
        }
    }
}

/// Overrides of the realised destination posture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DestinationOverrides {
    /// Replaces the posture placement bands for the supports they name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placement: Vec<SupportPlace>,
    /// Merged over the posture pose.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pose: BTreeMap<String, f32>,
    /// Replaces the posture reach bands for the supports they name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reach: Vec<ReachBand>,
}

/// What a synthesised bridge must keep true.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    /// Supports that must not lift.
    pub keep_planted: Vec<Selector>,
    /// Loaded supports at every instant.
    pub min_planted: u32,
    /// The centre of mass inside the loaded contacts by this much; negative allows a fall.
    pub balance_margin_len: f32,
    /// The body stays this far above the ground except at declared rests.
    pub body_clearance_len: f32,
    /// L/s on any planted contact.
    pub max_slip: f32,
    /// Exceptions the result may declare.
    pub allow: Vec<ExceptionKind>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelTiming {
    pub duration_s: [f32; 2],
    /// Defaults to the graph `inertial_settle_s`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle_s: Option<f32>,
}

/// One phase of a choreography: what happens, and when it starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhaseSpec {
    /// Unique in the relationship.
    pub id: String,
    pub act: Act,
    pub start: Trigger,
    /// Weight of this phase duration; positive.
    pub share: f32,
    pub ease: Ease,
    /// `Style` and `Not` only, evaluated once on the effective style at plan time; a closed gate skips the phase.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gate: Vec<GraphCondition>,
    /// Evaluated on the start state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_if: Vec<GraphCondition>,
    /// What holds when it ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guarantees: Vec<GraphCondition>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    /// The bridge start (or, inside a `FootStep`, the phase start) plus delay.
    Start { delay_s: f32 },
    /// The other phase start plus offset.
    With { phase: String, offset_s: f32 },
    /// The other phase start plus `at` of its duration (1 is its end) plus offset.
    After { phase: String, at: f32, offset_s: f32 },
    /// A named event of an earlier phase plus offset.
    Event { event: String, offset_s: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Act {
    /// A small move against what follows.
    Anticipate {
        amount: f32,
    },
    /// Move the centre of mass projection off some contacts onto others.
    ShiftWeight {
        off: Selector,
        onto: Selector,
        amount: f32,
    },
    /// Lift without placing: the supports become free.
    Release {
        supports: Selector,
    },
    /// Authored per-foot steps.
    Feet {
        steps: Vec<FootStep>,
    },
    /// Rock the pelvis from side to side, advancing the unloaded hind support.
    Rock {
        cycles: u32,
        amplitude: f32,
        advance_len: f32,
    },
    /// Move touching supports or rests along the ground.
    Slide {
        select: Selector,
        to: RelPlace,
        drag: f32,
    },
    /// Turn the body about rest patches so they stay put.
    Pivot {
        about: Vec<String>,
        pitch: PivotTo,
        yaw: PivotTo,
    },
    /// A body path with a leading end.
    MoveBody {
        to: BodyTarget,
        lead: BodyLead,
        via: Vec<BodyVia>,
    },
    /// Lower until these rests touch (empty: the destination required rests the start lacks).
    Rest {
        rests: Vec<String>,
    },
    /// Rise until these clear (empty: the start rests the destination lacks).
    Unrest {
        rests: Vec<String>,
    },
    /// Bring free or resting supports toward a lower reach ratio.
    Fold {
        select: Selector,
        ratio: Option<f32>,
    },
    /// Toward a higher reach ratio.
    Unfold {
        select: Selector,
        ratio: Option<f32>,
    },
    /// Chains toward a shape, each with its own timing.
    Shape {
        chains: Vec<ChainTiming>,
    },
    /// Overshoot and damped return of the named controls.
    Settle {
        targets: Vec<Selector>,
        amount: f32,
        time_s: f32,
    },
    /// Bring the root to rest from its gait, with the squaring steps.
    Stop {
        square: bool,
    },
    /// Turn the root on the spot.
    Turn {
        to: TurnTo,
        rate_dps: Option<f32>,
    },
    /// Override follower parameters inside the phase.
    Follow {
        target: String,
        frequency_hz: Option<f32>,
        damping: Option<f32>,
        gain: Option<f32>,
        drag: Option<f32>,
    },
    Reach {
        effector: String,
        to: TargetRef,
        hold_s: f32,
    },
    /// An authored fragment inside the choreography.
    Perform {
        performance: PerformanceRef,
        mask: Vec<String>,
    },
    Hold {
        seconds: f32,
    },
}

impl Act {
    /// The name of the act as written in the `kind` tag.
    pub fn kind(&self) -> &'static str {
        match self {
            Act::Anticipate { .. } => "anticipate",
            Act::ShiftWeight { .. } => "shift_weight",
            Act::Release { .. } => "release",
            Act::Feet { .. } => "feet",
            Act::Rock { .. } => "rock",
            Act::Slide { .. } => "slide",
            Act::Pivot { .. } => "pivot",
            Act::MoveBody { .. } => "move_body",
            Act::Rest { .. } => "rest",
            Act::Unrest { .. } => "unrest",
            Act::Fold { .. } => "fold",
            Act::Unfold { .. } => "unfold",
            Act::Shape { .. } => "shape",
            Act::Settle { .. } => "settle",
            Act::Stop { .. } => "stop",
            Act::Turn { .. } => "turn",
            Act::Follow { .. } => "follow",
            Act::Reach { .. } => "reach",
            Act::Perform { .. } => "perform",
            Act::Hold { .. } => "hold",
        }
    }
}

/// One foot step of a `Feet` act.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootStep {
    /// Supports; several are stepped in support order, one every `stagger_s`.
    pub select: Selector,
    pub to: RelPlace,
    /// Within the phase: `Start { delay }` is the phase start; `Event { "land:<support>" }` follows another foot.
    pub start: Trigger,
    /// Least spacing between the supports of one selection.
    #[serde(default, skip_serializing_if = "is_default")]
    pub stagger_s: f32,
    /// Swing height in L; 0 is the default swing height.
    #[serde(default, skip_serializing_if = "is_default")]
    pub lift: f32,
    /// Horizontal progress of the swing.
    pub ease: Ease,
    /// 0..1: how much of the swing the foot stays on the ground, sliding.
    #[serde(default, skip_serializing_if = "is_default")]
    pub drag: f32,
    /// A support already within this of its target does not step.
    #[serde(default = "d_tolerance", skip_serializing_if = "is_tolerance")]
    pub tolerance_len: f32,
}

/// Where a support or rest goes on the ground.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelPlace {
    /// Where the realised destination places it.
    Destination {},
    /// Where it is now.
    Current {},
    /// Its rest place under the body.
    RestPlace {},
    /// Displacement in L, root frame at the start of the act: +X left, +Z forward.
    Relative { dx: f32, dz: f32 },
    /// The ground below a landmark, plus a displacement.
    Under { landmark: String, dx: f32, dz: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BodyTarget {
    /// Height, fore-aft, pitch, roll of the realised destination.
    Destination {},
    /// The height only, `fraction` of the way from the start to the destination.
    Height {
        fraction: f32,
    },
    Offset {
        move_len: [f32; 3],
        pitch_deg: f32,
    },
}

/// Which end of the body goes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyLead {
    Together,
    Front,
    Rear,
    Head,
}

/// An intermediate body pose of a `MoveBody` path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyVia {
    /// 0..1 of the phase.
    pub at: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fore_aft_len: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_deg: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PivotTo {
    Keep {},
    Destination {},
    By { deg: f32 },
}

/// The timing of one chain of a `Shape` act.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainTiming {
    /// Chain controls.
    pub select: Selector,
    pub to: ShapeTarget,
    /// 0..1 of the phase: the chain starts this late (follow-through).
    pub delay: f32,
    pub ease: Ease,
    /// Fraction of the move passed before returning.
    #[serde(default, skip_serializing_if = "is_default")]
    pub overshoot: f32,
    /// 0..1 of the phase spent returning from the overshoot.
    #[serde(default, skip_serializing_if = "is_default")]
    pub settle: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShapeTarget {
    Destination {},
    Pose {
        values: BTreeMap<String, f32>,
    },
    /// -1 uncoil .. 1 coil.
    Curl {
        amount: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TurnTo {
    Destination {},
    Heading { deg: f32 },
    By { deg: f32 },
    Target { target: TargetRef },
}

/// A named set of changes to a relationship, chosen explicitly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    pub style: BTreeMap<String, f32>,
    pub phases: Vec<PhaseOp>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PhaseOp {
    Skip {
        phase: String,
    },
    /// `after` is the phase it follows in the list (`None`: first).
    Insert {
        after: Option<String>,
        spec: PhaseSpec,
    },
    /// `spec.id` equals `phase`.
    Replace {
        phase: String,
        spec: PhaseSpec,
    },
    Edit {
        phase: String,
        set: PhaseFields,
    },
}

/// The fields of a phase an `Edit` may change; `None` leaves a field unchanged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhaseFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<Ease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Trigger>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<Vec<GraphCondition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_if: Option<Vec<GraphCondition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guarantees: Option<Vec<GraphCondition>>,
    /// `Anticipate.amount`, `ShiftWeight.amount`, `Settle.amount`, `Rock.amplitude`, `Hold.seconds`; invalid on other acts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f32>,
}

/// A hand fix kept with the relationship, in phase-local time and posture-relative values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgePatch {
    pub id: String,
    pub phase: String,
    pub edits: Vec<PatchEdit>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PatchEdit {
    /// Add or replace a key at `at` (0..1 of the phase).
    Key { channel: String, at: f32, value: f32, base: PatchBase, interp: Interp },
    /// Retime a generated key.
    Move { key: String, at: f32 },
    /// Remove a generated key.
    Drop { key: String },
}

/// What a patch key value is relative to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchBase {
    Destination,
    Start,
    Neutral,
}

/// A clip a creator fixed by hand, stable only inside its gate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthoredGate {
    /// The best inside match must be one of these.
    pub posture: Selector,
    /// The start state it was authored from (partial).
    pub control: BTreeMap<String, f32>,
    /// Supports named here must be in that state.
    pub support_states: BTreeMap<String, SupportState>,
    /// Max-normalised pose distance over `control`.
    #[serde(default = "d_max_pose", skip_serializing_if = "is_max_pose")]
    pub max_pose: f32,
    /// Body displacement from `control`.
    #[serde(default = "d_max_body", skip_serializing_if = "is_max_body")]
    pub max_body_len: f32,
}

/// A beat of an authored clip named as a phase.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeatPhase {
    pub beat: String,
    pub phase: String,
}

impl Relationship {
    /// The phases of a choreography relationship, or of its authored fallback; empty otherwise.
    pub fn phases(&self) -> &[PhaseSpec] {
        fn of(m: &Mechanism) -> &[PhaseSpec] {
            match m {
                Mechanism::Choreography { phases } => phases,
                Mechanism::Authored { fallback: Some(f), .. } => of(f),
                _ => &[],
            }
        }
        of(&self.mechanism)
    }
}
