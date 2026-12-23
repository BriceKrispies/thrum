//! Active goals at a time (docs/motion-evaluation.md section 6.1): constraint goals with
//! their effective weights and world targets, and pose-goal tracks.

use crate::compiled::{CKind, CSpace, CTarget, CompiledPerformance, GoalTrack};
use crate::eval::style::LimitsAt;
use crate::eval::EvalCtx;
use crate::types::{ActiveGoal, ControlId, EffectorId, GoalKind, GoalParams, GoalSubject, LandmarkId, OriginId, SolvePhase};
use crate::util::{fk, Rigid};
use glam::{Quat, Vec3};
use thrum_gen_core::{Pose, Transform};
use thrum_gen_rig::{DenseState, SolveOptions};

/// The kinematic pose of a control state, computed when a target first needs it.
pub(crate) struct Kin<'a> {
    cp: &'a CompiledPerformance,
    state: &'a [f32],
    t: f32,
    pose: Option<Pose>,
}

impl<'a> Kin<'a> {
    pub fn new(cp: &'a CompiledPerformance, state: &'a [f32], t: f32) -> Kin<'a> {
        Kin { cp, state, t, pose: None }
    }
    pub fn with_pose(cp: &'a CompiledPerformance, state: &'a [f32], t: f32, pose: Pose) -> Kin<'a> {
        Kin { cp, state, t, pose: Some(pose) }
    }
    pub fn pose(&mut self) -> &Pose {
        if self.pose.is_none() {
            let limits = LimitsAt::at(self.cp, self.t);
            let f = |ch: &str| limits.mode(self.cp, ch);
            let opts = SolveOptions { limits: &f, goals: &[] };
            let s = self.cp.solve_dense(&DenseState(self.state.to_vec()), &opts);
            self.pose = Some(s.pose);
        }
        self.pose.get_or_insert_with(Pose::default)
    }
    /// Model-space position of a landmark.
    pub fn landmark(&mut self, name: &str) -> Option<Vec3> {
        let cp = self.cp;
        let pose = self.pose();
        thrum_gen_rig::landmark_position(&cp.art, &cp.rig, pose, name).map(Vec3::from_array)
    }
    /// Model-space frame of the body bone or a landmark's bone, origin and rotation.
    fn frame(&mut self, space: &CSpace) -> Option<Rigid> {
        let cp = self.cp;
        let (bone, origin_name) = match space {
            CSpace::Body => (cp.art.body.bone.clone(), None),
            CSpace::Landmark(l) => {
                let name = cp.landmarks.get(*l as usize)?.clone();
                let bone = match cp.art.landmarks.get(&name)? {
                    thrum_gen_rig::LandmarkDef::Bone(b) => b.bone.clone(),
                    thrum_gen_rig::LandmarkDef::Com(_) => cp.art.body.bone.clone(),
                };
                (bone, Some(name))
            }
            _ => return None,
        };
        let b = *cp.bone_index.get(&bone)? as usize;
        let origin = origin_name.and_then(|n| self.landmark(&n));
        let pose = self.pose();
        let (mats, rots) = fk(&cp.rig, pose);
        Some(Rigid { rot: rots[b], pos: origin.unwrap_or(mats[b]) })
    }
}

/// A point in a space, carried into the world.
pub(crate) fn space_to_world(space: &CSpace, p: Vec3, root: &Rigid, kin: &mut Kin) -> Vec3 {
    match space {
        CSpace::World => p,
        CSpace::Root => root.point(p),
        _ => match kin.frame(space) {
            Some(f) => root.point(f.point(p)),
            None => root.point(p),
        },
    }
}

/// A world point expressed in a space.
pub(crate) fn world_to_space(space: &CSpace, p: Vec3, root: &Rigid, kin: &mut Kin) -> Vec3 {
    match space {
        CSpace::World => p,
        CSpace::Root => root.inv_point(p),
        _ => match kin.frame(space) {
            Some(f) => f.inv_point(root.inv_point(p)),
            None => root.inv_point(p),
        },
    }
}

/// The world position of a target at `t` under `root`.
pub(crate) fn target_world(cp: &CompiledPerformance, target: &CTarget, t: f32, root: &Rigid, kin: &mut Kin) -> Option<Vec3> {
    match target {
        CTarget::Scene(i) => cp.scene.targets.get(*i).and_then(|tg| tg.position_at(&cp.timeline, t).ok()).map(Vec3::from_array),
        CTarget::Point(p) => Some(*p),
        CTarget::Landmark(name) => kin.landmark(name).map(|p| root.point(p)),
        CTarget::Relative(name, off) => kin.landmark(name).map(|p| root.point(p + *off * cp.art.reference_length)),
    }
}

impl GoalTrack {
    /// The world target and weight at `t`, with the origin of the goal that holds it.
    pub(crate) fn sample(&self, t: f32, root: &Rigid, kin: &mut Kin) -> Option<(Vec3, f32, u32)> {
        let n = self.keys.len();
        if n == 0 {
            return None;
        }
        let after = self.keys.partition_point(|k| k.t <= t);
        let world = |g: &(CSpace, Vec3, f32, u32), kin: &mut Kin| space_to_world(&g.0, g.1, root, kin);
        if after == 0 || after >= n {
            let k = if after == 0 { &self.keys[0] } else { &self.keys[n - 1] };
            return k.goal.as_ref().map(|g| (world(g, kin), g.2, g.3));
        }
        let (a, b) = (&self.keys[after - 1], &self.keys[after]);
        let u = if b.t > a.t { (t - a.t) / (b.t - a.t) } else { 1.0 };
        let s = a.interp.progress(u);
        match (&a.goal, &b.goal) {
            (Some(ga), Some(gb)) => {
                let p =
                    if ga.0 == gb.0 { space_to_world(&ga.0, ga.1 * (1.0 - s) + gb.1 * s, root, kin) } else { world(ga, kin) * (1.0 - s) + world(gb, kin) * s };
                Some((p, ga.2 * (1.0 - s) + gb.2 * s, if s < 0.5 { ga.3 } else { gb.3 }))
            }
            (Some(ga), None) => Some((world(ga, kin), ga.2 * (1.0 - s), ga.3)),
            (None, Some(gb)) => Some((world(gb, kin), gb.2 * s, gb.3)),
            (None, None) => None,
        }
    }
}

fn head_control(cp: &CompiledPerformance) -> ControlId {
    let id = cp.art.head().map(|c| c.id.clone()).unwrap_or_default();
    ControlId(cp.art.controls.iter().position(|c| c.id == id).unwrap_or(0) as u32)
}

/// Every goal active at `t`, ordered by phase, then priority, then origin.
pub(crate) fn active_goals(cp: &CompiledPerformance, t: f32, state: &[f32], root: &Transform, ctx: &EvalCtx) -> Vec<ActiveGoal> {
    let r = Rigid::of(root);
    let mut kin = Kin::new(cp, state, t);
    let mut out: Vec<ActiveGoal> = Vec::new();
    for (i, c) in cp.constraints.iter().enumerate() {
        if c.rank > ctx.max_rank || ctx.exclude == Some(i) {
            continue;
        }
        let w = c.effective(ctx.clamp(&c.window, t, cp.duration));
        // A look's parts lag the span by their leads, so it stays active after the span ends.
        if w == 0.0 && !matches!(c.kind, CKind::LookAt { .. }) {
            continue;
        }
        let goal = |phase, kind, subject, target: Vec3, params: GoalParams| ActiveGoal {
            origin: OriginId(c.origin),
            phase,
            kind,
            subject,
            target: target.to_array(),
            weight: w,
            priority: c.priority,
            tolerance: c.tolerance,
            params,
        };
        let bone_ids = |bones: &[usize]| bones.iter().map(|&b| crate::types::BoneId(b as u32)).collect::<Vec<_>>();
        match &c.kind {
            CKind::Plant { limb, point: Some(p), release, resting, .. } => {
                let offset = match release {
                    Some(ur) if c.window.blend_out > 0.0 && t > c.window.release() => Some((*p - *ur).to_array()),
                    _ => None,
                };
                let params = match (offset, resting) {
                    (release, true) => GoalParams::Resting { release },
                    (Some(offset), false) => GoalParams::Release { offset },
                    (None, false) => GoalParams::None {},
                };
                out.push(goal(SolvePhase::Limbs, GoalKind::Plant, GoalSubject::Effector { id: EffectorId(limb.eff) }, *p, params))
            }
            CKind::Reach { limb, target, offset } => {
                if let Some(p) = target_world(cp, target, t, &r, &mut kin) {
                    out.push(goal(SolvePhase::Limbs, GoalKind::Reach, GoalSubject::Effector { id: EffectorId(limb.eff) }, p + *offset, GoalParams::None {}));
                }
            }
            CKind::LookAt { target, head_share, eyes, lead } => {
                // Each part acts on the target and root as they were its lead time ago, expressed
                // for the root at `t`. Its weight is the constraint's weight times its own fade:
                // the span delayed by the lead, blending in and out over at least the lead plus
                // 0.1 s, so a lagging part arrives and releases smoothly and finishes late.
                let parts: Vec<Option<(Vec3, f32)>> = [lead.neck_s, lead.head_s, lead.eyes_s]
                    .iter()
                    .map(|&delay| {
                        let wp = c.weight * look_fade(&c.window, delay, ctx.clamp(&c.window, t, cp.duration + delay));
                        if wp <= 0.0 {
                            return None;
                        }
                        let tp = t - delay;
                        let rp = Rigid::of(&cp.root_at(tp));
                        let world = target_world(cp, target, tp, &rp, &mut kin)?;
                        Some((r.point(rp.inv_point(world)), wp))
                    })
                    .collect();
                let wmax = parts.iter().flatten().map(|p| p.1).fold(0.0f32, f32::max);
                if wmax > 0.0 {
                    if let Some(p) = target_world(cp, target, t, &r, &mut kin) {
                        let lp = |i: usize| parts[i].map(|(q, wp)| crate::types::LeadPart { target: q.to_array(), weight_scale: wp / wmax });
                        let params = GoalParams::LookAt { head_share: *head_share, eyes: *eyes, neck: lp(0), head: lp(1), gaze: lp(2) };
                        let mut g = goal(SolvePhase::Aims, GoalKind::LookAt, GoalSubject::Control { id: head_control(cp) }, p, params);
                        g.weight = wmax;
                        out.push(g);
                    }
                }
            }
            CKind::Keep { landmark, limb, space, point: Some(p) } => {
                let world = space_to_world(&keep_space(space, cp), *p, &r, &mut kin);
                match limb {
                    Some(l) => out.push(goal(SolvePhase::Limbs, GoalKind::Keep, GoalSubject::Effector { id: EffectorId(l.eff) }, world, GoalParams::None {})),
                    None => out.push(goal(SolvePhase::Body, GoalKind::Keep, GoalSubject::Landmark { id: LandmarkId(*landmark) }, world, GoalParams::None {})),
                }
            }
            CKind::Rest { bone, local, radius, point, at, .. } => {
                let hold = match at {
                    thrum_gen_motion::RestAt::Ground {} => None,
                    _ => *point,
                };
                if matches!(at, thrum_gen_motion::RestAt::Current {}) && point.is_none() {
                    continue;
                }
                let params =
                    GoalParams::Rest { bone: crate::types::BoneId(*bone as u32), local: local.to_array(), radius: *radius, hold: hold.map(|h| h.to_array()) };
                let subject = GoalSubject::Bones { bones: vec![crate::types::BoneId(*bone as u32)] };
                out.push(goal(SolvePhase::Body, GoalKind::Rest, subject, hold.unwrap_or(Vec3::ZERO), params));
            }
            CKind::Balance { margin } => {
                let body = cp.art.controls.iter().position(|c| c.id == "body").unwrap_or(0) as u32;
                out.push(goal(
                    SolvePhase::Body,
                    GoalKind::Balance,
                    GoalSubject::Control { id: ControlId(body) },
                    Vec3::ZERO,
                    GoalParams::Balance { margin: *margin },
                ));
            }
            CKind::Aim { control, target, bones, axis } => {
                if let Some(p) = target_world(cp, target, t, &r, &mut kin) {
                    let params = GoalParams::Aim { bones: bone_ids(bones), axis: axis.to_array() };
                    out.push(goal(SolvePhase::Aims, GoalKind::Aim, GoalSubject::Control { id: ControlId(*control) }, p, params));
                }
            }
            CKind::Level { control, body, rot0, angles0, bones, axes } if rot0.is_some() || angles0.is_some() => {
                let phase = if *body { SolvePhase::Body } else { SolvePhase::Aims };
                let params = GoalParams::Level { bones: bone_ids(bones), axes: *axes, rotation: rot0.map(|q| q.to_array()), body_angles: *angles0 };
                out.push(goal(phase, GoalKind::Level, GoalSubject::Control { id: ControlId(*control) }, Vec3::ZERO, params));
            }
            _ => {}
        }
    }
    // An authored plant on a support wins over a plan's stance on it.
    let held: Vec<u32> = out
        .iter()
        .filter(|g| g.kind == GoalKind::Plant)
        .filter_map(|g| match g.subject {
            GoalSubject::Effector { id } => Some(id.0),
            _ => None,
        })
        .collect();
    let open = |s: &crate::compiled::Stance| t <= s.to || (ctx.extrapolate && s.to >= cp.duration - 1e-4);
    for s in cp.stances.iter().filter(|s| s.from <= t && open(s) && !held.contains(&s.eff)) {
        out.push(ActiveGoal {
            origin: OriginId(s.origin),
            phase: SolvePhase::Limbs,
            kind: GoalKind::Stance,
            subject: GoalSubject::Effector { id: EffectorId(s.eff) },
            target: s.point.to_array(),
            weight: 1.0,
            priority: 0,
            tolerance: crate::compile::fold::STANCE_TOLERANCE,
            params: if s.bearing { GoalParams::None {} } else { GoalParams::Resting { release: None } },
        });
    }
    for gt in &cp.goals {
        let Some(layer) = cp.layers.get(gt.layer) else { continue };
        let Some(src) = layer.sources.get(gt.source) else { continue };
        let ww = src.window.weight(ctx.clamp(&src.window, t, cp.duration)) * layer.weight_at(t);
        if ww == 0.0 {
            continue;
        }
        if let Some((p, w, origin)) = gt.sample(t, &r, &mut kin) {
            let w = w * ww;
            if w > 0.0 {
                out.push(ActiveGoal {
                    origin: OriginId(origin),
                    phase: SolvePhase::Limbs,
                    kind: GoalKind::PoseGoal,
                    subject: GoalSubject::Effector { id: EffectorId(gt.limb.eff) },
                    target: p.to_array(),
                    weight: w,
                    priority: 0,
                    tolerance: 0.0,
                    params: GoalParams::None {},
                });
            }
        }
    }
    out.sort_by(|a, b| a.phase.cmp(&b.phase).then(a.priority.cmp(&b.priority)).then(a.origin.cmp(&b.origin)));
    out
}

/// The compiled space of a keep's `Space`.
pub(crate) fn keep_space(space: &thrum_gen_motion::Space, cp: &CompiledPerformance) -> CSpace {
    match space {
        thrum_gen_motion::Space::World {} => CSpace::World,
        thrum_gen_motion::Space::Root {} => CSpace::Root,
        thrum_gen_motion::Space::Body {} => CSpace::Body,
        thrum_gen_motion::Space::Landmark { id } => cp.landmarks.iter().position(|l| l == id).map_or(CSpace::Root, |i| CSpace::Landmark(i as u32)),
    }
}

/// Turn `cur` toward `want` by the fraction `w` of the angle between them.
pub(crate) fn partial_dir(cur: Vec3, want: Vec3, w: f32) -> Vec3 {
    if w >= 1.0 {
        return want;
    }
    let (axis, angle) = Quat::from_rotation_arc(cur, want).to_axis_angle();
    if !angle.is_finite() || angle == 0.0 {
        return cur;
    }
    Quat::from_axis_angle(axis, angle * w) * cur
}

/// The fade of one part of a look with lead `delay` at `t`: the constraint's span delayed by the
/// lead, with blends of at least `delay + 0.1` s (each at most half the span).
pub(crate) fn look_fade(w: &crate::util::Window, delay: f32, t: f32) -> f32 {
    let span = (w.to - w.from).max(0.0);
    let min_blend = (delay + 0.1).min(0.5 * span);
    let bi = w.blend_in.max(min_blend);
    let bo = w.blend_out.max(min_blend);
    crate::util::Window::new(w.from + delay, w.to + delay, bi, bo).weight(t)
}
