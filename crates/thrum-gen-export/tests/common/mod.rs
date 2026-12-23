#![allow(dead_code)]
//! Hand-built inputs shared by the integration tests: a three-bone chain, a closed square tube
//! skinned to it, two clips and small textures.

use serde_json::{json, Value};
use std::path::PathBuf;
use thrum_gen_core::{AnimationClip, BakedTextures, Bone, JointDef, JointKind, MaterialDescriptor, MeshData, Pose, RigData, TextureImage, Transform};

pub struct Fixture {
    pub mesh: MeshData,
    pub rig: RigData,
    pub clips: Vec<AnimationClip>,
    pub textures: BakedTextures,
    pub material: MaterialDescriptor,
    pub extras: Value,
}

pub const BONE_IDS: [&str; 3] = ["root", "spine/0", "spine/1"];

fn translation_matrix(y: f32) -> [f32; 16] {
    [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, y, 0.0, 1.0]
}

fn rig() -> RigData {
    let bones = (0..3)
        .map(|i| Bone {
            id: BONE_IDS[i].to_string(),
            parent: if i == 0 { None } else { Some(i as u32 - 1) },
            node: if i == 0 { String::new() } else { "spine".to_string() },
            role: if i == 0 { "root".to_string() } else { "spine".to_string() },
            joint: JointDef { role: "spine".into(), kind: JointKind::Ball, min_deg: [-45.0; 3], max_deg: [45.0; 3] },
            bind_local: Transform { translation: [0.0, if i == 0 { 0.0 } else { 1.0 }, 0.0], ..Transform::IDENTITY },
            bind_world: translation_matrix(i as f32),
            inverse_bind: translation_matrix(-(i as f32)),
            length: 1.0,
        })
        .collect();
    RigData { bones }
}

/// Square tube: three rings of four vertices at y = 0, 1, 2 plus a cap centre at each end.
fn mesh() -> MeshData {
    let mut m = MeshData::default();
    let ring = [(1.0f32, 0.0f32), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)];
    for r in 0..3u16 {
        for (k, (c, s)) in ring.iter().enumerate() {
            m.positions.push([0.5 * c, r as f32, 0.5 * s]);
            m.normals.push([*c, 0.0, *s]);
            m.tangents.push([0.0, 1.0, 0.0, 1.0]);
            m.uvs.push([k as f32 / 4.0, r as f32 / 2.0]);
            let (j, w) = match r {
                0 => ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
                1 => ([0, 1, 0, 0], [0.5, 0.5, 0.0, 0.0]),
                _ => ([1, 2, 0, 0], [0.25, 0.75, 0.0, 0.0]),
            };
            m.joints.push(j);
            m.weights.push(w);
        }
    }
    for (pos, normal, joint) in [([0.0, 0.0, 0.0], [0.0, -1.0, 0.0], 0u16), ([0.0, 2.0, 0.0], [0.0, 1.0, 0.0], 2)] {
        m.positions.push(pos);
        m.normals.push(normal);
        m.tangents.push([1.0, 0.0, 0.0, 1.0]);
        m.uvs.push([0.5, 0.0]);
        m.joints.push([joint, 0, 0, 0]);
        m.weights.push([1.0, 0.0, 0.0, 0.0]);
    }
    for r in 0..2u32 {
        for k in 0..4u32 {
            let k1 = (k + 1) % 4;
            let (a0, a1, b0, b1) = (r * 4 + k, r * 4 + k1, (r + 1) * 4 + k, (r + 1) * 4 + k1);
            m.indices.extend_from_slice(&[a0, b1, a1, a0, b0, b1]);
        }
    }
    for k in 0..4u32 {
        let k1 = (k + 1) % 4;
        m.indices.extend_from_slice(&[12, k, k1]);
        m.indices.extend_from_slice(&[13, 8 + k1, 8 + k]);
    }
    m
}

fn pose(angle: f32) -> Pose {
    let half = angle / 2.0;
    let mut locals = vec![Transform::IDENTITY; 3];
    locals[1].translation = [0.0, 1.0, 0.0];
    locals[1].rotation = [0.0, 0.0, half.sin(), half.cos()];
    locals[2].translation = [0.0, 1.0, 0.0];
    Pose { locals, morphs: Default::default() }
}

fn texture(seed: usize) -> TextureImage {
    let rgba = (0..8 * 8 * 4).map(|i| ((i * 37 + seed * 11 + 5) % 256) as u8).collect();
    TextureImage { width: 8, height: 8, rgba }
}

pub fn fixture() -> Fixture {
    Fixture {
        mesh: mesh(),
        rig: rig(),
        clips: vec![
            AnimationClip { name: "wave".into(), fps: 30.0, looping: true, frames: (0..10).map(|f| pose(f as f32 * 0.1)).collect() },
            AnimationClip { name: "still".into(), fps: 30.0, looping: false, frames: (0..4).map(|_| pose(0.0)).collect() },
        ],
        textures: BakedTextures { base_color: texture(1), metallic_roughness: texture(2), normal: TextureImage::default(), ..BakedTextures::default() },
        material: MaterialDescriptor::default(),
        extras: json!({ "creature_id": "cr-test", "stage": "adult" }),
    }
}

/// Container builder for hand-written GLBs.
pub fn container(json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut j = serde_json::to_vec(json).unwrap();
    while j.len() % 4 != 0 {
        j.push(b' ');
    }
    let mut b = bin.to_vec();
    while b.len() % 4 != 0 {
        b.push(0);
    }
    let total = 12 + 8 + j.len() + 8 + b.len();
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&j);
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&b);
    out
}

/// Split a GLB written by `write_glb` into its JSON document and binary chunk.
pub fn split(glb: &[u8]) -> (Value, Vec<u8>) {
    let jlen = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let json: Value = serde_json::from_slice(&glb[20..20 + jlen]).unwrap();
    let bstart = 20 + jlen + 8;
    (json, glb[bstart..].to_vec())
}

/// Byte offset into the BIN chunk of the first element of accessor `acc`.
pub fn accessor_offset(json: &Value, acc: usize) -> usize {
    let a = &json["accessors"][acc];
    let view = &json["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
    view["byteOffset"].as_u64().unwrap_or(0) as usize + a["byteOffset"].as_u64().unwrap_or(0) as usize
}

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!("thrum-gen-export-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
