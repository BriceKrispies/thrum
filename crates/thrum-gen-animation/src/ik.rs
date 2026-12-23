//! Analytic two-bone inverse kinematics with hinge knee and ankle.
//!
//! The upper bone is a free (ball) joint, the lower and foot bones are pure
//! rotations about their local X axis. The knee angle follows from the
//! hip-to-ankle distance (law of cosines in the bind geometry, which may be
//! slightly out of plane), the bend branch is the one that is continuous with
//! the bind pose, and the upper bone is oriented so that the knee axis stays
//! as close as possible to its bind direction.

use crate::model::Leg;
use glam::{Mat3, Quat, Vec3};

pub(crate) struct LegSolution {
    /// World rotation of the upper bone.
    pub r_u: Quat,
    /// Knee angle relative to bind (rotation about the lower bone's local X).
    pub theta: f32,
    /// Ankle angle relative to bind (rotation about the foot bone's local X).
    pub phi: f32,
    /// Where the ground-contact anchor ends up.
    pub anchor: Vec3,
    /// World position of the knee.
    pub knee: Vec3,
    /// Hip-to-ankle distance the leg was asked to span, before the knee's own limit.
    pub reach: f32,
}

/// `v` made perpendicular to unit `against`; `fallback` is tried when `v` is parallel to it.
fn ortho(v: Vec3, against: Vec3, fallback: Vec3) -> Vec3 {
    let p = v - against * v.dot(against);
    let l = p.length();
    if l > 1e-6 {
        return p / l;
    }
    let q = fallback - against * fallback.dot(against);
    let ql = q.length();
    if ql > 1e-6 {
        q / ql
    } else {
        against.any_orthonormal_vector()
    }
}

/// Upper-bone world rotation, knee angle and the ankle offset in the upper frame.
fn two_bone(leg: &Leg, hip: Vec3, ankle_target: Vec3) -> (Quat, f32, Vec3) {
    let v = ankle_target - hip;
    let dist = v.length();
    let f1 = if dist > 1e-9 { v / dist } else { Vec3::NEG_Y };
    let d = dist.min(0.98 * leg.dmax()).max(leg.dmin());
    let c = (d * d - leg.k2()) * 0.5;
    let ca = (c / leg.r()).clamp(-1.0, 1.0);
    let theta = (leg.psi + leg.branch * ca.acos()).clamp(leg.knee.0, leg.knee.1);
    let a_loc = leg.k + leg.q_low * Vec3::new(0.0, leg.l2 * theta.cos(), leg.l2 * theta.sin());
    let e1 = a_loc.try_normalize().unwrap_or(Vec3::Y);
    let e2 = ortho(leg.q_low * Vec3::X, e1, Vec3::X);
    let e3 = e1.cross(e2);
    let f2 = ortho(leg.n0, f1, Vec3::X);
    let f3 = f1.cross(f2);
    let rot = Mat3::from_cols(f1, f2, f3) * Mat3::from_cols(e1, e2, e3).transpose();
    (Quat::from_mat3(&rot).normalize(), theta, a_loc)
}

/// Residual (m) of the foot anchor above which [`solve_leg`] re-aims the solve.
const AIM_TOLERANCE: f32 = 1e-5;
/// Re-aimed solves after the first.
const AIM_PASSES: usize = 10;

/// Solve a leg so that the foot anchor lands on `target` with the foot pitched
/// by `pitch` radians (positive is toe down) as far as the ankle hinge allows.
///
/// The analytic solve is exact for a leg whose knee and ankle hinges are parallel and lie in
/// the plane of the bones. A leg built at other angles (a bird's femur set forward, a splayed
/// leg, a long metatarsus or toes reaching far ahead of the ankle) is slightly out of that
/// plane, and the foot's hinge cannot then hold its orientation exactly, so the anchor lands a
/// few millimetres off and drifts while the foot is planted. The solve is therefore re-aimed by
/// its own residual until the anchor lands on the target; the best solution is kept, so a target
/// the joint limits do not allow is no worse than one plain solve. A leg the analytic solve
/// already lands is solved exactly as before.
pub(crate) fn solve_leg(leg: &Leg, hip: Vec3, target: Vec3, pitch: f32) -> LegSolution {
    let mut best = solve_once(leg, hip, target, pitch);
    let mut err = best.anchor.distance(target);
    if err <= AIM_TOLERANCE {
        return best;
    }
    let reach = best.reach;
    let mut aim = target;
    let mut last = best.anchor;
    for _ in 0..AIM_PASSES {
        aim += target - last;
        let s = solve_once(leg, hip, aim, pitch);
        last = s.anchor;
        let e = last.distance(target);
        if e < err {
            err = e;
            best = s;
        }
        if err <= AIM_TOLERANCE {
            break;
        }
    }
    // The distance the leg was asked to span is the one to the real target.
    best.reach = reach;
    best
}

/// One analytic solve, without re-aiming: what the leg reaches when asked for `target`.
pub(crate) fn solve_once(leg: &Leg, hip: Vec3, target: Vec3, pitch: f32) -> LegSolution {
    let desired = Quat::from_rotation_x(pitch) * leg.foot_bind_rot;
    let d_t = desired * Vec3::Y;
    let mut wf = desired;
    let lo = leg.ankle_lim.0 * 0.98;
    let hi = leg.ankle_lim.1 * 0.98;
    let mut out = None;
    for _ in 0..6 {
        let ankle_t = target - wf * leg.q_anchor;
        let reach = (ankle_t - hip).length();
        let (r_u, theta, a_loc) = two_bone(leg, hip, ankle_t);
        let w0 = r_u * leg.q_low * Quat::from_rotation_x(theta) * leg.q_foot;
        let y0 = w0 * Vec3::Y;
        let z0 = w0 * Vec3::Z;
        let phi = d_t.dot(z0).atan2(d_t.dot(y0)).clamp(lo, hi);
        wf = w0 * Quat::from_rotation_x(phi);
        let ankle = hip + r_u * a_loc;
        out = Some(LegSolution { r_u, theta, phi, anchor: ankle + wf * leg.q_anchor, knee: hip + r_u * leg.k, reach });
    }
    match out {
        Some(o) => o,
        None => LegSolution { r_u: Quat::IDENTITY, theta: 0.0, phi: 0.0, anchor: target, knee: hip, reach: 0.0 },
    }
}
