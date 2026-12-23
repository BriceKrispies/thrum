//! Renderable, skinnable surface data produced by meshing and consumed by rendering,
//! export and reference analysis.
use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

/// Surface class of a vertex; drives shading.
pub const KIND_BODY: u32 = 0;
pub const KIND_EYE: u32 = 1;
pub const KIND_GLOSS: u32 = 2;

/// GPU vertex. 108 bytes, tightly packed with 4-byte alignment.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable, Serialize, Deserialize)]
pub struct Vertex {
    /// Rest-pose position in model space.
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// Linear RGB albedo; alpha carries roughness.
    pub color: [f32; 4],
    pub weights: [f32; 4],
    /// Eyes: unit direction from the eye centre in the socket frame (xyz) and the eye
    /// index (w). Unused for other surfaces.
    pub aux: [f32; 4],
    pub joints: [u16; 4],
    pub kind: u32,
    /// Texture coordinates; zero for creatures shaded from vertex colours.
    pub uv: [f32; 2],
    /// Tangent (xyz) and handedness (w), glTF convention; used with normal maps.
    pub tangent: [f32; 4],
}

/// One meshed creature surface with skinning and semantic labels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkinnedMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Part instance names; `vertex_part` indexes into this.
    pub parts: Vec<String>,
    /// Semantic owner of each vertex.
    pub vertex_part: Vec<u16>,
    /// Position along the owning part's axis, 0 at its root to 1 at its tip.
    pub vertex_u: Vec<f32>,
}

impl SkinnedMesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn bounds(&self) -> (glam::Vec3, glam::Vec3) {
        let mut lo = glam::Vec3::splat(f32::MAX);
        let mut hi = glam::Vec3::splat(f32::MIN);
        for v in &self.vertices {
            let p = glam::Vec3::from(v.pos);
            lo = lo.min(p);
            hi = hi.max(p);
        }
        (lo, hi)
    }

    /// Append another mesh (indices are rebased; part tables are merged by name).
    pub fn append(&mut self, other: &SkinnedMesh) {
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&other.vertices);
        self.indices.extend(other.indices.iter().map(|i| i + base));
        for (vp, vu) in other.vertex_part.iter().zip(&other.vertex_u) {
            let name = &other.parts[*vp as usize];
            let ix = match self.parts.iter().position(|p| p == name) {
                Some(i) => i,
                None => {
                    self.parts.push(name.clone());
                    self.parts.len() - 1
                }
            };
            self.vertex_part.push(ix as u16);
            self.vertex_u.push(*vu);
        }
    }
}

pub fn srgb_to_linear(c: [f32; 3]) -> [f32; 3] {
    let f = |x: f32| {
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    [f(c[0]), f(c[1]), f(c[2])]
}

pub fn linear_to_srgb(c: [f32; 3]) -> [f32; 3] {
    let f = |x: f32| {
        if x <= 0.003_130_8 {
            x * 12.92
        } else {
            1.055 * x.max(0.0).powf(1.0 / 2.4) - 0.055
        }
    };
    [f(c[0]), f(c[1]), f(c[2])]
}
