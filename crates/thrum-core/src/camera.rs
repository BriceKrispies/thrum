//! Camera model shared by rendering and reference-image registration.
use glam::{Mat4, Vec2, Vec3, Vec4};
use serde::{Deserialize, Serialize};

/// An orbit camera: looks at `target` from `distance`, with yaw about +Y and pitch
/// above the horizon. Yaw 0 looks along -Z, i.e. at the creature's front.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// Vertical field of view in radians (perspective).
    pub fov_y: f32,
    /// When set, an orthographic camera with this half height in metres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ortho_half_height: Option<f32>,
    pub near: f32,
    pub far: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { target: Vec3::new(0.0, 0.18, 0.0), yaw: 0.6, pitch: 0.22, distance: 1.25, fov_y: 0.6, ortho_half_height: None, near: 0.02, far: 60.0 }
    }
}

/// The standard capture views.
pub const VIEW_NAMES: [&str; 5] = ["front", "side", "rear", "three_quarter", "top"];

impl Camera {
    pub fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.target + Vec3::new(sy * cp, sp, cy * cp) * self.distance
    }

    pub fn view(&self) -> Mat4 {
        let eye = self.eye();
        let up = if self.pitch.abs() > 1.55 { Vec3::new(-self.yaw.sin(), 0.0, -self.yaw.cos()) * self.pitch.signum() } else { Vec3::Y };
        glam::camera::rh::view::look_at_mat4(eye, self.target, up)
    }

    pub fn proj(&self, aspect: f32) -> Mat4 {
        match self.ortho_half_height {
            Some(h) => glam::camera::rh::proj::directx::orthographic(-h * aspect, h * aspect, -h, h, self.near, self.far),
            None => glam::camera::rh::proj::directx::perspective(self.fov_y, aspect, self.near, self.far),
        }
    }

    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.proj(aspect) * self.view()
    }

    /// Project a world point to pixel coordinates (origin top-left). Returns `None`
    /// behind the camera.
    pub fn project(&self, p: Vec3, width: f32, height: f32) -> Option<Vec2> {
        let clip = self.view_proj(width / height) * Vec4::new(p.x, p.y, p.z, 1.0);
        if clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(Vec2::new((ndc.x * 0.5 + 0.5) * width, (1.0 - (ndc.y * 0.5 + 0.5)) * height))
    }

    /// A standard view framing an axis-aligned box. Names: see [`VIEW_NAMES`].
    pub fn named(name: &str, lo: Vec3, hi: Vec3) -> Option<Camera> {
        let (yaw, pitch) = match name {
            "front" => (0.0, 0.0),
            "side" => (std::f32::consts::FRAC_PI_2, 0.0),
            "rear" => (std::f32::consts::PI, 0.0),
            "three_quarter" => (0.65, 0.3),
            "top" => (0.0, std::f32::consts::FRAC_PI_2 - 1e-4),
            _ => return None,
        };
        let mut c = Camera { yaw, pitch, ..Default::default() };
        c.frame(lo, hi);
        Some(c)
    }

    /// Move the camera so the box fits the view with a small margin.
    pub fn frame(&mut self, lo: Vec3, hi: Vec3) {
        self.target = (lo + hi) * 0.5;
        let radius = (hi - lo).length() * 0.5;
        match self.ortho_half_height {
            Some(_) => {
                self.ortho_half_height = Some(radius * 1.08);
                self.distance = radius * 4.0 + 1.0;
            }
            None => self.distance = radius * 1.12 / (self.fov_y * 0.5).sin(),
        }
    }
}
