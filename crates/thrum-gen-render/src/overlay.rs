//! CPU-built overlay geometry: skeleton lines, joint dots and joint axes, in world space.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};

/// Length of the joint axis overlay lines, in metres.
pub const AXIS_LENGTH: f32 = 0.03;
/// Half-size of a joint dot, in metres.
pub const DOT_RADIUS: f32 = 0.008;
/// Radius of a foot contact disc, in metres.
pub const CONTACT_RADIUS: f32 = 0.03;
/// Height above the ground plane at which contact discs are drawn, in metres.
pub const CONTACT_HEIGHT: f32 = 0.004;
/// Segments of a contact disc.
pub const CONTACT_SEGMENTS: usize = 24;

/// Position and display-referred colour of one overlay vertex.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct LineVertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
}

pub const OVERLAY_ATTRIBUTES: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];

/// Line-list and triangle-list vertices accumulated for one frame.
#[derive(Default, Debug)]
pub struct OverlayGeometry {
    pub lines: Vec<LineVertex>,
    pub tris: Vec<LineVertex>,
    /// Triangles that are depth tested against the scene (contact discs).
    pub depth_tris: Vec<LineVertex>,
}

const BONE_COLOR: [f32; 4] = [1.0, 0.85, 0.25, 1.0];
const DOT_COLOR: [f32; 4] = [1.0, 0.55, 0.1, 1.0];
const HIGHLIGHT_COLOR: [f32; 4] = [1.0, 0.15, 0.15, 1.0];
const CONTACT_FILL: [f32; 4] = [0.15, 0.90, 0.45, 0.9];
const CONTACT_RING: [f32; 4] = [0.02, 0.18, 0.08, 0.9];
const AXIS_COLORS: [[f32; 4]; 3] = [[1.0, 0.2, 0.2, 1.0], [0.2, 0.9, 0.2, 1.0], [0.3, 0.45, 1.0, 1.0]];

fn line(geo: &mut OverlayGeometry, a: Vec3, b: Vec3, color: [f32; 4]) {
    geo.lines.push(LineVertex { position: a.to_array(), color });
    geo.lines.push(LineVertex { position: b.to_array(), color });
}

fn quad(geo: &mut OverlayGeometry, center: Vec3, right: Vec3, up: Vec3, color: [f32; 4]) {
    let c = |sx: f32, sy: f32| LineVertex { position: (center + right * sx + up * sy).to_array(), color };
    let (a, b, d, e) = (c(-1.0, -1.0), c(1.0, -1.0), c(1.0, 1.0), c(-1.0, 1.0));
    geo.tris.extend_from_slice(&[a, b, d, a, d, e]);
}

/// World-space origin of every bone: column 3 of `bone_world` transformed by `model`.
fn bone_origins(bone_world: &[Mat4], model: &Mat4) -> Vec<Vec3> {
    bone_world.iter().map(|m| model.transform_point3(m.w_axis.truncate())).collect()
}

/// Bone-to-parent lines and a camera-facing dot at every joint. `right` and `up` are the camera's
/// image axes in world space. The highlighted bone is drawn in red.
pub fn build_skeleton(geo: &mut OverlayGeometry, bone_world: &[Mat4], parents: &[Option<u32>], model: &Mat4, highlight: Option<u32>, right: Vec3, up: Vec3) {
    let origins = bone_origins(bone_world, model);
    for (i, origin) in origins.iter().enumerate() {
        let hot = highlight == Some(i as u32);
        if let Some(Some(parent)) = parents.get(i) {
            if let Some(p) = origins.get(*parent as usize) {
                line(geo, *origin, *p, if hot { HIGHLIGHT_COLOR } else { BONE_COLOR });
            }
        }
        quad(geo, *origin, right * DOT_RADIUS, up * DOT_RADIUS, if hot { HIGHLIGHT_COLOR } else { DOT_COLOR });
    }
}

fn disc(geo: &mut OverlayGeometry, center: Vec3, radius: f32, color: [f32; 4]) {
    let at = |k: usize| {
        let a = std::f32::consts::TAU * k as f32 / CONTACT_SEGMENTS as f32;
        LineVertex { position: [center.x + radius * a.cos(), center.y, center.z + radius * a.sin()], color }
    };
    let c = LineVertex { position: center.to_array(), color };
    for k in 0..CONTACT_SEGMENTS {
        geo.depth_tris.extend_from_slice(&[c, at(k), at(k + 1)]);
    }
}

/// A flat disc with a dark rim on the ground plane under every contact point. The points are
/// model-space; `model` places them in the world. Only their ground-plane position is used.
pub fn build_contacts(geo: &mut OverlayGeometry, points: &[[f32; 3]], model: &Mat4) {
    for p in points {
        let w = model.transform_point3(Vec3::from(*p));
        let center = Vec3::new(w.x, CONTACT_HEIGHT, w.z);
        disc(geo, center, CONTACT_RADIUS * 1.3, CONTACT_RING);
        disc(geo, center, CONTACT_RADIUS, CONTACT_FILL);
    }
}

/// Three short lines per bone along its local X (red), Y (green) and Z (blue) axes.
pub fn build_axes(geo: &mut OverlayGeometry, bone_world: &[Mat4], model: &Mat4) {
    for m in bone_world {
        let origin = model.transform_point3(m.w_axis.truncate());
        for (axis, color) in [m.x_axis, m.y_axis, m.z_axis].into_iter().zip(AXIS_COLORS) {
            let dir = model.transform_vector3(axis.truncate()).normalize_or_zero();
            line(geo, origin, origin + dir * AXIS_LENGTH, color);
        }
    }
}
