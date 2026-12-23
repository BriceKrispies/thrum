//! Parts of the derivation of an articulation: the face control, the groups and the landmarks.

use crate::articulate::{
    comp, control, face_bone, rig_mismatch, BoneLandmark, Chain, ComLandmark, Component, Control, ControlKind, LandmarkDef, LimbInfo, PointMass, Unit,
};
use crate::{v3, BindFrames};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{AnatomyGraph, Result, RigData, Side, StructureKind};

/// The `face` control (section 4.8), or `None` when the body has no face component.
pub(crate) fn face_control(rig: &RigData, morphs: &BTreeSet<&str>) -> Option<Control> {
    let k = ControlKind::Face;
    let mut comps: Vec<Component> = Vec::new();
    let mut bones: Vec<String> = Vec::new();
    let mut add = |name: &str, unit: Unit, min: f32, max: f32, doc: &str, comps: &mut Vec<Component>| {
        let bone = face_bone(rig, name);
        if bone.is_some() || morphs.contains(name) {
            if let Some(b) = bone {
                bones.push(rig.bones[b].id.clone());
            }
            comps.push(comp(name, unit, 0.0, min, max, k, doc));
            true
        } else {
            false
        }
    };
    add("jaw", Unit::Unit, 0.0, 1.0, "0 closed .. 1 open", &mut comps);
    for side in ["left", "right"] {
        let upper = add(&format!("lid.upper.{side}"), Unit::Range, -1.0, 1.0, "-1 wide .. 1 closed", &mut comps);
        let lower = add(&format!("lid.lower.{side}"), Unit::Range, -1.0, 1.0, "-1 wide .. 1 closed", &mut comps);
        let blink = format!("blink.{side}");
        if upper || lower || morphs.contains(blink.as_str()) {
            comps.push(comp(&blink, Unit::Unit, 0.0, 0.0, 1.0, k, "closes both lids of the eye"));
        }
    }
    for side in ["left", "right"] {
        add(&format!("brow.{side}"), Unit::Range, -1.0, 1.0, "-1 raised .. 1 lowered", &mut comps);
        add(&format!("brow.inner.{side}"), Unit::Range, -1.0, 1.0, "-1 raised .. 1 lowered", &mut comps);
    }
    for side in ["left", "right"] {
        add(&format!("squint.{side}"), Unit::Unit, 0.0, 1.0, "0 .. 1 squinting", &mut comps);
        add(&format!("cheek.{side}"), Unit::Range, -1.0, 1.0, "-1 lowered .. 1 raised", &mut comps);
        add(&format!("mouth.corner.{side}"), Unit::Range, -1.0, 1.0, "-1 down .. 1 up", &mut comps);
    }
    for m in morphs {
        comps.push(comp(&format!("shape.{m}"), Unit::Unit, 0.0, 0.0, 1.0, k, "morph target weight"));
    }
    if comps.is_empty() {
        return None;
    }
    let mut c = control("face", k, "", bones, Side::Center, None, "face controls the body can realise");
    c.components = comps;
    Some(c)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_groups(
    graph: &AnatomyGraph,
    controls: &[Control],
    limbs: &[LimbInfo],
    chains: &[Chain],
    chain_nodes: &[usize],
    orients: &[(usize, String)],
    root: &str,
) -> BTreeMap<String, Vec<String>> {
    let mut g: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut put = |name: &str, id: &str| g.entry(name.to_string()).or_default().push(id.to_string());
    let supports: Vec<&str> = limbs.iter().filter(|l| l.support).map(|l| l.effector.as_str()).collect();
    let manipulators: Vec<&str> = limbs.iter().filter(|l| !l.support && !l.flight).map(|l| l.effector.as_str()).collect();
    let flight: Vec<&str> = limbs.iter().filter(|l| l.flight).map(|l| l.effector.as_str()).collect();
    let node_kind = |ni: usize| graph.nodes[ni].kind;
    let mut primary: Vec<&str> = vec!["root", "body", "attitude"];
    let mut secondary: Vec<&str> = vec!["look"];
    for s in &supports {
        put("supports", s);
        primary.push(s);
    }
    for m in &manipulators {
        put("manipulators", m);
        secondary.push(m);
    }
    for f in &flight {
        put("flight", f);
    }
    let mut parts: Vec<(&str, usize)> = chains.iter().zip(chain_nodes).map(|(c, &n)| (c.control.as_str(), n)).collect();
    for (ni, _) in orients {
        parts.push((graph.nodes[*ni].id.as_str(), *ni));
    }
    for c in chains {
        put("chains", &c.control);
    }
    for &(id, ni) in &parts {
        let node = &graph.nodes[ni];
        let is_chain = chains.iter().any(|c| c.control == id);
        if node.role.starts_with("flight.") && is_chain {
            put("flight", id);
        }
        match node_kind(ni) {
            _ if id == root => {
                put("spine", id);
                primary.push(id);
            }
            StructureKind::Ear => put("ears", id),
            StructureKind::Tail if is_chain => put("tail", id),
            StructureKind::Neck if is_chain => {
                put("spine", id);
                secondary.push(id);
            }
            StructureKind::Head => secondary.push(id),
            _ => {}
        }
    }
    if controls.iter().any(|c| c.id == "face") {
        put("face", "face");
    }
    if controls.iter().any(|c| c.id == "gaze") {
        put("eyes", "gaze");
    }
    for c in controls {
        match c.side {
            Side::Left => put("left", &c.id),
            Side::Right => put("right", &c.id),
            Side::Center => {}
        }
    }
    for c in controls {
        if c.kind == ControlKind::Joint {
            continue;
        }
        let id = c.id.as_str();
        if primary.contains(&id) {
            put("primary", id);
        } else if secondary.contains(&id) {
            put("secondary", id);
        } else {
            put("tertiary", id);
        }
    }
    for v in g.values_mut() {
        v.sort();
        v.dedup();
    }
    g
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_landmarks(
    graph: &AnatomyGraph,
    rig: &RigData,
    frames: &BindFrames,
    limbs: &[LimbInfo],
    chain_nodes: &[usize],
    body_bone: usize,
) -> Result<BTreeMap<String, LandmarkDef>> {
    let mut out: BTreeMap<String, LandmarkDef> = BTreeMap::new();
    let ix = |id: &str| rig.bone_index(id).ok_or_else(|| rig_mismatch(id));
    let at = |bone: usize, p: Vec3| LandmarkDef::Bone(BoneLandmark { bone: rig.bones[bone].id.clone(), offset: frames.local(bone, p).to_array() });
    for (i, b) in rig.bones.iter().enumerate() {
        out.insert(format!("bone:{}", b.id), LandmarkDef::Bone(BoneLandmark { bone: b.id.clone(), offset: [0.0; 3] }));
        if i == body_bone {
            out.insert("body".to_string(), LandmarkDef::Bone(BoneLandmark { bone: b.id.clone(), offset: [0.0; 3] }));
        }
    }
    if let Some(head) = graph.nodes.iter().find(|n| n.kind == StructureKind::Head && !n.segments.is_empty()) {
        let seg = head.segments.iter().find(|s| s.id.ends_with("/skull")).unwrap_or(&head.segments[0]);
        out.insert("head".to_string(), LandmarkDef::Bone(BoneLandmark { bone: seg.id.clone(), offset: [0.0; 3] }));
    }
    for (name, lm) in &graph.landmarks {
        let Some(seg) = graph.node(&lm.node).and_then(|n| n.segments.get(lm.segment as usize)) else {
            continue;
        };
        out.insert(name.clone(), at(ix(&seg.id)?, v3(lm.position)));
    }
    if let Some(root) = graph.nodes.iter().find(|n| n.parent.is_none()) {
        surface_landmarks(root, rig, frames, &mut out)?;
    }
    let mut tips: Vec<usize> = chain_nodes.to_vec();
    tips.extend(limbs.iter().map(|l| l.node));
    for ni in tips {
        let node = &graph.nodes[ni];
        if let Some(seg) = node.segments.last() {
            out.insert(format!("{}.tip", node.id), at(ix(&seg.id)?, v3(seg.end)));
        }
    }
    for l in limbs {
        out.insert(l.effector.clone(), LandmarkDef::Bone(BoneLandmark { bone: l.contact_bone.clone(), offset: l.contact_local.to_array() }));
    }

    // Centre of mass: segment frusta and blobs times tissue density.
    let mut masses = Vec::new();
    for node in &graph.nodes {
        let density = crate::landmark::tissue_density(node.tissue);
        for seg in &node.segments {
            let b = ix(&seg.id)?;
            let len = (v3(seg.end) - v3(seg.start)).length();
            let (a0, b0, a1, b1) = (seg.radii_start[0], seg.radii_start[1], seg.radii_end[0], seg.radii_end[1]);
            let volume = std::f32::consts::PI * len / 3.0 * (a0 * b0 + a1 * b1 + 0.5 * (a0 * b1 + a1 * b0));
            let mass = (volume * density).max(0.0);
            if mass > 0.0 && mass.is_finite() {
                let mid = 0.5 * (v3(seg.start) + v3(seg.end));
                masses.push(PointMass { bone: seg.id.clone(), offset: frames.local(b, mid).to_array(), mass });
            }
        }
        for blob in node.blobs.iter().filter(|b| !b.subtract) {
            let Some(seg) = node.segments.get(blob.segment as usize) else {
                continue;
            };
            let volume = 4.0 / 3.0 * std::f32::consts::PI * blob.radii[0] * blob.radii[1] * blob.radii[2];
            let mass = (volume * crate::landmark::tissue_density(blob.tissue)).max(0.0);
            if mass <= 0.0 || !mass.is_finite() {
                continue;
            }
            let center = v3(blob.center);
            let second = blob.bind2.as_ref().and_then(|m| {
                let s = graph.node(&m.node)?.segments.get(m.segment as usize)?;
                Some((s.id.clone(), m.weight.clamp(0.0, 1.0)))
            });
            let share = second.as_ref().map_or(0.0, |s| s.1);
            let b = ix(&seg.id)?;
            if share < 1.0 {
                masses.push(PointMass { bone: seg.id.clone(), offset: frames.local(b, center).to_array(), mass: mass * (1.0 - share) });
            }
            if let Some((id, w)) = second {
                if w > 0.0 {
                    let b2 = ix(&id)?;
                    masses.push(PointMass { bone: id, offset: frames.local(b2, center).to_array(), mass: mass * w });
                }
            }
        }
    }
    out.insert("com".to_string(), LandmarkDef::Com(ComLandmark { masses }));
    Ok(out)
}

/// Surface points of the trunk that a body rests on, derived from the root node's segments and their
/// radii so they scale with the body: `rump.left` and `rump.right` (the lower rear of the first
/// segment, 55 % of its half-width to either side), `belly` (the underside of the middle segment)
/// and `chest` (the underside of the last). Anatomy landmarks of the same name are kept.
fn surface_landmarks(root: &thrum_gen_core::AnatomyNode, rig: &RigData, frames: &BindFrames, out: &mut BTreeMap<String, LandmarkDef>) -> Result<()> {
    let n = root.segments.len();
    if n == 0 {
        return Ok(());
    }
    // (name, segment, along 0..1, lateral share of the half-width, share of the half-height below the axis)
    let one = n == 1;
    let specs: [(&str, usize, f32, f32, f32); 4] = [
        ("rump.left", 0, if one { 0.15 } else { 0.35 }, 0.55, 0.85),
        ("rump.right", 0, if one { 0.15 } else { 0.35 }, -0.55, 0.85),
        ("belly", n / 2, 0.5, 0.0, 0.95),
        ("chest", n - 1, if one { 0.85 } else { 0.5 }, 0.0, 0.95),
    ];
    for (name, si, t, lateral, down) in specs {
        if out.contains_key(name) {
            continue;
        }
        let seg = &root.segments[si];
        let (a, b) = (v3(seg.start), v3(seg.end));
        let y = (b - a).try_normalize().unwrap_or(Vec3::Z);
        let up = v3(seg.up);
        let z = (up - y * up.dot(y)).try_normalize().unwrap_or(Vec3::Y);
        let mut x = y.cross(z);
        if x.x < 0.0 {
            x = -x;
        }
        let r0 = seg.radii_start;
        let r1 = seg.radii_end;
        let rx = r0[0] + (r1[0] - r0[0]) * t;
        let rz = r0[1] + (r1[1] - r0[1]) * t;
        let p = a + (b - a) * t + x * (lateral * rx) - z * (down * rz);
        let bone = rig.bone_index(&seg.id).ok_or_else(|| rig_mismatch(&seg.id))?;
        out.insert(name.to_string(), LandmarkDef::Bone(BoneLandmark { bone: rig.bones[bone].id.clone(), offset: frames.local(bone, p).to_array() }));
    }
    Ok(())
}
