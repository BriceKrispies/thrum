//! Anchor resolution on node surfaces, anchor migration and the topology hash.

use crate::geom::{radii_at, section_f, section_radius, segment_frame, segment_length, shape_at, v3};
use thrum_gen_core::{hash_bytes, AnatomyGraph, AnchorCoord, AnchorStatus, ContentHash, FeatureAnchor};

/// A surface coordinate resolved against a compiled graph.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedAnchor {
    /// Model-space position.
    pub position: [f32; 3],
    /// Outward unit normal of the tube surface at that angle.
    pub normal: [f32; 3],
    pub node_index: usize,
    pub segment_index: usize,
}

/// Resolve `coord` on node `node`.
///
/// `t` runs `0..1` along the chain by arc length; `angle` is in turns around the
/// bone axis, starting at the segment's local +Z toward local +X; `depth` is `0`
/// on the axis and `1` on the shaped tube surface (docs/geometry.md, "Cross-sections"). `None` when the node does
/// not exist or has no segments.
pub fn resolve_anchor(graph: &AnatomyGraph, node: &str, coord: &AnchorCoord) -> Option<ResolvedAnchor> {
    let node_index = graph.node_index(node)?;
    let n = &graph.nodes[node_index];
    if n.segments.is_empty() {
        return None;
    }
    let total: f32 = n.segments.iter().map(segment_length).sum();
    let target = coord.t.to_f32().clamp(0.0, 1.0) * total;
    let last = n.segments.len() - 1;
    let mut cum = 0.0;
    let mut segment_index = last;
    let mut s = 1.0;
    for (i, seg) in n.segments.iter().enumerate() {
        let l = segment_length(seg);
        if target <= cum + l || i == last {
            segment_index = i;
            s = if l > 0.0 { ((target - cum) / l).clamp(0.0, 1.0) } else { 0.0 };
            break;
        }
        cum += l;
    }
    let seg = &n.segments[segment_index];
    let frame = segment_frame(seg);
    let axis = v3(seg.start).lerp(v3(seg.end), s);
    let turn = coord.angle.to_f32() * std::f32::consts::TAU;
    let (sn, cs) = turn.sin_cos();
    let w = frame.z * cs + frame.x * sn;
    let r = radii_at(seg, s);
    let sh = shape_at(seg, s);
    let radius = section_radius(r, &sh, sn, cs);
    let position = axis + w * (radius * coord.depth.to_f32());
    // Outward normal: gradient of the section's implicit function at the surface point.
    let (px, pz) = (radius * sn, radius * cs);
    let h = 1e-3 * radius.max(1e-6);
    let gx = section_f(r, &sh, px + h, pz) - section_f(r, &sh, px - h, pz);
    let gz = section_f(r, &sh, px, pz + h) - section_f(r, &sh, px, pz - h);
    let normal = crate::geom::normalize_or(frame.x * gx + frame.z * gz, w);
    Some(ResolvedAnchor { position: position.to_array(), normal: normal.to_array(), node_index, segment_index })
}

/// Recompute anchor status against `graph`: anchors on missing nodes become
/// `Orphaned`; all others are returned unchanged.
pub fn migrate_anchors(graph: &AnatomyGraph, anchors: &[FeatureAnchor]) -> Vec<FeatureAnchor> {
    anchors
        .iter()
        .map(|a| {
            let mut a = a.clone();
            if graph.node(&a.node).is_none() {
                a.status = AnchorStatus::Orphaned;
            }
            a
        })
        .collect()
}

/// Hash of node ids, parent ids and segment ids in graph order. Dimensions do
/// not contribute, so it changes only when topology changes.
pub fn topology_hash(graph: &AnatomyGraph) -> ContentHash {
    let mut bytes = Vec::new();
    for n in &graph.nodes {
        bytes.extend_from_slice(n.id.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(n.parent.as_deref().unwrap_or("").as_bytes());
        for s in &n.segments {
            bytes.push(0);
            bytes.extend_from_slice(s.id.as_bytes());
        }
        bytes.push(b'\n');
    }
    hash_bytes(&bytes)
}
