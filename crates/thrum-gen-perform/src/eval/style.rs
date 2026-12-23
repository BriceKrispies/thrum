//! Additive style attitudes, drivers and attitude expansion in control-state space
//! (docs/motion-evaluation.md section 5), and the limit policy by time (section 6.4).

use crate::compile::time::{StyleAt, EAR_SET, HEAD_CARRIAGE, POSTURE, TAIL_CARRIAGE};
use crate::compiled::CompiledPerformance;
use crate::eval::layers::Trace;
use crate::util::quat;
use glam::Quat;
use thrum_gen_core::{JointKind, Pose};
use thrum_gen_rig::{decompose_swing_twist, limit_angle, limit_swing, swing_twist, DenseState, LimitMode};

/// The additive attitudes `posture`, `head_carriage`, `tail_carriage` and `ear_set`, added
/// after all layers; skipped at their neutral 0.
pub(crate) fn additive_attitudes(cp: &CompiledPerformance, style: &StyleAt, state: &mut [f32], trace: &mut Option<&mut Trace>) {
    let keys = [POSTURE, HEAD_CARRIAGE, TAIL_CARRIAGE, EAR_SET];
    let names = ["posture", "head_carriage", "tail_carriage", "ear_set"];
    for (slot, &k) in keys.iter().enumerate() {
        let v = style.values[k];
        if v == 0.0 {
            continue;
        }
        for &(c, amount) in &cp.carriage.entries[slot] {
            let d = amount * v;
            state[c as usize] += d;
            if let Some(tr) = trace.as_deref_mut() {
                if tr.channel == c {
                    tr.push("", "style", None, "style", d, 1.0, format!("additive attitude {} = {v}", names[slot]));
                }
            }
        }
    }
}

/// Every driver in list order: `target += factor * (source - neutral) / scale + offset`, read
/// from the state the layers produced.
pub(crate) fn drivers(cp: &CompiledPerformance, state: &mut [f32], before: &mut Vec<f32>, trace: &mut Option<&mut Trace>) {
    if cp.drivers.is_empty() {
        return;
    }
    before.clear();
    before.extend(cp.drivers.iter().map(|d| state[d.source as usize]));
    for (d, &v) in cp.drivers.iter().zip(before.iter()) {
        let c = d.factor * (v - d.neutral) / d.scale + d.offset;
        if c == 0.0 || !c.is_finite() {
            continue;
        }
        state[d.target as usize] += c;
        if let Some(tr) = trace.as_deref_mut() {
            if tr.channel == d.target {
                tr.push("", &d.id, None, "driver", c, 1.0, format!("driver `{}` from `{}`", d.id, cp.channel_name_raw(d.source)));
            }
        }
    }
}

/// `thrum_gen_rig::expand_attitudes` on the dense state, when any attitude is away from neutral.
pub(crate) fn expand(cp: &CompiledPerformance, state: &mut Vec<f32>, trace: &mut Option<&mut Trace>) {
    let any = cp.attitude_channels.iter().any(|&c| state[c as usize] != cp.table.neutral[c as usize]);
    if !any {
        return;
    }
    let before = trace.as_deref().map(|tr| state[tr.channel as usize]);
    let mut dense = DenseState(std::mem::take(state));
    thrum_gen_rig::expand_attitudes_dense(&cp.solver.0, &mut dense);
    *state = dense.0;
    if let (Some(tr), Some(b)) = (trace.as_deref_mut(), before) {
        let d = state[tr.channel as usize] - b;
        if d != 0.0 {
            tr.push("", "attitude", None, "attitude", d, 1.0, "attitude expansion".to_string());
        }
    }
}

/// Limit modes in force at one time: per bone, and per non-joint channel.
pub(crate) struct LimitsAt {
    bones: Vec<LimitMode>,
    channels: Vec<(String, LimitMode)>,
}

impl LimitsAt {
    pub fn at(cp: &CompiledPerformance, t: f32) -> LimitsAt {
        let mut bones = vec![LimitMode::Clamp; cp.rig.bones.len()];
        let mut channels: Vec<(String, LimitMode)> = Vec::new();
        for l in &cp.limits {
            if let Some((a, b)) = l.window {
                if t < a || t > b {
                    continue;
                }
            }
            for (b, on) in l.bones.iter().enumerate() {
                if *on {
                    bones[b] = l.mode;
                }
            }
            for c in &l.channels {
                match channels.iter_mut().find(|(n, _)| n == c) {
                    Some(e) => e.1 = l.mode,
                    None => channels.push((c.clone(), l.mode)),
                }
            }
        }
        LimitsAt { bones, channels }
    }

    pub fn bone(&self, b: usize) -> LimitMode {
        self.bones.get(b).copied().unwrap_or(LimitMode::Clamp)
    }

    /// The mode the solver asks for by channel id.
    pub fn mode(&self, cp: &CompiledPerformance, channel: &str) -> LimitMode {
        if let Some(rest) = channel.strip_prefix("joint:") {
            let bone = rest.rsplit_once(':').map_or(rest, |(b, _)| b);
            if let Some(&b) = cp.bone_index.get(bone) {
                return self.bone(b as usize);
            }
        }
        self.channels.iter().find(|(n, _)| n == channel).map_or(LimitMode::Clamp, |(_, m)| *m)
    }
}

/// The limit policy on one bone's rotation after a solve phase that bypassed the solver's
/// limits (aims, followers). Returns the change in degrees when it exceeds half a degree.
pub(crate) fn limit_bone(cp: &CompiledPerformance, pose: &mut Pose, b: usize, mode: LimitMode) -> Option<(f32, f32)> {
    if mode == LimitMode::Free || b == 0 || b >= cp.rig.bones.len() {
        return None;
    }
    let bone = &cp.rig.bones[b];
    let bind = quat(bone.bind_local.rotation);
    let rel = (bind.inverse() * quat(pose.locals[b].rotation)).normalize();
    let j = &bone.joint;
    let (wanted, got, q) = match j.kind {
        JointKind::Ball => {
            let [sx, sz, tw] = decompose_swing_twist(rel.to_array());
            let (lx, lz) = limit_swing(sx, sz, j, mode);
            let lt = limit_angle(tw, j.min_deg[1], j.max_deg[1], mode);
            if lx == sx && lz == sz && lt == tw {
                return None;
            }
            let change = (sx - lx).hypot(sz - lz).max((tw - lt).abs());
            (sx.hypot(sz), sx.hypot(sz) - change, Quat::from_array(swing_twist(lx, lz, lt)))
        }
        JointKind::Hinge => {
            let r = if rel.w < 0.0 { -rel } else { rel };
            let a = (2.0 * r.x.atan2(r.w)).to_degrees();
            let la = limit_angle(a, j.min_deg[0], j.max_deg[0], mode);
            if la == a {
                return None;
            }
            (a, la, Quat::from_rotation_x(la.to_radians()))
        }
        JointKind::Fixed => return None,
    };
    pose.locals[b].rotation = (bind * q).normalize().to_array();
    ((wanted - got).abs() > 0.5).then_some((wanted, got))
}

impl CompiledPerformance {
    pub(crate) fn channel_name_raw(&self, c: u32) -> &str {
        self.table.name(c).unwrap_or("")
    }
}
