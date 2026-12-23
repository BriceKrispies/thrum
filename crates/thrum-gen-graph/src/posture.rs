//! Postures: configurations that are measured, not asserted (docs/performance-graph.md section 2).

use crate::selector::Selector;
use crate::util::const_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A region of physical state: which supports touch the ground and how, which body regions
/// rest on it, how far each limb is extended, where the body is and how it moves, and a
/// canonical pose to aim for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Posture {
    pub id: String,
    /// Free text: `upright`, `seated`, `recumbent`, `travelling`, ...
    pub family: String,
    /// What the creature's mind is told.
    pub class: PostureClass,
    /// How many of which supports are in which state.
    pub supports: Vec<SupportBand>,
    /// Body regions resting on the ground (contact patches).
    pub rests: Vec<Rest>,
    /// How far limbs are extended.
    pub reach: Vec<ReachBand>,
    /// Where touching supports go, as bands.
    pub placement: Vec<SupportPlace>,
    /// Where the body is, relative to its standing place.
    pub body: BodyBand,
    /// How the root moves in this posture.
    pub motion: MotionBand,
    /// Canonical pose: channels in normalised units.
    pub pose: BTreeMap<String, f32>,
    /// A body can stay here indefinitely.
    pub stable: bool,
    pub notes: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostureClass {
    Standing,
    Sitting,
    Lying,
    Crouching,
    Coiled,
    Travelling,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportState {
    /// Touches the ground and bears load (at least 0.04 of the weight, 0.02 to stay planted).
    Planted,
    /// Touches but bears less than that.
    Resting,
    /// Does not touch (a swing counts as free).
    Free,
}

/// `count` of the selected supports (min..max) are in `state`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportBand {
    pub select: Selector,
    pub state: SupportState,
    pub count: [u32; 2],
}

const_default! {
    (d_tolerance, is_tolerance, f32, 0.02),
    (d_fore_aft, is_fore_aft, [f32; 2], [-1.0, 1.0]),
}

/// A contact patch: a sphere of `radius_len` centred at `offset_len` in the frame of `on`. A
/// rest id names a body region; two postures that use one id give it the same geometry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rest {
    pub id: String,
    /// A landmark id, or `bone:<bone id>`.
    pub on: String,
    /// Patch centre in the landmark frame (X left, Y up, Z forward at bind).
    pub offset_len: [f32; 3],
    pub radius_len: f32,
    /// Must touch for the posture to hold.
    pub required: bool,
    /// Contact when clearance is at most this.
    #[serde(default = "d_tolerance", skip_serializing_if = "is_tolerance")]
    pub tolerance_len: f32,
}

/// The ratio of every selected support reach, whatever its state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReachBand {
    pub select: Selector,
    pub ratio: [f32; 2],
}

/// Where touching supports go, relative to their rest place under the root, in the root frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportPlace {
    pub select: Selector,
    /// From the support rest place, +Z along the root heading.
    pub fore_aft_len: [f32; 2],
    /// +X toward the creature left.
    pub lateral_len: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyBand {
    /// The `body` landmark over the ground, as a fraction of its bind height.
    pub height: [f32; 2],
    /// The body translation along the root heading from its bind place (`body:move.z`).
    #[serde(default = "d_fore_aft", skip_serializing_if = "is_fore_aft")]
    pub fore_aft_len: [f32; 2],
    /// Positive lowers the front.
    pub pitch_deg: [f32; 2],
    pub roll_deg: [f32; 2],
}

/// Root speed in L/s and yaw rate in degrees per second.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionBand {
    pub speed: [f32; 2],
    pub yaw_rate_deg: [f32; 2],
}
