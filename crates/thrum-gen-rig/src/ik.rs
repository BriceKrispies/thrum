//! IK solvers of the articulation (`docs/articulation.md` section 9): the analytic limb solve
//! (two bones with a hinge mid joint plus an end segment, after the leg solve of
//! `ontogen-animation`), damped least squares for chains and longer limbs, and the aim solver.

use crate::control::{decompose_q, limit_angle, limit_swing, range_map, range_unmap, swing_twist_q, LimitMode};
use crate::{forward_locals as forward, quat_of, v3};
use glam::{Mat3, Mat4, Quat, Vec3};
use thrum_gen_core::{JointKind, Pose, RigData, Transform};

/// `v` made perpendicular to unit `against`; `fallback` is tried when `v` is parallel to it.
fn ortho(v: Vec3, against: Vec3, fallback: Vec3) -> Vec3 {
    let p = v - against * v.dot(against);
    if let Some(n) = p.try_normalize() {
        return n;
    }
    let q = fallback - against * fallback.dot(against);
    q.try_normalize().unwrap_or_else(|| against.any_orthonormal_vector())
}

fn hinge_limits(rig: &RigData, b: usize) -> (f32, f32) {
    let j = &rig.bones[b].joint;
    let a = j.min_deg[0].to_radians();
    let c = j.max_deg[0].to_radians();
    (a.min(c), a.max(c))
}

/// Geometry of a limb solved analytically: an upper bone with a free joint, a hinge mid bone and
/// a hinge end segment carrying the contact point.
#[derive(Clone, Debug)]
pub struct LimbGeom {
    pub upper: usize,
    pub lower: usize,
    pub end: usize,
    /// Translation of the mid bone in the upper bone's frame.
    k: Vec3,
    /// Length from the mid joint to the end joint.
    l2: f32,
    q_low: Quat,
    q_end: Quat,
    /// The contact point in the end bone's frame.
    contact: Vec3,
    /// Bind hinge axis of the mid joint in model space (the pole of the solve).
    n0: Vec3,
    /// Bind rotation of the end bone in model space.
    end_bind: Quat,
    knee: (f32, f32),
    ankle: (f32, f32),
    alpha: f32,
    beta: f32,
    psi: f32,
    branch: f32,
}

/// Result of a limb solve.
#[derive(Clone, Copy, Debug)]
pub struct LimbSolution {
    /// Model-space rotation of the upper bone.
    pub upper_rot: Quat,
    /// Mid hinge angle relative to bind, radians.
    pub theta: f32,
    /// End hinge angle relative to bind, radians.
    pub phi: f32,
    /// Where the contact point ends up, model space.
    pub contact: Vec3,
}

impl LimbGeom {
    /// The analytic geometry of a limb whose bones are `bones` (base to tip) and whose contact
    /// point is `contact` in the last bone's bind frame; `None` unless the limb has exactly three
    /// bones in a parent chain with hinge mid and end joints.
    pub fn new(rig: &RigData, bones: &[usize], contact: Vec3) -> Option<LimbGeom> {
        let [upper, lower, end] = <[usize; 3]>::try_from(bones).ok()?;
        let n = rig.bones.len();
        if upper >= n || lower >= n || end >= n {
            return None;
        }
        if rig.bones[lower].parent != Some(upper as u32) || rig.bones[end].parent != Some(lower as u32) {
            return None;
        }
        if rig.bones[lower].joint.kind != JointKind::Hinge || rig.bones[end].joint.kind != JointKind::Hinge {
            return None;
        }
        let k = v3(rig.bones[lower].bind_local.translation);
        let l2 = v3(rig.bones[end].bind_local.translation).length();
        let q_low = quat_of(rig.bones[lower].bind_local.rotation);
        let q_end = quat_of(rig.bones[end].bind_local.rotation);
        let rot = |b: usize| Quat::from_mat4(&Mat4::from_cols_array(&rig.bones[b].bind_world)).normalize();
        let alpha = k.dot(q_low * Vec3::Y) * l2;
        let beta = k.dot(q_low * Vec3::Z) * l2;
        let psi = beta.atan2(alpha);
        let knee = hinge_limits(rig, lower);
        let branch = if psi.abs() > 2f32.to_radians() {
            -psi.signum()
        } else if knee.1 >= -knee.0 {
            1.0
        } else {
            -1.0
        };
        Some(LimbGeom {
            upper,
            lower,
            end,
            k,
            l2,
            q_low,
            q_end,
            contact,
            n0: rot(lower) * Vec3::X,
            end_bind: rot(end),
            knee,
            ankle: hinge_limits(rig, end),
            alpha,
            beta,
            psi,
            branch,
        })
    }

    fn k2(&self) -> f32 {
        self.k.length_squared() + self.l2 * self.l2
    }
    fn r(&self) -> f32 {
        (self.alpha * self.alpha + self.beta * self.beta).sqrt().max(1e-9)
    }
    /// Upper-to-end joint distance at mid angle `theta`.
    fn d_at(&self, theta: f32) -> f32 {
        (self.k2() + 2.0 * (self.alpha * theta.cos() + self.beta * theta.sin())).max(0.0).sqrt()
    }
    /// Shortest and longest upper-to-end joint distance on the solve's bend branch inside the
    /// mid joint's limits.
    fn span(&self) -> (f32, f32) {
        let hi = self.d_at(self.psi.clamp(self.knee.0, self.knee.1));
        let end = if self.branch > 0.0 { self.knee.1 } else { self.knee.0 };
        let along = (end - self.psi) * self.branch;
        let lo = if (0.0..=std::f32::consts::PI).contains(&along) { self.d_at(end) } else { (self.k2() - 2.0 * self.r()).max(0.0).sqrt() };
        (lo.min(hi), hi)
    }

    /// Reach shell along `dir` from the attachment with the end segment at its bind orientation:
    /// the shortest and longest attachment-to-contact distance, metres.
    pub fn reach_along(&self, dir: Vec3) -> (f32, f32) {
        let dir = dir.try_normalize().unwrap_or(Vec3::NEG_Y);
        let o = self.end_bind * self.contact;
        let b = dir.dot(o);
        let (lo, hi) = self.span();
        let base = b * b - o.length_squared();
        let disc_hi = (base + hi * hi).max(0.0);
        let disc_lo = base + lo * lo;
        let max = b + disc_hi.sqrt();
        let min = if disc_lo >= 0.0 { b + disc_lo.sqrt() } else { b - disc_hi.sqrt() };
        (min.max(0.0), max.max(0.0))
    }

    /// Upper rotation, mid angle and end-joint offset in the upper frame for an end joint aimed
    /// at `ankle_t` from `hip`, with lengths scaled by `f` and the mid joint swivelled.
    fn two_bone(&self, hip: Vec3, ankle_t: Vec3, swivel: f32, f: f32) -> (Quat, f32, Vec3) {
        let v = ankle_t - hip;
        let dist = v.length();
        let f1 = if dist > 1e-9 { v / dist } else { Vec3::NEG_Y };
        let (lo, hi) = self.span();
        let d = dist.clamp(lo * f, hi * f);
        let ca = ((d * d - f * f * self.k2()) / (2.0 * f * f * self.r())).clamp(-1.0, 1.0);
        let theta = (self.psi + self.branch * ca.acos()).clamp(self.knee.0, self.knee.1);
        let a_loc = f * (self.k + self.q_low * Vec3::new(0.0, self.l2 * theta.cos(), self.l2 * theta.sin()));
        let e1 = a_loc.try_normalize().unwrap_or(Vec3::Y);
        let e2 = ortho(self.q_low * Vec3::X, e1, Vec3::X);
        let e3 = e1.cross(e2);
        let f2 = Quat::from_axis_angle(f1, swivel) * ortho(self.n0, f1, Vec3::X);
        let f3 = f1.cross(f2);
        let rot = Mat3::from_cols(f1, f2, f3) * Mat3::from_cols(e1, e2, e3).transpose();
        (Quat::from_mat3(&rot).normalize(), theta, a_loc)
    }

    /// Solve so the contact point lands on `target` with the end segment as close to `end_rot`
    /// (model space) as its hinge allows. `swivel` in radians; `stretch` lengthens every bone by
    /// `1 + stretch`. A target beyond the shell is solved at full extension toward it.
    pub fn solve(&self, hip: Vec3, target: Vec3, end_rot: Quat, swivel: f32, stretch: f32) -> LimbSolution {
        let f = (1.0 + stretch).max(0.05);
        let c = 1.0 / f.sqrt();
        let contact = self.contact * Vec3::new(c, f, c);
        let d_t = end_rot * Vec3::Y;
        let mut wf = end_rot;
        let mut out = LimbSolution { upper_rot: Quat::IDENTITY, theta: 0.0, phi: 0.0, contact: target };
        for _ in 0..16 {
            let ankle_t = target - wf * contact;
            let (r_u, theta, a_loc) = self.two_bone(hip, ankle_t, swivel, f);
            let w0 = r_u * self.q_low * Quat::from_rotation_x(theta) * self.q_end;
            let phi = d_t.dot(w0 * Vec3::Z).atan2(d_t.dot(w0 * Vec3::Y)).clamp(self.ankle.0, self.ankle.1);
            wf = (w0 * Quat::from_rotation_x(phi)).normalize();
            out = LimbSolution { upper_rot: r_u, theta, phi, contact: hip + r_u * a_loc + wf * contact };
        }
        out
    }

    /// Write a solution into bone-local transforms; `parent_rot` is the model rotation of the
    /// upper bone's parent.
    pub fn apply(&self, locals: &mut [Transform], parent_rot: Quat, sol: &LimbSolution, stretch: f32) {
        let f = (1.0 + stretch).max(0.05);
        let c = 1.0 / f.sqrt();
        let set = |locals: &mut [Transform], b: usize, q: Quat| {
            if let Some(t) = locals.get_mut(b) {
                t.rotation = q.normalize().to_array();
                if stretch != 0.0 {
                    t.scale = [t.scale[0] * c, t.scale[1] * f, t.scale[2] * c];
                }
            }
        };
        set(locals, self.upper, parent_rot.inverse() * sol.upper_rot);
        set(locals, self.lower, self.q_low * Quat::from_rotation_x(sol.theta));
        set(locals, self.end, self.q_end * Quat::from_rotation_x(sol.phi));
    }
}

/// Reach shell of a limb along `dir` (section 5): from the analytic geometry when the limb has
/// one, else from zero to the summed bone lengths.
pub fn limb_reach(rig: &RigData, bones: &[usize], contact_local: Vec3, dir: Vec3) -> (f32, f32) {
    if let Some(g) = LimbGeom::new(rig, bones, contact_local) {
        return g.reach_along(dir);
    }
    let n = bones.len();
    let along: f32 = bones.iter().take(n.saturating_sub(1)).filter_map(|&b| rig.bones.get(b)).map(|b| b.length).sum();
    (0.0, along + contact_local.length())
}

// ------------------------------------------------------------------ damped least squares

/// Damping of the least-squares step.
const DLS_LAMBDA: f32 = 0.05;
/// Forward-difference step of the Jacobian, normalised units.
const DLS_STEP: f32 = 1e-3;
const DLS_ITERATIONS: usize = 24;

struct Param {
    bone: usize,
    axis: usize,
}

fn bone_rotation(rig: &RigData, b: usize, values: &[f32; 3]) -> Quat {
    let j = &rig.bones[b].joint;
    let bind = quat_of(rig.bones[b].bind_local.rotation);
    let m = |k: usize| range_map(values[k], j.min_deg[k], j.max_deg[k]);
    match j.kind {
        JointKind::Ball => bind * swing_twist_q(m(0), m(2), m(1)),
        JointKind::Hinge => bind * Quat::from_rotation_x(m(0).to_radians()),
        JointKind::Fixed => bind,
    }
}

/// The soft-knee limits on one bone's normalised values.
fn limit_values(rig: &RigData, b: usize, v: &mut [f32; 3], limits: &dyn Fn(&str) -> LimitMode) {
    let bone = &rig.bones[b];
    let j = &bone.joint;
    let m = |v: f32, k: usize| range_map(v, j.min_deg[k], j.max_deg[k]);
    let u = |a: f32, k: usize| range_unmap(a, j.min_deg[k], j.max_deg[k]);
    match j.kind {
        JointKind::Ball => {
            let (sx, sz) = limit_swing(m(v[0], 0), m(v[2], 2), j, limits(&format!("joint:{}:swing.x", bone.id)));
            let t = limit_angle(m(v[1], 1), j.min_deg[1], j.max_deg[1], limits(&format!("joint:{}:twist", bone.id)));
            *v = [u(sx, 0), u(t, 1), u(sz, 2)];
        }
        JointKind::Hinge => {
            let a = limit_angle(m(v[0], 0), j.min_deg[0], j.max_deg[0], limits(&format!("joint:{}:rx", bone.id)));
            v[0] = u(a, 0);
        }
        JointKind::Fixed => {}
    }
}

/// Damped least squares over the free joint parameters of `chain` (a parent chain, base to tip,
/// in normalised units) so that `end_local` in the last bone's frame reaches `target` (model
/// space). Starts from `locals`, runs exactly 24 iterations with the soft-knee limits after each,
/// and writes the result back. Returns where the end point ends up.
pub fn solve_dls(rig: &RigData, locals: &mut [Transform], chain: &[usize], end_local: Vec3, target: Vec3, limits: &dyn Fn(&str) -> LimitMode) -> Vec3 {
    let Some(&base) = chain.first() else {
        return target;
    };
    let (mats, rots) = forward(rig, locals);
    let parent_ix = rig.bones[base].parent.map(|p| p as usize);
    let parent = parent_ix.map_or(Mat4::IDENTITY, |p| mats[p]);
    let parent_rot = parent_ix.map_or(Quat::IDENTITY, |p| rots[p]);
    let parent_scaled = parent_ix.is_some_and(|p| locals[p].scale != [1.0; 3]);
    let mut values: Vec<[f32; 3]> = chain
        .iter()
        .map(|&b| {
            let j = &rig.bones[b].joint;
            let bind = quat_of(rig.bones[b].bind_local.rotation);
            let cur = quat_of(locals[b].rotation);
            let d = decompose_q((bind.inverse() * cur).normalize());
            match j.kind {
                JointKind::Ball => [
                    range_unmap(d[0], j.min_deg[0], j.max_deg[0]),
                    range_unmap(d[2], j.min_deg[1], j.max_deg[1]),
                    range_unmap(d[1], j.min_deg[2], j.max_deg[2]),
                ],
                JointKind::Hinge => {
                    let q = (bind.inverse() * cur).normalize();
                    let a = 2.0 * q.x.atan2(q.w);
                    [range_unmap(a.to_degrees(), j.min_deg[0], j.max_deg[0]), 0.0, 0.0]
                }
                JointKind::Fixed => [0.0; 3],
            }
        })
        .collect();
    let mut params: Vec<Param> = Vec::new();
    for (i, &b) in chain.iter().enumerate() {
        let j = &rig.bones[b].joint;
        let axes: &[usize] = match j.kind {
            JointKind::Ball => &[0, 2, 1],
            JointKind::Hinge => &[0],
            JointKind::Fixed => &[],
        };
        for &axis in axes {
            params.push(Param { bone: i, axis });
        }
    }
    // Composed as `forward` composes: scale is not inherited.
    let end_of = |values: &[[f32; 3]]| -> Vec3 {
        let (mut m, mut q, mut scaled) = (parent, parent_rot, parent_scaled);
        for (i, &b) in chain.iter().enumerate() {
            let t = &locals[b];
            let r = bone_rotation(rig, b, &values[i]);
            let qw = (q * r).normalize();
            m = if scaled {
                Mat4::from_scale_rotation_translation(v3(t.scale), qw, m.transform_point3(v3(t.translation)))
            } else {
                m * Mat4::from_scale_rotation_translation(v3(t.scale), r, v3(t.translation))
            };
            q = qw;
            scaled = t.scale != [1.0; 3];
        }
        m.transform_point3(end_local)
    };
    for _ in 0..DLS_ITERATIONS {
        let p = end_of(&values);
        let e = target - p;
        let cols: Vec<Vec3> = params
            .iter()
            .map(|prm| {
                let mut v = values.clone();
                v[prm.bone][prm.axis] += DLS_STEP;
                (end_of(&v) - p) / DLS_STEP
            })
            .collect();
        let mut jjt = Mat3::from_diagonal(Vec3::splat(DLS_LAMBDA * DLS_LAMBDA));
        for c in &cols {
            jjt += Mat3::from_cols(*c * c.x, *c * c.y, *c * c.z);
        }
        let y = jjt.inverse() * e;
        for (prm, c) in params.iter().zip(&cols) {
            values[prm.bone][prm.axis] += c.dot(y);
        }
        for (i, &b) in chain.iter().enumerate() {
            limit_values(rig, b, &mut values[i], limits);
        }
    }
    let reached = end_of(&values);
    for (i, &b) in chain.iter().enumerate() {
        locals[b].rotation = bone_rotation(rig, b, &values[i]).to_array();
    }
    reached
}

// ------------------------------------------------------------------ aim

/// Point the bone axis `axis` (in the last bone's frame) at `target` (model space) by
/// distributing the rotation over `bones` (a parent chain, base to tip) with the given shares,
/// as the gaze distribution does. Shares that sum to 1 turn the axis fully onto the target when
/// the bones rotate about a common pivot. Bones missing from the rig are skipped.
pub fn aim(rig: &RigData, pose: &mut Pose, bones: &[usize], shares: &[f32], axis: [f32; 3], target: [f32; 3]) {
    let Some(&tip) = bones.last() else {
        return;
    };
    if tip >= rig.bones.len() {
        return;
    }
    if pose.locals.len() < rig.bones.len() {
        pose.locals.extend(rig.bones[pose.locals.len()..].iter().map(|b| b.bind_local));
    }
    let (mats, rots) = forward(rig, &pose.locals);
    let origin = mats[tip].w_axis.truncate();
    let current = (rots[tip] * v3(axis)).try_normalize();
    let wanted = (v3(target) - origin).try_normalize();
    let (Some(current), Some(wanted)) = (current, wanted) else {
        return;
    };
    let (rot_axis, angle) = Quat::from_rotation_arc(current, wanted).to_axis_angle();
    for (i, &b) in bones.iter().enumerate() {
        let share = shares.get(i).copied().unwrap_or(0.0);
        if b >= rig.bones.len() || share == 0.0 {
            continue;
        }
        let (_, rots) = forward(rig, &pose.locals);
        let parent = rig.bones[b].parent.map_or(Quat::IDENTITY, |p| rots[p as usize]);
        let delta = Quat::from_axis_angle(rot_axis, angle * share);
        let local = quat_of(pose.locals[b].rotation);
        pose.locals[b].rotation = (parent.inverse() * delta * parent * local).normalize().to_array();
    }
}
