//! Round-trip comparison between an original creature and its re-imported GLB.
use crate::export::Clip;
use crate::import::ImportedAsset;
use serde::Serialize;
use std::collections::BTreeMap;
use thrum_core::glam::{Quat, Vec3};
use thrum_core::math::Xf;
use thrum_core::mesh::SkinnedMesh;
use thrum_core::skeleton::Skeleton;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tolerance {
    pub position: f32,
    pub rest_translation: f32,
    pub rest_rotation_deg: f32,
    pub weight: f32,
    pub clip_rotation_deg: f32,
}

impl Default for Tolerance {
    fn default() -> Self {
        Self { position: 1e-4, rest_translation: 1e-4, rest_rotation_deg: 0.05, weight: 2e-2, clip_rotation_deg: 0.5 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RoundTripReport {
    pub ok: bool,
    pub vertex_count: (usize, usize),
    pub triangle_count: (usize, usize),
    /// Nearest-vertex matching when counts differ, index-wise when equal.
    pub max_position_error: f32,
    /// Max abs difference of the axis-aligned bounds.
    pub bounds_error: f32,
    pub bones_missing: Vec<String>,
    pub bones_extra: Vec<String>,
    /// Bones whose parent name differs.
    pub hierarchy_mismatches: Vec<String>,
    pub max_rest_translation_error: f32,
    pub max_rest_rotation_error_deg: f32,
    /// Per matched vertex, comparing weight per bone name.
    pub max_weight_error: f32,
    pub clips_missing: Vec<String>,
    pub max_clip_rotation_error_deg: f32,
    pub notes: Vec<String>,
}

fn nearest_matches(a: &[[f32; 3]], b: &[[f32; 3]]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..b.len()).collect();
    order.sort_by(|x, y| b[*x][0].total_cmp(&b[*y][0]));
    a.iter()
        .map(|p| {
            if b.is_empty() {
                return 0;
            }
            let start = order.partition_point(|i| b[*i][0] < p[0]);
            let mut best = (f32::MAX, 0usize);
            let d2 = |q: &[f32; 3]| (Vec3::from(*q) - Vec3::from(*p)).length_squared();
            // sorted by x: scan outward each way until the x gap alone exceeds the best distance
            let mut visit = |i: usize| -> bool {
                let q = &b[order[i]];
                let dx = q[0] - p[0];
                if dx * dx > best.0 {
                    return false;
                }
                let d = d2(q);
                if d < best.0 {
                    best = (d, order[i]);
                }
                true
            };
            for i in start..order.len() {
                if !visit(i) {
                    break;
                }
            }
            for i in (0..start).rev() {
                if !visit(i) {
                    break;
                }
            }
            best.1
        })
        .collect()
}

fn weights_by_name(mesh: &SkinnedMesh, skel: &Skeleton, v: usize) -> BTreeMap<String, f32> {
    let vert = &mesh.vertices[v];
    let mut out = BTreeMap::new();
    for k in 0..4 {
        if vert.weights[k] > 0.0 {
            let name = skel.bones.get(vert.joints[k] as usize).map_or_else(|| format!("#{}", vert.joints[k]), |b| b.name.clone());
            *out.entry(name).or_insert(0.0) += vert.weights[k];
        }
    }
    out
}

fn angle_deg(a: Quat, b: Quat) -> f32 {
    a.normalize().angle_between(b.normalize()).to_degrees()
}

/// Sample a clip's local transform of one bone at time `t` (clamped to the clip).
fn sample(clip: &Clip, t: f32, bone: usize) -> Option<Xf> {
    let last = clip.poses.len().checked_sub(1)?;
    let f = (t / clip.dt).clamp(0.0, last as f32);
    let i0 = f.floor() as usize;
    let i1 = (i0 + 1).min(last);
    let a = f - i0 as f32;
    let x = clip.poses[i0].local.get(bone)?;
    let y = clip.poses[i1].local.get(bone)?;
    Some(Xf::new(x.t.lerp(y.t, a), x.r.normalize().slerp(y.r.normalize(), a)))
}

/// Compare an original asset against what came back from [`crate::import_glb`].
pub fn compare(mesh: &SkinnedMesh, skeleton: &Skeleton, clips: &[Clip], imported: &ImportedAsset, tol: &Tolerance) -> RoundTripReport {
    let mut notes = Vec::new();
    let im = &imported.mesh;
    let pa: Vec<[f32; 3]> = mesh.vertices.iter().map(|v| v.pos).collect();
    let pb: Vec<[f32; 3]> = im.vertices.iter().map(|v| v.pos).collect();

    let dist = |a: &[f32; 3], b: &[f32; 3]| (Vec3::from(*a) - Vec3::from(*b)).length();
    let mut matched: Vec<usize>;
    let mut max_position_error;
    if pa.len() == pb.len() {
        matched = (0..pa.len()).collect();
        max_position_error = pa.iter().zip(&pb).map(|(a, b)| dist(a, b)).fold(0.0, f32::max);
        if max_position_error > tol.position {
            // exporters may reorder vertices even when the count is unchanged
            let alt = nearest_matches(&pa, &pb);
            let alt_err = pa.iter().zip(&alt).map(|(a, j)| dist(a, &pb[*j])).fold(0.0, f32::max);
            if alt_err < max_position_error {
                notes.push("vertices were reordered; matched by nearest position".to_string());
                matched = alt;
                max_position_error = alt_err;
            }
        }
    } else if pb.is_empty() {
        matched = Vec::new();
        max_position_error = f32::INFINITY;
    } else {
        notes.push(format!("vertex counts differ ({} vs {}); matched by nearest position", pa.len(), pb.len()));
        matched = nearest_matches(&pa, &pb);
        max_position_error = pa.iter().zip(&matched).map(|(a, j)| dist(a, &pb[*j])).fold(0.0, f32::max);
    }

    let (alo, ahi) = mesh.bounds();
    let (blo, bhi) = im.bounds();
    let bounds_error =
        if im.vertices.is_empty() || mesh.vertices.is_empty() { f32::INFINITY } else { (alo - blo).abs().max_element().max((ahi - bhi).abs().max_element()) };

    // skeleton
    let mut bones_missing = Vec::new();
    let mut bones_extra = Vec::new();
    let mut hierarchy_mismatches = Vec::new();
    let mut max_t: f32 = 0.0;
    let mut max_r: f32 = 0.0;
    let mut bone_map: BTreeMap<usize, usize> = BTreeMap::new();
    match &imported.skeleton {
        Some(isk) => {
            let wa = skeleton.rest_pose().world(skeleton);
            let wb = isk.rest_pose().world(isk);
            for (i, b) in skeleton.bones.iter().enumerate() {
                match isk.bone_index(&b.name) {
                    None => bones_missing.push(b.name.clone()),
                    Some(j) => {
                        bone_map.insert(i, j);
                        let pa_name = b.parent.map(|p| skeleton.bones[p as usize].name.as_str());
                        let pb_name = isk.bones[j].parent.map(|p| isk.bones[p as usize].name.as_str());
                        if pa_name != pb_name {
                            hierarchy_mismatches.push(b.name.clone());
                        }
                        max_t = max_t.max((wa[i].t - wb[j].t).length());
                        max_r = max_r.max(angle_deg(wa[i].r, wb[j].r));
                    }
                }
            }
            for b in &isk.bones {
                if skeleton.bone_index(&b.name).is_none() {
                    bones_extra.push(b.name.clone());
                }
            }
        }
        None => {
            bones_missing = skeleton.bones.iter().map(|b| b.name.clone()).collect();
            if !skeleton.bones.is_empty() {
                notes.push("imported asset has no skeleton".to_string());
            }
        }
    }

    // weights
    let mut max_weight_error: f32 = 0.0;
    if let Some(isk) = &imported.skeleton {
        for (i, j) in matched.iter().enumerate() {
            let a = weights_by_name(mesh, skeleton, i);
            let b = weights_by_name(im, isk, *j);
            for name in a.keys().chain(b.keys()) {
                let d = (a.get(name).copied().unwrap_or(0.0) - b.get(name).copied().unwrap_or(0.0)).abs();
                max_weight_error = max_weight_error.max(d);
            }
        }
    } else if !mesh.vertices.is_empty() {
        max_weight_error = 1.0;
    }

    // clips
    let mut clips_missing = Vec::new();
    let mut max_clip: f32 = 0.0;
    for c in clips {
        let Some(ic) = imported.clips.iter().find(|x| x.name == c.name) else {
            clips_missing.push(c.name.clone());
            continue;
        };
        if ic.poses.len() != c.poses.len() {
            notes.push(format!("clip `{}`: {} frames became {}", c.name, c.poses.len(), ic.poses.len()));
        }
        for (f, pose) in c.poses.iter().enumerate() {
            let t = f as f32 * c.dt;
            for (i, j) in &bone_map {
                if let (Some(x), Some(y)) = (pose.local.get(*i), sample(ic, t, *j)) {
                    max_clip = max_clip.max(angle_deg(x.r, y.r));
                }
            }
        }
    }

    let tri = (mesh.triangle_count(), im.triangle_count());
    let ok = max_position_error <= tol.position
        && bounds_error <= tol.position
        && bones_missing.is_empty()
        && hierarchy_mismatches.is_empty()
        && max_t <= tol.rest_translation
        && max_r <= tol.rest_rotation_deg
        && max_weight_error <= tol.weight
        && clips_missing.is_empty()
        && max_clip <= tol.clip_rotation_deg
        && (tri.0 == tri.1 || pa.len() != pb.len());
    RoundTripReport {
        ok,
        vertex_count: (pa.len(), pb.len()),
        triangle_count: tri,
        max_position_error,
        bounds_error,
        bones_missing,
        bones_extra,
        hierarchy_mismatches,
        max_rest_translation_error: max_t,
        max_rest_rotation_error_deg: max_r,
        max_weight_error,
        clips_missing,
        max_clip_rotation_error_deg: max_clip,
        notes,
    }
}
