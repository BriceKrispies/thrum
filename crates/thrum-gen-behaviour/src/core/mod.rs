//! What the two runtimes share (docs/stage.md section 1): the compile cache, the follower bank,
//! style from personality and condition, the rigid placement of an instance, the live inputs and
//! the detail level, and the simulation tick. The legacy [`crate::Performer`] and the graph
//! runtime [`crate::stage`] both build on this module; neither reaches into the other.

pub mod cache;
pub mod followers;
pub mod place;
pub mod style;

pub use crate::types::{Condition, Detail, LiveInputs, Personality};
pub use cache::{CacheStats, CompileCache};
pub use followers::{FollowerInput, Followers};
pub use place::{yaw_of, Place};
pub use style::{quantise_style, style_from_personality};
pub use thrum_gen_perform::{SIM_DT, SIM_RATE};
