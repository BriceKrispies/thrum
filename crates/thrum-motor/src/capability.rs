//! What a body can physically do through its contacts (WG-4949): deterministic headless
//! scenarios on the dynamic trunk, with no gait, no jump and no animation in the way.
//!
//! Each scenario puts the trunk on fixed footholds under its own legs and asks the same
//! controller the motor uses ([`trunk_ctl::wrench`] and [`trunk_ctl::allocate`]) for one thing:
//! stand, shift onto three feet, crouch, extend upward, push with the hind feet alone, or catch
//! a drop. The physics ([`thrum_physics::trunk::step`]) then moves the trunk by gravity and the
//! admissible contact forces only. Every tick records what each foot carried, how close it came
//! to each of its limits, which constraint bound it, what the controller wanted and did not get,
//! and any body contact or constraint violation. A scenario passes on measured outcomes, so a
//! body that cannot do something fails here, not halfway through a gallop.
//!
//! Before anything moves, [`ModelReport`] checks the physical model itself: units and frames,
//! mass against the body's size, the inertia tensor, the centre of mass against the collider, and
//! each leg's strength standing.
use crate::motor::{leg_support, Motor};
use crate::trunk_ctl::{self, Target, Weights};
use serde::Serialize;
use thrum_core::math::smoothstep;
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_physics::trunk::{self, Support, TrunkMass, TrunkState};

const DT: f32 = 1.0 / 60.0;
/// The extension the controller keeps its supporting legs within (of their length).
pub const REACH: f32 = 0.95;
const G: f32 = 9.81;

/// One measured check: a value against its limit.
#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub value: f32,
    pub limit: f32,
    pub unit: &'static str,
    pub ok: bool,
}

fn at_most(name: &str, value: f32, limit: f32, unit: &'static str) -> Check {
    Check { name: name.into(), value, limit, unit, ok: value <= limit }
}

fn at_least(name: &str, value: f32, limit: f32, unit: &'static str) -> Check {
    Check { name: name.into(), value, limit, unit, ok: value >= limit }
}

/// One leg of the model, standing.
#[derive(Clone, Debug, Serialize)]
pub struct LegReport {
    pub id: String,
    /// Hip joint (model space), hip-to-ankle length and thigh length (m).
    pub hip: Vec3,
    pub length: f32,
    pub upper: f32,
    /// Peak hip, knee and ankle torque (N m).
    pub tau: [f32; 3],
    /// Extension standing in the rest pose, and the strongest vertical push the leg can make
    /// there, in body weights.
    pub stand_extension: f32,
    pub stand_capacity_bw: f32,
    /// The same at a quarter leg length of crouch.
    pub crouch_extension: f32,
    pub crouch_capacity_bw: f32,
}

/// The physical model's own consistency: frames, units, mass, inertia, collider and strength.
#[derive(Clone, Debug, Serialize)]
pub struct ModelReport {
    pub mass: f32,
    pub mass_source: String,
    /// Centre of mass (model space at rest) and the collider's bounds.
    pub com: Vec3,
    pub hull_lo: Vec3,
    pub hull_hi: Vec3,
    /// Inertia tensor diagonal and off-diagonal (xy, xz, yz) about the centre of mass (kg m²), and
    /// the radii of gyration about each axis (m).
    pub inertia_diag: Vec3,
    pub inertia_off: Vec3,
    pub gyration: Vec3,
    /// Height of the highest shoulder or hip joint (m) and the collider's length (m).
    pub shoulder_height: f32,
    pub body_length: f32,
    /// Mass of solid flesh (1000 kg/m³) filling the ellipsoid inscribed in the collider's bounds
    /// (the body without its legs): a body much heavier than this is denser than flesh or bigger
    /// than it looks, one much lighter is hollow.
    pub envelope_mass: f32,
    pub legs: Vec<LegReport>,
    pub dt: f32,
    pub substeps: usize,
    pub checks: Vec<Check>,
}

/// One tick of a scenario.
#[derive(Clone, Debug, Serialize)]
pub struct Tick {
    pub t: f32,
    pub com: Vec3,
    pub vel: Vec3,
    /// Acceleration of the centre of mass over the tick (m/s²).
    pub acc: Vec3,
    /// Height of the centre of mass above the ground (m), pitch (positive raises the nose) and
    /// roll (rad), and their rates (rad/s).
    pub height: f32,
    pub pitch: f32,
    pub roll: f32,
    pub pitch_rate: f32,
    pub roll_rate: f32,
    /// Per leg: contact force (N), largest share of any limit in use, and the contact's state:
    /// `lifted` (not asked to support), `no contact` (asked, but its leg cannot reach the
    /// ground), or `stance`.
    pub force: Vec<Vec3>,
    pub usage: Vec<f32>,
    pub contact: Vec<String>,
    /// The constraints holding the allocation short this tick, by foot.
    pub binding: Vec<String>,
    /// Wanted force and torque the contacts did not deliver.
    pub deficit_force: Vec3,
    pub deficit_torque: Vec3,
    /// Impulse the ground gave the body itself (N s), the worst slip demand (N), and the worst
    /// constraint violation of an applied force (share over a limit; 0 is none).
    pub body_impulse: Vec3,
    pub slip: f32,
    pub violation: f32,
}

/// One scenario's record and verdict.
#[derive(Clone, Debug, Serialize)]
pub struct Scenario {
    pub name: String,
    pub purpose: String,
    pub passed: bool,
    pub outcome: String,
    pub checks: Vec<Check>,
    pub ticks: Vec<Tick>,
}

/// Everything: the model's checks and every scenario.
#[derive(Clone, Debug, Serialize)]
pub struct CapabilityReport {
    pub legs: Vec<String>,
    pub model: ModelReport,
    pub scenarios: Vec<Scenario>,
}

impl CapabilityReport {
    pub fn passed(&self) -> bool {
        self.model.checks.iter().all(|c| c.ok) && self.scenarios.iter().all(|s| s.passed)
    }
}

/// What a scenario asks of the trunk at one tick.
struct Plan {
    /// Per leg: asked to support (its foot is on its foothold) or lifted.
    on: Vec<bool>,
    target: Target,
    weights: Weights,
    /// Replaces the vertical force of the target's wrench (N), for a push of a set size.
    force_y: Option<f32>,
    /// Replaces the whole force of the target's wrench (N).
    force: Option<Vec3>,
}

/// The trunk on fixed footholds, with the creature's mass, legs and controller.
struct Lab<'a> {
    motor: &'a Motor,
    mass: &'a TrunkMass,
    terrain: &'a Terrain,
    feet: Vec<Vec3>,
    h0: f32,
    names: Vec<String>,
    lever: f32,
}

fn tilt(st: &TrunkState) -> (f32, f32) {
    let (_, ex, ez) = st.rot.to_euler(thrum_core::glam::EulerRot::YXZ);
    (-ex, ez)
}

impl<'a> Lab<'a> {
    fn supports(&self, on: &[bool]) -> (Vec<usize>, Vec<Support>) {
        let rig = &self.motor.rig;
        let tau = self.motor.leg_tau();
        let mut idx = Vec::new();
        let mut sup = Vec::new();
        for (i, l) in rig.legs.iter().enumerate() {
            if on[i] {
                idx.push(i);
                sup.push(leg_support(l, self.feet[i], l.hip, Quat::IDENTITY, self.mass, tau[i], self.terrain));
            }
        }
        (idx, sup)
    }

    /// Hold `height` and the horizontal velocity `vel`, level and facing +Z.
    fn hold(&self, height: f32, vel: Vec3) -> Target {
        Target {
            height,
            ground: 0.0,
            vy: 0.0,
            omega: 10.0,
            zeta: 1.0,
            drive: None,
            vel,
            vel_tau: 0.25,
            accel_max: 3.0,
            rot: Quat::IDENTITY,
            rot_omega: 10.0,
            rot_zeta: 1.0,
            angvel: Vec3::ZERO,
            support_share: 1.0,
        }
    }

    fn plan(&self, target: Target, on: Vec<bool>) -> Plan {
        Plan { on, target, weights: Weights::even(0.5 * self.motor.rig.leg_length), force_y: None, force: None }
    }

    fn wrench(&self, st: &TrunkState, p: &Plan) -> (Vec3, Vec3) {
        let mut target = p.target;
        let (_, sup) = self.supports(&p.on);
        if let Some(h) = trunk_ctl::reach_height(st, target.ground, &sup, REACH) {
            target.height = target.height.min(h);
        }
        let (mut f, t) = trunk_ctl::wrench(self.mass, st, &target);
        if let Some(fy) = p.force_y {
            f.y = fy;
        }
        if let Some(ff) = p.force {
            f = ff;
        }
        (f, t)
    }

    /// Whether the supports `on` could hold the plan's wrench right now: the allocation delivers
    /// it and the centre of mass is over their polygon by at least `margin` (m).
    fn holds(&self, st: &TrunkState, p: &Plan, margin: f32) -> (bool, Vec<String>) {
        let (idx, sup) = self.supports(&p.on);
        let (f, t) = self.wrench(st, p);
        let a = trunk_ctl::allocate(st, &sup, f, t, &p.weights);
        let names: Vec<String> = idx.iter().map(|&i| self.names[i].clone()).collect();
        let feet: Vec<Vec3> = sup.iter().map(|s| s.foot).collect();
        let m = crate::motor::support_margin(&feet, st.pos);
        let w = self.mass.weight();
        let ok = a.delivered(0.03 * w, 0.03 * w * p.weights.lever) && m >= margin;
        let mut why = a.binding(&names);
        if m < margin {
            why.push(if feet.len() < 3 {
                format!("{} feet make no support area: the centre of mass cannot rest over them", feet.len())
            } else {
                format!("centre of mass {:.3} m inside the support polygon (needs {margin:.3})", m)
            });
        }
        (ok, why)
    }

    /// Run `seconds` from `st`, asking `plan` each tick.
    fn run(&self, st: &mut TrunkState, seconds: f32, mut plan: impl FnMut(f32, &TrunkState) -> Plan) -> Vec<Tick> {
        let n = self.motor.rig.legs.len();
        let ticks = (seconds / DT).round() as usize;
        let mut out = Vec::with_capacity(ticks);
        for k in 0..ticks {
            let t = (k + 1) as f32 * DT;
            let p = plan(t, st);
            let (idx, sup) = self.supports(&p.on);
            let (f, tq) = self.wrench(st, &p);
            let a = trunk_ctl::allocate(st, &sup, f, tq, &p.weights);
            let before = *st;
            let req = a.forces.clone();
            let res = trunk::step(self.mass, st, self.terrain, &sup, DT, |_| req.clone());
            let (pitch, roll) = tilt(st);
            let mut force = vec![Vec3::ZERO; n];
            let mut usage = vec![0.0; n];
            let mut contact = vec!["lifted".to_string(); n];
            let mut violation = 0.0f32;
            for (k2, &i) in idx.iter().enumerate() {
                let fk = res.force[k2];
                force[i] = fk;
                usage[i] = res.usage[k2];
                contact[i] = if sup[k2].reach_share(&before) <= 0.0 && sup[k2].reach_share(st) <= 0.0 { "no contact".into() } else { "stance".into() };
                violation = violation.max(res.usage[k2] - 1.0);
                if fk.dot(sup[k2].normal) < -1e-3 {
                    violation = violation.max(1.0);
                }
            }
            let names: Vec<String> = idx.iter().map(|&i| self.names[i].clone()).collect();
            let (df, dtq) = a.deficit();
            out.push(Tick {
                t,
                com: st.pos,
                vel: st.linvel,
                acc: (st.linvel - before.linvel) / DT,
                height: st.pos.y - self.terrain.height(st.pos.x, st.pos.z),
                pitch,
                roll,
                pitch_rate: -st.angvel.x,
                roll_rate: st.angvel.z,
                force,
                usage,
                contact,
                binding: a.binding(&names),
                deficit_force: df,
                deficit_torque: dtq,
                body_impulse: res.body_impulse,
                slip: res.slip.iter().copied().fold(0.0, f32::max),
                violation: violation.max(0.0),
            });
        }
        out
    }

    fn standing(&self) -> TrunkState {
        TrunkState { pos: Vec3::new(self.mass.com.x, self.h0, self.mass.com.z), rot: Quat::IDENTITY, linvel: Vec3::ZERO, angvel: Vec3::ZERO }
    }

    fn all(&self) -> Vec<bool> {
        vec![true; self.feet.len()]
    }
}

/// The point of the convex polygon `pts` (ground plane, any order) nearest to `c`: `c` itself
/// when inside. With fewer than three points, their centroid.
fn nearest_in_polygon(pts: &[Vec3], c: Vec3) -> Vec3 {
    let n = pts.len();
    let mid = pts.iter().fold(Vec3::ZERO, |a, b| a + *b) / n.max(1) as f32;
    if n < 3 {
        return Vec3::new(mid.x, 0.0, mid.z);
    }
    if crate::motor::support_margin(pts, c) >= 0.0 {
        return Vec3::new(c.x, 0.0, c.z);
    }
    let mut best = Vec3::new(mid.x, 0.0, mid.z);
    let mut bd = f32::INFINITY;
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (Vec3::new(pts[i].x, 0.0, pts[i].z), Vec3::new(pts[j].x, 0.0, pts[j].z));
            let ab = b - a;
            let t = ((Vec3::new(c.x, 0.0, c.z) - a).dot(ab) / ab.length_squared().max(1e-12)).clamp(0.0, 1.0);
            let q = a + ab * t;
            let d = (q - Vec3::new(c.x, 0.0, c.z)).length();
            if d < bd && crate::motor::support_margin(pts, q) >= -1e-4 {
                bd = d;
                best = q;
            }
        }
    }
    best
}

fn max_by(ticks: &[Tick], f: impl Fn(&Tick) -> f32) -> f32 {
    ticks.iter().map(f).fold(0.0, f32::max)
}

fn common_checks(ticks: &[Tick], weight: f32) -> Vec<Check> {
    vec![
        at_most("body contact impulse", ticks.iter().map(|t| t.body_impulse.length()).sum(), 0.01 * weight * DT, "N s"),
        at_most("worst constraint violation", max_by(ticks, |t| t.violation), 0.05, "share"),
        at_most("worst slip demand", max_by(ticks, |t| t.slip), 0.02 * weight, "N"),
    ]
}

fn verdict(name: &str, purpose: &str, outcome: String, checks: Vec<Check>, ticks: Vec<Tick>) -> Scenario {
    Scenario { name: name.into(), purpose: purpose.into(), passed: checks.iter().all(|c| c.ok), outcome, checks, ticks }
}

impl Motor {
    /// Run the capability scenarios on this motor's body (its mass, legs and joint torques) on
    /// flat ground. Deterministic.
    pub fn capabilities(&self) -> CapabilityReport {
        let terrain = Terrain::Flat;
        let rig = &self.rig;
        let mass = self.trunk_mass();
        let width = self.stance_width();
        let feet: Vec<Vec3> = rig.legs.iter().map(|l| Vec3::new(l.home.x * width, 0.0, l.home.z)).collect();
        let names: Vec<String> = rig.legs.iter().map(|l| l.id.trim_start_matches("leg.").to_string()).collect();
        let mut lab = Lab { motor: self, mass, terrain: &terrain, feet, h0: mass.com.y, names: names.clone(), lever: 0.5 * rig.leg_length };
        // Standing height: the rest pose's, or lower where a leg would be past the controller's
        // reach there (a straight leg carries nothing across itself).
        let (_, sup) = lab.supports(&lab.all());
        if let Some(h) = trunk_ctl::reach_height(&lab.standing(), 0.0, &sup, REACH) {
            lab.h0 = lab.h0.min(h);
        }
        let model = model_report(&lab);
        let mut scenarios = Vec::new();
        if !rig.legs.is_empty() {
            scenarios.push(stand(&lab));
            if rig.legs.len() >= 4 {
                scenarios.push(three_legs(&lab));
                scenarios.push(diagonal_pair(&lab));
            }
            let (crouch, crouched) = crouch(&lab);
            scenarios.push(crouch);
            scenarios.push(extend_up(&lab, crouched));
            if rig.legs.len() >= 4 {
                scenarios.push(hind_push(&lab));
            }
            scenarios.push(drop_landing(&lab));
        }
        CapabilityReport { legs: names, model, scenarios }
    }
}

fn model_report(lab: &Lab) -> ModelReport {
    let m = lab.mass;
    let rig = &lab.motor.rig;
    let tau = lab.motor.leg_tau();
    let i = m.inertia;
    let diag = Vec3::new(i.x_axis.x, i.y_axis.y, i.z_axis.z);
    let off = Vec3::new(i.y_axis.x, i.z_axis.x, i.z_axis.y);
    let lo = m.hull.iter().fold(Vec3::splat(f32::INFINITY), |a, b| a.min(*b));
    let hi = m.hull.iter().fold(Vec3::splat(f32::NEG_INFINITY), |a, b| a.max(*b));
    let shoulder = rig.legs.iter().map(|l| l.hip.y).fold(0.0, f32::max);
    let st = lab.standing();
    let w = m.weight();
    let mut crouched = st;
    crouched.pos.y -= 0.25 * rig.leg_length;
    let legs: Vec<LegReport> = rig
        .legs
        .iter()
        .enumerate()
        .map(|(k, l)| {
            let sp = leg_support(l, lab.feet[k], l.hip, Quat::IDENTITY, m, tau[k], lab.terrain);
            let up = |s: &TrunkState| sp.admissible(s, Vec3::Y * 1.0e6).y / w;
            LegReport {
                id: lab.names[k].clone(),
                hip: l.hip,
                length: l.length,
                upper: l.upper,
                tau: tau[k],
                stand_extension: sp.extension(&st),
                stand_capacity_bw: up(&st),
                crouch_extension: sp.extension(&crouched),
                crouch_capacity_bw: up(&crouched),
            }
        })
        .collect();
    let mut checks = Vec::new();
    // Units and frames: free fall at g, and a known push gives force/mass and torque/inertia
    // with the documented signs (+Y up, +Z forward; a push ahead of the centre of mass raises the
    // nose).
    {
        let mut s = st;
        s.pos.y += 5.0;
        trunk::step(m, &mut s, lab.terrain, &[], DT, |_| vec![]);
        checks.push(at_most("free-fall acceleration error", ((s.linvel.y / DT) + G).abs(), 1e-3 * G, "m/s²"));
        let mut s = st;
        s.pos.y += 5.0;
        let ahead = 0.1 * rig.leg_length.max(0.1);
        let probe = Support {
            foot: s.pos + Vec3::new(0.0, 0.0, ahead),
            ankle_off: Vec3::ZERO,
            hip: Vec3::new(0.0, 0.0, ahead),
            length: 1.0,
            pole: Vec3::Z,
            upper: 0.5,
            lower: 0.5,
            tau: [1e9; 3],
            fold_force: 0.0,
            friction: 1e9,
            normal: Vec3::Y,
        };
        let push = w;
        trunk::step(m, &mut s, lab.terrain, &[probe], DT, |_| vec![Vec3::Y * push]);
        let nose_up_rate = -s.angvel.x;
        let expect = push * ahead / diag.x * DT;
        checks.push(at_most("vertical acceleration of a known push (error)", (s.linvel.y / DT - (push / m.mass - G)).abs(), 0.01 * G, "m/s²"));
        checks.push(at_most("pitch response of a known push (relative error)", (nose_up_rate - expect).abs() / expect.abs().max(1e-6), 0.03, "share"));
    }
    // Inertia: symmetric positive definite tensor satisfying the triangle inequalities of a real
    // body, and a body roughly symmetric about its midline (small xy and yz products).
    checks.push(at_least("smallest principal-axis inertia", diag.min_element(), 1e-6, "kg m²"));
    let tri = (diag.x + diag.y - diag.z).min(diag.x + diag.z - diag.y).min(diag.y + diag.z - diag.x);
    checks.push(at_least("inertia triangle inequality slack", tri, 0.0, "kg m²"));
    checks.push(at_most(
        "left-right asymmetry of the inertia (|Ixy|+|Ixz| over the largest moment)",
        (off.x.abs() + off.y.abs()) / diag.max_element(),
        0.05,
        "share",
    ));
    checks.push(at_most("centre of mass off the midline", m.com.x.abs(), 0.02 * rig.leg_length, "m"));
    let inside = (m.com.cmpge(lo) & m.com.cmple(hi)).all();
    checks.push(at_least("centre of mass inside the collider's bounds", if inside { 1.0 } else { 0.0 }, 1.0, "bool"));
    // Mass against size: the legs carry a minority of a body's mass, so the whole body should
    // weigh within a factor of the flesh that fills its legless envelope.
    let ext = hi - lo;
    let envelope = 1000.0 * std::f32::consts::PI / 6.0 * ext.x * ext.y * ext.z;
    checks.push(at_most("mass over the flesh filling the body's envelope", m.mass / envelope.max(1e-6), 1.3, "x"));
    checks.push(at_least("mass over the flesh filling the body's envelope (lower bound)", m.mass / envelope.max(1e-6), 0.3, "x"));
    // Strength: standing still in the rest pose, the feet can hold the body's weight with no
    // torque left over, and no limit is near.
    if !legs.is_empty() {
        let (_, sup) = lab.supports(&lab.all());
        let a = trunk_ctl::allocate(&st, &sup, Vec3::Y * w, Vec3::ZERO, &Weights::even(lab.lever));
        let (df, dt) = a.deficit();
        checks.push(at_most("weight not carried standing in the rest pose", df.length() / w, 0.02, "body weights"));
        checks.push(at_most("torque not balanced standing in the rest pose", dt.length() / (w * lab.lever), 0.02, "share"));
        checks.push(at_most("largest share of a limit in use standing", a.limits.iter().map(|l| l.usage()).fold(0.0, f32::max), 0.9, "share"));
    }
    ModelReport {
        mass: m.mass,
        mass_source: m.source.to_string(),
        com: m.com,
        hull_lo: lo,
        hull_hi: hi,
        inertia_diag: diag,
        inertia_off: off,
        gyration: (diag / m.mass).map(f32::sqrt),
        shoulder_height: shoulder,
        body_length: hi.z - lo.z,
        envelope_mass: envelope,
        legs,
        dt: DT,
        substeps: thrum_physics::SUBSTEPS,
        checks,
    }
}

fn stand(lab: &Lab) -> Scenario {
    let mut st = lab.standing();
    let ticks = lab.run(&mut st, 2.0, |_, _| lab.plan(lab.hold(lab.h0, Vec3::ZERO), lab.all()));
    let w = lab.mass.weight();
    let last = ticks.last().unwrap();
    let fy: Vec<String> = last.force.iter().zip(&lab.names).map(|(f, n)| format!("{n} {:.2}", f.y / w)).collect();
    let mut checks = vec![
        at_most("height error at the end", (last.height - lab.h0).abs(), 0.01, "m"),
        at_most("largest pitch", max_by(&ticks, |t| t.pitch.abs()), 0.03, "rad"),
        at_most("largest roll", max_by(&ticks, |t| t.roll.abs()), 0.03, "rad"),
    ];
    checks.extend(common_checks(&ticks, w));
    let outcome = format!("Stood 2 s on all feet. Vertical load per foot at the end, in body weights: {}.", fy.join(", "));
    verdict("stand", "Stand under gravity on every foot without sinking, tipping or slipping.", outcome, checks, ticks)
}

/// Shift the centre of mass over the triangle of the other three feet, then lift one fore foot;
/// the lift waits until the three feet can hold the body.
fn shift_and_lift(lab: &Lab, lift: &[usize], seconds: f32) -> (Vec<Tick>, Option<f32>, Vec<String>) {
    let mut st = lab.standing();
    let keep: Vec<usize> = (0..lab.feet.len()).filter(|i| !lift.contains(i)).collect();
    // The weight goes only as far as it must: to the nearest point of the remaining feet's
    // polygon shrunk towards its centroid (a margin), not to the centroid itself, which would
    // lean every planted leg until its hip gives.
    let centroid = keep.iter().map(|&i| lab.feet[i]).fold(Vec3::ZERO, |a, b| a + b) / keep.len().max(1) as f32;
    let inner: Vec<Vec3> = keep.iter().map(|&i| centroid + (lab.feet[i] - centroid) * 0.6).collect();
    let c = nearest_in_polygon(&inner, lab.standing().pos);
    let mut lifted: Option<f32> = None;
    let mut why: Vec<String> = Vec::new();
    let ticks = lab.run(&mut st, seconds, |t, s| {
        let to = Vec3::new(c.x - s.pos.x, 0.0, c.z - s.pos.z);
        let _ = centroid;
        let vel = (to * 3.0).clamp_length_max(0.3);
        let target = lab.hold(lab.h0, vel);
        let mut on = lab.all();
        if lifted.is_none() && t > 0.3 {
            for &i in lift {
                on[i] = false;
            }
            let (ok, w) = lab.holds(s, &lab.plan(target, on.clone()), 0.02);
            if ok {
                lifted = Some(t);
            } else {
                why = w;
            }
        }
        let mut on = lab.all();
        if lifted.is_some() {
            for &i in lift {
                on[i] = false;
            }
        }
        lab.plan(target, on)
    });
    (ticks, lifted, why)
}

fn three_legs(lab: &Lab) -> Scenario {
    let rig = &lab.motor.rig;
    let fore = rig.legs.iter().map(|l| l.girdle).max().unwrap_or(0);
    let leg = rig.legs.iter().position(|l| l.girdle == fore && l.side.sign() > 0.0).unwrap_or(0);
    let (ticks, lifted, why) = shift_and_lift(lab, &[leg], 3.0);
    let w = lab.mass.weight();
    let after: Vec<Tick> = ticks.iter().filter(|t| lifted.is_some_and(|l| t.t > l)).cloned().collect();
    let keep: Vec<Vec3> = (0..lab.feet.len()).filter(|&i| i != leg).map(|i| lab.feet[i]).collect();
    let margin = ticks.last().map(|t| crate::motor::support_margin(&keep, t.com)).unwrap_or(0.0);
    let mut checks = vec![
        at_least("lifted the foot", if lifted.is_some() { 1.0 } else { 0.0 }, 1.0, "bool"),
        at_least("centre of mass inside the three-foot triangle at the end", margin, 0.005, "m"),
        at_most("largest pitch after the lift", max_by(&after, |t| t.pitch.abs()), 0.06, "rad"),
        at_most("largest roll after the lift", max_by(&after, |t| t.roll.abs()), 0.06, "rad"),
        at_most("height error at the end", ticks.last().map(|t| (t.height - lab.h0).abs()).unwrap_or(1.0), 0.015, "m"),
    ];
    checks.extend(common_checks(&ticks, w));
    let outcome = match lifted {
        Some(t) => format!(
            "Shifted the centre of mass towards the other three feet and lifted {} at {t:.2} s, once the three could hold the body; it then stood on three feet with the centre of mass {margin:.3} m inside their triangle.",
            lab.names[leg]
        ),
        None => format!("Never lifted {}: {}", lab.names[leg], why.join("; ")),
    };
    verdict(
        "balance_three_feet",
        "Balance on three feet: move the weight onto them first, lift the fourth only once they can carry the body.",
        outcome,
        checks,
        ticks,
    )
}

fn diagonal_pair(lab: &Lab) -> Scenario {
    let rig = &lab.motor.rig;
    let fore = rig.legs.iter().map(|l| l.girdle).max().unwrap_or(0);
    let fl = rig.legs.iter().position(|l| l.girdle == fore && l.side.sign() > 0.0).unwrap_or(0);
    let hr = rig.legs.iter().position(|l| l.girdle == 0 && l.side.sign() < 0.0).unwrap_or(0);
    let (ticks, lifted, why) = shift_and_lift(lab, &[fl, hr], 2.0);
    let w = lab.mass.weight();
    let mut checks = vec![at_least(
        "lift refused with a stated reason, or balanced",
        if lifted.is_none() && !why.is_empty() || lifted.is_some() && ticks.iter().all(|t| t.pitch.abs() < 0.1 && t.roll.abs() < 0.1) { 1.0 } else { 0.0 },
        1.0,
        "bool",
    )];
    checks.extend(common_checks(&ticks, w));
    let outcome = match lifted {
        None => {
            let kept: Vec<String> = (0..lab.feet.len()).filter(|i| *i != fl && *i != hr).map(|i| lab.names[i].clone()).collect();
            format!("Asked to stand on the two diagonal feet ({}), the controller did not lift the others: {}.", kept.join(", "), why.join("; "))
        }
        Some(t) => format!("Stood on the diagonal pair from {t:.2} s."),
    };
    verdict(
        "balance_diagonal_pair",
        "An infeasible stance: two diagonal feet give a line, not an area. The controller must see that and refuse, not tip over.",
        outcome,
        checks,
        ticks,
    )
}

fn crouch(lab: &Lab) -> (Scenario, TrunkState) {
    let mut st = lab.standing();
    let depth = 0.25 * lab.motor.rig.leg_length;
    let ticks = lab.run(&mut st, 2.0, |t, _| lab.plan(lab.hold(lab.h0 - depth * smoothstep(0.0, 0.8, t), Vec3::ZERO), lab.all()));
    let w = lab.mass.weight();
    let last = ticks.last().unwrap();
    let mut checks = vec![
        at_most("height error at the end", (last.height - (lab.h0 - depth)).abs(), 0.01, "m"),
        at_most("largest pitch", max_by(&ticks, |t| t.pitch.abs()), 0.04, "rad"),
        at_most("largest roll", max_by(&ticks, |t| t.roll.abs()), 0.03, "rad"),
    ];
    checks.extend(common_checks(&ticks, w));
    let peak = max_by(&ticks, |t| t.usage.iter().copied().fold(0.0, f32::max));
    let outcome = format!(
        "Lowered the centre of mass {depth:.3} m (a quarter leg length) and held it, level; the most any leg used of its strength was {:.0} %.",
        100.0 * peak
    );
    (verdict("crouch", "Crouch a quarter of a leg length while staying balanced and level.", outcome, checks, ticks), st)
}

/// From the crouch, push upward as hard as the legs can while staying level and not driving
/// forward. The push asked for is what the allocation says the contacts can deliver.
fn extend_up(lab: &Lab, from: TrunkState) -> Scenario {
    let mut st = from;
    let m = lab.mass;
    let w = m.weight();
    let (idx, sup) = lab.supports(&lab.all());
    let _ = idx;
    let base = (Vec3::Y * w, Vec3::ZERO);
    let weights = Weights::even(lab.lever);
    let (share, alloc) = trunk_ctl::capacity(&st, &sup, base, (Vec3::Y * (3.0 * w), Vec3::ZERO), w, &weights);
    let a_cap = share * 3.0 * G;
    let names: Vec<String> = lab.names.clone();
    let limit_why = alloc.binding(&names);
    let mut off_at: Option<f32> = None;
    // The push asks, every tick, for what the contacts can deliver now: their capacity falls as
    // the legs straighten.
    let mut predicted: Vec<f32> = Vec::new();
    let ticks = lab.run(&mut st, 1.4, |t, s| {
        let mut p = lab.plan(lab.hold(lab.h0 - 0.25 * lab.motor.rig.leg_length, Vec3::ZERO), lab.all());
        if off_at.is_none() {
            let (_, sp) = lab.supports(&lab.all());
            // Asked of the legs as they will be half-way through the tick.
            let mut mid = *s;
            mid.pos += s.linvel * (0.5 * DT);
            let (share, _) = trunk_ctl::capacity(&mid, &sp, base, (Vec3::Y * (3.0 * w), Vec3::ZERO), w, &weights);
            predicted.push(share * 3.0 * G);
            p.force_y = Some(w + m.mass * share * 3.0 * G);
            p.target.vel = Vec3::ZERO;
            // Off the ground once no leg can reach it.
            let (_, sp) = lab.supports(&lab.all());
            if t > 0.05 && sp.iter().all(|x| x.reach_share(s) <= 0.0) {
                off_at = Some(t);
            }
        } else {
            p.target.height = lab.h0;
        }
        p
    });
    let push: Vec<&Tick> = ticks.iter().filter(|t| off_at.is_none_or(|o| t.t <= o) && t.contact.iter().any(|c| c == "stance")).collect();
    let n = push.len().max(1) as f32;
    let a_up = push.iter().map(|t| t.acc.y + G).sum::<f32>() / n - G;
    let a_fwd = push.iter().map(|t| t.acc.z).sum::<f32>() / n;
    let take = push.last().map(|t| (t.vel.y, t.pitch_rate)).unwrap_or((0.0, 0.0));
    let pred = predicted.iter().take(push.len()).sum::<f32>() / n;
    let mut checks = vec![
        at_least("upward acceleration delivered over predicted", a_up / pred.max(1e-3), 0.85, "share"),
        at_least("upward acceleration", a_up, 0.3 * G, "m/s²"),
        at_most("forward acceleration over upward", a_fwd.abs() / a_up.abs().max(1e-3), 0.15, "share"),
        at_most("pitch rate as the feet leave", take.1.abs(), 0.5, "rad/s"),
        at_most("largest pitch", max_by(&ticks, |t| t.pitch.abs()), 0.08, "rad"),
    ];
    checks.extend(common_checks(&ticks, w));
    let outcome = format!(
        "From the crouch the contacts could deliver {a_cap:.1} m/s² upward with no pitch and no forward push ({}), falling as the legs straightened (mean {pred:.1}). Delivered {a_up:.1} m/s² up and {a_fwd:+.2} m/s² forward; {} at {:+.2} m/s up and {:+.2} rad/s pitch rate, then landed on the same feet.",
        if limit_why.is_empty() { "nothing binding".to_string() } else { format!("limited by {}", limit_why.join(", ")) },
        if off_at.is_some() { "left the ground" } else { "reached full extension without leaving the ground" },
        take.0,
        take.1
    );
    verdict(
        "extend_up",
        "From the crouch, extend the legs to accelerate upward, level, without driving forward, as hard as the contacts allow.",
        outcome,
        checks,
        ticks,
    )
}

/// Ask the hind feet alone for 1 g upward with no pitch and no forward push. The hind feet are
/// behind the centre of mass, so a force with no moment about it must point through it, forward
/// and up: the request is not jointly possible. The controller keeps the body from pitching
/// (rotation first) and reports what binds.
fn hind_push(lab: &Lab) -> Scenario {
    let mut st = lab.standing();
    st.pos.y -= 0.15 * lab.motor.rig.leg_length;
    let m = lab.mass;
    let w = m.weight();
    let on: Vec<bool> = lab.motor.rig.legs.iter().map(|l| l.girdle == 0).collect();
    let mut first: Option<(Vec<String>, Vec3)> = None;
    let ticks = lab.run(&mut st, 0.25, |_, s| {
        let mut p = lab.plan(lab.hold(lab.h0, Vec3::ZERO), on.clone());
        p.force = Some(Vec3::Y * (2.0 * w));
        p.weights = Weights { force: Vec3::ONE, lever: 0.1 * lab.motor.rig.leg_length };
        if first.is_none() {
            let (idx, sup) = lab.supports(&on);
            let (f, t) = lab.wrench(s, &p);
            let a = trunk_ctl::allocate(s, &sup, f, t, &p.weights);
            let names: Vec<String> = idx.iter().map(|&i| lab.names[i].clone()).collect();
            first = Some((a.binding(&names), a.deficit().0));
        }
        p
    });
    let (binding, deficit) = first.unwrap_or_default();
    let push: Vec<&Tick> = ticks.iter().filter(|t| t.contact.iter().any(|c| c == "stance")).collect();
    let n = push.len().max(1) as f32;
    let a = push.iter().fold(Vec3::ZERO, |s, t| s + t.acc) / n;
    let pr = max_by(&ticks, |t| t.pitch_rate.abs());
    let mut checks = vec![
        at_least("the conflict was reported (force deficit, N)", deficit.length(), 0.05 * w, "N"),
        at_most("largest pitch rate (rotation kept first)", pr, 0.6, "rad/s"),
    ];
    checks.extend(common_checks(&ticks, w));
    let outcome = format!(
        "Asked for 1 g up with no pitch and no forward push on the hind feet alone: not possible together, since a hind force with no moment about the centre of mass points through it. The controller fell short by {:.0} N ({}) and chose no pitch: the body accelerated {:+.1} m/s² up and {:+.1} m/s² forward, pitch rate at most {pr:.2} rad/s. This is the running jump's take-off problem: a hind-only push either pitches the body nose-down or drives it forward.",
        deficit.length(),
        if binding.is_empty() { "the feet's direction, not their strength".to_string() } else { binding.join(", ") },
        a.y + G - G,
        a.z
    );
    verdict(
        "hind_push",
        "An infeasible request: lift and no pitch from the hind feet alone. The controller must report the limit and choose a coherent achievable movement.",
        outcome,
        checks,
        ticks,
    )
}

fn drop_landing(lab: &Lab) -> Scenario {
    let mut st = lab.standing();
    let drop = 0.25 * lab.motor.rig.leg_length;
    st.pos.y += drop;
    let w = lab.mass.weight();
    let ticks = lab.run(&mut st, 1.5, |_, _| lab.plan(lab.hold(lab.h0, Vec3::ZERO), lab.all()));
    let touch = ticks.iter().position(|t| t.contact.iter().any(|c| c == "stance"));
    let v_impact = touch.map(|i| ticks[i].vel.y).unwrap_or(0.0);
    let low = ticks.iter().map(|t| t.height).fold(f32::INFINITY, f32::min);
    let peak = max_by(&ticks, |t| t.force.iter().map(|f| f.y).sum::<f32>()) / w;
    let last = ticks.last().unwrap();
    let mut checks = vec![
        at_most("height error at the end", (last.height - lab.h0).abs(), 0.015, "m"),
        at_least("lowest height over standing height", low / lab.h0, 0.6, "share"),
        at_most("largest pitch", max_by(&ticks, |t| t.pitch.abs()), 0.08, "rad"),
    ];
    checks.extend(common_checks(&ticks, w));
    let body: f32 = ticks.iter().map(|t| t.body_impulse.length()).sum();
    let outcome = format!(
        "Dropped from {drop:.3} m above standing height; the feet met the ground at {v_impact:+.2} m/s, the legs gave to {:.0} % of standing height with a peak ground force of {peak:.1} body weights; {}.",
        100.0 * low / lab.h0,
        if body < 1e-3 { "the body itself never touched the ground".to_string() } else { format!("the body itself hit the ground with {body:.1} N s") }
    );
    verdict("drop_landing", "Land from a small drop on the feet, not the trunk, and recover the standing height.", outcome, checks, ticks)
}
