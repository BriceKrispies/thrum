//! Control (docs/physics.md, layer 2): joint tracking, balance and readback.
//!
//! A [`Controller`] turns a kinematic [`Pose`] (what the creature would like to look like, for
//! example the output of the motor) into servo targets for a [`PhysicalBody`], keeps the body
//! upright with virtual-force balance realised by stance-leg joint torques, and reads the
//! creature's root, pose and feedback back from the physical state. It never applies a force:
//! the only things that act on the body are joint torques (servos, gravity feed-forward and the
//! balance torques, all internal torque pairs clamped by the muscles) and the ground.
use crate::body::{BalanceTask, PhysicalBody, StanceLeg, GRAVITY, SUBSTEPS, SUBSTEP_DT};
use crate::desc::PhysicalBodyDesc;
use thrum_core::intent::BodyFeedback;
use thrum_core::math::Xf;
use thrum_core::skeleton::{BoneRole, ChainKind, Pose, Skeleton};
use thrum_core::{Quat, Vec3};

/// Constants of the balance law (see [`Controller`]). They are properties of the law, not
/// per-creature tuning: every gain is derived from the body's mass, centre-of-mass height, leg
/// geometry, muscles and trunk inertia.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BalanceConfig {
    /// Highest balance frequency, over the inverted-pendulum frequency `w0 = sqrt(g / h)`.
    pub max_omega: f32,
    /// Lowest balance frequency over `w0`. Below 1 the centre-of-mass spring `m w^2` would not
    /// beat gravity's toppling stiffness `m g / h`, so this floor stays above 1 even when the
    /// muscles cannot deliver the matching force (the feasibility scale then limits it).
    pub min_omega: f32,
    /// How fast the balance frequency follows the stance's deliverable force (fraction per tick).
    pub omega_follow: f32,
    /// Fraction of each joint's torque (and of what the feed-forward leaves of it) the feedback
    /// may use.
    pub margin: f32,
    /// Fraction of its static load every stance leg keeps: the feedback never lifts a foot.
    pub min_load: f32,
    /// Fraction of the stance's friction cone the horizontal virtual force may use.
    pub friction_use: f32,
    /// Largest vertical (height-holding) virtual force, as a fraction of the body's weight. The
    /// weight itself is carried by the gravity feed-forward and is not part of this force.
    pub vertical_limit: f32,
    /// The rest pose's centre-of-mass offset from the middle of its feet is held, limited to this
    /// fraction of the support polygon's inradius.
    pub max_neutral: f32,
    /// The whole centre-of-mass target offset (neutral plus command) is limited to this fraction
    /// of the support polygon's inradius.
    pub max_target: f32,
    /// A ground contact this close counts as support even before it carries load (m).
    pub contact_depth: f32,
    /// Above this commanded speed (m/s) the position term along the commanded velocity is
    /// dropped: a walking body is not pulled back to the middle of its feet.
    pub moving_speed: f32,
    /// Trunk attitude errors (rad) over which the commanded velocity fades out, from full to
    /// none: a trunk that is falling over comes before propulsion.
    pub trunk_priority: (f32, f32),
    /// Gain of the stance legs' pose servos relative to the swing legs' (SIMBICON, Coros et al.):
    /// a stance leg is carried by the gravity feed-forward and the virtual force, and its pose
    /// tracking takes only what muscle those leave.
    pub stance_servo_gain: f32,
}

impl Default for BalanceConfig {
    fn default() -> Self {
        Self {
            max_omega: 2.0,
            min_omega: 1.2,
            omega_follow: 0.2,
            margin: 0.9,
            min_load: 0.1,
            friction_use: 0.7,
            vertical_limit: 0.3,
            max_neutral: 0.5,
            max_target: 0.8,
            contact_depth: 0.003,
            moving_speed: 0.05,
            trunk_priority: (0.15, 0.3),
            stance_servo_gain: 0.3,
        }
    }
}

/// What a [`Controller`] carries from one tick to the next: its switches, commands and the
/// filtered balance frequency. Saved in simulation snapshots so a resumed run continues exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ControllerState {
    pub balance: bool,
    pub gravity_comp: f32,
    pub com_offset: Vec3,
    pub trunk_tilt: Vec3,
    pub velocity: Vec3,
    pub prev_com_vel: Option<Vec3>,
    pub omega: f32,
    pub deliverable: f32,
}

/// The gains of the balance law, all derived from the body.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BalanceGains {
    /// Total mass (kg).
    pub mass: f32,
    /// Rest centre-of-mass height above the feet (m).
    pub height: f32,
    /// Inverted-pendulum frequency `sqrt(g / h)` (rad/s).
    pub omega0: f32,
    /// Horizontal force the stance legs can deliver within the margin, in their weakest
    /// horizontal direction (N), on the last update.
    pub deliverable: f32,
    /// Balance frequency (rad/s).
    pub omega: f32,
    /// Centre-of-mass stiffness `m w^2` (N/m).
    pub kp: f32,
    /// Centre-of-mass damping `2 m w` (N s/m).
    pub kd: f32,
}

/// What the balance layer saw on the last update. What it applied is in the body's
/// [`crate::TickDiagnostics`] (`balance_*`, `joint_feedback_torque`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BalanceState {
    /// Support polygon (convex hull of the supporting leg contacts), world `[x, z]`.
    pub support_polygon: Vec<[f32; 2]>,
    /// Area centroid of the support polygon, at the stance's ground height.
    pub support_centre: Vec3,
    /// Radius of the largest circle around the centre inside the polygon (m).
    pub inradius: f32,
    /// Where the centre of mass is asked to be (horizontal target, height target).
    pub com_target: Vec3,
    /// Centre of mass minus its target (m, horizontal).
    pub offset: Vec3,
    /// Estimate of the total ground reaction actually acting, `m (a_com - g)`, from the change of
    /// the centre-of-mass velocity over the last tick (N, world). Includes the weight.
    pub achieved_force: Vec3,
    /// The gains used.
    pub gains: BalanceGains,
    /// The stance: `(segment, leg, share of the virtual force)` per supporting leg segment.
    pub stance: Vec<(usize, Option<usize>, f32)>,
    /// Legs that carried weight.
    pub supporting_legs: usize,
}

struct Leg {
    segments: Vec<usize>,
}

/// Drives a [`PhysicalBody`] from a kinematic pose and reads its state back.
///
/// **Tracking.** For every joint the controller compares the primary bones of its parent and
/// child segments in the target pose; the rotation of the child relative to the parent, taken
/// relative to the rest pose, is the servo target. Bones merged into a segment follow their
/// segment's primary bone. Only rotations are tracked; the target's root placement is ignored
/// (the physical body decides where it is). The gravity feed-forward is switched on in the body.
///
/// **Balance** (virtual-force control through the stance legs, after SIMBICON and Coros,
/// Beaudoin and van de Panne 2010; no external force). Every tick the controller builds a
/// [`BalanceTask`] and the body evaluates it every substep (240 Hz):
///
/// 1. *Stance.* The body's static weight distribution over the segments touching the ground
///    ([`PhysicalBody::static_stance`]) is restricted to leg segments; stance segment `i` carries
///    `w_i` and gets the share `s_i = w_i / sum w`. The support polygon is the convex hull of the
///    leg contacts, `c_s` its centroid and `r` its inradius. Each stance segment's chain is the
///    joints from it up to the trunk (ankle, knee, hip or shoulder); the spine is left to its
///    servos.
/// 2. *Gains from the body.* `w0 = sqrt(g / h)` with `h` the rest centre-of-mass height. The
///    deliverable horizontal force `F_max` is the largest force the stance chains can produce,
///    shared by `s_i`, with every joint `k` within `margin tau_max - |tau_ff,k|` (what the
///    gravity feed-forward leaves), in the weaker of the two horizontal directions,
///    `min_dir min_i min_k avail_k / (s_i^-1 |(p_i - a_k) x dir|)`, and never more than friction
///    allows or than the inverted-pendulum limit `W r / h` (a force through the centre of mass
///    needs the centre of pressure `h F / W` away from it). The balance frequency makes the force
///    at an error of one inradius equal it, `m w^2 r = F_max`, bounded to
///    `[min_omega, max_omega] w0` and followed at `omega_follow` per tick. `kp = m w^2`,
///    `kd = 2 m w` (damping ratio 1).
/// 3. *Centre-of-mass virtual force* (per substep). The target is `c_d = c_s + n + u`: `n` the
///    rest pose's offset of the centre of mass from the middle of its feet (in the heading frame,
///    at most `max_neutral r`), `u` the commanded offset ([`Controller::set_com_offset`]), the sum
///    at most `max_target r`. Horizontally `F_h = kp (c_d - c) + kd (v_d - v)` with `v_d` the
///    commanded velocity ([`Controller::set_desired_velocity`]); while `|v_d|` exceeds
///    `moving_speed` the position error along `v_d` is dropped and the velocity error along it
///    has the propulsion gain `m w0` (the commanded speed is reached in one pendulum time
///    `1 / w0`, not at the stiff balance rate), with `v_d` faded out as the trunk attitude error
///    goes from `trunk_priority.0` to `.1`. `|F_h| <= friction_use mu W`.
///    Vertically only the deviation from the pose's centre-of-mass height `h_d` is fed back,
///    `F_y = kp (h_d - h_c) - kd v_y`, at most `vertical_limit m g`: the weight is already
///    carried by the gravity feed-forward.
/// 4. *Trunk virtual torque* (per substep). The trunk is every segment outside the legs. Its
///    attitude error `e` is the pitch and roll of the rotation from the root segment's
///    orientation to the one asked for (the pose's root tilt, plus any commanded tilt
///    [`Controller::set_trunk_tilt`], under the body's heading); its angular velocity
///    `w_t = I_t^-1 L_t` comes from its angular momentum about its own centre of mass.
///    `T = I_t (w^2 e - 2 w w_t)`, horizontal. No fixed cap: the muscles, the feet's loads and
///    their centres of pressure bound it (step 6).
/// 5. *Wrench at the centre of mass, Jacobian transpose.* `F` acts at the centre of mass `c` and
///    `T` about it, so the force does not turn the body. The wrench is distributed over the
///    stance contacts as forces `f_i` and couples `m_i` with `sum f_i = F` and
///    `sum (p_i - c) x f_i + m_i = T` (pitch and roll), minimising
///    `sum (|f_i|^2 + |m_i|^2 / rho_i^2) / s_i` with `rho_i` the contact patch's inradius: forces
///    are shared by weight, moments are carried by shifting load between contacts where the
///    geometry allows (a quadruped's pitch, a biped's roll) and by centre-of-pressure shifts where
///    it does not (a biped's pitch, a biped's fore-aft force). Every joint `k` of contact `i`'s
///    chain, centred at `a_k`, gets the torque on its foot side
///    `tau_k = -((p_i - a_k) x f_i + m_i)`: `(p_i - a_k) x` is the transpose of the positional
///    Jacobian of `p_i` for the spherical joint. The hip or shoulder therefore exerts on the trunk
///    the whole of that leg's share, and the reaction runs down the leg to the ground.
/// 6. *Feasibility, in priority order.* On top of the gravity feed-forward `b_k`, the trunk
///    torque's joint torques get the largest scale `lambda_T in [0, 1]` that keeps every chain
///    joint at `|b_k + lambda_T tau_T,k| <= margin c_k` (`c_k` is `tau_max`, and
///    `P_max / |omega|` at the current speed; never worse than `|b_k|`), every stance segment at
///    at least `min_load` of its static load, and every centre of pressure inside its patch
///    (`|m_i| <= rho_i w_i`). The force then gets the largest `lambda_F` that fits on top, and
///    last the stance legs' pose servos (at `stance_servo_gain` of the swing legs' gain) get
///    `lambda_S`. Each layer keeps its direction. The scaled torques are added before the muscle
///    clamp. Swing legs and the other chains track their targets at full gain.
///
/// Without a supporting leg the balance does nothing; it is switched off with
/// [`Controller::set_balance`].
pub struct Controller {
    skeleton: Skeleton,
    /// Per joint: the primary bones of the parent and child segments and the inverse of the rest
    /// rotation of the child relative to the parent.
    track: Vec<(usize, usize, Quat)>,
    legs: Vec<Leg>,
    seg_is_leg: Vec<bool>,
    /// Per segment: the joints from it up to the trunk (the first segment outside the legs), each
    /// with whether the segment side of the path is the joint's child.
    to_trunk: Vec<Vec<(usize, bool)>>,
    p_max_total: f32,
    balance: bool,
    gravity_comp: f32,
    cfg: BalanceConfig,
    root_bone: usize,
    rest_root_rot: Quat,
    /// Margin of the rest pose's centre of mass inside the rest pose's feet (m, positive is
    /// inside) and the direction from the feet's centre to the centre of mass.
    rest_margin: Option<(f32, Vec3)>,
    /// Rest centre of mass minus the centre of the rest pose's feet (model frame, horizontal).
    rest_offset: Vec3,
    mass: f32,
    rest_height: f32,
    com_offset_cmd: Vec3,
    trunk_tilt_cmd: Vec3,
    velocity_cmd: Vec3,
    prev_com_vel: Option<Vec3>,
    gains: BalanceGains,
    state: BalanceState,
}

fn clamp_len(v: Vec3, max: f32) -> Vec3 {
    let n = v.length();
    if n > max {
        v * (max / n)
    } else {
        v
    }
}

fn horizontal(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

/// Convex hull of 2D points, counter-clockwise (monotone chain).
pub(crate) fn convex_hull(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut p: Vec<[f32; 2]> = points.to_vec();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let cross = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut lower: Vec<[f32; 2]> = Vec::new();
    for &q in &p {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], q) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<[f32; 2]> = Vec::new();
    for &q in p.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], q) <= 0.0 {
            upper.pop();
        }
        upper.push(q);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Signed distance of a point inside a convex counter-clockwise polygon: positive is the distance
/// to the nearest edge when inside, negative the distance to the polygon when outside.
fn polygon_margin(poly: &[[f32; 2]], p: [f32; 2]) -> f32 {
    let n = poly.len();
    if n == 0 {
        return 0.0;
    }
    let dist_to_segment = |a: [f32; 2], b: [f32; 2]| {
        let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
        let len2 = (ab[0] * ab[0] + ab[1] * ab[1]).max(1e-12);
        let t = ((ap[0] * ab[0] + ap[1] * ab[1]) / len2).clamp(0.0, 1.0);
        ((ap[0] - t * ab[0]).powi(2) + (ap[1] - t * ab[1]).powi(2)).sqrt()
    };
    let nearest = (0..n).map(|i| dist_to_segment(poly[i], poly[(i + 1) % n])).fold(f32::INFINITY, f32::min);
    let inside = n >= 3
        && (0..n).all(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]) >= 0.0
        });
    if inside {
        nearest
    } else {
        -nearest
    }
}

/// Area centroid of a polygon, or the vertex mean when it is degenerate.
pub(crate) fn polygon_centre(poly: &[[f32; 2]]) -> [f32; 2] {
    let n = poly.len();
    if n == 0 {
        return [0.0, 0.0];
    }
    let mean = {
        let (sx, sz) = poly.iter().fold((0.0, 0.0), |a, p| (a.0 + p[0], a.1 + p[1]));
        [sx / n as f32, sz / n as f32]
    };
    if n < 3 {
        return mean;
    }
    let (mut a, mut cx, mut cz) = (0.0f32, 0.0f32, 0.0f32);
    for i in 0..n {
        let (p, q) = (poly[i], poly[(i + 1) % n]);
        let w = p[0] * q[1] - q[0] * p[1];
        a += w;
        cx += (p[0] + q[0]) * w;
        cz += (p[1] + q[1]) * w;
    }
    if a.abs() < 1e-9 {
        mean
    } else {
        [cx / (3.0 * a), cz / (3.0 * a)]
    }
}

/// Solve the 5x5 system `m y = b` by Gaussian elimination with partial pivoting.
#[allow(clippy::needless_range_loop)]
fn solve5(mut m: [[f64; 5]; 5], mut b: [f64; 5]) -> Option<[f64; 5]> {
    for col in 0..5 {
        let pivot = (col..5).max_by(|x, y| m[*x][col].abs().total_cmp(&m[*y][col].abs()))?;
        if m[pivot][col].abs() < 1e-14 {
            return None;
        }
        m.swap(col, pivot);
        b.swap(col, pivot);
        for row in (col + 1)..5 {
            let f = m[row][col] / m[col][col];
            for k in col..5 {
                m[row][k] -= f * m[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut y = [0.0f64; 5];
    for row in (0..5).rev() {
        let mut s = b[row];
        for k in (row + 1)..5 {
            s -= m[row][k] * y[k];
        }
        y[row] = s / m[row][row];
    }
    Some(y)
}

/// The weighted minimum-norm distribution over stance contacts `(point, share)` of a unit of each
/// component of a wrench about the centre of mass `c` (force X, Y, Z, torque X, torque Z): per
/// contact the force and couple for each. Constraints: the forces sum to the wrench's force and
/// their moment about `c` plus the couples to its torque (pitch and roll only; yaw is free).
/// Cost: `sum (|f|^2 + |m|^2 / l^2) / share` with `l` each contact's patch radius (at least
/// 1 mm), so a force is shared by weight and a moment is carried by shifting load between
/// contacts where the geometry allows, and by couples (centre of pressure shifts) in proportion
/// to what each foot can take where it does not. Contacts are `(point, share, patch radius)`.
fn wrench_distribution(stance: &[(Vec3, f32, f32)], c: Vec3) -> Vec<[(Vec3, Vec3); 5]> {
    let weights = |l: f32| {
        let l2 = (l.max(1e-3) * l.max(1e-3)) as f64;
        [1.0, 1.0, 1.0, l2, l2, l2]
    };
    let rows = |p: Vec3| -> [[f64; 6]; 5] {
        let r = p - c;
        let (rx, ry, rz) = (r.x as f64, r.y as f64, r.z as f64);
        [
            [1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
            // (r x f).x + m.x
            [0.0, -rz, ry, 1.0, 0.0, 0.0],
            // (r x f).z + m.z
            [-ry, rx, 0.0, 0.0, 0.0, 1.0],
        ]
    };
    let mut m = [[0.0f64; 5]; 5];
    for &(p, s, l) in stance {
        let a = rows(p);
        let d = weights(l);
        for i in 0..5 {
            for j in 0..5 {
                m[i][j] += s as f64 * (0..6).map(|k| a[i][k] * d[k] * a[j][k]).sum::<f64>();
            }
        }
    }
    let unit = |b: [f64; 5]| -> Vec<(Vec3, Vec3)> {
        let Some(y) = solve5(m, b) else { return vec![(Vec3::ZERO, Vec3::ZERO); stance.len()] };
        stance
            .iter()
            .map(|&(p, s, l)| {
                let a = rows(p);
                let d = weights(l);
                let x: Vec<f32> = (0..6).map(|k| (s as f64 * d[k] * (0..5).map(|i| a[i][k] * y[i]).sum::<f64>()) as f32).collect();
                (Vec3::new(x[0], x[1], x[2]), Vec3::new(x[3], x[4], x[5]))
            })
            .collect()
    };
    let units: Vec<Vec<(Vec3, Vec3)>> = (0..5)
        .map(|k| {
            let mut b = [0.0f64; 5];
            b[k] = 1.0;
            unit(b)
        })
        .collect();
    (0..stance.len()).map(|i| [units[0][i], units[1][i], units[2][i], units[3][i], units[4][i]]).collect()
}

impl Controller {
    /// A controller for bodies built from `desc` and the skeleton it was built from.
    pub fn new(desc: &PhysicalBodyDesc, skeleton: &Skeleton) -> Self {
        let ns = desc.segments.len();
        let track = desc.joints.iter().map(|j| (desc.segments[j.parent].bone, desc.segments[j.child].bone, j.parent_anchor.r.inverse())).collect();
        let mut joint_of_segment = vec![None; ns];
        for (ji, j) in desc.joints.iter().enumerate() {
            joint_of_segment[j.child] = Some(ji);
        }
        let mut legs = Vec::new();
        let mut seg_is_leg = vec![false; ns];
        let in_chain: Vec<bool> = {
            let mut v = vec![false; skeleton.bones.len()];
            for c in &skeleton.chains {
                for b in &c.bones {
                    v[*b as usize] = true;
                }
            }
            v
        };
        for chain in skeleton.chains_of(ChainKind::Leg) {
            let mut segments: Vec<usize> = Vec::new();
            // The chain's bones and everything hanging below them that is in no other chain:
            // the paw or toes that actually touch the ground may not be chain bones.
            let mut all_bones: Vec<usize> = chain.bones.iter().map(|b| *b as usize).collect();
            let mut next = 0;
            while next < all_bones.len() {
                let parent = all_bones[next];
                next += 1;
                for (child, bone) in skeleton.bones.iter().enumerate() {
                    if bone.parent.map(|p| p as usize) == Some(parent) && !in_chain[child] && !all_bones.contains(&child) {
                        all_bones.push(child);
                    }
                }
            }
            for &b in &all_bones {
                let Some(&s) = desc.bone_segment.get(b) else { continue };
                // A leg segment moves on its own joint; the trunk a leg bone may be merged into
                // is not part of the leg.
                if s == desc.root_segment || joint_of_segment[s].is_none() {
                    continue;
                }
                if !segments.contains(&s) {
                    segments.push(s);
                    seg_is_leg[s] = true;
                }
            }
            if !segments.is_empty() {
                legs.push(Leg { segments });
            }
        }

        // Paths towards the root segment over the undirected joint tree, cut where they leave
        // the legs.
        let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); ns];
        for (ji, j) in desc.joints.iter().enumerate() {
            adjacency[j.parent].push(ji);
            adjacency[j.child].push(ji);
        }
        let mut up: Vec<Option<(usize, bool)>> = vec![None; ns];
        let mut seen = vec![false; ns];
        let mut queue = vec![desc.root_segment];
        seen[desc.root_segment] = true;
        let mut head = 0;
        while head < queue.len() {
            let s = queue[head];
            head += 1;
            for &ji in &adjacency[s] {
                let j = &desc.joints[ji];
                let other = if j.parent == s { j.child } else { j.parent };
                if seen[other] {
                    continue;
                }
                seen[other] = true;
                up[other] = Some((ji, other == j.child));
                queue.push(other);
            }
        }
        let to_trunk: Vec<Vec<(usize, bool)>> = (0..ns)
            .map(|s| {
                let mut path = Vec::new();
                if !seg_is_leg[s] {
                    return path;
                }
                let mut x = s;
                while let Some((ji, is_child)) = up[x] {
                    path.push((ji, is_child));
                    x = if is_child { desc.joints[ji].parent } else { desc.joints[ji].child };
                    if !seg_is_leg[x] {
                        break;
                    }
                }
                path
            })
            .collect();

        let root_bone = desc.segments[desc.root_segment].bone;
        let rest_world: Vec<Xf> =
            if skeleton.rest_world.len() == skeleton.bones.len() { skeleton.rest_world.clone() } else { skeleton.rest_pose().world(skeleton) };
        let rest_root_rot = rest_world[root_bone].r;
        let mass = desc.total_mass().max(1e-9);
        let rest_com: Vec3 = desc.segments.iter().map(|sg| sg.rest.point(sg.com) * sg.mass).sum::<Vec3>() / mass;
        // Static stability of the rest pose: the feet are the lowest points of the leg segments.
        let leg_points: Vec<Vec3> = desc
            .segments
            .iter()
            .enumerate()
            .filter(|(i, _)| seg_is_leg[*i])
            .flat_map(|(_, sg)| sg.hull.iter().map(|q| sg.rest.point(*q)).collect::<Vec<_>>())
            .collect();
        let (rest_margin, rest_offset, rest_height) = if leg_points.is_empty() {
            (None, Vec3::ZERO, (rest_com.y - desc.lowest_point_y()).max(0.02))
        } else {
            let low = leg_points.iter().map(|q| q.y).fold(f32::INFINITY, f32::min);
            let feet: Vec<[f32; 2]> = leg_points.iter().filter(|q| q.y <= low + 0.01).map(|q| [q.x, q.z]).collect();
            let poly = convex_hull(&feet);
            let centre = polygon_centre(&poly);
            let offset = Vec3::new(rest_com.x - centre[0], 0.0, rest_com.z - centre[1]);
            (Some((polygon_margin(&poly, [rest_com.x, rest_com.z]), offset)), offset, (rest_com.y - low).max(0.02))
        };
        let cfg = BalanceConfig::default();
        let omega0 = (-GRAVITY / rest_height).sqrt();
        let omega = cfg.min_omega * omega0;
        Self {
            skeleton: skeleton.clone(),
            track,
            legs,
            seg_is_leg,
            to_trunk,
            p_max_total: desc.joints.iter().map(|j| j.muscle.p_max).sum::<f32>().max(1e-6),
            balance: true,
            gravity_comp: 1.0,
            cfg,
            root_bone,
            rest_root_rot,
            rest_margin,
            rest_offset,
            mass,
            rest_height,
            com_offset_cmd: Vec3::ZERO,
            trunk_tilt_cmd: Vec3::ZERO,
            velocity_cmd: Vec3::ZERO,
            prev_com_vel: None,
            gains: BalanceGains { mass, height: rest_height, omega0, deliverable: 0.0, omega, kp: mass * omega * omega, kd: 2.0 * mass * omega },
            state: BalanceState::default(),
        }
    }

    /// Switch the balance layer on or off (it starts on). Off, the targets are the tracked pose
    /// alone and the body gets no balance task.
    pub fn set_balance(&mut self, on: bool) {
        self.balance = on;
        if !on {
            self.state = BalanceState::default();
        }
    }

    /// Gain of the gravity feed-forward given to the servos (1 by default, 0 for none).
    pub fn set_gravity_compensation(&mut self, gain: f32) {
        self.gravity_comp = gain;
    }

    /// Ask for the centre of mass to sit `offset` (world, horizontal, m) away from its neutral
    /// place over the support. Limited by the support polygon (see [`BalanceConfig::max_target`]).
    pub fn set_com_offset(&mut self, offset: Vec3) {
        self.com_offset_cmd = horizontal(offset);
    }

    /// Ask for the trunk to tilt by `tilt` (axis-angle in the body's heading frame, rad; pitch
    /// about X, roll about Z) on top of the pose's own trunk attitude.
    pub fn set_trunk_tilt(&mut self, tilt: Vec3) {
        self.trunk_tilt_cmd = if tilt.is_finite() { horizontal(tilt) } else { Vec3::ZERO };
    }

    /// The horizontal centre-of-mass velocity the stance legs should produce (world, m/s), for
    /// example the kinematic motor's root velocity. Zero (the default) is standing.
    pub fn set_desired_velocity(&mut self, velocity: Vec3) {
        self.velocity_cmd = if velocity.is_finite() { horizontal(velocity) } else { Vec3::ZERO };
    }

    /// The state that carries over between ticks (see [`ControllerState`]).
    pub fn state(&self) -> ControllerState {
        ControllerState {
            balance: self.balance,
            gravity_comp: self.gravity_comp,
            com_offset: self.com_offset_cmd,
            trunk_tilt: self.trunk_tilt_cmd,
            velocity: self.velocity_cmd,
            prev_com_vel: self.prev_com_vel,
            omega: self.gains.omega,
            deliverable: self.gains.deliverable,
        }
    }

    /// Continue from a saved [`ControllerState`] of a controller for the same body.
    pub fn restore_state(&mut self, s: ControllerState) {
        self.balance = s.balance;
        self.gravity_comp = s.gravity_comp;
        self.com_offset_cmd = s.com_offset;
        self.trunk_tilt_cmd = s.trunk_tilt;
        self.velocity_cmd = s.velocity;
        self.prev_com_vel = s.prev_com_vel;
        let omega = if s.omega.is_finite() && s.omega > 0.0 { s.omega } else { self.gains.omega };
        self.gains.omega = omega;
        self.gains.deliverable = s.deliverable;
        self.gains.kp = self.mass * omega * omega;
        self.gains.kd = 2.0 * self.mass * omega;
    }

    /// The leg (index into the leg chains) a segment belongs to, if any.
    pub fn leg_of_segment(&self, seg: usize) -> Option<usize> {
        self.legs.iter().position(|l| l.segments.contains(&seg))
    }

    /// Number of leg chains found in the skeleton.
    pub fn leg_count(&self) -> usize {
        self.legs.len()
    }

    /// How far the rest pose's centre of mass is inside (positive) or outside (negative) its feet,
    /// and the direction from the feet's centre to it. `None` without legs.
    pub fn rest_margin(&self) -> Option<(f32, Vec3)> {
        self.rest_margin
    }

    /// The same margin for the body as it stands now, from its leg contacts.
    pub fn support_margin(&self, body: &PhysicalBody) -> Option<(f32, Vec3)> {
        let pts: Vec<[f32; 2]> = body
            .contacts()
            .iter()
            .filter(|c| c.other.is_none() && self.seg_is_leg[c.segment] && (c.impulse > 0.0 || c.depth < self.cfg.contact_depth))
            .map(|c| [c.point.x, c.point.z])
            .collect();
        if pts.is_empty() {
            return None;
        }
        let poly = convex_hull(&pts);
        let centre = polygon_centre(&poly);
        let com = body.center_of_mass();
        Some((polygon_margin(&poly, [com.x, com.z]), Vec3::new(com.x - centre[0], 0.0, com.z - centre[1])))
    }

    pub fn balance_enabled(&self) -> bool {
        self.balance
    }

    pub fn set_balance_config(&mut self, cfg: BalanceConfig) {
        self.cfg = cfg;
    }

    pub fn balance_config(&self) -> BalanceConfig {
        self.cfg
    }

    /// The balance gains of the last update, derived from the body (see [`Controller`]).
    pub fn gains(&self) -> BalanceGains {
        self.gains
    }

    /// What the balance layer saw on the last update.
    pub fn balance_state(&self) -> &BalanceState {
        &self.state
    }

    /// Servo targets for a pose: one per joint, relative to rest.
    pub fn track_pose(&self, pose: &Pose) -> Result<Vec<Quat>, String> {
        if pose.local.len() != self.skeleton.bones.len() {
            return Err(format!("pose has {} bones, the skeleton {}", pose.local.len(), self.skeleton.bones.len()));
        }
        let world = pose.world(&self.skeleton);
        Ok(self.track.iter().map(|(pb, cb, q0_inv)| ((world[*pb].r.inverse() * world[*cb].r) * *q0_inv).normalize()).collect())
    }

    /// Compute this tick's servo targets from `pose` and the balance task, and hand them to the
    /// body. Call before [`PhysicalBody::step_tick`]; servos must be enabled on the body.
    pub fn update(&mut self, body: &mut PhysicalBody, pose: &Pose) -> Result<(), String> {
        body.set_gravity_compensation(self.gravity_comp);
        let targets = self.track_pose(pose)?;
        body.set_targets(&targets)?;
        let vel = body.center_of_mass_velocity();
        let tick_dt = SUBSTEPS as f32 * SUBSTEP_DT;
        let achieved = match self.prev_com_vel {
            Some(prev) => ((vel - prev) / tick_dt - Vec3::new(0.0, GRAVITY, 0.0)) * self.mass,
            None => Vec3::ZERO,
        };
        self.prev_com_vel = Some(vel);
        let (task, mut state) = if self.balance {
            let world = pose.world(&self.skeleton);
            self.build_task(body, &world)
        } else {
            (None, BalanceState::default())
        };
        state.achieved_force = achieved;
        state.gains = self.gains;
        self.state = state;
        body.set_balance_task(task);
        Ok(())
    }

    /// [`Self::update`] followed by one physics tick.
    pub fn step(&mut self, body: &mut PhysicalBody, pose: &Pose) -> Result<(), String> {
        self.update(body, pose)?;
        body.step_tick();
        Ok(())
    }

    /// Number of linear forces (and single-body torques) the servo path has applied in the last
    /// tick. Always zero: only joint torque pairs and the ground act on the body.
    pub fn external_forces(&self, body: &PhysicalBody) -> u32 {
        body.diagnostics().servo_external_forces
    }

    /// Height of the pose's centre of mass above its lowest leg point (model space).
    fn pose_com_height(&self, desc: &PhysicalBodyDesc, world: &[Xf]) -> Option<f32> {
        let (mut m, mut y, mut low) = (0.0f32, 0.0f32, f32::INFINITY);
        for (i, s) in desc.segments.iter().enumerate() {
            let w = world.get(s.bone)?;
            m += s.mass;
            y += s.mass * w.point(s.com).y;
            if self.seg_is_leg[i] {
                for p in &s.hull {
                    low = low.min(w.point(*p).y);
                }
            }
        }
        if low.is_finite() && m > 0.0 {
            Some(y / m - low)
        } else {
            None
        }
    }

    /// The horizontal force the stance chains can deliver, shared by their weights, with every
    /// joint within the margin of what the gravity feed-forward leaves of its peak torque, in the
    /// weaker horizontal direction (N). Zero when a chain joint is already used up by the
    /// feed-forward (it cannot hold its static share).
    fn deliverable_force(&self, body: &PhysicalBody, stance: &[(usize, Vec3, f32)], w_legs: f32) -> f32 {
        let desc = body.desc();
        let mut best = f32::INFINITY;
        for dir in [Vec3::X, Vec3::Z] {
            let mut along = f32::INFINITY;
            for &(seg, p, w) in stance {
                let share = (w / w_legs).max(1e-6);
                let mut leg = f32::INFINITY;
                for &(ji, _) in &self.to_trunk[seg] {
                    let j = &desc.joints[ji];
                    let lever = (p - body.segment_world(j.child).t).cross(dir).length();
                    if lever < 1e-4 {
                        continue;
                    }
                    let ff = body.static_holding_torque(ji).length() * self.gravity_comp.max(0.0);
                    let avail = (self.cfg.margin * j.muscle.tau_max - ff).max(0.0);
                    leg = leg.min(avail / lever);
                }
                along = along.min(leg / share);
            }
            best = best.min(along);
        }
        // Unbounded when no joint has a lever in either direction; the caller bounds it by
        // friction.
        best
    }

    /// The balance task for this tick (see [`Controller`]) and what was seen.
    fn build_task(&mut self, body: &PhysicalBody, pose_world: &[Xf]) -> (Option<BalanceTask>, BalanceState) {
        let desc = body.desc();
        let cfg = self.cfg;
        let stance: Vec<(usize, Vec3, f32)> =
            body.static_stance().into_iter().filter(|(s, _, w)| self.seg_is_leg[*s] && *w > 0.0 && !self.to_trunk[*s].is_empty()).collect();
        let pts: Vec<[f32; 2]> = body
            .contacts()
            .iter()
            .filter(|c| c.other.is_none() && self.seg_is_leg[c.segment] && (c.impulse > 0.0 || c.depth < cfg.contact_depth))
            .map(|c| [c.point.x, c.point.z])
            .collect();
        let w_legs: f32 = stance.iter().map(|s| s.2).sum();
        if stance.is_empty() || pts.is_empty() || w_legs <= 0.0 {
            return (None, BalanceState::default());
        }
        let polygon = convex_hull(&pts);
        let centre = polygon_centre(&polygon);
        let r_in = polygon_margin(&polygon, centre).max(0.005);
        let ground = stance.iter().map(|s| s.1.y * s.2).sum::<f32>() / w_legs;
        let com = body.center_of_mass();
        let weight = self.mass * -GRAVITY;

        // Gains: the force at one inradius of error is what the stance legs can deliver.
        let mu = stance.iter().map(|s| desc.segments[s.0].skin.solver_friction()).fold(f32::INFINITY, f32::min);
        let horizontal_limit = cfg.friction_use * mu * w_legs;
        // Without turning the body, a horizontal force needs the centre of pressure off the centre
        // of mass by `h F / W`: the support's inradius bounds it at `W r / h` (the inverted
        // pendulum's limit).
        let deliverable = self.deliverable_force(body, &stance, w_legs).min(horizontal_limit).min(w_legs * r_in / self.rest_height);
        let omega0 = (-GRAVITY / self.rest_height).sqrt();
        let wanted = ((deliverable / r_in) / self.mass).sqrt().clamp(cfg.min_omega * omega0, cfg.max_omega * omega0);
        let omega = if self.gains.deliverable > 0.0 { self.gains.omega + cfg.omega_follow * (wanted - self.gains.omega) } else { wanted };
        self.gains = BalanceGains {
            mass: self.mass,
            height: self.rest_height,
            omega0,
            deliverable: deliverable.max(1e-6),
            omega,
            kp: self.mass * omega * omega,
            kd: 2.0 * self.mass * omega,
        };

        // Centre-of-mass target.
        let yaw = self.root_transform(body).r;
        let neutral = clamp_len(yaw * self.rest_offset, cfg.max_neutral * r_in);
        let target_off = clamp_len(neutral + self.com_offset_cmd, cfg.max_target * r_in);
        let h_d = self.pose_com_height(desc, pose_world).unwrap_or(self.rest_height);
        let target = Vec3::new(centre[0] + target_off.x, ground + h_d, centre[1] + target_off.z);
        let free_axis = if self.velocity_cmd.length() > cfg.moving_speed { self.velocity_cmd.normalize() } else { Vec3::ZERO };

        // Trunk: the pose's root tilt under the body's heading.
        let pose_tilt = pose_world.get(self.root_bone).map(|w| (w.r * self.rest_root_rot.inverse()).normalize()).unwrap_or(Quat::IDENTITY);
        // How far each stance segment's centre of pressure can move: the inradius of its contact
        // patch around the patch centroid.
        let patch_radius = |seg: usize, centre: Vec3| -> f32 {
            let flat: Vec<[f32; 2]> =
                body.contacts().iter().filter(|c| c.segment == seg && c.other.is_none() && c.depth <= 0.004).map(|c| [c.point.x, c.point.z]).collect();
            let hull = convex_hull(&flat);
            if hull.len() < 3 {
                0.0
            } else {
                polygon_margin(&hull, [centre.x, centre.z]).max(0.0)
            }
        };
        let radii: Vec<f32> = stance.iter().map(|s| patch_radius(s.0, s.1)).collect();
        let points: Vec<(Vec3, f32, f32)> = stance.iter().zip(&radii).map(|(s, r)| (s.1, s.2 / w_legs, *r)).collect();
        let dist = wrench_distribution(&points, com);
        let mut trunk: Vec<bool> = self.seg_is_leg.iter().map(|l| !l).collect();
        if !trunk.iter().any(|t| *t) {
            trunk = vec![true; trunk.len()];
        }

        let legs: Vec<StanceLeg> = stance
            .iter()
            .zip(dist)
            .zip(&radii)
            .map(|((&(seg, p, w), unit), radius)| StanceLeg {
                segment: seg,
                point: p,
                share: w / w_legs,
                load: w,
                patch_radius: *radius,
                joints: self.to_trunk[seg].clone(),
                unit,
            })
            .collect();
        let mut legs_used: Vec<usize> = Vec::new();
        let state_stance: Vec<(usize, Option<usize>, f32)> = stance
            .iter()
            .map(|&(seg, _, w)| {
                let leg = self.leg_of_segment(seg);
                if let Some(l) = leg {
                    if !legs_used.contains(&l) {
                        legs_used.push(l);
                    }
                }
                (seg, leg, w / w_legs)
            })
            .collect();
        let task = BalanceTask {
            legs,
            com_target: target,
            velocity: self.velocity_cmd,
            free_axis,
            kp: self.gains.kp,
            kd: self.gains.kd,
            propulsion_gain: self.mass * omega0,
            trunk_priority: cfg.trunk_priority,
            omega,
            horizontal_limit,
            vertical_limit: cfg.vertical_limit * weight,
            trunk_target: (yaw * Quat::from_scaled_axis(self.trunk_tilt_cmd) * pose_tilt).normalize(),
            trunk,
            margin: cfg.margin,
            min_load: cfg.min_load,
            stance_servo_gain: cfg.stance_servo_gain,
        };
        let state = BalanceState {
            support_polygon: polygon,
            support_centre: Vec3::new(centre[0], ground, centre[1]),
            inradius: r_in,
            com_target: target,
            offset: horizontal(com - target),
            achieved_force: Vec3::ZERO,
            gains: self.gains,
            stance: state_stance,
            supporting_legs: legs_used.len(),
        };
        (Some(task), state)
    }

    // ------------------------------------------------------------------ readback

    /// Model-to-world transform of the creature as the simulation places it: the position of the
    /// model origin on the ground and the yaw of the body. The trunk's tilt and height are
    /// carried by [`Self::pose`].
    pub fn root_transform(&self, body: &PhysicalBody) -> Xf {
        let full = body.root_transform();
        let fwd = full.r * Vec3::Z;
        let yaw = if fwd.x * fwd.x + fwd.z * fwd.z > 1e-4 {
            fwd.x.atan2(fwd.z)
        } else {
            let side = full.r * Vec3::X;
            (-side.z).atan2(side.x)
        };
        let t = Vec3::new(full.t.x, body.terrain().height(full.t.x, full.t.z), full.t.z);
        Xf::new(t, Quat::from_rotation_y(yaw))
    }

    /// The physical state as a pose: local bone transforms such that `root_transform` composed
    /// with the pose's forward kinematics reproduces every bone's physical world transform.
    pub fn pose(&self, body: &PhysicalBody) -> Pose {
        let inv_root = self.root_transform(body).inverse();
        let world: Vec<Xf> = body.bone_transforms().iter().map(|w| inv_root.mul(w)).collect();
        let local = self
            .skeleton
            .bones
            .iter()
            .enumerate()
            .map(|(i, b)| match b.parent {
                Some(p) => world[p as usize].inverse().mul(&world[i]),
                None => world[i],
            })
            .collect();
        Pose { local }
    }

    /// Horizontal speed of the centre of mass (m/s).
    pub fn speed(&self, body: &PhysicalBody) -> f32 {
        let v = body.center_of_mass_velocity();
        (v.x * v.x + v.z * v.z).sqrt()
    }

    /// Total positive mechanical joint power over total peak muscle power, in [0, 1], for the
    /// last tick.
    pub fn exertion(&self, body: &PhysicalBody) -> f32 {
        (body.diagnostics().servo_positive_power / self.p_max_total).clamp(0.0, 1.0)
    }

    /// Feedback for the mind. Position, yaw, speed, exertion, eyes and head direction come from
    /// the physical state; everything else (top speed, arrived, blocked, radius) is kept from
    /// `base`, and `flipping` is false.
    pub fn feedback(&self, body: &PhysicalBody, base: &BodyFeedback) -> BodyFeedback {
        let root = self.root_transform(body);
        let yaw = root.r.to_euler(thrum_core::glam::EulerRot::YXZ).0;
        let mut fb = *base;
        fb.pos = root.t;
        fb.yaw = yaw;
        fb.speed = self.speed(body);
        fb.exertion = self.exertion(body);
        fb.flipping = false;
        let rest = &self.skeleton.rest_world;
        if !self.skeleton.eyes.is_empty() && rest.len() == self.skeleton.bones.len() {
            let mut sum = Vec3::ZERO;
            for e in &self.skeleton.eyes {
                let b = e.bone as usize;
                sum += body.bone_world(b).point(rest[b].inverse().point(e.center));
            }
            fb.eye_pos = sum / self.skeleton.eyes.len() as f32;
        }
        if let Some(h) = self.skeleton.find_role(BoneRole::Head) {
            if rest.len() == self.skeleton.bones.len() {
                let turn = body.bone_world(h).r * rest[h].r.inverse();
                fb.head_dir = (turn * Vec3::Z).normalize_or(Vec3::Z);
            }
        }
        fb
    }
}
