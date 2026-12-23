//! Thrum core: shared data model. Plain data and small deterministic helpers only;
//! algorithms live in the crates that consume these types.
//!
//! Conventions (identical to glTF 2.0): right-handed, +Y up, +Z forward (the creature
//! faces +Z), +X is the creature's left. Units are metres, seconds and radians unless a
//! parameter name ends in `_deg`.

pub mod blueprint;
pub mod camera;
pub mod clock;
pub mod def;
pub mod directive;
pub mod graph;
pub mod hash;
pub mod intent;
pub mod math;
pub mod mesh;
pub mod rng;
pub mod skeleton;
pub mod trace;
pub mod world;

pub use glam;
pub use glam::{Mat4, Quat, Vec2, Vec3, Vec4};

/// Version stamped into every serialized Thrum document.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, thiserror::Error)]
pub enum CoreError {
    #[error("unknown part `{0}`")]
    UnknownPart(String),
    #[error("unknown parameter `{0}`")]
    UnknownParam(String),
    #[error("parameter `{name}` = {value} outside [{min}, {max}]")]
    OutOfBounds { name: String, value: f32, min: f32, max: f32 },
    #[error("invalid definition: {0}")]
    Invalid(String),
    #[error("graph error: {0}")]
    Graph(String),
}
