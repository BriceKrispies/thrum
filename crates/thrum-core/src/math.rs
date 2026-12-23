use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

/// Rigid transform (rotation then translation).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Xf {
    pub t: Vec3,
    pub r: Quat,
}

impl Default for Xf {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Xf {
    pub const IDENTITY: Xf = Xf { t: Vec3::ZERO, r: Quat::IDENTITY };
    pub fn new(t: Vec3, r: Quat) -> Self {
        Self { t, r }
    }
    pub fn from_t(t: Vec3) -> Self {
        Self { t, r: Quat::IDENTITY }
    }
    pub fn mul(&self, child: &Xf) -> Xf {
        Xf { t: self.t + self.r * child.t, r: (self.r * child.r).normalize() }
    }
    pub fn inverse(&self) -> Xf {
        let r = self.r.inverse();
        Xf { t: r * -self.t, r }
    }
    pub fn point(&self, p: Vec3) -> Vec3 {
        self.t + self.r * p
    }
    pub fn dir(&self, d: Vec3) -> Vec3 {
        self.r * d
    }
    pub fn to_mat4(&self) -> Mat4 {
        Mat4::from_rotation_translation(self.r, self.t)
    }
}

pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    if (e1 - e0).abs() < 1e-9 {
        return if x >= e1 { 1.0 } else { 0.0 };
    }
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Frame-rate independent exponential approach: the blend factor for `dt` with the
/// given half life (seconds).
pub fn decay(half_life: f32, dt: f32) -> f32 {
    1.0 - (-std::f32::consts::LN_2 * dt / half_life.max(1e-5)).exp()
}

/// Wrap an angle to (-pi, pi].
pub fn wrap_angle(a: f32) -> f32 {
    let two_pi = std::f32::consts::TAU;
    let mut a = a % two_pi;
    if a > std::f32::consts::PI {
        a -= two_pi;
    } else if a <= -std::f32::consts::PI {
        a += two_pi;
    }
    a
}

/// Rotation taking unit vector `from` to unit vector `to` (shortest arc).
pub fn rot_between(from: Vec3, to: Vec3) -> Quat {
    Quat::from_rotation_arc(from.normalize_or(Vec3::Y), to.normalize_or(Vec3::Y))
}

/// Second-order spring state for a scalar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spring1 {
    pub x: f32,
    pub v: f32,
}

impl Spring1 {
    pub fn at(x: f32) -> Self {
        Self { x, v: 0.0 }
    }
    /// Semi-implicit step toward `target`. `freq` in Hz, `zeta` damping ratio.
    pub fn step(&mut self, target: f32, freq: f32, zeta: f32, dt: f32) -> f32 {
        let w = std::f32::consts::TAU * freq;
        let a = w * w * (target - self.x) - 2.0 * zeta * w * self.v;
        self.v += a * dt;
        self.x += self.v * dt;
        self.x
    }
}

/// Second-order spring state for a vector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spring3 {
    pub x: Vec3,
    pub v: Vec3,
}

impl Spring3 {
    pub fn at(x: Vec3) -> Self {
        Self { x, v: Vec3::ZERO }
    }
    pub fn step(&mut self, target: Vec3, freq: f32, zeta: f32, dt: f32) -> Vec3 {
        let w = std::f32::consts::TAU * freq;
        let a = w * w * (target - self.x) - 2.0 * zeta * w * self.v;
        self.v += a * dt;
        self.x += self.v * dt;
        self.x
    }
}

/// Analytic two-bone solve: the middle joint position for a chain from `a` to `k`.
/// Returns the joint and whether the target was reachable without clamping.
pub fn two_bone_mid(a: Vec3, k: Vec3, l1: f32, l2: f32, pole: Vec3) -> (Vec3, bool) {
    let d_raw = (k - a).length();
    let lo = (l1 - l2).abs() + 1e-4;
    let hi = l1 + l2 - 1e-4;
    let d = d_raw.clamp(lo, hi);
    let axis = (k - a).normalize_or(Vec3::NEG_Y);
    let along = (l1 * l1 - l2 * l2 + d * d) / (2.0 * d);
    let h = (l1 * l1 - along * along).max(0.0).sqrt();
    let mut perp = pole - axis * pole.dot(axis);
    if perp.length_squared() < 1e-8 {
        perp = Vec3::Z - axis * Vec3::Z.dot(axis);
    }
    (a + axis * along + perp.normalize_or(Vec3::Z) * h, d_raw <= hi + 1e-3)
}
