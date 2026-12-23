//! Landmarks of a pose (`docs/articulation.md` section 6): model-space positions of the named
//! points of an articulation, the centre of mass, and their world positions under a root frame.

use crate::articulate::{Articulation, ControlKind, LandmarkDef, PointMass};
use crate::v3;
use glam::{Mat4, Quat, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::{Pose, RigData, Tissue, Transform};

/// Density in kg/m^3 of each tissue, for segment and blob masses.
pub fn tissue_density(t: Tissue) -> f32 {
    match t {
        Tissue::Soft => 1000.0,
        Tissue::Fur => 100.0,
        Tissue::Muscle => 1060.0,
        Tissue::Fat => 920.0,
        Tissue::Bone => 1900.0,
        Tissue::Keratin => 1300.0,
        Tissue::Pad => 1100.0,
        Tissue::Cartilage => 1100.0,
        Tissue::Membrane => 1000.0,
        Tissue::Eye => 1010.0,
    }
}

fn mats(rig: &RigData, pose: &Pose) -> Vec<Mat4> {
    crate::world_matrices(rig, pose).iter().map(Mat4::from_cols_array).collect()
}

fn index(rig: &RigData) -> BTreeMap<&str, usize> {
    rig.bones.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect()
}

fn com_of(masses: &[PointMass], m: &[Mat4], ix: &BTreeMap<&str, usize>) -> Option<Vec3> {
    let mut acc = Vec3::ZERO;
    let mut total = 0.0f32;
    for pm in masses {
        if let Some(&b) = ix.get(pm.bone.as_str()) {
            acc += m[b].transform_point3(v3(pm.offset)) * pm.mass;
            total += pm.mass;
        }
    }
    (total > 0.0).then(|| acc / total)
}

fn eval(def: &LandmarkDef, m: &[Mat4], ix: &BTreeMap<&str, usize>) -> Option<Vec3> {
    match def {
        LandmarkDef::Bone(b) => ix.get(b.bone.as_str()).map(|&i| m[i].transform_point3(v3(b.offset))),
        LandmarkDef::Com(c) => com_of(&c.masses, m, ix),
    }
}

/// Model-space position of a landmark in a pose. `bone:<id>` resolves to the origin of any bone
/// of the rig even when the articulation does not list it.
pub fn landmark_position(art: &Articulation, rig: &RigData, pose: &Pose, name: &str) -> Option<[f32; 3]> {
    let m = mats(rig, pose);
    let ix = index(rig);
    match art.landmarks.get(name) {
        Some(def) => eval(def, &m, &ix).map(|p| p.to_array()),
        None => {
            let bone = name.strip_prefix("bone:")?;
            ix.get(bone).map(|&i| m[i].w_axis.truncate().to_array())
        }
    }
}

/// Model-space positions of every landmark of the articulation in a pose (one forward pass).
pub fn landmark_positions(art: &Articulation, rig: &RigData, pose: &Pose) -> BTreeMap<String, [f32; 3]> {
    let m = mats(rig, pose);
    let ix = index(rig);
    art.landmarks.iter().filter_map(|(k, def)| eval(def, &m, &ix).map(|p| (k.clone(), p.to_array()))).collect()
}

/// Model-space centre of mass of a pose, from the `com` landmark's point masses.
pub fn center_of_mass(art: &Articulation, rig: &RigData, pose: &Pose) -> Option<[f32; 3]> {
    match art.landmarks.get("com")? {
        LandmarkDef::Com(c) => com_of(&c.masses, &mats(rig, pose), &index(rig)).map(|p| p.to_array()),
        LandmarkDef::Bone(_) => landmark_position(art, rig, pose, "com"),
    }
}

/// The root frame (section 4.1) as a column-major matrix: origin at `(x, y, z)` in the world
/// (with `y` the support-plane height plus `root:y`), rotated by `heading_deg` about +Y.
pub fn root_matrix(x: f32, y: f32, z: f32, heading_deg: f32) -> [f32; 16] {
    Mat4::from_rotation_translation(Quat::from_rotation_y(heading_deg.to_radians()), Vec3::new(x, y, z)).to_cols_array()
}

/// A model-space point carried into the world by a root frame.
pub fn to_world(root: &[f32; 16], p: [f32; 3]) -> [f32; 3] {
    Mat4::from_cols_array(root).transform_point3(v3(p)).to_array()
}

/// World position of a landmark under a root frame.
pub fn landmark_world(art: &Articulation, rig: &RigData, pose: &Pose, name: &str, root: &[f32; 16]) -> Option<[f32; 3]> {
    landmark_position(art, rig, pose, name).map(|p| to_world(root, p))
}

/// World position of an effector's contact point (its landmark, named by the effector control
/// id) under a root transform; `None` when `effector` is not an effector of the articulation.
pub fn effector_world(art: &Articulation, rig: &RigData, pose: &Pose, root: &Transform, effector: &str) -> Option<[f32; 3]> {
    if art.control(effector)?.kind != ControlKind::Effector {
        return None;
    }
    let m = Mat4::from_scale_rotation_translation(v3(root.scale), crate::quat_of(root.rotation), v3(root.translation));
    landmark_position(art, rig, pose, effector).map(|p| m.transform_point3(v3(p)).to_array())
}
