//! `thrum-gen-perform`: motion construction and evaluation (docs/motion-evaluation.md).
//!
//! [`compile`] turns a `Performance` and a creature into an immutable [`CompiledPerformance`];
//! [`sample`] gives the creature's [`Frame`] at a time as a pure function of the two.
//! [`sample_channels`] and [`solve`] are its two halves. [`explain`], [`expand`] and [`bake`]
//! read the same compiled data.

mod bake;
mod binding;
pub mod collide;
pub mod compile;
mod compiled;
mod dynamics;
mod eval;
mod evaluator;
mod explain;
pub mod library;
mod mask;
pub mod measure;
mod observe;
mod query;
mod snapshot;
mod types;
mod util;

pub use bake::{bake, frame_time, BakeError, BakedClip, BakedContact};
pub use binding::{BindingClass, BindingIssue, BindingReport, IssueKind};
pub use collide::{penetrations, PairPenetration};
pub use compile::compile;
pub use compile::fold::{EventKey, SupportState, TravelKind, WorldEvent, WorldState};
pub use compiled::CompiledPerformance;
pub use dynamics::{follower_lag, step_matrix, DynamicParams, FollowerBank, FollowerParams, FollowerState};
pub use evaluator::SubjectEvaluator;
pub use explain::{explain, explain_landmark};
pub use library::gestures::Expansion;
pub use mask::ChannelMask;
pub use observe::{observe, observe_pose, BoneWorld, Observed, SupportObserved};
pub use query::{
    follower_targets, rest_states, sample_channels_extrapolated, sample_goals, solve_with, start_state_at, FollowerBone, LeapTimes, ResolvedBeat,
    ResolvedConstraint, ResolvedKey, RestState, SolveWith,
};
pub use snapshot::{locomotion_start, snapshot_at, snapshot_between, snapshot_of, start_state_doc_at, support_doc, support_start, ControlSnapshot, RootRate};
pub use thrum_gen_locomotion::{Footfall, GaitState, MotionPlan, PlanIssue, RootSample, StartState, SupportStart, SupportStartState};
pub use types::*;
pub use util::{Window, SIM_DT, SIM_RATE, STANCE_WEIGHT_MIN};

use eval::EvalCtx;

/// The control state at `t`: layers, style, drivers and attitude expansion, the root, the
/// active goals and the follower states.
pub fn sample_channels(compiled: &CompiledPerformance, t: f32) -> ControlFrame {
    let mut out = ControlFrame::default();
    eval::layers::control_frame_into(&mut out, compiled, t, None, &EvalCtx::full(compiled.fold_rank), None);
    out
}

/// The control state at `t` written into `out`, reusing its buffers: only the layer sources that
/// write a channel of `mask` are evaluated, channels outside it hold their neutral values, and
/// the goals and followers are computed only when the mask asks for them. With
/// [`ChannelMask::all`] it is [`sample_channels`].
pub fn sample_channels_into(out: &mut ControlFrame, compiled: &CompiledPerformance, t: f32, mask: &ChannelMask) {
    eval::layers::control_frame_into(out, compiled, t, None, &EvalCtx::full(compiled.fold_rank), Some(mask));
}

/// Solve a control frame to a pose, with `extra_goals` added to the frame's goals.
pub fn solve(compiled: &CompiledPerformance, frame: &ControlFrame, extra_goals: &[ActiveGoal]) -> Frame {
    let mut out = Frame::default();
    solve_into(&mut out, compiled, frame, extra_goals);
    out
}

/// [`solve`] written into `out`, reusing its channel and note buffers.
pub fn solve_into(out: &mut Frame, compiled: &CompiledPerformance, frame: &ControlFrame, extra_goals: &[ActiveGoal]) {
    eval::solve::solve_ctx_into(out, compiled, frame, extra_goals, &EvalCtx::full(compiled.fold_rank));
}

/// The creature at `t`: `solve(compiled, &sample_channels(compiled, t), &[])`.
pub fn sample(compiled: &CompiledPerformance, t: f32) -> Frame {
    solve(compiled, &sample_channels(compiled, t), &[])
}

/// What a gesture expanded to (its pose keys and constraints); `None` for other sources.
pub fn expand(compiled: &CompiledPerformance, source: &str) -> Option<Expansion> {
    compiled.expansions.get(source).cloned()
}

/// The world placement of a creature's gaze at a frame: origin and unit direction, from the
/// eyes when the body has them, else from the head bone.
pub fn gaze(compiled: &CompiledPerformance, frame: &Frame) -> Option<([f32; 3], [f32; 3])> {
    let (o, d) = eval::solve::gaze(compiled, &frame.pose, true)?;
    let r = util::Rigid::of(&frame.root);
    Some((r.point(o).to_array(), (r.rot * d).to_array()))
}
