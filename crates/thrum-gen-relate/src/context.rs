//! The body a graph is read against: articulation, rig, scene and graph, with every selector of
//! every posture resolved once (docs/performance-graph.md sections 1.1 and 9).

use crate::reason::{Reason, ReasonKind};
use glam::{Mat4, Quat, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::RigData;
use thrum_gen_graph::{PerformanceGraph, Posture, ResolveEnv, Selector, SupportState, Want};
use thrum_gen_motion::Scene;
use thrum_gen_rig::{Articulation, LandmarkDef, SolvePlan};

/// A rest patch resolved on this body: the bone that carries it and its centre in that bone's
/// bind frame (the landmark's offset plus the graph's offset turned from model axes at bind).
#[derive(Clone, Debug)]
pub struct RestGeometry {
    pub id: String,
    pub on: String,
    pub offset_len: [f32; 3],
    pub radius_len: f32,
    pub tolerance_len: f32,
    pub bone: usize,
    /// Patch centre in the bone's frame, metres.
    pub local: Vec3,
    /// The same offset turned into the bone's own bind axes, in reference lengths (what the
    /// motion IR's `rest` constraint takes).
    pub offset_bone_len: [f32; 3],
}

/// One posture's selectors, resolved to indices into `Articulation::supports`.
#[derive(Clone, Debug, Default)]
pub struct ResolvedPosture {
    pub id: String,
    /// `supports[band]` -> the supports it selects.
    pub support_bands: Vec<Vec<usize>>,
    pub reach: Vec<Vec<usize>>,
    pub placement: Vec<Vec<usize>>,
    /// The state each support is held in; `None` when no band names it.
    pub state: Vec<Option<SupportState>>,
    /// Selectors that matched nothing, and rests that cannot be placed on this body.
    pub missing: Vec<Reason>,
}

pub struct RelateContext<'a> {
    pub art: &'a Articulation,
    pub rig: &'a RigData,
    pub scene: &'a Scene,
    pub graph: &'a PerformanceGraph,
    pub plan: SolvePlan,
    /// Reference length, metres.
    pub l: f32,
    /// Every rest of the graph by id.
    pub rests: BTreeMap<String, RestGeometry>,
    /// Rests that cannot be placed, by id.
    pub rest_errors: BTreeMap<String, Reason>,
    pub resolved: Vec<ResolvedPosture>,
    /// The `body` landmark's bind position, model space.
    pub body_bind: Vec3,
    /// Index of the body bone in the rig.
    pub body_bone: usize,
    /// The body bone's bind rotation.
    pub body_bind_rot: Quat,
}

fn bind_rot(rig: &RigData, bone: usize) -> Quat {
    Quat::from_mat4(&Mat4::from_cols_array(&rig.bones[bone].bind_world)).normalize()
}

/// The supports a selector names, as indices into the articulation's support list, and the atoms
/// that matched nothing.
pub fn support_indices(art: &Articulation, env: &ResolveEnv<'_>, sel: &Selector) -> (Vec<usize>, Vec<String>) {
    let r = sel.resolve(env, Want::Supports);
    let mut idx: Vec<usize> = r.ids.iter().filter_map(|id| art.supports.iter().position(|s| &s.effector == id)).collect();
    idx.sort_unstable();
    idx.dedup();
    (idx, r.unmatched.iter().map(|u| format!("{}: {}", u.atom, u.why)).collect())
}

impl<'a> RelateContext<'a> {
    pub fn new(art: &'a Articulation, rig: &'a RigData, scene: &'a Scene, graph: &'a PerformanceGraph) -> RelateContext<'a> {
        let l = art.reference_length.max(1e-6);
        let env = ResolveEnv::new(art).with_rests(graph.rest_ids());
        let body_bone = rig.bone_index(&art.body.bone).unwrap_or(0);
        let body_bind_rot = bind_rot(rig, body_bone);
        let body_bind = match art.landmarks.get("body") {
            Some(LandmarkDef::Bone(b)) => rig
                .bone_index(&b.bone)
                .map(|i| Mat4::from_cols_array(&rig.bones[i].bind_world).transform_point3(Vec3::from_array(b.offset)))
                .unwrap_or(Vec3::ZERO),
            _ => Vec3::ZERO,
        };

        let mut rests = BTreeMap::new();
        let mut rest_errors = BTreeMap::new();
        for p in &graph.postures {
            for r in &p.rests {
                if rests.contains_key(&r.id) || rest_errors.contains_key(&r.id) {
                    continue;
                }
                match rest_geometry(art, rig, l, &r.id, &r.on, r.offset_len, r.radius_len, r.tolerance_len) {
                    Ok(g) => {
                        rests.insert(r.id.clone(), g);
                    }
                    Err(e) => {
                        rest_errors.insert(r.id.clone(), e);
                    }
                }
            }
        }

        let resolved = graph.postures.iter().map(|p| resolve_posture(art, &env, p, &rest_errors)).collect();
        RelateContext { art, rig, scene, graph, plan: SolvePlan::new(art, rig), l, rests, rest_errors, resolved, body_bind, body_bone, body_bind_rot }
    }

    pub fn resolved_posture(&self, id: &str) -> Option<&ResolvedPosture> {
        self.resolved.iter().find(|r| r.id == id)
    }

    /// Resolve a posture that is not (or no longer) in the graph, for example one with overrides
    /// applied.
    pub fn resolve_other(&self, p: &Posture) -> ResolvedPosture {
        let env = ResolveEnv::new(self.art).with_rests(self.graph.rest_ids());
        resolve_posture(self.art, &env, p, &self.rest_errors)
    }
}

#[allow(clippy::too_many_arguments)]
fn rest_geometry(
    art: &Articulation,
    rig: &RigData,
    l: f32,
    id: &str,
    on: &str,
    offset_len: [f32; 3],
    radius_len: f32,
    tolerance_len: f32,
) -> Result<RestGeometry, Reason> {
    let element = format!("rest {id}");
    let missing = |what: String| {
        Reason::new(element.clone(), ReasonKind::CapabilityMissing, 0.0, what).remedy("choose a landmark of this body that sits on a bone, or `bone:<bone id>`")
    };
    let (bone, base) = match art.landmarks.get(on) {
        Some(LandmarkDef::Bone(b)) => match rig.bone_index(&b.bone) {
            Some(i) => (i, Vec3::from_array(b.offset)),
            None => return Err(missing(format!("landmark `{on}` names bone `{}`, which the rig lacks", b.bone))),
        },
        Some(LandmarkDef::Com(_)) => return Err(missing(format!("landmark `{on}` is the centre of mass; a rest needs a landmark on a bone"))),
        None => match on.strip_prefix("bone:").and_then(|b| rig.bone_index(b)) {
            Some(i) => (i, Vec3::ZERO),
            None => return Err(missing(format!("landmark `{on}` is not on this body"))),
        },
    };
    let inv = bind_rot(rig, bone).inverse();
    let local = base + inv * (Vec3::from_array(offset_len) * l);
    let b = inv * Vec3::from_array(offset_len);
    Ok(RestGeometry { id: id.to_string(), on: on.to_string(), offset_len, radius_len, tolerance_len, bone, local, offset_bone_len: b.to_array() })
}

fn resolve_posture(art: &Articulation, env: &ResolveEnv<'_>, p: &Posture, rest_errors: &BTreeMap<String, Reason>) -> ResolvedPosture {
    let mut out = ResolvedPosture { id: p.id.clone(), state: vec![None; art.supports.len()], ..Default::default() };
    let mut missing = Vec::new();
    let resolve = |sel: &Selector, what: &str, missing: &mut Vec<Reason>| -> Vec<usize> {
        let (ix, un) = support_indices(art, env, sel);
        for u in un {
            missing.push(Reason::new(format!("posture {} {what} `{sel}`", p.id), ReasonKind::CapabilityMissing, 0.0, u));
        }
        ix
    };
    for b in &p.supports {
        let ix = resolve(&b.select, "supports", &mut missing);
        out.support_bands.push(ix);
    }
    for b in &p.reach {
        let ix = resolve(&b.select, "reach", &mut missing);
        out.reach.push(ix);
    }
    for b in &p.placement {
        let ix = resolve(&b.select, "placement", &mut missing);
        out.placement.push(ix);
    }
    // Each support takes the state of the narrowest band that names it; ties go to the earlier band.
    let mut order: Vec<usize> = (0..p.supports.len()).collect();
    order.sort_by_key(|&i| (out.support_bands[i].len(), i));
    for bi in order {
        for &s in &out.support_bands[bi] {
            if out.state[s].is_none() {
                out.state[s] = Some(p.supports[bi].state);
            }
        }
    }
    for r in &p.rests {
        if let Some(e) = rest_errors.get(&r.id) {
            let mut e = e.clone();
            e.element = format!("posture {} rest {}", p.id, r.id);
            missing.push(e);
        }
    }
    out.missing = missing;
    out
}
