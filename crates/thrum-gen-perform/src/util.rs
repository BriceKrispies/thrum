//! Small shared helpers: smoothstep, blend windows, forward kinematics and transforms.

use glam::{Quat, Vec3};
use thrum_gen_core::{Pose, RigData, Transform};

/// The fixed simulation step of followers and phase integration, seconds.
pub const SIM_DT: f32 = 1.0 / 120.0;
/// Steps per second (`1 / SIM_DT`).
pub const SIM_RATE: f32 = 120.0;
/// Effective plant weight at or above which a contact is a stance.
pub const STANCE_WEIGHT_MIN: f32 = 0.5;

pub(crate) fn smoothstep(x: f32) -> f32 {
    if x.is_nan() || x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else {
        x * x * (3.0 - 2.0 * x)
    }
}

/// A span with blend windows inside it, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub from: f32,
    pub to: f32,
    pub blend_in: f32,
    pub blend_out: f32,
}

impl Window {
    pub fn new(from: f32, to: f32, blend_in: f32, blend_out: f32) -> Window {
        Window { from, to, blend_in: blend_in.max(0.0), blend_out: blend_out.max(0.0) }
    }

    pub fn contains(&self, t: f32) -> bool {
        t >= self.from && t <= self.to
    }

    /// 1 inside the span, rising over `blend_in` after the start and falling over `blend_out`
    /// before the end by smoothstep, 0 outside.
    pub fn weight(&self, t: f32) -> f32 {
        if !self.contains(t) {
            return 0.0;
        }
        let a = if self.blend_in > 0.0 { smoothstep((t - self.from) / self.blend_in) } else { 1.0 };
        let b = if self.blend_out > 0.0 { smoothstep((self.to - t) / self.blend_out) } else { 1.0 };
        a.min(b)
    }

    /// True while `t` lies in one of the blend windows.
    pub fn in_blend(&self, t: f32) -> bool {
        self.contains(t) && ((self.blend_in > 0.0 && t < self.from + self.blend_in) || (self.blend_out > 0.0 && t > self.to - self.blend_out))
    }

    /// The start of the blend-out window.
    pub fn release(&self) -> f32 {
        self.to - self.blend_out
    }
}

pub(crate) fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

/// Quaternion from `[x, y, z, w]`, normalised; identity when degenerate.
pub(crate) fn quat(a: [f32; 4]) -> Quat {
    let len = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt();
    if len.is_finite() && len > 1e-12 {
        Quat::from_xyzw(a[0] / len, a[1] / len, a[2] / len, a[3] / len)
    } else {
        Quat::IDENTITY
    }
}

/// Model-space origins and rigid world rotations of a pose (`thrum_gen_rig::forward`).
pub(crate) fn fk(rig: &RigData, pose: &Pose) -> (Vec<Vec3>, Vec<Quat>) {
    thrum_gen_rig::forward(rig, pose).into_iter().map(|(o, r)| (Vec3::from_array(o), Quat::from_array(r))).unzip()
}

/// The world transform of the root frame: `(x, y, z)` and a heading in degrees about +Y.
pub(crate) fn root_transform(x: f32, y: f32, z: f32, heading_deg: f32) -> Transform {
    Transform { translation: [x, y, z], rotation: Quat::from_rotation_y(heading_deg.to_radians()).to_array(), scale: [1.0; 3] }
}

/// A rigid transform as a matrix pair: forward and inverse.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rigid {
    pub rot: Quat,
    pub pos: Vec3,
}

impl Rigid {
    pub fn of(t: &Transform) -> Rigid {
        Rigid { rot: quat(t.rotation), pos: v3(t.translation) }
    }
    pub fn point(&self, p: Vec3) -> Vec3 {
        self.rot * p + self.pos
    }
    pub fn inv_point(&self, p: Vec3) -> Vec3 {
        self.rot.inverse() * (p - self.pos)
    }
    pub fn inv_dir(&self, d: Vec3) -> Vec3 {
        self.rot.inverse() * d
    }
}
