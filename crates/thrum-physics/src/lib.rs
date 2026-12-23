//! Physical body of a creature (docs/physics.md, layer 1).
//!
//! [`PhysicalBodyDesc::build`] turns a skeleton, a skinned mesh and tissue data into rigid
//! segments with mass properties, convex colliders, spherical joints and muscle limits.
//! [`PhysicalBody`] places that description in a deterministic rapier world, tracks joint
//! targets with muscle-limited servos and reports the resulting state.
pub mod body;
pub mod control;
pub mod desc;
pub mod inspect;
pub mod skill;
pub mod trunk;
pub mod voxel;

pub use body::{BalanceLimit, BalanceTask, ContactInfo, PhysicalBody, StanceLeg, TickDiagnostics, GRAVITY, SERVO_FREQUENCY, SUBSTEPS, SUBSTEP_DT};
pub use control::{BalanceConfig, BalanceGains, BalanceState, Controller, ControllerState};
pub use desc::{
    BuildOptions, JointDesc, MuscleDesc, PhysicalBodyDesc, SegmentDesc, SkinClass, TissueInput, SCALES_BACKWARD, SCALES_FORWARD, SCALES_TRANSVERSE,
};
pub use inspect::{inspect, JointStrength, PhysicsReport, SettleReport, StrengthReport};
pub use skill::{learn, settled_body, Achievement, Goal, LearnConfig, Skill, SkillCache, SkillLearner};
pub use trunk::{Limits, Support, TrunkMass, TrunkState, TrunkStep};
