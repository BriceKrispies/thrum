//! The semantic articulation (`ontogen.articulation/1`, `docs/articulation.md`): the controls a
//! creature can be moved by, derived from the anatomy graph and the rig.
//!
//! Serialisation follows one convention: a data-carrying enum is internally tagged with `kind`
//! (variant names in snake_case) with one struct per variant, an enum without data is a
//! snake_case string, and `flatten` is not used.

use crate::axes::{joint_axes, range_along, JointAxes};
use crate::derive::{face_control, make_groups, make_landmarks};
use crate::expand::validate_drivers;
use crate::identity::{proportion_key, signature};
use crate::{ik, v3, BindFrames};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Anchor, JointKind, MeshData, NodeCategory, OntogenError, Result, RigData, Side, StructureKind};

pub const ARTICULATION_SCHEMA: &str = "ontogen.articulation/1";

/// Range bound of an unbounded component (`root:heading`, `body:yaw`, positions on the ground).
pub const UNBOUNDED: f32 = f32::MAX;

/// Share of the body height within which a contact point counts as on the ground, for limbs
/// without a role.
const GROUND_SHARE: f32 = 0.04;
/// Share of the body length within which supports belong to one girdle.
const GIRDLE_SHARE: f32 = 0.1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Articulation {
    /// Always [`ARTICULATION_SCHEMA`].
    pub schema: String,
    /// Structural hash (section 10).
    pub signature: String,
    /// Proportion hash (section 10).
    pub proportion_key: String,
    /// Metres; the unit of every `len` component (section 3).
    pub reference_length: f32,
    pub mass_kg: f32,
    pub body: BodyDef,
    /// Sorted by id.
    pub controls: Vec<Control>,
    pub chains: Vec<Chain>,
    pub supports: Vec<Support>,
    pub girdles: Vec<Girdle>,
    pub landmarks: BTreeMap<String, LandmarkDef>,
    /// Group name to control ids.
    pub groups: BTreeMap<String, Vec<String>>,
    /// Locomotion modes this body can use.
    pub modes: Vec<String>,
    pub drivers: Vec<ControlDriver>,
    /// Geometric directions of the semantic rotation components per bone id (chain joints,
    /// orients, eyes); section 4.4. A bone not listed uses its raw local axes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axes: BTreeMap<String, JointAxes>,
    /// Self-collision proxies (`docs/articulation.md` section 12); not part of the signature.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxies: Vec<crate::collide::Proxy>,
}

/// The bone that carries the body, its bind height over the ground and the trunk axis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyDef {
    pub bone: String,
    pub height: f32,
    pub axis: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chain {
    /// Id of the chain control.
    pub control: String,
    /// Bone ids whose joints the chain distributes over, base to tip.
    pub joints: Vec<String>,
    /// Metres along the bones at bind.
    pub length: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    Root,
    Body,
    Attitude,
    Chain,
    Orient,
    Effector,
    Gaze,
    Face,
    Joint,
}

impl ControlKind {
    pub fn name(self) -> &'static str {
        match self {
            ControlKind::Root => "root",
            ControlKind::Body => "body",
            ControlKind::Attitude => "attitude",
            ControlKind::Chain => "chain",
            ControlKind::Orient => "orient",
            ControlKind::Effector => "effector",
            ControlKind::Gaze => "gaze",
            ControlKind::Face => "face",
            ControlKind::Joint => "joint",
        }
    }
}

/// Unit of a component: `deg`, `range` (`-1..1` through the range map), `len` (multiples of the
/// reference length), `m` (metres) or `unit` (dimensionless).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Deg,
    Range,
    Len,
    #[serde(rename = "m")]
    Metres,
    Unit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub id: String,
    pub kind: ControlKind,
    /// Anatomy node it belongs to (empty for whole-body controls).
    pub node: String,
    /// Bone ids it drives, root to tip.
    pub bones: Vec<String>,
    pub side: Side,
    /// Id of the mirrored control.
    pub mirror: Option<String>,
    pub components: Vec<Component>,
    pub doc: String,
}

impl Control {
    pub fn component(&self, name: &str) -> Option<&Component> {
        self.components.iter().find(|c| c.name == name)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub name: String,
    pub unit: Unit,
    pub neutral: f32,
    pub min: f32,
    pub max: f32,
    /// `+1` or `-1` (section 2.1).
    pub mirror_sign: f32,
    pub doc: String,
}

/// `target += factor * (source - source_neutral) / source_scale + offset` (section 2.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlDriver {
    pub id: String,
    pub target: String,
    pub source: String,
    pub factor: f32,
    pub offset: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Support {
    /// Effector control id.
    pub effector: String,
    pub node: String,
    pub side: Side,
    /// Index into `girdles`.
    pub girdle: u32,
    /// Contact position at bind, model space.
    pub rest: [f32; 3],
    /// Limb attachment (hip, shoulder) at bind, model space.
    pub attach: [f32; 3],
    /// Metres, attachment to contact.
    pub reach_min: f32,
    pub reach_max: f32,
    /// Radius of the contact patch.
    pub contact_radius: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Girdle {
    pub index: u32,
    /// `0` at the rear .. `1` at the front.
    pub station: f32,
    pub supports: Vec<String>,
}

/// A named point: a bone plus an offset in that bone's bind frame, or the centre of mass.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LandmarkDef {
    Bone(BoneLandmark),
    Com(ComLandmark),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoneLandmark {
    pub bone: String,
    pub offset: [f32; 3],
}

/// The centre of mass: computed per pose from the point masses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComLandmark {
    pub masses: Vec<PointMass>,
}

/// A mass carried by one bone, at an offset in that bone's bind frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointMass {
    pub bone: String,
    pub offset: [f32; 3],
    pub mass: f32,
}

impl Articulation {
    pub fn control(&self, id: &str) -> Option<&Control> {
        match self.controls.binary_search_by(|c| c.id.as_str().cmp(id)) {
            Ok(i) => Some(&self.controls[i]),
            Err(_) => self.controls.iter().find(|c| c.id == id),
        }
    }
    /// The control and component a channel id (`<control>:<component>`) names.
    pub fn channel(&self, channel: &str) -> Option<(&Control, &Component)> {
        let (control, component) = channel.rsplit_once(':')?;
        let c = self.control(control)?;
        Some((c, c.component(component)?))
    }
    pub fn chain(&self, control: &str) -> Option<&Chain> {
        self.chains.iter().find(|c| c.control == control)
    }
    pub fn support(&self, effector: &str) -> Option<&Support> {
        self.supports.iter().find(|s| s.effector == effector)
    }
    pub fn group(&self, name: &str) -> &[String] {
        self.groups.get(name).map(Vec::as_slice).unwrap_or(&[])
    }
    /// Id of the trunk chain control (the root node id), when the body has one.
    pub fn trunk(&self) -> Option<&str> {
        let node = self.body.bone.split('/').next()?;
        self.chain(node).map(|c| c.control.as_str())
    }
    /// The control that carries the skull bone (`head` landmark), when it is an orient or chain.
    pub fn head(&self) -> Option<&Control> {
        let LandmarkDef::Bone(b) = self.landmarks.get("head")? else {
            return None;
        };
        self.controls.iter().find(|c| matches!(c.kind, ControlKind::Orient | ControlKind::Chain) && c.bones.contains(&b.bone))
    }
}

// ------------------------------------------------------------------ derivation

pub(crate) fn comp(name: &str, unit: Unit, neutral: f32, min: f32, max: f32, kind: ControlKind, doc: &str) -> Component {
    Component { name: name.to_string(), unit, neutral, min, max, mirror_sign: mirror_sign(kind, name), doc: doc.to_string() }
}

/// The mirror-sign table of section 2.1.
fn mirror_sign(kind: ControlKind, name: &str) -> f32 {
    let negative: &[&str] = match kind {
        ControlKind::Root => &["x", "heading"],
        ControlKind::Body => &["move.x", "yaw", "roll"],
        ControlKind::Attitude => &["shift", "yaw"],
        ControlKind::Chain => &["sway", "twist", "curl.side", "turn", "wave.amp"],
        ControlKind::Orient => &["yaw", "roll"],
        ControlKind::Effector => &["pos.x", "roll", "swivel"],
        ControlKind::Gaze => &["yaw", "left.yaw", "right.yaw"],
        ControlKind::Face => &[],
        ControlKind::Joint => &["swing.z", "twist", "tx"],
    };
    if negative.contains(&name) {
        -1.0
    } else {
        1.0
    }
}

pub(crate) fn control(id: &str, kind: ControlKind, node: &str, bones: Vec<String>, side: Side, mirror: Option<String>, doc: &str) -> Control {
    Control { id: id.to_string(), kind, node: node.to_string(), bones, side, mirror, components: Vec::new(), doc: doc.to_string() }
}

fn is_face_kind(kind: StructureKind) -> bool {
    matches!(kind, StructureKind::Eye | StructureKind::Eyelid | StructureKind::Brow | StructureKind::Jaw)
}

fn is_limb(node: &AnatomyNode, root: &str) -> bool {
    node.id != root && !node.segments.is_empty() && (node.kind == StructureKind::Limb || node.category == NodeCategory::Limb)
}

/// The contact anchor of a limb: an anchor on its last segment, `foot` first, else the first by name.
fn contact_anchor(node: &AnatomyNode) -> Option<(&str, &Anchor)> {
    let last = node.segments.len().checked_sub(1)? as u32;
    let mut on_last = node.anchors.iter().filter(|(_, a)| a.segment == last);
    let first = on_last.clone().next();
    on_last.find(|(k, _)| k.as_str() == "foot").or(first).map(|(k, a)| (k.as_str(), a))
}

/// The bone carrying a face component realised by a control bone: the first bone of the node
/// whose id equals the component name, else a bone whose last id segment equals it.
pub(crate) fn face_bone(rig: &RigData, name: &str) -> Option<usize> {
    rig.bones
        .iter()
        .position(|b| b.node == name && b.parent.is_some())
        .or_else(|| rig.bones.iter().position(|b| b.parent.is_some() && b.id.rsplit('/').next() == Some(name)))
}

/// A limb found in the graph, with what supports and effectors need.
pub(crate) struct LimbInfo {
    pub(crate) node: usize,
    pub(crate) effector: String,
    pub(crate) bones: Vec<String>,
    pub(crate) contact: Vec3,
    pub(crate) contact_bone: String,
    pub(crate) contact_local: Vec3,
    pub(crate) attach: Vec3,
    pub(crate) support: bool,
    pub(crate) flight: bool,
    pub(crate) reach: (f32, f32),
    pub(crate) radius: f32,
}

pub(crate) fn rig_mismatch(id: &str) -> OntogenError {
    OntogenError::new("articulation.rig_mismatch", format!("segment `{id}` has no bone in the rig"))
        .subject(id.to_string())
        .hint("build the rig from this anatomy graph with thrum_gen_rig::build_rig")
}

fn unit_or(v: Vec3, fallback: Vec3) -> Vec3 {
    v.try_normalize().unwrap_or(fallback)
}

/// Derive the articulation of a creature (section 2). `mesh` only contributes the names of its
/// morph targets to the `face` control.
pub fn articulate(graph: &AnatomyGraph, rig: &RigData, mesh: Option<&MeshData>) -> Result<Articulation> {
    let root = graph.nodes.iter().find(|n| n.parent.is_none()).ok_or_else(|| {
        OntogenError::new("articulation.no_root", "the anatomy graph has no root node").hint("a compiled anatomy graph has exactly one node without a parent")
    })?;
    let body_seg = root.segments.first().ok_or_else(|| {
        OntogenError::new("articulation.empty_root", format!("the root node `{}` has no segments", root.id))
            .subject(root.id.clone())
            .hint("the root node must have at least one segment to carry the body")
    })?;
    let bone_ix: BTreeMap<&str, usize> = rig.bones.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect();
    for node in &graph.nodes {
        for seg in &node.segments {
            if !bone_ix.contains_key(seg.id.as_str()) {
                return Err(rig_mismatch(&seg.id));
            }
        }
    }
    let ix = |id: &str| bone_ix.get(id).copied().ok_or_else(|| rig_mismatch(id));
    let frames = BindFrames::of(rig);
    let body_bone = ix(&body_seg.id)?;
    let body_origin = frames.pos[body_bone];
    let first = root.segments.first().map(|s| v3(s.start)).unwrap_or(Vec3::ZERO);
    let last = root.segments.last().map(|s| v3(s.end)).unwrap_or(Vec3::Z);
    let axis = unit_or(last - first, Vec3::Z);
    let body_len = root.chain_length().max(1e-6);
    let height = graph.height();

    // Limbs, effectors and supports.
    let mut limbs: Vec<LimbInfo> = Vec::new();
    for (ni, node) in graph.nodes.iter().enumerate() {
        if !is_limb(node, &root.id) {
            continue;
        }
        let last_seg = &node.segments[node.segments.len() - 1];
        let (end, contact) = match contact_anchor(node) {
            Some((name, a)) => (name.to_string(), v3(a.position)),
            None => ("tip".to_string(), v3(last_seg.end)),
        };
        let bones: Vec<String> = node.segments.iter().map(|s| s.id.clone()).collect();
        let bone_idx: Vec<usize> = bones.iter().map(|b| ix(b)).collect::<Result<_>>()?;
        let end_bone = bone_idx[bone_idx.len() - 1];
        let contact_local = frames.local(end_bone, contact);
        let attach = v3(node.segments[0].start);
        let support = node.role.starts_with("locomotion.") || (node.role.is_empty() && contact.y <= GROUND_SHARE * height);
        let reach = ik::limb_reach(rig, &bone_idx, contact_local, contact - attach);
        let radius = last_seg.radii_end[0].max(last_seg.radii_end[1]);
        limbs.push(LimbInfo {
            node: ni,
            effector: format!("{}/{end}", node.id),
            bones,
            contact,
            contact_bone: last_seg.id.clone(),
            contact_local,
            attach,
            support,
            flight: node.role.starts_with("flight."),
            reach,
            radius,
        });
    }

    // Girdles: supports attached at the same station along the body axis.
    let support_limbs: Vec<&LimbInfo> = limbs.iter().filter(|l| l.support).collect();
    let mut order: Vec<(f32, usize)> = support_limbs.iter().enumerate().map(|(i, l)| ((l.attach - body_origin).dot(axis), i)).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut clusters: Vec<(f32, Vec<(f32, usize)>)> = Vec::new();
    for (p, i) in order {
        match clusters.last_mut() {
            Some((start, members)) if p - *start <= GIRDLE_SHARE * body_len => members.push((p, i)),
            _ => clusters.push((p, vec![(p, i)])),
        }
    }
    let means: Vec<f32> = clusters.iter().map(|(_, m)| m.iter().map(|x| x.0).sum::<f32>() / m.len() as f32).collect();
    let (lo, hi) = means.iter().fold((f32::MAX, f32::MIN), |(a, b), &m| (a.min(m), b.max(m)));
    let mut girdle_of = vec![0u32; support_limbs.len()];
    let mut girdles = Vec::new();
    for (gi, (_, members)) in clusters.iter().enumerate() {
        let mut idx: Vec<usize> = members.iter().map(|m| m.1).collect();
        idx.sort_unstable();
        for &i in &idx {
            girdle_of[i] = gi as u32;
        }
        let station = if clusters.len() < 2 || hi - lo <= 1e-9 { 0.0 } else { (means[gi] - lo) / (hi - lo) };
        girdles.push(Girdle { index: gi as u32, station, supports: idx.iter().map(|&i| support_limbs[i].effector.clone()).collect() });
    }
    let supports: Vec<Support> = support_limbs
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let node = &graph.nodes[l.node];
            Support {
                effector: l.effector.clone(),
                node: node.id.clone(),
                side: node.side,
                girdle: girdle_of[i],
                rest: l.contact.to_array(),
                attach: l.attach.to_array(),
                reach_min: l.reach.0,
                reach_max: l.reach.1,
                contact_radius: l.radius,
            }
        })
        .collect();

    // Chains and orients.
    let mut chains: Vec<Chain> = Vec::new();
    let mut orients: Vec<(usize, String)> = Vec::new();
    let articulating =
        |segs: &[thrum_gen_core::Segment]| -> Vec<String> { segs.iter().filter(|s| s.joint.kind != JointKind::Fixed).map(|s| s.id.clone()).collect() };
    let chain_len = |joints: &[String]| -> f32 { joints.iter().filter_map(|j| bone_ix.get(j.as_str())).map(|&b| rig.bones[b].length).sum() };
    let mut chain_nodes: Vec<usize> = Vec::new();
    for (ni, node) in graph.nodes.iter().enumerate() {
        if node.id == root.id {
            if node.segments.len() >= 2 {
                let joints = articulating(&node.segments[1..]);
                if !joints.is_empty() {
                    chains.push(Chain { control: node.id.clone(), length: chain_len(&joints), joints });
                    chain_nodes.push(ni);
                }
            }
            continue;
        }
        if is_limb(node, &root.id) || is_face_kind(node.kind) || node.kind == StructureKind::Digit {
            continue;
        }
        let joints = articulating(&node.segments);
        if joints.len() >= 2 {
            chains.push(Chain { control: node.id.clone(), length: chain_len(&joints), joints });
            chain_nodes.push(ni);
        } else if joints.len() == 1 {
            let seg = node.segments.iter().find(|s| s.id == joints[0]);
            if seg.is_some_and(|s| s.joint.kind == JointKind::Ball) {
                orients.push((ni, joints[0].clone()));
            }
        }
    }

    // Reference length (section 3).
    let reference_length = if supports.is_empty() {
        let longest = chains.iter().map(|c| c.length).fold(0.0f32, f32::max);
        let axial: f32 =
            graph.nodes.iter().filter(|n| n.id == root.id || matches!(n.kind, StructureKind::Neck | StructureKind::Tail)).map(AnatomyNode::chain_length).sum();
        (0.25 * longest.max(axial)).max(1e-3)
    } else {
        supports.iter().map(|s| (v3(s.rest) - v3(s.attach)).length()).sum::<f32>() / supports.len() as f32
    };

    let mirror_node = |node: &AnatomyNode| node.mirror_of.clone().filter(|m| graph.node(m).is_some());
    let mut controls: Vec<Control> = Vec::new();

    // Geometric directions (section 4.4): chain joints move the chain's tip, orients and eyes
    // their own bone's end.
    let mut axes: BTreeMap<String, JointAxes> = BTreeMap::new();
    for (chain, &ni) in chains.iter().zip(&chain_nodes) {
        let tip = graph.nodes[ni].segments.last().map_or(Vec3::ZERO, |s| v3(s.end));
        for j in &chain.joints {
            let b = ix(j)?;
            axes.insert(j.clone(), joint_axes(&frames, b, &rig.bones[b].joint, tip));
        }
    }
    let eye_nodes = graph.nodes.iter().filter(|n| n.kind == StructureKind::Eye && !n.segments.is_empty());
    for seg in orients.iter().filter_map(|(ni, bone)| graph.nodes[*ni].segments.iter().find(|s| s.id == *bone)).chain(eye_nodes.map(|n| &n.segments[0])) {
        let b = ix(&seg.id)?;
        axes.insert(seg.id.clone(), joint_axes(&frames, b, &rig.bones[b].joint, v3(seg.end)));
    }
    let axes_of = |bone: &str| axes.get(bone).copied().unwrap_or(JointAxes::RAW);

    // root
    let mut c = control("root", ControlKind::Root, "", Vec::new(), Side::Center, None, "where the creature is in the world");
    let k = ControlKind::Root;
    c.components = vec![
        comp("x", Unit::Metres, 0.0, -UNBOUNDED, UNBOUNDED, k, "world position on the ground plane"),
        comp("y", Unit::Metres, 0.0, -UNBOUNDED, UNBOUNDED, k, "height above the support plane"),
        comp("z", Unit::Metres, 0.0, -UNBOUNDED, UNBOUNDED, k, "world position on the ground plane"),
        comp("heading", Unit::Deg, 0.0, -UNBOUNDED, UNBOUNDED, k, "rotation about +Y; 0 faces +Z; unbounded"),
    ];
    controls.push(c);

    // body
    let bj = &rig.bones[body_bone].joint;
    let k = ControlKind::Body;
    let mut c = control("body", k, "", vec![body_seg.id.clone()], Side::Center, None, "the mass of the creature relative to the root (the hips)");
    c.components = vec![
        comp("move.x", Unit::Len, 0.0, -1.0, 1.0, k, "translation in the root frame"),
        comp("move.y", Unit::Len, 0.0, -1.0, 1.0, k, "translation in the root frame"),
        comp("move.z", Unit::Len, 0.0, -1.0, 1.0, k, "translation in the root frame"),
        comp("pitch", Unit::Deg, 0.0, bj.min_deg[0], bj.max_deg[0], k, "rotation about the root frame's X"),
        comp("yaw", Unit::Deg, 0.0, -UNBOUNDED, UNBOUNDED, k, "rotation about the root frame's Y; unbounded"),
        comp("roll", Unit::Deg, 0.0, bj.min_deg[2], bj.max_deg[2], k, "rotation about the root frame's Z"),
        comp("squash", Unit::Range, 0.0, -0.35, 0.35, k, "compressed (-) or stretched (+) along the trunk axis, volume kept"),
    ];
    controls.push(c);

    // attitude
    let k = ControlKind::Attitude;
    let mut c = control("attitude", k, "", Vec::new(), Side::Center, None, "whole-body descriptors expanded onto lower channels");
    c.components = vec![
        comp("posture", Unit::Range, 0.0, -1.0, 1.0, k, "slumped (-) or upright (+)"),
        comp("crouch", Unit::Unit, 0.0, 0.0, 1.0, k, "lowers the body over its supports"),
        comp("lean", Unit::Range, 0.0, -1.0, 1.0, k, "weight over the back (-) or front (+) supports"),
        comp("shift", Unit::Range, 0.0, -1.0, 1.0, k, "weight toward the left (+) or right supports"),
        comp("stance_width", Unit::Range, 0.0, -1.0, 1.0, k, "supports toward (-) or away from (+) the midline"),
        comp("arch", Unit::Range, 0.0, -1.0, 1.0, k, "back rounded (+) or hollowed (-)"),
        comp("tuck", Unit::Unit, 0.0, 0.0, 1.0, k, "the closed, small shape"),
    ];
    controls.push(c);

    // chains
    let k = ControlKind::Chain;
    for (chain, &ni) in chains.iter().zip(&chain_nodes) {
        let node = &graph.nodes[ni];
        let mut c = control(&node.id, k, &node.id, chain.joints.clone(), node.side, mirror_node(node), "a chain of joints moved as one");
        c.components = vec![
            comp("bend", Unit::Range, 0.0, -1.0, 1.0, k, "pitch distributed over all joints; positive lifts the tip dorsally"),
            comp("sway", Unit::Range, 0.0, -1.0, 1.0, k, "yaw distributed over all joints; positive toward the left"),
            comp("twist", Unit::Range, 0.0, -1.0, 1.0, k, "roll about the chain axis, distributed"),
            comp("bias", Unit::Range, 0.0, -1.0, 1.0, k, "moves bend, sway and twist toward the base (-) or the tip (+)"),
            comp("curl", Unit::Range, 0.0, -1.0, 1.0, k, "pitch weighted toward the tip"),
            comp("curl.side", Unit::Range, 0.0, -1.0, 1.0, k, "yaw weighted toward the tip"),
            comp("lift", Unit::Range, 0.0, -1.0, 1.0, k, "pitch of the base joint only"),
            comp("turn", Unit::Range, 0.0, -1.0, 1.0, k, "yaw of the base joint only"),
            comp("wave.amp", Unit::Range, 0.0, -1.0, 1.0, k, "amplitude of a travelling lateral wave"),
            comp("wave.phase", Unit::Unit, 0.0, -UNBOUNDED, UNBOUNDED, k, "phase of the wave in cycles"),
            comp("wave.count", Unit::Unit, 1.0, 0.0, 3.0, k, "wavelengths along the chain"),
            comp("stretch", Unit::Range, 0.0, -0.25, 0.25, k, "lengthen (+) or shorten (-) with volume kept"),
        ];
        controls.push(c);
    }

    // orients
    let k = ControlKind::Orient;
    for (ni, bone) in &orients {
        let node = &graph.nodes[*ni];
        let j = &rig.bones[ix(bone)?].joint;
        let ax = axes_of(bone);
        let (p0, p1) = range_along(ax.lift, j);
        let (y0, y1) = range_along(ax.yaw, j);
        let mut c = control(&node.id, k, &node.id, vec![bone.clone()], node.side, mirror_node(node), "orientation of a single-bone part");
        c.components = vec![
            comp("pitch", Unit::Deg, 0.0, p0, p1, k, "swing that raises the tip (positive up)"),
            comp("yaw", Unit::Deg, 0.0, y0, y1, k, "swing that moves the tip toward the left (positive)"),
            comp("roll", Unit::Deg, 0.0, j.min_deg[1], j.max_deg[1], k, "twist about the bone's own axis"),
        ];
        controls.push(c);
    }

    // look: neck chains and head together (section 4.3)
    let head_orient = orients.iter().find(|(ni, _)| graph.nodes[*ni].kind == StructureKind::Head);
    let has_neck = chains.iter().zip(&chain_nodes).any(|(_, &ni)| graph.nodes[ni].kind == StructureKind::Neck);
    if head_orient.is_some() && has_neck {
        let k = ControlKind::Attitude;
        let mut c = control("look", k, "", Vec::new(), Side::Center, None, "a look direction distributed over the neck and the head");
        c.components = vec![
            comp("yaw", Unit::Range, 0.0, -1.0, 1.0, k, "toward the left (+); 1 is the combined range of neck and head"),
            comp("pitch", Unit::Range, 0.0, -1.0, 1.0, k, "up (+); 1 is the combined range of neck and head"),
        ];
        controls.push(c);
    }

    // effectors
    let k = ControlKind::Effector;
    for l in &limbs {
        let node = &graph.nodes[l.node];
        let mirror = mirror_node(node).and_then(|m| {
            let end = l.effector.rsplit('/').next().unwrap_or("tip");
            let id = format!("{m}/{end}");
            limbs.iter().any(|o| o.effector == id).then_some(id)
        });
        let (ik_n, follow_n) = if l.support { (1.0, 0.0) } else { (0.0, 1.0) };
        let mut c = control(&l.effector, k, &node.id, l.bones.clone(), node.side, mirror, "the end of a limb as a thing with a position");
        c.components = vec![
            comp("pos.x", Unit::Len, 0.0, -1.0, 1.0, k, "offset from the rest position"),
            comp("pos.y", Unit::Len, 0.0, -0.5, 1.5, k, "offset from the rest position"),
            comp("pos.z", Unit::Len, 0.0, -1.5, 1.5, k, "offset from the rest position"),
            comp("pitch", Unit::Deg, 0.0, -90.0, 90.0, k, "end segment about the root frame's X, toe down positive"),
            comp("roll", Unit::Deg, 0.0, -90.0, 90.0, k, "end segment about its own axis"),
            comp("roll.toe", Unit::Deg, 0.0, -45.0, 60.0, k, "rolls the end segment about its distal end, lifting the heel"),
            comp("swivel", Unit::Deg, 0.0, -90.0, 90.0, k, "the mid joint about the line from attachment to effector"),
            comp("stretch", Unit::Range, 0.0, -0.25, 0.25, k, "lengthen beyond reach by this fraction, volume kept"),
            comp("ik", Unit::Unit, ik_n, 0.0, 1.0, k, "1: solved to reach the effector; 0: joints driven directly"),
            comp("follow", Unit::Unit, follow_n, 0.0, 1.0, k, "1: the rest position moves with the body"),
        ];
        controls.push(c);
    }

    // gaze
    let eyes: Vec<&AnatomyNode> = graph.nodes.iter().filter(|n| n.kind == StructureKind::Eye && !n.segments.is_empty()).collect();
    let mut gaze_exists = false;
    if let Some(eye) = eyes.first() {
        gaze_exists = true;
        let j = &rig.bones[ix(&eye.segments[0].id)?].joint;
        let ax = axes_of(&eye.segments[0].id);
        let ((p0, p1), (y0, y1)) = (range_along(ax.lift, j), range_along(ax.yaw, j));
        let k = ControlKind::Gaze;
        let bones = eyes.iter().map(|e| e.segments[0].id.clone()).collect();
        let mut c = control("gaze", k, "", bones, Side::Center, None, "where both eyes point relative to the head");
        c.components = vec![
            comp("yaw", Unit::Deg, 0.0, y0, y1, k, "both eyes; positive toward the left"),
            comp("pitch", Unit::Deg, 0.0, p0, p1, k, "both eyes; positive upward"),
            comp("converge", Unit::Unit, 0.0, 0.0, 1.0, k, "each eye turns toward the midline"),
        ];
        for side in ["left", "right"] {
            let want = if side == "left" { Side::Left } else { Side::Right };
            if eyes.iter().any(|e| e.side == want) {
                c.components.push(comp(&format!("{side}.yaw"), Unit::Deg, 0.0, y0, y1, k, "offset for one eye"));
                c.components.push(comp(&format!("{side}.pitch"), Unit::Deg, 0.0, p0, p1, k, "offset for one eye"));
            }
        }
        controls.push(c);
    }

    // face
    let morphs: BTreeSet<&str> = mesh.map(|m| m.morphs.iter().map(|t| t.name.as_str()).collect()).unwrap_or_default();
    let face = face_control(rig, &morphs);
    let face_names: BTreeSet<String> = face.as_ref().map(|f| f.components.iter().map(|c| c.name.clone()).collect()).unwrap_or_default();
    if let Some(f) = face {
        controls.push(f);
    }

    // joints
    let k = ControlKind::Joint;
    for bone in rig.bones.iter().skip(1) {
        let node = graph.node(&bone.node);
        let side = node.map(|n| n.side).unwrap_or(Side::Center);
        let mirror = node.and_then(mirror_node).and_then(|m| {
            let rest = bone.id.strip_prefix(&format!("{}/", bone.node))?;
            let other = format!("{m}/{rest}");
            bone_ix.contains_key(other.as_str()).then(|| format!("joint:{other}"))
        });
        let j = &bone.joint;
        let mut c = control(&format!("joint:{}", bone.id), k, &bone.node, vec![bone.id.clone()], side, mirror, "raw control of one bone");
        match j.kind {
            JointKind::Ball => {
                c.components.push(comp("swing.x", Unit::Deg, 0.0, j.min_deg[0], j.max_deg[0], k, "swing about local X"));
                c.components.push(comp("swing.z", Unit::Deg, 0.0, j.min_deg[2], j.max_deg[2], k, "swing about local Z"));
                c.components.push(comp("twist", Unit::Deg, 0.0, j.min_deg[1], j.max_deg[1], k, "twist about local Y"));
            }
            JointKind::Hinge => c.components.push(comp("rx", Unit::Deg, 0.0, j.min_deg[0], j.max_deg[0], k, "hinge angle about local X")),
            JointKind::Fixed => {}
        }
        for t in ["tx", "ty", "tz"] {
            c.components.push(comp(t, Unit::Len, 0.0, -1.0, 1.0, k, "translation in the parent frame"));
        }
        for s in ["sx", "sy", "sz"] {
            c.components.push(comp(s, Unit::Unit, 1.0, 0.25, 4.0, k, "scale along a local axis"));
        }
        controls.push(c);
    }
    controls.sort_by(|a, b| a.id.cmp(&b.id));

    // drivers
    let mut drivers = Vec::new();
    if gaze_exists {
        for side in ["left", "right"] {
            let name = format!("lid.upper.{side}");
            if face_names.contains(&name) {
                drivers.push(ControlDriver {
                    id: format!("{name}.gaze"),
                    target: format!("face:{name}"),
                    source: "gaze:pitch".to_string(),
                    factor: -0.3,
                    offset: 0.0,
                });
            }
        }
    }
    validate_drivers(&drivers)?;

    // groups
    let groups = make_groups(graph, &controls, &limbs, &chains, &chain_nodes, &orients, &root.id);

    // modes (section 8)
    let mut modes = Vec::new();
    if supports.len() >= 2 {
        modes.extend(["walk", "trot", "run", "pace", "bound"].map(String::from));
    }
    // Trunk, neck and tail chains together, as the locomotion crate counts them.
    let axial_bones: usize = chains
        .iter()
        .zip(&chain_nodes)
        .filter(|(c, &ni)| c.control == root.id || matches!(graph.nodes[ni].kind, StructureKind::Neck | StructureKind::Tail))
        .map(|(c, _)| c.joints.len())
        .sum();
    if supports.is_empty() && axial_bones >= 4 {
        modes.push("slither".to_string());
    }
    let flight = limbs.iter().filter(|l| l.flight).count();
    if flight >= 2 {
        modes.push("flap".to_string());
    }

    // landmarks
    let landmarks = make_landmarks(graph, rig, &frames, &limbs, &chain_nodes, body_bone)?;

    let total: f32 = match landmarks.get("com") {
        Some(LandmarkDef::Com(c)) => c.masses.iter().map(|m| m.mass).sum(),
        _ => 0.0,
    };
    let mass_kg = if graph.mass_kg.is_finite() && graph.mass_kg > 0.0 { graph.mass_kg } else { total };

    let mut art = Articulation {
        schema: ARTICULATION_SCHEMA.to_string(),
        signature: String::new(),
        proportion_key: String::new(),
        reference_length,
        mass_kg,
        body: BodyDef { bone: body_seg.id.clone(), height: body_origin.y, axis: axis.to_array() },
        controls,
        chains,
        supports,
        girdles,
        landmarks,
        groups,
        modes,
        drivers,
        axes,
        proxies: crate::collide::derive_proxies(graph, rig),
    };
    art.signature = signature(&art);
    art.proportion_key = proportion_key(&art);
    Ok(art)
}
