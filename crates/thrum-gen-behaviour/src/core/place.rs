//! The rigid placement of an instance on the ground plane (docs/performer.md section 9), shared by
//! the performer and the stage.

use glam::Quat;
use serde::{Deserialize, Serialize};
use thrum_gen_core::Transform;

/// A rigid motion of the ground plane: a yaw about +Y (radians) and a translation in `x`, `z`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub yaw: f32,
    pub t: [f32; 2],
}

/// The heading of a root rotation about +Y, radians (0 along +Z).
pub fn yaw_of(rotation: [f32; 4]) -> f32 {
    let q = Quat::from_array(rotation);
    let q = if q.length_squared() > 1e-12 { q.normalize() } else { Quat::IDENTITY };
    2.0 * q.y.atan2(q.w)
}

fn rot_xz(yaw: f32, x: f32, z: f32) -> [f32; 2] {
    let (s, c) = yaw.sin_cos();
    [x * c + z * s, -x * s + z * c]
}

impl Place {
    pub const IDENTITY: Place = Place { yaw: 0.0, t: [0.0, 0.0] };

    /// The placement of a root transform.
    pub fn of_root(root: &Transform) -> Place {
        Place { yaw: yaw_of(root.rotation), t: [root.translation[0], root.translation[2]] }
    }

    /// `self` after `other` (apply `other` first).
    pub fn after(self, other: Place) -> Place {
        let r = rot_xz(self.yaw, other.t[0], other.t[1]);
        Place { yaw: self.yaw + other.yaw, t: [r[0] + self.t[0], r[1] + self.t[1]] }
    }

    pub fn inverse(self) -> Place {
        let r = rot_xz(-self.yaw, self.t[0], self.t[1]);
        Place { yaw: -self.yaw, t: [-r[0], -r[1]] }
    }

    pub fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let r = rot_xz(self.yaw, p[0], p[2]);
        [r[0] + self.t[0], p[1], r[1] + self.t[1]]
    }

    pub fn dir(&self, d: [f32; 3]) -> [f32; 3] {
        let r = rot_xz(self.yaw, d[0], d[2]);
        [r[0], d[1], r[1]]
    }

    pub fn transform(&self, root: &Transform) -> Transform {
        let q = (Quat::from_rotation_y(self.yaw) * Quat::from_array(root.rotation)).normalize();
        Transform { translation: self.point(root.translation), rotation: q.to_array(), scale: root.scale }
    }

    pub fn is_identity(&self) -> bool {
        *self == Place::IDENTITY
    }
}
