//! Poses, forward kinematics, linear-blend skinning and joint-limit clamping.

use crate::{quat_of, v3};
use glam::{Mat3, Mat4, Quat, Vec3};
use thrum_gen_core::{JointDef, JointKind, MeshData, Pose, RigData};

/// Changes smaller than this (degrees) do not count as a clamp.
const CLAMP_EPSILON_DEG: f32 = 1e-3;

/// The rest pose: every bone's bind-local transform.
pub fn bind_pose(rig: &RigData) -> Pose {
    Pose { locals: rig.bones.iter().map(|b| b.bind_local).collect(), morphs: Default::default() }
}

fn world_mats(rig: &RigData, pose: &Pose) -> Vec<Mat4> {
    crate::forward_locals(rig, &pose.locals).0
}

/// Model-space matrix of every bone, composed root-down. Missing pose entries use the bind-local.
///
/// A bone's scale applies to that bone only and is not inherited: a child of a scaled bone keeps
/// its own scale, and its origin follows the parent's scaled frame (the parent matrix applied to
/// the child's local translation), so it stays attached to the scaled parent. With every scale
/// at 1 this is the plain product `parent * local`.
pub fn world_matrices(rig: &RigData, pose: &Pose) -> Vec<[f32; 16]> {
    world_mats(rig, pose).iter().map(Mat4::to_cols_array).collect()
}

/// `world * inverse_bind` for every bone: the matrices linear-blend skinning applies.
pub fn skin_matrices(rig: &RigData, pose: &Pose) -> Vec<[f32; 16]> {
    world_mats(rig, pose).iter().zip(&rig.bones).map(|(w, b)| (*w * Mat4::from_cols_array(&b.inverse_bind)).to_cols_array()).collect()
}

/// CPU linear-blend skinning of the bind positions. Vertices without usable
/// weights keep their position.
pub fn deform_positions(mesh: &MeshData, skin: &[[f32; 16]]) -> Vec<[f32; 3]> {
    let mats: Vec<Mat4> = skin.iter().map(Mat4::from_cols_array).collect();
    let skinned = mesh.joints.len() == mesh.positions.len() && mesh.weights.len() == mesh.positions.len();
    mesh.positions
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if !skinned {
                return *p;
            }
            let pos = v3(*p);
            let mut acc = Vec3::ZERO;
            let mut sum = 0.0f32;
            for (&joint, &w) in mesh.joints[i].iter().zip(&mesh.weights[i]) {
                if let Some(m) = mats.get(joint as usize) {
                    if w > 0.0 {
                        acc += m.transform_point3(pos) * w;
                        sum += w;
                    }
                }
            }
            if sum > 0.0 {
                (acc / sum).to_array()
            } else {
                *p
            }
        })
        .collect()
}

/// Intrinsic XYZ Euler angles in degrees of `q`, such that `q = Rx(a) * Ry(b) * Rz(c)`.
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

/// Enforce joint limits. The rotation relative to the bind rotation, in the
/// bone's own axes, is converted to intrinsic XYZ Euler angles, clamped to the
/// joint's limits (hinges keep only X, fixed joints none) and rebuilt. Returns
/// the number of bones changed. Translation and scale are never touched, and
/// the `root` bone is skipped.
pub fn clamp_pose(rig: &RigData, pose: &mut Pose) -> u32 {
    let mut changed = 0;
    for (i, bone) in rig.bones.iter().enumerate() {
        if bone.parent.is_none() {
            continue;
        }
        let Some(t) = pose.locals.get_mut(i) else {
            continue;
        };
        let bind = quat_of(bone.bind_local.rotation);
        let delta = (bind.inverse() * quat_of(t.rotation)).normalize();
        let euler = euler_xyz_deg(delta);
        let limited = limit_angles(&bone.joint, euler);
        let moved = (0..3).any(|k| (euler[k] - limited[k]).abs() > CLAMP_EPSILON_DEG);
        if moved {
            t.rotation = (bind * from_euler_xyz_deg(limited)).normalize().to_array();
            changed += 1;
        }
    }
    changed
}
