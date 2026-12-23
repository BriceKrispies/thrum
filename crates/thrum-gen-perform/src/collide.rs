#![allow(clippy::needless_range_loop)]
//! Soft self-collision avoidance (docs/motion-evaluation.md section 6.7).
//!
//! The correction is a small set of additive channel deltas on redundancy the solve already has:
//! the swivel of an IK-driven limb (knee and elbow direction), the lateral offset of a limb's
//! target when it is free (abduction), and the base rotation of the neck and tail (`lift`, `turn`).
//! It never writes a planted foot, a rest, the body or the root, and never a joint limit: the
//! deltas go through the same solve and limit policy as any authored value.
//!
//! The deltas are a function of time tabulated at compile, like the followers: for every
//! `SIM_DT` step the raw (uncorrected) pose is solved, the pairs of proxies in contact beyond their
//! allowance are collected, and a staged, capped, one-sided least-squares step picks the deltas
//! (swivel first, then abduction, then the chains). The per-step demands are then dilated and
//! smoothed in time by a symmetric kernel, so the correction eases in before a contact and out
//! after it with no flicker at the threshold, and a second pass refines against the corrected
//! pose. Evaluation reads the table, so `sample(t)` is the same function of `t` however it is
//! reached.

use crate::compiled::CompiledPerformance;
use crate::eval::layers::control_frame;
use crate::eval::solve::solve_ctx;
use crate::eval::EvalCtx;
use crate::types::{ControlFrame, Frame, GoalKind, GoalParams, GoalSubject, NoteCode, SolvePhase};
use crate::util::{fk, SIM_DT, SIM_RATE};
use glam::{Quat, Vec3};
use thrum_gen_core::JointKind;
use thrum_gen_motion::ExceptionKind;
use thrum_gen_rig::ik::LimbGeom;
use thrum_gen_rig::{range_map, CollideOptions, CollisionModel, Contact};

#[derive(Clone, Copy, Debug, PartialEq)]
enum DofKind {
    /// Swivel of a limb about the hip-to-ankle axis; degrees.
    Swivel { up: usize, end: usize },
    /// Lateral (model X) offset of a free limb's target; reference lengths.
    Abduct { up: usize, end: usize },
    /// Rotation of the base joint of a free chain; range units. `rate` is radians per unit about
    /// the bone's bind-frame X and Z.
    Chain { base: usize, rate: [f32; 2] },
}

#[derive(Clone, Debug)]
struct Dof {
    channel: usize,
    name: String,
    kind: DofKind,
    group: usize,
    stage: u8,
    /// Cap in channel units.
    cap: f32,
    /// Per bone: whether the DOF carries it.
    moving: Vec<bool>,
}

/// A limb or a free chain: the things a correction acts on, for reporting and guarding.
#[derive(Clone, Debug)]
struct Group {
    name: String,
    /// Index into `CompiledPerformance::effectors`, for a limb.
    effector: Option<usize>,
    /// Bones the correction changes the pose of (limb bones, the chain's subtree).
    bones: Vec<usize>,
}

/// The tabulated correction and the model it was derived with.
#[derive(Clone, Debug)]
pub(crate) struct CollideData {
    pub opts: CollideOptions,
    pub model: CollisionModel,
    dofs: Vec<Dof>,
    groups: Vec<Group>,
    /// Per `SIM_DT` step, the channel delta of every DOF (strength applied).
    rows: Vec<Vec<f32>>,
    /// Exceptions of kind `penetrate`: span and the pairs exempt in it.
    exempt: Vec<(f32, f32, Vec<bool>)>,
}

/// What one pair is doing in a frame.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PairPenetration {
    pub a: String,
    pub b: String,
    pub bone_a: String,
    pub bone_b: String,
    /// Overlap of the two shapes, metres.
    pub depth: f32,
    /// Overlap allowed for the pair, metres.
    pub allow: f32,
    /// `depth - allow`.
    pub over: f32,
    /// World (model) point of the closest approach.
    pub at: [f32; 3],
}

impl CompiledPerformance {
    /// True when a correction table was built for this performance.
    pub fn collide_active(&self) -> bool {
        self.collide.is_some()
    }

    /// The collision options this performance was compiled with.
    pub fn collide_options(&self) -> Option<&CollideOptions> {
        self.collide.as_ref().map(|c| &c.opts)
    }

    /// The correction channel deltas at `t`: `(channel name, delta)` for every correction DOF.
    pub fn collide_correction(&self, t: f32) -> Vec<(String, f32)> {
        let Some(c) = &self.collide else { return Vec::new() };
        let row = c.row_at(t);
        c.dofs.iter().zip(row).map(|(d, v)| (d.name.clone(), v)).collect()
    }

    /// The pairs of a solved frame that penetrate beyond their allowance by more than `min_over`
    /// metres, worst first. Uses the table's model when there is one, else the default model.
    pub fn self_penetrations(&self, frame: &Frame, min_over: f32) -> Vec<PairPenetration> {
        let owned;
        let model = match &self.collide {
            Some(c) => &c.model,
            None => {
                owned = CollisionModel::new(&self.art, &self.rig, &CollideOptions::default());
                &owned
            }
        };
        penetrations(model, &self.rig, frame, min_over, None)
    }
}

/// Penetrating pairs of a pose under a model.
pub fn penetrations(model: &CollisionModel, rig: &thrum_gen_core::RigData, frame: &Frame, min_over: f32, skip: Option<&[bool]>) -> Vec<PairPenetration> {
    let w = model.world(rig, &frame.pose);
    let mut out: Vec<PairPenetration> = model
        .contacts(&w, 0.0, skip)
        .into_iter()
        .filter(|c| c.over > min_over)
        .map(|c| {
            let p = &model.pairs[c.pair as usize];
            let (pa, pb) = (&model.proxies[p.a as usize], &model.proxies[p.b as usize]);
            PairPenetration {
                a: pa.id.clone(),
                b: pb.id.clone(),
                bone_a: pa.bone.clone(),
                bone_b: pb.bone.clone(),
                depth: c.depth,
                allow: p.allow,
                over: c.over,
                at: ((c.pa + c.pb) * 0.5).to_array(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.over.total_cmp(&a.over).then(a.a.cmp(&b.a)).then(a.b.cmp(&b.b)));
    out
}

impl CollideData {
    fn row_at(&self, t: f32) -> Vec<f32> {
        let n = self.rows.len();
        if n == 0 {
            return vec![0.0; self.dofs.len()];
        }
        let x = (t * SIM_RATE).max(0.0);
        let k = x.floor() as usize;
        if k + 1 >= n {
            return self.rows[n - 1].clone();
        }
        let s = x - k as f32;
        self.rows[k].iter().zip(&self.rows[k + 1]).map(|(a, b)| a * (1.0 - s) + b * s).collect()
    }

    /// Add the correction at `t` to a dense channel state.
    pub(crate) fn apply(&self, t: f32, d: &mut [f32]) {
        if self.rows.is_empty() {
            return;
        }
        let row = self.row_at(t);
        for (dof, v) in self.dofs.iter().zip(row) {
            if v != 0.0 {
                if let Some(x) = d.get_mut(dof.channel) {
                    *x += v;
                }
            }
        }
    }

    /// The pairs exempted by an exception at `t`, or `None` when none is.
    pub(crate) fn skip_at(&self, t: f32, n: usize) -> Option<Vec<bool>> {
        let mut out: Option<Vec<bool>> = None;
        for (a, b, mask) in &self.exempt {
            if t >= *a && t <= *b {
                let o = out.get_or_insert_with(|| vec![false; n]);
                for (x, m) in o.iter_mut().zip(mask) {
                    *x |= *m;
                }
            }
        }
        out
    }
}

/// What the correction needs to know about one step's pose and goals.
struct Step {
    origins: Vec<Vec3>,
    rots: Vec<Quat>,
    /// Per DOF: the cap of this step (channel units), after the free-ness scaling.
    caps: Vec<f32>,
}

fn build_dofs(cp: &CompiledPerformance, opts: &CollideOptions) -> (Vec<Dof>, Vec<Group>) {
    let rig = &cp.rig;
    let art = &cp.art;
    let nb = rig.bones.len();
    let subtree = |root: usize| -> Vec<bool> {
        let mut m = vec![false; nb];
        for b in 0..nb {
            let mut x = Some(b);
            while let Some(i) = x {
                if i == root {
                    m[b] = true;
                    break;
                }
                x = rig.bones[i].parent.map(|p| p as usize);
            }
        }
        m
    };
    let channel = |name: &str| cp.table.index(name).map(|i| i as usize);
    let mut dofs = Vec::new();
    let mut groups = Vec::new();
    for s in &art.supports {
        let Some(c) = art.control(&s.effector) else { continue };
        let bones: Vec<usize> = c.bones.iter().filter_map(|b| rig.bone_index(b)).collect();
        if bones.len() < 2 {
            continue;
        }
        let Some(eff) = cp.effectors.iter().position(|e| e == &s.effector) else { continue };
        let gi = groups.len();
        groups.push(Group { name: s.effector.clone(), effector: Some(eff), bones: bones.clone() });
        let mut moving = vec![false; nb];
        let (up, end) = (bones[0], *bones.last().unwrap_or(&bones[0]));
        if bones.len() == 3 && LimbGeom::new(rig, &bones, Vec3::ZERO).is_some() {
            for &b in &bones[..2] {
                moving[b] = true;
            }
            if let Some(ch) = channel(&format!("{}:swivel", s.effector)) {
                dofs.push(Dof {
                    channel: ch,
                    name: format!("{}:swivel", s.effector),
                    kind: DofKind::Swivel { up, end },
                    group: gi,
                    stage: 0,
                    cap: opts.swivel_cap_deg,
                    moving,
                });
            }
        }
        let mut moving = vec![false; nb];
        for &b in &bones {
            moving[b] = true;
        }
        if let Some(ch) = channel(&format!("{}:pos.x", s.effector)) {
            dofs.push(Dof {
                channel: ch,
                name: format!("{}:pos.x", s.effector),
                kind: DofKind::Abduct { up, end },
                group: gi,
                stage: 1,
                cap: opts.abduct_cap,
                moving,
            });
        }
    }
    let mut chains: Vec<&String> = art.group("tail").iter().collect();
    let trunk = art.trunk().map(str::to_string);
    for n in art.group("spine") {
        if Some(n.as_str()) != trunk.as_deref() {
            chains.push(n);
        }
    }
    for id in chains {
        let Some(chain) = art.chain(id) else { continue };
        let Some(base) = chain.joints.first().and_then(|b| rig.bone_index(b)) else { continue };
        let mask = subtree(base);
        let gi = groups.len();
        groups.push(Group { name: id.clone(), effector: None, bones: (0..nb).filter(|&b| mask[b]).collect() });
        let j = &rig.bones[base].joint;
        if j.kind != JointKind::Ball {
            continue;
        }
        let ax = art.axes.get(&chain.joints[0]).copied().unwrap_or(thrum_gen_rig::JointAxes { lift: [1.0, 0.0], yaw: [0.0, 1.0] });
        for (comp, dir) in [("lift", ax.lift), ("turn", ax.yaw)] {
            let Some(ch) = channel(&format!("{id}:{comp}")) else { continue };
            let e = 1e-2;
            let dx = range_map(e * dir[0], j.min_deg[0], j.max_deg[0]) / e;
            let dz = range_map(e * dir[1], j.min_deg[2], j.max_deg[2]) / e;
            dofs.push(Dof {
                channel: ch,
                name: format!("{id}:{comp}"),
                kind: DofKind::Chain { base, rate: [dx.to_radians(), dz.to_radians()] },
                group: gi,
                stage: 2,
                cap: opts.chain_cap,
                moving: mask.clone(),
            });
        }
    }
    (dofs, groups)
}

impl Step {
    fn new(cp: &CompiledPerformance, d: &CollideData, cf: &ControlFrame, frame: &Frame) -> Step {
        let (origins, rots) = fk(&cp.rig, &frame.pose);
        // Free-ness of each limb group (its target is not held) and rest weights per bone.
        let goal_w = |eff: usize| -> f32 {
            cf.goals
                .iter()
                .filter(|g| g.phase == SolvePhase::Limbs && g.subject == GoalSubject::Effector { id: crate::types::EffectorId(eff as u32) })
                .map(|g| g.weight.max(0.0))
                .sum::<f32>()
        };
        let rest_w = |bone: usize| -> f32 {
            cf.goals
                .iter()
                .filter(|g| g.kind == GoalKind::Rest)
                .filter(|g| matches!(&g.params, GoalParams::Rest { bone: b, .. } if b.index() == bone))
                .map(|g| g.weight.max(0.0))
                .sum::<f32>()
                .min(1.0)
        };
        let caps = d
            .dofs
            .iter()
            .map(|dof| {
                let group = &d.groups[dof.group];
                match dof.kind {
                    DofKind::Swivel { .. } | DofKind::Abduct { .. } => {
                        let eff = group.effector.unwrap_or(0);
                        let ik = cp.table.index(&format!("{}:ik", group.name)).and_then(|i| frame.channels.get(i as usize)).copied().unwrap_or(0.0);
                        let w = goal_w(eff);
                        let active = ik > 0.0 || w > 0.0;
                        if !active {
                            0.0
                        } else if matches!(dof.kind, DofKind::Abduct { .. }) {
                            dof.cap * (1.0 - w.min(1.0))
                        } else {
                            dof.cap
                        }
                    }
                    DofKind::Chain { .. } => {
                        let held = group.bones.iter().map(|&b| rest_w(b)).fold(0.0f32, f32::max);
                        dof.cap * (1.0 - held)
                    }
                }
            })
            .collect();
        Step { origins, rots, caps }
    }

    /// Displacement per unit of DOF `d` of a point `x` carried by `bone`.
    fn disp(&self, cp: &CompiledPerformance, d: &Dof, x: Vec3, bone: usize) -> Vec3 {
        if !d.moving[bone] {
            return Vec3::ZERO;
        }
        match d.kind {
            DofKind::Swivel { up, end } => {
                let hip = self.origins[up];
                let Some(axis) = (self.origins[end] - hip).try_normalize() else { return Vec3::ZERO };
                axis.cross(x - hip) * std::f32::consts::PI / 180.0
            }
            DofKind::Abduct { up, end } => {
                let hip = self.origins[up];
                let v = self.origins[end] - hip;
                let u = if v.length_squared() > 1e-9 { ((x - hip).dot(v) / v.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                Vec3::X * (u * cp.art.reference_length)
            }
            DofKind::Chain { base, rate } => {
                let parent = cp.rig.bones[base].parent.map_or(Quat::IDENTITY, |p| self.rots[p as usize]);
                let bind = Quat::from_array(cp.rig.bones[base].bind_local.rotation).normalize();
                let w = parent * bind * Vec3::new(rate[0], 0.0, rate[1]);
                w.cross(x - self.origins[base])
            }
        }
    }
}

/// Refine `u` (DOF values as shares of the step caps, `-1..1`) against the contacts: staged
/// one-sided damped least squares by coordinate descent.
fn refine(cp: &CompiledPerformance, d: &CollideData, step: &Step, contacts: &[Contact], u: &mut [f32]) {
    if contacts.iter().all(|c| c.over <= 0.0) {
        // Nothing demands a push; the budget terms only forbid moving closer, which `u = 0`
        // satisfies and a held `u` already respects.
        if u.iter().all(|x| *x == 0.0) {
            return;
        }
    }
    let nd = d.dofs.len();
    let np = contacts.len();
    // J[p][d]: metres of separation gained per full cap of DOF d.
    let mut jac = vec![0.0f32; np * nd];
    let mut gain = vec![0.0f32; np];
    for (p, c) in contacts.iter().enumerate() {
        let pair = &d.model.pairs[c.pair as usize];
        let (ia, ib) = (pair.a as usize, pair.b as usize);
        gain[p] = d.model.pair_demand(c.pair as usize, c.over, d.opts.onset);
        for (k, dof) in d.dofs.iter().enumerate() {
            if step.caps[k] <= 0.0 {
                continue;
            }
            let va = step.disp(cp, dof, c.pa, d.model.bone[ia]);
            let vb = step.disp(cp, dof, c.pb, d.model.bone[ib]);
            jac[p * nd + k] = c.n.dot(va - vb) * step.caps[k];
        }
    }
    let u0: Vec<f32> = u.to_vec();
    let h2 = 1e-4f32; // (1 cm)^2
    for stage in 0..3u8 {
        let lambda = [0.3, 1.0, 3.0][stage as usize] * h2;
        let members: Vec<usize> = (0..nd).filter(|&k| d.dofs[k].stage == stage && step.caps[k] > 0.0).collect();
        if members.is_empty() {
            continue;
        }
        for _ in 0..8 {
            for &k in &members {
                // What the other DOFs leave for this one to gain, per pair.
                let need: Vec<f32> = (0..np).map(|p| gain[p] - (0..nd).filter(|&m| m != k).map(|m| jac[p * nd + m] * (u[m] - u0[m])).sum::<f32>()).collect();
                let mut x = u[k];
                for _ in 0..3 {
                    let (mut num, mut den) = (-lambda * u0[k], lambda);
                    for p in 0..np {
                        let j = jac[p * nd + k];
                        if j != 0.0 && need[p] - j * (x - u0[k]) > 0.0 {
                            num += j * need[p];
                            den += j * j;
                        }
                    }
                    x = (u0[k] + num / den).clamp(-1.0, 1.0);
                }
                u[k] = x;
            }
        }
    }
}

/// Dilate (per DOF, the value of largest magnitude within `h` steps) then smooth with a Hann
/// window of half-width `h` steps.
fn smooth(rows: &[Vec<f32>], h: usize) -> Vec<Vec<f32>> {
    let n = rows.len();
    if n == 0 || rows[0].is_empty() || h == 0 {
        return rows.to_vec();
    }
    let nd = rows[0].len();
    let mut dil = vec![vec![0.0f32; nd]; n];
    for k in 0..n {
        for d in 0..nd {
            let (lo, hi) = (k.saturating_sub(h), (k + h).min(n - 1));
            let mut best = 0.0f32;
            for r in rows.iter().take(hi + 1).skip(lo) {
                if r[d].abs() > best.abs() {
                    best = r[d];
                }
            }
            dil[k][d] = best;
        }
    }
    let win: Vec<f32> = (0..=2 * h).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * (i as f32 + 1.0) / (2 * h + 2) as f32).cos()).collect();
    let wsum: f32 = win.iter().sum();
    let mut out = vec![vec![0.0f32; nd]; n];
    for k in 0..n {
        for d in 0..nd {
            let mut acc = 0.0f32;
            for (i, w) in win.iter().enumerate() {
                let idx = (k + i).saturating_sub(h).min(n - 1);
                acc += w * dil[idx][d];
            }
            out[k][d] = acc / wsum;
        }
    }
    out
}

fn clamps(frame: &Frame) -> Vec<(u32, f32)> {
    frame.notes.iter().filter(|n| n.code == NoteCode::LimitClamp).filter_map(|n| n.bone.map(|b| (b.0, (n.wanted - n.got).abs()))).collect()
}

fn excess(c: &[(u32, f32)], bone: usize) -> f32 {
    c.iter().filter(|(b, _)| *b as usize == bone).map(|(_, e)| *e).fold(0.0, f32::max)
}

impl CompiledPerformance {
    fn eval_pair(&self, t: f32, with_correction: bool) -> (ControlFrame, Frame) {
        let mut ctx = EvalCtx::kinematic(self.fold_rank);
        ctx.collide = with_correction;
        let cf = control_frame(self, t, None, &ctx);
        let frame = solve_ctx(self, &cf, &[], &ctx);
        (cf, frame)
    }
}

/// Build the correction table of a compiled performance (before followers are tabulated).
pub(crate) fn tabulate(cp: &mut CompiledPerformance, opts: &CollideOptions) {
    if !opts.active() || cp.art.proxies.is_empty() {
        return;
    }
    let model = CollisionModel::new(&cp.art, &cp.rig, opts);
    if model.pairs.is_empty() {
        return;
    }
    let (dofs, groups) = build_dofs(cp, opts);
    if dofs.is_empty() {
        return;
    }
    let mut exempt = Vec::new();
    for e in cp.exceptions.iter().filter(|e| e.kind == ExceptionKind::Penetrate) {
        let Ok((a, b)) = cp.timeline.span(&e.span) else { continue };
        let mut mask = vec![false; model.pairs.len()];
        model.exempt(&e.subjects, &mut mask);
        exempt.push((a, b, mask));
    }
    let n = (cp.duration * SIM_RATE).ceil().max(1.0) as usize;
    let nd = dofs.len();
    let mut data = CollideData { opts: opts.clone(), model, dofs, groups, rows: Vec::new(), exempt };
    let margin = 0.5 * opts.allow_frac.max(0.05) * 0.1;
    let h = (opts.smooth_s / SIM_DT).round() as usize;
    let mut steps: Vec<Step> = Vec::with_capacity(n + 1);
    let mut raw_clamps: Vec<Vec<(u32, f32)>> = Vec::with_capacity(n + 1);
    let mut before: Vec<f32> = Vec::with_capacity(n + 1);
    let mut raw = vec![vec![0.0f32; nd]; n + 1];

    // Pass 1: the raw pose of every step demands a correction.
    for k in 0..=n {
        let t = k as f32 * SIM_DT;
        let (cf, frame) = cp.eval_pair(t, false);
        let step = Step::new(cp, &data, &cf, &frame);
        let w = data.model.world(&cp.rig, &frame.pose);
        let skip = data.skip_at(t, data.model.pairs.len());
        let contacts = data.model.contacts(&w, margin.max(0.004), skip.as_deref());
        let mut u = vec![0.0f32; nd];
        refine(cp, &data, &step, &contacts, &mut u);
        for (d, x) in u.iter().enumerate() {
            raw[k][d] = x * step.caps[d];
        }
        raw_clamps.push(clamps(&frame));
        before.push(contacts.iter().map(|c| c.over.max(0.0)).sum::<f32>());
        steps.push(step);
    }
    let mut rows = smooth(&raw, h);
    // Pass 2: refine against the corrected pose, and keep the correction off joint limits.
    data.rows = rows.clone();
    cp.collide = Some(Box::new(data.clone()));
    let mut raw2 = vec![vec![0.0f32; nd]; n + 1];
    for k in 0..=n {
        let t = k as f32 * SIM_DT;
        let (cf, frame) = cp.eval_pair(t, true);
        let step = Step::new(cp, &data, &cf, &frame);
        let w = data.model.world(&cp.rig, &frame.pose);
        let skip = data.skip_at(t, data.model.pairs.len());
        let contacts = data.model.contacts(&w, margin.max(0.004), skip.as_deref());
        let mut u: Vec<f32> = (0..nd).map(|d| if step.caps[d] > 0.0 { (rows[k][d] / step.caps[d]).clamp(-1.0, 1.0) } else { 0.0 }).collect();
        refine(cp, &data, &step, &contacts, &mut u);
        let now = clamps(&frame);
        // Worth: a correction that leaves most of the overlap in is movement for nothing, so it
        // fades out (smoothly) unless it clears at least a quarter of it, and is whole at 60 %.
        let after: f32 = contacts.iter().map(|c| c.over.max(0.0)).sum();
        let worth = if before[k] < 1e-3 {
            1.0
        } else {
            let x = (((1.0 - after / before[k]) - 0.25) / 0.35).clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        for (g, group) in data.groups.iter().enumerate() {
            let worse = group.bones.iter().any(|&b| excess(&now, b) > excess(&raw_clamps[k], b) + 0.5);
            for (d, dof) in data.dofs.iter().enumerate() {
                if dof.group == g {
                    raw2[k][d] = u[d] * step.caps[d] * worth * if worse { 0.5 } else { 1.0 };
                }
            }
        }
    }
    rows = smooth(&raw2, h);
    for r in &mut rows {
        for v in r.iter_mut() {
            *v *= opts.strength.clamp(0.0, 1.0);
        }
    }
    data.rows = rows;
    cp.collide = Some(Box::new(data));
}

/// The notes the solve reports for a corrected frame: one per pair left beyond allowance.
pub(crate) fn notes(cp: &CompiledPerformance, frame: &Frame) -> Vec<crate::types::SolveNote> {
    let Some(c) = &cp.collide else { return Vec::new() };
    let skip = c.skip_at(frame.time, c.model.pairs.len());
    let w = c.model.world(&cp.rig, &frame.pose);
    c.model
        .contacts(&w, 0.0, skip.as_deref())
        .into_iter()
        .filter(|ct| ct.over > 1e-3)
        .map(|ct| {
            let p = &c.model.pairs[ct.pair as usize];
            let bone = |i: u32| cp.bone_id(&c.model.proxies[i as usize].bone);
            crate::types::SolveNote {
                code: NoteCode::SelfPenetration,
                origin: None,
                bone: bone(p.a),
                other: bone(p.b),
                effector: None,
                wanted: p.allow,
                got: ct.depth,
            }
        })
        .collect()
}

/// Push the followers (ears, tail) out of the body proxies, softly: a follower that overlaps a
/// proxy beyond the pair's allowance is displaced along the contact normal by a fraction of the
/// smooth demand each step, and the part of its velocity that drives it further in is removed.
/// Nothing else of the velocity changes and nothing is added, so no energy is injected and there
/// is no snap; the spring pulls it back when the obstacle moves away.
pub(crate) fn push_followers(
    cp: &CompiledPerformance,
    c: &CollideData,
    bank: &mut crate::dynamics::FollowerBank,
    world: &thrum_gen_rig::World,
    root: &crate::util::Rigid,
) {
    const PER_STEP: f32 = 0.4;
    // Flat follower list: (bone, dynamic index).
    let mut owner: Vec<(usize, usize)> = Vec::new();
    for (di, d) in cp.followers.dynamics.iter().enumerate() {
        for b in &d.bones {
            owner.push((b.index().min(cp.rig.bones.len().saturating_sub(1)), di));
        }
    }
    let frames: Vec<crate::util::Rigid> = cp.followers.dynamics.iter().map(|d| d.frame(root)).collect();
    let strength = c.opts.strength.clamp(0.0, 1.0);
    bank.constrain(|i, p, v| {
        let Some(&(bone, di)) = owner.get(i) else { return };
        let frame = &frames[di];
        let pm = root.inv_point(frame.point(*p));
        let node = &cp.rig.bones[bone].node;
        let rf = c.model.proxies.iter().find(|q| q.bone == cp.rig.bones[bone].id).map_or(0.02, |q| q.rb.max(0.5 * q.ra));
        for (j, q) in c.model.proxies.iter().enumerate() {
            if &q.node == node || c.model.bone_hops(c.model.bone[j], bone) <= 1 {
                continue;
            }
            let (a, b) = (world.a[j], world.b[j]);
            let ab = b - a;
            let t = if ab.length_squared() > 1e-10 { ((pm - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
            let closest = a + ab * t;
            let rj = world.ra[j] + (world.rb[j] - world.ra[j]) * t;
            let d = pm - closest;
            let dist = d.length();
            let allow = c.opts.allow_frac * rf.min(rj);
            let over = rf + rj - dist - allow;
            if over <= 0.0 {
                continue;
            }
            let n = if dist > 1e-6 { d / dist } else { (pm - (a + b) * 0.5).try_normalize().unwrap_or(Vec3::Y) };
            let k = (c.opts.onset * rf.min(rj)).max(1e-4);
            let mag = PER_STEP * strength * thrum_gen_rig::demand_soft(over, k, rf.min(rj));
            let to_frame = |x: Vec3| frame.rot.inverse() * (root.rot * x);
            *p += to_frame(n * mag);
            let nf = to_frame(n);
            let vn = v.dot(nf);
            if vn < 0.0 {
                *v -= nf * vn;
            }
        }
    });
}

/// One proxy in world space (the root transform applied), for overlays.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProxyWorld {
    pub id: String,
    pub bone: String,
    pub class: String,
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub ra: f32,
    pub rb: f32,
}

impl CompiledPerformance {
    /// The proxies of a solved frame in world space.
    pub fn proxies_world(&self, frame: &Frame) -> Vec<ProxyWorld> {
        let owned;
        let model = match &self.collide {
            Some(c) => &c.model,
            None => {
                owned = CollisionModel::new(&self.art, &self.rig, &CollideOptions::default());
                &owned
            }
        };
        let w = model.world(&self.rig, &frame.pose);
        let r = crate::util::Rigid::of(&frame.root);
        model
            .proxies
            .iter()
            .enumerate()
            .map(|(i, p)| ProxyWorld {
                id: p.id.clone(),
                bone: p.bone.clone(),
                class: p.class.name().to_string(),
                a: r.point(w.a[i]).to_array(),
                b: r.point(w.b[i]).to_array(),
                ra: w.ra[i],
                rb: w.rb[i],
            })
            .collect()
    }
}
