//! `DeformSpec::recommended`: a starting spec derived from the articulation, the rig and the
//! skinned mesh, with stable element ids.

use crate::linalg::v3;
use crate::rigedit::twist_child;
use crate::select::{is_helper, node_bones, Polyline};
use crate::spec::*;
use std::collections::BTreeSet;
use thrum_gen_core::{MeshData, RigData};
use thrum_gen_rig::{Articulation, ControlKind};

/// A twist range above this (degrees) earns twist helpers.
const TWIST_RANGE_DEG: f32 = 60.0;
/// Joint regions span this many local limb radii on each side of the joint.
const JOINT_RADII: f32 = 1.5;

fn id_part(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' { c.to_ascii_lowercase() } else { '.' }).collect()
}

struct Node<'a> {
    name: &'a str,
    verts: Vec<usize>,
}

fn nodes_with_vertices<'a>(mesh: &'a MeshData) -> Vec<Node<'a>> {
    let mut out: Vec<Node> = mesh.region_names.iter().map(|n| Node { name: n.as_str(), verts: Vec::new() }).collect();
    for (i, &r) in mesh.regions.iter().enumerate() {
        if let Some(n) = out.get_mut(r as usize) {
            n.verts.push(i);
        }
    }
    out.retain(|n| !n.verts.is_empty());
    out
}

/// Mean distance of a node's vertices from its bind chain.
fn limb_radius(mesh: &MeshData, line: &Polyline, verts: &[usize]) -> f32 {
    let len = line.length();
    if verts.is_empty() || len <= 0.0 {
        return 0.0;
    }
    let sum: f32 = verts
        .iter()
        .map(|&i| {
            let p = v3(mesh.positions[i]);
            let s = line.project(p).clamp(0.0, len);
            (p - line.at_fraction(s / len).0).length()
        })
        .sum();
    sum / verts.len() as f32
}

/// True when the skin weights switch from the parent side to the child side of the joint at
/// `chain[k]` over less than `radius`: the share on `chain[k..]` goes from 0.1 to 0.9 within a
/// shorter distance along the chain than the limb is thick.
fn sharp_joint(mesh: &MeshData, rig: &RigData, chain: &[usize], k: usize, line: &Polyline, verts: &[usize], radius: f32) -> bool {
    let nv = mesh.positions.len();
    if mesh.joints.len() != nv || mesh.weights.len() != nv || radius <= 0.0 {
        return false;
    }
    let child: Vec<usize> = chain[k..].to_vec();
    let on = |j: usize| child.contains(&j) || (is_helper(rig, j) && rig.bones[j].parent.is_some_and(|p| child.contains(&(p as usize))));
    let origin = line.cum[k];
    let (mut lo, mut hi) = (f32::MIN, f32::MAX);
    for &i in verts {
        let s = line.project(v3(mesh.positions[i])) - origin;
        if s.abs() > 2.0 * radius {
            continue;
        }
        let w: f32 = (0..4).filter(|&q| mesh.weights[i][q] > 0.0 && on(mesh.joints[i][q] as usize)).map(|q| mesh.weights[i][q]).sum();
        if w <= 0.1 {
            lo = lo.max(s);
        }
        if w >= 0.9 {
            hi = hi.min(s);
        }
    }
    lo > f32::MIN && hi < f32::MAX && hi - lo < radius
}

fn selector(atoms: Vec<Atom>) -> Selector {
    Selector { include: atoms, exclude: Vec::new(), feather: 0.0 }
}

impl DeformSpec {
    /// A starting spec for a creature without one (ids `auto.skin.<node>`, `auto.volume.<node>`,
    /// `auto.twist.<bone>`, bone ids with `/` written as `.`):
    ///
    /// * skin smoothing over the joints of chains and limbs whose weights switch sides over less
    ///   than the local limb radius, each joint region spanning 1.5 radii on either side;
    /// * a bulge `volume` element on every limb, neck and tail node;
    /// * when the body has `body:squash`, a volume element with that channel as cross-scale
    ///   over the bands where the squashed body bone meets its children (`auto.band.<node>`),
    ///   spanning 1.5 child-limb radii on either side of each attachment, on the child's node;
    /// * two twist helpers on the parent of every joint whose twist range exceeds 60 degrees;
    /// * no correctives.
    ///
    /// Nodes without vertices get nothing. Smooth weights are left alone: smoothing an already
    /// wide blend spreads the collapse of a deep bend instead of reducing it.
    pub fn recommended(art: &Articulation, mesh: &MeshData, rig: &RigData) -> DeformSpec {
        let mut spec = DeformSpec::empty("auto");
        spec.name = "Recommended deformation".to_string();
        spec.binding.signature = Some(art.signature.clone());
        let l = art.reference_length.max(1e-6);
        let nodes = nodes_with_vertices(mesh);
        let node_of = |name: &str| nodes.iter().find(|n| n.name == name);

        // Chains and limbs, as bone lists per node.
        let mut lists: Vec<(String, Vec<usize>)> = Vec::new();
        for c in &art.controls {
            let bones: Vec<usize> = match c.kind {
                ControlKind::Chain => art.chain(&c.id).map_or(Vec::new(), |ch| ch.joints.iter().filter_map(|j| rig.bone_index(j)).collect()),
                ControlKind::Effector => c.bones.iter().filter_map(|b| rig.bone_index(b)).collect(),
                _ => continue,
            };
            if bones.is_empty() {
                continue;
            }
            let node = rig.bones[bones[0]].node.clone();
            if !lists.iter().any(|(n, _)| *n == node) {
                lists.push((node, bones));
            }
        }

        let mut skin = Vec::new();
        for (node, bones) in &lists {
            let Some(n) = node_of(node) else {
                continue;
            };
            let all = node_bones(rig, node);
            let line = Polyline::bind(rig, &all);
            let radius = limb_radius(mesh, &line, &n.verts);
            let mut atoms = Vec::new();
            for &b in bones {
                let Some(k) = all.iter().position(|&x| x == b) else {
                    continue;
                };
                if sharp_joint(mesh, rig, &all, k, &line, &n.verts, radius) {
                    let r = JOINT_RADII * radius / l;
                    atoms.push(Atom {
                        node: Some(node.clone()),
                        along: Some(Along { bone: rig.bones[b].id.clone(), from_len: -r, to_len: r }),
                        ..Default::default()
                    });
                }
            }
            if !atoms.is_empty() {
                skin.push(Element {
                    id: format!("auto.skin.{}", id_part(node)),
                    note: "smooths sharp weight switches at the joints".to_string(),
                    select: selector(atoms),
                    spec: ElementSpec::Skin(SkinSpec { smooth: 0.5, bias: None, max_influences: None }),
                });
            }
        }

        // Volume on limbs, necks and tails.
        let trunk = art.trunk().map(str::to_string);
        let mut volume_nodes: Vec<String> = Vec::new();
        for c in art.controls.iter().filter(|c| c.kind == ControlKind::Effector) {
            volume_nodes.push(c.node.clone());
        }
        for id in art.group("tail").iter().chain(art.group("spine")) {
            if Some(id) != trunk.as_ref() {
                if let Some(c) = art.control(id) {
                    volume_nodes.push(c.node.clone());
                }
            }
        }
        let mut seen = BTreeSet::new();
        let mut volume = Vec::new();
        for node in volume_nodes {
            if node.is_empty() || node_of(&node).is_none() || !seen.insert(node.clone()) {
                continue;
            }
            volume.push(Element {
                id: format!("auto.volume.{}", id_part(&node)),
                note: "keeps the cross-section at bent joints".to_string(),
                select: selector(vec![Atom { node: Some(node.clone()), ..Default::default() }]),
                spec: ElementSpec::Volume(VolumeSpec { bulge: Some(Bulge { strength: 0.75, max_angle_deg: 120.0 }), cross_scale: None }),
            });
        }

        // Attachment bands: where the bone `body:squash` scales meets its rigid children, the
        // squash fades across the weight band and volume is not kept. A volume element with the
        // squash channel as cross-scale restores it station by station.
        let mut bands = Vec::new();
        let squash = art.control("body").and_then(|c| c.component("squash")).is_some();
        if let (true, Some(body)) = (squash, rig.bone_index(&art.body.bone)) {
            let mut atoms = Vec::new();
            let mut band_node = None;
            for c in (0..rig.bones.len()).filter(|&c| rig.bones[c].parent == Some(body as u32) && !is_helper(rig, c)) {
                let node = rig.bones[c].node.clone();
                let Some(n) = node_of(&node) else {
                    continue;
                };
                let line = Polyline::bind(rig, &node_bones(rig, &node));
                let r = JOINT_RADII * limb_radius(mesh, &line, &n.verts) / l;
                if r <= 0.0 {
                    continue;
                }
                band_node.get_or_insert_with(|| rig.bones[body].node.clone());
                atoms.push(Atom { node: Some(node), along: Some(Along { bone: rig.bones[c].id.clone(), from_len: -r, to_len: r }), ..Default::default() });
            }
            if let Some(node) = band_node {
                bands.push(Element {
                    id: format!("auto.band.{}", id_part(&node)),
                    note: "keeps the volume where the squashed body meets rigid limbs".to_string(),
                    select: selector(atoms),
                    spec: ElementSpec::Volume(VolumeSpec {
                        bulge: Some(Bulge { strength: 0.75, max_angle_deg: 120.0 }),
                        cross_scale: Some(CrossScale { strength: 1.0, channels: vec!["body:squash".to_string()] }),
                    }),
                });
            }
        }

        // Twist helpers.
        let mut helpers = Vec::new();
        let mut on_bone = BTreeSet::new();
        for c in art.controls.iter().filter(|c| c.kind == ControlKind::Joint) {
            let Some(tw) = c.component("twist") else {
                continue;
            };
            if tw.max - tw.min <= TWIST_RANGE_DEG {
                continue;
            }
            let Some(child) = c.bones.first().and_then(|b| rig.bone_index(b)) else {
                continue;
            };
            let Some(b) = rig.bones[child].parent.map(|p| p as usize).filter(|&p| p != 0 && rig.bones[p].parent.is_some()) else {
                continue;
            };
            if is_helper(rig, b) || twist_child(rig, b) != Some(child) || node_of(&rig.bones[b].node).is_none() || !on_bone.insert(b) {
                continue;
            }
            helpers.push(Element {
                id: format!("auto.twist.{}", id_part(&rig.bones[b].id)),
                note: "carries the child's twist along the bone".to_string(),
                select: selector(vec![Atom { node: Some(rig.bones[b].node.clone()), ..Default::default() }]),
                spec: ElementSpec::Helper(HelperElement { helper: HelperSpec::Twist(TwistHelper { bone: rig.bones[b].id.clone(), count: 2 }) }),
            });
        }
        spec.elements.extend(skin);
        spec.elements.extend(volume);
        spec.elements.extend(bands);
        spec.elements.extend(helpers);
        spec
    }
}
