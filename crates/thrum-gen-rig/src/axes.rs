//! Geometric directions of the semantic rotation components (`docs/articulation.md` section
//! 4.4, "Directions").
//!
//! A bone's local frame comes from its segment's `up` vector, which is construction data: a
//! pendant ear's `up` is the leaf's outward normal, a neck's may point at the throat. A fixed
//! "lift is +X" therefore means different things on different bodies. Instead, for every chain
//! joint, orient and eye the direction of `lift`/`bend`/`pitch` and of `sway`/`turn`/`yaw` is
//! found at bind from the geometry: the lift axis is the swing axis that raises the tip fastest,
//! the yaw axis the swing axis perpendicular to it, signed so that the tip moves toward +X (the
//! creature's left).

use crate::BindFrames;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use thrum_gen_core::{JointDef, JointKind};

/// Directions in a bone's local swing plane, as `[x, z]` unit vectors (a swing vector of
/// `s` degrees along `lift` is `swing.x = s * lift[0]`, `swing.z = s * lift[1]`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointAxes {
    /// Positive `lift`, `bend`, `curl`, `pitch`: raises the tip at bind. For a hinge `[±1, 0]`.
    pub lift: [f32; 2],
    /// Positive `sway`, `turn`, `curl.side`, wave, `yaw`: moves the tip toward +X. Zero for a hinge.
    pub yaw: [f32; 2],
}

impl JointAxes {
    /// The raw local axes: `lift` on +X, `yaw` on +Z.
    pub const RAW: JointAxes = JointAxes { lift: [1.0, 0.0], yaw: [0.0, 1.0] };
}

/// Local `[x, z]` of a unit vector, with components below `1e-4` dropped and renormalised, so a
/// direction that is an axis at bind is exactly that axis.
fn snap(v: Vec3) -> [f32; 2] {
    let x = if v.x.abs() < 1e-4 { 0.0 } else { v.x };
    let z = if v.z.abs() < 1e-4 { 0.0 } else { v.z };
    let n = x.hypot(z);
    if n > 0.0 {
        [x / n, z / n]
    } else {
        [1.0, 0.0]
    }
}

/// The axes of bone `b` whose motion moves the point `tip` (model space, bind).
pub(crate) fn joint_axes(frames: &BindFrames, b: usize, joint: &JointDef, tip: Vec3) -> JointAxes {
    let rot = frames.rot[b];
    let r = tip - frames.pos[b];
    match joint.kind {
        JointKind::Fixed => JointAxes { lift: [0.0, 0.0], yaw: [0.0, 0.0] },
        JointKind::Hinge => {
            let rate = (rot * Vec3::X).cross(r).y;
            JointAxes { lift: [if rate < 0.0 { -1.0 } else { 1.0 }, 0.0], yaw: [0.0, 0.0] }
        }
        JointKind::Ball => {
            let yb = rot * Vec3::Y;
            // d(tip.y)/d(angle) about a unit axis a is a . (r x Y): the best swing axis is the
            // projection of r x Y onto the swing plane.
            let c = r.cross(Vec3::Y);
            let mut a = c - yb * yb.dot(c);
            if a.length() <= 1e-3 * r.length().max(1e-9) {
                a = rot * Vec3::X;
            }
            let a = a.normalize();
            let mut y = yb.cross(a).normalize();
            if y.cross(r).x < 0.0 {
                y = -y;
            }
            let inv = rot.inverse();
            JointAxes { lift: snap(inv * a), yaw: snap(inv * y) }
        }
    }
}

/// How far, in degrees, a swing along the local direction `d` (`[x, z]`, unit) reaches inside
/// the joint's swing ellipse.
pub(crate) fn extent(d: [f32; 2], joint: &JointDef) -> f32 {
    let half = |v: f32, k: usize| if v >= 0.0 { joint.max_deg[k] } else { -joint.min_deg[k] };
    let (hx, hz) = (half(d[0], 0), half(d[1], 2));
    if (d[0] != 0.0 && hx <= 0.0) || (d[1] != 0.0 && hz <= 0.0) {
        return 0.0;
    }
    let qx = if d[0] != 0.0 { d[0] / hx } else { 0.0 };
    let qz = if d[1] != 0.0 { d[1] / hz } else { 0.0 };
    let q = (qx * qx + qz * qz).sqrt();
    if q > 0.0 {
        1.0 / q
    } else {
        0.0
    }
}

/// The degree range `[min, max]` of a component acting along `d`.
pub(crate) fn range_along(d: [f32; 2], joint: &JointDef) -> (f32, f32) {
    (-extent([-d[0], -d[1]], joint), extent(d, joint))
}
