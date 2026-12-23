//! Runs a generated creature's vendored performer (the motion stack that `thrum-gen-runtime`
//! drives) behind Thrum's motor contract: one `MotorIntent` in per fixed tick, one pose out in
//! Thrum's types and bone order.
//!
//! The vendored performer is `thrum_gen_behaviour::Performer`. It is fed intentions chosen by
//! [`mapping`], ticked at `TICK_DT`, and its frame is converted to Thrum's pose by [`Performer::step`].

mod mapping;
mod performer;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use thrum_core::intent::{BodyFeedback, MotorIntent};
use thrum_core::math::Xf;
use thrum_core::skeleton::{EyePose, Pose};

pub use performer::Performer;

/// Thrum's fixed motor tick (s).
pub const TICK_DT: f32 = 1.0 / 60.0;

/// One frame of the performer in Thrum's types, with the same shape as `thrum_motor::MotorOutput`
/// except that `diag` is replaced by the gait name and the notes.
#[derive(Clone, Debug, PartialEq)]
pub struct PerformFrame {
    /// World transform of the creature's model space.
    pub root: Xf,
    /// Local transforms in Thrum bone order.
    pub pose: Pose,
    /// One entry per eye of the bridged face, in `FaceControls::eyes` order.
    pub eyes: Vec<EyePose>,
    pub feedback: BodyFeedback,
    /// The capability the body slot is performing (for example `investigate_walk`), or `still`.
    pub gait: String,
    /// Things that were approximated, ignored or unserved. Each distinct note is listed once per performer.
    pub notes: Vec<String>,
}

/// Everything needed to continue a performer: its seed and every intent it was ticked with.
///
/// The vendored performer keeps internal state (instances, cache, followers) that is not
/// serialisable, so a restore replays this history on a fresh performer. Replay is exact because
/// the performer is deterministic in its seed and its inputs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PerformState {
    pub seed: u64,
    pub history: Vec<MotorIntent>,
}

/// Why a performer could not be built or restored.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum PerformError {
    #[error("repertoire `{path}` cannot be read: {message}")]
    Repertoire { path: String, message: String },
    #[error("the performer refused the creature: {0}")]
    Performer(String),
    #[error("the bridged skeleton has {bones} bones but {ids} bone ids")]
    BoneIds { bones: usize, ids: usize },
    #[error("state of seed {state} cannot restore a performer of seed {seed}")]
    Seed { state: u64, seed: u64 },
}
