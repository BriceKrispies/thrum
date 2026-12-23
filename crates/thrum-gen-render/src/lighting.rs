//! Lighting presets, background colours and the colour-space helpers the CPU side needs.

use crate::camera::bounds_corners;
use crate::types::{Background, LightingPreset};
use glam::{Mat4, Vec3};

/// Everything the shaders need to light a frame. Directions point from the surface towards the
/// light, in world space. Colours are linear; ambient colours already include their intensity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightingParams {
    pub key_dir: [f32; 3],
    /// Irradiance at normal incidence; zero disables the key light and its shadow.
    pub key_intensity: f32,
    pub key_color: [f32; 3],
    pub fill_dir: [f32; 3],
    pub fill_intensity: f32,
    pub fill_color: [f32; 3],
    /// Back rim light (kicker): lights an edge along the silhouette of the surfaces that face it.
    pub kicker_dir: [f32; 3],
    /// Zero disables it.
    pub kicker_intensity: f32,
    pub kicker_color: [f32; 3],
    pub ambient_sky: [f32; 3],
    pub ambient_ground: [f32; 3],
    pub rim_color: [f32; 3],
    pub rim_strength: f32,
}

fn unit(v: [f32; 3]) -> [f32; 3] {
    Vec3::from(v).normalize().to_array()
}

/// The parameters of a preset.
///
/// The creature faces +Z and its left is +X, so "front-left-above" is positive on all three axes and
/// "behind-right-above" is negative in x and z.
pub fn lighting_params(preset: LightingPreset) -> LightingParams {
    match preset {
        // A character-presentation rig: a warm (about 5200 K) key from front-left-above that clearly
        // dominates, a cool dim fill from the other side (key to fill about 4 to 1), a strong rim from
        // behind-right-above, and low hemisphere ambient: cool sky above, warm bounce from the floor.
        LightingPreset::Studio => LightingParams {
            key_dir: unit([0.60, 0.62, 0.50]),
            key_intensity: 3.2,
            key_color: [1.0, 0.92, 0.80],
            fill_dir: unit([-0.75, 0.15, 0.55]),
            fill_intensity: 0.9,
            fill_color: [0.70, 0.80, 1.0],
            kicker_dir: unit([-0.55, 0.55, -0.65]),
            kicker_intensity: 2.0,
            kicker_color: [1.0, 0.95, 0.88],
            ambient_sky: [0.12, 0.15, 0.21],
            ambient_ground: [0.13, 0.09, 0.06],
            rim_color: [0.90, 0.92, 1.0],
            rim_strength: 0.12,
        },
        LightingPreset::Soft => LightingParams {
            key_dir: unit([0.35, 0.85, 0.40]),
            key_intensity: 1.6,
            key_color: [1.0, 0.97, 0.93],
            fill_dir: unit([-0.60, 0.40, 0.60]),
            fill_intensity: 1.2,
            fill_color: [0.90, 0.93, 1.0],
            kicker_dir: unit([-0.55, 0.55, -0.65]),
            kicker_intensity: 0.6,
            kicker_color: [0.95, 0.97, 1.0],
            ambient_sky: [0.50, 0.53, 0.58],
            ambient_ground: [0.30, 0.29, 0.28],
            rim_color: [0.90, 0.95, 1.0],
            rim_strength: 0.25,
        },
        LightingPreset::Dramatic => LightingParams {
            key_dir: unit([0.85, 0.45, 0.25]),
            key_intensity: 4.5,
            key_color: [1.0, 0.90, 0.78],
            fill_dir: unit([-0.60, 0.10, 0.50]),
            fill_intensity: 0.15,
            fill_color: [0.60, 0.70, 1.0],
            kicker_dir: unit([-0.55, 0.55, -0.65]),
            kicker_intensity: 0.0,
            kicker_color: [0.0, 0.0, 0.0],
            ambient_sky: [0.07, 0.08, 0.10],
            ambient_ground: [0.04, 0.04, 0.04],
            rim_color: [0.70, 0.85, 1.0],
            rim_strength: 0.9,
        },
        LightingPreset::Flat => LightingParams {
            key_dir: unit([0.0, 1.0, 0.0]),
            key_intensity: 0.0,
            key_color: [1.0, 1.0, 1.0],
            fill_dir: unit([0.0, 0.0, 1.0]),
            fill_intensity: 0.0,
            fill_color: [1.0, 1.0, 1.0],
            kicker_dir: unit([0.0, 0.0, -1.0]),
            kicker_intensity: 0.0,
            kicker_color: [0.0, 0.0, 0.0],
            ambient_sky: [1.0, 1.0, 1.0],
            ambient_ground: [1.0, 1.0, 1.0],
            rim_color: [0.0, 0.0, 0.0],
            rim_strength: 0.0,
        },
        // Neutral light for model sheets: a white, frontal key (so the ramp shading reads the same look
        // as the studio rig, without its rim), a white fill of similar strength, high ambient, no rim.
        LightingPreset::Turnaround => LightingParams {
            key_dir: unit([0.15, 0.55, 0.80]),
            key_intensity: 1.3,
            key_color: [1.0, 1.0, 1.0],
            fill_dir: unit([-0.45, 0.35, 0.60]),
            fill_intensity: 1.0,
            fill_color: [1.0, 1.0, 1.0],
            kicker_dir: unit([-0.55, 0.55, -0.65]),
            kicker_intensity: 0.0,
            kicker_color: [0.0, 0.0, 0.0],
            ambient_sky: [0.42, 0.42, 0.44],
            ambient_ground: [0.34, 0.34, 0.34],
            rim_color: [0.0, 0.0, 0.0],
            rim_strength: 0.0,
        },
    }
}

/// Top and bottom of the studio gradient, as sRGB display values: a neutral blue-grey backdrop whose
/// middle is `#7e7e8d`, the background of the dog benchmark's visual target, a little darker at the
/// top. The floor is the same gradient, so it melts into it.
pub const STUDIO_TOP: [f32; 3] = [0.455, 0.460, 0.520];
pub const STUDIO_BOTTOM: [f32; 3] = [0.535, 0.535, 0.595];

/// Top and bottom colours (sRGB display values) a background draws with.
pub fn background_gradient(background: Background) -> ([f32; 3], [f32; 3]) {
    match background {
        Background::Studio => (STUDIO_TOP, STUDIO_BOTTOM),
        Background::Solid(c) => (c, c),
        Background::Transparent => ([0.0; 3], [0.0; 3]),
    }
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// View-projection of the key light: an orthographic frustum fitted to the bounding sphere of the
/// frame bounds, looking along the light direction.
pub fn light_view_proj(key_dir: [f32; 3], bounds: ([f32; 3], [f32; 3])) -> Mat4 {
    let lo = Vec3::from(bounds.0);
    let hi = Vec3::from(bounds.1);
    let center = (lo + hi) * 0.5;
    let radius = bounds_corners(bounds).iter().map(|c| (Vec3::from(*c) - center).length()).fold(0.01f32, f32::max);
    let dir = Vec3::from(key_dir).normalize_or_zero();
    let dir = if dir == Vec3::ZERO { Vec3::Y } else { dir };
    let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
    let eye = center + dir * (radius * 2.0);
    let view = glam::camera::rh::view::look_at_mat4(eye, center, up);
    let e = radius * 1.1;
    let proj = glam::camera::rh::proj::directx::orthographic(-e, e, -e, e, radius * 0.5, radius * 3.5);
    proj * view
}
