//! Poses out of clips.
use thrum_core::math::Xf;
use thrum_core::skeleton::Pose;
use thrum_gltf::Clip;

pub fn length(c: &Clip) -> f32 {
    (c.poses.len().saturating_sub(1) as f32 * c.dt).max(c.dt)
}

pub fn mix(a: &Pose, b: &Pose, t: f32) -> Pose {
    Pose { local: a.local.iter().zip(&b.local).map(|(x, y)| Xf::new(x.t.lerp(y.t, t), x.r.slerp(y.r, t))).collect() }
}

pub fn sample(c: &Clip, at: f32) -> Pose {
    let x = at.clamp(0.0, 1.0) * c.poses.len().saturating_sub(1) as f32;
    let i = x as usize;
    mix(&c.poses[i], &c.poses[(i + 1).min(c.poses.len() - 1)], x.fract())
}
