//! Automatic skin weights derived from the anatomy graph.
//!
//! A vertex is only ever influenced by the bones of its own node, by the bone
//! its node hangs from (near the node's root), and by the first bone of child
//! nodes rooted near it. Masses that span a joint (bridges) add the two bones
//! they are bound to, the jaw shares weight along the lip line, and brow masses
//! pull on the brow bones. Analytic parts are rigid, except lofts and clumps, which are
//! skinned along their node's own bone chain or, without one, like the body surface beneath them. Distance alone never
//! selects a bone, so a vertex can not pick up weight from an unrelated
//! neighbouring limb.

use crate::v3;
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, MeshData, OntogenError, PartKind, Result, RigData, StructureKind, Tissue};

/// Joint blend half-width as a multiple of the local tube radius, before the `(1 - stiffness)` scale.
const BLEND_K: f32 = 2.2;
/// Largest fraction of the shorter adjoining segment a joint blend half-width may take.
const MAX_HALF_FRACTION: f32 = 0.5;
/// Nodes at or above this stiffness follow one bone per segment.
const RIGID_STIFFNESS: f32 = 0.75;
/// Scale of the root blend region for rigid nodes.
const RIGID_ROOT_FACTOR: f32 = 0.3;
/// Weights at or below this are dropped.
const WEIGHT_EPS: f32 = 1e-6;
/// A mass reaches this far beyond its ellipsoid, as a multiple of its radii.
const MASS_REACH: f32 = 1.25;
/// Inside this multiple of its radii a mass has full influence; it falls off smoothly to `MASS_REACH`.
const MASS_CORE: f32 = 0.5;
/// Largest share of a jaw-region vertex on the head bones along the lip line.
const LIP_SHARE: f32 = 0.3;
/// Largest share of a head-region vertex on the jaw where it lies inside the jaw tube.
const JAW_SEAM_SHARE: f32 = 0.3;

/// Blend plane between two consecutive segments of a chain.
struct Joint {
    point: Vec3,
    /// Unit normal pointing from the earlier segment toward the later one.
    normal: Vec3,
    /// Half-width of the blend along `normal`; zero is a hard switch.
    half: f32,
}

/// Where a node meets the bone it hangs from.
struct Junction {
    root: Vec3,
    /// Origin of the node's own blend plane: `root` moved back along `dir` by the
    /// extent of the node's rounded root cap, so the cap belongs to the node's first bone.
    plane_root: Vec3,
    dir: Vec3,
    half: f32,
    /// Radius around `root` within which the node influences its parent's vertices.
    radial: f32,
    parent_bone: usize,
}

struct NodeInfo {
    bones: Vec<usize>,
    joints: Vec<Joint>,
    junction: Option<Junction>,
    /// False for eyes and eyelids: their parts are separate components and must not drag the skin around them.
    pulls_parent: bool,
}

/// A mass bound to two bones: vertices inside it blend between them.
struct Bridge {
    regions: [usize; 2],
    /// Bone of the owning node's segment, then the bone of the `bind2` segment.
    bones: [usize; 2],
    centre: Vec3,
    axes: [Vec3; 3],
    radii: [f32; 3],
    /// Nearest point of the first bone's axis to the mass centre.
    pa: Vec3,
    /// Vector from `pa` to the nearest point of the second bone's axis.
    d: Vec3,
    /// Position of the centre along `d`, kept away from the ends.
    t_c: f32,
    /// Share on the second bone at the centre.
    weight: f32,
}

/// A brow mass: head vertices inside it follow the brow bone.
struct ChildMass {
    parent: usize,
    bone: usize,
    centre: Vec3,
    axes: [Vec3; 3],
    radii: [f32; 3],
}

/// Jaw geometry for the lip line and the seam on the head.
struct Jaw {
    node: usize,
    parent: usize,
    bone: usize,
    start: Vec3,
    end: Vec3,
    radii_start: [f32; 2],
    radii_end: [f32; 2],
    x: Vec3,
    y: Vec3,
    z: Vec3,
    /// Axes of the parent node's segments.
    parent_axes: Vec<(Vec3, Vec3)>,
}

struct Context {
    infos: Vec<NodeInfo>,
    kids: Vec<Vec<usize>>,
    bridges: Vec<Bridge>,
    child_masses: Vec<ChildMass>,
    jaws: Vec<Jaw>,
}

fn smooth(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Share of the later side of a blend plane for a signed distance `d` past it.
fn share(d: f32, half: f32) -> f32 {
    if half <= 0.0 {
        if d >= 0.0 {
            1.0
        } else {
            0.0
        }
    } else {
        smooth((d + half) / (2.0 * half))
    }
}

fn prepare(rig: &RigData, graph: &AnatomyGraph) -> Result<Vec<NodeInfo>> {
    graph
        .nodes
        .iter()
        .map(|node| {
            let rigid = node.stiffness >= RIGID_STIFFNESS;
            let softness = 1.0 - node.stiffness.clamp(0.0, 1.0);
            let mismatch = |bone: &str| {
                OntogenError::new("skin.rig_mismatch", format!("the rig has no bone `{bone}` required by node `{}`", node.id))
                    .subjects([node.id.clone(), bone.to_string()])
                    .hint("build the rig from the same anatomy graph that is used for skinning")
            };
            let mut bones = Vec::with_capacity(node.segments.len());
            for seg in &node.segments {
                bones.push(rig.bone_index(&seg.id).ok_or_else(|| mismatch(&seg.id))?);
            }
            let dirs: Vec<Vec3> = node.segments.iter().map(|s| (v3(s.end) - v3(s.start)).normalize_or_zero()).collect();
            let mean_radius = |r: [f32; 2]| 0.5 * (r[0] + r[1]);

            let mut joints = Vec::new();
            for (segs, d) in node.segments.windows(2).zip(dirs.windows(2)) {
                let radius = 0.5 * (mean_radius(segs[0].radii_end) + mean_radius(segs[1].radii_start));
                let shorter = (v3(segs[0].end) - v3(segs[0].start)).length().min((v3(segs[1].end) - v3(segs[1].start)).length());
                let half = if rigid { 0.0 } else { (BLEND_K * radius * softness).min(MAX_HALF_FRACTION * shorter).max(0.0) };
                let bis = d[0] + d[1];
                let normal = if bis.length() > 1e-6 { bis.normalize() } else { d[1] };
                joints.push(Joint { point: v3(segs[0].end), normal, half });
            }

            let junction = match (&node.parent_segment, node.segments.first()) {
                (Some(ps), Some(first)) => {
                    let parent_bone = rig.bone_index(ps).ok_or_else(|| mismatch(ps))?;
                    let root_radius = first.radii_start[0].max(first.radii_start[1]);
                    let full = node.blend.max(0.0) + root_radius;
                    let half = (if rigid { RIGID_ROOT_FACTOR * full } else { full }).max(1e-4);
                    let cap = (first.radii_start[0].max(0.0) * first.radii_start[1].max(0.0)).sqrt();
                    Some(Junction {
                        root: v3(first.start),
                        plane_root: v3(first.start) - dirs[0] * cap,
                        dir: dirs[0],
                        half,
                        radial: root_radius + half,
                        parent_bone,
                    })
                }
                _ => None,
            };
            let pulls_parent = !matches!(node.kind, StructureKind::Eye | StructureKind::Eyelid);
            Ok(NodeInfo { bones, joints, junction, pulls_parent })
        })
        .collect()
}

fn nearest_on_segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b - a;
    let l2 = ab.length_squared();
    if l2 <= 1e-12 {
        return a;
    }
    a + ab * ((p - a).dot(ab) / l2).clamp(0.0, 1.0)
}

/// Normalised distance of `p` from a mass centre: 1 on the ellipsoid surface.
fn ellipsoid_q(p: Vec3, centre: Vec3, axes: &[Vec3; 3], radii: &[f32; 3]) -> f32 {
    let d = p - centre;
    let mut sum = 0.0;
    for k in 0..3 {
        let c = d.dot(axes[k]) / radii[k].max(1e-6);
        sum += c * c;
    }
    sum.sqrt()
}

/// Influence of a mass at normalised distance `q`: one in the core, zero past the reach.
fn mass_falloff(q: f32) -> f32 {
    1.0 - smooth((q - MASS_CORE) / (MASS_REACH - MASS_CORE))
}

fn seg_axis(graph: &AnatomyGraph, node: usize, segment: u32) -> Option<(Vec3, Vec3)> {
    graph.nodes.get(node)?.segments.get(segment as usize).map(|s| (v3(s.start), v3(s.end)))
}

fn mass_error(node: &str, what: String) -> OntogenError {
    OntogenError::new("skin.rig_mismatch", what)
        .subjects([node.to_string()])
        .hint("a mass must be bound to existing segments of the graph the rig was built from")
}

/// Bridges, brow masses and jaws of the graph, resolved to bone indices.
fn prepare_masses(rig: &RigData, graph: &AnatomyGraph) -> Result<(Vec<Bridge>, Vec<ChildMass>, Vec<Jaw>)> {
    let ids: BTreeMap<&str, usize> = graph.nodes.iter().enumerate().map(|(i, nd)| (nd.id.as_str(), i)).collect();
    let mut bridges = Vec::new();
    let mut child_masses = Vec::new();
    let mut jaws = Vec::new();
    for (ni, node) in graph.nodes.iter().enumerate() {
        for blob in node.blobs.iter().filter(|b| !b.subtract) {
            let axes = [v3(blob.axes[0]), v3(blob.axes[1]), v3(blob.axes[2])];
            let centre = v3(blob.center);
            let Some(own_seg) = node.segments.get(blob.segment as usize) else {
                return Err(mass_error(&node.id, format!("mass `{}` of node `{}` names segment {}, which does not exist", blob.name, node.id, blob.segment)));
            };
            let own = (v3(own_seg.start), v3(own_seg.end));
            let own_bone = rig
                .bone_index(&own_seg.id)
                .ok_or_else(|| mass_error(&node.id, format!("the rig has no bone `{}` required by node `{}`", own_seg.id, node.id)))?;
            if let Some(b2) = &blob.bind2 {
                let nb = *ids
                    .get(b2.node.as_str())
                    .ok_or_else(|| mass_error(&node.id, format!("mass `{}` of node `{}` is bound to unknown node `{}`", blob.name, node.id, b2.node)))?;
                let other = seg_axis(graph, nb, b2.segment).ok_or_else(|| {
                    mass_error(
                        &node.id,
                        format!("mass `{}` of node `{}` is bound to segment {} of `{}`, which does not exist", blob.name, node.id, b2.segment, b2.node),
                    )
                })?;
                let other_id = &graph.nodes[nb].segments[b2.segment as usize].id;
                let other_bone =
                    rig.bone_index(other_id).ok_or_else(|| mass_error(&node.id, format!("the rig has no bone `{other_id}` required by node `{}`", node.id)))?;
                let pa = nearest_on_segment(centre, own.0, own.1);
                let pb = nearest_on_segment(centre, other.0, other.1);
                let d = pb - pa;
                let l2 = d.length_squared();
                let t_c = if l2 > 1e-8 { ((centre - pa).dot(d) / l2).clamp(0.02, 0.98) } else { 0.5 };
                bridges.push(Bridge {
                    regions: [ni, nb],
                    bones: [own_bone, other_bone],
                    centre,
                    axes,
                    radii: blob.radii,
                    pa,
                    d,
                    t_c,
                    weight: b2.weight.clamp(0.0, 1.0),
                });
            } else if node.kind == StructureKind::Brow {
                if let Some(&parent) = node.parent.as_deref().and_then(|id| ids.get(id)) {
                    child_masses.push(ChildMass { parent, bone: own_bone, centre, axes, radii: blob.radii });
                }
            }
        }
        if node.kind == StructureKind::Jaw {
            if let (Some(&parent), Some(seg)) = (node.parent.as_deref().and_then(|id| ids.get(id)), node.segments.first()) {
                let bone =
                    rig.bone_index(&seg.id).ok_or_else(|| mass_error(&node.id, format!("the rig has no bone `{}` required by node `{}`", seg.id, node.id)))?;
                let m = rig.bones[bone].bind_world;
                jaws.push(Jaw {
                    node: ni,
                    parent,
                    bone,
                    start: v3(seg.start),
                    end: v3(seg.end),
                    radii_start: seg.radii_start,
                    radii_end: seg.radii_end,
                    x: Vec3::new(m[0], m[1], m[2]),
                    y: Vec3::new(m[4], m[5], m[6]),
                    z: Vec3::new(m[8], m[9], m[10]),
                    parent_axes: graph.nodes[parent].segments.iter().map(|s| (v3(s.start), v3(s.end))).collect(),
                });
            }
        }
    }
    Ok((bridges, child_masses, jaws))
}

/// Weights of the bones of one node's chain at point `p`, summing to 1.
fn chain_weights(info: &NodeInfo, p: Vec3) -> Vec<f32> {
    let n = info.bones.len();
    let s: Vec<f32> = info.joints.iter().map(|j| share((p - j.point).dot(j.normal), j.half)).collect();
    let mut w: Vec<f32> = (0..n)
        .map(|k| {
            let before = if k == 0 { 1.0 } else { s[k - 1] };
            let after = if k + 1 == n { 0.0 } else { s[k] };
            (before - after).max(0.0)
        })
        .collect();
    let sum: f32 = w.iter().sum();
    if sum > 1e-9 {
        w.iter_mut().for_each(|x| *x /= sum);
    } else if let Some(first) = w.first_mut() {
        *first = 1.0;
    }
    w
}

/// Index of the largest weight; the earlier segment wins ties.
fn dominant(w: &[f32]) -> usize {
    let mut best = 0;
    for (k, &x) in w.iter().enumerate() {
        if x > w[best] {
            best = k;
        }
    }
    best
}

fn vertex_weights(p: Vec3, node: usize, hard: bool, infos: &[NodeInfo], kids: &[Vec<usize>]) -> BTreeMap<usize, f32> {
    let info = &infos[node];
    let mut own = chain_weights(info, p);
    if hard {
        // Hard tissue follows the one bone of its dominant segment.
        let best = dominant(&own);
        own.iter_mut().enumerate().for_each(|(k, x)| *x = if k == best { 1.0 } else { 0.0 });
    }
    let mut w: BTreeMap<usize, f32> = BTreeMap::new();

    // Blend with the bone this node hangs from.
    let mut scale = 1.0;
    if let Some(j) = &info.junction {
        let to_child = share((p - j.plane_root).dot(j.dir), j.half);
        *w.entry(j.parent_bone).or_insert(0.0) += 1.0 - to_child;
        scale = to_child;
    }
    for (&bone, &weight) in info.bones.iter().zip(&own) {
        *w.entry(bone).or_insert(0.0) += weight * scale;
    }

    // Hand part of the weight on a bone to child nodes rooted near the vertex.
    let before = w.clone();
    let mut moves: Vec<(usize, usize, f32)> = Vec::new();
    for &c in &kids[node] {
        let child = &infos[c];
        if !child.pulls_parent {
            continue;
        }
        let (Some(j), Some(&first)) = (&child.junction, child.bones.first()) else {
            continue;
        };
        if before.get(&j.parent_bone).copied().unwrap_or(0.0) <= 0.0 {
            continue;
        }
        let plane = share((p - j.root).dot(j.dir), j.half);
        let radial = 1.0 - smooth((p - j.root).length() / j.radial);
        let f = plane * radial;
        if f > 0.0 {
            moves.push((j.parent_bone, first, f));
        }
    }
    let mut totals: BTreeMap<usize, f32> = BTreeMap::new();
    for &(from, _, f) in &moves {
        *totals.entry(from).or_insert(0.0) += f;
    }
    for (from, to, f) in moves {
        let total = totals.get(&from).copied().unwrap_or(1.0);
        let f = if total > 1.0 { f / total } else { f };
        let moved = f * before.get(&from).copied().unwrap_or(0.0);
        if let Some(x) = w.get_mut(&from) {
            *x -= moved;
        }
        *w.entry(to).or_insert(0.0) += moved;
    }
    w
}

/// Move `share` of a vertex's weight onto `bone`.
fn shift_to(w: &mut BTreeMap<usize, f32>, bone: usize, share: f32) {
    if share <= 0.0 {
        return;
    }
    w.values_mut().for_each(|x| *x *= 1.0 - share);
    *w.entry(bone).or_insert(0.0) += share;
}

/// Closest point of the jaw axis to `p` and the jaw radii there.
fn jaw_axis_at(j: &Jaw, p: Vec3) -> (Vec3, [f32; 2]) {
    let ab = j.end - j.start;
    let l2 = ab.length_squared();
    let t = if l2 > 1e-12 { ((p - j.start).dot(ab) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let r = [j.radii_start[0] + (j.radii_end[0] - j.radii_start[0]) * t, j.radii_start[1] + (j.radii_end[1] - j.radii_start[1]) * t];
    (j.start + ab * t, [r[0].max(1e-4), r[1].max(1e-4)])
}

/// Jaw-line adjustments: the jaw sheds a little weight to the head along the lip line, and
/// the head takes a little from the jaw where it lies inside the jaw tube.
fn jaw_adjust(w: &mut BTreeMap<usize, f32>, p: Vec3, node: usize, ctx: &Context) {
    for j in &ctx.jaws {
        let (c, r) = jaw_axis_at(j, p);
        if node == j.node {
            let nearest =
                j.parent_axes.iter().map(|(a, b)| nearest_on_segment(c, *a, *b)).min_by(|a, b| (*a - c).length_squared().total_cmp(&(*b - c).length_squared()));
            let Some(q) = nearest else { continue };
            // The lip side of the jaw tube is the side facing the head's axis.
            let u = (q - c).normalize_or_zero();
            let denom = ((u.dot(j.x) / r[0]).powi(2) + (u.dot(j.z) / r[1]).powi(2)).sqrt();
            if u == Vec3::ZERO || denom <= 1e-6 {
                continue;
            }
            let zn = (p - c).dot(u) * denom;
            let lip = LIP_SHARE * smooth((zn - 0.7) / 0.3);
            let info = &ctx.infos[j.parent];
            let best = dominant(&chain_weights(info, p));
            if let Some(&bone) = info.bones.get(best) {
                shift_to(w, bone, lip);
            }
        } else if node == j.parent {
            let v = p - c;
            let rm = 0.5 * (r[0] + r[1]);
            let (a, b, d) = (v.dot(j.x) / r[0], v.dot(j.z) / r[1], v.dot(j.y) / rm);
            let dn = (a * a + b * b + d * d).sqrt();
            shift_to(w, j.bone, JAW_SEAM_SHARE * (1.0 - smooth((dn - 1.0) / 0.5)));
        }
    }
}

/// Soft vertices near masses: brow masses pull the head toward the brow bone and bridge
/// masses blend their two bones in by position along the line joining them.
fn mass_adjust(w: &mut BTreeMap<usize, f32>, p: Vec3, node: usize, ctx: &Context) {
    for m in ctx.child_masses.iter().filter(|m| m.parent == node) {
        shift_to(w, m.bone, mass_falloff(ellipsoid_q(p, m.centre, &m.axes, &m.radii)));
    }
    for b in ctx.bridges.iter().filter(|b| b.regions.contains(&node)) {
        let f = mass_falloff(ellipsoid_q(p, b.centre, &b.axes, &b.radii));
        if f <= 0.0 {
            continue;
        }
        let l2 = b.d.length_squared();
        let wb = if l2 < 1e-8 {
            b.weight
        } else {
            // Position between the two bones, remapped so the mass centre carries `weight`.
            let t = ((p - b.pa).dot(b.d) / l2).clamp(0.0, 1.0);
            if t <= b.t_c {
                b.weight * t / b.t_c
            } else {
                b.weight + (1.0 - b.weight) * (t - b.t_c) / (1.0 - b.t_c)
            }
        };
        w.values_mut().for_each(|x| *x *= 1.0 - f);
        *w.entry(b.bones[0]).or_insert(0.0) += f * (1.0 - wb);
        *w.entry(b.bones[1]).or_insert(0.0) += f * wb;
    }
}

/// Closest point of a polyline to `p` and its arc-length fraction along the polyline.
fn project_on_path(path: &[Vec3], p: Vec3) -> (Vec3, f32) {
    if path.len() < 2 {
        return (path.first().copied().unwrap_or(p), 0.0);
    }
    let total: f32 = path.windows(2).map(|w| (w[1] - w[0]).length()).sum();
    let mut best = (f32::MAX, path[0], 0.0f32);
    let mut cum = 0.0;
    for w in path.windows(2) {
        let len = (w[1] - w[0]).length();
        let q = nearest_on_segment(p, w[0], w[1]);
        let d = (q - p).length_squared();
        if d < best.0 {
            best = (d, q, cum + (q - w[0]).length());
        }
        cum += len;
    }
    (best.1, if total > 1e-9 { (best.2 / total).clamp(0.0, 1.0) } else { 0.0 })
}

/// Weights along a node's own chain at arc-length fraction `t` (of the chain polyline): the two bones whose segment
/// midpoints bracket the position share the weight smoothly.
fn chain_param_weights(graph: &AnatomyGraph, node: usize, bones: &[usize], t: f32) -> BTreeMap<usize, f32> {
    let segs = &graph.nodes[node].segments;
    let lens: Vec<f32> = segs.iter().map(|s| (v3(s.end) - v3(s.start)).length()).collect();
    let total: f32 = lens.iter().sum();
    let mut out = BTreeMap::new();
    if bones.is_empty() {
        return out;
    }
    let s = t.clamp(0.0, 1.0) * total;
    let mut centres = Vec::with_capacity(bones.len());
    let mut cum = 0.0;
    for l in &lens {
        centres.push(cum + 0.5 * l);
        cum += l;
    }
    let n = bones.len().min(centres.len());
    if n == 0 || s <= centres[0] {
        out.insert(bones[0], 1.0);
    } else if s >= centres[n - 1] {
        out.insert(bones[n - 1], 1.0);
    } else {
        let k = (0..n - 1).find(|&k| s < centres[k + 1]).unwrap_or(n - 2);
        let span = (centres[k + 1] - centres[k]).max(1e-9);
        let u = smooth((s - centres[k]) / span);
        out.insert(bones[k], 1.0 - u);
        *out.entry(bones[k + 1]).or_insert(0.0) += u;
    }
    out
}

/// Per-vertex weights for a loft or clump part that bends with its surroundings, or `None` when
/// the part stays rigid on its bone.
fn secondary_weights(
    graph: &AnatomyGraph,
    ctx: &Context,
    node: usize,
    part: &thrum_gen_core::Part,
    positions: &[[f32; 3]],
) -> Option<Vec<BTreeMap<usize, f32>>> {
    if !matches!(part.kind, PartKind::Loft | PartKind::Clump) || part.path.len() < 2 {
        return None;
    }
    let anat = &graph.nodes[node];
    if anat.kind == StructureKind::Horn {
        return None;
    }
    let path: Vec<Vec3> = part.path.iter().map(|q| v3(*q)).collect();
    let info = &ctx.infos[node];
    // Polyline through the node's own segments; the vertex's place along it picks the bones.
    let mut chain: Vec<Vec3> = anat.segments.iter().map(|sg| v3(sg.start)).collect();
    if let Some(last) = anat.segments.last() {
        chain.push(v3(last.end));
    }
    let own_chain = part.kind == PartKind::Loft && info.bones.len() >= 2;
    if !own_chain && (anat.kind == StructureKind::Ear || (info.bones.len() == 1 && anat.parent.is_none())) {
        return None;
    }
    let host = if info.bones.len() >= 2 { node } else { anat.parent.as_deref().and_then(|id| graph.nodes.iter().position(|n| n.id == id)).unwrap_or(node) };
    Some(
        positions
            .iter()
            .map(|pos| {
                if own_chain {
                    let (_, t) = project_on_path(&chain, v3(*pos));
                    chain_param_weights(graph, node, &info.bones, t)
                } else {
                    let (q, _) = project_on_path(&path, v3(*pos));
                    vertex_weights(q, host, false, &ctx.infos, &ctx.kids)
                }
            })
            .collect(),
    )
}

/// Keep the strongest `max_influences` entries, normalised; `fallback` takes all weight when empty.
fn finalize(acc: BTreeMap<usize, f32>, fallback: usize, max_influences: usize) -> ([u16; 4], [f32; 4]) {
    let mut list: Vec<(usize, f32)> = acc.into_iter().filter(|&(_, w)| w > WEIGHT_EPS).collect();
    list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    list.truncate(max_influences);
    if list.is_empty() {
        list.push((fallback, 1.0));
    }
    let sum: f32 = list.iter().map(|x| x.1).sum();
    let mut j = [0u16; 4];
    let mut w = [0.0f32; 4];
    for (slot, &(bone, weight)) in list.iter().enumerate() {
        j[slot] = bone as u16;
        w[slot] = weight / sum;
    }
    (j, w)
}

/// Fill `mesh.joints` and `mesh.weights` from the anatomy graph.
///
/// Each vertex is skinned using the bones of its dominant node (`mesh.regions`)
/// and of adjacent nodes only, with rigid parts, bridge masses, hard tissue and the jaw
/// handled as described in `docs/rigging.md`.
pub fn skin_mesh(mesh: &mut MeshData, rig: &RigData, graph: &AnatomyGraph, max_influences: usize) -> Result<()> {
    if !(1..=4).contains(&max_influences) {
        return Err(OntogenError::new("skin.bad_influence_limit", format!("max_influences must be between 1 and 4, got {max_influences}"))
            .hint("glTF skinning carries at most four influences per vertex"));
    }
    let n = mesh.positions.len();
    if mesh.regions.len() != n || mesh.region_t.len() != n {
        return Err(OntogenError::new(
            "skin.attribute_length",
            format!("{n} positions but {} regions and {} region_t values", mesh.regions.len(), mesh.region_t.len()),
        )
        .hint("every per-vertex attribute must have one entry per position"));
    }
    if !mesh.tissue.is_empty() && mesh.tissue.len() != n {
        return Err(OntogenError::new("skin.attribute_length", format!("{n} positions but {} tissue values", mesh.tissue.len()))
            .hint("every per-vertex attribute must have one entry per position"));
    }
    if let Some((v, &r)) = mesh.regions.iter().enumerate().find(|(_, &r)| r as usize >= graph.nodes.len()) {
        return Err(OntogenError::new("skin.region_out_of_range", format!("vertex {v} has region {r}, but the graph has {} nodes", graph.nodes.len()))
            .hint("regions index `graph.nodes`; skin with the graph the mesh was synthesised from"));
    }
    if rig.bones.len() > u16::MAX as usize + 1 {
        return Err(OntogenError::new("skin.too_many_bones", format!("{} bones exceed the 16-bit joint index", rig.bones.len())));
    }

    // Parts are rigid: every vertex of a part follows its one bone.
    let mut rigid_bone: Vec<Option<usize>> = vec![None; n];
    let mut part_ranges: Vec<(usize, usize, usize)> = Vec::new();
    for (pi, part) in mesh.parts.iter().enumerate() {
        let bone = rig.bone_index(&part.bone).ok_or_else(|| {
            OntogenError::new("skin.unknown_part_bone", format!("part `{}` is skinned to `{}`, which the rig does not have", part.name, part.bone))
                .subjects([part.name.clone(), part.bone.clone()])
                .hint("build the rig from the same anatomy graph that produced the parts")
        })?;
        let first = part.first_vertex as usize;
        let end = first.saturating_add(part.vertex_count as usize);
        if end > n {
            return Err(OntogenError::new("skin.attribute_length", format!("part `{}` covers vertices {first}..{end} but the mesh has {n}", part.name))
                .subject(part.name.clone())
                .hint("part vertex ranges must lie inside the mesh"));
        }
        rigid_bone[first..end].iter_mut().for_each(|slot| *slot = Some(bone));
        part_ranges.push((pi, first, end));
    }

    let infos = prepare(rig, graph)?;
    let (bridges, child_masses, jaws) = prepare_masses(rig, graph)?;
    let ids: BTreeMap<&str, usize> = graph.nodes.iter().enumerate().map(|(i, nd)| (nd.id.as_str(), i)).collect();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); graph.nodes.len()];
    for (i, nd) in graph.nodes.iter().enumerate() {
        if let Some(&p) = nd.parent.as_deref().and_then(|id| ids.get(id)) {
            kids[p].push(i);
        }
    }
    let ctx = Context { infos, kids, bridges, child_masses, jaws };

    // Lofts and clumps bend with their chain or with the surface beneath them.
    let in_group: std::collections::BTreeSet<u32> = mesh.groups.values().flatten().map(|&(v, _)| v).collect();
    let mut soft: BTreeMap<usize, BTreeMap<usize, f32>> = BTreeMap::new();
    for &(pi, first, end) in &part_ranges {
        let mp = &mesh.parts[pi];
        let Some((node_id, name)) = mp.name.split_once(':') else { continue };
        let Some(ni) = graph.nodes.iter().position(|nd| nd.id == node_id) else { continue };
        let Some(part) = graph.nodes[ni].parts.iter().find(|pt| pt.name == name) else { continue };
        if let Some(ws) = secondary_weights(graph, &ctx, ni, part, &mesh.positions[first..end]) {
            for (k, w) in ws.into_iter().enumerate() {
                if !in_group.contains(&((first + k) as u32)) {
                    soft.insert(first + k, w);
                }
            }
        }
    }

    let mut joints = Vec::with_capacity(n);
    let mut weights = Vec::with_capacity(n);
    for (v, (position, &region)) in mesh.positions.iter().zip(&mesh.regions).enumerate() {
        if let Some(acc) = soft.remove(&v) {
            let (j, w) = finalize(acc, rigid_bone[v].unwrap_or(0), max_influences);
            joints.push(j);
            weights.push(w);
            continue;
        }
        if let Some(bone) = rigid_bone[v] {
            joints.push([bone as u16, 0, 0, 0]);
            weights.push([1.0, 0.0, 0.0, 0.0]);
            continue;
        }
        let node = region as usize;
        let p = v3(*position);
        let hard = mesh.tissue.get(v).is_some_and(|&t| Tissue::from_index(t).is_hard());
        let mut acc = vertex_weights(p, node, hard, &ctx.infos, &ctx.kids);
        if !hard {
            jaw_adjust(&mut acc, p, node, &ctx);
            mass_adjust(&mut acc, p, node, &ctx);
        }
        let (j, w) = finalize(acc, ctx.infos[node].bones.first().copied().unwrap_or(0), max_influences);
        joints.push(j);
        weights.push(w);
    }
    mesh.joints = joints;
    mesh.weights = weights;
    Ok(())
}
