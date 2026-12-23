//! Baking (docs/motion-evaluation.md section 10): frames, roots, morph weights and contact
//! spans at a frame rate, with the interpolation error against direct evaluation.

use crate::compiled::CompiledPerformance;
use crate::types::{ContactPhase, ControlFrame};
use crate::util::{quat, v3};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Pose, Result, Transform};

/// The largest difference between linear interpolation of adjacent frames and direct
/// evaluation at their midpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakeError {
    /// Bone rotation, degrees.
    pub rotation_deg: f32,
    /// Landmark position, metres.
    pub position_m: f32,
    /// The midpoint time of the largest rotation error.
    pub time: f32,
    /// The bone of the largest rotation error.
    pub bone: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakedContact {
    pub effector: String,
    pub from_s: f32,
    pub to_s: f32,
    pub position: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakedClip {
    pub name: String,
    pub fps: f32,
    pub looping: bool,
    pub frames: Vec<Pose>,
    pub roots: Vec<Transform>,
    /// Face shapes and corrective weights per frame.
    pub morphs: Vec<BTreeMap<String, f32>>,
    pub contacts: Vec<BakedContact>,
    pub max_error: BakeError,
}

/// The time of frame `f` of `n` at `fps`: `f / fps`, the last frame exactly on the duration.
pub fn frame_time(cp: &CompiledPerformance, fps: f32, f: usize, n: usize) -> f32 {
    if f == n {
        cp.duration
    } else {
        f as f32 / fps
    }
}

/// Bake at `fps`; `corrective_weights` adds the deformation's corrective morph weights.
pub fn bake(cp: &CompiledPerformance, fps: f32, corrective_weights: &dyn Fn(&Pose, &ControlFrame) -> BTreeMap<String, f32>) -> Result<BakedClip> {
    if !(fps.is_finite() && fps > 0.0) {
        return Err(OntogenError::new("motion.bake", format!("fps {fps} is not positive")).hint("bake at a positive frame rate"));
    }
    let n = (cp.duration * fps).round().max(0.0) as usize;
    let mut frames = Vec::with_capacity(n + 1);
    let mut roots = Vec::with_capacity(n + 1);
    let mut morphs = Vec::with_capacity(n + 1);
    let mut contacts: Vec<BakedContact> = Vec::new();
    let mut open: BTreeMap<u32, usize> = BTreeMap::new();
    let mut times = Vec::with_capacity(n + 1);
    for f in 0..=n {
        let t = frame_time(cp, fps, f, n);
        let cf = crate::sample_channels(cp, t);
        let frame = crate::solve(cp, &cf, &[]);
        let mut m = frame.pose.morphs.clone();
        for (k, v) in corrective_weights(&frame.pose, &cf) {
            m.insert(k, v);
        }
        for c in &frame.contacts {
            let planted = c.state == ContactPhase::Planted;
            match (planted, open.get(&c.effector.0).copied()) {
                (true, None) => {
                    open.insert(c.effector.0, contacts.len());
                    contacts.push(BakedContact { effector: cp.effector_name(c.effector).to_string(), from_s: t, to_s: t, position: c.position });
                }
                (true, Some(i)) => contacts[i].to_s = t,
                (false, Some(_)) => {
                    open.remove(&c.effector.0);
                }
                (false, None) => {}
            }
        }
        times.push(t);
        frames.push(frame.pose);
        roots.push(frame.root);
        morphs.push(m);
    }
    let mut err = BakeError { rotation_deg: 0.0, position_m: 0.0, time: 0.0, bone: String::new() };
    for f in 0..n {
        let tm = 0.5 * (times[f] + times[f + 1]);
        let mid = crate::sample(cp, tm);
        for (b, bone) in cp.rig.bones.iter().enumerate() {
            let qa = quat(frames[f].locals[b].rotation);
            let mut qb = quat(frames[f + 1].locals[b].rotation);
            if qa.dot(qb) < 0.0 {
                qb = -qb;
            }
            let interp = qa.slerp(qb, 0.5);
            let direct = quat(mid.pose.locals[b].rotation);
            let angle = interp.angle_between(direct).to_degrees();
            if angle > err.rotation_deg {
                err.rotation_deg = angle;
                err.time = tm;
                err.bone = bone.id.clone();
            }
        }
        let la = thrum_gen_rig::landmark_positions(&cp.art, &cp.rig, &frames[f]);
        let lb = thrum_gen_rig::landmark_positions(&cp.art, &cp.rig, &frames[f + 1]);
        let lm = thrum_gen_rig::landmark_positions(&cp.art, &cp.rig, &mid.pose);
        let (ra, rb, rm) = (rigid(&roots[f]), rigid(&roots[f + 1]), rigid(&mid.root));
        for (k, pm) in &lm {
            let (Some(pa), Some(pb)) = (la.get(k), lb.get(k)) else { continue };
            let a = ra.point(v3(*pa));
            let b = rb.point(v3(*pb));
            let d = ((a + b) * 0.5 - rm.point(v3(*pm))).length();
            err.position_m = err.position_m.max(d);
        }
    }
    Ok(BakedClip { name: cp.name.clone(), fps, looping: cp.looping, frames, roots, morphs, contacts, max_error: err })
}

fn rigid(t: &Transform) -> crate::util::Rigid {
    crate::util::Rigid { rot: quat(t.rotation), pos: Vec3::from_array(t.translation) }
}
