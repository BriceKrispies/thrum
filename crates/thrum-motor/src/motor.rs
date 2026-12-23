//! Continuous procedural motor control.
//!
//! There are no animation clips and no pose state machine. Every tick the controller
//! advances a small set of continuous systems and composes them into one pose:
//!
//! * locomotion: velocity and heading follow the intention under acceleration and turn
//!   limits; feet stay planted in the world and step when they trail too far;
//! * body: height is limited by leg reach (so gait drives the bob), weight shifts
//!   towards the supporting feet, the trunk leans with acceleration and turning;
//! * attention: eyes lead, head and neck follow, the body turns when the neck runs out;
//! * life signs: breathing, blinking, ear flicks, tail motion, slow postural drift, all
//!   on seeded irregular timing rather than fixed loops.
//!
//! The pose is kinematic: springs give follow-through and settling. The exception is a jump
//! (WG-4834): from the gather to the recovery after landing, the trunk is a rigid body of the
//! creature's mass and inertia (`thrum_physics::trunk`), moved only by gravity and by the forces
//! its planted feet can exert. The controller here asks for forces; the physics limits them.
//! Outside a jump, balance and momentum figures in [`MotorDiag`] are estimates.
use crate::gait::{self, Bands};
use crate::params::{Params, Program};
use crate::rig::{ypr, MotorRig};
use crate::trunk_ctl::{self, Target};
use serde::{Deserialize, Serialize};
use thrum_core::def::{IntentKind, MotorDef};
use thrum_core::hash::StateHasher;
use thrum_core::intent::{BodyFeedback, MotorIntent};
use thrum_core::math::{decay, lerp, rot_between, smoothstep, wrap_angle, Spring1, Spring3, Xf};
use thrum_core::rng::{fbm1, Rng};
use thrum_core::skeleton::{EyePose, Pose, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::{CoreError, Quat, Vec3};
use thrum_physics::trunk::{self as dyn_trunk, Support, TrunkMass, TrunkState};

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

/// Stands in for "no limit" in the reach ceiling. Far above any body height.
const OPEN_CEILING: f32 = 1.0e3;

/// How far a leg is out of the support: 0 while planted or unloading, rising to 1 in the middle
/// of its swing. It fades in across the lift and out across the touch-down, so anything that
/// depends on it changes continuously.
/// Most the reach limit may lower the trunk below its target height, in leg lengths.
const MAX_REACH_DROP: f32 = 0.25;

fn air_weight(ls: &LegState) -> f32 {
    match ls.swing {
        Some(sw) if sw.t >= 0.0 => smoothstep(0.0, 0.2, sw.t) * (1.0 - smoothstep(0.8, 1.0, sw.t)),
        _ => 0.0,
    }
}

/// Rotation taking a bone's rest frame to its current frame (model space).
fn frame_delta(current: Xf, rest: Xf) -> Quat {
    (current.r * rest.r.inverse()).normalize()
}

/// Rotate `bone` in model space by `q` about its origin, then clamp its local rotation to
/// the joint limit like the forward-kinematics pass does. `cur` holds the model-space
/// world transform of every bone and is updated for the bone.
fn place_bone(skel: &Skeleton, pose: &mut Pose, cur: &mut [Xf], bone: usize, q: Quat, excess: &mut f32) {
    let Some(pi) = skel.bones[bone].parent else { return };
    let parent = cur[pi as usize];
    let mut local = (parent.r.inverse() * (q * cur[bone].r)).normalize();
    let over = thrum_rig::limit_excess(&skel.bones[bone], local);
    if over > 0.0 {
        *excess += over;
        local = thrum_rig::clamp_local(&skel.bones[bone], local);
    }
    pose.local[bone].r = local;
    cur[bone] = parent.mul(&pose.local[bone]);
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Swing {
    pub from: Vec3,
    pub to: Vec3,
    /// Negative while the leg is unloading before lift-off; 0..1 during the swing.
    pub t: f32,
    pub dur: f32,
    /// True for a swing of the gait clock: it lasts exactly the rest of the foot's own cycle
    /// and touches down when the clock wraps past its touch-down phase (WG-4807).
    #[serde(default)]
    pub rhythm: bool,
    /// Where in its swing window the foot's phase was when it lifted (0..1). Progress is
    /// measured from there, so a foot that lifts late still makes a full arc.
    #[serde(default)]
    pub t0: f32,
    /// A leg in a jump's flight: its pose is keyed to the trunk (`from` is the sole in model
    /// space where it left the ground) until the foot meets the ground.
    #[serde(default)]
    pub flight: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LegState {
    /// World position of the sole contact point.
    pub pos: Vec3,
    pub swing: Option<Swing>,
    /// Ankle position achieved last tick (world), for slide measurement.
    pub last_ankle: Vec3,
    pub was_planted: bool,
    /// Seconds since this foot last landed.
    #[serde(default)]
    pub stance_time: f32,
    /// This foot's own phase offset in the gait clock. It moves towards the gait's offset only
    /// while the foot is in the air, at a limited rate, so a planted foot's timing never jumps
    /// when the gait changes (no twitch steps, no stance held past its time).
    #[serde(default)]
    pub offset: Option<f32>,
    /// Knee (world) as the leg was last posed: the dynamic trunk's contact limits the force's
    /// moment about it.
    #[serde(default)]
    pub knee: Vec3,
    /// The hip joint as the skeleton was last posed (model space): the spine bends with the gait,
    /// so the dynamic trunk measures the leg's reach and leverage from here, not from the rest
    /// pose. The leg the physics pushes with is then the leg that is drawn.
    #[serde(default)]
    pub hip_m: Option<Vec3>,
}

/// Where a jump is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeapPhase {
    /// Asked for; the gait runs on until the gather (the trunk is still kinematic).
    #[default]
    Wait,
    /// The trunk is dynamic and sinks towards the crouch.
    Gather,
    /// The legs drive the trunk towards the take-off speed until no foot is left on the ground.
    Push,
    /// No foot on the ground: only gravity acts.
    Air,
    /// A foot is down again; the legs take the landing and the run resumes.
    Land,
}

impl LeapPhase {
    pub fn name(self) -> &'static str {
        match self {
            LeapPhase::Wait => "wait",
            LeapPhase::Gather => "gather",
            LeapPhase::Push => "push",
            LeapPhase::Air => "air",
            LeapPhase::Land => "land",
        }
    }
}

/// A jump in progress (WG-4834). The take-off speed is the controller's request; the flight,
/// the landing and every change of momentum come from the dynamic trunk.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Leap {
    /// Seconds since the jump was asked for.
    pub t: f32,
    /// When the push should end (s since the request): at the end of a hind stance for a
    /// running jump. The landing's recovery lasts `land` seconds.
    pub gather: f32,
    pub land: f32,
    /// Taken while running (a leap that carries the run) rather than from a standstill (a hop).
    pub running: bool,
    /// Vertical take-off speed the controller asks for (m/s).
    pub vy: f32,
    /// Flight time predicted from the take-off speed actually reached (s): it paces the legs'
    /// flight poses and nothing else.
    pub air: f32,
    /// Velocity of the centre of mass at take-off (m/s), as reached.
    pub vel: Vec3,
    /// A running jump's take-off has been timed to the end of a hind stance.
    #[serde(default)]
    pub timed: bool,
    #[serde(default)]
    pub phase: LeapPhase,
    /// Seconds since the phase began.
    #[serde(default)]
    pub since: f32,
    /// Horizontal velocity the push aims for (m/s).
    #[serde(default)]
    pub aim: Vec3,
    /// Take-off speed the supports could deliver, predicted when the push begins (m/s).
    #[serde(default)]
    pub predicted: f32,
}

/// The trunk while it is a rigid body (WG-4834).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DynTrunk {
    pub st: TrunkState,
    /// Horizontal body offset (model frame) at the hand-over, held while the trunk is dynamic so
    /// the locomotion point does not jump.
    pub hoff: Vec3,
}

/// The slowest take-off a jump is attempted at (m/s): below it the flight would be too short to
/// tell from a stride, and the body recovers into its gait instead.
pub const MIN_TAKEOFF: f32 = 0.25;

/// Coefficient of friction between paw and ground.
pub const PAW_FRICTION: f32 = 0.9;
/// A leg folded against its joint limits resists with this many times the body's weight.
pub const FOLD_WEIGHTS: f32 = 3.0;
/// How far behind its hip (leg lengths) a foot of the reference gaits sweeps before it lifts,
/// fore and hind: the recorded dog's fore feet left the ground 0.4 to 0.5 leg lengths behind
/// their shoulders and its hind feet about 0.3 behind their hips (WG-4959).
pub const REAR_LIMIT_FORE: f32 = 0.45;
pub const REAR_LIMIT_HIND: f32 = 0.3;

/// Per-tick record of the dynamic trunk: what the contacts did and what came of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TrunkDiag {
    pub phase: String,
    pub mass: f32,
    pub mass_source: String,
    /// Centre of mass, its velocity and the angular velocity (world).
    pub com: Vec3,
    pub linvel: Vec3,
    pub angvel: Vec3,
    /// Angular velocity in the heading frame: x is the pitch rate (positive raises the nose),
    /// y the yaw rate, z the roll rate.
    pub angvel_body: Vec3,
    /// Per leg, in rig order: mean contact force over the tick (N), its impulse (N s) and the
    /// force the controller asked for (N). Zero for a leg not on the ground.
    pub force: Vec<Vec3>,
    pub impulse: Vec<Vec3>,
    pub requested: Vec<Vec3>,
    /// Translational and rotational kinetic energy, potential energy above y = 0 (J), and the
    /// work the contacts did this tick (J).
    pub ke_lin: f32,
    pub ke_rot: f32,
    pub pe: f32,
    pub work: f32,
    /// Centre of pressure of the vertical contact forces, and the balance margin (m): positive
    /// when the centre of mass is over the support polygon, negative by how far it is outside.
    pub cop: Option<Vec3>,
    pub balance_margin: f32,
    /// Strongest push each leg could make along itself this tick (N); zero off the ground.
    pub leg_capacity: Vec<f32>,
    /// Principal moments of inertia about the centre of mass (kg m2), and the centre of mass in
    /// model space at rest.
    pub inertia: Vec3,
    pub com_model: Vec3,
    /// Impulse the ground gave the trunk's own body this tick (N s): nonzero only when the body,
    /// not a foot, touched the ground.
    pub body_impulse: Vec3,
    /// Per leg: hip-to-ankle distance over the leg's length, against the dynamic trunk.
    pub extension: Vec<f32>,
    /// Net external force on the trunk (feet, body contact and gravity, N) and its angular
    /// momentum about the centre of mass (world, kg m2/s).
    pub net_force: Vec3,
    pub ang_momentum: Vec3,
    /// Per leg: the share of its strength in use (force over its capacity along that direction;
    /// 1 is saturated).
    pub saturation: Vec<f32>,
    /// The jump's requested take-off speed and the speed the supports were predicted to deliver
    /// when the push began (m/s).
    pub requested_vy: f32,
    pub predicted_vy: f32,
    /// The constraints holding the controller's allocation short this tick (`leg: constraint`),
    /// and the wanted force (N) and torque (N m) the contacts did not deliver.
    pub binding: Vec<String>,
    pub deficit_force: Vec3,
    pub deficit_torque: Vec3,
    /// Per leg: tangential force asked beyond friction (N); nonzero means the foot slipped.
    pub slip: Vec<f32>,
    /// What the controller asked of the trunk this tick: the heading the intent wants (rad, 0
    /// faces +Z), the target's pitch (rad, positive raises the nose), its horizontal velocity
    /// (m/s) and its centre-of-mass height above the ground (m). Set beside what came of it, they
    /// separate a request the body could not meet from a request that was wrong.
    pub want_yaw: f32,
    pub want_pitch: f32,
    pub want_vel: Vec3,
    pub want_height: f32,
}

/// Signed distance (m, in the ground plane) of `c` from the convex hull of `pts`: positive
/// inside, negative outside. A single point or a pair gives the negative distance to it.
pub(crate) fn support_margin(pts: &[Vec3], c: Vec3) -> f32 {
    let p: Vec<(f32, f32)> = pts.iter().map(|v| (v.x, v.z)).collect();
    let c = (c.x, c.z);
    let seg = |a: (f32, f32), b: (f32, f32)| -> f32 {
        let (dx, dz) = (b.0 - a.0, b.1 - a.1);
        let l2 = dx * dx + dz * dz;
        let t = if l2 > 1e-12 { (((c.0 - a.0) * dx + (c.1 - a.1) * dz) / l2).clamp(0.0, 1.0) } else { 0.0 };
        let (qx, qz) = (a.0 + dx * t - c.0, a.1 + dz * t - c.1);
        (qx * qx + qz * qz).sqrt()
    };
    match p.len() {
        0 => f32::NEG_INFINITY,
        1 => -seg(p[0], p[0]),
        2 => -seg(p[0], p[1]),
        _ => {
            // Gift wrapping: the hull, anticlockwise.
            let start = (0..p.len()).min_by(|&a, &b| p[a].0.total_cmp(&p[b].0).then(p[a].1.total_cmp(&p[b].1))).unwrap_or(0);
            let mut hull = vec![start];
            let mut cur = start;
            loop {
                let mut next = (cur + 1) % p.len();
                for k in 0..p.len() {
                    let cr = (p[next].0 - p[cur].0) * (p[k].1 - p[cur].1) - (p[next].1 - p[cur].1) * (p[k].0 - p[cur].0);
                    if cr < 0.0 {
                        next = k;
                    }
                }
                if next == start || hull.len() > p.len() {
                    break;
                }
                hull.push(next);
                cur = next;
            }
            let n = hull.len();
            let mut inside = n >= 3;
            let mut dmin = f32::INFINITY;
            for k in 0..n {
                let (a, b) = (p[hull[k]], p[hull[(k + 1) % n]]);
                dmin = dmin.min(seg(a, b));
                let cr = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
                if cr < 0.0 {
                    inside = false;
                }
            }
            if inside {
                dmin
            } else {
                -dmin
            }
        }
    }
}

/// Ground normal under (x, z), from the terrain's slope.
fn ground_normal(terrain: &Terrain, x: f32, z: f32) -> Vec3 {
    let e = 0.02;
    let dx = (terrain.height(x + e, z) - terrain.height(x - e, z)) / (2.0 * e);
    let dz = (terrain.height(x, z + e) - terrain.height(x, z - e)) / (2.0 * e);
    Vec3::new(-dx, 1.0, -dz).normalize()
}

/// A planted foot as a support of the dynamic trunk. The hip is where the posed skeleton put it
/// last tick (the spine bends with the gait), so the physics' leg is the leg that is drawn.
pub(crate) fn support_of(l: &crate::rig::LegRig, ls: &LegState, rot: Quat, mass: &TrunkMass, tau: [f32; 3], terrain: &Terrain) -> Support {
    leg_support(l, ls.pos, ls.hip_m.unwrap_or(l.hip), rot, mass, tau, terrain)
}

/// Leg `l` standing on `foot` as a support of the dynamic trunk, its hip at `hip_m` (model
/// space), with the leg's own thigh and shank lengths and the given hip, knee and ankle torques.
pub(crate) fn leg_support(l: &crate::rig::LegRig, foot: Vec3, hip_m: Vec3, rot: Quat, mass: &TrunkMass, tau: [f32; 3], terrain: &Terrain) -> Support {
    Support {
        foot,
        ankle_off: rot * l.ankle_off,
        hip: hip_m - mass.com,
        length: l.length,
        pole: rot * Vec3::new(l.side.sign() * 0.15, 0.0, l.bend),
        upper: l.upper,
        lower: l.length - l.upper,
        tau,
        fold_force: FOLD_WEIGHTS * mass.weight(),
        friction: PAW_FRICTION,
        normal: ground_normal(terrain, foot.x, foot.z),
    }
}

/// Where a leg of the dynamic trunk should touch down: under the point its hip will be over in
/// `lead` seconds (by the trunk's velocity), ahead of the hip by as much as lets the leg arrive at
/// `ext` of its length. A hind foot never lands ahead of the centre of mass, so a hind push acts
/// close beneath it. The same rule serves the gather, the landing and the recovery.
fn footfall(l: &crate::rig::LegRig, st: &TrunkState, mass: &TrunkMass, terrain: &Terrain, yaw: f32, lead: f32, ext: f32) -> Vec3 {
    let fwd_h = Quat::from_rotation_y(yaw) * Vec3::Z;
    let ahead = flat(st.linvel) * lead;
    let hip = st.pos + st.rot * (l.hip - mass.com) + ahead;
    let g = terrain.height(hip.x, hip.z);
    let hy = (hip.y - g - l.ankle_off.y).max(0.0);
    let reach = ext * l.length;
    let mut along = (reach * reach - hy * hy).max(0.0).sqrt();
    if l.girdle == 0 {
        along = along.min(flat(st.pos + ahead - hip).dot(fwd_h).max(0.0));
    }
    let c = hip + fwd_h * along;
    Vec3::new(c.x, terrain.height(c.x, c.z), c.z)
}

/// Where a swinging foot of the dynamic trunk should touch down, `tau` seconds from now (WG-4836):
/// under the hip where the trunk will actually be then (ballistically, when no foot holds it up),
/// ahead of it by half the coming stance's sweep (the neutral point, so the stance carries the body
/// over the foot without braking or driving it), plus a share of the speed error (a foot further
/// ahead brakes, one further back lets the body speed up), and never further from the hip than the
/// leg can reach at touch-down. The foot keeps the stance's own width.
#[allow(clippy::too_many_arguments)]
fn plan_footfall(
    l: &crate::rig::LegRig,
    hip_m: Vec3,
    st: &TrunkState,
    mass: &TrunkMass,
    terrain: &Terrain,
    tau: f32,
    ballistic: bool,
    stance: f32,
    want: Vec3,
    width: f32,
) -> Vec3 {
    let v = flat(st.linvel);
    let mut pos = st.pos + v * tau;
    if ballistic {
        pos.y += st.linvel.y * tau - 0.5 * gait::GRAVITY * tau * tau;
    }
    let rot = st.rot;
    let fwd_d = rot * Vec3::Z;
    let yaw = fwd_d.x.atan2(fwd_d.z);
    let q = Quat::from_rotation_y(yaw);
    let hip = pos + rot * (hip_m - mass.com);
    // The stance's own width: the foot sits under its home, not under the hip joint.
    let side = q * Vec3::new(l.home.x * width - hip_m.x, 0.0, 0.0);
    let ground = terrain.height(hip.x, hip.z);
    let hy = (hip.y - ground - l.ankle_off.y).max(0.0);
    let reach = 0.9 * l.length;
    let max_along = (reach * reach - hy * hy).max(0.0).sqrt() * 0.9;
    // The speed error moves the foot by the body's pendulum time constant: a leg of hip height h
    // over a foot placed `k (v - want)` beyond the neutral point takes `v - want` out of the speed
    // in about one stance, whatever the gait's clock says the stance lasts.
    let k = (hy.max(0.3 * l.length) / gait::GRAVITY).sqrt();
    let offset = (v * (0.5 * stance) + (v - flat(want)) * k).clamp_length_max(max_along);
    let c = Vec3::new(hip.x, 0.0, hip.z) + offset + side;
    Vec3::new(c.x, terrain.height(c.x, c.z), c.z)
}

/// Seconds until the centre of mass, at height `y` above the ground and rising at `vy`, falls to
/// `h` under gravity alone (0 when it is already below).
fn time_to_fall(y: f32, vy: f32, h: f32) -> f32 {
    let g = gait::GRAVITY;
    let disc = vy * vy + 2.0 * g * (y - h);
    if disc <= 0.0 {
        0.0
    } else {
        ((vy + disc.sqrt()) / g).max(0.0)
    }
}

/// A point on a path of keyed positions, eased between neighbouring keys. `keys` are
/// `(u, position)` with increasing `u` in [0, 1].
fn keyed(keys: &[(f32, Vec3)], u: f32) -> Vec3 {
    for w in keys.windows(2) {
        let ((u0, a), (u1, b)) = (w[0], w[1]);
        if u <= u1 {
            return a.lerp(b, smoothstep(u0, u1, u));
        }
    }
    keys.last().map(|k| k.1).unwrap_or(Vec3::ZERO)
}

/// Complete motor state. Serializable so a snapshot resumes exactly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotorState {
    pub time: f32,
    pub pos: Vec3,
    pub yaw: f32,
    pub vel: Vec3,
    pub yaw_rate: f32,
    pub ground_y: Spring1,
    pub legs: Vec<LegState>,
    pub still_time: f32,
    pub settle_delay: f32,
    pub turning_to_focus: bool,
    // Body.
    pub body_off: Spring3,
    pub body_y: Spring1,
    pub body_rot: Spring3,
    pub prev_vel: Vec3,
    pub accel_s: Vec3,
    // Posture targets, smoothed.
    pub crouch: Spring1,
    pub lean: Spring1,
    pub head_height: Spring1,
    pub ear_pose: Spring1,
    pub tail_pose: Spring1,
    pub startle: Spring1,
    // Head and eyes.
    pub head_yaw: Spring1,
    pub head_pitch: Spring1,
    pub head_roll: Spring1,
    pub tilt_target: f32,
    pub last_focus: Option<String>,
    pub eye_gaze: Vec<Spring3>,
    pub saccade: Vec3,
    pub saccade_t: f32,
    pub blink_t: f32,
    pub blink_phase: f32,
    pub blink_pending_double: bool,
    // Life signs.
    pub breath_phase: f32,
    pub breath_rate: f32,
    pub breath_depth: f32,
    pub exertion: f32,
    pub ears: Vec<Spring3>,
    pub ear_flick_t: Vec<f32>,
    pub tail_lag: Spring3,
    pub wag_phase: f32,
    pub wag_amp: f32,
    pub arms: Vec<Spring1>,
    pub jaw: Spring1,
    /// Gait clock in [0, 1): one full cycle is one stride.
    #[serde(default)]
    pub gait_phase: f32,
    /// Gait-driven yaw of the pelvis and of the shoulders, and pelvis roll.
    #[serde(default)]
    pub gait_hips: Spring1,
    #[serde(default)]
    pub gait_chest: Spring1,
    #[serde(default)]
    pub gait_roll: Spring1,
    /// Reported gait (index into the gait names), with hysteresis.
    #[serde(default)]
    pub gait_label: usize,
    /// Brow raise spring, one per entry of `MotorRig::face`.
    #[serde(default)]
    pub brows: Vec<Spring1>,
    pub sniff: f32,
    /// Seconds into a backflip (wind-up, flight, landing); 0 when not flipping.
    #[serde(default)]
    pub flip_t: f32,
    /// Set when a flip starts and cleared when the intent stops asking for one, so one
    /// request gives one flip.
    #[serde(default)]
    pub flip_spent: bool,
    /// The jump in progress, if any.
    #[serde(default)]
    pub leap: Option<Leap>,
    /// The trunk as a rigid body, while a jump makes it dynamic (WG-4834).
    #[serde(default)]
    pub dyn_trunk: Option<DynTrunk>,
    /// The speed the gait is chosen from: the measured speed, followed quickly upwards and slowly
    /// downwards, and held through a jump, so a landing's brief slowdown does not walk the gait
    /// down through every slower one.
    #[serde(default)]
    pub gait_speed: Option<f32>,
    /// Seconds left of the hold on the gait after a jump hands back to the gait.
    #[serde(default)]
    pub gait_hold: f32,
    /// How much of the reference gait's bounce and pitch the body cannot carry (WG-4959): it
    /// grows while the body sinks well below the height the stride asks for, and eases off
    /// while the legs hold it; the reference's bounce and pitch are scaled by one minus it.
    #[serde(default)]
    pub ref_sink: f32,
    /// The body's shortfall below its target height (leg lengths), smoothed over a stride.
    #[serde(default)]
    pub ref_err: f32,
    /// The reference's pitch (rad) and hip drop (m) applied straight to the pose this tick while
    /// the locomotion is animated, so a dynamic trunk started from the pose starts from them too.
    #[serde(default)]
    pub ref_pose: [f32; 2],
    /// The posed trunk of the last two ticks (centre of mass, orientation), for the plausibility
    /// check's velocities and accelerations (WG-4964).
    #[serde(default)]
    pub check: Option<CheckState>,
    pub rng: Rng,
    pub noise_seed: u32,
    pub prev_local: Vec<Quat>,
    pub prev_speed: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Contact {
    pub leg: String,
    pub planted: bool,
    /// World sole position.
    pub pos: Vec3,
    /// Distance the planted ankle moved this tick (m). Ideally 0.
    pub slide: f32,
    /// Depth of the sole below the ground (m), 0 when above.
    pub penetration: f32,
    /// Leg extension ratio.
    pub extension: f32,
    pub reached: bool,
    /// Height of the solved sole above the ground (m); negative when below. A planted foot
    /// with a clear gap is hanging: the leg could not reach its target.
    pub clearance: f32,
}

/// The posed trunk the plausibility check differentiates: its centre of mass (world), velocity,
/// orientation and angular velocity at the last tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckState {
    pub com: Vec3,
    pub vel: Vec3,
    pub rot: Quat,
    pub angvel: Vec3,
    /// Ticks of history behind `vel` and `angvel` (they are valid from 1, the accelerations from 2).
    pub n: u32,
}

/// The physics' verdict on an animated tick (WG-4964): the force and torque the posed trunk's
/// motion needs from its feet (gravity included), and what the planted feet could deliver of it
/// within their contact limits. Reported, never applied.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Plausibility {
    /// Force the feet would have to give (N) and torque about the centre of mass (N m).
    pub need_force: Vec3,
    pub need_torque: Vec3,
    /// The part they could not: force as a share of the body's weight, torque in N m.
    pub short_force_bw: f32,
    pub short_torque: f32,
    /// The limits that held the feet short (`leg: constraint`).
    pub binding: Vec<String>,
    /// Planted feet within reach that counted as supports.
    pub supports: u32,
}

/// Per-tick motor diagnostics: the raw material for motion-quality checks.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MotorDiag {
    pub speed: f32,
    pub speed_frac: f32,
    pub yaw_rate: f32,
    pub contacts: Vec<Contact>,
    pub foot_slide: f32,
    pub penetration: f32,
    /// Summed joint-limit excess before clamping (rad).
    pub limit_excess: f32,
    /// Largest joint angular speed (rad/s) and its change since last tick (rad/s^2).
    pub max_joint_speed: f32,
    pub max_joint_accel: f32,
    /// Estimated centre of mass (world) and centre of the supporting feet.
    pub com: Vec3,
    pub support_center: Vec3,
    /// Estimated stability margin (m): positive when the centre of mass is within the
    /// support area. A kinematic estimate.
    pub balance_margin: f32,
    /// Body linear acceleration magnitude (m/s^2).
    pub body_accel: f32,
    /// Vertical body offset from the resting height (m).
    pub body_height: f32,
    pub breath: f32,
    pub blink: f32,
    pub swinging: u32,
    /// Angle between where the head points and the focus (rad), if there is a focus.
    pub gaze_error: Option<f32>,
    /// Discrete things that happened this tick: `step:<leg>`, `plant:<leg>`, `blink`,
    /// `ear_flick`, `turn_to_focus`, `settle_step:<leg>`.
    pub events: Vec<String>,
    pub params: Option<Params>,
    /// Gait name: walk, trot, canter or gallop (run for a biped), or `stand` at rest.
    pub gait: String,
    /// Froude number of the travel speed, v^2 / (g L).
    pub froude: f32,
    /// Duty factor of the gait: the share of the cycle each foot is on the ground (0 at rest).
    pub duty: f32,
    /// Stride length (m) of the gait (0 at rest).
    pub stride: f32,
    /// True when no foot is on the ground: the flight of a gait, or a backflip.
    pub airborne: bool,
    /// The dynamic trunk's forces, motion and energy, while it is dynamic (WG-4834).
    pub trunk: Option<TrunkDiag>,
    /// Leg length (m) of the rig, the unit of the gait measures.
    pub leg_length: f32,
    /// Horizontal speed the motor wants (m/s).
    pub want_speed: f32,
    /// Stride period (s) of the gait, and the share of it that comes from the motion-capture
    /// reference (0 outside canter and gallop) (WG-4959).
    pub period: f32,
    pub reference: f32,
    /// The rise and fall of the hips (m) and the trunk's pitch range (rad) through one stride
    /// that the reference asks for at this speed, as weighted by its share and by how much of it
    /// the body carries.
    pub ref_bounce: f32,
    pub ref_pitch: f32,
    /// Measured on the posed skeleton: the hind hip joints' height above the ground (m) and the
    /// trunk's pitch, the line from the hind hip joints to the fore ones (rad, positive raises the
    /// nose).
    pub hip_height: f32,
    pub trunk_pitch: f32,
    /// True when the body itself, not a foot, touches the ground: the dynamic trunk's own contact,
    /// or the posed collider below the ground.
    pub body_contact: bool,
    /// While the locomotion is animated: whether its motion is one the feet could produce.
    pub plausibility: Option<Plausibility>,
}

pub struct MotorCtx<'a> {
    pub dt: f32,
    pub intent: &'a MotorIntent,
    pub terrain: &'a Terrain,
    /// Solid obstacles as (centre, radius).
    pub obstacles: &'a [(Vec3, f32)],
    pub light: f32,
}

pub struct MotorOutput {
    /// World transform of the creature's model space.
    pub root: Xf,
    pub pose: Pose,
    pub eyes: Vec<EyePose>,
    pub feedback: BodyFeedback,
    pub diag: MotorDiag,
}

pub struct Motor {
    pub rig: MotorRig,
    program: Program,
    state: MotorState,
    /// The trunk's mass properties (the whole body's, legs lumped in) and each leg's peak hip,
    /// knee and ankle torques (N m), for the dynamic trunk.
    mass: TrunkMass,
    leg_tau: Vec<[f32; 3]>,
}

/// The skeleton's collision capsules as solid flesh, and leg joints strong enough for a
/// crouched leg (knee a quarter of its length off its axis) to push 2.5 body weights: for a
/// motor that has not been given its physical body. Legs, ears and tail are left out of the
/// collider.
fn estimated_body(rig: &MotorRig, skel: &Skeleton) -> (TrunkMass, Vec<[f32; 3]>) {
    let mut soft: Vec<usize> = rig.legs.iter().flat_map(|l| l.bones).collect();
    soft.extend(rig.ears.iter().flat_map(|e| e.bones.iter().copied()));
    soft.extend(rig.tail.iter().copied());
    let caps: Vec<(Vec3, Vec3, f32, bool)> = skel
        .proxies
        .iter()
        .map(|p| {
            let w = skel.rest_world[p.bone as usize];
            (w.point(p.a), w.point(p.b), p.radius, !soft.contains(&(p.bone as usize)))
        })
        .collect();
    let m = if caps.is_empty() {
        let r = rig.body_radius.max(0.01) * 0.4;
        TrunkMass::estimate(rig.body_center, Vec3::new(r, r, 0.5 * rig.stance_length + r))
    } else {
        TrunkMass::from_capsules(&caps)
    };
    let tau = estimated_tau(rig, m.weight());
    (m, tau)
}

fn estimated_tau(rig: &MotorRig, weight: f32) -> Vec<[f32; 3]> {
    rig.legs.iter().map(|l| [2.5 * weight * 0.25 * l.length; 3]).collect()
}

impl Motor {
    pub fn new(skel: &Skeleton, def: &MotorDef, seed: u64, pos: Vec3, yaw: f32) -> Result<Motor, String> {
        let rig = MotorRig::new(skel)?;
        let program = Program::compile(def).map_err(|e| e.to_string())?;
        let state = Self::fresh_state(&rig, skel, seed, pos, yaw);
        let (mass, leg_tau) = estimated_body(&rig, skel);
        Ok(Motor { rig, program, state, mass, leg_tau })
    }

    /// Give the dynamic trunk the body's mass properties and each leg's peak hip, knee and
    /// ankle torques (N m, in rig order). A joint given as zero or missing keeps the estimate.
    pub fn set_body(&mut self, mass: TrunkMass, leg_tau: &[[f32; 3]]) {
        let est = estimated_tau(&self.rig, mass.weight());
        self.leg_tau = (0..self.rig.legs.len())
            .map(|i| {
                let mut t = est[i];
                for (k, v) in leg_tau.get(i).copied().unwrap_or([0.0; 3]).iter().enumerate() {
                    if v.is_finite() && *v > 0.0 {
                        t[k] = *v;
                    }
                }
                t
            })
            .collect();
        self.mass = mass;
    }

    /// The stance width scale of the motor's base program.
    pub fn stance_width(&self) -> f32 {
        self.program.base().get("stance_width")
    }

    pub fn trunk_mass(&self) -> &TrunkMass {
        &self.mass
    }

    pub fn leg_tau(&self) -> &[[f32; 3]] {
        &self.leg_tau
    }

    fn fresh_state(rig: &MotorRig, skel: &Skeleton, seed: u64, pos: Vec3, yaw: f32) -> MotorState {
        let mut rng = Rng::fork(seed, "motor");
        let rot = Quat::from_rotation_y(yaw);
        let legs = rig
            .legs
            .iter()
            .map(|l| {
                let p = pos + rot * l.home;
                LegState {
                    pos: p,
                    swing: None,
                    last_ankle: p + rot * l.ankle_off,
                    was_planted: false,
                    stance_time: 1.0,
                    offset: None,
                    knee: p + rot * (0.5 * (l.hip + l.home)),
                    hip_m: None,
                }
            })
            .collect();
        MotorState {
            time: 0.0,
            pos,
            yaw,
            vel: Vec3::ZERO,
            yaw_rate: 0.0,
            ground_y: Spring1::at(pos.y),
            legs,
            still_time: 0.0,
            settle_delay: rng.range(0.4, 1.2),
            turning_to_focus: false,
            body_off: Spring3::default(),
            body_y: Spring1::default(),
            body_rot: Spring3::default(),
            prev_vel: Vec3::ZERO,
            accel_s: Vec3::ZERO,
            crouch: Spring1::default(),
            lean: Spring1::default(),
            head_height: Spring1::default(),
            ear_pose: Spring1::at(0.2),
            tail_pose: Spring1::at(0.2),
            startle: Spring1::default(),
            head_yaw: Spring1::default(),
            head_pitch: Spring1::default(),
            head_roll: Spring1::default(),
            tilt_target: 0.0,
            last_focus: None,
            eye_gaze: rig.eyes.iter().map(|_| Spring3::at(Vec3::Z)).collect(),
            saccade: Vec3::ZERO,
            saccade_t: rng.range(0.3, 1.0),
            blink_t: rng.range(1.0, 3.0),
            blink_phase: 1.0,
            blink_pending_double: false,
            breath_phase: rng.f32(),
            breath_rate: 0.4,
            breath_depth: 1.0,
            exertion: 0.0,
            ears: rig.ears.iter().map(|_| Spring3::default()).collect(),
            ear_flick_t: rig.ears.iter().map(|_| rng.range(1.5, 6.0)).collect(),
            tail_lag: Spring3::default(),
            wag_phase: 0.0,
            wag_amp: 0.0,
            arms: rig.arms.iter().map(|_| Spring1::default()).collect(),
            jaw: Spring1::default(),
            gait_phase: 0.0,
            gait_hips: Spring1::default(),
            gait_chest: Spring1::default(),
            gait_roll: Spring1::default(),
            gait_label: 0,
            brows: rig.face.iter().map(|_| Spring1::default()).collect(),
            sniff: 0.0,
            flip_t: 0.0,
            flip_spent: false,
            leap: None,
            dyn_trunk: None,
            gait_speed: None,
            gait_hold: 0.0,
            ref_sink: 0.0,
            ref_err: 0.0,
            ref_pose: [0.0; 2],
            check: None,
            noise_seed: rng.next_u32(),
            rng,
            prev_local: skel.bones.iter().map(|b| b.rest.r).collect(),
            prev_speed: vec![0.0; skel.bones.len()],
        }
    }

    /// Swap the motor program. On error the running program is kept.
    pub fn set_program(&mut self, def: &MotorDef) -> Result<(), CoreError> {
        self.program = Program::compile(def)?;
        Ok(())
    }

    /// Re-derive the functional rig after the skeleton changed (a morphology edit).
    /// Locomotion state is kept; feet are re-planted under the new proportions, and
    /// per-appendage state is reset where the appendage count changed.
    pub fn rebind(&mut self, skel: &Skeleton) -> Result<(), String> {
        let rig = MotorRig::new(skel)?;
        let fresh = Self::fresh_state(&rig, skel, 0, self.state.pos, self.state.yaw);
        let s = &mut self.state;
        s.legs = fresh.legs;
        for l in &mut s.legs {
            l.pos.y = s.ground_y.x;
        }
        if s.eye_gaze.len() != rig.eyes.len() {
            s.eye_gaze = fresh.eye_gaze;
        }
        if s.ears.len() != rig.ears.len() {
            s.ears = fresh.ears;
            s.ear_flick_t = fresh.ear_flick_t;
        }
        if s.arms.len() != rig.arms.len() {
            s.arms = fresh.arms;
        }
        if s.brows.len() != rig.face.len() {
            s.brows = fresh.brows;
        }
        s.prev_local = fresh.prev_local;
        s.prev_speed = fresh.prev_speed;
        // A body edit mid-jump ends the jump; the new body's mass comes with `set_body`.
        s.leap = None;
        s.dyn_trunk = None;
        let (mass, leg_tau) = estimated_body(&rig, skel);
        self.mass = mass;
        self.leg_tau = leg_tau;
        self.rig = rig;
        Ok(())
    }

    pub fn state(&self) -> &MotorState {
        &self.state
    }

    pub fn restore(&mut self, state: MotorState) {
        self.state = state;
    }

    pub fn params(&self) -> &Params {
        self.program.base()
    }

    pub fn hash(&self, h: &mut StateHasher) {
        let s = &self.state;
        h.f32(s.time).vec3(s.pos).f32(s.yaw).vec3(s.vel).f32(s.yaw_rate);
        for l in &s.legs {
            h.vec3(l.pos).f32(l.offset.unwrap_or(-1.0));
            if let Some(sw) = l.swing {
                h.vec3(sw.to).f32(sw.t);
            }
        }
        h.vec3(s.body_off.x).f32(s.body_y.x).vec3(s.body_rot.x);
        h.f32(s.head_yaw.x).f32(s.head_pitch.x).f32(s.breath_phase).f32(s.blink_t).f32(s.blink_phase);
        h.vec3(s.tail_lag.x).f32(s.wag_phase).u64(s.rng.state_bits());
        h.f32(s.gait_phase).u32(s.gait_label as u32);
        for q in &s.prev_local {
            h.quat(*q);
        }
        if s.flip_t > 0.0 || s.flip_spent {
            h.f32(s.flip_t).u32(s.flip_spent as u32);
        }
        if let Some(l) = s.leap {
            h.f32(l.t).f32(l.vy).f32(l.air).vec3(l.vel).u32(l.phase as u32).f32(l.since);
        }
        if let Some(d) = s.dyn_trunk {
            h.vec3(d.st.pos).quat(d.st.rot).vec3(d.st.linvel).vec3(d.st.angvel);
        }
        // Face and muzzle poses depend on state the lines above do not cover. Rigs without
        // them hash exactly as before.
        if !self.rig.face.is_empty() || self.rig.muzzle.is_some() {
            h.f32(s.sniff);
            for g in &s.eye_gaze {
                h.vec3(g.x);
            }
            for b in &s.brows {
                h.f32(b.x);
            }
        }
    }

    pub fn tick(&mut self, skel: &Skeleton, ctx: &MotorCtx) -> MotorOutput {
        let dt = ctx.dt;
        let it = ctx.intent;
        let rig = &self.rig;
        let mass = &self.mass;
        let leg_tau = &self.leg_tau;
        let s = &mut self.state;
        let mut diag = MotorDiag::default();
        s.time += dt;
        let leg_len = rig.leg_length;

        // ---- parameters for this tick -------------------------------------
        let base = self.program.base();
        let top_guess = gait::top_speed(base.get("froude_max"), leg_len, base.get("top_speed"), base.get("max_stride_hz"));
        let speed_frac_prev = (flat(s.vel).length() / top_guess.max(1e-3)).min(1.5);
        let p = self.program.eval(&[it.arousal, it.fear, it.fatigue, it.mood, it.attention, speed_frac_prev, s.crouch.x]);
        // Top speed comes from the body: v_max = sqrt(Fr_max g L) (WG-4807).
        let top = gait::top_speed(p.get("froude_max"), leg_len, p.get("top_speed"), p.get("max_stride_hz"));

        // ---- posture targets follow intention smoothly ---------------------
        let pf = p.get("posture_speed") * (0.7 + 0.9 * it.arousal) * (1.0 - 0.35 * it.fatigue);
        s.crouch.step((it.crouch + 0.2 * it.fatigue).clamp(0.0, 1.0), pf, 1.0, dt);
        s.lean.step(it.lean.clamp(-1.0, 1.0), pf, 1.0, dt);
        s.head_height.step(it.head_height.clamp(-1.0, 1.0), pf, 1.0, dt);
        s.ear_pose.step(it.ears.clamp(-1.0, 1.0), pf * 1.6, 0.8, dt);
        s.tail_pose.step(it.tail.clamp(-1.0, 1.0), pf * 0.9, 0.75, dt);
        if it.startle > 0.0 {
            s.startle.v += it.startle * 26.0;
        }
        s.startle.step(0.0, 3.0, 0.6, dt);
        let startle = s.startle.x.clamp(-0.3, 1.2);

        // ---- backflip: wind up, leave the ground, turn over once, land -------
        // The flight is ballistic: its height sets its duration. The turn is about the
        // lateral axis through the body centre, nose going up and over backwards.
        if it.kind == IntentKind::Backflip {
            if s.flip_t <= 0.0 && !s.flip_spent {
                s.flip_t = 1e-6;
                s.flip_spent = true;
                diag.events.push("backflip:windup".into());
            }
        } else {
            s.flip_spent = false;
        }
        const FLIP_WINDUP: f32 = 0.42;
        const FLIP_LAND: f32 = 0.45;
        let flip_h = leg_len + 1.3 * rig.body_radius;
        let flip_air = 2.0 * (2.0 * flip_h / 9.81).sqrt();
        let flipping = s.flip_t > 0.0;
        // Fraction of the flight, when airborne.
        let mut flight: Option<f32> = None;
        // Extra crouch from the wind-up and from absorbing the landing, 0..1.
        let mut flip_crouch = 0.0;
        // Trunk pitch of the flip on the ground (negative: nose down). The wind-up sinks the
        // chest so the front legs bend deeper than the hind ones, then the front rears up just
        // before take-off, which leads into the backward turn. The landing dips the chest.
        let mut flip_pitch = 0.0;
        if flipping {
            let before = s.flip_t;
            s.flip_t += dt;
            let t = s.flip_t;
            if t < FLIP_WINDUP {
                let w = t / FLIP_WINDUP;
                flip_crouch = smoothstep(0.0, 0.6, w) * (1.0 - smoothstep(0.8, 1.0, w));
                flip_pitch = lerp(-0.32 * smoothstep(0.0, 0.55, w), 0.3, smoothstep(0.68, 1.0, w));
            } else if t < FLIP_WINDUP + flip_air {
                flight = Some((t - FLIP_WINDUP) / flip_air);
            } else {
                let w = (t - FLIP_WINDUP - flip_air) / FLIP_LAND;
                flip_crouch = 0.8 * smoothstep(0.0, 0.25, w) * (1.0 - smoothstep(0.25, 1.0, w));
                flip_pitch = -0.4 * flip_crouch;
            }
            let was_air = before >= FLIP_WINDUP && before < FLIP_WINDUP + flip_air;
            let now_air = flight.is_some();
            if !was_air && now_air {
                diag.events.push("backflip:takeoff".into());
                // Every foot leaves the ground. The swing records where each sole was and
                // where it will come down, both in the body's own frame.
                let inv = Quat::from_rotation_y(s.yaw).inverse();
                for (l, ls) in rig.legs.iter().zip(s.legs.iter_mut()) {
                    let from = inv * (ls.pos - s.pos);
                    ls.swing = Some(Swing { from, to: Vec3::new(l.home.x, 0.0, l.home.z), t: 0.5, dur: flip_air, rhythm: false, t0: 0.0, flight: false });
                }
            }
            if was_air && !now_air {
                diag.events.push("backflip:landing".into());
                let q = Quat::from_rotation_y(s.yaw);
                for ls in s.legs.iter_mut() {
                    if let Some(sw) = ls.swing.take() {
                        let w = s.pos + q * sw.to;
                        ls.pos = Vec3::new(w.x, ctx.terrain.height(w.x, w.z), w.z);
                        ls.stance_time = 0.0;
                    }
                }
            }
            if s.flip_t >= FLIP_WINDUP + flip_air + FLIP_LAND {
                s.flip_t = 0.0;
                diag.events.push("backflip:done".into());
            }
        }
        // ---- the body is the dynamic trunk, always (WG-4949) ------------------------------
        // It starts (and restarts after a scripted backflip or a rebind) exactly where the posed
        // trunk is, moving as it moves; from then on only gravity and the contacts move it, in
        // standing, walking, running, jumping, landing and recovery alike. The backflip is the one
        // scripted motion left: while it runs the trunk is released, and the event says so.
        if flipping {
            if s.dyn_trunk.take().is_some() {
                diag.events.push("trunk:scripted".into());
            }
        } else if p.get("physics") < 0.5 && s.leap.is_none_or(|lp| lp.phase == LeapPhase::Wait) {
            // Animated locomotion (WG-4964, the default): the motor poses the body from the
            // gait and its motion-capture reference, and the physics only checks the motion
            // (`MotorDiag::plausibility`). A jump, once it gathers (its wait for the right moment
            // in the stride stays animated), hands the body to the dynamic trunk from the posed
            // state, and it comes back here, from the trunk's state, when the jump is done.
            if s.dyn_trunk.take().is_some() {
                diag.events.push("trunk:animated".into());
            }
        } else if s.dyn_trunk.is_none() && !rig.legs.is_empty() {
            let rot = Quat::from_rotation_y(s.yaw);
            let body_q = ypr(s.gait_hips.x, s.body_rot.x.x + s.ref_pose[0], s.body_rot.x.z + s.gait_roll.x);
            let shift = s.body_off.x + Vec3::Y * (s.body_y.x + s.ref_pose[1]);
            let centre = s.pos + rot * (rig.body_center + shift);
            let r = (rot * body_q).normalize();
            let pos = centre + r * (mass.com - rig.body_center);
            let linvel = s.vel + rot * (s.body_off.v + Vec3::Y * s.body_y.v) + Vec3::Y * s.ground_y.v;
            let angvel = Vec3::Y * s.yaw_rate + rot * Vec3::new(-s.body_rot.v.x, 0.0, s.body_rot.v.z);
            s.dyn_trunk = Some(DynTrunk { st: TrunkState { pos, rot: r, linvel, angvel }, hoff: Vec3::new(s.body_off.x.x, 0.0, s.body_off.x.z) });
            diag.events.push("trunk:dynamic".into());
        }

        // ---- leap (WG-4834): gather, push, flight, landing, all on the dynamic trunk ------
        // Asked for by the mind (`intent.leap`). The controller asks for a take-off speed
        // v_y = sqrt(2 g h) for a wanted height h; what the legs actually deliver, through their
        // strength and reach, is what the trunk gets. From the gather on, the trunk is a rigid
        // body: the push, the flight, when each foot touches down, the landing's compression and
        // the speed it costs all come from gravity and the contact forces.
        if it.leap && s.leap.is_none() && !flipping {
            let sp = flat(s.vel).length();
            let running = sp > 0.25 * top;
            let frac = (sp / top.max(1e-3)).min(1.0);
            // Higher with more speed and energy, lower when tired.
            let h = leg_len * if running { 0.45 + 0.35 * frac } else { 0.5 } * (0.75 + 0.5 * it.energy) * (1.0 - 0.4 * it.fatigue);
            let vy = (2.0 * gait::GRAVITY * h).sqrt();
            let (gather, land) = if running { (0.22, 0.32) } else { (0.4, 0.38) };
            s.leap = Some(Leap {
                t: 0.0,
                gather,
                land,
                running,
                vy,
                air: 2.0 * vy / gait::GRAVITY,
                vel: Vec3::ZERO,
                timed: !running,
                phase: LeapPhase::Wait,
                since: 0.0,
                aim: Vec3::ZERO,
                predicted: 0.0,
            });
            diag.events.push("leap:request".into());
        }
        // The extension's duration and the gather's window, and the trunk pitch the gather and
        // push ask for (positive raises the nose).
        let leap_te = |lp: &Leap| if lp.running { 0.08f32 } else { 0.14 };
        let mut leap_pitch = 0.0f32;
        let mut hand_back = false;
        if let Some(mut lp) = s.leap {
            lp.t += dt;
            lp.since += dt;
            let te = leap_te(&lp);
            let window = if lp.running { (te + 0.14).min(lp.gather) } else { lp.gather };
            let t0 = lp.gather - window;
            match lp.phase {
                LeapPhase::Wait if lp.timed && lp.t >= t0 && (s.dyn_trunk.is_some() || p.get("physics") < 0.5) => {
                    let rot = Quat::from_rotation_y(s.yaw);
                    let fwd = rot * Vec3::Z;
                    // A running jump keeps the run's speed; a hop goes a little way forward.
                    lp.aim = if lp.running { flat(s.vel) } else { flat(s.vel) + fwd * (0.8 * leg_len / lp.air) };
                    lp.phase = LeapPhase::Gather;
                    lp.since = 0.0;
                    diag.events.push("leap:gather".into());
                }
                // The push begins once a hind foot is down under the body with its leg compressed, so
                // there is a stroke to drive through; the other hind foot hurries to join it (or,
                // late, the push goes with whatever is down).
                LeapPhase::Gather
                    if (lp.since >= 0.04
                        && s.dyn_trunk.is_some_and(|d| {
                            rig.legs.iter().enumerate().any(|(i, l)| {
                                l.girdle == 0
                                    && s.legs[i].swing.is_none()
                                    && support_of(l, &s.legs[i], Quat::from_rotation_y(s.yaw), mass, leg_tau[i], ctx.terrain).extension(&d.st) <= 0.75
                            })
                        }))
                        || lp.t >= lp.gather + 0.15 =>
                {
                    // What can these supports deliver? Their vertical capacity, less the weight,
                    // over the time the legs can stay on the ground (the time to straighten at the
                    // speed the push will raise the hip), added to the present vertical speed. A
                    // push that cannot leave the ground with a useful flight is not attempted: the
                    // body recovers into the run instead.
                    if let Some(d) = s.dyn_trunk {
                        // Simulate the push ahead on a copy of the trunk, with the feet now down,
                        // the same controller and the same contact limits, until no leg can reach
                        // the ground: its vertical speed then is the prediction.
                        let mut st = d.st;
                        let rq = Quat::from_rotation_y(s.yaw);
                        let fwd_d = st.rot * Vec3::Z;
                        let heading = fwd_d.x.atan2(fwd_d.z);
                        let target = Target {
                            height: 0.0,
                            ground: 0.0,
                            vy: 0.0,
                            omega: 0.0,
                            zeta: 0.0,
                            drive: Some((lp.vy, 0.025)),
                            vel: lp.aim,
                            vel_tau: 0.12,
                            accel_max: 2.0 * p.get("accel") * top,
                            rot: (Quat::from_rotation_y(heading) * Quat::from_rotation_x(-0.16)).normalize(),
                            rot_omega: 12.0,
                            rot_zeta: 0.9,
                            angvel: Vec3::ZERO,
                            support_share: 1.0,
                        };
                        // A foot still swinging joins when its swing ends, at its planned footfall.
                        let arrive: Vec<Option<(f32, Vec3)>> = s
                            .legs
                            .iter()
                            .map(|ls| match ls.swing {
                                None => Some((0.0, ls.pos)),
                                Some(sw) if !sw.flight => Some((((1.0 - sw.t.max(0.0)) * sw.dur).max(0.0), sw.to)),
                                _ => None,
                            })
                            .collect();
                        let mut best = st.linvel.y;
                        for k in 0..15 {
                            let now = k as f32 * dt;
                            let sup: Vec<Support> = rig
                                .legs
                                .iter()
                                .enumerate()
                                .filter_map(|(i, l)| match arrive[i] {
                                    Some((at, pos)) if at <= now => Some(support_of(l, &LegState { pos, ..s.legs[i] }, rq, mass, leg_tau[i], ctx.terrain)),
                                    _ => None,
                                })
                                .filter(|sp| sp.reach_share(&st) > 0.0)
                                .collect();
                            if sup.is_empty() && !arrive.iter().flatten().any(|(at, _)| *at > now) {
                                break;
                            }
                            dyn_trunk::step(mass, &mut st, ctx.terrain, &sup, dt, |x| {
                                let (f, tau) = trunk_ctl::wrench(mass, x, &target);
                                trunk_ctl::allocate(x, &sup, f, tau, &trunk_ctl::Weights::even(0.4 * leg_len)).forces
                            });
                            if !sup.is_empty() {
                                best = best.max(st.linvel.y);
                            }
                        }
                        // The fastest the body rises while the feet still drive it: its take-off speed.
                        lp.predicted = best.max(0.0);
                    }
                    // The least take-off worth attempting: a flight of a few hundredths of a second.
                    // A push needs a foot on the ground: when the gather's time runs out with none
                    // down, the jump is not attempted.
                    let none_down = s.legs.iter().all(|ls| ls.swing.is_some());
                    if lp.predicted < MIN_TAKEOFF || none_down {
                        lp.phase = LeapPhase::Land;
                        diag.events.push("leap:infeasible".into());
                        // Animated locomotion carries on at once: there is no landing to recover
                        // from, and the gallop is the achievable movement (WG-4964).
                        if p.get("physics") < 0.5 {
                            lp.land = 0.0;
                        }
                    } else {
                        lp.phase = LeapPhase::Push;
                        diag.events.push("leap:push".into());
                    }
                    lp.since = 0.0;
                }
                // The landing is taken once the fall is stopped with a foot down, and at the latest
                // after `land` seconds; the gait then runs on from the body's actual state.
                LeapPhase::Land
                    if lp.since >= lp.land
                        || (lp.since >= 0.1
                            && s.dyn_trunk.map(|d| d.st.linvel.y > -0.15).unwrap_or(true)
                            && s.legs.iter().filter(|ls| ls.swing.is_none()).count() >= 2) =>
                {
                    hand_back = true
                }
                _ => {}
            }
            match lp.phase {
                LeapPhase::Gather => {
                    let w = ((lp.t - t0) / window).clamp(0.0, 1.0);
                    leap_pitch = lerp(-0.12 * smoothstep(0.0, 0.5, w), 0.16, smoothstep(0.6, 1.0, w));
                }
                LeapPhase::Push => leap_pitch = 0.16,
                _ => {}
            }
            s.leap = Some(lp);
        }
        let leap_phase = s.leap.map(|l| l.phase);
        let leap_flying = leap_phase == Some(LeapPhase::Air);
        let dynamic = s.dyn_trunk.is_some();
        let _airborne = flight.is_some() || leap_flying;

        // ---- locomotion: desired velocity and heading ----------------------
        let to_focus = it.focus.filter(|_| !flipping).map(|f| flat(f - s.pos));
        let mut want_vel = Vec3::ZERO;
        let mut want_yaw = s.yaw;
        let mut arrived = false;
        if let Some(target) = it.move_target.filter(|_| !flipping) {
            let d = flat(target - s.pos);
            let dist = d.length();
            if dist > it.standoff.max(0.01) {
                let dir = d / dist;
                let slow = smoothstep(0.0, 2.5 * leg_len, dist - it.standoff);
                let mut speed = it.speed.clamp(0.0, 1.0) * top * (0.22 + 0.78 * slow);
                match (it.face_focus, to_focus) {
                    (true, Some(tf)) if tf.length() > 1e-3 => {
                        want_yaw = tf.x.atan2(tf.z);
                        speed *= 0.6;
                    }
                    _ => {
                        want_yaw = dir.x.atan2(dir.z);
                        // Turn most of the way before committing to full speed.
                        let off = wrap_angle(want_yaw - s.yaw).abs();
                        speed *= 1.0 - 0.85 * smoothstep(0.5, 1.9, off);
                    }
                }
                want_vel = dir * speed;
            } else {
                arrived = true;
            }
        }
        if want_vel == Vec3::ZERO {
            // Standing: turn the body only when the neck would have to strain.
            if let Some(tf) = to_focus {
                if tf.length() > 0.05 && it.attention > 0.45 {
                    let off = wrap_angle(tf.x.atan2(tf.z) - s.yaw);
                    if off.abs() > 1.15 && !s.turning_to_focus {
                        s.turning_to_focus = true;
                        diag.events.push("turn_to_focus".into());
                    } else if off.abs() < 0.3 {
                        s.turning_to_focus = false;
                    }
                    if s.turning_to_focus {
                        want_yaw = s.yaw + off;
                    }
                } else {
                    s.turning_to_focus = false;
                }
            } else {
                s.turning_to_focus = false;
            }
        }
        let turn_max = p.get("turn_rate") * (0.45 + 0.5 * it.arousal);
        let yaw_err = wrap_angle(want_yaw - s.yaw);
        let yaw_rate_target = (yaw_err * 4.5).clamp(-turn_max, turn_max);
        // While the trunk is dynamic its heading and velocity are its own (set after the step).
        if !dynamic {
            s.yaw_rate += (yaw_rate_target - s.yaw_rate) * decay(0.09, dt);
            s.yaw = wrap_angle(s.yaw + s.yaw_rate * dt);
        }

        let accel = p.get("accel") * top;
        let dv = want_vel - s.vel;
        let braking = want_vel.length() < s.vel.length();
        let max_dv = accel * dt * if braking { 1.5 } else { 1.0 };
        if !dynamic {
            s.vel += dv.clamp_length_max(max_dv);
        }
        let mut blocked = false;
        let mut next = if dynamic { s.pos } else { s.pos + s.vel * dt };
        for (c, r) in ctx.obstacles {
            let d = flat(next - *c);
            let min = r + rig.body_radius * 0.8;
            let dist = d.length();
            if dist < min && dist > 1e-5 {
                let n = d / dist;
                next += n * (min - dist);
                let inward = s.vel.dot(n);
                if inward < 0.0 {
                    s.vel -= n * inward;
                }
                // The body is moved by its feet: an obstacle takes the inward part out of the
                // velocity it is asked for.
                let inward_want = want_vel.dot(n);
                if dynamic && inward_want < 0.0 {
                    want_vel -= n * inward_want;
                }
            }
        }
        if want_vel.length() > 0.05 * top && flat(next - s.pos).length() < 0.25 * want_vel.length() * dt && s.vel.length() < 0.3 * want_vel.length() {
            blocked = true;
        }
        s.pos = Vec3::new(next.x, s.pos.y, next.z);
        let speed = flat(s.vel).length();
        let speed_frac = (speed / top.max(1e-3)).min(1.5);
        let moving = speed > 0.03 * top || s.yaw_rate.abs() > 0.2;
        if moving {
            s.still_time = 0.0;
        } else {
            s.still_time += dt;
        }
        let raw_accel = (s.vel - s.prev_vel) / dt;
        s.accel_s += (raw_accel - s.accel_s) * decay(0.08, dt);
        s.prev_vel = s.vel;
        if flipping || s.leap.is_some() {
            s.exertion += (0.95 - s.exertion) * decay(0.15, dt);
        }
        s.exertion += ((speed_frac * speed_frac + 0.4 * (s.accel_s.length() / accel.max(1e-3)).min(1.0)).min(1.0) - s.exertion) * decay(0.6, dt);

        // ---- feet ----------------------------------------------------------
        let rot = Quat::from_rotation_y(s.yaw);
        let fwd = rot * Vec3::Z;
        let width = p.get("stance_width") * (1.0 + 0.18 * s.crouch.x);
        let home_of = |home: Vec3, yaw: f32, pos: Vec3| -> Vec3 {
            let q = Quat::from_rotation_y(yaw);
            let h = pos + q * Vec3::new(home.x * width, 0.0, home.z);
            Vec3::new(h.x, ctx.terrain.height(h.x, h.z), h.z)
        };
        // Gait from the Froude number of the travel speed (WG-4807): stride, cadence, duty,
        // footfall phases and the flight share all come from the body's leg length.
        let legs_info: Vec<(usize, f32)> = rig.legs.iter().map(|l| (l.girdle, l.side.sign())).collect();
        let reach_r = rig.legs.iter().map(|l| flat(l.home).length()).fold(0.0f32, f32::max);
        let foot_speed = speed.max(s.yaw_rate.abs() * reach_r);
        let bands = Bands {
            walk_trot: p.get("fr_walk"),
            trot_canter: p.get("fr_canter"),
            canter_gallop: p.get("fr_gallop"),
            blend: p.get("gait_blend"),
            hysteresis: p.get("gait_hysteresis"),
            duty_scale: p.get("duty_scale"),
            stride_scale: p.get("step_length"),
            max_stride_hz: p.get("max_stride_hz"),
        };
        // The Froude bands pick the gait over the creature's own speed range: when the readable
        // cadence limits the top speed below the Froude limit (small bodies), speeds are scaled
        // up for the gait choice so the body still passes walk, trot, canter and gallop on the
        // way to its top speed. Bodies limited by Froude alone are unaffected (scale 1).
        let froude_top = gait::top_speed(p.get("froude_max"), leg_len, p.get("top_speed"), f32::INFINITY);
        let gait_scale = (froude_top / top.max(1e-3)).max(1.0);
        // Outside a jump and its recovery the gait follows the measured speed; through them it
        // holds, then follows slowly downwards, so the landing's slowdown does not change gait.
        s.gait_hold = (s.gait_hold - dt).max(0.0);
        let gsp = match s.gait_speed {
            Some(g) if s.leap.is_some() => g,
            Some(g) if s.gait_hold > 0.0 => g + (speed - g) * decay(if speed > g { 0.05 } else { 0.5 }, dt),
            _ => speed,
        };
        s.gait_speed = Some(gsp);
        let gs = gait::sample(&legs_info, gsp * gait_scale, leg_len, foot_speed, &bands, s.gait_label);
        // A running jump pushes off with the hind legs, so it leaves the ground as the next
        // pair of hind stances ends: the extension is then a real push against the ground.
        // At least the compress and the extension fit before it; otherwise a stride later.
        if let Some(lp) = s.leap.as_mut().filter(|l| !l.timed) {
            lp.timed = true;
            let mut until: Vec<f32> = rig
                .legs
                .iter()
                .enumerate()
                .filter(|(_, l)| l.girdle == 0)
                .map(|(i, _)| {
                    let ph = (s.gait_phase - s.legs[i].offset.unwrap_or(gs.offsets[i])).rem_euclid(1.0);
                    (gs.duty - ph).rem_euclid(1.0) * gs.period
                })
                .collect();
            until.sort_by(f32::total_cmp);
            if let (Some(&a), Some(&b)) = (until.first(), until.last()) {
                let mut end = if b - a < 0.5 * gs.period { b } else { a };
                while end < 0.16 {
                    end += gs.period;
                }
                lp.gather = lp.t + end;
            }
        }
        s.gait_label = gs.label;
        let fast = gs.fast();
        let step_len = 0.5 * gs.stride.max(0.2 * leg_len);
        let step_h = p.get("step_height") * leg_len * (0.7 + 0.3 * speed_frac.min(1.0)) * (1.0 - 0.3 * it.fatigue) * (1.0 + 0.4 * fast);
        let dur = (p.get("step_time") * (1.0 - 0.42 * speed_frac.min(1.0)) * if moving { 1.0 } else { 1.3 }).clamp(0.09, 0.6);
        let n_legs = rig.legs.len();
        let mut homes = Vec::with_capacity(n_legs);
        let mut errs = Vec::with_capacity(n_legs);
        for (l, ls) in rig.legs.iter().zip(&s.legs) {
            let h = home_of(l.home, s.yaw, s.pos);
            // How far the foot is from where it should be. While travelling, a foot that
            // is ahead of its home is fine (it has just been placed there); only trailing
            // behind, or drifting sideways, calls for a step.
            let rel = flat(ls.pos - h);
            let err = if speed > 0.03 * top {
                let dir = flat(s.vel) / speed;
                let along = rel.dot(dir);
                let lateral = (rel - dir * along).length();
                (if along < 0.0 { -along } else { (along - step_len).max(0.0) }).max(lateral * 1.3)
            } else {
                rel.length()
            };
            errs.push(err);
            homes.push(h);
        }
        let landing = |l: &crate::rig::LegRig, vel: Vec3, yaw: f32, yaw_rate: f32, pos: Vec3| -> Vec3 {
            let h = home_of(l.home, yaw + yaw_rate * dur, pos + vel * dur);
            let sp = flat(vel).length();
            let lead = if sp > 1e-4 { flat(vel) / sp * (step_len * 0.5).min(sp * 0.2) } else { Vec3::ZERO };
            let t = h + lead;
            Vec3::new(t.x, ctx.terrain.height(t.x, t.z), t.z)
        };
        // Advance swings. A gait-clock swing lasts the rest of its foot's own cycle and touches
        // down when the clock wraps past its touch-down phase. The swing and the clock therefore
        // cannot drift apart when the speed changes, and the feet in the air follow the gait's
        // phases (WG-4807 second round: a swing that outlived its phase overlapped its neighbours).
        let g0 = s.gait_phase;
        let rhythm_on = moving && !flipping && !leap_flying;
        let dphi = if rhythm_on { dt / gs.period } else { 0.0 };
        // Each foot's offset follows the gait's while the foot is in the air, by at most
        // OFFSET_RATE cycles per cycle of the clock; standing still it takes the gait's value.
        const OFFSET_RATE: f32 = 0.6;
        const OFFSET_RATE_SWING: f32 = 0.15;
        let mut offs = vec![0.0f32; rig.legs.len()];
        for (i, ls) in s.legs.iter_mut().enumerate() {
            let target = gs.offsets[i];
            let cur = ls.offset.unwrap_or(target);
            // Most of a re-phase happens on the ground, where it only lengthens or shortens the
            // stance. In the air it would stretch the swing, and the foot would visibly float
            // through a gait change, so a swing takes only a small share.
            let rate = if ls.swing.is_some() { OFFSET_RATE_SWING } else { OFFSET_RATE };
            let next = if !rhythm_on {
                target
            } else {
                let d = (target - cur + 0.5).rem_euclid(1.0) - 0.5;
                cur + d.clamp(-rate * dphi, rate * dphi)
            };
            let next = next.rem_euclid(1.0);
            ls.offset = Some(next);
            offs[i] = next;
        }
        let dyn_st = s.dyn_trunk.map(|d| d.st);
        let leap_free = s.leap.is_none();
        let unsupported = s.legs.iter().all(|ls| ls.swing.is_some());
        let stance_t = gs.duty * gs.period;
        for (i, l) in rig.legs.iter().enumerate() {
            let ls = &mut s.legs[i];
            // The backflip poses every leg itself; a leap's flight legs are posed with the trunk
            // (below), but a leg reaching for the ground still swings.
            if flight.is_some() {
                continue;
            }
            if let Some(mut sw) = ls.swing.filter(|sw| !sw.flight) {
                let mut wrapped = false;
                let mut clocked = false;
                if sw.rhythm && rhythm_on {
                    sw.dur = ((1.0 - gs.duty) * gs.period).max(0.03);
                    let off = offs[i];
                    // A foot touches down when the clock wraps past its phase, but never before
                    // it has done half its swing (that was a one-tick twitch step).
                    let passed = (g0 + dphi - off).floor() > (g0 - off).floor();
                    wrapped = passed && sw.t >= 0.5;
                    if passed && !wrapped {
                        // The clock passed this foot's touch-down before half its swing was done.
                        // Left on the clock, its progress would freeze through the next swing
                        // window and the foot would hang in the air for a second stride. It
                        // finishes on its own timing instead and re-syncs when it lands.
                        sw.rhythm = false;
                    }
                    // The swing's progress is the foot's own phase through its swing window, so
                    // it reaches 1 exactly when the clock wraps to touch-down and the foot is
                    // never teleported onto its landing point. It never runs backwards. Outside
                    // the window (a swing that started early or overran) it runs on time.
                    let ph = (g0 + dphi - off).rem_euclid(1.0);
                    if wrapped {
                        sw.t = 1.0;
                        clocked = true;
                    } else if ph >= gs.duty {
                        let raw = ((ph - gs.duty) / (1.0 - gs.duty).max(1e-3)).clamp(0.0, 1.0);
                        let along = ((raw - sw.t0) / (1.0 - sw.t0).max(1e-3)).clamp(0.0, 1.0);
                        sw.t = sw.t.max(along);
                        clocked = true;
                    }
                }
                if !clocked {
                    sw.t += dt / sw.dur;
                }
                // A falling body with no foot down puts its feet down: once a running foot is past
                // the middle of its swing and the ground under its footfall is within its leg's
                // reach, it lands now,
                // where it should land now, instead of holding up in the air until the clock says.
                // The flight lasts as long as the body's own momentum carries it.
                if let Some(st) = dyn_st.filter(|st| moving && leap_free && unsupported && st.linvel.y < 0.0 && sw.t >= 0.5) {
                    let hip_m = ls.hip_m.unwrap_or(l.hip);
                    let now = plan_footfall(l, hip_m, &st, mass, ctx.terrain, 0.0, false, stance_t, want_vel, width);
                    let hip = st.pos + st.rot * (hip_m - mass.com);
                    if (hip - (now + l.ankle_off)).length() <= crate::capability::REACH * l.length {
                        sw.to = now;
                        sw.t = 1.0;
                    }
                } else if let Some(st) = dyn_st.filter(|st| matches!(leap_phase, Some(LeapPhase::Wait | LeapPhase::Gather)) && st.linvel.y < 0.0 && sw.t >= 0.5)
                {
                    // The same before a jump: the gather needs feet on the ground to push from, so
                    // a falling body puts them down at the footfalls the leap planned.
                    let hip = st.pos + st.rot * (ls.hip_m.unwrap_or(l.hip) - mass.com);
                    if (hip - (sw.to + l.ankle_off)).length() <= crate::capability::REACH * l.length {
                        sw.t = 1.0;
                    }
                }
                if sw.t < 0.72 && !moving {
                    let want = landing(l, s.vel, s.yaw, s.yaw_rate, s.pos);
                    sw.to += (want - sw.to) * decay(0.05, dt);
                }
                // A running foot is aimed, every tick of its swing, at where the body will really
                // be when it lands, so it touches down within reach whatever the flight did.
                if let Some(st) = dyn_st.filter(|_| moving && leap_free && sw.t < 0.85) {
                    let left = ((1.0 - sw.t.max(0.0)) * sw.dur).max(0.0);
                    sw.to = plan_footfall(l, ls.hip_m.unwrap_or(l.hip), &st, mass, ctx.terrain, left, unsupported, stance_t, want_vel, width);
                }
                if sw.t >= 1.0 || wrapped {
                    // A foot lands only where its leg reaches: a target beyond the posed hip's
                    // reach (the body outran the plan) is drawn back towards the hip along the
                    // ground, so the foot is planted where it touches, not short of the ground.
                    {
                        if let Some(hm) = ls.hip_m {
                            let hip = match dyn_st {
                                Some(st) => st.pos + st.rot * (hm - mass.com),
                                None => s.pos + Quat::from_rotation_y(s.yaw) * hm,
                            };
                            let reach = 0.97 * l.length;
                            let d = sw.to + l.ankle_off - hip;
                            if d.length() > reach {
                                let hy = (hip.y - sw.to.y - l.ankle_off.y).max(0.0);
                                let flat_d = Vec3::new(d.x, 0.0, d.z);
                                let along = (reach * reach - hy * hy).max(0.0).sqrt();
                                if flat_d.length() > along {
                                    let c = Vec3::new(hip.x, 0.0, hip.z) + flat_d.normalize_or_zero() * along - Vec3::new(l.ankle_off.x, 0.0, l.ankle_off.z);
                                    sw.to = Vec3::new(c.x, ctx.terrain.height(c.x, c.z), c.z);
                                }
                            }
                        }
                    }
                    ls.pos = sw.to;
                    ls.stance_time = 0.0;
                    ls.swing = None;
                    // A touch-down is phase 0 of this foot's cycle by definition: a foot that
                    // landed late (its swing ran on time past its slot) takes the clock's phase
                    // as its offset, so it does not find itself in its next swing window and lift
                    // again at once. The offset then eases back to the gait's during later swings.
                    if rhythm_on {
                        let now = (g0 + dphi).rem_euclid(1.0);
                        ls.offset = Some(now);
                        // The lift decision below reads the same offset this tick.
                        offs[i] = now;
                    }
                    diag.events.push(format!("plant:{}", l.id));
                } else {
                    if sw.t >= 0.0 {
                        let e = sw.t * sw.t * (3.0 - 2.0 * sw.t);
                        let ground = sw.from.lerp(sw.to, e);
                        // The foot leaves and meets the ground with no vertical speed, so
                        // there is no snap at lift-off or touch-down.
                        let lift = (std::f32::consts::PI * sw.t).sin();
                        let arc = lift * lift;
                        ls.pos = Vec3::new(ground.x, ground.y + step_h * arc, ground.z);
                    }
                    ls.swing = Some(sw);
                }
            }
        }
        // Decide which legs lift.
        if flipping || leap_flying {
            // Feet stay where they are through the wind-up and the landing.
        } else if matches!(leap_phase, Some(LeapPhase::Gather | LeapPhase::Push | LeapPhase::Land)) {
            // While the trunk is dynamic, a planted foot stays down while its leg can still push:
            // it leaves the ground when the leg has straightened past its reach (or, in the push,
            // when the push is over), not on the gait clock's schedule, which plans for the
            // kinematic trunk. In the gather and the push a leg that lifts joins the coming
            // flight; after the landing it swings forward to its next footfall. In the push, when
            // no foot is left down the trunk is in the air, at whatever speed the push gave it.
            if let (Some(lp), Some(d)) = (s.leap, s.dyn_trunk) {
                let root_d = Xf::new(d.st.pos - d.st.rot * mass.com, d.st.rot);
                let late = lp.phase == LeapPhase::Push && lp.t >= lp.gather + 0.12;
                let swing_dur = ((1.0 - gs.duty) * gs.period).max(0.08);
                // Footfalls from the body's actual motion: a foot touches down where its hip will be
                // when it lands, ahead of the hip by as much as lets the leg arrive at `ext` of its
                // length (where it is strong and not folded against its limits). A hind foot never
                // lands ahead of the centre of mass, so a hind push acts close beneath it.
                let q = Quat::from_rotation_y(s.yaw);
                let fwd_h = q * Vec3::Z;
                let _ = fwd_h;
                let place = |l: &crate::rig::LegRig, lead: f32, ext: f32| footfall(l, &d.st, mass, ctx.terrain, s.yaw, lead, ext);
                // The gather brings the hind feet in close, legs compressed, for the stroke of the
                // push; every other footfall lands with the leg nearly straight, where it is strong.
                let ext_of = |l: &crate::rig::LegRig| if lp.phase == LeapPhase::Gather && l.girdle == 0 { 0.62 } else { 0.8 };
                // The hind feet land together for the push: once one is down, the other hurries.
                let hind_down = rig.legs.iter().zip(&s.legs).any(|(l, ls)| l.girdle == 0 && ls.swing.is_none());
                if lp.phase == LeapPhase::Gather && hind_down {
                    for (l, ls) in rig.legs.iter().zip(s.legs.iter_mut()) {
                        if let Some(sw) = ls.swing.as_mut().filter(|sw| !sw.flight && l.girdle == 0 && sw.t >= 0.0) {
                            let left = (1.0 - sw.t) * sw.dur;
                            if left > 2.0 * dt {
                                sw.dur = (2.0 * dt / (1.0 - sw.t).max(1e-3)).max(dt);
                            }
                        }
                    }
                }
                if matches!(lp.phase, LeapPhase::Gather | LeapPhase::Land) {
                    for (l, ls) in rig.legs.iter().zip(s.legs.iter_mut()) {
                        if let Some(sw) = ls.swing.as_mut().filter(|sw| !sw.flight && sw.t < 0.8) {
                            let left = ((1.0 - sw.t.max(0.0)) * sw.dur).max(0.0);
                            sw.to = place(l, left, ext_of(l));
                        }
                    }
                }
                for (i, l) in rig.legs.iter().enumerate() {
                    if s.legs[i].swing.is_some() {
                        continue;
                    }
                    let sp = support_of(l, &s.legs[i], rot, mass, leg_tau[i], ctx.terrain);
                    if late || sp.reach_share(&d.st) <= 0.0 {
                        // A foot out of reach because its hip has risen (not because the body has
                        // passed it) reaches down and waits for the body to come to it.
                        let hip_w = sp.hip_world(&d.st);
                        let behind = flat(hip_w - s.legs[i].pos).dot(Quat::from_rotation_y(s.yaw) * Vec3::Z) > 0.3 * l.length;
                        if lp.phase == LeapPhase::Land && !behind && !late {
                            let from = root_d.inverse().point(s.legs[i].pos);
                            s.legs[i].swing = Some(Swing { from, to: from, t: 0.5, dur: 0.15, rhythm: false, t0: 0.0, flight: true });
                            diag.events.push(format!("reach:{}", l.id));
                        } else if matches!(lp.phase, LeapPhase::Gather | LeapPhase::Land) {
                            // Before the push and after the landing a leg that runs out of reach
                            // steps quickly to its next support, so the body is never left
                            // without feet because a clock said so.
                            let dur = swing_dur.min(0.12);
                            let to = place(l, dur, ext_of(l));
                            s.legs[i].swing = Some(Swing { from: s.legs[i].pos, to, t: 0.0, dur, rhythm: false, t0: 0.0, flight: false });
                            diag.events.push(format!("step:{}", l.id));
                        } else {
                            let from = root_d.inverse().point(s.legs[i].pos);
                            s.legs[i].swing = Some(Swing { from, to: from, t: 0.5, dur: lp.air, rhythm: false, t0: 0.0, flight: true });
                            diag.events.push(format!("liftoff:{}", l.id));
                        }
                    }
                }
                s.gait_phase = (s.gait_phase + dphi).fract();
                if lp.phase == LeapPhase::Push && s.legs.iter().all(|ls| ls.swing.is_some()) {
                    // Take-off. Every foot now in the air follows the trunk's flight.
                    for ls in s.legs.iter_mut() {
                        if let Some(sw) = ls.swing.as_mut().filter(|sw| !sw.flight) {
                            let from = root_d.inverse().point(ls.pos);
                            *sw = Swing { from, to: from, t: 0.5, dur: lp.air, rhythm: false, t0: 0.0, flight: true };
                        }
                    }
                    let mut lp = lp;
                    lp.vel = d.st.linvel;
                    // Paces the legs' flight poses only; a short or failed push still gets a
                    // readable tuck.
                    lp.air = (2.0 * d.st.linvel.y.max(0.0) / gait::GRAVITY).max(0.15);
                    lp.phase = LeapPhase::Air;
                    lp.since = 0.0;
                    s.leap = Some(lp);
                    diag.events.push("leap:takeoff".into());
                }
            }
        } else if moving {
            // One gait clock for all feet. A foot whose phase has reached its swing window
            // (after the duty fraction of the cycle) lifts now and lands at the next wrap, so
            // the stride, cadence and duty all follow the Froude gait. Feet may all be in the
            // air together (the flight of a canter, gallop or run), which the old rule that
            // kept half the feet down would forbid.
            s.gait_phase = (s.gait_phase + dphi).fract();
            // Feet that must be down, the lifting one included, before a walk lifts a foot.
            let walk_support = n_legs.min(3);
            for i in 0..n_legs {
                // A foot's phase runs from its touch-down (0) through its stance (below the duty
                // factor) and its swing (above it).
                let ph = (s.gait_phase - offs[i]).rem_euclid(1.0);
                // Over-reach guard: while the gait changes, the blended phases can hold a foot in
                // stance past its time, so it trails behind the hip and would be dragged. Such a
                // foot lifts now, on its own timing (not the clock's), and rejoins the rhythm.
                let l = &rig.legs[i];
                // How far the planted foot trails behind its hip. Feet land ahead of the hip on
                // purpose, so only trailing counts.
                let trailing = flat(homes[i] - s.legs[i].pos).dot(fwd);
                // In a walking gait it only lifts a foot while at least two others stay planted
                // (for a biped, the other foot), so a walk never loses its support.
                let planted_now = s.legs.iter().filter(|x| x.swing.is_none()).count();
                // A foot that has only just landed takes its weight first, so it never touches
                // down for a tick and lifts again.
                let settled = s.legs[i].stance_time >= 0.4 * gs.duty * gs.period;
                let overreach = settled && trailing > 0.5 * gait::MAX_STANCE_SWEEP * leg_len * 1.4 && (gs.duty < 0.5 || planted_now >= walk_support);
                let support_ok = gs.duty < 0.5 || planted_now >= walk_support;
                // The last foot holding the body up stays down while the body is still coming
                // down: a flight starts when the stance has turned the fall into a rise, so its
                // length is the body's to make, not the clock's.
                let falling = s.dyn_trunk.is_some_and(|d| d.st.linvel.y < 0.0);
                let support_ok = support_ok && !(planted_now <= 1 && falling);
                if s.legs[i].swing.is_none() && (ph >= gs.duty || overreach) && support_ok {
                    let rhythm = ph >= gs.duty;
                    let swing_dur = ((1.0 - gs.duty) * gs.period).max(0.03);
                    // Where the foot's home will be at touch-down, half way through its coming
                    // stance. The prediction is capped at a third of a second, so a turn cannot
                    // rotate the target far from the body when the cycle is long.
                    // The position is predicted over the whole time to mid-stance, or a fast
                    // foot lands behind its hip and is dragged at once (WG-4807).
                    let ahead = ((1.0 - ph) + 0.5 * gs.duty) * gs.period;
                    let t = home_of(l.home, s.yaw + s.yaw_rate * ahead.min(0.3), s.pos + s.vel * ahead.min(1.0));
                    let to = Vec3::new(t.x, ctx.terrain.height(t.x, t.z), t.z);
                    let t0 = if rhythm { ((ph - gs.duty) / (1.0 - gs.duty).max(1e-3)).clamp(0.0, 0.999) } else { 0.0 };
                    s.legs[i].swing = Some(Swing { from: s.legs[i].pos, to, t: 0.0, dur: swing_dur, rhythm, t0, flight: false });
                    diag.events.push(format!("step:{}", l.id));
                }
            }
        } else {
            // Standing: no rhythm. A foot steps only to square up the stance, one at a time.
            let swinging = s.legs.iter().filter(|l| l.swing.is_some()).count();
            if swinging == 0 {
                let settle = s.still_time > s.settle_delay;
                let thresh = if settle { leg_len * 0.07 } else { leg_len * 0.3 };
                let mut best: Option<usize> = None;
                for i in 0..n_legs {
                    if errs[i] > thresh && best.map(|b| errs[i] > errs[b]).unwrap_or(true) {
                        best = Some(i);
                    }
                }
                if let Some(i) = best {
                    let l = &rig.legs[i];
                    let to = home_of(l.home, s.yaw, s.pos);
                    // Unload first, so the weight visibly shifts before the foot lifts.
                    s.legs[i].swing = Some(Swing { from: s.legs[i].pos, to, t: -0.13 / dur, dur, rhythm: false, t0: 0.0, flight: false });
                    diag.events.push(format!("{}:{}", if settle { "settle_step" } else { "step" }, l.id));
                    if settle {
                        s.settle_delay = s.rng.range(0.25, 1.4);
                        s.still_time = 0.0;
                    }
                }
            }
        }

        // Reach (WG-4949): a planted foot whose leg the trunk has carried out of reach carries
        // nothing, whatever the gait's schedule says; it steps to where its hip is going.
        if !flipping && s.leap.is_none() {
            if let Some(d) = s.dyn_trunk {
                for (i, l) in rig.legs.iter().enumerate() {
                    if s.legs[i].swing.is_some() {
                        continue;
                    }
                    let sp = support_of(l, &s.legs[i], rot, mass, leg_tau[i], ctx.terrain);
                    if sp.reach_share(&d.st) <= 0.0 {
                        let dur_s = if moving { ((1.0 - gs.duty) * gs.period).clamp(0.08, 0.2) } else { 0.15 };
                        let to = footfall(l, &d.st, mass, ctx.terrain, s.yaw, dur_s, 0.8);
                        s.legs[i].swing = Some(Swing { from: s.legs[i].pos, to, t: 0.0, dur: dur_s, rhythm: false, t0: 0.0, flight: false });
                        diag.events.push(format!("reach_step:{}", l.id));
                    }
                }
                // Rear limit (WG-4959): in the reference gaits a foot leaves the ground once its
                // leg has swept back as far as the recorded dog's do, whatever the clock says.
                // A stance held longer drives the body on (a leg pushes along itself, and a foot
                // far behind the hip pushes forward), so a faster body would only sweep further
                // and speed up more; ending the stance at the leg's rear limit breaks that loop.
                // The foot rejoins its slot on the clock. The last foot holding a falling body up
                // stays down.
                if moving && gs.fast() > 0.0 {
                    let fwd_h = rot * Vec3::Z;
                    for (i, l) in rig.legs.iter().enumerate() {
                        if s.legs[i].swing.is_some() {
                            continue;
                        }
                        let others = s.legs.iter().enumerate().filter(|(j, o)| *j != i && o.swing.is_none()).count();
                        if others == 0 && d.st.linvel.y < 0.0 {
                            continue;
                        }
                        let sp = support_of(l, &s.legs[i], rot, mass, leg_tau[i], ctx.terrain);
                        let behind = -(s.legs[i].pos - sp.hip_world(&d.st)).dot(fwd_h) / l.length;
                        let limit = if l.girdle == 0 { REAR_LIMIT_HIND } else { REAR_LIMIT_FORE };
                        // Outside the reference the limit is the furthest a leg leans and still
                        // carries the body (about 40 degrees, as the running height allows).
                        if behind > limit * gs.reference + 0.6 * (1.0 - gs.reference) {
                            let dur_s = ((1.0 - gs.duty) * gs.period).max(0.05);
                            let to = plan_footfall(
                                l,
                                s.legs[i].hip_m.unwrap_or(l.hip),
                                &d.st,
                                mass,
                                ctx.terrain,
                                dur_s,
                                false,
                                gs.duty * gs.period,
                                want_vel,
                                width,
                            );
                            s.legs[i].swing = Some(Swing { from: s.legs[i].pos, to, t: 0.0, dur: dur_s, rhythm: true, t0: 0.0, flight: false });
                            diag.events.push(format!("rear_lift:{}", l.id));
                        }
                    }
                }
            }
        }

        // ---- body ----------------------------------------------------------
        let mut support = Vec3::ZERO;
        let mut support_n = 0.0;
        let mut home_mean = Vec3::ZERO;
        let mut ground_mean = 0.0;
        for (home, ls) in homes.iter().zip(&s.legs) {
            home_mean += *home;
            // A foot's share of the support fades out as it lifts and back in as it lands, so the
            // ground, the support and the weight shift change continuously (no step when a foot
            // leaves or meets the ground).
            let loaded = 1.0 - air_weight(ls);
            support += ls.pos * loaded;
            support_n += loaded;
            ground_mean += ls.pos.y * loaded;
        }
        // A small pull towards the terrain and the home point keeps the means defined when every
        // foot is in the air.
        const SUPPORT_EPS: f32 = 0.05;
        let ground_target = (ground_mean + SUPPORT_EPS * ctx.terrain.height(s.pos.x, s.pos.z)) / (support_n + SUPPORT_EPS);
        s.ground_y.step(ground_target, 5.0, 1.0, dt);
        s.pos.y = s.ground_y.x;
        if n_legs > 0 {
            home_mean /= n_legs as f32;
        }
        let support_c = (support + SUPPORT_EPS * home_mean) / (support_n + SUPPORT_EPS);
        let biped = rig.is_biped();
        let sway_k = p.get("sway") * if biped { 0.72 } else { 0.42 };
        // The shift towards the supporting feet is a walking body's: in the reference gaits the
        // supports change at every footfall, and a trunk chasing them would jolt at each one (the
        // physics check reads it as a force no foot gives); the reference carries the trunk there.
        let shift_w = flat(support_c - home_mean) * sway_k * (1.0 - gs.reference);
        let mut off = rot.inverse() * shift_w;
        // Slow involuntary drift while standing: aperiodic, low amplitude.
        let drift = p.get("idle_drift") * (1.0 - smoothstep(0.0, 0.3, speed_frac)) * leg_len;
        let ns = s.noise_seed;
        off.x += fbm1(ns, s.time * 0.13) * 0.11 * drift;
        off.z += fbm1(ns.wrapping_add(11), s.time * 0.09) * 0.08 * drift + s.lean.x * 0.22 * leg_len - startle * 0.2 * leg_len;
        s.body_off.step(off, 2.6 + 1.5 * speed_frac, 0.85, dt);

        // Trunk orientation: terrain under the feet, lean with acceleration and turning.
        let mut pitch = 0.0;
        let mut roll = 0.0;
        if n_legs >= 2 {
            let (mut f, mut fn_, mut b, mut bn, mut lft, mut ln, mut rgt, mut rn) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            let zc = rig.legs.iter().map(|l| l.home.z).sum::<f32>() / n_legs as f32;
            for (l, h) in rig.legs.iter().zip(&homes) {
                if l.home.z > zc + 1e-3 {
                    f += h.y;
                    fn_ += 1.0;
                } else {
                    b += h.y;
                    bn += 1.0;
                }
                if l.home.x > 0.0 {
                    lft += h.y;
                    ln += 1.0;
                } else {
                    rgt += h.y;
                    rn += 1.0;
                }
            }
            if fn_ > 0.0 && bn > 0.0 && rig.stance_length > 0.2 * leg_len {
                pitch += ((f / fn_ - b / bn) / rig.stance_length).atan();
            } else {
                let e = 0.08;
                let (a, c) = (s.pos + fwd * e, s.pos - fwd * e);
                pitch += ((ctx.terrain.height(a.x, a.z) - ctx.terrain.height(c.x, c.z)) / (2.0 * e)).atan() * 0.5;
            }
            if ln > 0.0 && rn > 0.0 && rig.stance_width > 1e-3 {
                roll += ((lft / ln - rgt / rn) / (rig.stance_width * width)).atan();
            }
        }
        // The end of the trunk whose leg is in the air sinks a little, so the back rocks
        // with the footfalls instead of gliding.
        {
            let (mut fore, mut hind) = (0.0f32, 0.0f32);
            for (i, l) in rig.legs.iter().enumerate() {
                if let Some(sw) = s.legs[i].swing {
                    if sw.t >= 0.0 {
                        let lift = (std::f32::consts::PI * sw.t).sin();
                        if l.girdle > 0 {
                            fore += lift;
                        } else {
                            hind += lift;
                        }
                    }
                }
            }
            if rig.stance_length > 0.2 * leg_len {
                pitch += (hind - fore) * 0.045 * p.get("bob") * (1.0 - gs.reference);
            }
        }
        // Canter and gallop: the trunk pitches through the stride as the recorded dog's does
        // (WG-4959).
        let ref_amp = (1.0 - s.ref_sink).clamp(0.0, 1.0);
        // The reference's pitch is already a smooth curve through the stride: it goes to the pose
        // (or to the dynamic trunk's target) directly, not through the posture spring, which would
        // lag and flatten a motion at the stride's own rate.
        let ref_pitch_now = gs.ref_curve(crate::reference::Curve::Pitch, s.gait_phase) * p.get("bob") * ref_amp;
        let lim = p.get("lean_into_motion");
        let a_fwd = s.accel_s.dot(fwd) / accel.max(1e-3);
        pitch += -a_fwd.clamp(-1.0, 1.0) * 0.085 * lim - s.lean.x * 0.13 - s.crouch.x * 0.05 + startle * 0.1;
        roll += -(s.yaw_rate * speed_frac).clamp(-2.0, 2.0) * 0.045 * lim;
        roll += fbm1(ns.wrapping_add(31), s.time * 0.1) * 0.035 * p.get("idle_drift") * (1.0 - speed_frac.min(1.0));
        // Roll with the lateral weight shift: the trunk tips slightly towards the loaded side.
        roll += -(s.body_off.x.x / leg_len.max(1e-3)).clamp(-1.0, 1.0) * 0.12;
        // The girdles roll with the lateral pair of the gallop stride.
        roll += gs.roll(s.gait_phase, 0.05 * p.get("lead_roll"));
        let spine_yaw = (s.yaw_rate * 0.11).clamp(-0.22, 0.22);
        // Spine flexion and extension through the canter and gallop stride (WG-4807): the
        // spine arches up in the flight and flexes as the feet take the load. Chest and
        // hips pitch in antiphase; the spine bones carry the bend between them.
        // In canter and gallop the flexion is the recorded dog's (WG-4959).
        let flex = gs.flex(s.gait_phase, 0.22 * p.get("spine_flex")) * (1.0 - gs.reference)
            + gs.ref_curve(crate::reference::Curve::Flex, s.gait_phase) * p.get("spine_flex");
        // The pelvis and the shoulders swing with the legs they carry: whichever foot of a
        // pair is further forward pulls its side of the girdle forward, and a lifted foot
        // lets its side drop. This is what makes a trunk look driven by its limbs.
        {
            let zc = if n_legs > 0 { rig.legs.iter().map(|l| l.home.z).sum::<f32>() / n_legs as f32 } else { 0.0 };
            let (mut hind, mut front, mut hind_lift) = (0.0f32, 0.0f32, 0.0f32);
            for (i, l) in rig.legs.iter().enumerate() {
                let rel = rot.inverse() * (s.legs[i].pos - homes[i]);
                let side = l.side.sign();
                let is_front = rig.stance_length > 0.2 * leg_len && l.home.z > zc;
                if is_front {
                    front += side * rel.z;
                } else {
                    hind += side * rel.z;
                    hind_lift += side * rel.y;
                }
            }
            let w = (rig.stance_width * width).max(0.03);
            let live = p.get("sway");
            s.gait_hips.step((-hind / w * 0.2 * live).clamp(-0.2, 0.2), 5.0, 0.8, dt);
            s.gait_chest.step((-front / w * 0.16 * live).clamp(-0.16, 0.16), 5.0, 0.8, dt);
            s.gait_roll.step((-hind_lift / w * 0.3 * live).clamp(-0.08, 0.08), 5.0, 0.8, dt);
        }
        pitch += flip_pitch;
        s.body_rot.step(Vec3::new(pitch, spine_yaw, roll), if flipping { 8.0 } else { 3.2 + 1.5 * speed_frac }, 0.85, dt);

        // ---- height: the trunk can be no higher than the planted legs can reach ----------
        // The limit uses the trunk pose the forward kinematics will apply below, the same
        // pitch (with the spine's flexion) and roll, so a planted foot is never asked to stand
        // beyond its reach. It is applied exactly. A part-correction left the excess to the leg
        // solver, which then slid the foot. Feet in the air do not limit the height; their share
        // fades in and out with the swing, so the limit changes continuously.
        let crouch_drop = (s.crouch.x * 0.26 + startle * 0.2 + 0.05 * it.fatigue + flip_crouch * 0.42) * leg_len;
        let body_q_reach = ypr(s.gait_hips.x, s.body_rot.x.x + ref_pitch_now - 0.5 * flex, s.body_rot.x.z + s.gait_roll.x);
        let bo = s.body_off.x;
        let mut ceiling = OPEN_CEILING;
        for (i, l) in rig.legs.iter().enumerate() {
            let hip_m = rig.body_center + body_q_reach * (skel.rest_world[l.parent].t - rig.body_center);
            let hip_h = s.pos + rot * (hip_m + bo);
            // A foot in the air counts at the place it will land, so the trunk is always held at
            // a height its next stance can reach and does not spring up through a flight and
            // snap down at touch-down.
            let foot = match s.legs[i].swing {
                Some(sw) if sw.t >= 0.0 => sw.to,
                _ => s.legs[i].pos,
            };
            let ankle = foot + rot * l.ankle_off;
            let horiz = flat(hip_h - ankle).length();
            let reach = 0.92 * l.length;
            let vmax = (reach * reach - horiz * horiz).max(0.0).sqrt();
            let c = ankle.y + vmax - (s.pos.y + hip_m.y + bo.y);
            ceiling = ceiling.min(c);
        }
        let limited = ceiling < 0.5 * OPEN_CEILING && !leap_flying;
        // The reach limit may lower the trunk only so far; a foot that would need more steps
        // instead (the over-reach rule), rather than the body flattening to the ground.
        let ceiling = if limited { ceiling.max(-MAX_REACH_DROP * leg_len) } else { ceiling };
        let bob = p.get("bob").clamp(0.0, 1.0);
        // Travelling legs stay a little more bent than standing ones.
        let mut y_target = -crouch_drop - 0.02 * leg_len * (speed_frac * 2.5).min(1.0);
        // Gait bounce: the ballistic arc of each flight, or the vault of a walk (WG-4807).
        y_target += gs.bob(s.gait_phase, leg_len, smoothstep(0.02, 0.2, speed_frac)) * (1.0 - gs.reference) * p.get("bob");
        if limited {
            y_target = lerp(y_target, y_target.min(ceiling), bob);
        }
        // In canter and gallop the hips rise and fall as the recorded dog's do (WG-4959). The
        // bounce hangs from its peak below the height the legs allow: the top of the stride is as
        // high as the feet reach, the rest of it lower, so the body runs on bent legs, as a dog
        // does, and no foot is asked to reach further than it can.
        let ref_bounce =
            (gs.ref_curve(crate::reference::Curve::Bounce, s.gait_phase) - gs.ref_peak(crate::reference::Curve::Bounce)) * leg_len * p.get("bob") * ref_amp;
        if dynamic {
            y_target += ref_bounce;
        }
        // The reference's hip-height curve is the hind hips' own, and it already holds the lift
        // the trunk's pitch and the pelvis's flexion give them: the body's drop is what is left
        // once the pitch and pelvis rotation (about the body centre) have moved the hind hips.
        let hip_lift = {
            let hind: Vec<Vec3> = rig.legs.iter().filter(|l| l.girdle == 0).map(|l| l.hip - rig.body_center).collect();
            if hind.is_empty() {
                0.0
            } else {
                let v = hind.iter().fold(Vec3::ZERO, |a, b| a + *b) / hind.len() as f32;
                let a = ref_pitch_now - 0.5 * gs.ref_curve(crate::reference::Curve::Flex, s.gait_phase) * p.get("spine_flex");
                (ypr(0.0, a, 0.0) * v).y - v.y
            }
        };
        s.ref_pose = if dynamic { [0.0, 0.0] } else { [ref_pitch_now, ref_bounce - hip_lift] };
        y_target += fbm1(ns.wrapping_add(23), s.time * 0.11) * 0.03 * drift;
        if !dynamic {
            s.body_y.step(y_target, if flipping { 7.0 } else { 4.2 + 2.0 * speed_frac }, 0.8, dt);
        }
        if limited && s.body_y.x > ceiling {
            s.body_y.x = ceiling;
            s.body_y.v = s.body_y.v.min(0.0);
        }
        // The reference's drop, added to the posed height, never lifts the body above what the
        // planted feet reach either.
        if limited && !dynamic {
            s.ref_pose[1] = s.ref_pose[1].min(ceiling - s.body_y.x);
        }

        // ---- the dynamic trunk (WG-4834) --------------------------------------------------
        // The planted feet that reach the ground are the supports. The controller asks each for
        // a force towards this phase's target; the physics limits and applies them, with gravity.
        // The kinematic springs above are then overwritten with the trunk's actual state, so the
        // rest of the pose (and the hand-back) follows the body rather than the plan.
        let mut root_dyn: Option<Xf> = None;
        let mut trunk_diag: Option<TrunkDiag> = None;
        if let Some(mut d) = s.dyn_trunk {
            let leap = s.leap;
            // The supports: planted feet whose soles are on the ground. A foot planted by the
            // plan but out of its posed leg's reach is not one: the physics gives it no force.
            let mut legs_on: Vec<usize> = Vec::new();
            let mut sup: Vec<Support> = Vec::new();
            for (i, l) in rig.legs.iter().enumerate() {
                let ls = &s.legs[i];
                if ls.swing.is_none() && ls.pos.y - ctx.terrain.height(ls.pos.x, ls.pos.z) < 0.01 {
                    legs_on.push(i);
                    sup.push(support_of(l, ls, rot, mass, leg_tau[i], ctx.terrain));
                }
            }
            let ground = ctx.terrain.height(d.st.pos.x, d.st.pos.z);
            // The centre of mass's height in the run, as the posture asks for it.
            let nominal = mass.com.y - crouch_drop - 0.02 * leg_len * (speed_frac * 2.5).min(1.0);
            let fwd_d = d.st.rot * Vec3::Z;
            let heading = fwd_d.x.atan2(fwd_d.z);
            let turn = wrap_angle(want_yaw - heading).clamp(-0.25, 0.25);
            let level = |pitch: f32, yaw: f32| (Quat::from_rotation_y(yaw) * Quat::from_rotation_x(-pitch)).normalize();
            // Ordinary locomotion: the posture's height (with the gait's bounce), the wanted
            // velocity within the body's acceleration, the heading turning at the wanted rate, and
            // the posture's pitch and roll. These are requests; the feet deliver what they can.
            let mut target = Target {
                height: mass.com.y + y_target,
                ground,
                vy: 0.0,
                omega: 12.0,
                zeta: 0.85,
                drive: None,
                vel: want_vel,
                vel_tau: 0.3,
                accel_max: accel,
                rot: (Quat::from_rotation_y(heading + turn) * Quat::from_rotation_x(-(pitch + ref_pitch_now)) * Quat::from_rotation_z(roll)).normalize(),
                rot_omega: 9.0,
                rot_zeta: 0.9,
                angvel: Vec3::Y * yaw_rate_target,
                support_share: if moving { gs.support_share() } else { 1.0 },
            };
            // The reference's bounce and pitch are motion, not poses: the target moves with them,
            // so the controller asks for their rates too rather than resisting them (WG-4959).
            if moving {
                use crate::reference::Curve;
                target.vy = gs.ref_rate(Curve::Bounce, s.gait_phase) * leg_len * p.get("bob") * ref_amp;
                let rate = gs.ref_rate(Curve::Pitch, s.gait_phase) * p.get("bob") * ref_amp;
                target.angvel += Quat::from_rotation_y(heading) * Vec3::new(-rate, 0.0, 0.0);
            }
            // Running height: a stance foot sweeps back under its hip by the speed times the
            // stance time, and the leg must reach the whole sweep, so the faster the run the lower
            // the hips go. Each leg's hip height then follows from its own length (WG-4949).
            if moving {
                // The footfall must also reach the braking offset the speed error asks for (see
                // `plan_footfall`): a body running faster than it wants runs lower, so its feet can
                // land far enough ahead to slow it.
                let v = flat(d.st.linvel).length();
                let over = (v - flat(want_vel).length()).max(0.0);
                // A leg leaning further than about 40 degrees from upright carries little across
                // itself, so the sweep it is asked to reach is held to that, and the hips never go
                // lower than it needs: running lower than that would trade the body's support for
                // braking it cannot use.
                for l in &rig.legs {
                    let k = (0.8 * l.length / gait::GRAVITY).sqrt();
                    let reach = 0.9 * l.length;
                    let half = ((0.5 * v * gs.duty * gs.period + (k * over).min(0.3 * l.length)) / 0.9).min(0.66 * reach);
                    let hip_h = (reach * reach - half * half).sqrt() + l.ankle_off.y;
                    target.height = target.height.min(mass.com.y + (hip_h - l.hip.y));
                }
            }
            let mut lever = 0.5 * leg_len;
            if let Some(lp) = leap {
                let te = leap_te(&lp);
                target.height = nominal;
                target.omega = 16.0;
                target.zeta = 0.9;
                target.vel = lp.aim;
                target.vel_tau = 0.12;
                target.accel_max = 2.0 * accel;
                target.rot = level(leap_pitch, heading);
                target.rot_omega = 12.0;
                target.angvel = Vec3::ZERO;
                match lp.phase {
                    LeapPhase::Wait => {
                        target.height = mass.com.y + y_target;
                        target.vel = want_vel;
                        target.rot = level(pitch, heading + turn);
                    }
                    LeapPhase::Gather => {
                        // The angular momentum budget. The hind hips sit behind the centre of
                        // mass, and a push from them cannot be aimed through it without driving the
                        // body forward, so the push will turn the body nose-down. The fore feet bank
                        // the opposite turn first: the gather asks them for the nose-up pitch rate
                        // that the push's expected angular impulse will cancel.
                        let hind_z = rig.legs.iter().filter(|l| l.girdle == 0).map(|l| l.hip.z).sum::<f32>()
                            / rig.legs.iter().filter(|l| l.girdle == 0).count().max(1) as f32;
                        let arm = (mass.com.z - hind_z).max(0.0);
                        let impulse = mass.mass * (lp.vy - d.st.linvel.y.min(0.0));
                        let ipitch = mass.inertia.x_axis.x.max(1e-4);
                        let rate = (0.5 * impulse * arm / ipitch).min(5.0);
                        target.angvel = Quat::from_rotation_y(heading) * Vec3::new(-rate, 0.0, 0.0);
                        target.rot_omega = 3.0;
                        target.rot_zeta = 2.0;
                        if !lp.running {
                            target.height = nominal - 0.5 * lp.vy * te - 0.12 * leg_len;
                        }
                    }
                    LeapPhase::Push => target.drive = Some((lp.vy, 0.025)),
                    LeapPhase::Land => {
                        // Take the landing and run on: back to the running height, level, at the
                        // speed the intent wants.
                        target.omega = 12.0;
                        target.zeta = 0.75;
                        target.vel = want_vel;
                        target.vel_tau = 0.3;
                        target.accel_max = accel;
                        target.rot = level(0.0, heading + turn);
                        target.rot_omega = 9.0;
                    }
                    LeapPhase::Air => {}
                }
                // How torque errors weigh against force errors when the feet cannot satisfy both.
                lever = match lp.phase {
                    LeapPhase::Land => 1.5 * leg_len,
                    // The push trades a little nose-down turn (which the gather's banked nose-up
                    // turn cancels) for not driving the body forward: a hind push aimed through the
                    // centre of mass would add speed the landing then has to absorb.
                    LeapPhase::Push => 0.4 * leg_len,
                    _ => 0.5 * leg_len,
                };
            }
            // No support stands the body higher than its legs reach.
            if target.drive.is_none() {
                if let Some(h) = trunk_ctl::reach_height(&d.st, ground, &sup, crate::capability::REACH) {
                    target.height = target.height.min(h);
                }
            }
            let (want_f, want_t) = trunk_ctl::wrench(mass, &d.st, &target);
            // When the feet cannot do everything, holding the body up comes before driving it on:
            // horizontal force weighs less than vertical, so a body at the limit of its legs stops
            // accelerating rather than sinking. The push keeps its own priorities.
            let weights = if leap.is_some_and(|lp| matches!(lp.phase, LeapPhase::Push | LeapPhase::Gather)) {
                trunk_ctl::Weights::even(lever)
            } else {
                trunk_ctl::Weights { force: Vec3::new(0.6, 1.0, 0.6), lever }
            };
            let alloc = trunk_ctl::allocate(&d.st, &sup, want_f, want_t, &weights);
            // Whether the legs carry the reference's bounce: a body that sinks well below the
            // height its stride asks for has asked too much of them, and takes less of it.
            if moving && leap.is_none() && gs.reference > 0.0 {
                let short = ((target.height - (d.st.pos.y - ground)) / leg_len).max(0.0);
                s.ref_err += (short - s.ref_err) * decay(0.15, dt);
                s.ref_sink = if s.ref_err > 0.08 { s.ref_sink + 1.5 * dt } else { s.ref_sink - 0.1 * dt }.clamp(0.0, 0.9);
            }
            let req = alloc.forces.clone();
            let res = dyn_trunk::step(mass, &mut d.st, ctx.terrain, &sup, dt, |_| req.clone());
            // The trunk's state back into the motor's frames: heading and locomotion point,
            // velocity, and the body springs (height, pitch and roll against the heading).
            let st = d.st;
            let fwd_w = st.rot * Vec3::Z;
            s.yaw = fwd_w.x.atan2(fwd_w.z);
            let rq = Quat::from_rotation_y(s.yaw);
            let rd = Xf::new(st.pos - st.rot * mass.com, st.rot);
            let centre = rd.point(rig.body_center);
            let lp_pos = centre - rq * (rig.body_center + d.hoff);
            s.pos.x = lp_pos.x;
            s.pos.z = lp_pos.z;
            s.vel = flat(st.linvel);
            s.yaw_rate = st.angvel.y;
            let bq = (rq.inverse() * st.rot).normalize();
            let (_, ex, ez) = bq.to_euler(thrum_core::glam::EulerRot::YXZ);
            let wb = rq.inverse() * st.angvel;
            s.body_rot.x = Vec3::new(-ex, 0.0, ez);
            s.body_rot.v = Vec3::new(-wb.x, 0.0, wb.z);
            s.body_y.x = centre.y - s.pos.y - rig.body_center.y;
            s.body_y.v = st.linvel.y;
            s.body_off.x = d.hoff;
            s.body_off.v = Vec3::ZERO;
            s.dyn_trunk = Some(d);
            root_dyn = Some(rd);
            // Diagnostics, per leg in rig order.
            let n = rig.legs.len();
            let (mut force, mut impulse, mut requested) = (vec![Vec3::ZERO; n], vec![Vec3::ZERO; n], vec![Vec3::ZERO; n]);
            for (k, &i) in legs_on.iter().enumerate() {
                force[i] = res.force[k];
                impulse[i] = res.impulse[k];
                requested[i] = res.requested[k];
            }
            let fy: f32 = res.force.iter().map(|f| f.y.max(0.0)).sum();
            let cop = (fy > 1e-3).then(|| sup.iter().zip(&res.force).map(|(sp, f)| sp.foot * f.y.max(0.0)).fold(Vec3::ZERO, |a, b| a + b) / fy);
            let feet: Vec<Vec3> = sup.iter().map(|sp| sp.foot).collect();
            let (ke_lin, ke_rot) = st.kinetic(mass);
            trunk_diag = Some(TrunkDiag {
                phase: leap.map(|lp| lp.phase.name()).unwrap_or("locomotion").into(),
                mass: mass.mass,
                mass_source: mass.source.into(),
                com: st.pos,
                linvel: st.linvel,
                angvel: st.angvel,
                angvel_body: Vec3::new(-wb.x, wb.y, wb.z),
                force,
                impulse,
                requested,
                ke_lin,
                ke_rot,
                pe: mass.mass * gait::GRAVITY * st.pos.y,
                work: res.work,
                cop,
                balance_margin: if feet.is_empty() { f32::NEG_INFINITY } else { support_margin(&feet, st.pos) },
                inertia: Vec3::new(mass.inertia.x_axis.x, mass.inertia.y_axis.y, mass.inertia.z_axis.z),
                body_impulse: res.body_impulse,
                net_force: res.impulse.iter().fold(Vec3::ZERO, |a, b| a + *b) / dt + res.body_impulse / dt - Vec3::Y * mass.weight(),
                ang_momentum: st.angular_momentum(mass),
                saturation: {
                    let mut v = vec![0.0; n];
                    for (k, &i) in legs_on.iter().enumerate() {
                        v[i] = res.usage[k];
                    }
                    v
                },
                requested_vy: leap.map(|lp| lp.vy).unwrap_or(0.0),
                predicted_vy: leap.map(|lp| lp.predicted).unwrap_or(0.0),
                binding: alloc.binding(&legs_on.iter().map(|&i| rig.legs[i].id.clone()).collect::<Vec<_>>()),
                deficit_force: alloc.deficit().0,
                deficit_torque: alloc.deficit().1,
                want_yaw,
                want_pitch: {
                    let tf = target.rot * Vec3::Z;
                    let tq = (Quat::from_rotation_y(tf.x.atan2(tf.z)).inverse() * target.rot).normalize();
                    -tq.to_euler(thrum_core::glam::EulerRot::YXZ).1
                },
                want_vel: target.vel,
                want_height: target.height,
                slip: {
                    let mut v = vec![0.0; n];
                    for (k, &i) in legs_on.iter().enumerate() {
                        v[i] = res.slip[k];
                    }
                    v
                },
                extension: rig
                    .legs
                    .iter()
                    .zip(&s.legs)
                    .enumerate()
                    .map(|(i, (l, ls))| support_of(l, ls, rot, mass, leg_tau[i], ctx.terrain).extension(&st))
                    .collect(),
                com_model: mass.com,
                leg_capacity: {
                    let mut c = vec![0.0; n];
                    for (k, &i) in legs_on.iter().enumerate() {
                        c[i] = sup[k].axial_capacity(&st);
                    }
                    c
                },
            });
        }

        // ---- breathing -----------------------------------------------------
        let rate_target = p.get("breath_rate") * (1.0 + 1.3 * it.arousal + 1.6 * s.exertion + 0.6 * it.fear) * (1.0 - 0.25 * it.fatigue);
        s.breath_rate += (rate_target - s.breath_rate) * decay(1.2, dt);
        let before = s.breath_phase;
        s.breath_phase += s.breath_rate * dt;
        if s.breath_phase >= 1.0 {
            s.breath_phase -= 1.0;
            // Each breath differs a little; now and then a deep one.
            s.breath_depth = if s.rng.f32() < 0.07 + 0.1 * it.fatigue { s.rng.range(1.5, 2.0) } else { s.rng.range(0.8, 1.15) };
        }
        let _ = before;
        let ph = s.breath_phase;
        // Inhale over 40% of the cycle, exhale over 45%, rest for the remainder.
        let breath_wave = if ph < 0.4 {
            smoothstep(0.0, 0.4, ph)
        } else if ph < 0.85 {
            1.0 - smoothstep(0.4, 0.85, ph)
        } else {
            0.0
        };
        let breath = breath_wave * s.breath_depth * p.get("breath_depth") * (0.7 + 0.7 * s.exertion + 0.3 * it.arousal);
        diag.breath = breath;

        // ---- head and gaze -------------------------------------------------
        // Brow springs must match the face bones (a restored snapshot may not carry them).
        s.brows.resize(rig.face.len(), Spring1::default());
        let mut root = Xf::new(s.pos, rot);
        if let Some(u) = flight {
            // Turn slower at take-off and landing, faster while tucked.
            let turn = lerp(u, u * u * (3.0 - 2.0 * u), 0.6);
            let q = (rot * Quat::from_rotation_x(-std::f32::consts::TAU * turn)).normalize();
            let centre = rig.body_center + s.body_off.x + Vec3::Y * s.body_y.x;
            let pivot = s.pos + rot * centre;
            root = Xf::new(pivot + Vec3::Y * (4.0 * flip_h * u * (1.0 - u)) - q * centre, q);
            // Legs: from where they left the ground to where they will land, stretched out
            // in between: the front legs reach forward, the hind legs kick back, both splayed
            // a little, and they gather under the body again for the landing.
            let e = u * u * (3.0 - 2.0 * u);
            let spread = smoothstep(0.0, 0.22, u) * (1.0 - smoothstep(0.62, 0.92, u));
            for (l, ls) in rig.legs.iter().zip(s.legs.iter_mut()) {
                if let Some(sw) = ls.swing {
                    let under = sw.from.lerp(sw.to, e) + l.ankle_off;
                    let reach = if l.girdle > 0 { 1.0 } else { -1.0 };
                    let dir = Vec3::new(l.side.sign() * 0.3, -0.45, reach * 0.85).normalize();
                    let out = l.hip + dir * (0.95 * l.length);
                    let ankle = under.lerp(out, spread);
                    ls.pos = root.point(ankle) - rot * l.ankle_off;
                }
            }
        }
        if let Some(rd) = root_dyn {
            root = rd;
        }
        // A jump's flight legs: keyed in the trunk's frame, so they move with the body as it
        // turns in the air. The fore legs fold up under the chest after the push and then reach
        // forward and down for the ground; the hind legs stay stretched back from the drive, then
        // fold forward under the body. A foot that meets the ground plants there: when the feet
        // touch down follows from the trunk's flight, not from a clock.
        if let Some(mut lp) = s.leap.filter(|l| matches!(l.phase, LeapPhase::Air | LeapPhase::Land)) {
            // Once the trunk is coming down, the legs reach for the ground whatever the clock.
            let falling = s.dyn_trunk.map(|d| d.st.linvel.y < -0.2).unwrap_or(false);
            let u = if lp.phase == LeapPhase::Air { (lp.since / lp.air.max(0.05)).clamp(0.0, 1.0) } else { 1.0 };
            let u = if falling { u.max(0.72) } else { u };
            let mut first_plant = false;
            // A flight that has run past its expected length, or a body already resting on the
            // ground, means the feet must find the ground wherever it is: each flight leg swings
            // straight down to the ground under it.
            let overdue =
                lp.phase == LeapPhase::Air && (lp.since > lp.air + 0.08 || trunk_diag.as_ref().map(|t| t.body_impulse.length() > 0.5).unwrap_or(false));
            if overdue {
                for ls in s.legs.iter_mut() {
                    if matches!(ls.swing, Some(sw) if sw.flight) {
                        let to = Vec3::new(ls.pos.x, ctx.terrain.height(ls.pos.x, ls.pos.z), ls.pos.z);
                        ls.swing = Some(Swing { from: ls.pos, to, t: 0.0, dur: 0.08, rhythm: false, t0: 0.0, flight: false });
                    }
                }
            }
            // A foot down by any route (a flight leg meeting the ground, or a reaching swing
            // planting) is the landing.
            first_plant |= lp.phase == LeapPhase::Air && s.legs.iter().any(|ls| ls.swing.is_none());
            for (i, l) in rig.legs.iter().enumerate() {
                let Some(sw) = s.legs[i].swing.filter(|sw| sw.flight) else { continue };
                let ll = l.length;
                let start = sw.from + l.ankle_off;
                let at = |y: f32, z: f32| l.hip + Vec3::new(0.0, y * ll, z * ll);
                // The landing poses keep the legs a little bent (about 0.85 of their length), so a
                // leg meets the ground with strength left to take the body.
                let keys: [(f32, Vec3); 4] = if l.girdle > 0 {
                    [(0.0, start), (0.3, at(-0.45, 0.15)), (0.7, at(-0.78, 0.32)), (1.0, at(-0.8, 0.26))]
                } else {
                    [(0.0, start), (0.22, at(-0.78, -0.5)), (0.62, at(-0.55, 0.05)), (1.0, at(-0.78, 0.2))]
                };
                let mut p = root.point(keyed(&keys, u)) - rot * l.ankle_off;
                // Landing preparation: once the body is coming down, each leg reaches for the
                // ground where its hip will be at touch-down (predicted from the flight), at a
                // strong bend, blending in as the touch-down nears.
                if let Some(d) = s.dyn_trunk.filter(|d| d.st.linvel.y < 0.0) {
                    let g0 = ctx.terrain.height(d.st.pos.x, d.st.pos.z);
                    let land_h = mass.com.y * 0.9;
                    let ttd = time_to_fall(d.st.pos.y - g0, d.st.linvel.y, land_h);
                    let goal = footfall(l, &d.st, mass, ctx.terrain, s.yaw, ttd, 0.85);
                    // The goal as a sole position that far above the ground as the body is above
                    // its landing height now, so the foot meets the ground as the body arrives.
                    let lift = (d.st.pos.y - g0 - land_h).max(0.0);
                    let w = 1.0 - smoothstep(0.0, 0.25, ttd);
                    p = p.lerp(goal + Vec3::Y * lift, w.max(0.5));
                }
                let g = ctx.terrain.height(p.x, p.z);
                let descending = s.dyn_trunk.map(|d| d.st.linvel.y < 0.0).unwrap_or(true);
                // A foot meets the ground only where its leg can reach: a target beyond reach is not
                // a support, however low it is.
                let reachable = s
                    .dyn_trunk
                    .map(|d| support_of(l, &LegState { pos: Vec3::new(p.x, g, p.z), ..s.legs[i] }, rot, mass, leg_tau[i], ctx.terrain).extension(&d.st) < 1.0)
                    .unwrap_or(true);
                let ls = &mut s.legs[i];
                if p.y <= g && reachable && (descending || lp.phase == LeapPhase::Land) && u > 0.3 {
                    ls.pos = Vec3::new(p.x, g, p.z);
                    ls.swing = None;
                    ls.stance_time = 0.0;
                    diag.events.push(format!("plant:{}", l.id));
                    first_plant |= lp.phase == LeapPhase::Air;
                } else {
                    ls.pos = p;
                }
            }
            if first_plant {
                // Touch-down. The gait clock is re-phased to the first fore foot down, so the fore
                // feet are in step with the gallop and lift on time; the hind feet, still in the
                // air, swing under the hips to land just after.
                let fore: Vec<(usize, f32)> = rig
                    .legs
                    .iter()
                    .enumerate()
                    .filter(|(i, l)| l.girdle > 0 && s.legs[*i].swing.is_none())
                    .map(|(i, _)| (i, s.legs[i].offset.unwrap_or(0.0)))
                    .collect();
                if let Some(&(_, o)) = fore.first() {
                    s.gait_phase = o;
                    for (j, l) in rig.legs.iter().enumerate() {
                        if l.girdle > 0 && j != fore[0].0 && (o - s.legs[j].offset.unwrap_or(o)).rem_euclid(1.0) > 0.12 {
                            s.legs[j].offset = Some(o);
                        }
                    }
                }
                let q = Quat::from_rotation_y(s.yaw);
                for (l, ls) in rig.legs.iter().zip(s.legs.iter_mut()) {
                    if l.girdle == 0 && matches!(ls.swing, Some(sw) if sw.flight) {
                        // Under the centre of mass when the foot comes down, by the trunk's own
                        // velocity, a little behind it.
                        let c = s.dyn_trunk.map(|d| d.st.pos + flat(d.st.linvel) * 0.12).unwrap_or(s.pos + s.vel * 0.12);
                        let h = c + q * Vec3::new(l.home.x, 0.0, -0.15 * leg_len);
                        let to = Vec3::new(h.x, ctx.terrain.height(h.x, h.z), h.z);
                        ls.swing = Some(Swing { from: ls.pos, to, t: 0.0, dur: 0.12, rhythm: false, t0: 0.0, flight: false });
                    }
                }
                lp.phase = LeapPhase::Land;
                lp.since = 0.0;
                s.leap = Some(lp);
                diag.events.push("leap:landing".into());
            } else if lp.phase == LeapPhase::Land && lp.since > 0.1 {
                // A fore foot still reaching for the ground swings down to it.
                let q = Quat::from_rotation_y(s.yaw);
                for (l, ls) in rig.legs.iter().zip(s.legs.iter_mut()) {
                    if matches!(ls.swing, Some(sw) if sw.flight) {
                        let h = s.pos + q * Vec3::new(l.home.x, 0.0, l.home.z) + s.vel * 0.1;
                        let to = Vec3::new(h.x, ctx.terrain.height(h.x, h.z), h.z);
                        ls.swing = Some(Swing { from: ls.pos, to, t: 0.0, dur: 0.1, rhythm: false, t0: 0.0, flight: false });
                    }
                }
            }
        }
        let (body_q, body_shift) = if root_dyn.is_some() {
            // The physical trunk carries the body's orientation and place; the pelvis keeps its
            // articulation against it: the sway and roll the hind legs give it and its half of the
            // spine's flexion through the stride (the spine bones carry the other half to the
            // chest). Without it the hindquarters ride the trunk rigidly.
            (ypr(s.gait_hips.x, -0.5 * flex, s.gait_roll.x), Vec3::ZERO)
        } else {
            (
                ypr(s.gait_hips.x, s.body_rot.x.x + s.ref_pose[0] - 0.5 * flex, s.body_rot.x.z + s.gait_roll.x),
                s.body_off.x + Vec3::Y * (s.body_y.x + s.ref_pose[1]),
            )
        };
        let eye_m = rig.body_center + body_q * (rig.eye_center - rig.body_center) + body_shift;
        let eye_w = root.point(eye_m);
        let focus_m = it.focus.map(|f| root.inverse().point(f) - eye_m);
        let (mut gaze_yaw, mut gaze_pitch) = (0.0, 0.0);
        if let Some(d) = focus_m {
            if d.length() > 1e-3 {
                gaze_yaw = d.x.atan2(d.z);
                gaze_pitch = d.y.atan2((d.x * d.x + d.z * d.z).sqrt());
            }
        }
        let engage = if focus_m.is_some() && !flipping { 0.45 + 0.55 * it.attention } else { 0.0 };
        gaze_yaw *= engage;
        gaze_pitch *= engage;
        if it.focus_id != s.last_focus {
            if it.focus_id.is_some() && it.attention > 0.4 {
                // A new thing to look at: a small inquisitive head tilt, and often a blink.
                s.tilt_target = if s.rng.f32() < 0.5 { 1.0 } else { -1.0 } * s.rng.range(0.08, 0.2) * (0.4 + it.attention) * (1.0 - it.fear);
                if s.rng.f32() < 0.6 {
                    s.blink_t = s.blink_t.min(0.06);
                }
            }
            s.last_focus = it.focus_id.clone();
        }
        s.tilt_target *= 1.0 - decay(1.8, dt);
        let share = p.get("head_share");
        let eye_part = (gaze_yaw * (1.0 - share)).clamp(-0.42, 0.42);
        let head_yaw_t = (gaze_yaw - eye_part).clamp(-1.3, 1.3);
        let eye_part_p = (gaze_pitch * (1.0 - share)).clamp(-0.3, 0.3);
        let mut head_pitch_t = (gaze_pitch - eye_part_p).clamp(-0.75, 0.75);
        // Head counter-motion: the head stays level against the spine's stride motion.
        head_pitch_t -= 0.5 * flex * p.get("head_counter");
        // The head nods with the vertical motion of the trunk and stays level against its pitch.
        head_pitch_t += s.head_height.x * 0.3 - 0.22 * it.fatigue - 0.5 * s.body_rot.x.x + startle * 0.2 - (s.body_y.v * 1.4).clamp(-0.12, 0.12);
        // Sniffing gate, shared with the muzzle; zero when not investigating.
        let mut sniff_gate = 0.0f32;
        if it.kind == IntentKind::Investigate {
            // Sniffing: short irregular bursts of quick small nods.
            let gate = smoothstep(0.1, 0.5, fbm1(ns.wrapping_add(41), s.time * 0.9));
            sniff_gate = gate;
            s.sniff += dt * 6.5 * std::f32::consts::TAU;
            head_pitch_t += s.sniff.sin() * 0.035 * gate;
        }
        let hf = p.get("head_speed") * (0.55 + 1.0 * it.arousal) * (1.0 - 0.3 * it.fatigue);
        s.head_yaw.step(head_yaw_t, hf, 0.82, dt);
        s.head_pitch.step(head_pitch_t, hf, 0.82, dt);
        s.head_roll.step(s.tilt_target - 0.6 * s.body_rot.x.z, hf * 0.8, 0.8, dt);

        // ---- assemble the pose (forward kinematics for everything but legs) ---
        let nb = skel.bones.len();
        let mut delta = vec![Quat::IDENTITY; nb];
        let mut shift = vec![Vec3::ZERO; nb];
        // The spine's turn, counter-rotation, breathing pitch and roll are shared evenly
        // along every spine bone, so the total matches a single spine bone.
        let spine_n = rig.spines.len().max(1) as f32;
        let spine_turn = s.body_rot.x.y * 0.5 + (s.gait_chest.x - s.gait_hips.x) * 0.5;
        for &sp in &rig.spines {
            delta[sp] = ypr(spine_turn / spine_n, breath * 0.03 / spine_n + flex * 0.5 / spine_n, -s.gait_roll.x * 0.6 / spine_n);
        }
        if let Some(c) = rig.chest {
            delta[c] = ypr(s.body_rot.x.y * 0.5 + s.head_yaw.x * 0.1 + (s.gait_chest.x - s.gait_hips.x) * 0.5, breath * 0.035 + 0.5 * flex, 0.0);
            shift[c] = Vec3::new(0.0, breath * 0.045 * leg_len, breath * 0.02 * leg_len);
        }
        let (neck_share, head_share_b) = if rig.neck.is_some() { (0.36, 0.54) } else { (0.0, 0.9) };
        // The neck's share of head yaw and pitch, and the head-height posture, split evenly.
        let neck_n = rig.necks.len().max(1) as f32;
        for &n in &rig.necks {
            delta[n] = ypr(s.head_yaw.x * neck_share / neck_n, s.head_pitch.x * neck_share / neck_n + s.head_height.x * 0.18 / neck_n, 0.0);
        }
        if let Some(m) = rig.muzzle {
            // Sniffing: a small pitch of the muzzle, in step with the sniff phase.
            delta[m] = Quat::from_rotation_x(s.sniff.sin() * 0.04 * sniff_gate);
        }
        if let Some(h) = rig.head {
            delta[h] = ypr(s.head_yaw.x * head_share_b, s.head_pitch.x * head_share_b - s.head_height.x * 0.1, s.head_roll.x);
        }
        // Jaw: panting when exerted or happily excited.
        let pant = smoothstep(0.45, 0.9, s.exertion + 0.35 * it.arousal * it.mood.max(0.0));
        s.jaw.step(pant * (0.12 + 0.1 * breath_wave) + startle.max(0.0) * 0.08, 5.0, 0.9, dt);
        if let Some(j) = rig.jaw {
            delta[j] = Quat::from_rotation_x(s.jaw.x.clamp(0.0, 0.5));
        }
        // Ears.
        let ear_live = p.get("ear_liveliness");
        let head_w = s.head_yaw.v;
        for (i, ear) in rig.ears.iter().enumerate() {
            let side = if ear.side.sign() == 0.0 { 1.0 } else { ear.side.sign() };
            let e = s.ear_pose.x - startle * 0.8;
            let fwd_tilt = e.max(0.0) * 0.3 - (-e).max(0.0) * 0.75;
            let splay = (-e).max(0.0) * 0.55 + 0.1 * it.fatigue;
            // Each ear swivels towards what is being attended to; the near ear more.
            let residual = (gaze_yaw - s.head_yaw.x).clamp(-0.8, 0.8);
            let swivel = residual * 0.55 * it.attention * if residual.signum() == side { 1.0 } else { 0.4 };
            let target = Vec3::new(fwd_tilt + s.head_pitch.v * 0.03 * ear_live, swivel - head_w * 0.035 * ear_live, splay);
            s.ear_flick_t[i] -= dt * (0.6 + 1.2 * it.arousal) * ear_live.max(0.01);
            if s.ear_flick_t[i] <= 0.0 {
                s.ear_flick_t[i] = s.rng.range(1.8, 7.5);
                s.ears[i].v += Vec3::new(s.rng.range(-3.0, 1.0), s.rng.range(-2.0, 2.0), s.rng.range(1.5, 5.0));
                diag.events.push("ear_flick".into());
            }
            let x = s.ears[i].step(target, 5.5, 0.5, dt);
            let q = Quat::from_rotation_y(x.y) * Quat::from_rotation_x(x.x) * Quat::from_rotation_z(-side * x.z);
            let n = ear.bones.len().max(1) as f32;
            for (k, b) in ear.bones.iter().enumerate() {
                let w = if k == 0 { 0.65 } else { 0.35 / (n - 1.0).max(1.0) };
                delta[*b] = Quat::IDENTITY.slerp(q, w * if k == 0 { 1.0 } else { 1.6 });
            }
        }
        // Tail: posture, wag, drift and lagging follow-through.
        let tail_live = p.get("tail_liveliness");
        if !rig.tail.is_empty() {
            let lateral = s.accel_s.dot(rot * Vec3::X);
            let lag_target = Vec3::new(-s.yaw_rate * 0.16 - lateral * 0.04, -s.body_y.v * 1.2, 0.0) * tail_live;
            s.tail_lag.step(lag_target, 1.5, 0.38, dt);
            s.wag_amp += (it.tail_wag.clamp(0.0, 1.0) - s.wag_amp) * decay(0.25, dt);
            s.wag_phase += dt * std::f32::consts::TAU * (2.4 + 2.2 * it.arousal);
            let n = rig.tail.len() as f32;
            let tp = s.tail_pose.x - startle * 0.5;
            for (k, b) in rig.tail.iter().enumerate() {
                let u = (k as f32 + 1.0) / n;
                let lift = if tp >= 0.0 { tp * 0.2 } else { tp * (0.55 - 0.25 * u) };
                let sway = fbm1(ns.wrapping_add(51), s.time * 0.22 - u * 0.6) * 0.24 * tail_live * (1.0 - 0.5 * it.fear);
                let wag = (s.wag_phase - u * 1.3).sin() * s.wag_amp * 0.3 * (0.5 + u) * tail_live;
                let yaw = sway + wag + s.tail_lag.x.x * (0.4 + 0.9 * u);
                let pitch_up = lift + s.tail_lag.x.y * (0.3 + 0.7 * u) + fbm1(ns.wrapping_add(53), s.time * 0.17 - u) * 0.05 * tail_live;
                delta[*b] = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch_up);
            }
        }
        // Arms: counter-swing against the opposite leg, lift with excitement, tuck with fear.
        for (i, arm) in rig.arms.iter().enumerate() {
            let side = arm.side.sign();
            let mut swing = 0.0;
            for (li, l) in rig.legs.iter().enumerate() {
                if l.side.sign() == -side {
                    swing = (rot.inverse() * flat(s.legs[li].pos - homes[li])).z / leg_len.max(1e-3);
                }
            }
            let a = s.arms[i].step((swing * 0.85 * p.get("arm_swing")).clamp(-0.8, 0.8), 4.0, 0.7, dt);
            let lift = 0.3 * it.arousal * it.mood.max(0.0) + startle * 0.5 - 0.1 * it.fatigue;
            delta[arm.bones[0]] = Quat::from_rotation_x(-a - 0.25 * it.fear) * Quat::from_rotation_z(side * lift);
            delta[arm.bones[1]] = Quat::from_rotation_x(-(0.35 * it.fear + 0.2 * speed_frac + 0.25 * startle.max(0.0)));
        }

        let mut world = vec![Xf::IDENTITY; nb];
        let mut pose = Pose { local: skel.bones.iter().map(|b| b.rest).collect() };
        for &i in &rig.fk_bones {
            let bone = &skel.bones[i];
            let w = if i == rig.hips {
                let rest = skel.rest_world[i];
                Xf::new(rig.body_center + body_q * (rest.t - rig.body_center) + body_shift, (body_q * rest.r).normalize())
            } else {
                match bone.parent {
                    Some(pi) => {
                        let base = world[pi as usize].mul(&bone.rest);
                        Xf::new(base.t + shift[i], (delta[i] * base.r).normalize())
                    }
                    None => bone.rest,
                }
            };
            world[i] = w;
            pose.local[i] = match bone.parent {
                Some(pi) => world[pi as usize].inverse().mul(&w),
                None => w,
            };
            // Joint limits: the excess is recorded, then the joint is clamped before its
            // children are placed, so they inherit the limited rotation.
            if let Some(pi) = bone.parent {
                if i != rig.hips {
                    let excess = thrum_rig::limit_excess(bone, pose.local[i].r);
                    if excess > 0.0 {
                        diag.limit_excess += excess;
                        pose.local[i].r = thrum_rig::clamp_local(bone, pose.local[i].r);
                        world[i] = world[pi as usize].mul(&pose.local[i]);
                    }
                }
            }
        }
        // Legs by inverse kinematics towards their world-space foot targets.
        let inv_root = root.inverse();
        for (i, l) in rig.legs.iter().enumerate() {
            let ls = &s.legs[i];
            let ankle_w = ls.pos + rot * l.ankle_off;
            let ankle_m = inv_root.point(ankle_w);
            let pole = Vec3::new(l.side.sign() * 0.15, 0.0, l.bend);
            let toe = match ls.swing {
                // The paw flicks through each swing; a quick swing gets a proportionally smaller
                // flick, so the flick's angular acceleration stays bounded at high cadence.
                Some(sw) if sw.t >= 0.0 => {
                    let quick = (sw.dur / 0.3).clamp(0.25, 1.0);
                    (sw.t * std::f32::consts::TAU).sin() * (sw.t * std::f32::consts::PI).sin() * 0.45 * quick * quick
                }
                _ => 0.0,
            };
            let end_dir = Quat::from_rotation_x(toe) * l.foot_dir;
            let chain = &skel.chains[l.chain];
            let solve = thrum_rig::solve_limb(skel, &mut pose, chain, &world[l.parent], ankle_m, pole, end_dir);
            for b in l.bones {
                diag.limit_excess += thrum_rig::limit_excess(&skel.bones[b], pose.local[b].r);
            }
            let achieved = root.point(solve.end.t);
            let planted = ls.swing.is_none();
            let slide = if planted && ls.was_planted { (achieved - ls.last_ankle).length() } else { 0.0 };
            let sole_y = achieved.y - l.ankle_off.y;
            let pen = (ctx.terrain.height(achieved.x, achieved.z) - sole_y).max(0.0);
            diag.foot_slide = diag.foot_slide.max(slide);
            diag.penetration = diag.penetration.max(pen);
            diag.contacts.push(Contact {
                leg: l.id.clone(),
                planted,
                pos: ls.pos,
                slide,
                penetration: pen,
                extension: solve.extension,
                reached: solve.reached,
                clearance: sole_y - ctx.terrain.height(achieved.x, achieved.z),
            });
            let knee_m = world[l.parent].mul(&pose.local[l.bones[0]]).mul(&pose.local[l.bones[1]]).t;
            let hip_m = world[l.parent].mul(&skel.bones[l.bones[0]].rest).t;
            let ls = &mut s.legs[i];
            ls.knee = root.point(knee_m);
            ls.hip_m = Some(hip_m);
            ls.last_ankle = achieved;
            ls.was_planted = planted;
            if planted {
                ls.stance_time += dt;
            }
        }
        let world = pose.world(skel);

        // ---- eyes ----------------------------------------------------------
        let mut eyes = Vec::with_capacity(rig.eyes.len());
        s.saccade_t -= dt;
        if s.saccade_t <= 0.0 {
            s.saccade_t = s.rng.range(0.7, 2.6);
            let amp = 0.03 * (1.0 - 0.6 * it.attention);
            s.saccade = Vec3::new(s.rng.range(-amp, amp), s.rng.range(-amp * 0.6, amp * 0.6), 0.0);
        }
        s.blink_t -= dt * (1.0 + 0.8 * it.fatigue + 0.5 * it.arousal);
        if s.blink_t <= 0.0 && s.blink_phase >= 1.0 {
            s.blink_phase = 0.0;
            diag.events.push("blink".into());
            if s.blink_pending_double {
                s.blink_pending_double = false;
                s.blink_t = p.get("blink_interval") * s.rng.range(0.5, 1.7);
            } else if s.rng.f32() < 0.16 {
                s.blink_pending_double = true;
                s.blink_t = 0.2;
            } else {
                s.blink_t = p.get("blink_interval") * s.rng.range(0.4, 1.8);
            }
        }
        if s.blink_phase < 1.0 {
            s.blink_phase = (s.blink_phase + dt / (0.15 + 0.12 * it.fatigue)).min(1.0);
        }
        let bp = s.blink_phase;
        let blink = if bp < 0.35 { smoothstep(0.0, 0.35, bp) } else { 1.0 - smoothstep(0.35, 1.0, bp) };
        diag.blink = blink;
        let resting = if it.kind == IntentKind::Rest { 0.35 } else { 0.0 };
        let mut gaze_err = None;
        for (i, e) in rig.eyes.iter().enumerate() {
            let hw = world[e.bone];
            let dq = hw.r * skel.rest_world[e.bone].r.inverse();
            let axes = [dq * e.axes[0], dq * e.axes[1], dq * e.axes[2]];
            let center = hw.point(skel.rest_world[e.bone].inverse().point(e.center));
            let want = match it.focus {
                Some(f) => {
                    let d = (inv_root.point(f) - center).normalize_or(axes[2]);
                    let t = Vec3::new(d.dot(axes[0]), d.dot(axes[1]), d.dot(axes[2]));
                    // Blend towards the resting gaze as attention drops.
                    Vec3::Z.lerp(t, 0.5 + 0.5 * it.attention).normalize_or(Vec3::Z)
                }
                None => Vec3::Z,
            };
            if i == 0 {
                if let Some(f) = it.focus {
                    let d = (inv_root.point(f) - center).normalize_or(Vec3::Z);
                    let head_fwd = dq * Vec3::Z;
                    gaze_err = Some(d.dot(head_fwd).clamp(-1.0, 1.0).acos());
                }
            }
            // Eyes only cover a small cone; the head and body do the rest. Limiting the
            // angle (rather than the components) also handles targets behind the eye.
            let limit = |v: Vec3| -> Vec3 {
                let lat = Vec3::new(v.x, v.y, 0.0);
                let len = lat.length();
                if len < 1e-5 {
                    return Vec3::Z;
                }
                let ang = len.atan2(v.z).min(0.34);
                lat / len * ang.sin() + Vec3::Z * ang.cos()
            };
            let t = limit(want + s.saccade);
            let g = limit(s.eye_gaze[i].step(t, p.get("eye_speed") * 0.6, 1.0, dt));
            s.eye_gaze[i].x = g;
            let upper = (e.rest_lid + 0.42 * it.fatigue + resting - 0.1 * it.arousal - 0.1 * it.fear - 0.3 * startle.max(0.0)).clamp(0.0, 0.92).max(blink);
            let lower = (0.14 * it.mood.max(0.0) + 0.1 * it.fatigue + 0.35 * blink).clamp(0.0, 0.8);
            let pupil = (1.0 + 0.28 * it.arousal + 0.25 * it.fear + 0.3 * startle.max(0.0) - 0.25 * (ctx.light - 0.6)).clamp(0.55, 1.6);
            eyes.push(EyePose { gaze: g, pupil, upper_lid: upper, lower_lid: lower });
        }
        diag.gaze_error = gaze_err;

        // ---- face bones: eyeballs, lids and brows --------------------------------
        // Each rotation is measured from the head-frame rest of its bone (the frame the
        // gaze above was computed in), so the eyes do not feed back into their own gaze.
        if !rig.face.is_empty() {
            let mut cur = world.clone();
            let fh = match rig.head {
                Some(h) => (frame_delta(world[h], skel.rest_world[h]) * (skel.rest_world[h].r * Vec3::Z)).normalize_or(Vec3::Z),
                None => Vec3::Z,
            };
            for (fi, face) in rig.face.iter().enumerate() {
                let Some(anchor) = face.eye_bone.or(rig.head) else { continue };
                let dq = frame_delta(world[anchor], skel.rest_world[anchor]);
                let eye_k = face.eye_index;
                let lat_rest = eye_k.map(|k| rig.eyes[k].axes[0]).unwrap_or(skel.rest_world[anchor].r * Vec3::X);
                let lat = (dq * lat_rest).normalize_or(Vec3::X);
                let (gaze_pose, upper_c, lower_c) = match eye_k {
                    Some(k) => (Some(eyes[k].gaze), eyes[k].upper_lid, eyes[k].lower_lid),
                    None => (None, 0.0, 0.0),
                };
                if let (Some(e), Some(k), Some(g)) = (face.eye_bone, eye_k, gaze_pose) {
                    // The eye turns so that its gaze, in the head frame, lands on the
                    // limited gaze direction the eye pose reports.
                    let ax = rig.eyes[k].axes;
                    let rest_gaze = dq * ax[2];
                    let gaze_m = dq * (ax[0] * g.x + ax[1] * g.y + ax[2] * g.z);
                    place_bone(skel, &mut pose, &mut cur, e, rot_between(rest_gaze, gaze_m), &mut diag.limit_excess);
                }
                // Lids: the upper one closes over the eye and follows vertical gaze (down
                // lowers it); the lower one rises by a smaller amount.
                let pitch = gaze_pose.map(|g| g.y.clamp(-1.0, 1.0).asin()).unwrap_or(0.0);
                if let Some(u) = face.upper_lid {
                    let a = face.upper_sign * (0.9 * upper_c - 0.5 * pitch);
                    place_bone(skel, &mut pose, &mut cur, u, Quat::from_axis_angle(lat, a), &mut diag.limit_excess);
                }
                if let Some(l) = face.lower_lid {
                    let a = face.lower_sign * 0.35 * lower_c;
                    place_bone(skel, &mut pose, &mut cur, l, Quat::from_axis_angle(lat, a), &mut diag.limit_excess);
                }
                // Brows: a spring towards attention, startle and fear, and a small inward
                // pinch with fear.
                let raise_t = 0.25 * it.attention * (1.0 - it.fear) + 0.35 * startle - 0.2 * it.fear - 0.1 * it.fatigue;
                let raise = s.brows[fi].step(raise_t, 4.0, 0.8, dt);
                if let Some(b) = face.brow {
                    let raise_q = Quat::from_axis_angle(lat, face.brow_sign * raise);
                    let pinch_q = Quat::from_axis_angle(fh, face.pinch_sign * 0.1 * it.fear);
                    place_bone(skel, &mut pose, &mut cur, b, pinch_q * raise_q, &mut diag.limit_excess);
                }
            }
        }

        // ---- diagnostics ---------------------------------------------------
        for i in 0..nb {
            let q = pose.local[i].r;
            let ang = s.prev_local[i].angle_between(q);
            let sp = ang / dt;
            diag.max_joint_speed = diag.max_joint_speed.max(sp);
            diag.max_joint_accel = diag.max_joint_accel.max((sp - s.prev_speed[i]).abs() / dt);
            s.prev_local[i] = q;
            s.prev_speed[i] = sp;
        }
        // The centre of mass of the body (not the trunk's geometric centre), so the kinematic and
        // the dynamic trunk report the same point.
        let com_m = rig.body_center + body_q * (mass.com - rig.body_center) + body_shift;
        diag.com = root.point(com_m);
        diag.support_center = support_c;
        let mut spread = 0.0;
        let mut cnt = 0.0;
        for ls in &s.legs {
            if ls.swing.is_none() {
                spread += flat(ls.pos - support_c).length();
                cnt += 1.0;
            }
        }
        let spread = if cnt > 0.0 { spread / cnt } else { 0.0 };
        diag.balance_margin = spread * 0.9 + rig.body_radius * 0.25 - flat(diag.com - support_c).length();
        diag.speed = speed;
        diag.speed_frac = speed_frac;
        diag.yaw_rate = s.yaw_rate;
        diag.body_accel = s.accel_s.length();
        diag.body_height = s.body_y.x;
        diag.swinging = s.legs.iter().filter(|l| matches!(l.swing, Some(sw) if sw.t >= 0.0)).count() as u32;
        let bob_gain = p.get("bob");
        diag.params = Some(p);
        diag.gait = if moving { gait::name(gs.biped, gs.label).to_string() } else { "stand".to_string() };
        diag.froude = gait::fr_of(speed, leg_len);
        diag.duty = if moving { gs.duty } else { 0.0 };
        diag.stride = if moving { gs.stride } else { 0.0 };
        diag.airborne = flight.is_some() || leap_flying || (n_legs > 0 && s.legs.iter().all(|l| matches!(l.swing, Some(sw) if sw.t >= 0.0)));
        diag.leg_length = leg_len;
        diag.want_speed = flat(want_vel).length();
        diag.period = if moving { gs.period } else { 0.0 };
        diag.reference = if moving { gs.reference } else { 0.0 };
        if moving && gs.reference > 0.0 {
            use crate::reference::Curve;
            let ptp = |c: Curve| {
                let v: Vec<f32> = (0..32).map(|k| gs.ref_curve(c, gs.ref_origin + k as f32 / 32.0)).collect();
                v.iter().cloned().fold(f32::MIN, f32::max) - v.iter().cloned().fold(f32::MAX, f32::min)
            };
            diag.ref_bounce = ptp(Curve::Bounce) * leg_len * bob_gain * ref_amp;
            diag.ref_pitch = ptp(Curve::Pitch) * bob_gain * ref_amp;
        }
        {
            let top = rig.legs.iter().map(|l| l.girdle).max().unwrap_or(0);
            let mean = |rear: bool| -> Option<Vec3> {
                let v: Vec<Vec3> = rig
                    .legs
                    .iter()
                    .filter(|l| if rear { l.girdle == 0 } else { top > 0 && l.girdle == top })
                    .map(|l| root.point(world[l.bones[0]].t))
                    .collect();
                (!v.is_empty()).then(|| v.iter().fold(Vec3::ZERO, |a, b| a + *b) / v.len() as f32)
            };
            if let Some(h) = mean(true) {
                diag.hip_height = h.y - ctx.terrain.height(h.x, h.z);
                if let Some(f) = mean(false) {
                    let d = f - h;
                    diag.trunk_pitch = d.y.atan2(flat(d).length().max(1e-6));
                }
            }
            // The body's collider (the physics' hull of the trunk), carried by the posed hips.
            let rest_hips = skel.rest_world[rig.hips];
            let hips_x = root.mul(&world[rig.hips]).mul(&rest_hips.inverse());
            diag.body_contact = mass.hull.iter().any(|&q| {
                let w = hips_x.point(q);
                w.y < ctx.terrain.height(w.x, w.z) - 0.005
            });
        }
        // ---- the physics' check on animated motion (WG-4964) ------------------------------
        // The trunk as drawn, its velocity and acceleration from the last ticks, and the wrench its
        // feet would need to give it; the allocation the dynamic trunk uses says how much of that
        // the planted feet could deliver. Nothing here changes the motion.
        if trunk_diag.is_none() && !rig.legs.is_empty() && !flipping {
            // The trunk as the physics would carry it: the body's yaw, the posture's pitch and roll
            // with the reference's pitch, and its place, but not the pelvis's articulation (its
            // sway with the hind legs and its share of the spine's flexion), which the dynamic
            // trunk also draws on top of the rigid body rather than carrying.
            let rq = Quat::from_rotation_y(s.yaw);
            let trot = (rq * ypr(0.0, s.body_rot.x.x + s.ref_pose[0], s.body_rot.x.z)).normalize();
            let centre = s.pos + rq * (rig.body_center + s.body_off.x + Vec3::Y * (s.body_y.x + s.ref_pose[1]));
            let com = centre + trot * (mass.com - rig.body_center);
            let prev = s.check.unwrap_or(CheckState { com, vel: Vec3::ZERO, rot: trot, angvel: Vec3::ZERO, n: 0 });
            let vel = (com - prev.com) / dt;
            let mut dq = (trot * prev.rot.inverse()).normalize();
            if dq.w < 0.0 {
                dq = -dq;
            }
            let (axis, ang) = dq.to_axis_angle();
            let angvel = if ang.is_finite() { axis * (ang / dt) } else { Vec3::ZERO };
            let n = prev.n + 1;
            if n >= 3 {
                let acc = (vel - prev.vel) / dt;
                let alpha = (angvel - prev.angvel) / dt;
                let need_force = (acc + Vec3::Y * gait::GRAVITY) * mass.mass;
                let need_torque = mass.world_inertia(trot) * alpha;
                let st = TrunkState { pos: com, rot: trot, linvel: vel, angvel };
                let mut sup = Vec::new();
                let mut names = Vec::new();
                for (i, l) in rig.legs.iter().enumerate() {
                    let ls = &s.legs[i];
                    if ls.swing.is_none() && ls.pos.y - ctx.terrain.height(ls.pos.x, ls.pos.z) < 0.01 {
                        let sp = support_of(l, ls, rq, mass, leg_tau[i], ctx.terrain);
                        if sp.reach_share(&st) > 0.0 {
                            sup.push(sp);
                            names.push(l.id.clone());
                        }
                    }
                }
                let alloc = trunk_ctl::allocate(&st, &sup, need_force, need_torque, &trunk_ctl::Weights::even(0.5 * leg_len));
                let (df, dt_) = alloc.deficit();
                diag.plausibility = Some(Plausibility {
                    need_force,
                    need_torque,
                    short_force_bw: df.length() / mass.weight(),
                    short_torque: dt_.length(),
                    binding: alloc.binding(&names),
                    supports: sup.len() as u32,
                });
            }
            s.check = Some(CheckState { com, vel, rot: trot, angvel, n });
        } else {
            s.check = None;
        }
        if let Some(td) = trunk_diag {
            diag.balance_margin = td.balance_margin;
            diag.body_contact = diag.body_contact || td.body_impulse.length() > 1e-3;
            diag.trunk = Some(td);
        }
        if hand_back {
            // The recovery is over: the jump ends. The trunk stays what it was all along, the
            // body; only the gait's hold on its speed remains for a moment.
            for ls in s.legs.iter_mut() {
                if matches!(ls.swing, Some(sw) if sw.flight) {
                    let to = Vec3::new(ls.pos.x, ctx.terrain.height(ls.pos.x, ls.pos.z), ls.pos.z);
                    ls.swing = Some(Swing { from: ls.pos, to, t: 0.0, dur: 0.1, rhythm: false, t0: 0.0, flight: false });
                }
            }
            s.leap = None;
            s.gait_hold = 0.6;
            diag.events.push("leap:done".into());
        }

        let head_dir = match rig.head {
            Some(h) => rot * (world[h].r * skel.rest_world[h].r.inverse() * Vec3::Z),
            None => fwd,
        };
        let feedback = BodyFeedback {
            pos: s.pos,
            yaw: s.yaw,
            speed,
            top_speed: top,
            eye_pos: eye_w,
            head_dir: head_dir.normalize_or(fwd),
            arrived,
            blocked,
            exertion: s.exertion,
            radius: rig.body_radius,
            flipping,
            leaping: s.leap.is_some(),
        };
        MotorOutput { root, pose, eyes, feedback, diag }
    }
}
