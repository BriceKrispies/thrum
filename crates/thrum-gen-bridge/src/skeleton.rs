//! Skeleton conversion: rig bones, chains, eye sockets, attachments, proxies and face controls.

use crate::{BridgeError, FaceBone, FaceControls, FaceEye};
use glam::{Quat, Vec3};
use thrum_core::math::Xf;
use thrum_core::skeleton::{Attachment, Bone, BoneRole, Chain, ChainKind, EyeSocket, JointLimit, Proxy, Side, Skeleton};
use thrum_gen_core::body_plan::is_weight_bearing;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, JointDef, JointKind, PartKind, RigData, Segment, StructureKind};

/// Node index and segment index of a rig bone; `None` for the root.
type Owner = Option<(usize, usize)>;

/// Eye shading constants: generated eyes are textured, so these only feed the socket.
const IRIS: f32 = 0.8;
const PUPIL: f32 = 0.55;
const LID: f32 = 0.1;

/// Convert the rig into a Thrum skeleton, with face controls and notes.
///
/// Bone rest frames are the rig's parent-relative bind transforms. Leg contacts use the foot
/// landmarks at the anatomy graph's lowest bound; [`crate::bridge`] moves them onto the mesh.
pub fn bridge_skeleton(graph: &AnatomyGraph, rig: &RigData) -> Result<(Skeleton, FaceControls, Vec<String>), BridgeError> {
    if rig.bones.is_empty() {
        return Err(BridgeError::NoBones);
    }
    let mut notes = Vec::new();
    let ground = graph.bounds_min[1];
    let owners = owners(graph, rig)?;

    let mut bones = Vec::with_capacity(rig.bones.len());
    let mut radii = Vec::with_capacity(rig.bones.len());
    let mut limited = 0usize;
    let mut fixed = 0usize;
    for (i, b) in rig.bones.iter().enumerate() {
        let parent = match b.parent {
            None => None,
            Some(p) if (p as usize) < i => Some(p as u16),
            Some(p) => return Err(BridgeError::ParentOrder { bone: b.id.clone(), parent: p as usize }),
        };
        let (node, seg_index, seg_count, seg) = match owners[i] {
            None => (None, 0, 0, None),
            Some((n, s)) => match graph.nodes.get(n) {
                Some(node) => (Some(node), s, node.segments.len(), node.segments.get(s)),
                None => return Err(BridgeError::UnknownBone(b.id.clone())),
            },
        };
        let role = if owners[i].is_none() { BoneRole::Root } else { role_of(node, seg_index, seg_count, &b.joint) };
        let side = node.map_or(Side::Center, |n| side_of(n.side));
        let part = b.id.split('/').next().unwrap_or(b.id.as_str()).to_string();
        let limit = if parent.is_none() {
            JointLimit::FREE
        } else {
            if b.joint.kind == JointKind::Fixed {
                fixed += 1;
            } else {
                limited += 1;
            }
            joint_limit(&b.joint)
        };
        let rest = Xf::new(Vec3::from_array(b.bind_local.translation), Quat::from_array(b.bind_local.rotation).normalize());
        radii.push(seg.map_or(0.0, seg_radius));
        bones.push(Bone { name: b.id.clone(), parent, rest, length: b.length, role, side, limit, part });
    }
    if limited > 0 {
        notes.push(format!(
            "joint limits: {limited} articulated joints have per-axis ranges reduced to one swing cone (the larger half-range about X or Z) and one twist range (about Y); asymmetric ranges use their larger side"
        ));
    }
    if fixed > 0 {
        notes.push(format!("{fixed} fixed structures (horns, fins, the muzzle) get a zero joint range"));
    }

    let mut skel = Skeleton { bones, chains: Vec::new(), eyes: Vec::new(), attachments: Vec::new(), proxies: Vec::new(), rest_world: Vec::new() };
    skel.refresh_rest_world();
    skel.chains = chains(graph, rig, &skel, ground, &mut notes)?;
    skel.eyes = eye_sockets(graph, rig, &skel)?;
    skel.attachments = attachments(graph, rig, &skel)?;
    skel.proxies = proxies(&skel, &radii);
    if !skel.proxies.is_empty() {
        notes.push("collision proxies are one capsule per bone, since the rig carries no collision shapes".to_string());
    }
    let face = face_controls(graph, rig, &skel)?;
    Ok((skel, face, notes))
}

/// Move every leg contact onto `ground` and recompute its ankle height above it.
pub(crate) fn set_ground(skel: &mut Skeleton, ground: f32) {
    let rest = skel.rest_world.clone();
    for chain in skel.chains.iter_mut().filter(|c| c.kind == ChainKind::Leg) {
        chain.contact.y = ground;
        if let Some(&ankle) = chain.bones.get(2).and_then(|&f| rest.get(f as usize)) {
            chain.end_radius = ankle.t.y - ground;
        }
    }
}

fn owners(graph: &AnatomyGraph, rig: &RigData) -> Result<Vec<Owner>, BridgeError> {
    rig.bones
        .iter()
        .map(|b| {
            if b.parent.is_none() {
                return Ok(None);
            }
            graph.segment_index(&b.id).map(Some).ok_or_else(|| BridgeError::UnknownBone(b.id.clone()))
        })
        .collect()
}

fn side_of(side: thrum_gen_core::Side) -> Side {
    match side {
        thrum_gen_core::Side::Center => Side::Center,
        thrum_gen_core::Side::Left => Side::Left,
        thrum_gen_core::Side::Right => Side::Right,
    }
}

/// Bone role from the generator's structure kind, its segment position and its joint kind.
/// Segments are ordered root to tip, so position in the chain tells pelvis from chest and
/// upper from foot.
fn role_of(node: Option<&AnatomyNode>, seg: usize, count: usize, joint: &JointDef) -> BoneRole {
    let Some(node) = node else { return BoneRole::Root };
    let last = seg + 1 == count;
    let ground = is_weight_bearing(node.kind, &node.role);
    match node.kind {
        StructureKind::Torso => {
            if seg == 0 {
                BoneRole::Hips
            } else if last {
                BoneRole::Chest
            } else {
                BoneRole::Spine
            }
        }
        StructureKind::Neck => BoneRole::Neck,
        StructureKind::Head => {
            if joint.kind == JointKind::Fixed {
                BoneRole::Muzzle
            } else {
                BoneRole::Head
            }
        }
        StructureKind::Jaw => BoneRole::Jaw,
        StructureKind::Eye => BoneRole::Eye,
        StructureKind::Eyelid => BoneRole::Lid,
        StructureKind::Brow => BoneRole::Brow,
        StructureKind::Ear => BoneRole::Ear,
        StructureKind::Tail => BoneRole::Tail,
        StructureKind::Limb => match (seg == 0, last, ground) {
            (true, _, true) => BoneRole::UpperLeg,
            (true, _, false) => BoneRole::UpperArm,
            (false, true, true) => BoneRole::Foot,
            (false, true, false) => BoneRole::Hand,
            (false, false, true) => BoneRole::LowerLeg,
            (false, false, false) => BoneRole::LowerArm,
        },
        _ => BoneRole::Other,
    }
}

/// Swing cone and twist range (about the bone's +Y) from the generator's per-axis degree ranges.
fn joint_limit(joint: &JointDef) -> JointLimit {
    let half = |lo: f32, hi: f32| lo.abs().max(hi.abs());
    let swing = half(joint.min_deg[0], joint.max_deg[0]).max(half(joint.min_deg[2], joint.max_deg[2]));
    let twist = half(joint.min_deg[1], joint.max_deg[1]);
    JointLimit::deg(swing, twist)
}

fn seg_radius(seg: &Segment) -> f32 {
    seg.radii_start[0].max(seg.radii_start[1]).max(seg.radii_end[0]).max(seg.radii_end[1])
}

fn unit_or(v: Vec3, fallback: Vec3) -> Vec3 {
    let l = v.length();
    if l > 1e-6 {
        v / l
    } else {
        fallback
    }
}

/// Rig bone indices of a node's segments, root to tip.
fn node_bones(rig: &RigData, node: &AnatomyNode) -> Result<Vec<usize>, BridgeError> {
    node.segments.iter().map(|s| rig.bone_index(&s.id).ok_or_else(|| BridgeError::UnknownBone(s.id.clone()))).collect()
}

fn world(skel: &Skeleton, bone: usize) -> Xf {
    skel.rest_world.get(bone).copied().unwrap_or(Xf::IDENTITY)
}

fn chains(graph: &AnatomyGraph, rig: &RigData, skel: &Skeleton, ground: f32, notes: &mut Vec<String>) -> Result<Vec<Chain>, BridgeError> {
    let mut out = Vec::new();
    for node in &graph.nodes {
        let bones = node_bones(rig, node)?;
        if bones.is_empty() {
            continue;
        }
        let side = side_of(node.side);
        let kind = match node.kind {
            StructureKind::Torso => ChainKind::Spine,
            StructureKind::Neck => ChainKind::Neck,
            StructureKind::Tail => ChainKind::Tail,
            StructureKind::Ear => ChainKind::Ear,
            StructureKind::Limb if is_weight_bearing(node.kind, &node.role) => {
                if bones.len() < 3 {
                    notes.push(format!("limb `{}` has {} segments, not three, so it has no leg chain", node.id, bones.len()));
                    continue;
                }
                if bones.len() > 3 {
                    notes.push(format!(
                        "limb `{}` has {} segments; its leg chain is the last three (ankle to toe), the earlier segments stay bones outside any chain",
                        node.id,
                        bones.len()
                    ));
                }
                let tail: Vec<usize> = bones.iter().rev().take(3).rev().copied().collect();
                if let [u, l, f] = tail.as_slice() {
                    out.push(leg_chain(graph, node, [*u, *l, *f], side, skel, ground, notes));
                }
                continue;
            }
            StructureKind::Limb => ChainKind::Arm,
            _ => continue,
        };
        out.push(run_chain(node, kind, side, &bones, skel));
    }
    Ok(out)
}

/// A parent-child run whose contact is the tip of its last bone.
fn run_chain(node: &AnatomyNode, kind: ChainKind, side: Side, bones: &[usize], skel: &Skeleton) -> Chain {
    let last = bones.last().copied().unwrap_or(0);
    let tip = world(skel, last).point(Vec3::Y * skel.bones.get(last).map_or(0.0, |b| b.length));
    let end_radius = node.segments.last().map_or(0.0, seg_radius);
    Chain { id: node.id.clone(), kind, side, bones: bones.iter().map(|&b| b as u16).collect(), contact: tip, end_radius, bend: 0.0 }
}

/// A leg: upper, lower and foot bones. The contact is the foot landmark, lowered onto `ground`.
fn leg_chain(graph: &AnatomyGraph, node: &AnatomyNode, [u, l, f]: [usize; 3], side: Side, skel: &Skeleton, ground: f32, notes: &mut Vec<String>) -> Chain {
    let hip = world(skel, u).t;
    let knee = world(skel, l).t;
    let ankle = world(skel, f).t;
    // Knee offset from the hip-ankle line; +Z is forward.
    let d = ankle - hip;
    let rel = knee - hip;
    let perp = rel - d * (rel.dot(d) / d.length_squared().max(1e-9));
    let bend = if perp.z < 0.0 { -1.0 } else { 1.0 };
    let at = match graph.landmarks.get(&format!("foot.{}", node.id)) {
        Some(lm) => Vec3::from_array(lm.position),
        None => {
            notes.push(format!("limb `{}` has no foot landmark; its contact is the tip of the foot bone", node.id));
            world(skel, f).point(Vec3::Y * skel.bones.get(f).map_or(0.0, |b| b.length))
        }
    };
    Chain {
        id: node.id.clone(),
        kind: ChainKind::Leg,
        side,
        bones: vec![u as u16, l as u16, f as u16],
        contact: Vec3::new(at.x, ground, at.z),
        end_radius: ankle.y - ground,
        bend,
    }
}

fn eye_sockets(graph: &AnatomyGraph, rig: &RigData, skel: &Skeleton) -> Result<Vec<EyeSocket>, BridgeError> {
    let mut out = Vec::new();
    for node in graph.nodes.iter().filter(|n| n.kind == StructureKind::Eye) {
        let Some(seg) = node.segments.first() else { continue };
        let bone = rig.bone_index(&seg.id).ok_or_else(|| BridgeError::UnknownBone(seg.id.clone()))?;
        let w = world(skel, bone);
        let (center, radius) = match node.parts.iter().find(|p| p.kind == PartKind::Eyeball) {
            Some(p) => (Vec3::from_array(p.center), p.size[0]),
            None => (w.t, seg_radius(seg)),
        };
        let forward = unit_or(w.r * Vec3::Y, Vec3::Z);
        let up = unit_or(Vec3::Y - forward * Vec3::Y.dot(forward), Vec3::Z);
        out.push(EyeSocket {
            name: node.id.clone(),
            bone: bone as u16,
            side: side_of(node.side),
            center,
            forward,
            up,
            radius,
            iris: IRIS,
            pupil: PUPIL,
            lid: LID,
        });
    }
    Ok(out)
}

/// Named points: body centre and centre of mass over the torso, head centre, crown, nose tip and
/// tail tip. Each is rigid to the bone its anatomy anchor moves with.
fn attachments(graph: &AnatomyGraph, rig: &RigData, skel: &Skeleton) -> Result<Vec<Attachment>, BridgeError> {
    let mut out = Vec::new();

    let mut torso = Vec::new();
    for node in graph.nodes.iter().filter(|n| n.kind == StructureKind::Torso) {
        torso.extend(node_bones(rig, node)?);
    }
    let pool: Vec<usize> = if torso.is_empty() { (0..skel.bones.len()).filter(|&i| skel.bones[i].parent.is_some()).collect() } else { torso };
    let mids: Vec<(usize, Vec3)> = pool.iter().map(|&b| (b, world(skel, b).point(Vec3::Y * skel.bones[b].length * 0.5))).collect();
    if !mids.is_empty() {
        let n = mids.len() as f32;
        let centre = mids.iter().fold(Vec3::ZERO, |acc, (_, p)| acc + *p) / n;
        let nearest = mids.iter().min_by(|a, b| a.1.distance(centre).total_cmp(&b.1.distance(centre))).map_or(pool[0], |m| m.0);
        let offset = world(skel, nearest).inverse().point(centre);
        for name in ["body_center", "com"] {
            out.push(Attachment { name: name.to_string(), bone: nearest as u16, offset });
        }
    }

    if let Some(head) = graph.nodes.iter().find(|n| n.kind == StructureKind::Head) {
        let bones = node_bones(rig, head)?;
        if let Some(&skull) = bones.first() {
            let len = skel.bones[skull].length;
            out.push(Attachment { name: "head_center".to_string(), bone: skull as u16, offset: Vec3::new(0.0, len * 0.5, 0.0) });
        }
        for (anchor, name) in [("crown", "crown"), ("nose", "nose_tip")] {
            if let Some(a) = anchor_attachment(head, anchor, name, &bones, skel) {
                out.push(a);
            }
        }
    }
    if let Some(tail) = graph.nodes.iter().find(|n| n.kind == StructureKind::Tail) {
        let bones = node_bones(rig, tail)?;
        if let Some(a) = anchor_attachment(tail, "tip", "tail_tip", &bones, skel) {
            out.push(a);
        }
    }
    Ok(out)
}

fn anchor_attachment(node: &AnatomyNode, anchor: &str, name: &str, bones: &[usize], skel: &Skeleton) -> Option<Attachment> {
    let a = node.anchors.get(anchor)?;
    let bone = *bones.get(a.segment as usize)?;
    let offset = world(skel, bone).inverse().point(Vec3::from_array(a.position));
    Some(Attachment { name: name.to_string(), bone: bone as u16, offset })
}

/// One capsule per bone along its length. The rig has no collision shapes, so this stands in for
/// them. Eye, lid and brow bones take no part in contact.
fn proxies(skel: &Skeleton, radii: &[f32]) -> Vec<Proxy> {
    skel.bones
        .iter()
        .enumerate()
        .filter(|(i, b)| {
            b.parent.is_some()
                && b.length > 0.0
                && radii.get(*i).copied().unwrap_or(0.0) > 0.0
                && !matches!(b.role, BoneRole::Eye | BoneRole::Lid | BoneRole::Brow)
        })
        .map(|(i, b)| Proxy { bone: i as u16, a: Vec3::ZERO, b: Vec3::Y * b.length, radius: radii[i] })
        .collect()
}

fn is_lower(node: &AnatomyNode) -> bool {
    if node.parts.iter().any(|p| p.kind == PartKind::EyelidLower) {
        true
    } else if node.parts.iter().any(|p| p.kind == PartKind::EyelidUpper) {
        false
    } else {
        node.id.starts_with("lid.lower")
    }
}

fn first_bone(rig: &RigData, node: &AnatomyNode) -> Result<Option<usize>, BridgeError> {
    match node.segments.first() {
        Some(s) => rig.bone_index(&s.id).map(Some).ok_or_else(|| BridgeError::UnknownBone(s.id.clone())),
        None => Ok(None),
    }
}

fn lid_bone(graph: &AnatomyGraph, rig: &RigData, side: Side, lower: bool) -> Result<Option<usize>, BridgeError> {
    for node in graph.nodes.iter().filter(|n| n.kind == StructureKind::Eyelid && side_of(n.side) == side) {
        if is_lower(node) == lower {
            return first_bone(rig, node);
        }
    }
    Ok(None)
}

fn face_controls(graph: &AnatomyGraph, rig: &RigData, skel: &Skeleton) -> Result<FaceControls, BridgeError> {
    let mut face = FaceControls::default();
    for e in &skel.eyes {
        face.eyes.push(FaceEye {
            side: e.side,
            eye: e.bone as usize,
            upper_lid: lid_bone(graph, rig, e.side, false)?,
            lower_lid: lid_bone(graph, rig, e.side, true)?,
            center: e.center,
            forward: e.forward,
            up: e.up,
            radius: e.radius,
        });
    }
    for node in graph.nodes.iter().filter(|n| n.kind == StructureKind::Brow) {
        if let Some(bone) = first_bone(rig, node)? {
            face.brows.push(FaceBone { side: side_of(node.side), bone });
        }
    }
    face.muzzle = skel.bones.iter().position(|b| b.role == BoneRole::Muzzle);
    face.jaw = skel.bones.iter().position(|b| b.role == BoneRole::Jaw);
    Ok(face)
}
