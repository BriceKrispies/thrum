//! Secondary motion for animated creatures: the soft parts of the body (ears, tail, and any
//! cheek, jowl or flew bones) are damped rotational springs about their parent joints, driven by
//! how the animated body moves. The kinematic motor stays authoritative: its pose is each
//! spring's rest target, and nothing here touches the root, the legs or the feet.
//!
//! # Model
//!
//! Each soft bone `b` has a deflection `theta` (a rotation vector in the parent bone's frame)
//! and a relative angular velocity `omega` (same frame). The bone's local rotation is
//! `Exp(theta) * q_k`, `q_k` being the rotation the motor posed. The bone is a rigid body of mass
//! `m`, centre of mass `c` (bone frame) and scalar inertia `I = I_perp + m |c|^2` about its joint,
//! taken from the creature's physical body description (see [`mass_properties`]).
//!
//! Per tick, the parent's motion is estimated from the last three animated frames: the joint's
//! world acceleration `a = (p0 - 2 p1 + p2) / dt^2`, and the parent's angular velocity `w` and
//! acceleration `alpha` from the rotation differences. With `r = R_b c` the world COM offset,
//! `R_b = R_p Exp(theta) q_k`, and `g_eff = g - a`:
//!
//! ```text
//! tau   = r x m g_eff  -  m r x (w x (w x r))  -  r_k x m g
//! theta'' = R_p^-1 (tau / I - alpha) - w0^2 theta - 2 zeta w0 theta'
//! ```
//!
//! * `r x m g_eff` is gravity plus the inertial pseudo-force of the accelerating parent.
//! * `-m r x (w x (w x r))` is the centrifugal torque of the parent's spin.
//! * `-I alpha` (the `- alpha` above) is the inertial torque of the parent's angular acceleration.
//! * `- r_k x m g` removes the gravity torque of the *authored* pose (`r_k = R_p q_k c`), because
//!   the motor's pose already includes whatever droop the creature is meant to have at rest.
//!   At rest and unaccelerated the equilibrium is therefore exactly the animated pose; gravity
//!   only acts on the *change* of the bone's attitude and on `a`, so a creature in free fall
//!   (`a = g`) lifts its ears and tail off their drooped pose.
//! * `w0 = 2 pi f`, `zeta` per kind of soft part (`MotorDef.secondary`). The stiffness is
//!   `k = max(I w0^2, 1.5 m g |c|)`, so a very short bone cannot be toppled by gravity's own
//!   negative stiffness.
//!
//! Integration is semi-implicit Euler with implicit damping, four substeps per 60 Hz tick, the
//! pseudo-torque held over the tick. Bones are solved in index order, so parents precede
//! children and a child feels its parent's actual (deflected) swing. The deflection is limited
//! to 1 rad. If the tip would go below the terrain the bone is rotated up to the surface and
//! the spin that drove it into the ground is removed.
//!
//! All state is plain `f32` data in `Vec`s in bone order: it hashes, snapshots and replays
//! exactly.
use serde::{Deserialize, Serialize};
use thrum_core::def::SecondaryDef;
use thrum_core::hash::StateHasher;
use thrum_core::math::Xf;
use thrum_core::skeleton::{BoneRole, ChainKind, Pose, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_physics::PhysicalBodyDesc;

const DT: f32 = 1.0 / 60.0;
const SUBSTEPS: usize = 4;
const GRAVITY: f32 = 9.81;
/// Largest deflection of a soft bone from its animated pose (rad).
const MAX_DEFLECTION: f32 = 1.0;
/// Limits on the estimated parent motion, so a teleport or a hard landing cannot blow up the spring.
const MAX_ACCEL: f32 = 80.0;
const MAX_SPIN: f32 = 30.0;
const MAX_SPIN_ACCEL: f32 = 400.0;
/// Capsule radius as a fraction of bone length, for bones the body description cannot apportion.
const CAPSULE_RADIUS: f32 = 0.15;
const CAPSULE_DENSITY: f32 = 1000.0;
/// A tip rests this far above the terrain (m).
const GROUND_CLEARANCE: f32 = 0.004;

/// Which kind of soft part a bone is, and so which natural frequency and damping it gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SoftKind {
    Ear,
    Tail,
    Cheek,
}

/// The static description of one soft bone, derived from the skeleton, the body description and
/// the tuning. Compared on every sync so unchanged bones keep their state.
#[derive(Clone, Debug, PartialEq)]
pub struct SoftBone {
    pub bone: usize,
    pub parent: usize,
    pub kind: SoftKind,
    /// Mass (kg), centre of mass in the bone frame, bone length (m).
    pub mass: f32,
    pub com: Vec3,
    pub length: f32,
    /// Scalar inertia about the joint.
    pub inertia: f32,
    /// Natural angular frequency (rad/s) after the gravity stiffness floor, and damping ratio.
    pub omega0: f32,
    pub zeta: f32,
}

/// Dynamic state of one soft bone. Serialised in snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SoftState {
    /// Deflection from the animated pose, rotation vector in the parent frame (rad).
    pub theta: Vec3,
    /// Angular velocity relative to the parent, in the parent frame (rad/s).
    pub omega: Vec3,
    /// The joint's world position over the last two ticks.
    pub p1: Vec3,
    pub p2: Vec3,
    /// The parent's world rotation over the last two ticks.
    pub q1: Quat,
    pub q2: Quat,
    /// How many ticks of history exist (0 to 2).
    pub n: u8,
}

/// The saved state of a creature's secondary layer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SecondarySnapshot {
    pub bones: Vec<SoftState>,
}

/// A creature's soft bones and their state.
#[derive(Clone, Debug, Default)]
pub struct Secondary {
    soft: Vec<SoftBone>,
    state: Vec<SoftState>,
}

fn rotvec(q: Quat) -> Vec3 {
    let q = if q.w < 0.0 { -q } else { q };
    let v = Vec3::new(q.x, q.y, q.z);
    let s = v.length();
    if s < 1e-7 {
        return v * 2.0;
    }
    v / s * (2.0 * s.atan2(q.w))
}

fn from_rotvec(v: Vec3) -> Quat {
    let a = v.length();
    if a < 1e-7 {
        Quat::from_xyzw(v.x * 0.5, v.y * 0.5, v.z * 0.5, 1.0).normalize()
    } else {
        Quat::from_axis_angle(v / a, a)
    }
}

/// Angular velocity (world frame) that turns `b` into `a` in one `DT`.
fn spin(a: Quat, b: Quat) -> Vec3 {
    rotvec((a * b.inverse()).normalize()) / DT
}

fn clamp_len(v: Vec3, max: f32) -> Vec3 {
    let l = v.length();
    if l > max {
        v * (max / l)
    } else {
        v
    }
}

fn is_cheek_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("cheek") || n.contains("jowl") || n.contains("flew")
}

/// Mass, centre of mass (bone frame) and inertia perpendicular to the bone about its centre of
/// mass for `bone`, from the body description when the bone owns a segment (or shares one with
/// other soft bones: the mass is then apportioned by bone length), else a capsule estimate.
fn mass_properties(skel: &Skeleton, desc: Option<&PhysicalBodyDesc>, soft_bones: &[usize], bone: usize) -> (f32, Vec3, f32) {
    let len = skel.bones[bone].length.max(1e-3);
    let capsule = || {
        let r = CAPSULE_RADIUS * len;
        let m = CAPSULE_DENSITY * std::f32::consts::PI * r * r * len;
        (m, Vec3::new(0.0, 0.5 * len, 0.0), m * len * len / 12.0)
    };
    let Some(desc) = desc.filter(|d| d.bone_segment.len() == skel.bones.len()) else {
        return capsule();
    };
    let seg = &desc.segments[desc.bone_segment[bone]];
    if seg.bone == bone && seg.bones.len() == 1 && seg.mass > 0.0 {
        let perp = 0.5 * (seg.inertia[0][0] + seg.inertia[2][2]);
        return (seg.mass, seg.com, perp.max(0.0));
    }
    if soft_bones.contains(&seg.bone) && seg.mass > 0.0 {
        let total: f32 = seg.bones.iter().filter(|b| soft_bones.contains(b)).map(|b| skel.bones[*b].length.max(1e-3)).sum();
        let m = seg.mass * len / total.max(1e-3);
        return (m, Vec3::new(0.0, 0.5 * len, 0.0), m * len * len / 12.0);
    }
    capsule()
}

impl Secondary {
    /// The soft bones of `skel` with tuning `def` and masses from `desc`. Keeps the dynamic state
    /// of an existing layer when the static description is unchanged, else starts at rest.
    pub fn sync(&mut self, skel: &Skeleton, desc: Option<&PhysicalBodyDesc>, def: &SecondaryDef) {
        let mut kinds: Vec<(usize, SoftKind)> = Vec::new();
        for c in &skel.chains {
            let kind = match c.kind {
                ChainKind::Ear => SoftKind::Ear,
                ChainKind::Tail => SoftKind::Tail,
                _ => continue,
            };
            kinds.extend(c.bones.iter().map(|b| (*b as usize, kind)));
        }
        for (i, b) in skel.bones.iter().enumerate() {
            if b.role == BoneRole::Other && is_cheek_name(&b.name) && !kinds.iter().any(|(k, _)| *k == i) {
                kinds.push((i, SoftKind::Cheek));
            }
        }
        kinds.sort_by_key(|(b, _)| *b);
        kinds.dedup_by_key(|(b, _)| *b);
        let bones: Vec<usize> = kinds.iter().map(|(b, _)| *b).collect();
        let soft: Vec<SoftBone> = kinds
            .iter()
            .filter_map(|&(bone, kind)| {
                let parent = skel.bones[bone].parent? as usize;
                let (mass, com, perp) = mass_properties(skel, desc, &bones, bone);
                let inertia = (perp + mass * com.length_squared()).max(1e-9);
                let (hz, zeta) = match kind {
                    SoftKind::Ear => (def.ear_hz, def.ear_zeta),
                    SoftKind::Tail => (def.tail_hz, def.tail_zeta),
                    SoftKind::Cheek => (def.cheek_hz, def.cheek_zeta),
                };
                let k = (inertia * (std::f32::consts::TAU * hz).powi(2)).max(1.5 * mass * GRAVITY * com.length());
                Some(SoftBone { bone, parent, kind, mass, com, length: skel.bones[bone].length.max(1e-3), inertia, omega0: (k / inertia).sqrt(), zeta })
            })
            .collect();
        if soft != self.soft {
            self.state = vec![SoftState { q1: Quat::IDENTITY, q2: Quat::IDENTITY, ..Default::default() }; soft.len()];
            self.soft = soft;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.soft.is_empty()
    }

    pub fn soft_bones(&self) -> &[SoftBone] {
        &self.soft
    }

    pub fn states(&self) -> &[SoftState] {
        &self.state
    }

    #[allow(clippy::should_implement_trait)]
    pub fn hash(&self, h: &mut StateHasher) {
        for s in &self.state {
            h.vec3(s.theta).vec3(s.omega).vec3(s.p1).vec3(s.p2).quat(s.q1).quat(s.q2).u32(s.n as u32);
        }
    }

    pub fn snapshot(&self) -> Option<SecondarySnapshot> {
        (!self.state.is_empty()).then(|| SecondarySnapshot { bones: self.state.clone() })
    }

    /// Restore saved state; returns false (and starts at rest) when it does not fit the bones.
    pub fn restore(&mut self, snap: Option<&SecondarySnapshot>) -> bool {
        match snap {
            Some(s) if s.bones.len() == self.state.len() => {
                self.state = s.bones.clone();
                true
            }
            Some(_) => false,
            None => self.state.is_empty(),
        }
    }

    /// Add secondary motion to the animated `pose` (local transforms, model space) of a creature
    /// whose root is `root`. Only the soft bones' rotations change.
    pub fn apply(&mut self, skel: &Skeleton, root: &Xf, pose: &mut Pose, terrain: &Terrain) {
        if self.soft.is_empty() || pose.local.len() != skel.bones.len() {
            return;
        }
        let mut world: Vec<Xf> = Vec::with_capacity(skel.bones.len());
        let mut next = 0;
        for i in 0..skel.bones.len() {
            let parent = skel.bones[i].parent.map(|p| world[p as usize]).unwrap_or(*root);
            if next < self.soft.len() && self.soft[next].bone == i {
                let q = solve(&self.soft[next], &mut self.state[next], &parent, &pose.local[i], terrain);
                pose.local[i].r = q;
                next += 1;
            }
            world.push(parent.mul(&pose.local[i]));
        }
    }
}

/// Advance one soft bone by one tick and return its new local rotation.
fn solve(s: &SoftBone, st: &mut SoftState, parent: &Xf, local: &Xf, terrain: &Terrain) -> Quat {
    let qk = local.r;
    let origin = parent.point(local.t);
    // Motion of the joint and of the parent, from the last animated frames.
    let accel = if st.n >= 2 { clamp_len((origin - 2.0 * st.p1 + st.p2) / (DT * DT), MAX_ACCEL) } else { Vec3::ZERO };
    let (w, alpha) = match st.n {
        0 => (Vec3::ZERO, Vec3::ZERO),
        1 => (clamp_len(spin(parent.r, st.q1), MAX_SPIN), Vec3::ZERO),
        _ => {
            let w0 = clamp_len(spin(parent.r, st.q1), MAX_SPIN);
            let w1 = clamp_len(spin(st.q1, st.q2), MAX_SPIN);
            (w0, clamp_len((w0 - w1) / DT, MAX_SPIN_ACCEL))
        }
    };
    let g_eff = Vec3::new(0.0, -GRAVITY, 0.0) - accel;
    // Gravity torque of the authored pose, which the motor's pose already shows.
    let r_kin = parent.r * qk * s.com;
    let tau_kin = r_kin.cross(Vec3::new(0.0, -GRAVITY, 0.0)) * s.mass;
    let h = DT / SUBSTEPS as f32;
    let w0sq = s.omega0 * s.omega0;
    let damp = 1.0 + 2.0 * s.zeta * s.omega0 * h;
    let inv_parent = parent.r.inverse();
    for _ in 0..SUBSTEPS {
        let r = parent.r * from_rotvec(st.theta) * qk * s.com;
        let centrifugal = r.cross(w.cross(w.cross(r)));
        let tau = r.cross(g_eff) * s.mass - centrifugal * s.mass - tau_kin;
        let acc = inv_parent * (tau / s.inertia - alpha);
        st.omega = (st.omega + (acc - w0sq * st.theta) * h) / damp;
        st.theta += st.omega * h;
        let mag = st.theta.length();
        if mag > MAX_DEFLECTION {
            let dir = st.theta / mag;
            st.theta = dir * MAX_DEFLECTION;
            let radial = st.omega.dot(dir);
            if radial > 0.0 {
                st.omega -= dir * radial;
            }
        }
    }
    // Ground: a tip below the terrain is rotated up to the surface, losing the spin into it.
    let r_world = parent.r * from_rotvec(st.theta) * qk;
    let d = r_world * Vec3::new(0.0, s.length, 0.0);
    let tip = origin + d;
    let surface = terrain.height(tip.x, tip.z) + GROUND_CLEARANCE;
    if tip.y < surface {
        let dy = (surface - origin.y).clamp(-s.length, s.length);
        let horiz = (s.length * s.length - dy * dy).max(0.0).sqrt();
        let flat = Vec3::new(d.x, 0.0, d.z);
        let dir = if flat.length_squared() > 1e-10 { flat.normalize() } else { Vec3::X };
        let target = dir * horiz + Vec3::new(0.0, dy, 0.0);
        let lift = thrum_core::math::rot_between(d / s.length, target / s.length);
        let new_local = (inv_parent * lift * parent.r * from_rotvec(st.theta)).normalize();
        st.theta = rotvec(new_local);
        let mag = st.theta.length();
        if mag > MAX_DEFLECTION {
            st.theta *= MAX_DEFLECTION / mag;
        }
        let d_new = parent.r * from_rotvec(st.theta) * qk * Vec3::new(0.0, s.length, 0.0);
        let axis = d_new.cross(Vec3::Y);
        let a2 = axis.length_squared();
        if a2 > 1e-8 {
            let w_world = parent.r * st.omega;
            let into = w_world.dot(axis);
            if into < 0.0 {
                st.omega = inv_parent * (w_world - axis * (into / a2));
            }
        }
    }
    // History for the next tick.
    st.p2 = st.p1;
    st.p1 = origin;
    st.q2 = st.q1;
    st.q1 = parent.r;
    st.n = (st.n + 1).min(2);
    (from_rotvec(st.theta) * qk).normalize()
}
