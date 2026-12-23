//! Hand-built anatomy graphs for tests in crates that consume an
//! [`AnatomyGraph`] but must not depend on `thrum-gen-anatomy`.
//!
//! They follow every convention real compiled graphs follow (bone naming,
//! joint roles, anchors, mirrored pairs, feet on `y = 0`), so code that works
//! on these works on compiled graphs.
//!
//! Bone naming: torso `torso/pelvis`, `torso/spine1`.., `torso/chest`; neck
//! `neck/0`..; head `head/skull`, `head/muzzle`; limbs `<node>/upper`,
//! `<node>/lower`, `<node>/foot`; tail `tail/0`..; ears `<node>/base`,
//! `<node>/tip`; horns `<node>/0`..`2`; fins `<node>/fin`.

use crate::anatomy::*;
use crate::species::StructureKind;
use std::collections::BTreeMap;

type V = [f32; 3];

fn joint(role: &str, kind: JointKind, lim: f32) -> JointDef {
    let (min_deg, max_deg) = match kind {
        JointKind::Hinge => ([-lim, 0.0, 0.0], [lim, 0.0, 0.0]),
        JointKind::Ball => ([-lim; 3], [lim; 3]),
        JointKind::Fixed => ([0.0; 3], [0.0; 3]),
    };
    JointDef { role: role.to_string(), kind, min_deg, max_deg }
}

#[allow(clippy::too_many_arguments)]
fn chain(node: &str, names: &[&str], points: &[V], radii: &[[f32; 2]], up: V, roles: &[(&str, JointKind, f32)]) -> Vec<Segment> {
    (0..names.len())
        .map(|i| Segment {
            id: format!("{node}/{}", names[i]),
            start: points[i],
            end: points[i + 1],
            up,
            radii_start: radii[i],
            radii_end: radii[i + 1],
            joint: joint(roles[i].0, roles[i].1, roles[i].2),
            shape_start: SectionShape::default(),
            shape_end: SectionShape::default(),
        })
        .collect()
}

fn anchor(position: V, direction: V, segment: u32) -> Anchor {
    Anchor { position, direction, segment }
}

#[allow(clippy::too_many_arguments)]
fn node(
    id: &str,
    structure: &str,
    kind: StructureKind,
    role: &str,
    category: NodeCategory,
    parent: Option<(&str, &str, &str)>,
    side: Side,
    mirror_of: Option<&str>,
    segments: Vec<Segment>,
    anchors: Vec<(&str, Anchor)>,
    stiffness: f32,
) -> AnatomyNode {
    let r = segments.iter().map(|s| s.radii_start[0].max(s.radii_start[1])).fold(0.0f32, f32::max);
    AnatomyNode {
        id: id.to_string(),
        structure: structure.to_string(),
        kind,
        role: role.to_string(),
        category,
        parent: parent.map(|p| p.0.to_string()),
        attach_anchor: parent.map(|p| p.1.to_string()),
        parent_segment: parent.map(|p| p.2.to_string()),
        side,
        mirror_of: mirror_of.map(str::to_string),
        segments,
        blobs: Vec::new(),
        anchors: anchors.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<BTreeMap<_, _>>(),
        blend: 0.03,
        stiffness,
        growth: 1.0,
        truncation: 1.0,
        collision_radius: r,
        tissue: Tissue::default(),
        zone: String::new(),
        parts: Vec::new(),
    }
}

fn mirror(p: V) -> V {
    [-p[0], p[1], p[2]]
}

fn finish(family: &str, nodes: Vec<AnatomyNode>) -> AnatomyGraph {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for n in &nodes {
        for s in &n.segments {
            for (p, r) in [(s.start, s.radii_start), (s.end, s.radii_end)] {
                let r = r[0].max(r[1]);
                for a in 0..3 {
                    lo[a] = lo[a].min(p[a] - r);
                    hi[a] = hi[a].max(p[a] + r);
                }
            }
        }
    }
    lo[1] = lo[1].max(0.0);
    AnatomyGraph {
        form: None,
        schema: ANATOMY_SCHEMA.to_string(),
        family: family.to_string(),
        nodes,
        bounds_min: lo,
        bounds_max: hi,
        landmarks: BTreeMap::new(),
        repairs: Vec::new(),
        mass_kg: 0.0,
        center_of_mass: [0.0; 3],
        art: BTreeMap::new(),
        design: None,
        face: BTreeMap::new(),
        sculpt: Vec::new(),
        junctions: BTreeMap::new(),
    }
}

/// A small quadruped about 0.55 m tall. `leg_scale` multiplies leg length
/// (1.0 is the reference); the body rises accordingly so feet stay on the ground.
pub fn quadruped_graph(leg_scale: f32) -> AnatomyGraph {
    let h = 0.30 * leg_scale; // hip / shoulder height
    let fwd: V = [0.0, 0.0, 1.0];
    let upv: V = [0.0, 1.0, 0.0];
    let mut nodes = Vec::new();

    nodes.push(node(
        "torso",
        "torso",
        StructureKind::Torso,
        "core",
        NodeCategory::Core,
        None,
        Side::Center,
        None,
        chain(
            "torso",
            &["pelvis", "spine1", "chest"],
            &[[0.0, h + 0.02, -0.20], [0.0, h + 0.035, -0.07], [0.0, h + 0.035, 0.07], [0.0, h + 0.03, 0.20]],
            &[[0.10, 0.11], [0.115, 0.125], [0.12, 0.135], [0.11, 0.13]],
            upv,
            &[("root", JointKind::Ball, 30.0), ("spine", JointKind::Ball, 25.0), ("spine", JointKind::Ball, 25.0)],
        ),
        vec![
            ("neck", anchor([0.0, h + 0.09, 0.22], [0.0, 0.6, 0.8], 2)),
            ("tail", anchor([0.0, h + 0.07, -0.24], [0.0, 0.2, -1.0], 0)),
            ("back", anchor([0.0, h + 0.16, 0.0], upv, 1)),
            ("belly", anchor([0.0, h - 0.09, 0.0], [0.0, -1.0, 0.0], 1)),
            ("chest", anchor([0.0, h - 0.05, 0.26], fwd, 2)),
            ("shoulder.left", anchor([0.085, h, 0.17], [1.0, 0.0, 0.0], 2)),
            ("shoulder.right", anchor([-0.085, h, 0.17], [-1.0, 0.0, 0.0], 2)),
            ("hip.left", anchor([0.085, h, -0.18], [1.0, 0.0, 0.0], 0)),
            ("hip.right", anchor([-0.085, h, -0.18], [-1.0, 0.0, 0.0], 0)),
        ],
        0.2,
    ));

    nodes.push(node(
        "neck",
        "neck",
        StructureKind::Neck,
        "core.neck",
        NodeCategory::Core,
        Some(("torso", "neck", "torso/chest")),
        Side::Center,
        None,
        chain(
            "neck",
            &["0", "1"],
            &[[0.0, h + 0.09, 0.22], [0.0, h + 0.15, 0.27], [0.0, h + 0.21, 0.31]],
            &[[0.07, 0.08], [0.06, 0.07], [0.055, 0.065]],
            [0.0, 0.8, -0.6],
            &[("neck", JointKind::Ball, 40.0), ("neck", JointKind::Ball, 40.0)],
        ),
        vec![("head", anchor([0.0, h + 0.21, 0.31], [0.0, 0.3, 0.95], 1))],
        0.2,
    ));

    nodes.push(node(
        "head",
        "head",
        StructureKind::Head,
        "core.head",
        NodeCategory::Core,
        Some(("neck", "head", "neck/1")),
        Side::Center,
        None,
        chain(
            "head",
            &["skull", "muzzle"],
            &[[0.0, h + 0.21, 0.31], [0.0, h + 0.225, 0.43], [0.0, h + 0.195, 0.53]],
            &[[0.075, 0.07], [0.07, 0.065], [0.035, 0.03]],
            upv,
            &[("head", JointKind::Ball, 50.0), ("jaw", JointKind::Fixed, 0.0)],
        ),
        vec![
            ("ear.left", anchor([0.05, h + 0.28, 0.35], [0.4, 0.9, 0.0], 0)),
            ("ear.right", anchor([-0.05, h + 0.28, 0.35], [-0.4, 0.9, 0.0], 0)),
            ("horn.left", anchor([0.035, h + 0.29, 0.38], [0.3, 0.95, 0.0], 0)),
            ("horn.right", anchor([-0.035, h + 0.29, 0.38], [-0.3, 0.95, 0.0], 0)),
            ("eye.left", anchor([0.06, h + 0.245, 0.43], [0.8, 0.2, 0.55], 0)),
            ("eye.right", anchor([-0.06, h + 0.245, 0.43], [-0.8, 0.2, 0.55], 0)),
            ("crown", anchor([0.0, h + 0.295, 0.37], upv, 0)),
            ("nose", anchor([0.0, h + 0.20, 0.56], fwd, 1)),
            ("jaw", anchor([0.0, h + 0.16, 0.47], [0.0, -1.0, 0.0], 1)),
        ],
        0.8,
    ));

    for (side, sx, suffix) in [(Side::Left, 1.0f32, "left"), (Side::Right, -1.0f32, "right")] {
        let m = |p: V| if sx > 0.0 { p } else { mirror(p) };
        let other = if sx > 0.0 { "right" } else { "left" };

        let id = format!("ear.{suffix}");
        nodes.push(node(
            &id,
            "ear",
            StructureKind::Ear,
            &format!("sensory.ear.{suffix}"),
            NodeCategory::Sensory,
            Some(("head", &format!("ear.{suffix}"), "head/skull")),
            side,
            Some(&format!("ear.{other}")),
            chain(
                &id,
                &["base", "tip"],
                &[m([0.05, h + 0.28, 0.35]), m([0.07, h + 0.34, 0.345]), m([0.085, h + 0.40, 0.34])],
                &[[0.028, 0.009], [0.026, 0.008], [0.008, 0.005]],
                [0.0, 0.0, -1.0],
                &[("ear", JointKind::Ball, 35.0), ("ear", JointKind::Ball, 35.0)],
            ),
            vec![("tip", anchor(m([0.085, h + 0.40, 0.34]), m([0.3, 0.95, 0.0]), 1))],
            0.5,
        ));

        let id = format!("leg.front.{suffix}");
        nodes.push(node(
            &id,
            "leg.front",
            StructureKind::Limb,
            &format!("locomotion.front.{suffix}"),
            NodeCategory::Limb,
            Some(("torso", &format!("shoulder.{suffix}"), "torso/chest")),
            side,
            Some(&format!("leg.front.{other}")),
            chain(
                &id,
                &["upper", "lower", "foot"],
                &[m([0.085, h, 0.17]), m([0.088, h * 0.56, 0.155]), m([0.09, h * 0.14, 0.165]), m([0.09, 0.012, 0.195])],
                &[[0.045, 0.05], [0.03, 0.032], [0.024, 0.026], [0.03, 0.02]],
                fwd,
                &[("shoulder", JointKind::Ball, 70.0), ("elbow", JointKind::Hinge, 120.0), ("wrist", JointKind::Hinge, 80.0)],
            ),
            vec![("foot", anchor(m([0.09, 0.0, 0.185]), [0.0, -1.0, 0.0], 2)), ("knee", anchor(m([0.088, h * 0.56, 0.155]), [0.0, 0.0, -1.0], 1))],
            0.3,
        ));

        let id = format!("leg.hind.{suffix}");
        nodes.push(node(
            &id,
            "leg.hind",
            StructureKind::Limb,
            &format!("locomotion.hind.{suffix}"),
            NodeCategory::Limb,
            Some(("torso", &format!("hip.{suffix}"), "torso/pelvis")),
            side,
            Some(&format!("leg.hind.{other}")),
            chain(
                &id,
                &["upper", "lower", "foot"],
                &[m([0.085, h, -0.18]), m([0.09, h * 0.58, -0.13]), m([0.092, h * 0.2, -0.20]), m([0.092, 0.012, -0.165])],
                &[[0.055, 0.065], [0.034, 0.038], [0.022, 0.024], [0.03, 0.02]],
                fwd,
                &[("hip", JointKind::Ball, 70.0), ("knee", JointKind::Hinge, 120.0), ("ankle", JointKind::Hinge, 90.0)],
            ),
            vec![("foot", anchor(m([0.092, 0.0, -0.175]), [0.0, -1.0, 0.0], 2)), ("knee", anchor(m([0.09, h * 0.58, -0.13]), fwd, 1))],
            0.3,
        ));
    }

    nodes.push(node(
        "tail",
        "tail",
        StructureKind::Tail,
        "appendage.tail",
        NodeCategory::Appendage,
        Some(("torso", "tail", "torso/pelvis")),
        Side::Center,
        None,
        chain(
            "tail",
            &["0", "1", "2", "3"],
            &[[0.0, h + 0.07, -0.24], [0.0, h + 0.05, -0.31], [0.0, h + 0.02, -0.38], [0.0, h - 0.01, -0.45], [0.0, h - 0.03, -0.52]],
            &[[0.035, 0.035], [0.03, 0.03], [0.025, 0.025], [0.018, 0.018], [0.01, 0.01]],
            upv,
            &[("tail", JointKind::Ball, 45.0), ("tail", JointKind::Ball, 45.0), ("tail", JointKind::Ball, 45.0), ("tail", JointKind::Ball, 45.0)],
        ),
        vec![("tip", anchor([0.0, h - 0.03, -0.52], [0.0, -0.3, -0.95], 3))],
        0.1,
    ));

    // Deterministic order: parents before children, declaration order, left before right.
    let order = ["torso", "neck", "head", "ear.left", "ear.right", "leg.front.left", "leg.front.right", "leg.hind.left", "leg.hind.right", "tail"];
    let mut sorted = Vec::new();
    for id in order {
        let i = nodes.iter().position(|n| n.id == id).expect("fixture node");
        sorted.push(nodes.remove(i));
    }
    finish("quadruped", sorted)
}

/// An upright biped about 1.05 m tall with two legs, two arms and a short tail.
pub fn biped_graph() -> AnatomyGraph {
    let fwd: V = [0.0, 0.0, 1.0];
    let upv: V = [0.0, 1.0, 0.0];
    let back: V = [0.0, 0.0, -1.0];
    let mut nodes = Vec::new();

    nodes.push(node(
        "torso",
        "torso",
        StructureKind::Torso,
        "core",
        NodeCategory::Core,
        None,
        Side::Center,
        None,
        chain(
            "torso",
            &["pelvis", "spine1", "chest"],
            &[[0.0, 0.46, 0.0], [0.0, 0.58, 0.01], [0.0, 0.70, 0.02], [0.0, 0.82, 0.03]],
            &[[0.11, 0.09], [0.10, 0.085], [0.12, 0.095], [0.115, 0.085]],
            back,
            &[("root", JointKind::Ball, 30.0), ("spine", JointKind::Ball, 25.0), ("spine", JointKind::Ball, 25.0)],
        ),
        vec![
            ("neck", anchor([0.0, 0.85, 0.035], upv, 2)),
            ("tail", anchor([0.0, 0.47, -0.09], [0.0, -0.3, -0.95], 0)),
            ("back", anchor([0.0, 0.66, -0.09], back, 1)),
            ("belly", anchor([0.0, 0.58, 0.10], fwd, 1)),
            ("chest", anchor([0.0, 0.74, 0.12], fwd, 2)),
            ("shoulder.left", anchor([0.15, 0.78, 0.03], [1.0, 0.0, 0.0], 2)),
            ("shoulder.right", anchor([-0.15, 0.78, 0.03], [-1.0, 0.0, 0.0], 2)),
            ("hip.left", anchor([0.085, 0.46, 0.0], [0.0, -1.0, 0.0], 0)),
            ("hip.right", anchor([-0.085, 0.46, 0.0], [0.0, -1.0, 0.0], 0)),
        ],
        0.2,
    ));

    nodes.push(node(
        "neck",
        "neck",
        StructureKind::Neck,
        "core.neck",
        NodeCategory::Core,
        Some(("torso", "neck", "torso/chest")),
        Side::Center,
        None,
        chain(
            "neck",
            &["0", "1"],
            &[[0.0, 0.85, 0.035], [0.0, 0.89, 0.04], [0.0, 0.93, 0.045]],
            &[[0.055, 0.055], [0.05, 0.05], [0.05, 0.05]],
            back,
            &[("neck", JointKind::Ball, 40.0), ("neck", JointKind::Ball, 40.0)],
        ),
        vec![("head", anchor([0.0, 0.93, 0.045], [0.0, 0.5, 0.85], 1))],
        0.2,
    ));

    nodes.push(node(
        "head",
        "head",
        StructureKind::Head,
        "core.head",
        NodeCategory::Core,
        Some(("neck", "head", "neck/1")),
        Side::Center,
        None,
        chain(
            "head",
            &["skull", "muzzle"],
            &[[0.0, 0.93, 0.0], [0.0, 0.97, 0.12], [0.0, 0.94, 0.20]],
            &[[0.09, 0.09], [0.085, 0.08], [0.04, 0.035]],
            upv,
            &[("head", JointKind::Ball, 50.0), ("jaw", JointKind::Fixed, 0.0)],
        ),
        vec![
            ("ear.left", anchor([0.07, 1.03, 0.04], [0.5, 0.85, 0.0], 0)),
            ("ear.right", anchor([-0.07, 1.03, 0.04], [-0.5, 0.85, 0.0], 0)),
            ("horn.left", anchor([0.04, 1.045, 0.06], [0.3, 0.95, 0.0], 0)),
            ("horn.right", anchor([-0.04, 1.045, 0.06], [-0.3, 0.95, 0.0], 0)),
            ("eye.left", anchor([0.065, 0.99, 0.12], [0.7, 0.2, 0.7], 0)),
            ("eye.right", anchor([-0.065, 0.99, 0.12], [-0.7, 0.2, 0.7], 0)),
            ("crown", anchor([0.0, 1.05, 0.05], upv, 0)),
            ("nose", anchor([0.0, 0.945, 0.235], fwd, 1)),
            ("jaw", anchor([0.0, 0.90, 0.14], [0.0, -1.0, 0.0], 1)),
        ],
        0.8,
    ));

    for (side, sx, suffix) in [(Side::Left, 1.0f32, "left"), (Side::Right, -1.0f32, "right")] {
        let m = |p: V| if sx > 0.0 { p } else { mirror(p) };
        let other = if sx > 0.0 { "right" } else { "left" };

        let id = format!("arm.{suffix}");
        nodes.push(node(
            &id,
            "arm",
            StructureKind::Limb,
            &format!("manipulation.arm.{suffix}"),
            NodeCategory::Limb,
            Some(("torso", &format!("shoulder.{suffix}"), "torso/chest")),
            side,
            Some(&format!("arm.{other}")),
            chain(
                &id,
                &["upper", "lower", "foot"],
                &[m([0.15, 0.78, 0.03]), m([0.175, 0.61, 0.02]), m([0.185, 0.46, 0.05]), m([0.185, 0.39, 0.065])],
                &[[0.04, 0.04], [0.032, 0.032], [0.026, 0.026], [0.02, 0.015]],
                fwd,
                &[("shoulder", JointKind::Ball, 90.0), ("elbow", JointKind::Hinge, 130.0), ("wrist", JointKind::Hinge, 70.0)],
            ),
            vec![("foot", anchor(m([0.185, 0.39, 0.065]), [0.0, -1.0, 0.0], 2)), ("knee", anchor(m([0.175, 0.61, 0.02]), back, 1))],
            0.3,
        ));

        let id = format!("leg.{suffix}");
        nodes.push(node(
            &id,
            "leg",
            StructureKind::Limb,
            &format!("locomotion.leg.{suffix}"),
            NodeCategory::Limb,
            Some(("torso", &format!("hip.{suffix}"), "torso/pelvis")),
            side,
            Some(&format!("leg.{other}")),
            chain(
                &id,
                &["upper", "lower", "foot"],
                &[m([0.085, 0.46, 0.0]), m([0.09, 0.25, 0.02]), m([0.09, 0.05, -0.01]), m([0.09, 0.02, 0.11])],
                &[[0.07, 0.075], [0.048, 0.05], [0.034, 0.036], [0.04, 0.02]],
                fwd,
                &[("hip", JointKind::Ball, 80.0), ("knee", JointKind::Hinge, 130.0), ("ankle", JointKind::Hinge, 60.0)],
            ),
            vec![("foot", anchor(m([0.09, 0.0, 0.04]), [0.0, -1.0, 0.0], 2)), ("knee", anchor(m([0.09, 0.25, 0.02]), fwd, 1))],
            0.3,
        ));
    }

    nodes.push(node(
        "tail",
        "tail",
        StructureKind::Tail,
        "appendage.tail",
        NodeCategory::Appendage,
        Some(("torso", "tail", "torso/pelvis")),
        Side::Center,
        None,
        chain(
            "tail",
            &["0", "1", "2"],
            &[[0.0, 0.47, -0.09], [0.0, 0.43, -0.17], [0.0, 0.40, -0.25], [0.0, 0.39, -0.33]],
            &[[0.04, 0.04], [0.032, 0.032], [0.022, 0.022], [0.012, 0.012]],
            upv,
            &[("tail", JointKind::Ball, 45.0), ("tail", JointKind::Ball, 45.0), ("tail", JointKind::Ball, 45.0)],
        ),
        vec![("tip", anchor([0.0, 0.39, -0.33], [0.0, -0.1, -1.0], 2))],
        0.1,
    ));

    let order = ["torso", "neck", "head", "arm.left", "arm.right", "leg.left", "leg.right", "tail"];
    let mut sorted = Vec::new();
    for id in order {
        let i = nodes.iter().position(|n| n.id == id).expect("fixture node");
        sorted.push(nodes.remove(i));
    }
    finish("biped", sorted)
}
