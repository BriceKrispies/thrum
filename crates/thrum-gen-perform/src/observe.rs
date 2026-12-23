//! Observation of a solved frame (docs/motion-evaluation.md section 6.5): world bone transforms,
//! named landmarks, the centre of mass and each support's contact and attachment, from one
//! forward pass.

use crate::compiled::CompiledPerformance;
use crate::types::{ContactPhase, Frame};
use crate::util::{quat, v3};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{Pose, RigData, Transform};
use thrum_gen_rig::{Articulation, LandmarkDef};

/// A bone in the world.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoneWorld {
    pub position: [f32; 3],
    /// `[x, y, z, w]`.
    pub rotation: [f32; 4],
}

/// One support as observed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportObserved {
    pub effector: String,
    /// World position of the contact point (on the sole).
    pub contact: [f32; 3],
    /// World position of the limb's attachment (the origin of its first bone).
    pub attach: [f32; 3],
    /// The limb's full reach and its shortest reach, metres.
    pub reach_max: f32,
    pub reach_min: f32,
    pub contact_radius: f32,
    /// The contact state the solve reported (`free` without one).
    pub state: ContactPhase,
    /// On the ground without bearing weight.
    pub resting: bool,
    /// The plant point the solve aimed at, when planted.
    pub target: Option<[f32; 3]>,
}

/// The body in the world at one instant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observed {
    pub time: f32,
    /// One per bone, indexed like the rig.
    pub bones: Vec<BoneWorld>,
    /// Every named landmark of the articulation (the `bone:*` landmarks are in `bones`), world.
    pub landmarks: BTreeMap<String, [f32; 3]>,
    /// World centre of mass, when the articulation has masses.
    pub com: Option<[f32; 3]>,
    pub supports: Vec<SupportObserved>,
}

/// Observe a solved frame of a compiled performance.
pub fn observe(compiled: &CompiledPerformance, frame: &Frame) -> Observed {
    let mut o = observe_pose(&compiled.art, &compiled.rig, &frame.pose, &frame.root, frame.time);
    for s in o.supports.iter_mut() {
        let Some(id) = compiled.effector_id(&s.effector) else { continue };
        if let Some(c) = frame.contacts.iter().find(|c| c.effector == id) {
            s.state = c.state;
            s.resting = c.resting;
            s.target = c.target;
        }
    }
    o
}

/// Observe a pose under a root transform, without a compiled performance (contact states are
/// `free`).
pub fn observe_pose(art: &Articulation, rig: &RigData, pose: &Pose, root: &Transform, time: f32) -> Observed {
    let r = Mat4::from_scale_rotation_translation(v3(root.scale), quat(root.rotation), v3(root.translation));
    let mats: Vec<Mat4> = thrum_gen_rig::world_matrices(rig, pose).iter().map(|m| r * Mat4::from_cols_array(m)).collect();
    let index: BTreeMap<&str, usize> = rig.bones.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect();
    let bones = mats
        .iter()
        .map(|m| {
            let (_, q, t) = m.to_scale_rotation_translation();
            BoneWorld { position: t.to_array(), rotation: q.normalize().to_array() }
        })
        .collect();
    let mut landmarks = BTreeMap::new();
    let mut com = None;
    for (name, def) in &art.landmarks {
        match def {
            LandmarkDef::Bone(b) => {
                if name.starts_with("bone:") {
                    continue;
                }
                if let Some(&i) = index.get(b.bone.as_str()) {
                    landmarks.insert(name.clone(), mats[i].transform_point3(v3(b.offset)).to_array());
                }
            }
            LandmarkDef::Com(c) => {
                let mut acc = Vec3::ZERO;
                let mut total = 0.0f32;
                for pm in &c.masses {
                    if let Some(&i) = index.get(pm.bone.as_str()) {
                        acc += mats[i].transform_point3(v3(pm.offset)) * pm.mass;
                        total += pm.mass;
                    }
                }
                if total > 0.0 {
                    com = Some((acc / total).to_array());
                }
            }
        }
    }
    let supports = art
        .supports
        .iter()
        .map(|s| {
            let contact = landmarks.get(&s.effector).copied().unwrap_or([0.0; 3]);
            let attach = art
                .control(&s.effector)
                .and_then(|c| c.bones.first())
                .and_then(|b| index.get(b.as_str()))
                .map_or(contact, |&i| mats[i].w_axis.truncate().to_array());
            SupportObserved {
                effector: s.effector.clone(),
                contact,
                attach,
                reach_max: s.reach_max,
                reach_min: s.reach_min,
                contact_radius: s.contact_radius,
                state: ContactPhase::Free,
                resting: false,
                target: None,
            }
        })
        .collect();
    Observed { time, bones, landmarks, com, supports }
}
