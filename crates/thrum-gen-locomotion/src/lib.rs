//! `thrum-gen-locomotion`: locomotion planning (docs/locomotion.md).
//!
//! A locomotion source becomes a plan: a root trajectory through the scene, footfalls with a
//! place and a time, and channel tracks. Steps and leaps share the swing arc and produce the same
//! footfall structure. Every plan is a pure function of its request.

mod body;
mod clock;
mod drop;
mod footfall;
pub mod leap;
mod legged;
pub mod mechanism;
mod pattern;
mod root;
pub mod steps;
pub mod swing;
pub mod types;
pub mod undulate;

pub use body::{actual_attachment, BODY_CHANNELS};
pub use drop::{DEFAULT_DROP_MAX, FIT_REACH, REST_RATIO_TARGET};
pub use footfall::rest_reach_report;
pub use leap::{leap_start, plan_leap, LeapPlan, LeapRequest};
pub use legged::Legged;
pub use mechanism::{mechanisms, modes, plan, Mechanism, PlanRequest};
pub use steps::{foot_steps, plan_foot_steps, plan_steps, FootStep, FootStepsRequest, StepEnd, StepStart, StepsRequest};
pub use swing::{swing_arc, swing_between, ResumedSwing, SwingArc, SwingEnd};
pub use types::*;
pub use undulate::{trace, Curve, Undulate, Undulation};
