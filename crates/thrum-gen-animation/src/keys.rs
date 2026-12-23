//! Key poses of the gaits, as data.
//!
//! A gait is defined by semantic channel values at four named phases of a leg's cycle:
//! `contact` (the foot touches down), `down` (weight accepted, the body at its lowest),
//! `passing` (the swing leg passes the support leg) and `up` (push-off, the body rising).
//! Channels are not bone angles. Heights and lengths are in leg-length units, angles in
//! degrees, the lateral shift in units of the half stance width.
//!
//! The four keys describe half a stride. Symmetric channels repeat in the second half; the
//! antisymmetric ones (roll, yaw, lateral shift, counter-yaw, tail) repeat with the sign
//! flipped, because the other side is then loaded. The eight keys are interpolated by phase
//! with a periodic Catmull-Rom spline.

use crate::gait::Kind;
use crate::model::Family;

/// Channel values at `contact`, `down`, `passing`, `up`.
pub(crate) type Keys = [f32; 4];

pub(crate) struct KeySet {
    /// Pelvis height offset (leg lengths).
    pub vert: Keys,
    /// Spine flexion, positive with the chest down: gathers at `down`, extends at `up`.
    pub flex: Keys,
    /// Trunk length change (leg lengths), positive stretches.
    pub comp: Keys,
    /// Head and neck pitch, positive with the head down (the head lifts as the forelimbs load).
    pub nod: Keys,
    /// Pelvis roll toward the loaded side (the loaded side's hip drops), antisymmetric.
    pub roll: Keys,
    /// Lateral body shift over the support legs, antisymmetric.
    pub shift: Keys,
    /// Pelvis yaw, antisymmetric.
    pub yaw: Keys,
    /// Chest yaw against the pelvis, antisymmetric.
    pub chest_yaw: Keys,
    /// Shoulder drop on the loaded side, antisymmetric.
    pub chest_roll: Keys,
    /// Tail base swing that drives the tail's spring chain, antisymmetric.
    pub tail: Keys,
}

pub(crate) const QUAD_WALK: KeySet = KeySet {
    vert: [-0.02, -0.05, 0.01, 0.03],
    flex: [1.0, 2.5, -0.5, -2.0],
    comp: [0.0, -0.02, 0.0, 0.02],
    nod: [0.0, -5.0, 0.0, 4.0],
    roll: [1.5, 3.0, 4.0, 2.0],
    shift: [0.15, 0.3, 0.4, 0.2],
    yaw: [3.0, 1.0, -3.0, -1.0],
    chest_yaw: [-5.0, -1.6, 5.0, 1.6],
    chest_roll: [1.5, 3.0, 4.0, 2.0],
    tail: [3.0, 1.0, -3.0, -1.0],
};

pub(crate) const QUAD_TROT: KeySet = KeySet {
    vert: [-0.04, -0.07, 0.0, 0.04],
    flex: [1.5, 3.5, -1.0, -3.0],
    comp: [0.0, -0.03, 0.0, 0.03],
    nod: [0.0, -6.0, 0.0, 5.0],
    roll: [1.0, 2.0, 2.5, 1.5],
    shift: [0.1, 0.2, 0.25, 0.1],
    yaw: [2.0, 0.5, -2.0, -0.5],
    chest_yaw: [-3.5, -1.0, 3.5, 1.0],
    chest_roll: [1.0, 2.0, 2.5, 1.5],
    tail: [3.0, 1.0, -3.0, -1.0],
};

pub(crate) const QUAD_RUN: KeySet = KeySet {
    vert: [-0.03, -0.09, -0.02, 0.05],
    flex: [1.5, 3.5, -0.5, -3.5],
    comp: [0.0, -0.04, 0.0, 0.06],
    nod: [0.0, -7.0, 0.0, 6.0],
    roll: [1.0, 1.5, 2.0, 1.0],
    shift: [0.05, 0.1, 0.15, 0.05],
    yaw: [2.0, 0.5, -2.0, -0.5],
    chest_yaw: [-3.0, -1.0, 3.0, 1.0],
    chest_roll: [1.0, 1.5, 2.0, 1.0],
    tail: [4.0, 1.0, -4.0, -1.0],
};

pub(crate) const BIPED_WALK: KeySet = KeySet {
    vert: [-0.02, -0.05, 0.01, 0.03],
    flex: [0.5, 1.5, -0.5, -1.0],
    comp: [0.0, -0.01, 0.0, 0.01],
    nod: [0.0, -2.0, 0.0, 2.0],
    roll: [2.0, 4.0, 5.0, 3.0],
    shift: [0.3, 0.5, 0.6, 0.35],
    yaw: [4.0, 1.0, -4.0, -1.0],
    chest_yaw: [-7.0, -2.0, 7.0, 2.0],
    chest_roll: [1.0, 2.0, 2.5, 1.5],
    tail: [3.0, 1.0, -3.0, -1.0],
};

pub(crate) const BIPED_RUN: KeySet = KeySet {
    vert: [-0.03, -0.10, -0.02, 0.06],
    flex: [2.0, 4.0, -1.0, -3.0],
    comp: [0.0, -0.03, 0.0, 0.04],
    nod: [0.0, -3.0, 0.0, 3.0],
    roll: [1.5, 2.5, 3.0, 2.0],
    shift: [0.15, 0.25, 0.3, 0.15],
    yaw: [5.0, 1.5, -5.0, -1.5],
    chest_yaw: [-8.0, -2.0, 8.0, 2.0],
    chest_roll: [1.0, 2.0, 2.5, 1.5],
    tail: [4.0, 1.0, -4.0, -1.0],
};

/// The key set of a body plan and gait. Bipeds have no trot; they use the walk keys for it.
pub(crate) fn keyset(family: Family, kind: Kind) -> &'static KeySet {
    match (family, kind) {
        (Family::Biped, Kind::Run) => &BIPED_RUN,
        (Family::Biped, _) => &BIPED_WALK,
        (_, Kind::Walk) => &QUAD_WALK,
        (_, Kind::Trot) => &QUAD_TROT,
        (_, Kind::Run) => &QUAD_RUN,
    }
}

/// Value of a channel at cycle phase `phase` (any real number, taken modulo 1) of the girdle
/// it belongs to: a periodic Catmull-Rom spline through the eight keys of the full cycle.
pub(crate) fn sample(keys: &Keys, phase: f32, antisymmetric: bool) -> f32 {
    let key = |i: i64| -> f32 {
        let i = i.rem_euclid(8) as usize;
        let v = keys[i % 4];
        if antisymmetric && i >= 4 {
            -v
        } else {
            v
        }
    };
    let x = (phase - phase.floor()) * 8.0;
    let i = x.floor();
    let t = x - i;
    let i = i as i64;
    let (p0, p1, p2, p3) = (key(i - 1), key(i), key(i + 1), key(i + 2));
    0.5 * ((2.0 * p1) + (-p0 + p2) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t)
}
