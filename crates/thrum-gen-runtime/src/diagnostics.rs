//! Diagnostic geometry derived from the anatomy graph: the volumes and
//! landmarks drawn by the `masses` render pass, and ground-contact points.

use thrum_gen_core::{AnatomyGraph, Tissue};
use thrum_gen_render::DebugVolume;

type V = [f32; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V) -> V {
    let l = dot(a, a).sqrt();
    if l > 1e-9 {
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// Display colour of a tissue in the masses view (linear RGBA).
pub fn tissue_rgba(t: Tissue, alpha: f32) -> [f32; 4] {
    let c = match t {
        Tissue::Soft | Tissue::Fur => [0.72, 0.70, 0.66],
        Tissue::Muscle => [0.80, 0.30, 0.28],
        Tissue::Fat => [0.95, 0.85, 0.45],
        Tissue::Bone => [0.92, 0.92, 0.86],
        Tissue::Keratin => [0.45, 0.36, 0.26],
        Tissue::Pad => [0.25, 0.22, 0.24],
        Tissue::Cartilage => [0.55, 0.75, 0.85],
        Tissue::Membrane => [0.40, 0.70, 0.60],
        Tissue::Eye => [0.15, 0.25, 0.70],
    };
    [c[0], c[1], c[2], alpha]
}

/// Volumes and landmark points for the `masses` pass: every segment as an
/// ellipsoid of its mean section, every mass as its own ellipsoid coloured by tissue.
pub fn debug_volumes(graph: &AnatomyGraph) -> (Vec<DebugVolume>, Vec<(V, V)>) {
    let mut volumes = Vec::new();
    for node in &graph.nodes {
        for seg in &node.segments {
            let d = sub(seg.end, seg.start);
            let len = dot(d, d).sqrt();
            let y = norm(d);
            let up = sub(seg.up, [y[0] * dot(seg.up, y), y[1] * dot(seg.up, y), y[2] * dot(seg.up, y)]);
            let z = if dot(up, up) > 1e-8 { norm(up) } else { norm(cross(y, [1.0, 0.0, 0.0])) };
            let x = norm(cross(y, z));
            let rx = 0.5 * (seg.radii_start[0] + seg.radii_end[0]);
            let rz = 0.5 * (seg.radii_start[1] + seg.radii_end[1]);
            let center = [0.5 * (seg.start[0] + seg.end[0]), 0.5 * (seg.start[1] + seg.end[1]), 0.5 * (seg.start[2] + seg.end[2])];
            volumes.push(DebugVolume {
                center,
                axes: [x, y, z],
                radii: [rx.max(0.002), (0.5 * len).max(0.002), rz.max(0.002)],
                color: tissue_rgba(Tissue::Bone, 0.55),
            });
        }
        for blob in &node.blobs {
            if blob.subtract {
                continue;
            }
            let alpha = if blob.bind2.is_some() { 0.6 } else { 0.42 };
            volumes.push(DebugVolume { center: blob.center, axes: blob.axes, radii: blob.radii, color: tissue_rgba(blob.tissue, alpha) });
        }
        for part in &node.parts {
            volumes.push(DebugVolume { center: part.center, axes: part.axes, radii: part.size, color: tissue_rgba(part.tissue, 0.9) });
        }
    }
    let points = graph.landmarks.values().map(|l| (l.position, [1.0, 0.85, 0.1])).collect();
    (volumes, points)
}

/// Ground-contact points: the `foot` anchor of every supporting limb.
pub fn contact_points(graph: &AnatomyGraph) -> Vec<V> {
    graph.nodes.iter().filter(|n| n.role.starts_with("locomotion.")).filter_map(|n| n.anchors.get("foot").map(|a| a.position)).collect()
}

/// Ground-contact points of a posed creature: the `foot` anchor of every supporting limb carried by
/// the pose (`skin` are the skinning matrices of the pose), keeping only feet that are on the ground.
/// A foot counts as on the ground within 4 % of the creature's height (at least 5 mm). In the bind
/// pose every supporting foot is returned.
pub fn posed_contact_points(graph: &AnatomyGraph, rig: &thrum_gen_core::RigData, skin: &[[f32; 16]]) -> Vec<V> {
    let limit = (0.04 * graph.bounds_max[1]).max(0.005);
    let mut out = Vec::new();
    for node in graph.nodes.iter().filter(|n| n.role.starts_with("locomotion.")) {
        let Some(anchor) = node.anchors.get("foot") else { continue };
        let segment = (anchor.segment as usize).min(node.segments.len().saturating_sub(1));
        let moved = node.segments.get(segment).and_then(|s| rig.bone_index(&s.id)).and_then(|i| skin.get(i)).map(|m| {
            let p = anchor.position;
            [m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12], m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13], m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14]]
        });
        let position = moved.unwrap_or(anchor.position);
        if position[1] <= limit {
            out.push(position);
        }
    }
    out
}
