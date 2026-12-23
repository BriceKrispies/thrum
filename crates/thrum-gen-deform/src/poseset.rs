//! Pose-set generation (section 10).

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thrum_gen_core::JointKind;
use thrum_gen_rig::{Articulation, Component, ControlKind, ControlState, UNBOUNDED};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoseClass {
    Single,
    Pair,
    Diagonal,
    AttitudePair,
    Opposed,
    FacePair,
    Frame,
}

impl PoseClass {
    /// Every generated class, in class order.
    pub const GENERATED: [PoseClass; 6] =
        [PoseClass::Single, PoseClass::Pair, PoseClass::Diagonal, PoseClass::AttitudePair, PoseClass::Opposed, PoseClass::FacePair];
}

/// A named control state. Frames supplied by a caller carry their time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedPose {
    pub name: String,
    pub class: PoseClass,
    pub state: ControlState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_s: Option<f32>,
}

/// A value with an explicit sign, at most three decimals, no trailing zeros.
pub fn format_value(v: f32) -> String {
    let r = (v as f64 * 1000.0).round() / 1000.0;
    let mut s = format!("{:.3}", r.abs());
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    let sign = if r < 0.0 && s != "0" { '-' } else { '+' };
    format!("{sign}{s}")
}

/// The canonical name of a state: `channel=value` joined by `&`, in channel order.
pub fn state_name(state: &ControlState) -> String {
    state.values.iter().map(|(k, v)| format!("{k}={}", format_value(*v))).collect::<Vec<_>>().join("&")
}

const SKIPPED: [&str; 4] = ["ik", "follow", "wave.phase", "wave.count"];

fn bounded(v: f32) -> bool {
    v.is_finite() && v.abs() < UNBOUNDED * 0.5
}

/// The value at a signed fraction of the range (negative toward `min`), or `None` when that side
/// has no range or is unbounded.
fn at_fraction(c: &Component, f: f32) -> Option<f32> {
    let end = if f < 0.0 { c.min } else { c.max };
    if !bounded(end) || end == c.neutral {
        return None;
    }
    Some(c.neutral + f.abs() * (end - c.neutral))
}

struct Builder {
    out: Vec<NamedPose>,
    seen: BTreeSet<String>,
}

impl Builder {
    fn push(&mut self, class: PoseClass, name: String, values: Vec<(String, f32)>) {
        if !self.seen.insert(name.clone()) {
            return;
        }
        let mut state = ControlState::new();
        for (k, v) in values {
            state.set(k, v);
        }
        self.out.push(NamedPose { name, class, state, time_s: None });
    }
}

fn single_kinds(k: ControlKind) -> bool {
    matches!(
        k,
        ControlKind::Body | ControlKind::Attitude | ControlKind::Chain | ControlKind::Orient | ControlKind::Effector | ControlKind::Gaze | ControlKind::Face
    )
}

fn singles(art: &Articulation, fractions: &[f32], b: &mut Builder) {
    for c in art.controls.iter().filter(|c| single_kinds(c.kind)) {
        for comp in c.components.iter().filter(|k| !SKIPPED.contains(&k.name.as_str())) {
            for &f in fractions {
                if let Some(v) = at_fraction(comp, f) {
                    let ch = format!("{}:{}", c.id, comp.name);
                    b.push(PoseClass::Single, format!("{ch}={}", format_value(v)), vec![(ch, v)]);
                }
            }
        }
    }
}

/// The joint channel of an axis: ball X `swing.x`, Y `twist`, Z `swing.z`; hinge X `rx`.
fn axis_channel(kind: JointKind, axis: usize) -> Option<&'static str> {
    match (kind, axis) {
        (JointKind::Ball, 0) => Some("swing.x"),
        (JointKind::Ball, 1) => Some("twist"),
        (JointKind::Ball, 2) => Some("swing.z"),
        (JointKind::Hinge, 0) => Some("rx"),
        _ => None,
    }
}

fn joint_info(art: &Articulation, bone: &str) -> Option<(JointKind, [f32; 3], [f32; 3])> {
    let c = art.control(&format!("joint:{bone}"))?;
    let kind = if c.component("swing.x").is_some() {
        JointKind::Ball
    } else if c.component("rx").is_some() {
        JointKind::Hinge
    } else {
        return None;
    };
    let lim = |name: &str| c.component(name).map_or((0.0, 0.0), |k| (k.min, k.max));
    let (x, y, z) = match kind {
        JointKind::Ball => (lim("swing.x"), lim("twist"), lim("swing.z")),
        _ => (lim("rx"), (0.0, 0.0), (0.0, 0.0)),
    };
    Some((kind, [x.0, y.0, z.0], [x.1, y.1, z.1]))
}

/// The `pair` class over the joint bones whose parent is known (see [`joint_parents`]).
fn pairs(art: &Articulation, parents: &[(String, Option<String>)], b: &mut Builder) {
    for (child, parent) in parents {
        let Some(parent) = parent else {
            continue;
        };
        let (Some((ck, cmin, cmax)), Some((pk, pmin, pmax))) = (joint_info(art, child), joint_info(art, parent)) else {
            continue;
        };
        let principal = |kind: JointKind, min: [f32; 3], max: [f32; 3]| {
            let axes: &[usize] = if kind == JointKind::Ball { &[0, 1, 2] } else { &[0] };
            let mut best = axes[0];
            for &a in axes {
                if max[a] - min[a] > max[best] - min[best] {
                    best = a;
                }
            }
            best
        };
        let pa = principal(pk, pmin, pmax);
        let ca = principal(ck, cmin, cmax);
        let (Some(pch), Some(cch)) = (axis_channel(pk, pa), axis_channel(ck, ca)) else {
            continue;
        };
        for pv in [pmin[pa], pmax[pa]] {
            for cv in [cmin[ca], cmax[ca]] {
                let a = format!("joint:{parent}:{pch}");
                let c = format!("joint:{child}:{cch}");
                let name = format!("{a}={}&{c}={}", format_value(pv), format_value(cv));
                b.push(PoseClass::Pair, name, vec![(a, pv), (c, cv)]);
            }
        }
    }
}

fn snap(v: f64) -> f32 {
    if v.abs() < 1e-9 {
        0.0
    } else {
        v as f32
    }
}

fn diagonals(art: &Articulation, bones: &[String], b: &mut Builder) {
    for bone in bones {
        let Some((JointKind::Ball, min, max)) = joint_info(art, bone) else {
            continue;
        };
        for step in 0..8 {
            let phi = (step * 45) as f64;
            let (c, s) = (phi.to_radians().cos(), phi.to_radians().sin());
            let rx = if c >= 0.0 { max[0] } else { -min[0] } as f64;
            let rz = if s >= 0.0 { max[2] } else { -min[2] } as f64;
            let sx = snap(rx * c);
            let sz = snap(rz * s);
            for (tw, sign) in [(min[1], "-1"), (max[1], "+1")] {
                let name = format!("joint:{bone}:swing@{}=1,twist={sign}", step * 45);
                b.push(
                    PoseClass::Diagonal,
                    name,
                    vec![(format!("joint:{bone}:swing.x"), sx), (format!("joint:{bone}:swing.z"), sz), (format!("joint:{bone}:twist"), tw)],
                );
            }
        }
    }
}

fn component_pairs(art: &Articulation, control: &str, class: PoseClass, both_max: bool, b: &mut Builder) {
    let Some(c) = art.control(control) else {
        return;
    };
    let comps: Vec<&Component> = c.components.iter().filter(|k| !SKIPPED.contains(&k.name.as_str())).collect();
    for i in 0..comps.len() {
        for j in i + 1..comps.len() {
            let ends = |k: &Component| -> Vec<f32> {
                if both_max {
                    at_fraction(k, 1.0).into_iter().collect()
                } else {
                    [at_fraction(k, -1.0), at_fraction(k, 1.0)].into_iter().flatten().collect()
                }
            };
            for vi in ends(comps[i]) {
                for vj in ends(comps[j]) {
                    let a = format!("{}:{}", c.id, comps[i].name);
                    let d = format!("{}:{}", c.id, comps[j].name);
                    let name = format!("{a}={}&{d}={}", format_value(vi), format_value(vj));
                    b.push(class, name, vec![(a, vi), (d, vj)]);
                }
            }
        }
    }
}

fn opposed(art: &Articulation, b: &mut Builder) {
    for c in &art.controls {
        let Some(m) = c.mirror.as_ref().and_then(|m| art.control(m)) else {
            continue;
        };
        if m.id <= c.id {
            continue;
        }
        for comp in c.components.iter().filter(|k| !SKIPPED.contains(&k.name.as_str())) {
            let Some(mc) = m.component(&comp.name) else {
                continue;
            };
            for (fa, fb) in [(1.0f32, -1.0f32), (-1.0, 1.0)] {
                let (Some(va), Some(vb)) = (at_fraction(comp, fa), at_fraction(mc, fb)) else {
                    continue;
                };
                let a = format!("{}:{}", c.id, comp.name);
                let d = format!("{}:{}", m.id, comp.name);
                let name = format!("{a}={}&{d}={}", format_value(va), format_value(vb));
                b.push(PoseClass::Opposed, name, vec![(a, va), (d, vb)]);
            }
        }
    }
}

/// Every joint-control bone with its parent as the articulation shows it: the bone before it in
/// the first non-joint control (chain, effector, orient) that lists it, else none. Returned in
/// joint-control order.
fn joint_parents(art: &Articulation) -> Vec<(String, Option<String>)> {
    let joints: Vec<String> = art.controls.iter().filter(|c| c.kind == ControlKind::Joint).filter_map(|c| c.bones.first().cloned()).collect();
    joints
        .iter()
        .map(|bone| {
            let parent = art
                .controls
                .iter()
                .filter(|c| c.kind != ControlKind::Joint)
                .find_map(|c| c.bones.iter().position(|x| x == bone).filter(|&p| p > 0).map(|p| c.bones[p - 1].clone()));
            (bone.clone(), parent)
        })
        .collect()
}

/// The pose set of the requested classes, in class order (section 10). `Frame` poses are
/// supplied by callers and never generated. Duplicate names keep the first pose.
pub fn pose_set(art: &Articulation, classes: &[PoseClass]) -> Vec<NamedPose> {
    let mut b = Builder { out: Vec::new(), seen: BTreeSet::new() };
    for class in PoseClass::GENERATED {
        if !classes.contains(&class) {
            continue;
        }
        match class {
            PoseClass::Single => singles(art, &[-1.0, -0.5, 0.5, 1.0], &mut b),
            PoseClass::Pair => pairs(art, &joint_parents(art), &mut b),
            PoseClass::Diagonal => {
                let bones: Vec<String> = joint_parents(art).into_iter().map(|p| p.0).collect();
                diagonals(art, &bones, &mut b)
            }
            PoseClass::AttitudePair => component_pairs(art, "attitude", PoseClass::AttitudePair, false, &mut b),
            PoseClass::Opposed => opposed(art, &mut b),
            PoseClass::FacePair => component_pairs(art, "face", PoseClass::FacePair, true, &mut b),
            PoseClass::Frame => {}
        }
    }
    b.out
}

/// The quick subset: `single` poses at the extremes only.
pub fn quick_pose_set(art: &Articulation) -> Vec<NamedPose> {
    let mut b = Builder { out: Vec::new(), seen: BTreeSet::new() };
    singles(art, &[-1.0, 1.0], &mut b);
    b.out
}
