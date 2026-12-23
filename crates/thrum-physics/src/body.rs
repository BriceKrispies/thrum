//! The live physical body: a reduced-coordinate rapier multibody built from a
//! [`PhysicalBodyDesc`], with muscle-limited joint servos, skin-dependent ground friction and
//! deterministic state hashing and snapshots.
use crate::desc::{PhysicalBodyDesc, SkinClass, SCALES_BACKWARD, SCALES_FORWARD, SCALES_TRANSVERSE};
use rapier3d::dynamics::{CoefficientCombineRule, MassProperties, RigidBodyBuilder, RigidBodyHandle, SphericalJointBuilder};
use rapier3d::geometry::{ColliderBuilder, SharedShape, SolverFlags};
use rapier3d::math::{Matrix, Pose, Rotation, Vector};
use rapier3d::parry::utils::Array2;
use rapier3d::pipeline::{ActiveHooks, PairFilterContext, PhysicsHooks, PhysicsWorld};
use serde::{Deserialize, Serialize};
use thrum_core::glam::Mat3;
use thrum_core::hash::{hash_json, StateHasher};
use thrum_core::math::Xf;
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};

/// Simulation ticks are 1/60 s, split into this many physics substeps.
pub const SUBSTEPS: usize = 4;
/// Duration of one physics substep (s).
pub const SUBSTEP_DT: f32 = 1.0 / 240.0;
/// Ticks between refreshes of the joint inertias from the multibody mass matrix.
pub const INERTIA_REFRESH_TICKS: u64 = 8;
/// Inverse inertias are divided by this (inertias scaled down) to stay stable between refreshes.
const INERTIA_SAFETY: f32 = 0.8;
/// Gravity (m/s²).
pub const GRAVITY: f32 = -9.81;
/// Natural frequency of every joint servo (Hz).
pub const SERVO_FREQUENCY: f32 = 8.0;
/// Natural frequency of the joint-limit spring (Hz), critically damped. The spring-damper is
/// applied implicitly (see `implicit_torque`), so any frequency is stable.
pub const LIMIT_FREQUENCY: f32 = 40.0;
/// Rate of the passive joint damping (1/s): tissue viscosity, proportional to the joint's inertia.
pub const PASSIVE_DAMPING_RATE: f32 = 4.0;
/// Half extent of the heightfield patch used for `Terrain::Hills` (m) and its cell size (m).
pub const HILLS_HALF_EXTENT: f32 = 12.0;
pub const HILLS_CELL: f32 = 0.1;

const GROUND: u128 = u128::MAX;

fn rv(v: Vec3) -> Vector {
    Vector::new(v.x, v.y, v.z)
}
fn tv(v: Vector) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}
fn rq(q: Quat) -> Rotation {
    Rotation::from_xyzw(q.x, q.y, q.z, q.w)
}
fn tq(q: Rotation) -> Quat {
    Quat::from_xyzw(q.x, q.y, q.z, q.w)
}
fn rpose(x: Xf) -> Pose {
    Pose::from_parts(rv(x.t), rq(x.r))
}
fn txf(p: &Pose) -> Xf {
    Xf { t: tv(p.translation), r: tq(p.rotation) }
}

/// Which collider pairs never touch: parent-child pairs (also disabled on the joint) and
/// pairs whose collider hulls already overlap in the rest pose.
struct BodyHooks {
    n: usize,
    skip: Vec<bool>,
}

impl PhysicsHooks for BodyHooks {
    fn filter_contact_pair(&self, ctx: &PairFilterContext) -> Option<SolverFlags> {
        let a = ctx.colliders[ctx.collider1].user_data;
        let b = ctx.colliders[ctx.collider2].user_data;
        if a < self.n as u128 && b < self.n as u128 && self.skip[a as usize * self.n + b as usize] {
            None
        } else {
            Some(SolverFlags::default())
        }
    }
}

/// One contact between a segment and the ground or another segment, from the last substep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactInfo {
    pub segment: usize,
    /// The other segment, or `None` for the ground.
    pub other: Option<usize>,
    pub point: Vec3,
    /// Unit normal pointing away from the other surface towards `segment`.
    pub normal: Vec3,
    /// Normal impulse of the last substep (N s); divide by `SUBSTEP_DT` for a force.
    pub impulse: f32,
    /// Signed separation along the normal (negative is penetration), m.
    pub depth: f32,
}

/// What the servos and the ground did during the last tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TickDiagnostics {
    pub tick: u64,
    pub substeps: u32,
    /// Torque applied to each joint's child segment in the last substep (world frame, N m).
    pub joint_torque: Vec<Vec3>,
    /// Largest torque magnitude per joint over the tick's substeps (N m).
    pub joint_torque_peak: Vec<f32>,
    /// Largest |power| per joint over the tick's substeps (W).
    pub joint_power_peak: Vec<f32>,
    /// Largest relative angular speed per joint over the tick's substeps (rad/s).
    pub joint_speed_peak: Vec<f32>,
    /// Largest torque magnitude per joint from the swing/twist limit, over the tick's substeps
    /// (N m). Separate from the muscle torques above.
    pub joint_limit_torque_peak: Vec<f32>,
    /// Substeps of the tick in which the servo torque of each joint was reduced by the peak
    /// torque or the peak power limit.
    pub joint_saturated: Vec<u32>,
    /// Balance torque of each joint in the last substep (world frame, on the child, N m): the
    /// virtual-force and trunk torques of the [`BalanceTask`], after the feasibility scale. It is
    /// added to the servo torque before the muscle limits clamp the sum, so it is included in
    /// `joint_torque`.
    pub joint_feedback_torque: Vec<Vec3>,
    /// Feasibility scales of the balance layers in the last substep, in priority order: the trunk
    /// torque, the centre-of-mass force, the stance legs' pose servos (1 when the whole layer
    /// fits, or when there is no balance task), and what limited each.
    pub balance_lambda_trunk: f32,
    pub balance_lambda: f32,
    pub balance_lambda_servo: f32,
    pub balance_limit_trunk: BalanceLimit,
    pub balance_limit_force: BalanceLimit,
    pub balance_limit_servo: BalanceLimit,
    /// Smallest of each scale over the tick's substeps (trunk, force, servo).
    pub balance_lambda_min: [f32; 3],
    /// The virtual centre-of-mass force asked (N, world) and applied (after the scale), last
    /// substep. The weight is not included (the gravity feed-forward carries it).
    pub balance_force_demand: Vec3,
    pub balance_force: Vec3,
    /// The trunk torque asked and applied (N m, world), last substep.
    pub balance_torque_demand: Vec3,
    pub balance_torque: Vec3,
    /// The trunk's attitude error (rad, world axis-angle, pitch and roll), last substep.
    pub balance_trunk_error: Vec3,
    /// Equal-and-opposite torque pairs applied by the servos.
    pub servo_torque_pairs: u32,
    /// Positive mechanical power of the servos (sum over joints of `max(torque . omega, 0)`),
    /// averaged over the tick's substeps (W).
    pub servo_positive_power: f32,
    /// Largest norm of the sum of every servo torque applied in one substep (zero up to rounding).
    pub servo_net_torque: f32,
    /// Linear forces, or torques on a single body, applied by the servo path. Always zero:
    /// the servos only produce internal torque pairs.
    pub servo_external_forces: u32,
    /// Explicit anisotropic ground friction forces applied.
    pub friction_forces: u32,
}

#[derive(Serialize)]
struct SnapshotOut<'a> {
    desc_hash: u64,
    tick: u64,
    servos: bool,
    targets: &'a [Quat],
    world: &'a PhysicsWorld,
    inertia: &'a [[f32; 3]],
}

#[derive(Deserialize)]
struct SnapshotIn {
    desc_hash: u64,
    tick: u64,
    servos: bool,
    targets: Vec<Quat>,
    world: PhysicsWorld,
    inertia: Vec<[f32; 3]>,
}

/// A creature's body in a physics world.
pub struct PhysicalBody {
    /// Joint inverse inertias from the multibody mass matrix, refreshed every
    /// [`INERTIA_REFRESH_TICKS`] ticks (part of the state, so snapshots resume exactly).
    inertia: Vec<[f32; 3]>,
    desc: PhysicalBodyDesc,
    desc_hash: u64,
    terrain: Terrain,
    world: PhysicsWorld,
    hooks: BodyHooks,
    bodies: Vec<RigidBodyHandle>,
    tick: u64,
    servos: bool,
    targets: Vec<Quat>,
    diag: TickDiagnostics,
    contacts: Vec<ContactInfo>,
    /// First generalized coordinate of each joint's link in its multibody (`usize::MAX` if none).
    dof_base: Vec<usize>,
    /// Per joint: which segments hang below it (the child and its descendants).
    subtree: Vec<Vec<bool>>,
    /// Gain of the gravity feed-forward (0 is off): the static torque each joint needs to hold
    /// its subtree against gravity and the ground reaction at its contacts.
    ff_gain: f32,
    /// The statically distributed ground reaction used by the feed-forward, from the last
    /// tick's contact set: `(segment, point, upward force)` per stance segment.
    stance: Vec<(usize, Vec3, f32)>,
    /// True where the multibody's parent for the joint is the skeleton child.
    reversed: Vec<bool>,
    /// Balance law evaluated every substep, set by the controller every tick.
    balance: Option<BalanceTask>,
}

/// One stance segment of a [`BalanceTask`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StanceLeg {
    pub segment: usize,
    /// Contact centre (world): the area centroid of the segment's contact patch.
    pub point: Vec3,
    /// Share of the stance weight.
    pub share: f32,
    /// Static vertical load of the segment from the weight distribution (N).
    pub load: f32,
    /// Radius of the largest circle around `point` inside the contact patch (m): how far the
    /// centre of pressure can move, which bounds the couple the foot can take,
    /// `|m| <= load * patch_radius`.
    pub patch_radius: f32,
    /// Joints from the segment up to the trunk, each with whether the segment's side of the
    /// path is the joint's child.
    pub joints: Vec<(usize, bool)>,
    /// Force and couple at the contact per unit of each component of the wrench about the
    /// centre of mass, in the order force X, Y, Z, torque X, torque Z.
    pub unit: [(Vec3, Vec3); 5],
}

/// What limited a balance layer's scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BalanceLimit {
    /// Nothing: the whole demand fits.
    #[default]
    None,
    /// A joint's muscles.
    Joint(usize),
    /// A stance segment would have been unloaded.
    FootLoad(usize),
    /// A stance segment's centre of pressure would have left its contact patch.
    FootPressure(usize),
}

/// The balance law the body evaluates every substep (the controller documents and builds it):
/// a virtual centre-of-mass force `F` and trunk torque `T`, realised as a wrench about the centre
/// of mass distributed over the stance contacts and turned into joint torques by the Jacobian
/// transpose. Layers are fitted in priority order on top of the gravity feed-forward: the trunk
/// torque, then the force, then the stance legs' (softened) pose servos, each scaled by a factor
/// in `[0, 1]` so that every stance joint stays within `margin` of what its muscles can give, no
/// stance segment is unloaded and no centre of pressure leaves its contact patch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BalanceTask {
    pub legs: Vec<StanceLeg>,
    /// Horizontal target of the centre of mass (x, z) and its height target (absolute world y).
    pub com_target: Vec3,
    /// Target horizontal centre-of-mass velocity.
    pub velocity: Vec3,
    /// Horizontal unit axis along which the position error is ignored (zero for none).
    pub free_axis: Vec3,
    /// Centre-of-mass stiffness and damping (N/m, N s/m).
    pub kp: f32,
    pub kd: f32,
    /// Gain of the velocity error along `free_axis` while moving (N s/m): the propulsion.
    pub propulsion_gain: f32,
    /// Trunk attitude errors (rad) between which the commanded velocity is faded out: full below
    /// the first, none above the second.
    pub trunk_priority: (f32, f32),
    /// Frequency of the trunk attitude loop (rad/s): `T = I (w^2 e - 2 w omega)`.
    pub omega: f32,
    /// Largest horizontal and vertical virtual force (N).
    pub horizontal_limit: f32,
    pub vertical_limit: f32,
    /// Rotation of the model frame the trunk should have (world; pitch and roll are used).
    pub trunk_target: Quat,
    /// The trunk's segments.
    pub trunk: Vec<bool>,
    /// Fraction of each joint's available torque the feedback may bring it to.
    pub margin: f32,
    /// Fraction of its static load every stance leg must keep.
    pub min_load: f32,
    /// Gain of the stance legs' pose servos relative to the swing legs'.
    pub stance_servo_gain: f32,
}

fn horiz(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

/// The largest `l` in `[0, 1]` with `|b + l v| <= max(r, |b|)`: how much of `v` fits on top of
/// `b` within radius `r`, never making an already saturated `b` worse.
fn fit_scale(b: Vec3, v: Vec3, r: f32) -> f32 {
    let vv = v.length_squared();
    if vv < 1e-18 {
        return 1.0;
    }
    let r = r.max(b.length());
    let bv = b.dot(v);
    let disc = (bv * bv - vv * (b.length_squared() - r * r)).max(0.0);
    ((-bv + disc.sqrt()) / vv).clamp(0.0, 1.0)
}

/// The largest `l` in `[0, 1]` with `g(l) <= max(g(0), 0)` for a convex `g`: bisection.
fn fit_convex(g: impl Fn(f32) -> f32) -> f32 {
    let bound = g(0.0).max(0.0);
    if g(1.0) <= bound {
        return 1.0;
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..20 {
        let mid = 0.5 * (lo + hi);
        if g(mid) <= bound {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// The ground-side state of one stance segment while the balance layers are fitted: its vertical
/// load and couple so far, and what the layer being fitted adds at scale 1.
#[derive(Clone, Copy)]
struct FootState {
    segment: usize,
    load: f32,
    min_load: f32,
    couple: Vec3,
    radius: f32,
    add_load: f32,
    add_couple: Vec3,
}

/// Torque of a spring-damper acting on a joint of apparent inertia `inertia` over one substep,
/// by backward Euler, so it is stable at any stiffness: `x` is the displacement from the rest
/// (signed so a positive value pushes the torque positive, i.e. `target - current`) and `v` the
/// matching velocity term (`-omega`). For stiffness `k`, damping `c` and substep `h`:
/// `tau = (k x + (c + h k) v) / (1 + h (c + h k) / I)`.
fn implicit_torque(k: f32, c: f32, inertia: f32, x: f32, v: f32) -> f32 {
    let h = SUBSTEP_DT;
    let cc = c + h * k;
    (k * x + cc * v) / (1.0 + h * cc / inertia.max(1e-9))
}

pub(crate) fn ground_collider(terrain: &Terrain, centre: Vec3) -> ColliderBuilder {
    let b = match terrain {
        Terrain::Flat => ColliderBuilder::new(SharedShape::halfspace(Vector::Y)),
        Terrain::Hills { .. } => {
            let n = (2.0 * HILLS_HALF_EXTENT / HILLS_CELL).round() as usize + 1;
            let cx = (centre.x / HILLS_CELL).round() * HILLS_CELL;
            let cz = (centre.z / HILLS_CELL).round() * HILLS_CELL;
            let mut data = vec![0.0f32; n * n];
            for j in 0..n {
                let x = cx - HILLS_HALF_EXTENT + j as f32 * HILLS_CELL;
                for i in 0..n {
                    let z = cz - HILLS_HALF_EXTENT + i as f32 * HILLS_CELL;
                    // Column-major: row i advances along z, column j along x.
                    data[i + j * n] = terrain.height(x, z);
                }
            }
            let shape = SharedShape::heightfield(Array2::new(n, n, data), Vector::new(2.0 * HILLS_HALF_EXTENT, 1.0, 2.0 * HILLS_HALF_EXTENT));
            ColliderBuilder::new(shape).position(Pose::from_translation(Vector::new(cx, 0.0, cz)))
        }
    };
    b.friction(1.0).friction_combine_rule(CoefficientCombineRule::Multiply).restitution(0.0).user_data(GROUND)
}

impl PhysicalBody {
    /// Place the body in a world. `root` maps model space (where the description was built)
    /// to world space; the body starts in its rest pose, at rest.
    pub fn new(desc: &PhysicalBodyDesc, terrain: &Terrain, root: Xf) -> Self {
        let ns = desc.segments.len();
        let mut world = PhysicsWorld { gravity: Vector::new(0.0, GRAVITY, 0.0), ..PhysicsWorld::default() };
        {
            let p = &mut world.integration_parameters;
            p.dt = SUBSTEP_DT;
            // Four iterations: the multibody solve costs in proportion to the iteration count
            // (measured 40 ms per tick at 8 against 22 ms at 4 for the 30-joint serpent), and every
            // test holds at 4.
            p.num_solver_iterations = 4;
            p.contact_clustering = false;
            p.contact_recycling = false;
            // The slop, prediction distance and corrective speed scale with the body size.
            p.length_unit = (desc.extent() * 0.25).clamp(0.02, 1.0);
            p.normalized_prediction_distance = 0.05;
            // Stiff contacts: the default 60 Hz ground softness lets a heavy body sag several
            // millimetres, so the ground is held much harder and the resting slop is tiny.
            p.normalized_allowed_linear_error = 0.002;
            p.static_contact_softness.natural_frequency = 120.0;
            p.static_contact_softness.damping_ratio = 10.0;
            p.contact_softness.natural_frequency = 60.0;
        }

        // Segments, in bone order.
        let mut bodies = Vec::with_capacity(ns);
        let mut colliders = Vec::with_capacity(ns);
        for (i, s) in desc.segments.iter().enumerate() {
            let m = s.inertia;
            let tensor = Matrix::from_cols_array(&[m[0][0], m[1][0], m[2][0], m[0][1], m[1][1], m[2][1], m[0][2], m[1][2], m[2][2]]);
            let mp = MassProperties::with_inertia_matrix(rv(s.com), s.mass, tensor);
            let pose = root.mul(&s.rest);
            let rb = RigidBodyBuilder::dynamic().pose(rpose(pose)).can_sleep(false).additional_mass_properties(mp);
            let h = world.bodies.insert(rb);
            let pts: Vec<Vector> = s.hull.iter().map(|p| rv(*p)).collect();
            let shape = SharedShape::convex_hull(&pts).unwrap_or_else(|| {
                // The description guarantees a solid hull; fall back to a box if it does not.
                let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
                for p in &s.hull {
                    lo = lo.min(*p);
                    hi = hi.max(*p);
                }
                let half = ((hi - lo) * 0.5).max(Vec3::splat(desc.cell * 0.5));
                SharedShape::cuboid(half.x, half.y, half.z)
            });
            let collider = ColliderBuilder::new(shape)
                .density(0.0)
                .friction(s.skin.solver_friction())
                .friction_combine_rule(CoefficientCombineRule::Multiply)
                .restitution(0.0)
                .user_data(i as u128)
                .active_hooks(ActiveHooks::FILTER_CONTACT_PAIRS);
            let c = world.colliders.insert_with_parent(collider, h, &mut world.bodies);
            bodies.push(h);
            colliders.push(c);
        }
        world.colliders.insert(ground_collider(terrain, root.t));

        // Which pairs never touch: joined segments and segments whose hulls overlap at rest.
        let mut skip = vec![false; ns * ns];
        for j in &desc.joints {
            skip[j.parent * ns + j.child] = true;
            skip[j.child * ns + j.parent] = true;
        }
        for a in 0..ns {
            for b in (a + 1)..ns {
                if skip[a * ns + b] {
                    continue;
                }
                let sa = &world.colliders[colliders[a]];
                let sb = &world.colliders[colliders[b]];
                let overlap = rapier3d::parry::query::intersection_test(&rpose(desc.segments[a].rest), sa.shape(), &rpose(desc.segments[b].rest), sb.shape())
                    .map(|r| r.intersecting)
                    .unwrap_or(false);
                if overlap {
                    skip[a * ns + b] = true;
                    skip[b * ns + a] = true;
                }
            }
        }

        // Joints: a breadth-first walk from the root segment, so the multibody is rooted at the hips.
        let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); ns];
        for (ji, j) in desc.joints.iter().enumerate() {
            adjacency[j.parent].push(ji);
            adjacency[j.child].push(ji);
        }
        let mut seen = vec![false; ns];
        let mut order = vec![desc.root_segment];
        seen[desc.root_segment] = true;
        let mut mb_child = vec![usize::MAX; desc.joints.len()];
        let mut head = 0;
        while head < order.len() {
            let s = order[head];
            head += 1;
            for &ji in &adjacency[s] {
                let j = &desc.joints[ji];
                let other = if j.parent == s { j.child } else { j.parent };
                if seen[other] {
                    continue;
                }
                seen[other] = true;
                order.push(other);
                let anchor = rpose(j.parent_anchor);
                let mut builder = SphericalJointBuilder::new().contacts_enabled(false);
                // The joint frame is the child's frame: its Y axis runs along the bone.
                let (b1, b2, f1, f2) = if other == j.child {
                    (bodies[j.parent], bodies[j.child], anchor, Pose::IDENTITY)
                } else {
                    (bodies[j.child], bodies[j.parent], Pose::IDENTITY, anchor)
                };
                builder = builder.local_frame1(f1).local_frame2(f2);
                world.multibody_joints.insert(b1, b2, builder.build(), true);
                mb_child[ji] = if other == j.child { j.child } else { j.parent };
            }
        }

        // Passive joint damping, proportional to each joint's inertia.
        let mut dof_base = vec![usize::MAX; desc.joints.len()];
        let reversed: Vec<bool> = desc.joints.iter().enumerate().map(|(ji, j)| mb_child[ji] == j.parent).collect();
        for (ji, j) in desc.joints.iter().enumerate() {
            if mb_child[ji] == usize::MAX {
                continue;
            }
            let handle = bodies[mb_child[ji]];
            if let Some(link) = world.multibody_joints.rigid_body_link(handle).copied() {
                if let Some(mb) = world.multibody_joints.get_multibody_mut(link.multibody) {
                    if let Some(l) = mb.link(link.id) {
                        let base = l.assembly_id();
                        dof_base[ji] = base;
                        let c = PASSIVE_DAMPING_RATE * j.effective_inertia;
                        for k in 0..3 {
                            mb.damping_mut()[base + k] += c;
                        }
                    }
                }
            }
        }

        let n = desc.joints.len();
        let subtree: Vec<Vec<bool>> = desc
            .joints
            .iter()
            .map(|j| {
                let mut mask = vec![false; ns];
                let mut stack = vec![j.child];
                while let Some(sg) = stack.pop() {
                    if mask[sg] {
                        continue;
                    }
                    mask[sg] = true;
                    stack.extend(desc.joints.iter().filter(|k| k.parent == sg).map(|k| k.child));
                }
                mask
            })
            .collect();
        // Finalise the multibody: rapier resolves its root joint and sizes its internal state on
        // the first step, and reading the mass matrix before that corrupts the next step. One
        // negligible step with gravity off, taken at build time for every body (so straight and
        // restored runs agree), makes the real joint inertias available from tick 0.
        {
            let (g, dt) = (world.gravity, world.integration_parameters.dt);
            world.gravity = Vector::new(0.0, 0.0, 0.0);
            world.integration_parameters.dt = 1e-6;
            world.step_with_events(&BodyHooks { n: ns, skip: skip.clone() }, &());
            world.gravity = g;
            world.integration_parameters.dt = dt;
        }
        let diag = TickDiagnostics {
            joint_torque: vec![Vec3::ZERO; n],
            joint_torque_peak: vec![0.0; n],
            joint_power_peak: vec![0.0; n],
            joint_speed_peak: vec![0.0; n],
            joint_limit_torque_peak: vec![0.0; n],
            joint_saturated: vec![0; n],
            joint_feedback_torque: vec![Vec3::ZERO; n],
            balance_lambda: 1.0,
            balance_lambda_trunk: 1.0,
            balance_lambda_servo: 1.0,
            balance_lambda_min: [1.0; 3],
            ..Default::default()
        };
        Self {
            desc: desc.clone(),
            desc_hash: hash_json(desc),
            terrain: *terrain,
            world,
            hooks: BodyHooks { n: ns, skip },
            bodies,
            tick: 0,
            inertia: Vec::new(),
            servos: false,
            targets: vec![Quat::IDENTITY; n],
            diag,
            contacts: Vec::new(),
            dof_base,
            subtree,
            ff_gain: 0.0,
            stance: Vec::new(),
            reversed,
            balance: None,
        }
    }

    pub fn desc(&self) -> &PhysicalBodyDesc {
        &self.desc
    }

    /// The terrain this body stands on.
    pub fn terrain(&self) -> &Terrain {
        &self.terrain
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Turn the joint servos on or off. Off, the joints are passive (limits and damping only).
    /// They start off.
    pub fn set_servos(&mut self, enabled: bool) {
        self.servos = enabled;
    }

    pub fn servos_enabled(&self) -> bool {
        self.servos
    }

    /// Target rotation of every joint (one per `desc().joints`, in order), relative to rest:
    /// the joint's local rotation is `target * rest`. The identity holds the rest pose.
    pub fn set_targets(&mut self, targets: &[Quat]) -> Result<(), String> {
        if targets.len() != self.targets.len() {
            return Err(format!("{} targets for {} joints", targets.len(), self.targets.len()));
        }
        for (dst, q) in self.targets.iter_mut().zip(targets) {
            *dst = if q.is_finite() && q.length_squared() > 1e-12 { q.normalize() } else { Quat::IDENTITY };
        }
        Ok(())
    }

    pub fn targets(&self) -> &[Quat] {
        &self.targets
    }

    /// The balance law to evaluate every substep on top of the servos (`None` for none). It
    /// stays in force until set again and is only applied while the servos are on.
    pub fn set_balance_task(&mut self, task: Option<BalanceTask>) {
        self.balance = task;
    }

    pub fn balance_task(&self) -> Option<&BalanceTask> {
        self.balance.as_ref()
    }

    /// Diagnostics of the last [`Self::step_tick`].
    pub fn diagnostics(&self) -> &TickDiagnostics {
        &self.diag
    }

    /// Contacts of the last substep of the last tick.
    pub fn contacts(&self) -> &[ContactInfo] {
        &self.contacts
    }

    fn body(&self, seg: usize) -> &rapier3d::dynamics::RigidBody {
        &self.world.bodies[self.bodies[seg]]
    }

    /// World transform of a segment's frame (its primary bone's frame).
    pub fn segment_world(&self, seg: usize) -> Xf {
        txf(self.body(seg).position())
    }

    pub fn segment_linvel(&self, seg: usize) -> Vec3 {
        tv(self.body(seg).linvel())
    }

    /// Velocity of the point of a segment that is at world position `point` (m/s).
    pub fn segment_point_velocity(&self, seg: usize, point: Vec3) -> Vec3 {
        tv(self.body(seg).velocity_at_point(rv(point)))
    }

    /// The torque (world frame, N m) that statically holds joint `ji`'s subtree against gravity
    /// and the last tick's ground reaction: what gravity compensation adds to the servo.
    pub fn static_holding_torque(&self, ji: usize) -> Vec3 {
        self.gravity_feedforward(ji)
    }

    /// Scale gravity (1 is the real −9.81 m/s²; 0 is free fall in space). For tests of the servo
    /// mapping, which should not be disturbed by weight.
    pub fn set_gravity_scale(&mut self, scale: f32) {
        self.world.gravity = Vector::new(0.0, GRAVITY * scale, 0.0);
    }

    /// Gain of the gravity feed-forward added to the servos (0 switches it off). The torque is
    /// the one that statically holds a joint's subtree against gravity and the ground reaction
    /// at its contacts; it is applied as an internal joint torque pair and clamped by the muscles
    /// like the rest of the servo torque.
    pub fn set_gravity_compensation(&mut self, gain: f32) {
        self.ff_gain = gain.max(0.0);
    }

    pub fn segment_angvel(&self, seg: usize) -> Vec3 {
        tv(self.body(seg).angvel())
    }

    /// Set a segment's velocities (world frame), for example to throw a body.
    pub fn set_segment_velocity(&mut self, seg: usize, lin: Vec3, ang: Vec3) {
        let h = self.bodies[seg];
        if let Some(b) = self.world.bodies.get_mut(h) {
            b.set_linvel(rv(lin), true);
            b.set_angvel(rv(ang), true);
        }
    }

    /// Where the model origin is now: the transform that maps model space to world space.
    pub fn root_transform(&self) -> Xf {
        let s = &self.desc.segments[self.desc.root_segment];
        self.segment_world(self.desc.root_segment).mul(&s.rest.inverse())
    }

    /// World transform of one bone; merged bones follow their segment rigidly.
    pub fn bone_world(&self, bone: usize) -> Xf {
        self.segment_world(self.desc.bone_segment[bone]).mul(&self.desc.bone_in_segment[bone])
    }

    /// World transform of every bone.
    pub fn bone_transforms(&self) -> Vec<Xf> {
        (0..self.desc.bone_segment.len()).map(|b| self.bone_world(b)).collect()
    }

    /// World centre of mass of the whole body.
    pub fn center_of_mass(&self) -> Vec3 {
        let mut m = 0.0;
        let mut p = Vec3::ZERO;
        for (i, s) in self.desc.segments.iter().enumerate() {
            m += s.mass;
            p += self.segment_world(i).point(s.com) * s.mass;
        }
        p / m.max(1e-9)
    }

    /// Velocity of the whole body's centre of mass (m/s).
    pub fn center_of_mass_velocity(&self) -> Vec3 {
        let mut m = 0.0;
        let mut p = Vec3::ZERO;
        for (i, s) in self.desc.segments.iter().enumerate() {
            m += s.mass;
            p += self.segment_linvel(i) * s.mass;
        }
        p / m.max(1e-9)
    }

    /// Largest speed of any segment's centre of mass (m/s).
    pub fn max_segment_speed(&self) -> f32 {
        (0..self.bodies.len()).map(|i| self.segment_linvel(i).length()).fold(0.0, f32::max)
    }

    /// Largest speed of any collider point, including rotation (m/s).
    pub fn max_surface_speed(&self) -> f32 {
        let mut v = 0.0f32;
        for (i, s) in self.desc.segments.iter().enumerate() {
            let w = self.segment_world(i);
            for p in &s.hull {
                v = v.max(tv(self.body(i).velocity_at_point(rv(w.point(*p)))).length());
            }
        }
        v
    }

    /// Deepest penetration of any collider point below the terrain (m, zero when none).
    pub fn penetration_depth(&self) -> f32 {
        let mut d = 0.0f32;
        for (i, s) in self.desc.segments.iter().enumerate() {
            let w = self.segment_world(i);
            for p in &s.hull {
                let q = w.point(*p);
                d = d.max(self.terrain.height(q.x, q.z) - q.y);
            }
        }
        d
    }

    /// True when every position, rotation and velocity is finite.
    pub fn is_finite(&self) -> bool {
        (0..self.bodies.len()).all(|i| {
            let w = self.segment_world(i);
            w.t.is_finite() && w.r.is_finite() && self.segment_linvel(i).is_finite() && self.segment_angvel(i).is_finite()
        })
    }

    /// Joint rotations relative to rest: the joint's local rotation is `delta * rest`.
    pub fn joint_deltas(&self) -> Vec<Quat> {
        self.desc
            .joints
            .iter()
            .map(|j| {
                let q = self.segment_world(j.parent).r.inverse() * self.segment_world(j.child).r;
                (q * j.parent_anchor.r.inverse()).normalize()
            })
            .collect()
    }

    /// Hash of every segment's position, rotation, linear and angular velocity (bit patterns).
    #[allow(clippy::should_implement_trait)]
    pub fn hash(&self, h: &mut StateHasher) {
        h.u64(self.tick);
        for i in 0..self.bodies.len() {
            let b = self.body(i);
            h.vec3(tv(b.translation())).quat(tq(*b.rotation())).vec3(tv(b.linvel())).vec3(tv(b.angvel()));
        }
    }

    /// Serialise the whole physical state (world, servo targets, tick).
    pub fn snapshot(&self) -> Vec<u8> {
        let out =
            SnapshotOut { desc_hash: self.desc_hash, tick: self.tick, servos: self.servos, targets: &self.targets, world: &self.world, inertia: &self.inertia };
        bincode::serialize(&out).unwrap_or_default()
    }

    /// Resume from a snapshot taken from a body built from the same description.
    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), String> {
        let s: SnapshotIn = bincode::deserialize(bytes).map_err(|e| format!("bad snapshot: {e}"))?;
        if s.desc_hash != self.desc_hash {
            return Err("snapshot belongs to a different body".into());
        }
        if s.targets.len() != self.targets.len() {
            return Err("snapshot has a different joint count".into());
        }
        self.world = s.world;
        self.tick = s.tick;
        self.servos = s.servos;
        self.targets = s.targets;
        self.inertia = s.inertia;
        self.contacts = self.gather_contacts();
        Ok(())
    }

    /// Advance one 60 Hz tick as four 1/240 s substeps.
    pub fn step_tick(&mut self) {
        let nj = self.desc.joints.len();
        self.diag.substeps = 0;
        self.diag.joint_torque_peak = vec![0.0; nj];
        self.diag.joint_power_peak = vec![0.0; nj];
        self.diag.joint_speed_peak = vec![0.0; nj];
        self.diag.joint_limit_torque_peak = vec![0.0; nj];
        self.diag.joint_saturated = vec![0; nj];
        self.diag.joint_feedback_torque = vec![Vec3::ZERO; nj];
        self.diag.balance_lambda = 1.0;
        self.diag.balance_lambda_trunk = 1.0;
        self.diag.balance_lambda_servo = 1.0;
        self.diag.balance_limit_trunk = BalanceLimit::None;
        self.diag.balance_limit_force = BalanceLimit::None;
        self.diag.balance_limit_servo = BalanceLimit::None;
        self.diag.balance_lambda_min = [1.0; 3];
        self.diag.balance_force_demand = Vec3::ZERO;
        self.diag.balance_force = Vec3::ZERO;
        self.diag.balance_torque_demand = Vec3::ZERO;
        self.diag.balance_torque = Vec3::ZERO;
        self.diag.balance_trunk_error = Vec3::ZERO;
        self.diag.servo_torque_pairs = 0;
        self.diag.servo_positive_power = 0.0;
        self.diag.servo_net_torque = 0.0;
        self.diag.servo_external_forces = 0;
        self.diag.friction_forces = 0;
        // The joint inertias come from the mass matrix, which changes slowly: once per tick.
        // Reading the mass matrix re-runs forward kinematics and solves for every degree of
        // freedom, which dominated the step cost; the configuration changes slowly, so it is
        // refreshed every few ticks and scaled down (an underestimate is the safe side for the
        // implicit springs).
        if self.inertia.is_empty() || self.tick % INERTIA_REFRESH_TICKS == 0 {
            self.inertia = self.joint_inertias();
        }
        let inertia = self.inertia.clone();
        self.stance = self.static_stance();
        for _ in 0..SUBSTEPS {
            self.substep(&inertia);
            self.diag.substeps += 1;
        }
        self.tick += 1;
        self.diag.tick = self.tick;
        self.contacts = self.gather_contacts();
    }

    fn substep(&mut self, inertia: &[[f32; 3]]) {
        for h in &self.bodies {
            if let Some(b) = self.world.bodies.get_mut(*h) {
                b.reset_forces(false);
                b.reset_torques(false);
            }
        }
        self.apply_joint_limits(inertia);
        if self.servos {
            self.apply_servos(inertia);
        }
        self.apply_scale_friction();
        self.world.step_with_events(&self.hooks, &());
    }

    /// Apparent rotational inertia of every joint (kg m^2), read from the multibody's generalized
    /// mass matrix: `1 / diag(M^-1)` over the joint's three angular coordinates (the smallest
    /// of the three, which is the safe choice for stability), at the current configuration.
    /// Falls back to the rest-pose subtree estimate if rapier cannot supply it.
    fn joint_inertias(&mut self) -> Vec<[f32; 3]> {
        let mut out: Vec<[f32; 3]> = self.desc.joints.iter().map(|j| [1.0 / j.effective_inertia.max(1e-9); 3]).collect();
        if self.dof_base.iter().all(|b| *b == usize::MAX) {
            return out;
        }
        let handle = self.bodies[self.desc.root_segment];
        let Some(link) = self.world.multibody_joints.rigid_body_link(handle).copied() else {
            return out;
        };
        let world = &mut self.world;
        let Some(mb) = world.multibody_joints.get_multibody_mut(link.multibody) else {
            return out;
        };
        // The multibody was finalised at build time (see `new`), so this is valid from tick 0.
        let inv = mb.dof_inverse_inertia(&world.bodies);
        for (j, base) in self.dof_base.iter().enumerate() {
            if *base == usize::MAX || base + 3 > inv.len() {
                continue;
            }
            let v = [inv[*base], inv[base + 1], inv[base + 2]];
            if v.iter().all(|x| x.is_finite() && *x > 0.0) {
                out[j] = v.map(|x| x / INERTIA_SAFETY);
            }
        }
        out
    }

    /// Apparent inertia (kg m^2) of joint `ji` about the world-space unit `axis`: the inverse
    /// inertias are given along the axes of the multibody joint frame (the frame of the
    /// multibody parent), so the axis is projected onto them.
    fn axis_inertia(&self, ji: usize, inv: [f32; 3], axis: Vec3) -> f32 {
        let j = &self.desc.joints[ji];
        let basis = if self.reversed[ji] { self.segment_world(j.child).r } else { (self.segment_world(j.parent).r * j.parent_anchor.r).normalize() };
        let a = basis.inverse() * axis.normalize_or_zero();
        let m = a.x * a.x * inv[0] + a.y * a.y * inv[1] + a.z * a.z * inv[2];
        if m.is_finite() && m > 1e-12 {
            1.0 / m
        } else {
            self.desc.joints[ji].effective_inertia
        }
    }

    /// Rotation of a joint's child away from its rest frame, in the rest frame's axes, with the
    /// frame itself: `(q, rest_frame_world)`.
    fn joint_local_rotation(&self, ji: usize) -> (Quat, Quat) {
        let j = &self.desc.joints[ji];
        let rp = self.segment_world(j.parent).r;
        let rc = self.segment_world(j.child).r;
        let frame = (rp * j.parent_anchor.r).normalize();
        ((frame.inverse() * rc).normalize(), frame)
    }

    /// Swing angle, signed twist angle (about the bone axis) of a joint and its swing axis in the
    /// rest frame, from the swing-twist decomposition of the rotation away from rest.
    fn swing_twist(q: Quat) -> (f32, f32, Vec3) {
        let q = if q.w < 0.0 { -q } else { q };
        let twist = Quat::from_xyzw(0.0, q.y, 0.0, q.w);
        let twist = if twist.length_squared() > 1e-12 { twist.normalize() } else { Quat::IDENTITY };
        let twist_angle = 2.0 * q.y.atan2(q.w);
        let swing = (q * twist.inverse()).normalize();
        let sw = if swing.w < 0.0 { -swing } else { swing };
        let v = Vec3::new(sw.x, sw.y, sw.z);
        let s = v.length();
        let angle = 2.0 * s.atan2(sw.w);
        let axis = if s > 1e-9 { v / s } else { Vec3::X };
        (angle, twist_angle, axis)
    }

    /// Swing and twist angle of every joint (rad), to compare with `JointDesc::swing` and `twist`.
    pub fn joint_angles(&self) -> Vec<(f32, f32)> {
        (0..self.desc.joints.len())
            .map(|ji| {
                let (a, t, _) = Self::swing_twist(self.joint_local_rotation(ji).0);
                (a, t.abs())
            })
            .collect()
    }

    /// The swing cone and twist range of every joint, enforced as a one-sided critically damped
    /// spring beyond the limit, applied as an equal and opposite internal torque pair. This is
    /// passive structure (ligaments and bone), not muscle, so it is not limited by the muscles.
    #[allow(clippy::needless_range_loop)]
    fn apply_joint_limits(&mut self, inertia: &[[f32; 3]]) {
        let w = std::f32::consts::TAU * LIMIT_FREQUENCY;
        let free = std::f32::consts::PI - 0.02;
        for ji in 0..self.desc.joints.len() {
            let j = &self.desc.joints[ji];
            if j.swing >= free && j.twist >= free {
                continue;
            }
            let (q, frame) = self.joint_local_rotation(ji);
            let (swing_angle, twist_angle, swing_axis) = Self::swing_twist(q);
            let w_rel = self.segment_angvel(j.child) - self.segment_angvel(j.parent);
            let mut tau = Vec3::ZERO;
            // Beyond a limit the spring and the damper act in both velocity directions, like a
            // penetration penalty; only the total torque is one-sided (it never pushes outward).
            if j.swing < free && swing_angle > j.swing {
                let axis = frame * swing_axis;
                let i_ax = self.axis_inertia(ji, inertia[ji], axis);
                let (k, c) = (i_ax * w * w, 2.0 * i_ax * w);
                let t = implicit_torque(k, c, i_ax, -(swing_angle - j.swing), -w_rel.dot(axis)).min(0.0);
                tau += axis * t;
            }
            if j.twist < free && twist_angle.abs() > j.twist {
                let axis = frame * Vec3::Y * twist_angle.signum();
                let i_ax = self.axis_inertia(ji, inertia[ji], axis);
                let (k, c) = (i_ax * w * w, 2.0 * i_ax * w);
                let t = implicit_torque(k, c, i_ax, -(twist_angle.abs() - j.twist), -w_rel.dot(axis)).min(0.0);
                tau += axis * t;
            }
            if tau == Vec3::ZERO || !tau.is_finite() {
                continue;
            }
            self.diag.joint_limit_torque_peak[ji] = self.diag.joint_limit_torque_peak[ji].max(tau.length());
            let (hc, hp) = (self.bodies[j.child], self.bodies[j.parent]);
            if let Some(b) = self.world.bodies.get_mut(hc) {
                b.add_torque(rv(tau), true);
            }
            if let Some(b) = self.world.bodies.get_mut(hp) {
                b.add_torque(rv(-tau), true);
            }
        }
    }

    /// Torque the parent must exert on joint `ji`'s child subtree to hold it still: minus the
    /// torque about the joint of gravity and of the ground reaction (from the last tick's
    /// contacts) on the subtree.
    fn gravity_feedforward(&self, ji: usize) -> Vec3 {
        let j = &self.desc.joints[ji];
        let anchor = self.segment_world(j.child).t;
        let g = Vec3::new(0.0, GRAVITY, 0.0);
        let mut tau = Vec3::ZERO;
        for (s, seg) in self.desc.segments.iter().enumerate() {
            if self.subtree[ji][s] {
                let com = self.segment_world(s).point(seg.com);
                tau += (com - anchor).cross(g * seg.mass);
            }
        }
        // The share of the body's weight the feet below this joint carry: from the stance
        // geometry alone, never from measured contact forces (those would feed back).
        for (seg, point, force) in &self.stance {
            if self.subtree[ji][*seg] {
                tau += (*point - anchor).cross(Vec3::new(0.0, *force, 0.0));
            }
        }
        -tau
    }

    /// Distribute the body's weight over the segments that touch the ground: non-negative
    /// vertical forces at the segments' contact centres whose resultant is the weight acting under
    /// the centre of mass (minimum norm, by an active-set solve of the lever rule). Only the
    /// contact set and geometry are used. Returns `(segment, contact centre, upward force N)` for
    /// every segment that carries a share, from the contacts of the last tick.
    pub fn static_stance(&self) -> Vec<(usize, Vec3, f32)> {
        // One point per touching segment: the area centroid of its near-ground contact patch
        // (the mean of the contact points would lean towards wherever the collider's vertices
        // happen to cluster).
        let mut groups: Vec<(usize, Vec<Vec3>)> = Vec::new();
        for c in &self.contacts {
            if c.other.is_some() || c.depth > 0.004 {
                continue;
            }
            match groups.iter_mut().find(|g| g.0 == c.segment) {
                Some(g) => g.1.push(c.point),
                None => groups.push((c.segment, vec![c.point])),
            }
        }
        if groups.is_empty() {
            return Vec::new();
        }
        groups.sort_by_key(|g| g.0);
        let pts: Vec<(usize, Vec3)> = groups
            .iter()
            .map(|(seg, points)| {
                let y = points.iter().map(|q| q.y).sum::<f32>() / points.len() as f32;
                let flat: Vec<[f32; 2]> = points.iter().map(|q| [q.x, q.z]).collect();
                let c = crate::control::polygon_centre(&crate::control::convex_hull(&flat));
                (*seg, Vec3::new(c[0], y, c[1]))
            })
            .collect();
        let weight = (self.desc.total_mass() * -GRAVITY) as f64;
        let com = self.center_of_mass();
        let b = [weight, weight * com.x as f64, weight * com.z as f64];
        let mut active: Vec<usize> = (0..pts.len()).collect();
        let mut w = vec![0.0f64; pts.len()];
        loop {
            // Minimum-norm solution of A w = b over the active points: w = A^T (A A^T)^-1 b.
            let mut m = [[0.0f64; 3]; 3];
            for &i in &active {
                let r = [1.0, pts[i].1.x as f64, pts[i].1.z as f64];
                for (a, ra) in r.iter().enumerate() {
                    for (c, rc) in r.iter().enumerate() {
                        m[a][c] += ra * rc;
                    }
                }
            }
            let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
            let scale = m[0][0] * m[0][0] * m[0][0];
            if active.len() < 3 || det.abs() < 1e-9 * scale.max(1e-12) {
                // Two or collinear supports: the lever rule along their line (the centre of mass
                // projected onto it), or the whole weight on a single support.
                let n = active.len() as f64;
                let mean = active.iter().fold(Vec3::ZERO, |a, i| a + pts[*i].1) / active.len() as f32;
                let far = active
                    .iter()
                    .map(|i| pts[*i].1 - mean)
                    .max_by(|a, b| horiz(*a).length_squared().total_cmp(&horiz(*b).length_squared()))
                    .unwrap_or(Vec3::ZERO);
                let dir = horiz(far).normalize_or_zero();
                let sc = horiz(com - mean).dot(dir) as f64;
                let si: Vec<f64> = active.iter().map(|i| horiz(pts[*i].1 - mean).dot(dir) as f64).collect();
                let (s1, s2) = (si.iter().sum::<f64>(), si.iter().map(|x| x * x).sum::<f64>());
                let d2 = n * s2 - s1 * s1;
                w.iter_mut().for_each(|x| *x = 0.0);
                if active.len() < 2 || d2.abs() < 1e-12 {
                    for &i in &active {
                        w[i] = weight / n.max(1.0);
                    }
                    break;
                }
                // Minimum-norm solution of [1, s_i] w = [W, W s_c].
                let l0 = (s2 * weight - s1 * weight * sc) / d2;
                let l1 = (n * weight * sc - s1 * weight) / d2;
                for (k, &i) in active.iter().enumerate() {
                    w[i] = l0 + l1 * si[k];
                }
                match active.iter().copied().filter(|i| w[*i] < 0.0).min_by(|a, b| w[*a].total_cmp(&w[*b])) {
                    Some(worst) => {
                        active.retain(|i| *i != worst);
                        continue;
                    }
                    None => break,
                }
            }
            let inv = [
                [m[1][1] * m[2][2] - m[1][2] * m[2][1], m[0][2] * m[2][1] - m[0][1] * m[2][2], m[0][1] * m[1][2] - m[0][2] * m[1][1]],
                [m[1][2] * m[2][0] - m[1][0] * m[2][2], m[0][0] * m[2][2] - m[0][2] * m[2][0], m[0][2] * m[1][0] - m[0][0] * m[1][2]],
                [m[1][0] * m[2][1] - m[1][1] * m[2][0], m[0][1] * m[2][0] - m[0][0] * m[2][1], m[0][0] * m[1][1] - m[0][1] * m[1][0]],
            ];
            let mut lambda = [0.0f64; 3];
            for (r, l) in lambda.iter_mut().enumerate() {
                *l = (inv[r][0] * b[0] + inv[r][1] * b[1] + inv[r][2] * b[2]) / det;
            }
            w.iter_mut().for_each(|x| *x = 0.0);
            for &i in &active {
                w[i] = lambda[0] + lambda[1] * pts[i].1.x as f64 + lambda[2] * pts[i].1.z as f64;
            }
            // Drop the most negative support and solve again.
            match active.iter().copied().filter(|i| w[*i] < 0.0).min_by(|a, b| w[*a].total_cmp(&w[*b])) {
                Some(worst) => active.retain(|i| *i != worst),
                None => break,
            }
            if active.is_empty() {
                break;
            }
        }
        pts.iter().enumerate().filter(|(i, _)| w[*i] > 0.0).map(|(i, (seg, p))| (*seg, *p, w[i] as f32)).collect()
    }

    /// Composite inertia of the segments in `set` about their centre of mass (world frame) and
    /// their mean angular velocity `I^-1 L` from their angular momentum about it.
    pub fn group_motion(&self, set: &[bool]) -> (Mat3, Vec3) {
        let (mut m, mut c, mut v) = (0.0f32, Vec3::ZERO, Vec3::ZERO);
        for (i, s) in self.desc.segments.iter().enumerate() {
            if set.get(i).copied().unwrap_or(false) {
                m += s.mass;
                c += self.segment_world(i).point(s.com) * s.mass;
                v += self.segment_linvel(i) * s.mass;
            }
        }
        if m <= 0.0 {
            return (Mat3::IDENTITY, self.segment_angvel(self.desc.root_segment));
        }
        let (c, v) = (c / m, v / m);
        let mut inertia = Mat3::ZERO;
        let mut momentum = Vec3::ZERO;
        for (i, s) in self.desc.segments.iter().enumerate() {
            if !set.get(i).copied().unwrap_or(false) {
                continue;
            }
            let w = self.segment_world(i);
            let r = Mat3::from_quat(w.r);
            let t = &s.inertia;
            let local = Mat3::from_cols(Vec3::new(t[0][0], t[1][0], t[2][0]), Vec3::new(t[0][1], t[1][1], t[2][1]), Vec3::new(t[0][2], t[1][2], t[2][2]));
            let world_i = r * local * r.transpose();
            let d = w.point(s.com) - c;
            let point = (Mat3::from_diagonal(Vec3::splat(d.dot(d))) - Mat3::from_cols(d * d.x, d * d.y, d * d.z)) * s.mass;
            inertia += world_i + point;
            momentum += world_i * self.segment_angvel(i) + d.cross(self.segment_linvel(i) - v) * s.mass;
        }
        let det = inertia.determinant();
        let omega = if det.is_finite() && det.abs() > 1e-15 { inertia.inverse() * momentum } else { self.segment_angvel(self.desc.root_segment) };
        (inertia, omega)
    }

    /// The balance task's torques for this substep (see [`BalanceTask`]), given each joint's pose
    /// servo torque `pd` (scaled here for stance joints: softened, then fitted last), its gravity
    /// feed-forward `ff` and its relative angular velocity `rel`. Returns the balance torques.
    #[allow(clippy::needless_range_loop)]
    fn balance_torques(&mut self, pd: &mut [Vec3], ff: &[Vec3], rel: &[Vec3]) -> Vec<Vec3> {
        let nj = self.desc.joints.len();
        let mut v = vec![Vec3::ZERO; nj];
        let Some(task) = self.balance.take() else { return v };
        if task.legs.is_empty() {
            self.balance = Some(task);
            return v;
        }
        let current = self.root_transform().r;
        let mut err = (task.trunk_target * current.inverse()).normalize();
        if err.w < 0.0 {
            err = -err;
        }
        let e = horiz(err.to_scaled_axis());

        let com = self.center_of_mass();
        let vel = self.center_of_mass_velocity();
        let v_h = horiz(vel);
        let mut pos_err = horiz(task.com_target) - horiz(com);
        let a = task.free_axis;
        let mut f_h = if a.length_squared() > 0.5 {
            // Moving: no position term along the commanded velocity, the propulsion gain along it
            // (scaled down while the trunk is off its attitude: the trunk comes first), and the
            // full damping across it.
            pos_err -= a * pos_err.dot(a);
            let (lo, hi) = task.trunk_priority;
            let priority = ((hi - e.length()) / (hi - lo).max(1e-6)).clamp(0.0, 1.0);
            let v_par = v_h.dot(a);
            let v_cmd = horiz(task.velocity).dot(a) * priority;
            pos_err * task.kp - (v_h - a * v_par) * task.kd + a * (task.propulsion_gain * (v_cmd - v_par))
        } else {
            pos_err * task.kp + (horiz(task.velocity) - v_h) * task.kd
        };
        let n = f_h.length();
        if n > task.horizontal_limit {
            f_h *= task.horizontal_limit / n;
        }
        let f_y = (task.kp * (task.com_target.y - com.y) - task.kd * vel.y).clamp(-task.vertical_limit, task.vertical_limit);
        let force = Vec3::new(f_h.x, f_y, f_h.z);

        let (inertia, omega_t) = self.group_motion(&task.trunk);
        let w = task.omega;
        let torque = horiz(inertia * (e * (w * w) - horiz(omega_t) * (2.0 * w)));

        // Each stance contact's share of the wrench, for the trunk torque and for the force,
        // and the Jacobian transpose from the contact up to the trunk.
        let mut v_trunk = vec![Vec3::ZERO; nj];
        let mut v_force = vec![Vec3::ZERO; nj];
        let mut stance_joint = vec![false; nj];
        let mut wrenches: Vec<[(Vec3, Vec3); 2]> = Vec::with_capacity(task.legs.len());
        for leg in &task.legs {
            let comb = |c: [f32; 5]| {
                let mut f = Vec3::ZERO;
                let mut m = Vec3::ZERO;
                for (k, ck) in c.iter().enumerate() {
                    f += leg.unit[k].0 * *ck;
                    m += leg.unit[k].1 * *ck;
                }
                (f, m)
            };
            let (f_t, m_t) = comb([0.0, 0.0, 0.0, torque.x, torque.z]);
            let (f_f, m_f) = comb([force.x, force.y, force.z, 0.0, 0.0]);
            for &(ji, seg_side_is_child) in &leg.joints {
                let a = self.segment_world(self.desc.joints[ji].child).t;
                let r = leg.point - a;
                let s = if seg_side_is_child { 1.0 } else { -1.0 };
                v_trunk[ji] -= (r.cross(f_t) + m_t) * s;
                v_force[ji] -= (r.cross(f_f) + m_f) * s;
                stance_joint[ji] = true;
            }
            wrenches.push([(f_t, m_t), (f_f, m_f)]);
        }
        // Stance legs follow their pose softly: the virtual force and the feed-forward carry them.
        let mut servo = vec![Vec3::ZERO; nj];
        for ji in 0..nj {
            if stance_joint[ji] {
                servo[ji] = pd[ji] * task.stance_servo_gain;
            }
        }
        let caps: Vec<f32> = (0..nj)
            .map(|ji| {
                let mus = self.desc.joints[ji].muscle;
                let speed = rel[ji].length();
                task.margin * if speed > 1e-9 { mus.tau_max.min(mus.p_max / speed) } else { mus.tau_max }
            })
            .collect();
        // The largest scale of `add` on top of `base` that keeps the joints within their caps and
        // every foot loaded with its centre of pressure inside its patch.
        let fit = |base: &[Vec3], add: &[Vec3], feet: &[FootState]| -> (f32, BalanceLimit) {
            let (mut lambda, mut limit) = (1.0f32, BalanceLimit::None);
            for ft in feet {
                if ft.add_load < 0.0 {
                    let l = ((ft.load - ft.min_load).max(0.0) / -ft.add_load).clamp(0.0, 1.0);
                    if l < lambda {
                        lambda = l;
                        limit = BalanceLimit::FootLoad(ft.segment);
                    }
                }
                if ft.add_couple != Vec3::ZERO {
                    let l = fit_convex(|x| horiz(ft.couple + ft.add_couple * x).length() - ft.radius * (ft.load + ft.add_load * x).max(0.0));
                    if l < lambda {
                        lambda = l;
                        limit = BalanceLimit::FootPressure(ft.segment);
                    }
                }
            }
            for ji in 0..nj {
                if add[ji] == Vec3::ZERO {
                    continue;
                }
                let l = fit_scale(base[ji], add[ji], caps[ji]);
                if l < lambda {
                    lambda = l;
                    limit = BalanceLimit::Joint(ji);
                }
            }
            (lambda, limit)
        };
        let mut feet: Vec<FootState> = task
            .legs
            .iter()
            .map(|l| FootState {
                segment: l.segment,
                load: l.load,
                min_load: l.load * task.min_load,
                couple: Vec3::ZERO,
                // The same 1 mm floor the distribution's couple cost uses.
                radius: l.patch_radius.max(1e-3),
                add_load: 0.0,
                add_couple: Vec3::ZERO,
            })
            .collect();
        // Layer 0: the gravity feed-forward (and the full servos of the joints outside the stance).
        let mut base: Vec<Vec3> = (0..nj).map(|ji| if stance_joint[ji] { ff[ji] } else { ff[ji] + pd[ji] }).collect();
        // Layer 1: the trunk torque.
        for (ft, wr) in feet.iter_mut().zip(&wrenches) {
            ft.add_load = wr[0].0.y;
            ft.add_couple = wr[0].1;
        }
        let (lambda_t, limit_t) = fit(&base, &v_trunk, &feet);
        for ji in 0..nj {
            base[ji] += v_trunk[ji] * lambda_t;
        }
        for (ft, wr) in feet.iter_mut().zip(&wrenches) {
            ft.load += wr[0].0.y * lambda_t;
            ft.couple += wr[0].1 * lambda_t;
            ft.add_load = wr[1].0.y;
            ft.add_couple = wr[1].1;
        }
        // Layer 2: the centre-of-mass force.
        let (lambda_f, limit_f) = fit(&base, &v_force, &feet);
        for ji in 0..nj {
            base[ji] += v_force[ji] * lambda_f;
        }
        for ft in feet.iter_mut() {
            ft.add_load = 0.0;
            ft.add_couple = Vec3::ZERO;
        }
        // Layer 3: the stance legs' pose servos, with what is left.
        let (lambda_s, limit_s) = fit(&base, &servo, &feet);
        for ji in 0..nj {
            if stance_joint[ji] {
                pd[ji] = servo[ji] * lambda_s;
            }
            let t = v_trunk[ji] * lambda_t + v_force[ji] * lambda_f;
            v[ji] = if t.is_finite() { t } else { Vec3::ZERO };
        }
        let d = &mut self.diag;
        d.balance_lambda_trunk = lambda_t;
        d.balance_lambda = lambda_f;
        d.balance_lambda_servo = lambda_s;
        d.balance_limit_trunk = limit_t;
        d.balance_limit_force = limit_f;
        d.balance_limit_servo = limit_s;
        for (k, l) in [lambda_t, lambda_f, lambda_s].into_iter().enumerate() {
            d.balance_lambda_min[k] = d.balance_lambda_min[k].min(l);
        }
        d.balance_force_demand = force;
        d.balance_force = force * lambda_f;
        d.balance_torque_demand = torque;
        d.balance_torque = torque * lambda_t;
        d.balance_trunk_error = e;
        d.joint_feedback_torque.clone_from(&v);
        self.balance = Some(task);
        v
    }

    /// PD servo of every joint, clamped by the muscles, applied as an equal and opposite
    /// torque pair on the parent and child segments.
    #[allow(clippy::needless_range_loop)]
    fn apply_servos(&mut self, inertia: &[[f32; 3]]) {
        let nj = self.desc.joints.len();
        let mut pd = vec![Vec3::ZERO; nj];
        let mut ff = vec![Vec3::ZERO; nj];
        let mut rel = vec![Vec3::ZERO; nj];
        for ji in 0..nj {
            let j = &self.desc.joints[ji];
            let (rp, wp) = (self.segment_world(j.parent).r, self.segment_angvel(j.parent));
            let (rc, wc) = (self.segment_world(j.child).r, self.segment_angvel(j.child));
            let want = (self.targets[ji] * j.parent_anchor.r).normalize();
            let desired = (rp * want).normalize();
            let mut dq = (desired * rc.inverse()).normalize();
            if dq.w < 0.0 {
                dq = -dq;
            }
            let err = dq.to_scaled_axis();
            let w_rel = wc - wp;
            let w = std::f32::consts::TAU * SERVO_FREQUENCY;
            let mut tau = Vec3::ZERO;
            for (axis, e, v) in [(Vec3::X, err.x, w_rel.x), (Vec3::Y, err.y, w_rel.y), (Vec3::Z, err.z, w_rel.z)] {
                let i_ax = self.axis_inertia(ji, inertia[ji], axis);
                tau += axis * implicit_torque(i_ax * w * w, 2.0 * i_ax * w, i_ax, e, -v);
            }
            pd[ji] = tau;
            if self.ff_gain > 0.0 {
                ff[ji] = self.gravity_feedforward(ji) * self.ff_gain;
            }
            rel[ji] = w_rel;
        }
        let virt = self.balance_torques(&mut pd, &ff, &rel);
        let mut net = Vec3::ZERO;
        let mut positive = 0.0f32;
        for ji in 0..nj {
            let j = &self.desc.joints[ji];
            let w_rel = rel[ji];
            let mut tau = pd[ji] + ff[ji] + virt[ji];
            let m = j.muscle;
            let before = tau.length();
            // Peak torque.
            let n = tau.length();
            if n > m.tau_max {
                tau *= m.tau_max / n;
            }
            // Peak power: |tau| <= P_max / |omega|.
            let speed = w_rel.length();
            if speed > 1e-9 {
                let cap = m.p_max / speed;
                let n = tau.length();
                if n > cap {
                    tau *= cap / n;
                }
            }
            if tau.length() < before * 0.999 {
                self.diag.joint_saturated[ji] += 1;
            }
            // Never accelerate a joint already beyond its peak speed.
            if speed > m.omega_max && tau.dot(w_rel) > 0.0 {
                tau = Vec3::ZERO;
            }
            if !tau.is_finite() {
                tau = Vec3::ZERO;
            }
            let power = tau.dot(w_rel).abs();
            self.diag.joint_torque[ji] = tau;
            self.diag.joint_torque_peak[ji] = self.diag.joint_torque_peak[ji].max(tau.length());
            self.diag.joint_power_peak[ji] = self.diag.joint_power_peak[ji].max(power);
            self.diag.joint_speed_peak[ji] = self.diag.joint_speed_peak[ji].max(speed);
            let (hc, hp) = (self.bodies[j.child], self.bodies[j.parent]);
            if let Some(b) = self.world.bodies.get_mut(hc) {
                b.add_torque(rv(tau), true);
            }
            if let Some(b) = self.world.bodies.get_mut(hp) {
                b.add_torque(rv(-tau), true);
            }
            net += tau;
            net += -tau;
            self.diag.servo_torque_pairs += 1;
            positive += tau.dot(w_rel).max(0.0);
        }
        self.diag.servo_positive_power += positive / SUBSTEPS as f32;
        self.diag.servo_net_torque = self.diag.servo_net_torque.max(net.length());
    }

    /// The directional excess of scale friction as an explicit resistive force at the contact
    /// point, from the contact's tangential velocity, using last substep's contact impulses.
    /// The solver already applies the smallest coefficient (the forward one).
    fn apply_scale_friction(&mut self) {
        let contacts = self.gather_contacts();
        let mut per_seg = vec![0usize; self.bodies.len()];
        let mut work: Vec<(usize, Vec3, Vec3, f32)> = Vec::new();
        for c in &contacts {
            if c.other.is_some() || c.impulse <= 0.0 || self.desc.segments[c.segment].skin != SkinClass::Scales {
                continue;
            }
            let n = c.normal;
            let body = self.body(c.segment);
            let v = tv(body.velocity_at_point(rv(c.point)));
            let vt = v - n * v.dot(n);
            let speed = vt.length();
            if speed < 1e-4 {
                continue;
            }
            let fwd = self.segment_world(c.segment).r * Vec3::Y;
            let ft = fwd - n * fwd.dot(n);
            if ft.length() < 0.3 {
                continue;
            }
            let ft = ft.normalize();
            let side = n.cross(ft);
            let (vf, vs) = (vt.dot(ft), vt.dot(side));
            let mu_f = if vf >= 0.0 { SCALES_FORWARD } else { SCALES_BACKWARD };
            let mu = ((mu_f * vf).powi(2) + (SCALES_TRANSVERSE * vs).powi(2)).sqrt() / speed;
            let extra = (mu - SCALES_FORWARD).max(0.0) * c.impulse / SUBSTEP_DT;
            if extra <= 0.0 {
                continue;
            }
            per_seg[c.segment] += 1;
            work.push((c.segment, c.point, -vt / speed, extra));
        }
        for (seg, point, dir, force) in work {
            let mass = self.desc.segments[seg].mass;
            let vt = self.segment_linvel(seg).length();
            // Never remove more than half of the segment's speed in a substep, over its contacts.
            let cap = 0.5 * mass * vt.max(1e-3) / (SUBSTEP_DT * per_seg[seg].max(1) as f32);
            let f = force.min(cap);
            let h = self.bodies[seg];
            if let Some(b) = self.world.bodies.get_mut(h) {
                b.add_force_at_point(rv(dir * f), rv(point), true);
            }
            self.diag.friction_forces += 1;
        }
    }

    /// Contacts of the narrow phase as they stand, ground and self contacts, in handle order.
    fn gather_contacts(&self) -> Vec<ContactInfo> {
        let mut pairs: Vec<&rapier3d::geometry::ContactPair> = self.world.narrow_phase.contact_pairs().collect();
        pairs.sort_by_key(|p| (p.collider1.0.into_raw_parts(), p.collider2.0.into_raw_parts()));
        let mut out = Vec::new();
        for pair in pairs {
            let (c1, c2) = (&self.world.colliders[pair.collider1], &self.world.colliders[pair.collider2]);
            let (u1, u2) = (c1.user_data, c2.user_data);
            let n_seg = self.bodies.len() as u128;
            let seg_of = |u: u128| if u < n_seg { Some(u as usize) } else { None };
            for m in pair.manifolds() {
                let normal = tv(m.data.normal);
                for p in &m.points {
                    let impulse = p.data.impulse.max(0.0);
                    let w1 = tv(c1.position().transform_point(p.local_p1));
                    let w2 = tv(c2.position().transform_point(p.local_p2));
                    match (seg_of(u1), seg_of(u2)) {
                        (Some(a), Some(b)) => out.push(ContactInfo { segment: a, other: Some(b), point: w1, normal: -normal, impulse, depth: p.dist }),
                        (Some(a), None) if u2 == GROUND => {
                            let up = self.terrain.normal(w1.x, w1.z);
                            let n = if (-normal).dot(up) >= 0.0 { -normal } else { normal };
                            out.push(ContactInfo { segment: a, other: None, point: w1, normal: n, impulse, depth: p.dist })
                        }
                        (None, Some(b)) if u1 == GROUND => {
                            let up = self.terrain.normal(w2.x, w2.z);
                            let n = if normal.dot(up) >= 0.0 { normal } else { -normal };
                            out.push(ContactInfo { segment: b, other: None, point: w2, normal: n, impulse, depth: p.dist })
                        }
                        _ => {}
                    }
                }
            }
        }
        out
    }
}
