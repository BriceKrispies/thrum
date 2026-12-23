//! Cameras: deterministic framing of the frame bounds, as a pure function.

use crate::types::{CameraSpec, Projection, ViewPreset};
use glam::{Mat4, Vec3};

/// Margin applied around the bounding sphere by presets (8%).
pub const FRAME_MARGIN: f32 = 1.08;
/// The vertical field of view of a preset that was not given one explicitly (the default projection).
const DEFAULT_FOV_DEG: f32 = 35.0;
/// The three-quarter preset is a character-art angle: this narrower field of view replaces the default
/// one, which distorts less and makes the creature fill more of the frame.
pub const THREE_QUARTER_FOV_DEG: f32 = 28.0;
/// Yaw (from +Z towards +X) and pitch of the three-quarter preset, in degrees.
pub const THREE_QUARTER_YAW_DEG: f32 = 32.0;
pub const THREE_QUARTER_PITCH_DEG: f32 = 8.0;
/// Distance of orthographic presets from the bounds centre, in bounding-sphere radii.
const ORTHO_DISTANCE: f32 = 3.0;
const MIN_RADIUS: f32 = 0.01;

/// View and projection of one camera. Matrices are column-major; clip depth is 0..1 (Vulkan).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraMatrices {
    pub view: [f32; 16],
    pub proj: [f32; 16],
    pub position: [f32; 3],
    /// Unit view direction.
    pub forward: [f32; 3],
    pub near: f32,
    pub far: f32,
    pub orthographic: bool,
}

/// Union of two axis-aligned boxes.
pub fn union_bounds(a: ([f32; 3], [f32; 3]), b: ([f32; 3], [f32; 3])) -> ([f32; 3], [f32; 3]) {
    let mut lo = a.0;
    let mut hi = a.1;
    for i in 0..3 {
        lo[i] = lo[i].min(b.0[i]);
        hi[i] = hi[i].max(b.1[i]);
    }
    (lo, hi)
}

/// Axis-aligned bounds of a box after an affine transform (column-major `m`).
pub fn transform_bounds(bounds: ([f32; 3], [f32; 3]), m: &[f32; 16]) -> ([f32; 3], [f32; 3]) {
    let mat = Mat4::from_cols_array(m);
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for c in bounds_corners(bounds) {
        let p = mat.transform_point3(Vec3::from(c));
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    (lo, hi)
}

/// The eight corners of a box.
pub fn bounds_corners(bounds: ([f32; 3], [f32; 3])) -> [[f32; 3]; 8] {
    let (lo, hi) = bounds;
    let mut out = [[0.0; 3]; 8];
    for (i, c) in out.iter_mut().enumerate() {
        *c = [if i & 1 == 0 { lo[0] } else { hi[0] }, if i & 2 == 0 { lo[1] } else { hi[1] }, if i & 4 == 0 { lo[2] } else { hi[2] }];
    }
    out
}

/// Unit direction from the target towards a camera at `yaw_deg` (from +Z towards +X) and
/// `pitch_deg` above the horizon.
pub fn orbit_direction(yaw_deg: f32, pitch_deg: f32) -> Vec3 {
    let yaw = yaw_deg.to_radians();
    let pitch = pitch_deg.clamp(-89.5, 89.5).to_radians();
    Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos())
}

/// Direction from the bounds centre to the camera, and the image-up vector, of a preset.
fn preset_direction(view: ViewPreset) -> (Vec3, Vec3) {
    let up = Vec3::Y;
    match view {
        ViewPreset::Front => (Vec3::Z, up),
        ViewPreset::Side => (Vec3::X, up),
        ViewPreset::Rear => (Vec3::NEG_Z, up),
        ViewPreset::ThreeQuarter => (orbit_direction(THREE_QUARTER_YAW_DEG, THREE_QUARTER_PITCH_DEG), up),
        ViewPreset::RearThreeQuarter => (orbit_direction(145.0, 15.0), up),
        ViewPreset::Top => (Vec3::Y, Vec3::Z),
    }
}

/// An up vector that is not parallel to the view direction.
fn usable_up(forward: Vec3, up: Vec3) -> Vec3 {
    let up = if up.length_squared() > 1e-12 { up.normalize() } else { Vec3::Y };
    if forward.normalize_or_zero().dot(up).abs() > 0.999 {
        if up.dot(Vec3::Z).abs() < 0.999 {
            Vec3::Z
        } else {
            Vec3::X
        }
    } else {
        up
    }
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

/// View, projection and position of `spec` for a frame with the given `bounds` and `aspect`
/// (width / height).
///
/// Presets look at the bounds centre from a distance at which the bounding sphere fits the smaller
/// field of view with a 12% margin, divided by `zoom`. Near and far planes are derived from the
/// bounds. The function is pure: identical inputs give identical matrices.
pub fn camera_matrices(spec: &CameraSpec, bounds: ([f32; 3], [f32; 3]), aspect: f32) -> CameraMatrices {
    matrices(spec, bounds, aspect, None)
}

/// [`camera_matrices`] with the near plane pulled in to at most `near_fraction` of the distance from
/// the camera to the bounds centre. The renderer draws with this so that a ground plane stretching
/// towards the camera is not cut off by a near plane that only has to enclose the bounds.
pub(crate) fn camera_matrices_wide(spec: &CameraSpec, bounds: ([f32; 3], [f32; 3]), aspect: f32, near_fraction: f32) -> CameraMatrices {
    matrices(spec, bounds, aspect, Some(near_fraction))
}

fn matrices(spec: &CameraSpec, bounds: ([f32; 3], [f32; 3]), aspect: f32, near_fraction: Option<f32>) -> CameraMatrices {
    let lo = Vec3::from(bounds.0);
    let hi = Vec3::from(bounds.1);
    let (lo, hi) = (lo.min(hi), lo.max(hi));
    let center = (lo + hi) * 0.5;
    let radius = ((hi - lo).length() * 0.5).max(MIN_RADIUS);
    let aspect = if aspect.is_finite() && aspect > 1e-4 { aspect } else { 1.0 };

    let (eye, target, up_hint, projection, zoom) = match *spec {
        CameraSpec::Preset { view, projection, zoom } => {
            let zoom = if zoom.is_finite() && zoom > 1e-3 { zoom } else { 1.0 };
            let (dir, up) = preset_direction(view);
            let projection = match projection {
                Projection::Perspective { fov_y_deg }
                    if view == ViewPreset::ThreeQuarter && (finite_or(fov_y_deg, DEFAULT_FOV_DEG) - DEFAULT_FOV_DEG).abs() < 1e-4 =>
                {
                    Projection::Perspective { fov_y_deg: THREE_QUARTER_FOV_DEG }
                }
                other => other,
            };
            let distance = match projection {
                Projection::Perspective { fov_y_deg } => {
                    let half_y = (finite_or(fov_y_deg, 35.0).clamp(1.0, 170.0) * 0.5).to_radians();
                    let half_x = (half_y.tan() * aspect).atan();
                    radius * FRAME_MARGIN / half_y.min(half_x).sin() / zoom
                }
                Projection::Orthographic { .. } => radius * ORTHO_DISTANCE,
            };
            (center + dir * distance, center, up, projection, zoom)
        }
        CameraSpec::Orbit { target, yaw_deg, pitch_deg, distance, projection } => {
            let dir = orbit_direction(finite_or(yaw_deg, 0.0), finite_or(pitch_deg, 0.0));
            let target = Vec3::from(target);
            (target + dir * finite_or(distance, 1.0).max(1e-3), target, Vec3::Y, projection, 1.0)
        }
        CameraSpec::Explicit { position, target, up, projection } => (Vec3::from(position), Vec3::from(target), Vec3::from(up), projection, 1.0),
    };

    let target = if (target - eye).length_squared() < 1e-12 { eye - Vec3::Z } else { target };
    let forward = (target - eye).normalize();
    let up = usable_up(forward, up_hint);
    let view = glam::camera::rh::view::look_at_mat4(eye, target, up);

    let to_center = (eye - center).length();
    let mut near = (to_center - radius * 1.05).max((radius * 0.01).max(1e-3));
    if let Some(fraction) = near_fraction {
        near = near.min((to_center * fraction).max(1e-3));
    }
    let far = (to_center + radius * 1.05).max(near + 1e-3);

    let (proj, orthographic) = match projection {
        Projection::Perspective { fov_y_deg } => {
            let fov = finite_or(fov_y_deg, 35.0).clamp(1.0, 170.0).to_radians();
            (glam::camera::rh::proj::directx::perspective(fov, aspect, near, far), false)
        }
        Projection::Orthographic { height } => {
            let half_h = if height.is_finite() && height > 1e-6 {
                height * 0.5 / if matches!(spec, CameraSpec::Preset { .. }) { zoom } else { 1.0 }
            } else {
                // Fit the bounding sphere in both dimensions.
                radius * FRAME_MARGIN * (1.0f32).max(1.0 / aspect) / zoom
            };
            let half_w = half_h * aspect;
            (glam::camera::rh::proj::directx::orthographic(-half_w, half_w, -half_h, half_h, near, far), true)
        }
    };

    CameraMatrices { view: view.to_cols_array(), proj: proj.to_cols_array(), position: eye.to_array(), forward: forward.to_array(), near, far, orthographic }
}

/// A world point projected into a `width` x `height` image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedPoint {
    /// Pixel position, x to the right and y downwards; pixel `(i, j)` covers `[i, i+1) x [j, j+1)`.
    pub pixel: [f32; 2],
    /// Distance of the point in front of the camera plane, along the view direction.
    pub depth: f32,
}

/// Where the world point `p` lands in an image of `width` x `height` pixels drawn with `m`, or
/// `None` when it is behind the camera. The point may lie outside the image.
pub fn project_point(m: &CameraMatrices, p: [f32; 3], width: u32, height: u32) -> Option<ProjectedPoint> {
    let vp = Mat4::from_cols_array(&m.proj) * Mat4::from_cols_array(&m.view);
    let clip = vp * Vec3::from(p).extend(1.0);
    if clip.w.is_nan() || clip.w <= 1e-9 || !clip.is_finite() {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    let depth = (Vec3::from(p) - Vec3::from(m.position)).dot(Vec3::from(m.forward));
    Some(ProjectedPoint { pixel: [(ndc.x * 0.5 + 0.5) * width as f32, (0.5 - ndc.y * 0.5) * height as f32], depth })
}

/// The world-space ray through image position `pixel` (same convention as [`project_point`]):
/// its origin on the near plane and its unit direction.
pub fn pixel_ray(m: &CameraMatrices, pixel: [f32; 2], width: u32, height: u32) -> ([f32; 3], [f32; 3]) {
    let vp = Mat4::from_cols_array(&m.proj) * Mat4::from_cols_array(&m.view);
    let inv = vp.inverse();
    let (nx, ny) = (pixel[0] / width.max(1) as f32 * 2.0 - 1.0, 1.0 - pixel[1] / height.max(1) as f32 * 2.0);
    let unproject = |z: f32| {
        let h = inv * glam::Vec4::new(nx, ny, z, 1.0);
        h.truncate() / h.w
    };
    let (near, far) = (unproject(0.0), unproject(1.0));
    let dir = (far - near).normalize_or_zero();
    (near.to_array(), dir.to_array())
}
