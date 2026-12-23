//! Turns [`Channels`] into bone-local transforms: forward kinematics down the
//! bone list, leg IK at each hip, joint-limit enforcement and optional gaze.

use crate::channels::Channels;
use crate::ik::{solve_leg, LegSolution};
use crate::model::{BoneKind, Model};
use glam::{Mat3, Quat, Vec3};
use thrum_gen_core::{JointDef, JointKind, Transform};

/// Largest squash or stretch along a bone (6%); the cross scale keeps the volume.
pub(crate) const MAX_STRETCH: f32 = 0.06;

/// Gaze rotation applied on top: `(axis, angle)` in model space.
pub(crate) type LookState = Option<(Vec3, f32)>;

pub(crate) struct Built {
    pub locals: Vec<Transform>,
    pub wrot: Vec<Quat>,
    pub wpos: Vec<Vec3>,
    /// Bones whose pose had to be pulled back inside their joint limits.
    pub clamps: u32,
}

/// Share of the gaze rotation taken by bone `i`.
fn look_weight(m: &Model, i: usize) -> f32 {
    let nn = m.neck.len();
    if m.skull == Some(i) {
        return if nn == 0 { 1.0 } else { 0.4 };
    }
    if nn > 0 && m.neck.contains(&i) {
        return 0.6 / nn as f32;
    }
    0.0
}

/// `bind_world^-1 * Rm * bind_world`: a model-axis rotation as a bone-local delta.
fn model_delta(bind_wq: Quat, v: Vec3) -> Quat {
    if v.length_squared() < 1e-14 {
        Quat::IDENTITY
    } else {
        bind_wq.inverse() * Quat::from_scaled_axis(v) * bind_wq
    }
}

/// Intrinsic XYZ Euler angles (degrees) such that `q = Rx(a) * Ry(b) * Rz(c)`.
fn euler_xyz_deg(q: Quat) -> [f32; 3] {
    let m = Mat3::from_quat(q);
    let s = m.z_axis.x.clamp(-1.0, 1.0);
    let b = s.asin();
    let (a, c) = if s.abs() < 0.999_999 { ((-m.z_axis.y).atan2(m.z_axis.z), (-m.y_axis.x).atan2(m.x_axis.x)) } else { (m.y_axis.z.atan2(m.y_axis.y), 0.0) };
    [a.to_degrees(), b.to_degrees(), c.to_degrees()]
}

fn from_euler_xyz_deg(e: [f32; 3]) -> Quat {
    Quat::from_rotation_x(e[0].to_radians()) * Quat::from_rotation_y(e[1].to_radians()) * Quat::from_rotation_z(e[2].to_radians())
}

fn limit_angles(joint: &JointDef, e: [f32; 3]) -> [f32; 3] {
    let clamp = |v: f32, lo: f32, hi: f32| v.max(lo.min(hi)).min(hi.max(lo));
    match joint.kind {
        JointKind::Fixed => [0.0; 3],
        JointKind::Hinge => [clamp(e[0], joint.min_deg[0], joint.max_deg[0]), 0.0, 0.0],
        JointKind::Ball => {
            [clamp(e[0], joint.min_deg[0], joint.max_deg[0]), clamp(e[1], joint.min_deg[1], joint.max_deg[1]), clamp(e[2], joint.min_deg[2], joint.max_deg[2])]
        }
    }
}

/// The same limit rule `thrum_gen_rig::clamp_pose` applies, so poses leave here already inside it.
fn limit(joint: &JointDef, bind: Quat, q: Quat) -> (Quat, bool) {
    let delta = (bind.inverse() * q).normalize();
    let euler = euler_xyz_deg(delta);
    let limited = limit_angles(joint, euler);
    let moved = (0..3).any(|k| (euler[k] - limited[k]).abs() > 5e-4);
    if moved {
        ((bind * from_euler_xyz_deg(limited)).normalize(), true)
    } else {
        (q, false)
    }
}

pub(crate) fn build(m: &Model, ch: &Channels, look: LookState) -> Built {
    let mut locals: Vec<Transform> = Vec::with_capacity(m.n);
    let mut wrot = vec![Quat::IDENTITY; m.n];
    let mut wpos = vec![Vec3::ZERO; m.n];
    let mut clamps = 0u32;
    let mut sols: Vec<Option<LegSolution>> = (0..m.legs.len()).map(|_| None).collect();

    for i in 0..m.n {
        if i == 0 {
            locals.push(Transform::IDENTITY);
            continue;
        }
        let (pr, pp) = match m.parent[i] {
            Some(p) => (wrot[p], wpos[p]),
            None => (Quat::IDENTITY, Vec3::ZERO),
        };
        let mut lt = m.bind_t[i];
        if ch.trans[i].length_squared() > 0.0 {
            lt += pr.inverse() * ch.trans[i];
        }

        let mut special: Option<Quat> = None;
        match m.kind[i] {
            BoneKind::LegUpper(li) => {
                if let Some(ft) = ch.feet[li] {
                    let hip = pp + pr * lt;
                    let sol = solve_leg(&m.legs[li], hip, ft.pos, ft.pitch);
                    special = Some(pr.inverse() * sol.r_u);
                    sols[li] = Some(sol);
                }
            }
            BoneKind::LegLower(li) => {
                if let Some(sol) = &sols[li] {
                    special = Some(m.bind_q[i] * Quat::from_rotation_x(sol.theta));
                }
            }
            BoneKind::LegFoot(li) => {
                if let Some(sol) = &sols[li] {
                    special = Some(m.bind_q[i] * Quat::from_rotation_x(sol.phi));
                }
            }
            BoneKind::ArmLower(ai) => {
                let lim = m.arms[ai].lim;
                let a = ch.elbow[i].clamp(lim.0 * 0.98, lim.1 * 0.98);
                special = Some(m.bind_q[i] * Quat::from_rotation_x(a));
            }
            BoneKind::Plain => {}
        }
        let mut q = match special {
            Some(q) => q,
            None => {
                let c = ch.ctl[i];
                let local = if c.length_squared() > 0.0 {
                    Quat::from_rotation_x(c.x) * Quat::from_rotation_y(c.y) * Quat::from_rotation_z(c.z)
                } else {
                    Quat::IDENTITY
                };
                m.bind_q[i] * model_delta(m.bind_wq[i], ch.rot[i]) * local
            }
        };
        if let Some((axis, angle)) = look {
            let w = look_weight(m, i);
            if w > 0.0 {
                let wd = Quat::from_axis_angle(axis, angle * w);
                q = pr.inverse() * wd * pr * q;
            }
        }
        let (limited, moved) = limit(&m.rig.bones[i].joint, m.bind_q[i], q.normalize());
        q = limited;
        clamps += u32::from(moved);
        if q.dot(m.bind_q[i]) < 0.0 {
            q = -q;
        }
        wrot[i] = pr * q;
        wpos[i] = pp + pr * lt;
        let stretch = ch.stretch[i].clamp(-MAX_STRETCH, MAX_STRETCH);
        let cross = 1.0 / (1.0 + stretch).sqrt();
        locals.push(Transform { translation: lt.to_array(), rotation: q.to_array(), scale: [cross, 1.0 + stretch, cross] });
    }
    Built { locals, wrot, wpos, clamps }
}
