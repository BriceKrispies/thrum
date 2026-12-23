//! The dynamic trunk (WG-4834): the creature's body as one rigid body in a rapier world, moved
//! only by gravity and by the forces its feet can physically exert on the ground.
//!
//! This is the hybrid layer between the kinematic motor and the full multibody of
//! [`crate::PhysicalBody`]. The legs stay kinematic and massless (their mass is lumped into the
//! trunk), but the trunk's linear and angular motion is integrated, not prescribed. A
//! controller may *request* a force at each planted foot. Every request passes through
//! [`Support::admissible`] before it reaches the body, which enforces the contact's physical
//! limits:
//!
//! * unilateral: a foot pushes on the ground and never pulls;
//! * friction: the tangential force is at most `friction` times the normal force;
//! * reach: a leg extended past its length carries nothing, and its strength falls to zero
//!   as it straightens;
//! * strength: the force's moment about each of the leg's hip, knee and ankle is at most that
//!   joint's peak muscle torque (from [`crate::MuscleDesc`]). A crouched leg is therefore
//!   weaker than a straight one, and any leg pushes far harder along itself than across.
//!
//! So nothing a controller asks for can guarantee an outcome: a jump goes only as high as the
//! legs' push through their reach delivers, and a landing loses only the momentum the
//! contacts take from it.
use crate::body::{ground_collider, GRAVITY, SUBSTEPS};
use crate::desc::{PhysicalBodyDesc, SkinClass};
use rapier3d::dynamics::{CoefficientCombineRule, MassProperties, RigidBodyBuilder};
use rapier3d::geometry::{ColliderBuilder, SharedShape};
use rapier3d::math::{Matrix, Pose, Rotation, Vector};
use rapier3d::pipeline::PhysicsWorld;
use serde::{Deserialize, Serialize};
use thrum_core::glam::Mat3;
use thrum_core::math::smoothstep;
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};

fn rv(v: Vec3) -> Vector {
    Vector::new(v.x, v.y, v.z)
}
fn tv(v: Vector) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

/// The trunk's mass properties, in model space at rest.
#[derive(Clone, Debug, PartialEq)]
pub struct TrunkMass {
    /// Total mass (kg).
    pub mass: f32,
    /// Centre of mass in model space at rest.
    pub com: Vec3,
    /// Inertia tensor about the centre of mass, in model axes (kg m²).
    pub inertia: Mat3,
    /// The trunk's collider: points in model space at rest whose convex hull is the body
    /// without its legs. It meets the ground like any rapier body.
    pub hull: Vec<Vec3>,
    /// Where the numbers came from: `body` (the physical body description) or `estimate`.
    pub source: &'static str,
}

impl TrunkMass {
    /// The whole body's mass, centre of mass and composite inertia about it, from every segment
    /// of the physical description in its rest pose (parallel-axis theorem). The collider is the
    /// hull of every segment that carries none of `exclude` (the kinematic legs, and appendages too
    /// soft to bear weight).
    pub fn from_desc(desc: &PhysicalBodyDesc, exclude: &[usize]) -> Self {
        let mass: f32 = desc.segments.iter().map(|s| s.mass).sum();
        let com = desc.segments.iter().map(|s| s.rest.point(s.com) * s.mass).fold(Vec3::ZERO, |a, b| a + b) / mass.max(1e-9);
        let mut inertia = Mat3::ZERO;
        for s in &desc.segments {
            let i = s.inertia;
            let local = Mat3::from_cols(Vec3::new(i[0][0], i[1][0], i[2][0]), Vec3::new(i[0][1], i[1][1], i[2][1]), Vec3::new(i[0][2], i[1][2], i[2][2]));
            let r = Mat3::from_quat(s.rest.r);
            let d = s.rest.point(s.com) - com;
            inertia += r * local * r.transpose() + (Mat3::IDENTITY * d.length_squared() - outer(d, d)) * s.mass;
        }
        let hull =
            desc.segments.iter().filter(|s| !s.bones.iter().any(|b| exclude.contains(b))).flat_map(|s| s.hull.iter().map(|p| s.rest.point(*p))).collect();
        TrunkMass { mass, com, inertia, hull, source: "body" }
    }

    /// Solid capsules of flesh (1000 kg/m³), each `(a, b, radius, collides)` in model space: for
    /// a creature with no physical description, from its skeleton's collision proxies. Capsules
    /// marked `collides` make up the collider.
    pub fn from_capsules(caps: &[(Vec3, Vec3, f32, bool)]) -> Self {
        let pi = std::f32::consts::PI;
        let parts: Vec<(f32, Vec3, Vec3, f32)> = caps
            .iter()
            .map(|&(a, b, r, _)| {
                let len = (b - a).length();
                (1000.0 * (pi * r * r * len + 4.0 / 3.0 * pi * r * r * r), (a + b) * 0.5, b - a, r)
            })
            .collect();
        let mass: f32 = parts.iter().map(|p| p.0).sum::<f32>().max(1e-6);
        let com = parts.iter().map(|p| p.1 * p.0).fold(Vec3::ZERO, |x, y| x + y) / mass;
        let mut inertia = Mat3::ZERO;
        for &(m, c, axis, r) in &parts {
            // A solid cylinder about its centre: m r^2 / 2 along the axis, m (3 r^2 + l^2) / 12 across.
            let l = axis.length();
            let u = if l > 1e-6 { axis / l } else { Vec3::Y };
            let along = 0.5 * m * r * r;
            let across = m * (3.0 * r * r + l * l) / 12.0;
            let local = Mat3::IDENTITY * across + outer(u, u) * (along - across);
            let d = c - com;
            inertia += local + (Mat3::IDENTITY * d.length_squared() - outer(d, d)) * m;
        }
        let mut hull = Vec::new();
        for &(a, b, r, collides) in caps {
            if !collides {
                continue;
            }
            for p in [a, b] {
                for d in [Vec3::X, Vec3::Y, Vec3::Z, -Vec3::X, -Vec3::Y, -Vec3::Z] {
                    hull.push(p + d * r);
                }
            }
        }
        TrunkMass { mass, com, inertia, hull, source: "estimate" }
    }

    /// A solid ellipsoid of flesh (1000 kg/m³) with these half extents, centred at `com`.
    pub fn estimate(com: Vec3, half: Vec3) -> Self {
        let h = half.max(Vec3::splat(1e-3));
        let mass = 1000.0 * 4.0 / 3.0 * std::f32::consts::PI * h.x * h.y * h.z;
        let k = mass / 5.0;
        let inertia = Mat3::from_diagonal(Vec3::new(k * (h.y * h.y + h.z * h.z), k * (h.x * h.x + h.z * h.z), k * (h.x * h.x + h.y * h.y)));
        let mut hull = Vec::new();
        for a in [-1.0f32, 1.0] {
            hull.push(com + Vec3::new(a * h.x, 0.0, 0.0));
            hull.push(com + Vec3::new(0.0, a * h.y, 0.0));
            hull.push(com + Vec3::new(0.0, 0.0, a * h.z));
            for b in [-1.0f32, 1.0] {
                for c in [-1.0f32, 1.0] {
                    hull.push(com + Vec3::new(a * h.x, b * h.y, c * h.z) * 0.577);
                }
            }
        }
        TrunkMass { mass, com, inertia, hull, source: "estimate" }
    }

    /// The inertia tensor in world axes for orientation `rot`.
    pub fn world_inertia(&self, rot: Quat) -> Mat3 {
        let r = Mat3::from_quat(rot);
        r * self.inertia * r.transpose()
    }

    /// Weight (N).
    pub fn weight(&self) -> f32 {
        self.mass * -GRAVITY
    }
}

/// Peak muscle torque (N m) of the joint that moves `bone`: the joint whose child segment's
/// primary bone it is. `None` when the description has no such joint (the bone merged into
/// its parent segment).
pub fn joint_tau(desc: &PhysicalBodyDesc, bone: usize) -> Option<f32> {
    let seg = *desc.bone_segment.get(bone)?;
    desc.joints.iter().find(|j| j.child == seg && desc.segments[seg].bone == bone).map(|j| j.muscle.tau_max)
}

fn outer(a: Vec3, b: Vec3) -> Mat3 {
    Mat3::from_cols(a * b.x, a * b.y, a * b.z)
}

/// The trunk's dynamic state: the pose of its centre of mass and its velocities, in world space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrunkState {
    /// Centre of mass (world).
    pub pos: Vec3,
    /// Orientation of the model frame (world).
    pub rot: Quat,
    pub linvel: Vec3,
    /// Angular velocity (world, rad/s).
    pub angvel: Vec3,
}

impl TrunkState {
    /// Kinetic energy, translational and rotational (J).
    pub fn kinetic(&self, m: &TrunkMass) -> (f32, f32) {
        (0.5 * m.mass * self.linvel.length_squared(), 0.5 * self.angvel.dot(m.world_inertia(self.rot) * self.angvel))
    }

    /// Velocity of a world point fixed to the trunk.
    pub fn point_velocity(&self, p: Vec3) -> Vec3 {
        self.linvel + self.angvel.cross(p - self.pos)
    }

    /// Angular momentum about the centre of mass (world, kg m²/s).
    pub fn angular_momentum(&self, m: &TrunkMass) -> Vec3 {
        m.world_inertia(self.rot) * self.angvel
    }
}

/// One foot on the ground, able to push on the trunk.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Support {
    /// Sole contact point (world). The force acts here.
    pub foot: Vec3,
    /// Ankle minus sole (world): reach is measured from the hip to the ankle.
    pub ankle_off: Vec3,
    /// Hip joint relative to the centre of mass, in the trunk's model axes.
    pub hip: Vec3,
    /// Hip-to-ankle length at full extension (m).
    pub length: f32,
    /// The direction the knee bends towards (world), and the thigh's and shank's lengths: the
    /// knee follows from the hip and the ankle as in a two-bone chain, at every substep.
    pub pole: Vec3,
    pub upper: f32,
    pub lower: f32,
    /// Peak muscle torques of the hip, knee and ankle (N m).
    pub tau: [f32; 3],
    /// Force of the leg folded against its joint limits (N), reached a tenth of a leg length
    /// past [`FOLDED_AT`].
    pub fold_force: f32,
    /// Coefficient of friction between sole and ground.
    pub friction: f32,
    /// Ground normal at the foot (unit).
    pub normal: Vec3,
}

/// The leg loses strength from this fraction of its length to zero at full extension.
pub const STRAIGHT_FROM: f32 = 0.93;
/// Below this fraction of its length a leg is folded against its joint limits and resists
/// further compression passively.
pub const FOLDED_AT: f32 = 0.38;

impl Support {
    /// Hip joint (world) for a trunk state.
    pub fn hip_world(&self, st: &TrunkState) -> Vec3 {
        st.pos + st.rot * self.hip
    }

    /// Hip-to-ankle distance as a fraction of the leg's length.
    pub fn extension(&self, st: &TrunkState) -> f32 {
        (self.hip_world(st) - (self.foot + self.ankle_off)).length() / self.length.max(1e-6)
    }

    /// The knee (world) for a trunk state: the two-bone solution between hip and ankle, bent
    /// towards `pole`.
    pub fn knee(&self, st: &TrunkState) -> Vec3 {
        let h = self.hip_world(st);
        let a = self.foot + self.ankle_off;
        let d = (a - h).length().clamp(1e-5, self.upper + self.lower);
        let u = (a - h).normalize_or(-Vec3::Y);
        let along = (self.upper * self.upper - self.lower * self.lower + d * d) / (2.0 * d);
        let off = (self.upper * self.upper - along * along).max(0.0).sqrt();
        let perp = (self.pole - u * self.pole.dot(u)).normalize_or(Vec3::Z);
        h + u * along + perp * off
    }

    /// Unit axis from the foot up the leg to the hip.
    pub fn axis(&self, st: &TrunkState) -> Vec3 {
        (self.hip_world(st) - self.foot).normalize_or(self.normal)
    }

    /// How much of the leg's strength is available at its extension: all of it while bent,
    /// falling to none as it straightens, none once the hip is out of reach.
    pub fn reach_share(&self, st: &TrunkState) -> f32 {
        let e = self.extension(st);
        if e >= 1.0 {
            0.0
        } else {
            1.0 - smoothstep(STRAIGHT_FROM, 1.0, e)
        }
    }

    /// The passive force of a leg folded against its joint limits: it rises from zero at
    /// [`FOLDED_AT`] to `fold_force` a tenth of a leg length further, along the leg.
    pub fn passive(&self, st: &TrunkState) -> Vec3 {
        let e = self.extension(st);
        let k = ((FOLDED_AT - e) / 0.1).clamp(0.0, 1.0);
        self.axis(st) * (self.fold_force * k)
    }

    /// The hip, knee and ankle (world) with each joint's peak torque (N m).
    pub fn joints(&self, st: &TrunkState) -> [(Vec3, f32); 3] {
        [(self.hip_world(st), self.tau[0]), (self.knee(st), self.tau[1]), (self.foot + self.ankle_off, self.tau[2])]
    }

    /// The force the contact can actually transmit nearest to `f`: its moment about each joint
    /// within that joint's peak torque (scaled by [`Support::reach_share`]), inside the friction
    /// cone about the ground normal, pushing only. Each joint's limit bounds the force's
    /// component across the line from the joint to the foot, so the allowed set is an
    /// intersection of convex sets; Dykstra's algorithm converges to the nearest point of that
    /// intersection (not merely some point in it), so a controller that projects onto it solves
    /// its allocation exactly. Friction and the push-only rule are applied last, so they hold
    /// exactly. The passive fold-limit force adds to the muscles' share.
    pub fn admissible(&self, st: &TrunkState, f: Vec3) -> Vec3 {
        let share = self.reach_share(st);
        let passive = self.passive(st);
        if share <= 0.0 && passive == Vec3::ZERO {
            return Vec3::ZERO;
        }
        let joints = self.joints(st);
        let mut g = f - passive;
        let mut inc = [Vec3::ZERO; 4];
        for _ in 0..12 {
            for (k, (p, tau)) in joints.iter().enumerate() {
                let y = g + inc[k];
                let z = limit_moment(y, self.foot - *p, tau * share);
                inc[k] = y - z;
                g = z;
            }
            let y = g + inc[3];
            let z = project_cone(y + passive, self.normal, self.friction) - passive;
            inc[3] = y - z;
            g = z;
        }
        // Exactly inside: the friction cone is unchanged by scaling and every joint's moment
        // scales with the force, so shrinking towards zero meets each torque limit exactly.
        let mut k = 1.0f32;
        for (p, tau) in joints {
            let m = (self.foot - p).cross(g).length();
            if m > tau * share {
                k = k.min(tau * share / m);
            }
        }
        project_cone(g * k + passive, self.normal, self.friction)
    }

    /// How close the force `f` is to each of the contact's limits: 1 means at the limit.
    pub fn limits(&self, st: &TrunkState, f: Vec3) -> Limits {
        let share = self.reach_share(st);
        let g = f - self.passive(st);
        let mut joint = [0.0f32; 3];
        for (k, (p, tau)) in self.joints(st).iter().enumerate() {
            let m = (self.foot - *p).cross(g).length();
            let cap = tau * share;
            joint[k] = if cap > 1e-6 {
                m / cap
            } else if m > 1e-3 {
                f32::INFINITY
            } else {
                0.0
            };
        }
        let n = f.dot(self.normal);
        let t = (f - self.normal * n).length();
        Limits {
            reach: share,
            extension: self.extension(st),
            joint,
            friction: if n > 1e-6 {
                t / (self.friction * n)
            } else if t > 1e-3 {
                f32::INFINITY
            } else {
                0.0
            },
            normal: n,
        }
    }

    /// The strongest push the leg can make straight along itself now (N).
    pub fn axial_capacity(&self, st: &TrunkState) -> f32 {
        self.admissible(st, self.axis(st) * 1.0e6).length()
    }
}

/// How close one contact force is to the contact's limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Limits {
    /// Share of the leg's strength its extension leaves (1 bent, 0 straight or out of reach), and
    /// the extension (hip-to-ankle over leg length).
    pub reach: f32,
    pub extension: f32,
    /// Moment about the hip, knee and ankle over that joint's available torque.
    pub joint: [f32; 3],
    /// Tangential force over `friction` times the normal force.
    pub friction: f32,
    /// Normal force (N).
    pub normal: f32,
}

impl Limits {
    /// The constraint the force is held at, if any: `out of reach`, `straight leg`, a joint's
    /// torque, or `friction`.
    pub fn binding(&self) -> Option<&'static str> {
        if self.reach <= 0.0 {
            return Some(if self.extension >= 1.0 { "out of reach" } else { "straight leg" });
        }
        let (k, u) = self.joint.iter().copied().enumerate().fold((0, 0.0f32), |a, (i, v)| if v > a.1 { (i, v) } else { a });
        if self.friction >= 0.98 && self.friction >= u {
            return Some("friction");
        }
        if u >= 0.98 {
            return Some(["hip torque", "knee torque", "ankle torque"][k]);
        }
        None
    }

    /// The largest share of any limit in use (joints and friction).
    pub fn usage(&self) -> f32 {
        self.joint.iter().copied().fold(self.friction, f32::max)
    }
}

/// `f` with its component across `r` limited so that `|r x f| <= tau`.
fn limit_moment(f: Vec3, r: Vec3, tau: f32) -> Vec3 {
    let rl = r.length();
    if rl < 1e-6 {
        return f;
    }
    let d = r / rl;
    let along = d * f.dot(d);
    let across = f - along;
    let max = tau / rl;
    let al = across.length();
    if al <= max {
        f
    } else {
        along + across * (max / al)
    }
}

/// Nearest point to `f` in the cone about unit `axis` with half-angle `atan(mu)`.
fn project_cone(f: Vec3, axis: Vec3, mu: f32) -> Vec3 {
    let along = f.dot(axis);
    let t = f - axis * along;
    let tl = t.length();
    if tl <= mu * along {
        return f;
    }
    if mu * tl <= -along {
        return Vec3::ZERO;
    }
    // Onto the cone's surface: the nearest point on the generator line through `t`'s direction.
    let dir = if tl > 1e-9 { t / tl } else { Vec3::ZERO };
    let s = (along + mu * tl) / (1.0 + mu * mu);
    axis * s + dir * (mu * s)
}

/// What one tick of the trunk did.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TrunkStep {
    /// Mean force each support applied over the tick (N), after the contact limits.
    pub force: Vec<Vec3>,
    /// Impulse each support applied over the tick (N s).
    pub impulse: Vec<Vec3>,
    /// Mean force each support's controller asked for (N), before the limits.
    pub requested: Vec<Vec3>,
    /// Work the supports did on the trunk over the tick (J).
    pub work: f32,
    /// Impulse the ground gave the trunk's own body over the tick (N s): the momentum change not
    /// explained by gravity and the feet. Zero unless the body itself touched the ground.
    pub body_impulse: Vec3,
    /// Per support, the most tangential force asked of it beyond what friction holds (N): a foot
    /// asked for more grip than it has slides, carrying only the friction limit. Zero while it
    /// sticks.
    pub slip: Vec<f32>,
    /// Per support, the largest share of any of its limits (joint torques, friction) its applied
    /// force used at any substep: above 1 is a violation of the contact model.
    pub usage: Vec<f32>,
}

/// Advance the trunk by `dt` in [`SUBSTEPS`] rapier steps on `terrain`. Before every substep
/// `request` is asked for one force per support given the current state; each request is
/// limited by [`Support::admissible`] (plus the passive fold-limit force) and applied at its
/// foot. Gravity acts throughout, and the trunk's collider meets the ground as a rapier contact.
/// Nothing else moves the trunk.
pub fn step(
    mass: &TrunkMass,
    st: &mut TrunkState,
    terrain: &Terrain,
    supports: &[Support],
    dt: f32,
    mut request: impl FnMut(&TrunkState) -> Vec<Vec3>,
) -> TrunkStep {
    let h = dt / SUBSTEPS as f32;
    let mut world = PhysicsWorld { gravity: Vector::new(0.0, GRAVITY, 0.0), ..PhysicsWorld::default() };
    world.integration_parameters.dt = h;
    let p0 = st.linvel * mass.mass;
    let i = mass.inertia;
    let tensor = Matrix::from_cols_array(&[i.x_axis.x, i.x_axis.y, i.x_axis.z, i.y_axis.x, i.y_axis.y, i.y_axis.z, i.z_axis.x, i.z_axis.y, i.z_axis.z]);
    // The body frame is the model frame moved to the centre of mass; its mass properties are
    // the trunk's, so it rotates about its centre of mass.
    let mp = MassProperties::with_inertia_matrix(Vector::new(0.0, 0.0, 0.0), mass.mass, tensor);
    let rb = RigidBodyBuilder::dynamic()
        .pose(Pose::from_parts(rv(st.pos), Rotation::from_xyzw(st.rot.x, st.rot.y, st.rot.z, st.rot.w)))
        .linvel(rv(st.linvel))
        .angvel(rv(st.angvel))
        .can_sleep(false)
        .additional_mass_properties(mp);
    let handle = world.bodies.insert(rb);
    // The body's collider, in the body frame (origin at the centre of mass), and the ground.
    let pts: Vec<Vector> = mass.hull.iter().map(|p| rv(*p - mass.com)).collect();
    if let Some(shape) = SharedShape::convex_hull(&pts) {
        let c = ColliderBuilder::new(shape)
            .density(0.0)
            .friction(SkinClass::Fur.solver_friction())
            .friction_combine_rule(CoefficientCombineRule::Multiply)
            .restitution(0.0);
        world.colliders.insert_with_parent(c, handle, &mut world.bodies);
        world.colliders.insert(ground_collider(terrain, st.pos));
    }
    let n = supports.len();
    let mut out = TrunkStep {
        force: vec![Vec3::ZERO; n],
        impulse: vec![Vec3::ZERO; n],
        requested: vec![Vec3::ZERO; n],
        work: 0.0,
        body_impulse: Vec3::ZERO,
        slip: vec![0.0; n],
        usage: vec![0.0; n],
    };
    for _ in 0..SUBSTEPS {
        let req = request(st);
        let b = &mut world.bodies[handle];
        // Both: a force at a point also adds a torque, which `reset_forces` leaves in place.
        b.reset_forces(false);
        b.reset_torques(false);
        for (k, sp) in supports.iter().enumerate() {
            let want = req.get(k).copied().unwrap_or(Vec3::ZERO);
            let raw = sp.passive(st) + want;
            let f = sp.admissible(st, raw);
            // Asked to grip harder than friction allows while pressing on the ground: it slips.
            let rn = raw.dot(sp.normal);
            if rn > 0.0 && sp.reach_share(st) > 0.0 {
                out.slip[k] = out.slip[k].max((raw - sp.normal * rn).length() - sp.friction * rn);
            }
            // The force at the centre of mass plus its moment about it. (`add_force_at_point`
            // measures the lever from the body's cached centre of mass, which is stale on a
            // freshly inserted body: far from the origin that gave a wildly wrong torque.)
            b.add_force(rv(f), true);
            b.add_torque(rv((sp.foot - st.pos).cross(f)), true);
            if f.length() > 1e-3 {
                out.usage[k] = out.usage[k].max(sp.limits(st, f).usage());
            }
            out.impulse[k] += f * h;
            out.requested[k] += want / SUBSTEPS as f32;
            out.work += f.dot(st.point_velocity(sp.foot)) * h;
        }
        world.step();
        let b = &world.bodies[handle];
        let r = *b.rotation();
        st.pos = tv(b.translation());
        st.rot = Quat::from_xyzw(r.x, r.y, r.z, r.w).normalize();
        st.linvel = tv(b.linvel());
        st.angvel = tv(b.angvel());
    }
    for k in 0..n {
        out.force[k] = out.impulse[k] / dt;
    }
    let feet = out.impulse.iter().fold(Vec3::ZERO, |a, b| a + *b);
    out.body_impulse = st.linvel * mass.mass - p0 - Vec3::new(0.0, GRAVITY * mass.mass * dt, 0.0) - feet;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block() -> TrunkMass {
        TrunkMass::estimate(Vec3::new(0.0, 0.2, 0.0), Vec3::new(0.08, 0.1, 0.2))
    }

    fn leg(foot: Vec3) -> Support {
        // A leg from the centre of mass down to `foot`, its knee bent forward.
        Support {
            foot,
            ankle_off: Vec3::ZERO,
            hip: Vec3::ZERO,
            length: 0.25,
            pole: Vec3::Z,
            upper: 0.125,
            lower: 0.125,
            tau: [20.0, 20.0, 10.0],
            fold_force: 300.0,
            friction: 0.8,
            normal: Vec3::Y,
        }
    }

    #[test]
    fn with_no_support_the_trunk_falls_freely_and_keeps_its_spin() {
        let m = block();
        let spin = Vec3::new(1.5, 0.0, 0.0);
        let mut st = TrunkState { pos: Vec3::new(0.0, 1.0, 0.0), rot: Quat::IDENTITY, linvel: Vec3::new(2.0, 3.0, 0.0), angvel: spin };
        let l0 = st.angular_momentum(&m);
        for _ in 0..30 {
            step(&m, &mut st, &Terrain::Flat, &[], 1.0 / 60.0, |_| vec![]);
        }
        let t = 0.5;
        assert!((st.linvel.y - (3.0 + GRAVITY * t)).abs() < 1e-3, "vertical speed {}", st.linvel.y);
        assert!((st.pos.y - (1.0 + 3.0 * t + 0.5 * GRAVITY * t * t)).abs() < 5e-3, "height {}", st.pos.y);
        assert!((st.pos.x - 2.0 * t).abs() < 1e-3);
        assert!((st.angular_momentum(&m) - l0).length() < 1e-3 * l0.length(), "angular momentum changed in flight");
    }

    #[test]
    fn a_contact_never_pulls_slips_or_exceeds_its_strength() {
        let st = TrunkState { pos: Vec3::new(0.0, 0.2, 0.0), rot: Quat::IDENTITY, linvel: Vec3::ZERO, angvel: Vec3::ZERO };
        let sp = leg(Vec3::ZERO);
        for f in [Vec3::new(0.0, -50.0, 0.0), Vec3::new(300.0, 10.0, 0.0), Vec3::new(0.0, 1000.0, 0.0), Vec3::new(40.0, 60.0, -30.0)] {
            let g = sp.admissible(&st, f);
            let n = g.dot(Vec3::Y);
            assert!(n >= -1e-4, "pulled: {g}");
            assert!((g - Vec3::Y * n).length() <= 0.8 * n + 1e-3, "slipped: {g}");
            for (p, tau) in [(st.pos, 20.0f32), (sp.knee(&st), 20.0)] {
                assert!((sp.foot - p).cross(g).length() <= tau * 1.02, "moment about a joint over its torque: {g}");
            }
        }
    }

    #[test]
    fn a_leg_out_of_reach_carries_nothing() {
        let st = TrunkState { pos: Vec3::new(0.0, 0.26, 0.0), rot: Quat::IDENTITY, linvel: Vec3::ZERO, angvel: Vec3::ZERO };
        assert_eq!(leg(Vec3::ZERO).admissible(&st, Vec3::Y * 100.0), Vec3::ZERO);
    }

    #[test]
    fn momentum_changes_only_by_contact_impulse_and_gravity() {
        let m = block();
        let mut st = TrunkState { pos: Vec3::new(0.0, 0.2, 0.0), rot: Quat::IDENTITY, linvel: Vec3::new(1.0, -0.5, 0.0), angvel: Vec3::ZERO };
        let supports = [leg(Vec3::new(0.0, 0.0, 0.05)), leg(Vec3::new(0.0, 0.0, -0.05))];
        let p0 = st.linvel * m.mass;
        let mut j = Vec3::ZERO;
        for _ in 0..20 {
            let r = step(&m, &mut st, &Terrain::Flat, &supports, 1.0 / 60.0, |_| vec![Vec3::new(-20.0, 120.0, 0.0); 2]);
            j += r.impulse.iter().fold(Vec3::ZERO, |a, b| a + *b);
        }
        let expect = p0 + j + Vec3::new(0.0, GRAVITY * m.mass, 0.0) * (20.0 / 60.0);
        assert!((st.linvel * m.mass - expect).length() < 1e-3 * expect.length().max(1.0), "momentum {} against {}", st.linvel * m.mass, expect);
    }
}
