//! `thrum-gen-rig`: skeleton synthesis, skinning and the semantic articulation.
//!
//! The rig is generated from the anatomical graph, never inferred from a mesh:
//! one bone per anatomy segment plus a `root` bone, bind frames derived from
//! each segment's geometry, and skin weights computed from the graph's
//! adjacency and the local tube radius. See `docs/rigging.md`.
//!
//! The articulation (`docs/articulation.md`) is the creature seen as an instrument: the controls
//! that can be moved, in what units and how far. [`articulate`] derives it from the anatomy graph
//! and the rig, and [`solve_pose`] turns a control state into a pose.

mod build;
mod pose;
mod skin;
mod validate;

pub mod articulate;
pub mod axes;
pub mod collide;
pub mod control;
mod derive;
pub mod expand;
pub mod identity;
pub mod ik;
pub mod landmark;
pub mod plan;
pub mod select;
pub mod solve;

pub use articulate::{
    articulate, Articulation, BodyDef, BoneLandmark, Chain, ComLandmark, Component, Control, ControlDriver, ControlKind, Girdle, LandmarkDef, PointMass,
    Support, Unit, ARTICULATION_SCHEMA, UNBOUNDED,
};
pub use axes::JointAxes;
pub use build::build_rig;
pub use collide::{demand, demand_soft, derive_proxies, CollideOptions, CollisionModel, Contact, PairAllow, PairInfo, PartClass, Proxy, World};
pub use control::{
    chain_weights, decompose_swing_twist, limit_angle, limit_swing, range_map, range_unmap, soft_knee, swing_twist, ChannelTable, ControlState, DenseState,
    LimitMode,
};
pub use expand::{apply_drivers, expand_attitudes, mirror_state, validate_drivers, DriverEffect};
pub use identity::{diff_articulation, proportion_key, signature, ArticulationDiff, ComponentChange, SupportChange};
pub use landmark::{center_of_mass, effector_world, landmark_position, landmark_positions, landmark_world, root_matrix, tissue_density, to_world};
pub use plan::{apply_drivers_dense, expand_attitudes_dense, solve_pose_planned, SolvePlan, SolveScratch};
pub use pose::{bind_pose, clamp_pose, deform_positions, skin_matrices, world_matrices};
pub use select::{channel_names, describe_channel, excludes_drivers, match_channels, match_controls};
pub use skin::skin_mesh;
pub use solve::{
    clamp_everywhere, solve_pose, solve_pose_dense, ClampNote, ConflictNote, Goal, LimitTable, SolveNote, SolveOptions, Solved, UnboundNote, UnreachableNote,
};
pub use validate::{validate_rig, validate_skin};

use glam::{Mat4, Quat, Vec3};
use thrum_gen_core::RigData;

pub(crate) fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

/// Quaternion from `[x, y, z, w]`, normalised; identity when degenerate.
pub(crate) fn quat_of(a: [f32; 4]) -> Quat {
    let len = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt();
    if len.is_finite() && len > 1e-12 {
        Quat::from_xyzw(a[0] / len, a[1] / len, a[2] / len, a[3] / len)
    } else {
        Quat::IDENTITY
    }
}

/// Model-space bind frames of every bone: origin and rotation.
pub(crate) struct BindFrames {
    pub pos: Vec<Vec3>,
    pub rot: Vec<Quat>,
}

impl BindFrames {
    pub fn of(rig: &RigData) -> BindFrames {
        let mut pos = Vec::with_capacity(rig.bones.len());
        let mut rot = Vec::with_capacity(rig.bones.len());
        for b in &rig.bones {
            let m = Mat4::from_cols_array(&b.bind_world);
            pos.push(m.w_axis.truncate());
            rot.push(Quat::from_mat4(&m).normalize());
        }
        BindFrames { pos, rot }
    }
    /// A model-space point expressed in bone `b`'s bind frame.
    pub fn local(&self, b: usize, p: Vec3) -> Vec3 {
        self.rot[b].inverse() * (p - self.pos[b])
    }
}

/// Forward kinematics of a list of local transforms into reused buffers: model-space matrices
/// (as [`world_matrices`] composes them) and rigid world rotations.
///
/// Scale is not inherited: below a bone whose local scale is not 1, a child's matrix is its
/// origin (the parent matrix applied to its local translation) times its rigid world rotation
/// times its own scale. Below an unscaled bone it is the plain product `parent * local`.
pub(crate) fn forward_into(rig: &RigData, locals: &[thrum_gen_core::Transform], mats: &mut Vec<Mat4>, rots: &mut Vec<Quat>) {
    mats.clear();
    rots.clear();
    for (i, bone) in rig.bones.iter().enumerate() {
        let t = locals.get(i).unwrap_or(&bone.bind_local);
        let q = quat_of(t.rotation);
        let local = Mat4::from_scale_rotation_translation(v3(t.scale), q, v3(t.translation));
        match bone.parent {
            Some(p) if (p as usize) < i => {
                let p = p as usize;
                let r = (rots[p] * q).normalize();
                let parent_scaled = locals.get(p).unwrap_or(&rig.bones[p].bind_local).scale != [1.0; 3];
                let m = if parent_scaled {
                    Mat4::from_scale_rotation_translation(v3(t.scale), r, mats[p].transform_point3(v3(t.translation)))
                } else {
                    mats[p] * local
                };
                mats.push(m);
                rots.push(r);
            }
            _ => {
                mats.push(local);
                rots.push(q);
            }
        }
    }
}

/// [`forward_into`] into fresh buffers.
pub(crate) fn forward_locals(rig: &RigData, locals: &[thrum_gen_core::Transform]) -> (Vec<Mat4>, Vec<Quat>) {
    let mut mats = Vec::with_capacity(rig.bones.len());
    let mut rots = Vec::with_capacity(rig.bones.len());
    forward_into(rig, locals, &mut mats, &mut rots);
    (mats, rots)
}

/// Forward kinematics of a pose: the model-space origin and rotation (`[x, y, z, w]`) of every
/// bone, indexed like `RigData::bones`. Rotations compose the local rotations only (bone scale
/// does not enter them); origins compose the full local transforms as [`world_matrices`] does.
pub fn forward(rig: &RigData, pose: &thrum_gen_core::Pose) -> Vec<([f32; 3], [f32; 4])> {
    let (mats, rots) = forward_locals(rig, &pose.locals);
    mats.iter().zip(&rots).map(|(m, r)| (m.w_axis.truncate().to_array(), r.to_array())).collect()
}
