//! The viewport's orbit camera: pointer gestures to camera parameters, as plain math.
//!
//! Conventions match `thrum_gen_render::CameraSpec::Orbit`: yaw runs from +Z towards +X, pitch is the
//! angle above the horizon, and the camera sits `distance` metres from the target along that
//! direction. All gesture deltas are in egui points.

use thrum_gen_render::{CameraSpec, Projection};

/// Degrees of yaw or pitch per point of left-drag.
pub const ORBIT_DEG_PER_POINT: f32 = 0.4;
/// Pan distance per point of right/middle-drag, as a fraction of the camera distance.
pub const PAN_PER_POINT: f32 = 0.0015;
/// Distance multiplier of one wheel step; a positive step zooms in.
pub const ZOOM_PER_STEP: f32 = 0.9;
/// Pitch is clamped to plus or minus this many degrees.
pub const PITCH_LIMIT_DEG: f32 = 89.0;
pub const MIN_DISTANCE: f32 = 0.05;
pub const MAX_DISTANCE: f32 = 500.0;

type V3 = [f32; 3];

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrbitCamera {
    pub target: V3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub distance: f32,
    pub projection: Projection,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        OrbitCamera::framing(1.0, 1.0)
    }
}

impl OrbitCamera {
    /// The three-quarter view that frames a creature of the given height and length (metres).
    pub fn framing(height: f32, length: f32) -> OrbitCamera {
        OrbitCamera {
            target: [0.0, height * 0.5, 0.0],
            yaw_deg: 35.0,
            pitch_deg: 15.0,
            distance: (height.max(length) * 2.6).clamp(MIN_DISTANCE, MAX_DISTANCE),
            projection: Projection::default(),
        }
    }

    pub fn from_spec(spec: &CameraSpec) -> Option<OrbitCamera> {
        match spec {
            CameraSpec::Orbit { target, yaw_deg, pitch_deg, distance, projection } => {
                Some(OrbitCamera { target: *target, yaw_deg: *yaw_deg, pitch_deg: *pitch_deg, distance: *distance, projection: *projection })
            }
            _ => None,
        }
    }

    pub fn to_spec(&self) -> CameraSpec {
        CameraSpec::Orbit { target: self.target, yaw_deg: self.yaw_deg, pitch_deg: self.pitch_deg, distance: self.distance, projection: self.projection }
    }

    /// Unit vector from the target towards the camera.
    pub fn direction(&self) -> V3 {
        let (yaw, pitch) = (self.yaw_deg.to_radians(), self.pitch_deg.to_radians());
        [yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()]
    }

    /// Screen-right and screen-up directions in world space.
    pub fn basis(&self) -> (V3, V3) {
        let yaw = self.yaw_deg.to_radians();
        let right = [yaw.cos(), 0.0, -yaw.sin()];
        let d = self.direction();
        let forward = [-d[0], -d[1], -d[2]];
        (right, cross(right, forward))
    }

    /// Left-drag: dragging right swings the camera left around the target, dragging down raises it.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw_deg -= dx * ORBIT_DEG_PER_POINT;
        self.pitch_deg = (self.pitch_deg + dy * ORBIT_DEG_PER_POINT).clamp(-PITCH_LIMIT_DEG, PITCH_LIMIT_DEG);
    }

    /// Right/middle-drag: the scene follows the pointer, so the target moves the opposite way in the
    /// camera plane.
    pub fn pan(&mut self, dx: f32, dy: f32) {
        let (right, up) = self.basis();
        let k = PAN_PER_POINT * self.distance;
        let shift = |i: usize| -right[i] * dx * k + up[i] * dy * k;
        self.target = [self.target[0] + shift(0), self.target[1] + shift(1), self.target[2] + shift(2)];
    }

    /// Wheel: `steps` > 0 zooms in. Perspective changes the distance, orthographic the visible height.
    pub fn zoom(&mut self, steps: f32) {
        let factor = ZOOM_PER_STEP.powf(steps);
        self.distance = (self.distance * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
        if let Projection::Orthographic { height } = &mut self.projection {
            *height = (*height * factor).max(1e-3);
        }
    }

    pub fn is_orthographic(&self) -> bool {
        matches!(self.projection, Projection::Orthographic { .. })
    }

    pub fn set_orthographic(&mut self, on: bool) {
        if on == self.is_orthographic() {
            return;
        }
        self.projection = if on { Projection::Orthographic { height: self.distance * 0.75 } } else { Projection::Perspective { fov_y_deg: 35.0 } };
    }

    pub fn fov_deg(&self) -> f32 {
        match self.projection {
            Projection::Perspective { fov_y_deg } => fov_y_deg,
            Projection::Orthographic { .. } => 35.0,
        }
    }

    pub fn set_fov_deg(&mut self, fov: f32) {
        if let Projection::Perspective { fov_y_deg } = &mut self.projection {
            *fov_y_deg = fov.clamp(5.0, 120.0);
        }
    }

    /// Replace the view direction with a preset's, keeping target and distance.
    pub fn set_view(&mut self, yaw_deg: f32, pitch_deg: f32) {
        self.yaw_deg = yaw_deg;
        self.pitch_deg = pitch_deg.clamp(-PITCH_LIMIT_DEG, PITCH_LIMIT_DEG);
    }
}
