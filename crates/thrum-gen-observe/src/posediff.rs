//! Pose difference (docs/observatory.md section 5.3): how the pose at one time differs from the
//! pose at another, by channel, by landmark and as an RMS bone rotation.

use crate::context::channel_range;
use crate::sample::SampleSet;
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use thrum_gen_core::{OntogenError, Pose, Result};
use thrum_gen_perform::sample;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoseRef {
    pub t: f32,
    pub key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelDelta {
    pub channel: String,
    pub a: f32,
    pub b: f32,
    pub delta: f32,
    pub delta_range: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LandmarkDisplacement {
    pub landmark: String,
    pub displacement_m: f32,
    #[serde(rename = "displacement_L")]
    pub displacement_l: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoseDiff {
    pub a: PoseRef,
    pub b: PoseRef,
    pub channels: Vec<ChannelDelta>,
    pub landmarks: Vec<LandmarkDisplacement>,
    pub rms_deg: f32,
}

fn quat(a: [f32; 4]) -> Quat {
    let q = Quat::from_array(a);
    if q.length_squared() > 1e-12 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

/// RMS rotation in degrees between the local rotations of two poses, over every bone but the
/// rig root.
pub fn rms_rotation_deg(a: &Pose, b: &Pose) -> f32 {
    let n = a.locals.len().min(b.locals.len());
    if n <= 1 {
        return 0.0;
    }
    let sum: f32 = (1..n)
        .map(|i| {
            let ang = quat(a.locals[i].rotation).angle_between(quat(b.locals[i].rotation)).to_degrees();
            ang * ang
        })
        .sum();
    (sum / (n - 1) as f32).sqrt()
}

/// The difference of the poses at `a` and `b` (seconds), the `top` largest of each kind.
pub fn pose_diff(set: &SampleSet, a: f32, b: f32, top: usize) -> Result<PoseDiff> {
    let c = set.compiled();
    let d = c.duration();
    for t in [a, b] {
        if !(t.is_finite() && t >= -1e-5 && t <= d + 1e-5) {
            return Err(OntogenError::new("observe.time_range", format!("time {t} s is outside the performance (0..={d} s)")));
        }
    }
    let (a, b) = (a.clamp(0.0, d), b.clamp(0.0, d));
    let fa = sample(c, a);
    let fb = sample(c, b);
    let art = c.articulation();
    let mut channels: Vec<ChannelDelta> = Vec::new();
    for i in 0..c.channel_count() {
        let (va, vb) = (fa.channels.get(i).copied().unwrap_or(0.0), fb.channels.get(i).copied().unwrap_or(0.0));
        if va == vb {
            continue;
        }
        let name = c.channel_name(thrum_gen_perform::ChannelId(i as u32)).to_string();
        let range = channel_range(art, &name);
        channels.push(ChannelDelta { channel: name, a: va, b: vb, delta: vb - va, delta_range: (vb - va) / range });
    }
    channels.sort_by(|x, y| y.delta_range.abs().total_cmp(&x.delta_range.abs()).then(x.channel.cmp(&y.channel)));
    channels.truncate(top);
    let la = thrum_gen_rig::landmark_positions(art, c.rig(), &fa.pose);
    let lb = thrum_gen_rig::landmark_positions(art, c.rig(), &fb.pose);
    let l = set.reference_length();
    let mut landmarks: Vec<LandmarkDisplacement> = la
        .iter()
        .filter_map(|(k, p)| {
            let q = lb.get(k)?;
            let m = (Vec3::from_array(*q) - Vec3::from_array(*p)).length();
            Some(LandmarkDisplacement { landmark: k.clone(), displacement_m: m, displacement_l: m / l })
        })
        .collect();
    landmarks.sort_by(|x, y| y.displacement_m.total_cmp(&x.displacement_m).then(x.landmark.cmp(&y.landmark)));
    landmarks.truncate(top);
    let decl = set.declarations();
    let key_at = |t: f32| decl.pose_keys.iter().find(|k| (k.t - t).abs() < 1e-4).map(|k| k.id.clone());
    Ok(PoseDiff {
        a: PoseRef { t: a, key: key_at(a) },
        b: PoseRef { t: b, key: key_at(b) },
        channels,
        landmarks,
        rms_deg: rms_rotation_deg(&fa.pose, &fb.pose),
    })
}
