//! Mesh conversion: generator vertices to Thrum vertices, skinning remapped to Thrum bones.

use crate::BridgeError;
use thrum_core::mesh::{SkinnedMesh, Vertex, KIND_BODY};
use thrum_gen_core::{MeshData, RigData};

/// Maximum influences per vertex, as glTF and Thrum's vertex layout allow.
const INFLUENCES: usize = 4;

/// Convert a generator mesh to Thrum's skinned mesh. `skeleton_bone_ids` is the Thrum bone list
/// (one Ontogen bone id per Thrum bone index); joints are remapped through it by id.
pub fn bridge_mesh(mesh: &MeshData, skeleton_bone_ids: &[String], rig: &RigData) -> Result<SkinnedMesh, BridgeError> {
    let n = mesh.positions.len();
    check_len("normals", mesh.normals.len(), n)?;
    check_len("tangents", mesh.tangents.len(), n)?;
    check_len("uvs", mesh.uvs.len(), n)?;
    check_len("regions", mesh.regions.len(), n)?;
    check_len("region_t", mesh.region_t.len(), n)?;
    check_len("joints", mesh.joints.len(), n)?;
    check_len("weights", mesh.weights.len(), n)?;

    // Rig bone index to Thrum bone index, by id.
    let remap: Vec<Option<u16>> = rig.bones.iter().map(|b| skeleton_bone_ids.iter().position(|id| *id == b.id).map(|i| i as u16)).collect();
    let mut vertices = Vec::with_capacity(n);
    for i in 0..n {
        let (joints, weights) = skin_of(mesh, i, &remap, rig.bones.len())?;
        vertices.push(Vertex {
            pos: mesh.positions[i],
            normal: mesh.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
            color: [1.0, 1.0, 1.0, 0.8],
            weights,
            aux: [0.0; 4],
            joints,
            kind: KIND_BODY,
            uv: mesh.uvs.get(i).copied().unwrap_or([0.0; 2]),
            tangent: mesh.tangents.get(i).copied().unwrap_or([1.0, 0.0, 0.0, 1.0]),
        });
    }

    if let Some(&bad) = mesh.indices.iter().find(|&&ix| ix as usize >= n) {
        return Err(BridgeError::IndexOutOfRange(bad));
    }

    // Parts are the anatomy regions; a mesh without region names gets one part.
    let parts = if mesh.region_names.is_empty() { vec!["body".to_string()] } else { mesh.region_names.clone() };
    let last_part = (parts.len() - 1) as u16;
    let vertex_part = mesh.regions.iter().map(|&r| r.min(last_part)).collect::<Vec<u16>>();
    let vertex_part = if vertex_part.is_empty() { vec![0; n] } else { vertex_part };
    let vertex_u = if mesh.region_t.is_empty() { vec![0.0; n] } else { mesh.region_t.clone() };

    Ok(SkinnedMesh { vertices, indices: mesh.indices.clone(), parts, vertex_part, vertex_u })
}

fn check_len(attr: &'static str, got: usize, want: usize) -> Result<(), BridgeError> {
    if got == 0 || got == want {
        Ok(())
    } else {
        Err(BridgeError::AttributeLength { attr, got, want })
    }
}

/// Joints and weights of vertex `i`: at most four influences with zero weights dropped and the
/// rest renormalised. A vertex with no usable influence is bound rigidly to the root.
fn skin_of(mesh: &MeshData, i: usize, remap: &[Option<u16>], bones: usize) -> Result<([u16; 4], [f32; 4]), BridgeError> {
    let mut influences: Vec<(u16, f32)> = Vec::with_capacity(INFLUENCES);
    if let (Some(joints), Some(weights)) = (mesh.joints.get(i), mesh.weights.get(i)) {
        for k in 0..INFLUENCES {
            let w = weights[k];
            if w <= 0.0 {
                continue;
            }
            let j = joints[k] as usize;
            let mapped = remap.get(j).copied().flatten().ok_or(BridgeError::JointOutOfRange { vertex: i, joint: j, bones })?;
            influences.push((mapped, w));
        }
    }
    let sum: f32 = influences.iter().map(|(_, w)| w).sum();
    let mut joints = [0u16; 4];
    let mut weights = [0.0f32; 4];
    if sum <= 0.0 {
        weights[0] = 1.0;
        return Ok((joints, weights));
    }
    for (k, (j, w)) in influences.iter().enumerate() {
        joints[k] = *j;
        weights[k] = w / sum;
    }
    Ok((joints, weights))
}
