//! Discovery of the controllable body parts from the anatomy graph and rig.
//!
//! Nothing here assumes bone counts: limbs are found by role, spine/neck/tail
//! bones by node kind, and every bone is addressed by its rig index.

use glam::{Mat4, Quat, Vec3};
use thrum_gen_core::{AnatomyGraph, AnatomyNode, JointKind, OntogenError, Result, RigData, Side, StructureKind};

pub(crate) const DEG: f32 = std::f32::consts::PI / 180.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Family {
    Quadruped,
    Biped,
    /// Three or more weight-bearing limb structures: a horizontal trunk with no gait.
    Multiped,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Group {
    Front,
    Hind,
    Biped,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BoneKind {
    Plain,
    LegUpper(usize),
    LegLower(usize),
    LegFoot(usize),
    ArmLower(usize),
}

/// A supporting limb: hip, knee and ankle chain plus the ground-contact anchor.
pub(crate) struct Leg {
    pub id: String,
    pub side: Side,
    pub group: Group,
    /// Bind position of the hip (start of `upper`).
    pub hip: Vec3,
    /// Bind position of the ankle (start of `foot`).
    pub ankle: Vec3,
    /// Bind position of the ground-contact anchor.
    pub anchor: Vec3,
    /// Anchor expressed in the foot bone's bind frame.
    pub q_anchor: Vec3,
    /// Largest distance from the anchor to either end of the foot bone: how far
    /// pitching the foot about the anchor can swing the bone below it.
    pub foot_reach: f32,
    /// Largest toe-down pitch (rad) about the anchor that keeps the far end of the foot above
    /// the ground: how far the heel may roll up at toe-off.
    pub toe_safe: f32,
    /// Translation of `lower` in the `upper` frame.
    pub k: Vec3,
    /// Length of the lower segment.
    pub l2: f32,
    pub q_low: Quat,
    pub q_foot: Quat,
    pub foot_bind_rot: Quat,
    /// Bind hinge axis of the knee in model space (the pole of the IK).
    pub n0: Vec3,
    /// Hip to anchor distance in bind pose.
    pub length: f32,
    pub knee: (f32, f32),
    pub ankle_lim: (f32, f32),
    pub alpha: f32,
    pub beta: f32,
    pub psi: f32,
    pub branch: f32,
}

impl Leg {
    pub fn k2(&self) -> f32 {
        self.k.length_squared() + self.l2 * self.l2
    }
    pub fn r(&self) -> f32 {
        (self.alpha * self.alpha + self.beta * self.beta).sqrt().max(1e-9)
    }
    /// Longest hip to ankle distance reachable with the knee hinge.
    pub fn dmax(&self) -> f32 {
        (self.k2() + 2.0 * self.r()).max(0.0).sqrt()
    }
    pub fn dmin(&self) -> f32 {
        (self.k2() - 2.0 * self.r()).max(0.0).sqrt()
    }
}

pub(crate) struct Arm {
    pub side: Side,
    pub upper: usize,
    pub lower: usize,
    /// Sign of the hinge angle that swings the forearm forward.
    pub flex_sign: f32,
    pub lim: (f32, f32),
    /// Same-side supporting leg, whose gait phase the arm opposes.
    pub partner: Option<usize>,
}

pub(crate) struct Ear {
    pub side: Side,
    pub bones: Vec<usize>,
}

/// A face control bone and the side of the head it sits on.
pub(crate) struct Control {
    pub side: Side,
    pub bone: usize,
}

/// Face control bones (docs/organism.md, section 11). Every list may be empty.
#[derive(Default)]
pub(crate) struct Controls {
    pub jaw: Option<usize>,
    pub eyes: Vec<Control>,
    pub upper_lids: Vec<Control>,
    pub lower_lids: Vec<Control>,
    pub brows: Vec<Control>,
}

pub(crate) struct Model<'a> {
    pub rig: &'a RigData,
    pub family: Family,
    pub n: usize,
    pub parent: Vec<Option<usize>>,
    pub bind_t: Vec<Vec3>,
    pub bind_q: Vec<Quat>,
    pub bind_wq: Vec<Quat>,
    pub bind_wp: Vec<Vec3>,
    pub kind: Vec<BoneKind>,
    pub torso: Vec<usize>,
    pub neck: Vec<usize>,
    pub skull: Option<usize>,
    pub tail: Vec<usize>,
    pub ears: Vec<Ear>,
    pub legs: Vec<Leg>,
    pub arms: Vec<Arm>,
    pub lref: f32,
    /// Unit vector along the torso from pelvis to chest.
    pub axis: Vec3,
    /// Bind height of the torso `belly` anchor, when present.
    pub belly_y: Option<f32>,
    pub controls: Controls,
    /// `log2` of body mass relative to a reference density times leg length cubed,
    /// clamped to `-2..2`. Zero when the graph carries no mass.
    pub heft: f32,
    /// Forward shift of the body (m) that brings the centre of mass over the support.
    pub com_dz: f32,
    /// Pelvis pitch (rad, positive nose down) that evens out fore and hind limb length.
    pub pitch_bias: f32,
    /// Per bone: how floppy it is (long and thin is high), `0.3..4`, 1 for a typical bone.
    pub floppy: Vec<f32>,
    /// The graph carries a solved design (a gesture line of action).
    pub has_design: bool,
}

/// Kilograms per cubic metre of leg length that count as an average build.
/// Share of its reach a leg may use while standing.
const STAND_REACH: f32 = 0.955;
const REFERENCE_DENSITY: f32 = 250.0;

fn limits(rig: &RigData, bone: usize) -> (f32, f32) {
    let j = &rig.bones[bone].joint;
    match j.kind {
        JointKind::Fixed => (0.0, 0.0),
        _ => {
            let a = j.min_deg[0] * DEG;
            let b = j.max_deg[0] * DEG;
            (a.min(b), a.max(b))
        }
    }
}

fn find_chain(node: &AnatomyNode) -> Option<(usize, usize, usize)> {
    let find = |suffix: &str| node.segments.iter().position(|s| s.id.ends_with(&format!("/{suffix}")));
    match (find("upper"), find("lower"), find("foot")) {
        (Some(a), Some(b), Some(c)) => Some((a, b, c)),
        _ if node.segments.len() >= 3 => Some((0, 1, 2)),
        _ => None,
    }
}

/// Side from where a part sits (+X is the creature's left), falling back to the declared side
/// for parts on the midline. Node names and labels are never trusted for the sign.
fn side_at(x: f32, declared: Side) -> Side {
    if x > 1e-4 {
        Side::Left
    } else if x < -1e-4 {
        Side::Right
    } else {
        declared
    }
}

fn mat_pos(m: &[f32; 16]) -> Vec3 {
    Vec3::new(m[12], m[13], m[14])
}

fn mat_rot(m: &[f32; 16]) -> Quat {
    Quat::from_mat4(&Mat4::from_cols_array(m)).normalize()
}

impl<'a> Model<'a> {
    pub fn new(rig: &'a RigData, graph: &'a AnatomyGraph) -> Result<Model<'a>> {
        if rig.bones.is_empty() {
            return Err(
                OntogenError::new("animation.rig_mismatch", "the rig has no bones").hint("build the rig from this anatomy graph with thrum_gen_rig::build_rig")
            );
        }
        for node in &graph.nodes {
            for seg in &node.segments {
                if rig.bone_index(&seg.id).is_none() {
                    return Err(OntogenError::new("animation.rig_mismatch", format!("segment `{}` has no bone in the rig", seg.id))
                        .subject(seg.id.clone())
                        .hint("rebuild the rig from this anatomy graph with thrum_gen_rig::build_rig"));
                }
            }
        }
        let n = rig.bones.len();
        let parent: Vec<Option<usize>> = rig.bones.iter().enumerate().map(|(i, b)| b.parent.map(|p| p as usize).filter(|&p| p < i)).collect();
        let bind_t: Vec<Vec3> = rig.bones.iter().map(|b| Vec3::from_array(b.bind_local.translation)).collect();
        let bind_q: Vec<Quat> = rig.bones.iter().map(|b| Quat::from_array(b.bind_local.rotation).normalize()).collect();
        let bind_wq: Vec<Quat> = rig.bones.iter().map(|b| mat_rot(&b.bind_world)).collect();
        let bind_wp: Vec<Vec3> = rig.bones.iter().map(|b| mat_pos(&b.bind_world)).collect();
        let idx = |id: &str| rig.bone_index(id);

        let family = match crate::locomotion_of(graph) {
            "quadruped" => Family::Quadruped,
            "biped" => Family::Biped,
            "multiped" => Family::Multiped,
            _ => Family::Other,
        };

        let mut kind = vec![BoneKind::Plain; n];
        let mut torso = Vec::new();
        let mut neck = Vec::new();
        let mut skull = None;
        let mut tail = Vec::new();
        let mut ears = Vec::new();
        let mut legs: Vec<Leg> = Vec::new();
        let mut arms: Vec<Arm> = Vec::new();
        let mut belly_y = None;
        let mut axis = Vec3::Z;
        let mut controls = Controls::default();

        for node in &graph.nodes {
            let bones: Vec<usize> = node.segments.iter().filter_map(|s| idx(&s.id)).collect();
            match node.kind {
                StructureKind::Torso if torso.is_empty() => {
                    torso = bones.clone();
                    if let (Some(first), Some(last)) = (node.segments.first(), node.segments.last()) {
                        let d = Vec3::from_array(last.end) - Vec3::from_array(first.start);
                        if d.length() > 1e-6 {
                            axis = d.normalize();
                        }
                    }
                    belly_y = node.anchors.get("belly").map(|a| a.position[1]);
                }
                StructureKind::Neck => neck.extend(bones.iter().copied()),
                StructureKind::Head => {
                    skull = node
                        .segments
                        .iter()
                        .position(|s| s.id.ends_with("/skull"))
                        .or(if node.segments.is_empty() { None } else { Some(0) })
                        .and_then(|i| idx(&node.segments[i].id));
                }
                StructureKind::Tail => tail.extend(bones.iter().copied()),
                StructureKind::Ear => {
                    let side = side_at(bones.first().map_or(0.0, |&b| bind_wp[b].x), node.side);
                    ears.push(Ear { side, bones: bones.clone() })
                }
                StructureKind::Jaw => {
                    if controls.jaw.is_none() {
                        controls.jaw = bones.first().copied();
                    }
                }
                StructureKind::Eye => controls.eyes.extend(bones.first().map(|&bone| Control { side: side_at(bind_wp[bone].x, node.side), bone })),
                StructureKind::Brow => controls.brows.extend(bones.first().map(|&bone| Control { side: side_at(bind_wp[bone].x, node.side), bone })),
                StructureKind::Eyelid => {
                    let list = if node.id.contains("lower") { &mut controls.lower_lids } else { &mut controls.upper_lids };
                    list.extend(bones.first().map(|&bone| Control { side: side_at(bind_wp[bone].x, node.side), bone }));
                }
                _ => {}
            }
            let locomotion = thrum_gen_core::body_plan::is_weight_bearing(node.kind, &node.role);
            let manipulation = node.role.starts_with("manipulation.");
            if !(locomotion || manipulation) {
                continue;
            }
            let Some((iu, il, ifoot)) = find_chain(node) else {
                continue;
            };
            let (Some(upper), Some(lower), Some(foot)) = (idx(&node.segments[iu].id), idx(&node.segments[il].id), idx(&node.segments[ifoot].id)) else {
                continue;
            };
            if parent[lower] != Some(upper) || parent[foot] != Some(lower) {
                continue;
            }
            if manipulation {
                let xw = bind_wq[lower] * Vec3::X;
                let yw = bind_wq[lower] * Vec3::Y;
                let flex_sign = if xw.cross(yw).z >= 0.0 { 1.0 } else { -1.0 };
                arms.push(Arm { side: side_at(bind_wp[upper].x, node.side), upper, lower, flex_sign, lim: limits(rig, lower), partner: None });
                continue;
            }
            let rest = &node.role["locomotion.".len()..];
            let group = if rest.starts_with("front") {
                Group::Front
            } else if rest.starts_with("hind") {
                Group::Hind
            } else if rest.starts_with("leg") {
                Group::Biped
            } else {
                Group::Other
            };
            let hip = bind_wp[upper];
            let ankle = bind_wp[foot];
            let anchor = node.anchors.get("foot").map(|a| Vec3::from_array(a.position)).unwrap_or_else(|| Vec3::from_array(node.segments[ifoot].end));
            let k = bind_t[lower];
            let l2 = bind_t[foot].length();
            let q_low = bind_q[lower];
            let alpha = k.dot(q_low * Vec3::Y) * l2;
            let beta = k.dot(q_low * Vec3::Z) * l2;
            let psi = beta.atan2(alpha);
            let knee = limits(rig, lower);
            let branch = if psi.abs() > 2.0 * DEG {
                -psi.signum()
            } else if knee.1 >= -knee.0 {
                1.0
            } else {
                -1.0
            };
            let q_anchor = bind_wq[foot].inverse() * (anchor - ankle);
            let foot_len = (Vec3::from_array(node.segments[ifoot].end) - Vec3::from_array(node.segments[ifoot].start)).length();
            let foot_reach = q_anchor.length().max((Vec3::Y * foot_len - q_anchor).length());
            let toe = Vec3::from_array(node.segments[ifoot].end) - anchor;
            let toe_safe = if toe.z > 1e-4 { (0.9 * toe.y.max(0.0).atan2(toe.z)).min(0.5) } else { 0.5 };
            let li = legs.len();
            kind[upper] = BoneKind::LegUpper(li);
            kind[lower] = BoneKind::LegLower(li);
            kind[foot] = BoneKind::LegFoot(li);
            legs.push(Leg {
                id: node.id.clone(),
                side: side_at(anchor.x, node.side),
                group,
                hip,
                ankle,
                anchor,
                q_anchor,
                foot_reach,
                toe_safe,
                k,
                l2,
                q_low,
                q_foot: bind_q[foot],
                foot_bind_rot: bind_wq[foot],
                n0: bind_wq[lower] * Vec3::X,
                length: (anchor - hip).length(),
                knee,
                ankle_lim: limits(rig, foot),
                alpha,
                beta,
                psi,
                branch,
            });
        }

        for (ai, arm) in arms.iter_mut().enumerate() {
            arm.partner = legs.iter().position(|l| l.side == arm.side);
            kind[arm.lower] = BoneKind::ArmLower(ai);
        }

        let lref = if legs.is_empty() { (graph.height() * 0.5).max(0.1) } else { legs.iter().map(|l| l.length).sum::<f32>() / legs.len() as f32 };

        let mass = graph.mass_kg;
        let heft = if mass.is_finite() && mass > 0.0 { (mass / (REFERENCE_DENSITY * lref * lref * lref)).log2().clamp(-2.0, 2.0) } else { 0.0 };
        let com = graph.center_of_mass;
        let com_dz = if mass.is_finite() && mass > 0.0 && !legs.is_empty() && com.iter().all(|v| v.is_finite()) {
            let support_z = legs.iter().map(|l| l.anchor.z).sum::<f32>() / legs.len() as f32;
            ((support_z - com[2]) * 0.7).clamp(-0.03 * lref, 0.03 * lref)
        } else {
            0.0
        };
        let mean_len = |g: Group| {
            let v: Vec<f32> = legs.iter().filter(|l| l.group == g).map(|l| l.length).collect();
            if v.is_empty() {
                None
            } else {
                Some(v.iter().sum::<f32>() / v.len() as f32)
            }
        };
        let pitch_bias = match (mean_len(Group::Front), mean_len(Group::Hind)) {
            (Some(fore), Some(hind)) if fore > 1e-6 => (-0.3 * (hind / fore - 1.0)).clamp(-3.0 * DEG, 3.0 * DEG),
            _ => 0.0,
        };

        let mut floppy = vec![1.0f32; n];
        for node in &graph.nodes {
            for seg in &node.segments {
                if let Some(i) = idx(&seg.id) {
                    let len = (Vec3::from_array(seg.end) - Vec3::from_array(seg.start)).length();
                    let r = 0.25 * (seg.radii_start[0] + seg.radii_start[1] + seg.radii_end[0] + seg.radii_end[1]);
                    if r > 1e-5 {
                        floppy[i] = (len / r / 6.0).clamp(0.3, 4.0);
                    }
                }
            }
        }

        Ok(Model {
            rig,
            family,
            n,
            parent,
            bind_t,
            bind_q,
            bind_wq,
            bind_wp,
            kind,
            torso,
            neck,
            skull,
            tail,
            ears,
            legs,
            arms,
            lref,
            axis,
            belly_y,
            controls,
            heft,
            com_dz,
            pitch_bias,
            floppy,
            has_design: graph.design.is_some(),
        })
    }

    pub fn pelvis(&self) -> Option<usize> {
        self.torso.first().copied()
    }

    pub fn spine(&self) -> &[usize] {
        if self.torso.is_empty() {
            &[]
        } else {
            &self.torso[1..]
        }
    }

    /// How far the pelvis must sit below its bind height so that no leg has to
    /// stretch past the `reach` fraction of its reach when the ankle is `e` metres further
    /// along the body and `lat` metres sideways from its bind position.
    pub fn drop_for(&self, e: f32, lat: f32, reach: f32) -> f32 {
        let mut drop = 0.0f32;
        for leg in &self.legs {
            let target = reach * leg.dmax();
            let dv0 = leg.hip.y - leg.ankle.y;
            let hx = (leg.ankle.x - leg.hip.x).abs() + lat;
            let hz = (leg.ankle.z - leg.hip.z).abs() + e;
            let dv = (target * target - hx * hx - hz * hz).max(0.0).sqrt();
            drop = drop.max(dv0 - dv);
        }
        drop.clamp(0.0, 0.5 * self.legs.iter().map(|l| l.hip.y).fold(0.0, f32::max))
    }

    /// Drop for a standing pose: the legs may stretch to `STAND_REACH` of their reach, so a
    /// creature already standing with bent legs does not lower itself at all.
    pub fn stand_drop(&self, e: f32, lat: f32) -> f32 {
        self.drop_for(e, lat, STAND_REACH)
    }

    /// How far the pelvis can rise above its standing height before a leg would have to
    /// stretch past 97.5% of its reach (never negative).
    pub fn stand_headroom(&self) -> f32 {
        let drop = self.stand_drop(0.0, 0.0);
        let mut room = f32::MAX;
        for leg in &self.legs {
            let dv = leg.hip.y - leg.ankle.y - drop;
            let hx = leg.ankle.x - leg.hip.x;
            let hz = leg.ankle.z - leg.hip.z;
            room = room.min(0.975 * leg.dmax() - (dv * dv + hx * hx + hz * hz).sqrt());
        }
        if room == f32::MAX {
            0.0
        } else {
            room.max(0.0)
        }
    }
}
