//! Shared helpers for the GPU tests: the renderer, a hand-built skinned asset and image utilities.

#![allow(dead_code)]

use glam::{Mat4, Vec3};
use std::sync::{Mutex, MutexGuard, OnceLock};
use thrum_gen_core::{BakedTextures, Bone, JointDef, JointKind, MeshData, MeshPart, RigData, TextureImage, Tissue, Transform};
use thrum_gen_render::{CreatureGpuInput, CreatureHandle, RenderPassKind, Renderer, SceneCreature, SceneRequest};

static RENDERER: OnceLock<Result<Mutex<Renderer>, String>> = OnceLock::new();

/// The shared headless renderer. A missing Vulkan adapter is a loud failure, never a skip.
pub fn gpu() -> MutexGuard<'static, Renderer> {
    let cell = RENDERER.get_or_init(|| match Renderer::new_headless() {
        Ok(renderer) => Ok(Mutex::new(renderer)),
        Err(e) => Err(format!("GPU TEST BLOCKED: {}", serde_json::to_string(&e).unwrap_or_else(|_| e.to_string()))),
    });
    match cell {
        Ok(mutex) => mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
        Err(message) => panic!("{message}"),
    }
}

// ----------------------------------------------------------------------- asset

pub const SIDES: usize = 8;
pub const RADIUS: f32 = 0.1;
pub const TOP: f32 = 0.7;
/// The eye part: a small sphere standing out of the column's front, skinned to bone B.
pub const EYE_CENTER: [f32; 3] = [0.0, 0.55, 0.11];
pub const EYE_RADIUS: f32 = 0.04;
const EYE_LON: u32 = 12;
const EYE_LAT: u32 = 8;
/// Zone indices of the fixture: the column's lower and upper regions, and the eye.
pub const ZONE_FOOT: u16 = 0;
pub const ZONE_BACK: u16 = 1;
pub const ZONE_EYE: u16 = 2;

pub struct TestAsset {
    pub mesh: MeshData,
    pub textures: BakedTextures,
    pub rig: RigData,
}

impl TestAsset {
    pub fn input(&self) -> CreatureGpuInput<'_> {
        CreatureGpuInput { mesh: &self.mesh, textures: &self.textures, rig: &self.rig }
    }
}

fn bone(id: &str, parent: Option<u32>, origin: [f32; 3], length: f32) -> Bone {
    let bind_world = Mat4::from_translation(Vec3::from(origin));
    Bone {
        id: id.to_string(),
        parent,
        node: String::new(),
        role: "spine".to_string(),
        joint: JointDef { role: "spine".to_string(), kind: JointKind::Ball, min_deg: [-90.0; 3], max_deg: [90.0; 3] },
        bind_local: Transform { translation: origin, ..Transform::IDENTITY },
        bind_world: bind_world.to_cols_array(),
        inverse_bind: bind_world.inverse().to_cols_array(),
        length,
    }
}

/// Root at the origin, bone A from (0, 0.1, 0) up 0.3, bone B continuing from (0, 0.4, 0) up 0.3.
pub fn test_rig() -> RigData {
    RigData { bones: vec![bone("root", None, [0.0, 0.0, 0.0], 0.1), bone("a", Some(0), [0.0, 0.1, 0.0], 0.3), bone("b", Some(1), [0.0, 0.4, 0.0], 0.3)] }
}

struct Ring {
    y: f32,
    joints: [u16; 4],
    weights: [f32; 4],
    region: u16,
    tissue: u8,
    zone: u16,
}

/// An eight-sided column standing on y = 0, 0.2 m wide and 0.7 m tall. Rings, bottom to top:
/// A-only region 0 at 0 and 0.25; a coincident A-only region 1 ring at 0.25; a half-A half-B
/// region 1 ring at the joint (0.4); B-only region 1 rings at 0.55 and 0.7. Every triangle has all
/// three vertices in one region, so the Id pass has exactly two colours.
///
/// Region 0 is keratin in zone `ZONE_FOOT`, region 1 is soft tissue in zone `ZONE_BACK`, and the
/// flow runs up the column. A second connected component, a sphere of tissue `Eye` in zone
/// `ZONE_EYE` and region 1, is appended and listed in `MeshData::parts`.
pub fn test_mesh() -> MeshData {
    let a = ([1u16, 0, 0, 0], [1.0f32, 0.0, 0.0, 0.0]);
    let b = ([2u16, 0, 0, 0], [1.0f32, 0.0, 0.0, 0.0]);
    let ab = ([1u16, 2, 0, 0], [0.5f32, 0.5, 0.0, 0.0]);
    let (hard, soft) = (Tissue::Keratin.index(), Tissue::Soft.index());
    let rings = [
        Ring { y: 0.0, joints: a.0, weights: a.1, region: 0, tissue: hard, zone: ZONE_FOOT },
        Ring { y: 0.25, joints: a.0, weights: a.1, region: 0, tissue: hard, zone: ZONE_FOOT },
        Ring { y: 0.25, joints: a.0, weights: a.1, region: 1, tissue: soft, zone: ZONE_BACK },
        Ring { y: 0.4, joints: ab.0, weights: ab.1, region: 1, tissue: soft, zone: ZONE_BACK },
        Ring { y: 0.55, joints: b.0, weights: b.1, region: 1, tissue: soft, zone: ZONE_BACK },
        Ring { y: TOP, joints: b.0, weights: b.1, region: 1, tissue: soft, zone: ZONE_BACK },
    ];
    let mut mesh = MeshData {
        region_names: vec!["lower".to_string(), "upper".to_string()],
        zone_names: vec!["foot".to_string(), "back".to_string(), "eye".to_string()],
        ..Default::default()
    };

    let push = |mesh: &mut MeshData, p: [f32; 3], n: [f32; 3], t: [f32; 4], uv: [f32; 2], ring: &Ring| -> u32 {
        mesh.positions.push(p);
        mesh.normals.push(n);
        mesh.tangents.push(t);
        mesh.uvs.push(uv);
        mesh.regions.push(ring.region);
        mesh.region_t.push(p[1] / TOP);
        mesh.joints.push(ring.joints);
        mesh.weights.push(ring.weights);
        mesh.tissue.push(ring.tissue);
        mesh.zones.push(ring.zone);
        mesh.flow.push([0.0, 1.0, 0.0]);
        (mesh.positions.len() - 1) as u32
    };

    // Side rings: SIDES + 1 vertices each so the texture seam has its own column.
    let mut ring_first = Vec::new();
    for ring in &rings {
        ring_first.push(mesh.positions.len() as u32);
        for k in 0..=SIDES {
            let theta = std::f32::consts::TAU * k as f32 / SIDES as f32;
            let (s, c) = theta.sin_cos();
            push(&mut mesh, [RADIUS * s, ring.y, RADIUS * c], [s, 0.0, c], [c, 0.0, -s, 1.0], [k as f32 / SIDES as f32, 1.0 - ring.y / TOP], ring);
        }
    }
    // Bands between rings of the same region group: (0,1), (2,3), (3,4), (4,5).
    for (lo, hi) in [(0usize, 1usize), (2, 3), (3, 4), (4, 5)] {
        for k in 0..SIDES as u32 {
            let (a, b) = (ring_first[lo] + k, ring_first[lo] + k + 1);
            let (c, d) = (ring_first[hi] + k + 1, ring_first[hi] + k);
            mesh.indices.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
    // Caps with their own normals.
    for (ring, up) in [(&rings[0], false), (&rings[5], true)] {
        let ny = if up { 1.0 } else { -1.0 };
        let centre = push(&mut mesh, [0.0, ring.y, 0.0], [0.0, ny, 0.0], [1.0, 0.0, 0.0, 1.0], [0.5, 0.5], ring);
        let first = mesh.positions.len() as u32;
        for k in 0..=SIDES {
            let theta = std::f32::consts::TAU * k as f32 / SIDES as f32;
            let (s, c) = theta.sin_cos();
            push(&mut mesh, [RADIUS * s, ring.y, RADIUS * c], [0.0, ny, 0.0], [1.0, 0.0, 0.0, 1.0], [0.5 + 0.5 * s, 0.5 + 0.5 * c], ring);
        }
        for k in 0..SIDES as u32 {
            if up {
                mesh.indices.extend_from_slice(&[centre, first + k, first + k + 1]);
            } else {
                mesh.indices.extend_from_slice(&[centre, first + k + 1, first + k]);
            }
        }
    }
    append_eye(&mut mesh);
    mesh
}

/// The eye component: an outward-wound UV sphere without degenerate triangles at the poles.
fn append_eye(mesh: &mut MeshData) {
    let first_vertex = mesh.positions.len() as u32;
    let first_index = mesh.indices.len() as u32;
    for i in 0..=EYE_LAT {
        let phi = std::f32::consts::PI * i as f32 / EYE_LAT as f32;
        let (sp, cp) = phi.sin_cos();
        for j in 0..=EYE_LON {
            let theta = std::f32::consts::TAU * j as f32 / EYE_LON as f32;
            let (st, ct) = theta.sin_cos();
            let n = [sp * ct, cp, sp * st];
            let p = [EYE_CENTER[0] + EYE_RADIUS * n[0], EYE_CENTER[1] + EYE_RADIUS * n[1], EYE_CENTER[2] + EYE_RADIUS * n[2]];
            mesh.positions.push(p);
            mesh.normals.push(n);
            mesh.tangents.push([-st, 0.0, ct, 1.0]);
            // Inside the red upper half of the base colour texture.
            mesh.uvs.push([0.1 + 0.3 * j as f32 / EYE_LON as f32, 0.1 + 0.3 * i as f32 / EYE_LAT as f32]);
            mesh.regions.push(1);
            mesh.region_t.push(p[1] / TOP);
            mesh.joints.push([2, 0, 0, 0]);
            mesh.weights.push([1.0, 0.0, 0.0, 0.0]);
            mesh.tissue.push(Tissue::Eye.index());
            mesh.zones.push(ZONE_EYE);
            mesh.flow.push([0.0, 0.0, 1.0]);
        }
    }
    let at = |i: u32, j: u32| first_vertex + i * (EYE_LON + 1) + j;
    for i in 0..EYE_LAT {
        for j in 0..EYE_LON {
            if i != 0 {
                mesh.indices.extend_from_slice(&[at(i, j), at(i, j + 1), at(i + 1, j)]);
            }
            if i != EYE_LAT - 1 {
                mesh.indices.extend_from_slice(&[at(i, j + 1), at(i + 1, j + 1), at(i + 1, j)]);
            }
        }
    }
    mesh.parts.push(MeshPart {
        name: "head:eyeball".to_string(),
        bone: "b".to_string(),
        first_vertex,
        vertex_count: mesh.positions.len() as u32 - first_vertex,
        first_index,
        index_count: mesh.indices.len() as u32 - first_index,
    });
}

/// 16x16 textures: the upper half of the image (the upper half of the column) is red, the lower
/// half blue. Metallic-roughness is fully rough, non-metallic.
pub fn test_textures() -> BakedTextures {
    let mut base = TextureImage::new(16, 16);
    let mut mr = TextureImage::new(16, 16);
    for y in 0..16usize {
        for x in 0..16usize {
            let i = (y * 16 + x) * 4;
            let colour = if y < 8 { [200, 60, 40, 255] } else { [40, 90, 200, 255] };
            base.rgba[i..i + 4].copy_from_slice(&colour);
            mr.rgba[i..i + 4].copy_from_slice(&[0, 160, 0, 255]);
        }
    }
    BakedTextures { base_color: base, metallic_roughness: mr, normal: ripple_normal(), ..BakedTextures::default() }
}

/// A 16x16 tangent-space normal map of vertical stripes: two texels tilted +0.6 along the tangent,
/// two tilted -0.6, repeating. Clearly not flat.
pub fn ripple_normal() -> TextureImage {
    let mut img = TextureImage::new(16, 16);
    let encode = |v: f32| ((v * 0.5 + 0.5) * 255.0).round() as u8;
    for y in 0..16usize {
        for x in 0..16usize {
            let tilt = if (x / 2) % 2 == 0 { 0.6f32 } else { -0.6 };
            let z = (1.0 - tilt * tilt).sqrt();
            let i = (y * 16 + x) * 4;
            img.rgba[i..i + 4].copy_from_slice(&[encode(tilt), 128, encode(z), 255]);
        }
    }
    img
}

/// The fixture textures without a normal map (the renderer substitutes a flat one).
pub fn flat_textures() -> BakedTextures {
    BakedTextures { normal: TextureImage::default(), ..test_textures() }
}

pub fn test_asset() -> TestAsset {
    TestAsset { mesh: test_mesh(), textures: test_textures(), rig: test_rig() }
}

/// Skin matrices of the three bones with bone B rotated `degrees` about X around its joint.
pub fn skin_with_b_rotated(degrees: f32) -> Vec<[f32; 16]> {
    let pivot = Vec3::new(0.0, 0.4, 0.0);
    let b = Mat4::from_translation(pivot) * Mat4::from_rotation_x(degrees.to_radians()) * Mat4::from_translation(-pivot);
    vec![Mat4::IDENTITY.to_cols_array(), Mat4::IDENTITY.to_cols_array(), b.to_cols_array()]
}

/// A scene with one creature in its bind pose.
pub fn scene(handle: CreatureHandle, pass: RenderPassKind, width: u32, height: u32) -> SceneRequest {
    SceneRequest { creatures: vec![SceneCreature::new(handle)], width, height, pass, ..Default::default() }
}

// ---------------------------------------------------------------------- images

pub fn pixel(img: &TextureImage, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * img.width + x) * 4) as usize;
    [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2], img.rgba[i + 3]]
}

pub fn pixels(img: &TextureImage) -> impl Iterator<Item = [u8; 4]> + '_ {
    img.rgba.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]])
}

/// Largest per-channel RGB distance between two pixels.
pub fn channel_distance(a: [u8; 4], b: [u8; 3]) -> u8 {
    (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0)
}

/// The fixture with one flat base colour and no normal map.
pub fn uniform_textures(rgb: [u8; 3]) -> BakedTextures {
    let mut textures = flat_textures();
    for texel in textures.base_color.rgba.chunks_exact_mut(4) {
        texel[..3].copy_from_slice(&rgb);
    }
    textures
}
