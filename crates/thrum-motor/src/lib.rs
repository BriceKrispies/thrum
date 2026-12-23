//! Procedural motor control: continuous, clip-free movement composed from intention,
//! anatomy, physical state and environment.
pub mod capability;
pub mod gait;
pub mod motor;
pub mod params;
pub mod reference;
pub mod rig;
pub mod trunk_ctl;

pub use motor::{CheckState, Contact, DynTrunk, LeapPhase, LegState, Motor, MotorCtx, MotorDiag, MotorOutput, MotorState, Plausibility, Swing, TrunkDiag};
pub use params::{Params, Program, GRAPH_INPUTS, SPECS};
pub use rig::MotorRig;
