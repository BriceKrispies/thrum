//! Bone construction from the anatomy graph.

use crate::v3;
use glam::{Mat3, Mat4, Quat, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, Bone, JointDef, JointKind, OntogenError, Result, RigData, Segment, Transform};

/// Segments shorter than this cannot define a bone frame.
const MIN_BONE_LENGTH: f32 = 1e-5;

/// `up` made perpendicular to `y`, or `None` when it is (nearly) parallel or zero.
fn perpendicular(up: Vec3, y: Vec3) -> Option<Vec3> {
    let up_len = up.length();
    if up_len.is_nan() || up_len <= 1e-6 {
        return None;
    }
    let c = up - y * up.dot(y);
    let c_len = c.length();
    if c_len > 1e-3 * up_len {
        Some(c / c_len)
    } else {
        None
    }
}

/// Deterministic substitute for `up`: the world axis least aligned with `y`,
/// made perpendicular to it. Ties go to X, then Y.
fn fallback_perpendicular(y: Vec3) -> Vec3 {
    let a = y.abs();
    let axis = if a.x <= a.y && a.x <= a.z {
        Vec3::X
    } else if a.y <= a.z {
        Vec3::Y
    } else {
        Vec3::Z
    };
    (axis - y * axis.dot(y)).normalize()
}

/// Bind frame of a segment: origin at `start`, +Y along the segment, +Z from `up`, +X = Y x Z.
/// Returns the origin, the rotation and the segment length.
fn segment_frame(seg: &Segment) -> (Vec3, Quat, f32) {
    let start = v3(seg.start);
    let d = v3(seg.end) - start;
    let length = d.length();
    let y = if length.is_finite() && length > 0.0 { d / length } else { Vec3::Y };
    let z = perpendicular(v3(seg.up), y).unwrap_or_else(|| fallback_perpendicular(y));
    let x = y.cross(z).normalize();
    let q = Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize();
    (start, q, length)
}

/// Build the skeleton: bone 0 is `root`, then one bone per anatomy segment in
/// node order and chain order, so parents always precede children.
pub fn build_rig(graph: &AnatomyGraph) -> Result<RigData> {
    let total: usize = graph.nodes.iter().map(|n| n.segments.len()).sum();
    if total == 0 {
        return Err(OntogenError::new("rig.empty_graph", "the anatomy graph has no segments to build bones from")
            .hint("compile an anatomy graph with at least one node that has a segment"));
    }

    let mut bones: Vec<Bone> = Vec::with_capacity(total + 1);
    let mut frames: Vec<(Vec3, Quat)> = Vec::with_capacity(total + 1);
    let mut index: BTreeMap<String, u32> = BTreeMap::new();

    bones.push(Bone {
        id: "root".to_string(),
        parent: None,
        node: String::new(),
        role: "root".to_string(),
        joint: JointDef { role: "root".to_string(), kind: JointKind::Fixed, min_deg: [0.0; 3], max_deg: [0.0; 3] },
        bind_local: Transform::IDENTITY,
        bind_world: Mat4::IDENTITY.to_cols_array(),
        inverse_bind: Mat4::IDENTITY.to_cols_array(),
        length: 0.0,
    });
    frames.push((Vec3::ZERO, Quat::IDENTITY));
    index.insert("root".to_string(), 0);

    for node in &graph.nodes {
        let mut previous: Option<u32> = None;
        for seg in &node.segments {
            let (origin, rot, length) = segment_frame(seg);
            if length.is_nan() || length < MIN_BONE_LENGTH {
                return Err(OntogenError::new(
                    "rig.degenerate_segment",
                    format!("segment `{}` has length {length}, below the {MIN_BONE_LENGTH} m minimum", seg.id),
                )
                .subject(seg.id.clone())
                .hint("a segment needs distinct start and end points to define a bone axis"));
            }
            if index.contains_key(&seg.id) {
                return Err(OntogenError::new("rig.duplicate_bone", format!("bone id `{}` appears more than once", seg.id))
                    .subject(seg.id.clone())
                    .hint("segment ids must be unique across the anatomy graph and different from `root`"));
            }
            let missing = |parent: &str| {
                OntogenError::new("rig.missing_parent_bone", format!("node `{}` hangs from bone `{parent}`, which does not exist", node.id))
                    .subjects([node.id.clone(), parent.to_string()])
                    .hint("the node's `parent_segment` must name a segment of an earlier node")
            };
            let parent = match previous {
                Some(p) => p,
                None => match (&node.parent, &node.parent_segment) {
                    (None, _) => 0,
                    (Some(_), Some(ps)) => *index.get(ps).ok_or_else(|| missing(ps))?,
                    (Some(_), None) => return Err(missing("<no parent_segment>")),
                },
            };

            let (parent_origin, parent_rot) = frames[parent as usize];
            let parent_inv = parent_rot.inverse();
            let local_t = parent_inv * (origin - parent_origin);
            let local_q = (parent_inv * rot).normalize();
            let inv = rot.inverse();

            let id = bones.len() as u32;
            bones.push(Bone {
                id: seg.id.clone(),
                parent: Some(parent),
                node: node.id.clone(),
                role: seg.joint.role.clone(),
                joint: seg.joint.clone(),
                bind_local: Transform { translation: local_t.to_array(), rotation: local_q.to_array(), scale: [1.0; 3] },
                bind_world: Mat4::from_rotation_translation(rot, origin).to_cols_array(),
                inverse_bind: Mat4::from_rotation_translation(inv, -(inv * origin)).to_cols_array(),
                length,
            });
            frames.push((origin, rot));
            index.insert(seg.id.clone(), id);
            previous = Some(id);
        }
    }
    Ok(RigData { bones })
}
