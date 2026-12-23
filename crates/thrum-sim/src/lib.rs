//! Simulation: the live creature (definition + derived assets + mind + motor), the
//! fixed-timestep world, the causal trace, and deterministic record / replay.
pub mod behavior;
pub mod creature;
pub mod generated;
pub mod physics;
pub mod secondary;
pub mod world;

pub use behavior::{compare, summarize, BehaviorDiff, BehaviorSummary};
pub use creature::{validate_def, ApplyError, ApplyReport, Creature, CreatureAssets, Frame, OverrideReport};
pub use generated::default_asset_root;
pub use physics::{goal_of, skill_library_path, PhysicsSnapshot, PhysicsState, Playback};
pub use world::{replay, replay_in, CreatureSnapshot, Override, RecordedEdit, Recording, ReplayReport, Sample, World, WorldSnapshot, DT, TICKS_PER_SECOND};
