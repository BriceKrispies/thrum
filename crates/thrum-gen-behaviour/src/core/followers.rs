//! The performer's follower bank (docs/performer.md section 7.2): per dynamic target bone a
//! position and a velocity in the drag frame, keyed by bone, advanced statefully each tick by the
//! exact discrete step of docs/motion-evaluation.md section 7. Instances contribute only
//! parameters; during a transition the frequencies and dampings of both are cross-faded. The
//! state persists across instances and hold loops. The kinematic tips the followers chase come
//! from `thrum_gen_perform::follower_targets`, the same inputs the compile-time table is stepped
//! with.

use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::{Pose, RigData, Transform};
use thrum_gen_perform::{follower_targets, step_matrix, CompiledPerformance, DynamicParams, FollowerBank, FollowerParams, SIM_DT};

/// What the instance driving the body contributes to a follower step.
#[derive(Clone, Copy, Debug)]
pub struct FollowerInput<'a> {
    pub params: &'a FollowerParams,
    /// The outgoing instance's parameters and the transition weight.
    pub from: Option<(&'a FollowerParams, f32)>,
    /// One display weight per dynamic.
    pub weights: &'a [f32],
    /// `Style.settle`, which scales follower frequencies.
    pub settle: f32,
}

/// Follower state per target bone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Followers {
    state: BTreeMap<u32, (Vec3, Vec3)>,
}

fn find(params: &FollowerParams, bone: u32) -> Option<(&DynamicParams, usize)> {
    params.dynamics.iter().find_map(|d| d.bones.iter().position(|b| b.0 == bone).map(|i| (d, i)))
}

impl Followers {
    pub fn new() -> Followers {
        Followers::default()
    }

    /// Forget every state: the next step starts each follower at its kinematic tip.
    pub fn reset(&mut self) {
        self.state.clear();
    }

    /// The state as plain values (bone, position, velocity), in bone order, for a snapshot.
    pub fn export(&self) -> Vec<(u32, [f32; 3], [f32; 3])> {
        self.state.iter().map(|(b, (p, v))| (*b, p.to_array(), v.to_array())).collect()
    }

    /// Replace the state with exported values.
    pub fn import(&mut self, s: &[(u32, [f32; 3], [f32; 3])]) {
        self.state = s.iter().map(|(b, p, v)| (*b, (Vec3::from_array(*p), Vec3::from_array(*v)))).collect();
    }

    pub fn len(&self) -> usize {
        self.state.len()
    }

    pub fn is_empty(&self) -> bool {
        self.state.is_empty()
    }

    /// Advance one `SIM_DT` step toward the tips of `pose` (the dynamics of `cp`, the
    /// performance driving the body) and show the followers on it.
    pub fn step(&mut self, cp: &CompiledPerformance, rig: &RigData, input: &FollowerInput, root: &Transform, pose: &mut Pose) {
        let FollowerInput { params, from, weights, settle } = *input;
        if params.dynamics.is_empty() {
            return;
        }
        let tips = follower_targets(cp, pose, root);
        if tips.len() != params.bone_count() {
            return;
        }
        let mut positions = Vec::with_capacity(tips.len());
        let mut i = 0;
        for d in &params.dynamics {
            for (k, b) in d.bones.iter().enumerate() {
                let q = Vec3::from_array(tips[i]);
                let (p, v) = self.state.get(&b.0).copied().unwrap_or((q, Vec3::ZERO));
                let mut w = d.omega(k, settle);
                let mut z = d.damping;
                if let Some((fp, t)) = from {
                    if let Some((fd, fk)) = find(fp, b.0) {
                        w = fd.omega(fk, settle) * (1.0 - t) + w * t;
                        z = fd.damping * (1.0 - t) + z * t;
                    }
                }
                let phi = step_matrix(w, z, SIM_DT);
                let e = p - q;
                let e2 = e * phi[0][0] + v * phi[0][1];
                let v2 = e * phi[1][0] + v * phi[1][1];
                let p2 = q + e2;
                self.state.insert(b.0, (p2, v2));
                positions.push(p2.to_array());
                i += 1;
            }
        }
        let mut bank = FollowerBank::new(params);
        bank.reset(&positions);
        bank.apply(rig, root, pose, weights);
    }
}
