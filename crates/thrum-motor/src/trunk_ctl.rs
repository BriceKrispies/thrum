//! The trunk controller (WG-4834): what the motor *asks* the dynamic trunk's feet to do.
//!
//! The controller turns a target (a height, a vertical speed, a travel velocity, an
//! orientation) into a wrench about the centre of mass and shares it among the planted feet.
//! Each foot's share is limited by the same contact rules the physics applies
//! ([`Support::admissible`]), so the controller plans with what the feet can deliver; the
//! physics then limits every request again before applying it. Nothing here moves the trunk.
use thrum_core::{Quat, Vec3};
use thrum_physics::{Limits, Support, TrunkMass, TrunkState};

/// A target for the trunk. Every field is a request, not a guarantee.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    /// Wanted height of the centre of mass above the ground under it (m).
    pub height: f32,
    /// Ground height under the centre of mass (m).
    pub ground: f32,
    /// Wanted vertical speed (m/s).
    pub vy: f32,
    /// Natural frequency (rad/s) and damping ratio of the height response.
    pub omega: f32,
    pub zeta: f32,
    /// When set, the vertical force aims at this vertical speed within the given time constant
    /// (s) instead of tracking the height: a push.
    pub drive: Option<(f32, f32)>,
    /// Wanted horizontal velocity, the time constant to reach it (s) and the largest
    /// horizontal acceleration asked for (m/s²).
    pub vel: Vec3,
    pub vel_tau: f32,
    pub accel_max: f32,
    /// Wanted orientation, and the natural frequency and damping of the turn towards it.
    pub rot: Quat,
    pub rot_omega: f32,
    pub rot_zeta: f32,
    /// Wanted angular velocity (world, rad/s): the turn is damped towards it rather than to rest.
    pub angvel: Vec3,
    /// Share of the time the gait has a foot on the ground (1 standing or walking, less with
    /// flights). Over a stride the feet must give the body its weight's worth of impulse, all of
    /// it while they are down, so their vertical force is scaled by its inverse.
    pub support_share: f32,
}

/// The wrench (force, torque about the centre of mass) that would bring the trunk to `t`,
/// gravity included.
pub fn wrench(m: &TrunkMass, st: &TrunkState, t: &Target) -> (Vec3, Vec3) {
    let g = m.weight();
    let y = st.pos.y - t.ground;
    let ay = match t.drive {
        Some((vy, tau)) => (vy - st.linvel.y) / tau.max(1e-3),
        None => {
            t.omega * t.omega * (t.height - y) + 2.0 * t.zeta * t.omega * (t.vy - st.linvel.y) - g / m.mass * (1.0 - 1.0 / t.support_share.clamp(0.25, 1.0))
        }
    };
    let vh = Vec3::new(st.linvel.x, 0.0, st.linvel.z);
    let ah = ((Vec3::new(t.vel.x, 0.0, t.vel.z) - vh) / t.vel_tau.max(1e-3)).clamp_length_max(t.accel_max);
    let force = Vec3::new(ah.x * m.mass, g + ay * m.mass, ah.z * m.mass);
    // Orientation error as a rotation vector (world), the shortest way round.
    let mut dq = (t.rot * st.rot.inverse()).normalize();
    if dq.w < 0.0 {
        dq = -dq;
    }
    let (axis, angle) = dq.to_axis_angle();
    let err = if angle.is_finite() { axis * angle } else { Vec3::ZERO };
    let alpha = err * (t.rot_omega * t.rot_omega) + (t.angvel - st.angvel) * (2.0 * t.rot_zeta * t.rot_omega);
    (force, m.world_inertia(st.rot) * alpha)
}

/// The highest the centre of mass may stand above the ground under it (m), at the trunk's present
/// place and orientation, for every support to stay within `ext` of its leg's length: a leg is
/// strong only while bent, and a leg pulled straight carries nothing across itself, so a body
/// asked to stand higher than its feet allow would lose them. Supports that are out of reach
/// sideways (no height helps them) do not limit it. `None` without supports.
pub fn reach_height(st: &TrunkState, ground: f32, supports: &[Support], ext: f32) -> Option<f32> {
    let mut best: Option<f32> = None;
    for s in supports {
        let ankle = s.foot + s.ankle_off;
        let hip = s.hip_world(st);
        let d = hip - ankle;
        let horiz = Vec3::new(d.x, 0.0, d.z).length();
        let reach = ext * s.length;
        if horiz >= reach {
            continue;
        }
        let dy = (reach * reach - horiz * horiz).sqrt() - d.y;
        let h = st.pos.y - ground + dy;
        best = Some(best.map_or(h, |b: f32| b.min(h)));
    }
    best
}

/// How the allocation weighs the parts of the wrench it cannot deliver together: a force error
/// along each world axis against a torque error over `lever` (m).
#[derive(Clone, Copy, Debug)]
pub struct Weights {
    pub force: Vec3,
    pub lever: f32,
}

impl Weights {
    /// Every force axis alike, torque weighed through `lever`.
    pub fn even(lever: f32) -> Weights {
        Weights { force: Vec3::ONE, lever }
    }
}

/// One allocation: the per-foot forces, the wrench they make, the wrench that was wanted, and how
/// close each foot is to each of its limits.
#[derive(Clone, Debug, Default)]
pub struct Allocation {
    pub forces: Vec<Vec3>,
    pub force: Vec3,
    pub torque: Vec3,
    pub want_force: Vec3,
    pub want_torque: Vec3,
    pub limits: Vec<Limits>,
}

impl Allocation {
    /// What was wanted and not delivered: force (N) and torque (N m).
    pub fn deficit(&self) -> (Vec3, Vec3) {
        (self.want_force - self.force, self.want_torque - self.torque)
    }

    /// Whether the wanted wrench was delivered, within `force_tol` (N) and `torque_tol` (N m).
    pub fn delivered(&self, force_tol: f32, torque_tol: f32) -> bool {
        let (f, t) = self.deficit();
        f.length() <= force_tol && t.length() <= torque_tol
    }

    /// The constraints that hold the allocation short, by foot (`names` in support order): for
    /// example `hind.left: knee torque`. Empty when every foot has strength to spare.
    pub fn binding(&self, names: &[String]) -> Vec<String> {
        self.limits
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.binding().map(|b| format!("{}: {b}", names.get(i).cloned().unwrap_or_else(|| format!("support {i}")))))
            .collect()
    }
}

/// Share the wrench among the supports: per-foot forces whose sum and moment about the centre of
/// mass come as close to `(force, torque)` as the contacts allow, each force inside its foot's
/// admissible set (push only, friction cone, every joint's torque, the leg's reach).
///
/// It minimises `|W (F - force)|² + |T - torque|² / lever² + λ Σ|f|²` over the product of the feet's
/// admissible sets by accelerated projected gradient (FISTA). The sets are separate per foot, so
/// projecting onto their product is projecting each foot onto its own set, which
/// [`Support::admissible`] does exactly; the iteration therefore converges to the constrained
/// optimum, not to a heuristic share. The small `λ` picks the least total force among equally good
/// allocations, which shares a load evenly among feet that can each carry it.
pub fn allocate(st: &TrunkState, supports: &[Support], force: Vec3, torque: Vec3, w: &Weights) -> Allocation {
    let n = supports.len();
    let mut out = Allocation { want_force: force, want_torque: torque, ..Default::default() };
    if n == 0 {
        return out;
    }
    let wt = 1.0 / (w.lever * w.lever).max(1e-6);
    let wf = w.force;
    let reg = 1e-4;
    let r: Vec<Vec3> = supports.iter().map(|s| s.foot - st.pos).collect();
    // A step of 1 / L, with L a bound on the cost's curvature.
    let lip = 2.0 * (n as f32 * wf.max_element() + wt * r.iter().map(|v| v.length_squared()).sum::<f32>() + reg);
    let step = 1.0 / lip;
    let mut x: Vec<Vec3> = supports.iter().map(|s| s.admissible(st, force / n as f32)).collect();
    let mut y = x.clone();
    let mut t = 1.0f32;
    for _ in 0..200 {
        let fy = y.iter().fold(Vec3::ZERO, |a, b| a + *b);
        let ty = r.iter().zip(&y).fold(Vec3::ZERO, |a, (ri, fi)| a + ri.cross(*fi));
        let ef = (fy - force) * wf;
        let et = (ty - torque) * wt;
        let tn = 0.5 * (1.0 + (1.0 + 4.0 * t * t).sqrt());
        for i in 0..n {
            let g = (ef + et.cross(r[i]) + y[i] * reg) * 2.0;
            let xn = supports[i].admissible(st, y[i] - g * step);
            let xn = if xn.is_finite() { xn } else { Vec3::ZERO };
            y[i] = xn + (xn - x[i]) * ((t - 1.0) / tn);
            x[i] = xn;
        }
        t = tn;
    }
    out.force = x.iter().fold(Vec3::ZERO, |a, b| a + *b);
    out.torque = r.iter().zip(&x).fold(Vec3::ZERO, |a, (ri, fi)| a + ri.cross(*fi));
    out.limits = supports.iter().zip(&x).map(|(s, f)| s.limits(st, *f)).collect();
    out.forces = x;
    out
}

/// The largest share `s` in `[0, 1]` of the wrench `(force, torque)` that the supports deliver in
/// full (within 2 % of the body's weight and of `weight * lever` in torque), on top of
/// `base` (usually gravity's balance), with the allocation that delivers it. This is what the
/// contacts can do, asked before the body commits to it: a jump's push, a stop, a turn.
pub fn capacity(st: &TrunkState, supports: &[Support], base: (Vec3, Vec3), extra: (Vec3, Vec3), weight: f32, w: &Weights) -> (f32, Allocation) {
    let ftol = 0.02 * weight;
    let ttol = 0.02 * weight * w.lever;
    let at = |s: f32| allocate(st, supports, base.0 + extra.0 * s, base.1 + extra.1 * s, w);
    let full = at(1.0);
    if full.delivered(ftol, ttol) {
        return (1.0, full);
    }
    let zero = at(0.0);
    if !zero.delivered(ftol, ttol) {
        return (0.0, zero);
    }
    let (mut lo, mut hi, mut best) = (0.0f32, 1.0f32, zero);
    for _ in 0..12 {
        let mid = 0.5 * (lo + hi);
        let a = at(mid);
        if a.delivered(ftol, ttol) {
            lo = mid;
            best = a;
        } else {
            hi = mid;
        }
    }
    (lo, best)
}
