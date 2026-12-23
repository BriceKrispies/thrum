//! Control state to pose (`docs/articulation.md` section 9), in the published order of
//! application: attitudes (expanded), chains and orients, joints, body, effectors and goals,
//! gaze, limits.

use crate::articulate::Articulation;
use crate::control::{ChannelTable, ControlState, DenseState, LimitMode};
use crate::expand::expand_attitudes;
use crate::plan::{solve_pose_planned, SolvePlan, SolveScratch};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{Pose, RigData};

/// A position goal for an effector or a chain tip, in model space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Goal {
    /// Effector control id, or a chain control id (the goal then acts on the chain's tip).
    pub effector: String,
    pub position: [f32; 3],
    /// End-segment pitch about the root frame's X, degrees, toe down positive.
    #[serde(default)]
    pub pitch: Option<f32>,
    pub weight: f32,
}

/// How the solve limits joints and which goals it meets.
#[derive(Clone, Copy)]
pub struct SolveOptions<'a> {
    /// The limit mode of a joint axis, asked by channel id: `joint:<bone>:swing.x` (the swing
    /// ellipse), `joint:<bone>:twist`, `joint:<bone>:rx`, `body:pitch`, `body:roll` and
    /// `<effector>:stretch`.
    pub limits: &'a dyn Fn(&str) -> LimitMode,
    pub goals: &'a [Goal],
}

/// `clamp` for every channel.
pub fn clamp_everywhere(_: &str) -> LimitMode {
    LimitMode::Clamp
}

impl Default for SolveOptions<'static> {
    fn default() -> Self {
        SolveOptions { limits: &clamp_everywhere, goals: &[] }
    }
}

/// Limit modes by channel and by bone, with a default: a channel entry wins, then the bone of a
/// `joint:<bone>:*` channel, then `default`.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitTable {
    pub default: LimitMode,
    #[serde(default)]
    pub channels: BTreeMap<String, LimitMode>,
    #[serde(default)]
    pub bones: BTreeMap<String, LimitMode>,
}

impl LimitTable {
    pub fn new(default: LimitMode) -> Self {
        LimitTable { default, ..Default::default() }
    }
    pub fn mode(&self, channel: &str) -> LimitMode {
        if let Some(m) = self.channels.get(channel) {
            return *m;
        }
        let control = channel.rsplit_once(':').map_or(channel, |(c, _)| c);
        control.strip_prefix("joint:").and_then(|b| self.bones.get(b)).copied().unwrap_or(self.default)
    }
}

/// What the solve had to do that the caller may want to know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SolveNote {
    Clamp(ClampNote),
    Unreachable(UnreachableNote),
    Conflict(ConflictNote),
    Unbound(UnboundNote),
}

/// A joint axis the limit policy changed by more than half a degree; angles in degrees.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClampNote {
    pub channel: String,
    pub wanted: f32,
    pub got: f32,
}

/// A goal the limb or chain could not meet; `distance_short` in metres.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnreachableNote {
    pub effector: String,
    pub distance_short: f32,
}

/// Goals on one effector whose raw weights sum above 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictNote {
    pub effector: String,
    pub weight: f32,
}

/// A channel or goal that names nothing in the articulation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnboundNote {
    pub channel: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Solved {
    pub pose: Pose,
    pub notes: Vec<SolveNote>,
}

/// Solve a control state to a pose. Attitudes are expanded first; a state in which every channel
/// is neutral (and no goal is given) returns a copy of the bind pose. Builds a [`SolvePlan`] on
/// each call; callers that solve often keep a plan and use [`solve_pose_planned`].
pub fn solve_pose(art: &Articulation, rig: &RigData, state: &ControlState, opts: &SolveOptions) -> Solved {
    let expanded = expand_attitudes(art, state);
    let plan = SolvePlan::new(art, rig);
    let (dense, unknown) = plan.table.dense(&expanded);
    let mut solved = solve_pose_planned(&plan, rig, &dense, opts, &mut SolveScratch::new());
    solved.notes.extend(unknown.into_iter().map(|channel| SolveNote::Unbound(UnboundNote { channel })));
    solved
}

/// [`solve_pose`] on a dense state that has already been through [`expand_attitudes`], indexed
/// by a table built from `art` (`table` must be `ChannelTable::new(art)`). Builds a plan on each
/// call; see [`solve_pose_planned`].
pub fn solve_pose_dense(art: &Articulation, table: &ChannelTable, rig: &RigData, dense: &DenseState, opts: &SolveOptions) -> Solved {
    let plan = SolvePlan::new(art, rig);
    debug_assert_eq!(plan.table.len(), table.len());
    solve_pose_planned(&plan, rig, dense, opts, &mut SolveScratch::new())
}
