//! Dynamics (docs/motion-evaluation.md section 7): second-order followers advanced by the
//! exact discrete step of their linear system, in a drag frame, tabulated once at compile.
//!
//! [`FollowerBank`] is the same follower run statefully, for a caller (the performer) that
//! feeds kinematic tips tick by tick; the compile-time table is built with it.

use crate::compile::time::SETTLE;
use crate::compiled::CompiledPerformance;
use crate::types::{BoneId, OriginId};
use crate::util::{fk, smoothstep, v3, Rigid, SIM_DT, SIM_RATE};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use thrum_gen_core::{Diagnostic, Pose, RigData, Transform};

/// The parameters of one dynamic, compiled to its bones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicParams {
    pub id: String,
    pub origin: OriginId,
    /// The chain control when the target is a chain (for exclusion by reach and keep).
    pub chain: Option<String>,
    /// Target bones, base to tip.
    pub bones: Vec<BoneId>,
    /// `0..1` from base to tip (0 for a single bone).
    pub s: Vec<f32>,
    pub lengths: Vec<f32>,
    pub frequency_hz: f32,
    pub damping: f32,
    pub gain: f32,
    pub falloff: f32,
    pub drag: f32,
    pub gravity: f32,
    /// Span and blend windows, seconds: from, to, blend in, blend out.
    pub window: [f32; 4],
}

impl DynamicParams {
    /// Natural frequency of bone `i` in rad/s under `settle`.
    pub fn omega(&self, i: usize, settle: f32) -> f32 {
        let s = self.s.get(i).copied().unwrap_or(0.0);
        std::f32::consts::TAU * self.frequency_hz * (1.0 - 0.6 * self.falloff * s) / settle.max(1e-3)
    }

    /// The display fade of the dynamic's span.
    pub fn fade(&self, t: f32) -> f32 {
        crate::util::Window::new(self.window[0], self.window[1], self.window[2], self.window[3]).weight(t)
    }

    /// The drag frame: the root transform carried by `1 - drag`.
    pub(crate) fn frame(&self, root: &Rigid) -> Rigid {
        let k = 1.0 - self.drag;
        Rigid { rot: Quat::IDENTITY.slerp(root.rot, k).normalize(), pos: root.pos * k }
    }
}

/// Every dynamic of a compiled performance.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowerParams {
    pub dynamics: Vec<DynamicParams>,
    pub reference_length: f32,
}

impl FollowerParams {
    /// Total number of follower bones (the length of a tip vector).
    pub fn bone_count(&self) -> usize {
        self.dynamics.iter().map(|d| d.bones.len()).sum()
    }
}

/// The step matrix `Phi` mapping `(e, v)` to `(e', v')` over `h` for natural frequency `w` and
/// damping ratio `z`, from the exact solution of `e'' = -w^2 e - 2 z w e'`.
pub fn step_matrix(w: f32, z: f32, h: f32) -> [[f32; 2]; 2] {
    let (w, z, h) = (w as f64, z as f64, h as f64);
    if w.is_nan() || w <= 0.0 {
        return [[1.0, h as f32], [0.0, 1.0]];
    }
    let m = if (z - 1.0).abs() < 1e-4 {
        let e = (-w * h).exp();
        [[e * (1.0 + w * h), e * h], [-e * w * w * h, e * (1.0 - w * h)]]
    } else if z < 1.0 {
        let wd = w * (1.0 - z * z).sqrt();
        let e = (-z * w * h).exp();
        let (c, s) = ((wd * h).cos(), (wd * h).sin());
        [[e * (c + z * w / wd * s), e * s / wd], [-e * w * w / wd * s, e * (c - z * w / wd * s)]]
    } else {
        let q = (z * z - 1.0).sqrt();
        let (r1, r2) = (-w * (z - q), -w * (z + q));
        let (e1, e2) = ((r1 * h).exp(), (r2 * h).exp());
        let d = r1 - r2;
        [[(-r2 * e1 + r1 * e2) / d, (e1 - e2) / d], [(-r2 * r1 * e1 + r1 * r2 * e2) / d, (r1 * e1 - r2 * e2) / d]]
    };
    [[m[0][0] as f32, m[0][1] as f32], [m[1][0] as f32, m[1][1] as f32]]
}

/// The state of a bank of followers: each follower bone's position (in its dynamic's drag frame)
/// and velocity, in the order of the tip vector.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowerState {
    pub positions: Vec<[f32; 3]>,
    pub velocities: Vec<[f32; 3]>,
}

/// Follower states advanced statefully by the exact step.
#[derive(Clone, Debug, PartialEq)]
pub struct FollowerBank {
    params: FollowerParams,
    p: Vec<Vec3>,
    v: Vec<Vec3>,
}

impl FollowerBank {
    /// A bank at rest at the origin; call [`FollowerBank::reset`] with the first tips.
    pub fn new(params: &FollowerParams) -> FollowerBank {
        let n = params.bone_count();
        FollowerBank { params: params.clone(), p: vec![Vec3::ZERO; n], v: vec![Vec3::ZERO; n] }
    }

    /// Let `f` adjust each follower's position and velocity (index in the tip vector), in place.
    pub(crate) fn constrain(&mut self, mut f: impl FnMut(usize, &mut Vec3, &mut Vec3)) {
        for i in 0..self.p.len() {
            let (mut p, mut v) = (self.p[i], self.v[i]);
            f(i, &mut p, &mut v);
            self.p[i] = p;
            self.v[i] = v;
        }
    }

    /// Every follower at its tip with zero velocity.
    pub fn reset(&mut self, tips: &[[f32; 3]]) {
        for (i, p) in self.p.iter_mut().enumerate() {
            *p = tips.get(i).map_or(Vec3::ZERO, |t| v3(*t));
        }
        self.v.iter_mut().for_each(|v| *v = Vec3::ZERO);
    }

    /// Advance one step of `SIM_DT` with the tips (in each dynamic's drag frame) held.
    pub fn step(&mut self, tips: &[[f32; 3]], settle: f32) {
        let mut i = 0;
        for d in &self.params.dynamics {
            for b in 0..d.bones.len() {
                let q = tips.get(i).map_or(self.p[i], |t| v3(*t));
                let phi = step_matrix(d.omega(b, settle), d.damping, SIM_DT);
                let e = self.p[i] - q;
                let v = self.v[i];
                let e2 = e * phi[0][0] + v * phi[0][1];
                let v2 = e * phi[1][0] + v * phi[1][1];
                self.p[i] = q + e2;
                self.v[i] = v2;
                i += 1;
            }
        }
    }

    /// A bank continuing from a saved state.
    pub fn from_state(params: &FollowerParams, state: &FollowerState) -> FollowerBank {
        let mut bank = FollowerBank::new(params);
        bank.set_state(state);
        bank
    }

    /// The bank's state.
    pub fn state(&self) -> FollowerState {
        FollowerState { positions: self.positions(), velocities: self.v.iter().map(|v| v.to_array()).collect() }
    }

    /// Continue from a saved state (missing entries stay as they were).
    pub fn set_state(&mut self, state: &FollowerState) {
        for (p, s) in self.p.iter_mut().zip(&state.positions) {
            *p = v3(*s);
        }
        for (v, s) in self.v.iter_mut().zip(&state.velocities) {
            *v = v3(*s);
        }
    }

    /// Follower positions, in each dynamic's drag frame.
    pub fn positions(&self) -> Vec<[f32; 3]> {
        self.p.iter().map(|p| p.to_array()).collect()
    }

    /// Show the followers on a kinematic pose: `weights` holds each dynamic's display weight.
    /// Returns the bones it changed.
    pub fn apply(&self, rig: &RigData, root: &Transform, pose: &mut Pose, weights: &[f32]) -> Vec<usize> {
        apply_followers(rig, &self.params, &Rigid::of(root), pose, &self.p, weights)
    }
}

/// The display step: each bone's kinematic direction turned toward the direction from its
/// (already followed) origin to its follower, by the dynamic's weight; lengths are kept.
pub(crate) fn apply_followers(rig: &RigData, params: &FollowerParams, root: &Rigid, pose: &mut Pose, positions: &[Vec3], weights: &[f32]) -> Vec<usize> {
    let mut touched = Vec::new();
    let (_, kin_rots) = fk(rig, pose);
    let mut i0 = 0;
    for (di, d) in params.dynamics.iter().enumerate() {
        let n = d.bones.len();
        let g = weights.get(di).copied().unwrap_or(0.0);
        if g == 0.0 || d.gain == 0.0 {
            i0 += n;
            continue;
        }
        let frame = d.frame(root);
        for (k, b) in d.bones.iter().enumerate() {
            let b = b.index();
            if b >= rig.bones.len() {
                continue;
            }
            let (mats, rots) = fk(rig, pose);
            let origin = mats[b];
            let target = root.inv_point(frame.point(positions[i0 + k]));
            let dk = kin_rots[b] * Vec3::Y;
            let Some(dp) = (target - origin).try_normalize() else {
                continue;
            };
            let (axis, angle) = Quat::from_rotation_arc(dk, dp).to_axis_angle();
            if !angle.is_finite() || angle == 0.0 {
                continue;
            }
            let delta = Quat::from_axis_angle(axis, angle * g);
            let world = (delta * kin_rots[b]).normalize();
            let parent = rig.bones[b].parent.map_or(Quat::IDENTITY, |p| rots[p as usize]);
            pose.locals[b].rotation = (parent.inverse() * world).normalize().to_array();
            touched.push(b);
        }
        i0 += n;
    }
    touched
}

/// The kinematic tip of every follower bone in its dynamic's drag frame, with the gravity
/// offset, for a pose under a root transform.
pub(crate) fn tips(rig: &RigData, params: &FollowerParams, root: &Transform, pose: &Pose) -> Vec<[f32; 3]> {
    let (mats, rots) = fk(rig, pose);
    let r = Rigid::of(root);
    let mut out = Vec::with_capacity(params.bone_count());
    for d in &params.dynamics {
        let frame = d.frame(&r);
        for (k, b) in d.bones.iter().enumerate() {
            let b = b.index().min(rig.bones.len().saturating_sub(1));
            let len = d.lengths.get(k).copied().unwrap_or(0.0);
            let tip_model = mats[b] + rots[b] * Vec3::new(0.0, len, 0.0);
            let world = r.point(tip_model);
            let loose = 1.0 - d.falloff * (1.0 - d.s.get(k).copied().unwrap_or(0.0));
            let down = Vec3::new(0.0, -d.gravity * loose * len, 0.0);
            let q = frame.inv_point(world) + frame.inv_dir(down);
            out.push(q.to_array());
        }
    }
    out
}

/// Interpolated follower positions at `t` from the table rows.
pub(crate) fn table_at(rows: &[Vec<[f32; 3]>], t: f32) -> Option<Vec<Vec3>> {
    if rows.is_empty() {
        return None;
    }
    let x = (t * SIM_RATE).max(0.0);
    let r = x.round();
    let (k, s) = if (x - r).abs() < 1e-4 { (r as usize, 0.0) } else { (x.floor() as usize, x - x.floor()) };
    let last = rows.len() - 1;
    if k >= last {
        return Some(rows[last].iter().map(|p| v3(*p)).collect());
    }
    if s == 0.0 {
        return Some(rows[k].iter().map(|p| v3(*p)).collect());
    }
    Some(rows[k].iter().zip(&rows[k + 1]).map(|(a, b)| v3(*a) * (1.0 - s) + v3(*b) * s).collect())
}

impl CompiledPerformance {
    /// The follower parameters, for a [`FollowerBank`].
    pub fn follower_params(&self) -> &FollowerParams {
        &self.followers
    }

    /// The kinematic follower inputs at `t` (the tips the table was stepped with).
    pub fn follower_inputs(&self, t: f32) -> Vec<[f32; 3]> {
        let frame = self.kinematic_frame(t);
        tips(&self.rig, &self.followers, &frame.root, &frame.pose)
    }

    /// The frame at `t` with constraints and without followers or contacts: what the
    /// sequential pass steps followers and records contact positions from.
    pub(crate) fn kinematic_frame(&self, t: f32) -> crate::types::Frame {
        let ctx = crate::eval::EvalCtx::kinematic(self.fold_rank);
        let cf = crate::eval::layers::control_frame(self, t, None, &ctx);
        crate::eval::solve::solve_ctx(self, &cf, &[], &ctx)
    }

    /// World positions of the contact effectors at `t`, interpolated from the per-step table.
    pub(crate) fn contact_positions(&self, t: f32) -> Option<Vec<Vec3>> {
        table_at(&self.contact_rows, t)
    }

    /// `Style.settle` at `t`, which scales follower frequencies.
    pub fn follower_settle(&self, t: f32) -> f32 {
        self.style.at(t).values[SETTLE]
    }

    /// The stored follower state of step `k` (time `k * SIM_DT`).
    pub fn follower_row(&self, k: usize) -> Option<&[[f32; 3]]> {
        self.follower_rows.get(k).map(Vec::as_slice)
    }

    /// Number of stored follower steps.
    pub fn follower_steps(&self) -> usize {
        self.follower_rows.len()
    }
}

/// The sequential pass over the steps, with the loop warm-up and closure for a looping
/// performance. Returns the rows and the loop residual warning.
/// Rows of contact positions are recorded when anything can plant (an authored plant or a
/// plan's stance); follower rows when there are dynamics.
/// Follower rows, contact rows, follower input rows and the loop residual warning.
type Tables = (Vec<Vec<[f32; 3]>>, Vec<Vec<[f32; 3]>>, Vec<Vec<[f32; 3]>>, Option<Diagnostic>);

pub(crate) fn tabulate(cp: &CompiledPerformance) -> Tables {
    let plants = !cp.stances.is_empty() || cp.constraints.iter().any(|c| matches!(c.kind, crate::compiled::CKind::Plant { .. }));
    let contacts = plants && !cp.contact_effs.is_empty();
    let followers = !cp.followers.dynamics.is_empty();
    if !contacts && !followers {
        return (Vec::new(), Vec::new(), Vec::new(), None);
    }
    let n = (cp.duration * SIM_RATE).ceil().max(1.0) as usize;
    let mut inputs = Vec::with_capacity(n + 1);
    let mut settles = Vec::with_capacity(n + 1);
    // Body proxies of every step, when the self-collision correction is on: the followers are
    // pushed out of them (docs/motion-evaluation.md section 6.7).
    let push = followers.then_some(cp.collide.as_deref()).flatten();
    let mut obstacles: Vec<(thrum_gen_rig::World, Rigid)> = Vec::new();
    let mut contact_rows = Vec::new();
    for k in 0..=n {
        let t = k as f32 * SIM_DT;
        let frame = cp.kinematic_frame(t);
        if contacts {
            let r = Rigid::of(&frame.root);
            contact_rows.push(
                cp.contact_effs
                    .iter()
                    .map(|&e| crate::eval::solve::effector_model(cp, &frame.pose, e as usize).map_or([0.0; 3], |p| r.point(p).to_array()))
                    .collect(),
            );
        }
        if followers {
            inputs.push(tips(&cp.rig, &cp.followers, &frame.root, &frame.pose));
            settles.push(cp.follower_settle(t));
            if let Some(c) = push {
                obstacles.push((c.model.world(&cp.rig, &frame.pose), Rigid::of(&frame.root)));
            }
        }
    }
    if !followers {
        return (Vec::new(), contact_rows, Vec::new(), None);
    }
    let mut bank = FollowerBank::new(&cp.followers);
    bank.reset(&inputs[0]);
    let step = |bank: &mut FollowerBank, k: usize| {
        bank.step(&inputs[k], settles[k]);
        if let (Some(c), Some((world, root))) = (push, obstacles.get(k + 1).or(obstacles.get(k))) {
            crate::collide::push_followers(cp, c, bank, world, root);
        }
    };
    if cp.looping {
        for _ in 0..2 {
            for k in 0..n {
                step(&mut bank, k);
            }
        }
    }
    let mut rows = Vec::with_capacity(n + 1);
    rows.push(bank.positions());
    for k in 0..n {
        step(&mut bank, k);
        rows.push(bank.positions());
    }
    let mut warning = None;
    if cp.looping {
        let r: Vec<Vec3> = rows[n].iter().zip(&rows[0]).map(|(a, b)| v3(*a) - v3(*b)).collect();
        let l = cp.followers.reference_length.max(1e-6);
        let worst = r.iter().map(|v| v.length()).fold(0.0f32, f32::max) / l;
        if worst > 1e-6 {
            warning =
                Some(Diagnostic::warning("motion.loop_follower_residual", format!("follower loop residual {worst} reference lengths")).subject(cp.id.as_str()));
        }
        let start = 0.9 * n as f32;
        for (k, row) in rows.iter_mut().enumerate() {
            let kf = k as f32;
            if kf < start {
                continue;
            }
            let f = smoothstep((kf - start) / (0.1 * n as f32));
            for (p, d) in row.iter_mut().zip(&r) {
                *p = (v3(*p) - *d * f).to_array();
            }
        }
    }
    (rows, contact_rows, inputs, warning)
}

/// The phase lag of each bone of a dynamic behind its kinematic target over `[t0, t1]`: the shift
/// (within ±0.5 s) that best correlates the follower's motion with its input's, both in the drag
/// frame, from the tabulated rows. Returns `(bone, lag in seconds, correlation)`; a bone that does
/// not move has lag and correlation 0.
pub fn follower_lag(compiled: &CompiledPerformance, dynamic: &str, t0: f32, t1: f32) -> Vec<(BoneId, f32, f32)> {
    let mut out = Vec::new();
    let Some(di) = compiled.followers.dynamics.iter().position(|d| d.id == dynamic) else { return out };
    let i0: usize = compiled.followers.dynamics[..di].iter().map(|d| d.bones.len()).sum();
    let rows = &compiled.follower_rows;
    let inputs = &compiled.follower_input_rows;
    let n = rows.len().min(inputs.len());
    if n == 0 {
        return out;
    }
    let k0 = ((t0.max(0.0) * SIM_RATE).ceil() as usize).min(n - 1);
    let k1 = ((t1.max(0.0) * SIM_RATE).floor() as usize).min(n - 1);
    let max_lag = (0.5 * SIM_RATE).round() as i64;
    for (j, b) in compiled.followers.dynamics[di].bones.iter().enumerate() {
        let i = i0 + j;
        let mut best = (0.0f32, 0.0f32);
        for lag in -max_lag..=max_lag {
            let pairs: Vec<(Vec3, Vec3)> = (k0..=k1)
                .filter_map(|k| {
                    let src = k as i64 - lag;
                    (src >= 0 && (src as usize) < n).then(|| (v3(rows[k][i]), v3(inputs[src as usize][i])))
                })
                .collect();
            if pairs.len() < 2 {
                continue;
            }
            let m = pairs.len() as f32;
            let my = pairs.iter().fold(Vec3::ZERO, |a, p| a + p.0) / m;
            let mx = pairs.iter().fold(Vec3::ZERO, |a, p| a + p.1) / m;
            let (mut sxy, mut sxx, mut syy) = (0.0f32, 0.0f32, 0.0f32);
            for (y, x) in &pairs {
                let (dy, dx) = (*y - my, *x - mx);
                sxy += dy.dot(dx);
                sxx += dx.length_squared();
                syy += dy.length_squared();
            }
            if sxx <= 1e-12 || syy <= 1e-12 {
                continue;
            }
            let c = sxy / (sxx * syy).sqrt();
            if c > best.1 {
                best = (lag as f32 * SIM_DT, c);
            }
        }
        out.push((*b, best.0, best.1));
    }
    out
}
