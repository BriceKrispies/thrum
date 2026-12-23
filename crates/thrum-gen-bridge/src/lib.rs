//! Converts a generated creature (Ontogen's anatomy graph, bind mesh and rig) into Thrum's
//! skeleton and skinned mesh, so that Thrum's motor, renderer and exporter can use it.
//!
//! Both sides share one frame: right-handed, +Y up, +Z forward, +X the creature's left, metres.
//! Generator bone frames already have +Y running from each joint along the bone to its tip
//! (`thrum-gen-rig/src/build.rs`, `segment_frame`), so rest frames carry over unchanged.

mod mesh;
mod skeleton;

use glam::Vec3;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use thrum_core::mesh::SkinnedMesh;
use thrum_core::skeleton::Side;
use thrum_core::skeleton::Skeleton;
use thrum_gen_core::{AnatomyGraph, MeshData, RigData};

pub use mesh::bridge_mesh;
pub use skeleton::bridge_skeleton;

/// A generated creature in Thrum's types.
#[derive(Clone, Debug, PartialEq)]
pub struct Bridged {
    pub mesh: SkinnedMesh,
    pub skeleton: Skeleton,
    pub face: FaceControls,
    /// Ontogen bone id for each Thrum bone index.
    pub bone_ids: Vec<String>,
    /// Anything approximated or dropped in the conversion, in plain words.
    pub notes: Vec<String>,
}

/// Bones that articulate the face, by Thrum bone index.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FaceControls {
    pub eyes: Vec<FaceEye>,
    pub brows: Vec<FaceBone>,
    pub muzzle: Option<usize>,
    pub jaw: Option<usize>,
}

/// One eye with its optional eyelids.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaceEye {
    pub side: Side,
    /// Thrum bone index of the eye bone (its +Y is the gaze).
    pub eye: usize,
    pub upper_lid: Option<usize>,
    pub lower_lid: Option<usize>,
    /// Eyeball centre in model space at rest.
    pub center: Vec3,
    /// Outward resting gaze in model space.
    pub forward: Vec3,
    /// Up direction of the eye in model space, perpendicular to `forward`.
    pub up: Vec3,
    pub radius: f32,
}

/// A single face bone (brow) on one side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaceBone {
    pub side: Side,
    pub bone: usize,
}

/// Why a conversion failed. Legless and otherwise unusual bodies are not errors.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum BridgeError {
    #[error("the rig has no bones")]
    NoBones,
    #[error("rig bone `{0}` is not a segment of the anatomy graph")]
    UnknownBone(String),
    #[error("rig bone `{bone}` has parent index {parent}, which does not precede it")]
    ParentOrder { bone: String, parent: usize },
    #[error("mesh attribute `{attr}` has {got} entries for {want} vertices")]
    AttributeLength { attr: &'static str, got: usize, want: usize },
    #[error("vertex {vertex} is skinned to rig bone {joint}, but the rig has {bones} bones")]
    JointOutOfRange { vertex: usize, joint: usize, bones: usize },
    #[error("rig bone `{0}` is missing from the skeleton's bone list")]
    BoneNotInSkeleton(String),
    #[error("triangle index {0} is outside the vertex range")]
    IndexOutOfRange(u32),
    #[error("converted skeleton is invalid: {0}")]
    InvalidSkeleton(String),
}

/// Convert an anatomy graph, its bind mesh and its rig into Thrum's types.
///
/// Leg contacts are placed on the lowest mesh vertex, which is the ground the mesh stands on.
pub fn bridge(graph: &AnatomyGraph, mesh: &MeshData, rig: &RigData) -> Result<Bridged, BridgeError> {
    let (mut skeleton, face, mut notes) = bridge_skeleton(graph, rig)?;
    let bone_ids: Vec<String> = rig.bones.iter().map(|b| b.id.clone()).collect();
    let skinned = bridge_mesh(mesh, &bone_ids, rig)?;

    let ground = skinned.vertices.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
    if ground.is_finite() {
        skeleton::set_ground(&mut skeleton, ground);
        if skeleton.chains.iter().any(|c| c.kind == thrum_core::skeleton::ChainKind::Leg) {
            notes.push(format!("leg contacts sit on the lowest mesh vertex (y = {ground:.4} m)"));
        }
    }
    skeleton.check().map_err(BridgeError::InvalidSkeleton)?;

    notes.push("vertex colours are white and roughness 0.8, since generated creatures are textured".to_string());
    notes.push(
        "per-vertex tissue, material zones, flow, morph targets and named vertex groups are not carried over; eyes are textured geometry (kind body)"
            .to_string(),
    );
    Ok(Bridged { mesh: skinned, skeleton, face, bone_ids, notes })
}
