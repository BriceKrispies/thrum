//! Per-animation motion channels.
//!
//! A [`Channels`] value is a complete, additive description of a pose in
//! semantic terms: a model-space translation and rotation vector for each bone
//! plus a ground target for each supporting foot. The pose builder turns it
//! into bone-local transforms and runs the leg IK.

use crate::gait::{body_signals, foot_path, frac, leg_duty, leg_phase, Gait, Kind};
use crate::ik::solve_leg;
use crate::model::{Family, Group, Model, DEG};
use crate::params::P;
use crate::spring::{chain, Stage};
use glam::Vec3;
use std::f32::consts::{PI, TAU};
use thrum_gen_core::Side;

pub(crate) const IDLE_LOOP: f32 = 4.0;
pub(crate) const EXPRESS_LOOP: f32 = 4.0;
pub(crate) const LOOK_LOOP: f32 = 8.0;
pub(crate) const SIT_BLEND: f32 = 1.0;
pub(crate) const REST_BLEND: f32 = 1.5;
pub(crate) const SIT_BREATH: f32 = 2.0;
pub(crate) const REST_BREATH: f32 = 3.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct FootTarget {
    pub pos: Vec3,
    pub pitch: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct Channels {
    /// Extra translation per bone, in model axes.
    pub trans: Vec<Vec3>,
    /// Extra rotation per bone as a model-axis rotation vector (radians).
    pub rot: Vec<Vec3>,
    /// Elbow hinge angle per bone (arm lower bones only).
    pub elbow: Vec<f32>,
    /// Extra rotation per bone as local intrinsic XYZ Euler angles (radians), applied after
    /// the model-axis rotation. Face controls use it.
    pub ctl: Vec<Vec3>,
    /// Squash and stretch along each bone (`0.05` stretches it 5% and thins it so its volume
    /// is kept).
    pub stretch: Vec<f32>,
    /// Ground target of each supporting foot anchor; `None` leaves the leg at bind.
    pub feet: Vec<Option<FootTarget>>,
}

impl Channels {
    /// Zero motion. With `feet` the legs are IK-driven toward their bind anchors.
    pub fn new(m: &Model, feet: bool) -> Channels {
        Channels {
            trans: vec![Vec3::ZERO; m.n],
            rot: vec![Vec3::ZERO; m.n],
            elbow: vec![0.0; m.n],
            ctl: vec![Vec3::ZERO; m.n],
            stretch: vec![0.0; m.n],
            feet: m.legs.iter().map(|l| feet.then_some(FootTarget { pos: l.anchor, pitch: 0.0 })).collect(),
        }
    }

    /// Zero offsets; foot targets are offsets from the bind anchors.
    fn offsets(m: &Model) -> Channels {
        let mut c = Channels::new(m, false);
        c.feet = m.legs.iter().map(|_| Some(FootTarget { pos: Vec3::ZERO, pitch: 0.0 })).collect();
        c
    }

    pub fn add_scaled(&mut self, o: &Channels, w: f32) {
        for (a, b) in self.trans.iter_mut().zip(&o.trans) {
            *a += *b * w;
        }
        for (a, b) in self.rot.iter_mut().zip(&o.rot) {
            *a += *b * w;
        }
        for (a, b) in self.elbow.iter_mut().zip(&o.elbow) {
            *a += *b * w;
        }
        for (a, b) in self.ctl.iter_mut().zip(&o.ctl) {
            *a += *b * w;
        }
        for (a, b) in self.stretch.iter_mut().zip(&o.stretch) {
            *a += *b * w;
        }
        for (a, b) in self.feet.iter_mut().zip(&o.feet) {
            if let (Some(a), Some(b)) = (a.as_mut(), b.as_ref()) {
                a.pos += b.pos * w;
                a.pitch += b.pitch * w;
            }
        }
    }
}

pub(crate) fn smooth01(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub(crate) fn side_x(side: Side) -> f32 {
    match side {
        Side::Left => 1.0,
        Side::Right => -1.0,
        Side::Center => 0.0,
    }
}

/// Lower the pelvis by `drop` (so legs never over-extend) and apply posture to the height.
fn set_height(m: &Model, ch: &mut Channels, drop: f32, posture: f32) {
    if let Some(pel) = m.pelvis() {
        let mut dy = -drop;
        if posture >= 0.0 {
            dy += 0.6 * posture * drop;
        } else {
            dy += posture * 0.08 * m.lref;
        }
        ch.trans[pel].y += dy;
    }
}

/// Counter-rotate neck and head against the torso so the gaze stays steady.
fn stabilise(m: &Model, ch: &mut Channels, factor: f32) {
    let mut sum = Vec3::ZERO;
    for &b in &m.torso {
        sum += ch.rot[b];
    }
    let nn = m.neck.len();
    let (fneck, fhead) = if nn > 0 { (0.5 / nn as f32, 0.4) } else { (0.0, 0.9) };
    for &b in &m.neck {
        ch.rot[b] -= sum * fneck * factor;
    }
    if let Some(s) = m.skull {
        ch.rot[s] -= sum * fhead * factor;
    }
}

/// Raise (positive) or lower (negative) the chest and head carriage.
pub(crate) fn carriage(m: &Model, ch: &mut Channels, posture: f32) {
    for &b in m.spine() {
        ch.rot[b].x -= posture * 3.0 * DEG;
    }
    for &b in &m.neck {
        ch.rot[b].x -= posture * 8.0 * DEG;
    }
    if let Some(s) = m.skull {
        ch.rot[s].x -= posture * 3.0 * DEG;
    }
}

/// Spread a head turn (yaw, pitch up) over the neck bones and the skull.
pub(crate) fn glance(m: &Model, ch: &mut Channels, yaw: f32, pitch_up: f32) {
    let nn = m.neck.len();
    let (neck_share, head_share) = if nn > 0 { (0.5, 0.5) } else { (0.0, 1.0) };
    for &b in &m.neck {
        ch.rot[b].y += yaw * neck_share / nn as f32;
        ch.rot[b].x -= pitch_up * neck_share / nn as f32;
    }
    if let Some(s) = m.skull {
        ch.rot[s].y += yaw * head_share;
        ch.rot[s].x -= pitch_up * head_share;
    }
}

/// Travelling wave along the tail: yaw grows toward the tip, `lift` raises the tail overall.
fn tail_wave(m: &Model, ch: &mut Channels, turns: f32, yaw_deg: f32, pitch_deg: f32, lift_deg: f32, lag: f32) {
    let n = m.tail.len();
    for (k, &b) in m.tail.iter().enumerate() {
        let g = (k + 1) as f32 / n as f32;
        let ph = TAU * turns - lag * k as f32;
        ch.rot[b].y += yaw_deg * DEG * (0.35 + 0.65 * g) * ph.sin();
        ch.rot[b].x += pitch_deg * DEG * g * (2.0 * ph + 1.0).sin() + lift_deg * DEG / n as f32;
    }
}

/// Ear twitches from smooth periodic pulses (no randomness) plus a small flop with the gait.
fn ear_motion(m: &Model, ch: &mut Channels, loop_turns: f32, twitch: f32, flop_turns: f32, flop_deg: f32) {
    for ear in &m.ears {
        let sx = side_x(ear.side);
        let (k, off) = if sx >= 0.0 { (1.0, 0.2) } else { (2.0, 0.6) };
        let bump = (0.5 + 0.5 * (TAU * (k * loop_turns - off)).cos()).powi(24);
        for (j, &b) in ear.bones.iter().enumerate() {
            let w = if j == 0 { 1.0 } else { 0.6 };
            ch.rot[b].z -= sx * 18.0 * DEG * twitch * bump * w;
            ch.rot[b].x += (8.0 * DEG * twitch * bump + flop_deg * DEG * (TAU * flop_turns - j as f32).sin()) * w;
        }
    }
}

/// Deterministic value in `-1..1` for a seed and a stream number.
fn unit(seed: f32, k: u64) -> f32 {
    let mut x =
        (seed as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(k.wrapping_mul(0xBF58_476D_1CE4_E5B9)).wrapping_add(0x94D0_49BB_1331_11EB);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
}

fn sign(v: f32) -> f32 {
    if v >= 0.0 {
        1.0
    } else {
        -1.0
    }
}

/// The creature's characteristic standing shape as offsets: an S-shaped line of action
/// through tail, spine, neck and head from personality, plus a natural asymmetry (head turned
/// 8 to 15 degrees to one side, tail curved to one side, one hind foot back, ears at slightly
/// different angles) from `stance.seed`. `shape` (0..1) fades it out. Also returns the
/// largest foot displacement along the body, for the leg-reach calculation.
fn stance_shape(m: &Model, p: &P, shape: f32) -> (Channels, f32) {
    let mut st = Channels::offsets(m);
    if shape <= 0.0 {
        return (st, 0.0);
    }
    let kb = ((p.boldness - 0.5) * 2.0).clamp(-1.0, 1.0);
    let ke = ((p.energy - 0.5) * 2.0).clamp(-1.0, 1.0);
    let kc = ((p.calm - 0.5) * 2.0).clamp(-1.0, 1.0);
    // Calm creatures stand square; restless ones stand more casually.
    let asym = (1.0 - 0.4 * kc).clamp(0.4, 1.4) * shape;
    let seed = p.stance_seed;
    let u = |k: u64| unit(seed, k);

    // Spine: bold creatures push the chest out, energetic ones lean slightly forward.
    // With a solved design the bind already follows its gesture, so personality only modifies it.
    let mf = if m.has_design { 0.5 } else { 1.0 };
    let n_sp = m.spine().len().max(1) as f32;
    for &b in m.spine() {
        st.rot[b].x += (-3.0 * kb * mf + 2.0 * ke.max(0.0)) * DEG * shape / n_sp;
    }
    // Neck: a gentle S, first bone up and last bone down; timid creatures draw it back.
    let nn = m.neck.len();
    for (i, &b) in m.neck.iter().enumerate() {
        let f = if nn > 1 { i as f32 / (nn - 1) as f32 } else { 0.5 };
        st.rot[b].x += (f - 0.5) * 2.0 * (4.0 + 3.0 * kb) * mf * DEG * shape;
    }
    if let Some(&b) = m.neck.first() {
        // Timid: the head is drawn back toward the shoulders; bold: carried forward.
        st.trans[b] -= Vec3::Z * (m.lref * (0.17 * (-kb).max(0.0) - 0.06 * kb.max(0.0)) * shape);
    }
    // Only a timid creature may carry its head below the bind pitch: a proud stance is never
    // nose-down.
    if kb >= 0.0 {
        let pitch: f32 = m.spine().iter().chain(&m.neck).chain(m.skull.iter()).map(|&b| st.rot[b].x).sum();
        if pitch > 0.0 {
            if let Some(sk) = m.skull {
                st.rot[sk].x -= pitch;
            }
        }
    }
    // Head turned toward one side.
    let yaw = sign(u(0)) * (8.0 + 7.0 * u(1).abs()) * DEG * shape;
    glance(m, &mut st, yaw, 0.0);
    // Tail: raised or lowered by boldness, curved to one side.
    let nt = m.tail.len().max(1) as f32;
    let side = sign(u(2));
    for &b in &m.tail {
        st.rot[b].x += 25.0 * kb * mf * DEG * shape / nt;
        st.rot[b].y += side * 22.0 * DEG * asym / nt;
    }
    // Ears at slightly different angles.
    let d = sign(u(4)) * (3.0 + 3.0 * u(3).abs()) * DEG * shape;
    for ear in &m.ears {
        if let Some(&b) = ear.bones.first() {
            st.rot[b].x += d * side_x(ear.side);
        }
    }
    // Feet: one hind foot back, and an energetic creature's foreleg slightly advanced.
    let back_left = u(5) > 0.0;
    let fore_left = u(6) > 0.0;
    let mut reach = 0.0f32;
    for (li, leg) in m.legs.iter().enumerate() {
        let left = leg.side == Side::Left;
        let dz = match leg.group {
            Group::Hind | Group::Biped if left == back_left => -0.04 * m.lref * asym,
            Group::Front if left == fore_left => 0.03 * m.lref * ke.max(0.0) * shape,
            _ => 0.0,
        };
        reach = reach.max(dz.abs());
        if let Some(f) = st.feet[li].as_mut() {
            f.pos.z += dz;
        }
    }
    (st, reach)
}

/// Standing weight shift, breathing, glances, tail and ear life on top of the standing shape.
/// Feet stay planted.
///
/// `calm` (0..1) damps the voluntary motion; breathing always continues.
pub(crate) fn idle_channels(m: &Model, p: &P, t: f32, calm: f32, breath_period: f32) -> Channels {
    standing(m, p, t, calm, breath_period, 1.0)
}

/// The static standing pose: idle with the motion switched off.
pub(crate) fn stance_channels(m: &Model, p: &P) -> Channels {
    standing(m, p, 0.0, 0.0, SIT_BREATH, 0.0)
}

/// `motion` (0 or 1) switches the time-dependent life (breathing, sway, glances) on or off.
fn standing(m: &Model, p: &P, t: f32, calm: f32, breath_period: f32, motion: f32) -> Channels {
    let mut ch = Channels::new(m, true);
    // Personality: calm creatures move less, energetic ones shift weight and wag more,
    // curious ones look around and swivel their ears more. All factors are 1 at 0.5.
    let en = p.energy - 0.5;
    let cu = p.curiosity - 0.5;
    let live = (1.0 - 0.85 * calm) * (1.0 - 0.8 * (p.calm - 0.5)) * motion;
    let act = 1.0 + 1.6 * en;
    let look_f = 1.0 + 1.4 * cu;
    let ear_f = 1.0 + 2.0 * cu;
    let s = p.spine_sway * 2.0 * act;
    let tl = p.tail_sway * 2.0 * act;
    let th = TAU * t / IDLE_LOOP;
    let breath = (TAU * t / breath_period).sin() * motion;
    // Bold creatures carry their weight forward, timid ones back; heavy bodies centre on the support.
    let dz = (m.com_dz + 0.06 * m.lref * (p.boldness - 0.5)) * (1.0 - calm);

    let (shape, foot_reach) = stance_shape(m, p, 1.0 - calm);
    set_height(m, &mut ch, m.stand_drop(dz.abs() + foot_reach, 0.0), p.posture);
    if let Some(pel) = m.pelvis() {
        ch.trans[pel].z += dz;
        ch.trans[pel].x += 0.012 * m.lref * s * live * th.sin();
        ch.rot[pel] += Vec3::new(0.0, DEG * s * live * (2.0 * th + 0.5).sin(), -1.2 * DEG * s * live * th.sin());
    }
    for &b in m.spine() {
        ch.rot[b].x -= 0.5 * DEG * breath;
        ch.rot[b].y += 0.8 * DEG * s * live * (th - 0.7).sin();
    }
    if let Some(&chest) = m.torso.last() {
        ch.trans[chest].y += 0.006 * m.lref * breath;
    }

    stabilise(m, &mut ch, (p.head_bob * 2.0).clamp(0.0, 1.1));
    carriage(m, &mut ch, p.posture);
    let glance_yaw = 14.0 * DEG * live * look_f * th.sin() * (0.5 + 0.5 * (2.0 * th).cos());
    let glance_pitch = 4.0 * DEG * live * look_f * (2.0 * th + 1.0).sin();
    glance(m, &mut ch, glance_yaw, glance_pitch);

    tail_wave(m, &mut ch, 2.0 * t / IDLE_LOOP, 7.0 * tl * live, 2.0 * tl * live, 0.0, 0.7);
    ear_motion(m, &mut ch, t / IDLE_LOOP, p.ear_twitch * 2.5 * ear_f * motion, 0.0, 0.0);

    for arm in &m.arms {
        ch.rot[arm.upper].x += 2.0 * DEG * live * (th + sx_phase(arm.side)).sin();
        ch.elbow[arm.lower] = arm.flex_sign * 8.0 * DEG;
    }
    if motion > 0.0 {
        let sway = |tt: f32| DEG * s * live * (2.0 * TAU * tt / IDLE_LOOP + 0.5).sin() * 6.0;
        let glance_h = |tt: f32| {
            let a = TAU * tt / IDLE_LOOP;
            14.0 * DEG * live * look_f * a.sin() * (0.5 + 0.5 * (2.0 * a).cos()) * 0.3
        };
        secondary(m, &mut ch, IDLE_LOOP, t, &sway, &|_| 0.0, &glance_h);
    }
    ch.add_scaled(&shape, 1.0);
    ch
}

fn sx_phase(side: Side) -> f32 {
    if side == Side::Left {
        0.0
    } else {
        PI
    }
}

/// Damped-spring follow-through of the tail, ears and neck behind the body's key motion.
/// `tail_yaw`, `tail_pitch` and `ear` are the drive signals (radians) at time `t`; each must
/// be periodic in `period`.
#[allow(clippy::too_many_arguments)]
fn secondary(m: &Model, ch: &mut Channels, period: f32, t: f32, tail_yaw: &dyn Fn(f32) -> f32, tail_pitch: &dyn Fn(f32) -> f32, ear: &dyn Fn(f32) -> f32) {
    let nt = m.tail.len();
    if nt > 0 {
        // Longer, thinner bones are floppier: a lower natural frequency.
        let stages: Vec<Stage> = m.tail.iter().map(|&b| Stage { omega: TAU * 3.2 / m.floppy[b].clamp(0.5, 3.0).sqrt(), zeta: 0.4 }).collect();
        let yaw = chain(tail_yaw, &stages, period, t);
        let pitch = chain(tail_pitch, &stages, period, t);
        for (k, &b) in m.tail.iter().enumerate() {
            ch.rot[b].y += yaw[k] * 1.3 / nt as f32;
            ch.rot[b].x += pitch[k] * 1.3 / nt as f32;
        }
    }
    if !m.ears.is_empty() {
        let stages = [Stage { omega: TAU * 5.5, zeta: 0.3 }, Stage { omega: TAU * 7.0, zeta: 0.3 }];
        let lag = chain(ear, &stages, period, t);
        let d = ear(t);
        for e in &m.ears {
            if let Some(&b) = e.bones.first() {
                ch.rot[b].x += (lag[0] - d) * 0.8;
            }
            if let Some(&b) = e.bones.get(1) {
                ch.rot[b].x += (lag[1] - lag[0]) * 0.8;
            }
        }
    }
}

/// Walk, trot, run or turn at time `t`, from key poses (see `keys.rs`): pelvis height, roll,
/// yaw and lateral shift, trunk flexion and length, chest counter-yaw, head nod and tail swing
/// are interpolated by phase; the feet follow planted stance paths and swing arcs.
pub(crate) fn gait_channels(m: &Model, p: &P, t: f32, g: &Gait) -> Channels {
    let mut ch = Channels::new(m, true);
    let mix = g.kind.mix();
    let phi = t / g.cycle;
    let tn = g.turn;
    let sig = body_signals(m, p, g, phi);
    let dz = m.com_dz + 0.06 * m.lref * (p.boldness - 0.5);
    let biped_run = g.kind == Kind::Run && m.family == Family::Biped;
    let n_sp = m.spine().len().max(1) as f32;
    let nn = m.neck.len().max(1) as f32;

    set_height(m, &mut ch, 0.0, p.posture);
    if let Some(pel) = m.pelvis() {
        ch.trans[pel] += Vec3::new(sig.shift, sig.vert, dz);
        let lean = if biped_run { 3.0 * DEG } else { 0.0 };
        ch.rot[pel] += Vec3::new(lean + m.pitch_bias, sig.yaw + tn * 5.0 * DEG, -sig.roll - tn * 3.0 * DEG);
        for (li, leg) in m.legs.iter().enumerate() {
            let limp = p.limp_of(&leg.id);
            if limp <= 0.0 {
                continue;
            }
            let duty = leg_duty(g, li, limp);
            let u = frac(phi - leg_phase(m, leg, g.kind));
            if u < duty {
                let w = (PI * u / duty).sin();
                ch.trans[pel].y -= 0.05 * m.lref * limp * w;
                ch.trans[pel].x += side_x(leg.side) * 0.012 * m.lref * limp * w;
            }
        }
    }
    for &bn in m.spine() {
        ch.rot[bn] += Vec3::new(sig.flex / n_sp + if biped_run { 2.0 * DEG } else { 0.0 }, sig.chest_yaw / n_sp + tn * 7.0 * DEG, -sig.chest_roll / n_sp);
        ch.trans[bn] += m.axis * (sig.comp / n_sp);
    }

    stabilise(m, &mut ch, (p.head_bob * 2.0).clamp(0.0, 1.1) * (1.0 - tn.abs()));
    carriage(m, &mut ch, p.posture);
    // The head nods against the loading of the forelimbs.
    for &bn in &m.neck {
        ch.rot[bn].x += sig.nod / nn;
    }
    if let Some(&base) = m.neck.first() {
        ch.trans[base].y += sig.bob;
    }
    if let Some(sk) = m.skull {
        ch.rot[sk].x += 0.3 * sig.nod;
    }
    if tn != 0.0 {
        for &bn in &m.neck {
            ch.rot[bn].y += tn * 6.0 * DEG / nn * 2.0;
        }
        if let Some(sk) = m.skull {
            ch.rot[sk].y += tn * 8.0 * DEG;
        }
    }

    tail_wave(m, &mut ch, 0.0, 0.0, 0.0, 12.0 * mix, 0.0);
    ear_motion(m, &mut ch, phi, p.ear_twitch * 2.5 * (1.0 + 2.0 * (p.curiosity - 0.5)), 0.0, 0.0);

    for arm in &m.arms {
        let leg_ph = arm.partner.map(|li| leg_phase(m, &m.legs[li], g.kind)).unwrap_or(if arm.side == Side::Left { 0.0 } else { 0.5 });
        let fwd = -(TAU * frac(phi - leg_ph)).cos();
        let amp = (20.0 + 25.0 * mix) * p.stride_scale.min(1.5) * DEG;
        ch.rot[arm.upper].x -= amp * fwd;
        let (base, extra) = (12.0 + 23.0 * mix, 5.0 + 30.0 * mix);
        ch.elbow[arm.lower] = arm.flex_sign * (base + extra * (0.5 + 0.5 * fwd)) * DEG;
    }

    for li in 0..m.legs.len() {
        let fp = foot_path(m, li, g, p, t);
        ch.feet[li] = Some(FootTarget { pos: fp.pos, pitch: fp.pitch });
    }

    // Follow-through: the tail swings behind the pelvis and bobs behind the body's height, the
    // ears and the neck lag the head and trunk.
    let l = m.lref.max(1e-3);
    let at = |tt: f32| body_signals(m, p, g, tt / g.cycle);
    secondary(m, &mut ch, g.cycle, t, &|tt| at(tt).tail * 4.5, &|tt| -at(tt).vert / l * 1.2, &|tt| {
        let s = at(tt);
        -s.vert / l * 3.0 - s.nod * 0.5
    });
    if !m.neck.is_empty() {
        let lag = chain(&|tt| at(tt).flex, &[Stage { omega: TAU * 3.5, zeta: 0.5 }], g.cycle, t);
        for &bn in &m.neck {
            ch.rot[bn].x += (lag[0] - sig.flex) * 0.5 / nn;
        }
    }

    // Squash and stretch: the neck and tail stretch with the trunk and compress when it gathers.
    let st = (sig.comp / l).clamp(-0.04, 0.04);
    for &bn in &m.neck {
        ch.stretch[bn] += st;
    }
    for &bn in &m.tail {
        ch.stretch[bn] += 0.5 * st;
    }
    ch
}

/// Move each foot forward along the ground just far enough that its leg can fold
/// to the lowered hip with the knee clear of the floor.
fn fit_feet(m: &Model, ch: &mut Channels, hip_drop: impl Fn(&crate::model::Leg) -> f32) {
    for (li, leg) in m.legs.iter().enumerate() {
        let hip = leg.hip - Vec3::new(0.0, hip_drop(leg), 0.0);
        let mut shift = 0.0f32;
        let mut fallback: Option<f32> = None;
        let mut chosen: Option<f32> = None;
        for _ in 0..90 {
            let target = leg.anchor + Vec3::new(0.0, 0.0, shift);
            let sol = solve_leg(leg, hip, target, 0.0);
            let reached = (sol.anchor - target).length() < 0.003;
            let slack = sol.theta > leg.knee.0 * 0.9 && sol.theta < leg.knee.1 * 0.9;
            if reached && slack {
                fallback.get_or_insert(shift);
                if sol.knee.y >= 0.015 {
                    chosen = Some(shift);
                    break;
                }
            }
            shift += 0.01 * leg.length;
        }
        let shift = chosen.or(fallback).unwrap_or(0.0);
        if let Some(f) = ch.feet[li].as_mut() {
            f.pos = Vec3::new(0.0, 0.0, shift);
        }
    }
}

/// Offsets that take the standing idle pose to a sit.
pub(crate) fn sit_static(m: &Model) -> Channels {
    let mut st = Channels::offsets(m);
    let drop_idle = m.stand_drop(0.0, 0.0);
    let mut hind_drop = 0.0f32;
    let mut all_drop = 0.0f32;
    if let Some(pel) = m.pelvis() {
        if m.family == Family::Quadruped {
            let front: Vec<f32> = m.legs.iter().filter(|l| l.group == Group::Front).map(|l| l.hip.z).collect();
            let reach = if front.is_empty() { 0.37 } else { (front.iter().sum::<f32>() / front.len() as f32 - m.bind_wp[pel].z).max(0.15) };
            let sin_a = (0.42 * m.lref / reach).clamp(0.0, 0.4);
            let alpha = sin_a.asin();
            hind_drop = reach * sin_a;
            st.trans[pel].y -= hind_drop;
            st.rot[pel].x -= alpha;
            let nn = m.neck.len().max(1) as f32;
            for &b in &m.neck {
                st.rot[b].x += alpha * 0.45 / nn;
            }
            if let Some(sk) = m.skull {
                st.rot[sk].x += alpha * 0.25;
            }
        } else {
            all_drop = 0.34 * m.lref;
            st.trans[pel].y -= all_drop;
            st.rot[pel].x += 6.0 * DEG;
            for &b in m.spine() {
                st.rot[b].x += 5.0 * DEG;
            }
            for &b in &m.neck {
                st.rot[b].x -= 4.0 * DEG;
            }
        }
    }
    fit_feet(m, &mut st, |leg| drop_idle + all_drop + if leg.group == Group::Hind { hind_drop } else { 0.0 });
    st
}

/// Offsets that take the standing idle pose to lying down.
pub(crate) fn rest_static(m: &Model) -> Channels {
    let mut st = Channels::offsets(m);
    let drop_idle = m.stand_drop(0.0, 0.0);
    let mean_hip = if m.legs.is_empty() { m.lref } else { m.legs.iter().map(|l| l.hip.y).sum::<f32>() / m.legs.len() as f32 };
    // A horizontal trunk on two or more limb pairs lies down on its belly; an upright or
    // leaning one sinks back onto its haunches.
    let horizontal = matches!(m.family, Family::Quadruped | Family::Multiped);
    let total = if horizontal {
        let belly = m.belly_y.unwrap_or(0.7 * mean_hip) - 0.025;
        belly.clamp(0.3 * m.lref, 0.9 * mean_hip)
    } else {
        0.5 * m.lref
    };
    let extra = (total - drop_idle).max(0.0);
    if let Some(pel) = m.pelvis() {
        st.trans[pel].y -= extra;
        if !horizontal {
            st.rot[pel].x += 8.0 * DEG;
            for &b in m.spine() {
                st.rot[b].x += 7.0 * DEG;
            }
        }
    }
    for &b in &m.neck {
        st.rot[b].x += 12.0 * DEG;
    }
    if let Some(sk) = m.skull {
        st.rot[sk].x += 8.0 * DEG;
    }
    fit_feet(m, &mut st, |_| drop_idle + extra);
    st
}

/// Expressive loops. `expr` is one of `alert`, `happy`, `shy`, `shake`.
pub(crate) fn express_channels(m: &Model, p: &P, t: f32, expr: &str) -> Channels {
    let mut p2 = p.clone();
    let calm = match expr {
        "alert" => {
            p2.posture = (p.posture + 0.8).clamp(-1.0, 1.0);
            0.9
        }
        "happy" => {
            p2.posture = (p.posture + 0.2).clamp(-1.0, 1.0);
            0.0
        }
        "shy" => {
            p2.posture = (p.posture - 0.8).clamp(-1.0, 1.0);
            0.7
        }
        _ => 1.0,
    };
    let mut ch = idle_channels(m, &p2, t, calm, SIT_BREATH);
    let tl = p.tail_sway * 2.0;
    let nn = m.neck.len().max(1) as f32;
    match expr {
        "alert" => {
            for ear in &m.ears {
                for (j, &b) in ear.bones.iter().enumerate() {
                    ch.rot[b].x += if j == 0 { 10.0 } else { 6.0 } * DEG;
                }
            }
            tail_wave(m, &mut ch, 0.0, 0.0, 0.0, 25.0, 0.0);
            // Standing tall: the legs straighten a little, whatever the body plan.
            if let Some(pel) = m.pelvis() {
                ch.trans[pel].y += (0.8 * m.stand_headroom()).min(0.03 * m.lref);
            }
            // Stretch up through the spine as well, so bodies with no leg headroom still rise.
            let n = m.spine().len().max(1) as f32;
            for &b in m.spine() {
                ch.trans[b] += m.axis * (0.025 * m.lref / n);
            }
        }
        "happy" => {
            if let Some(pel) = m.pelvis() {
                ch.trans[pel].y -= 0.02 * m.lref * 0.5 * (1.0 - (TAU * t).cos());
            }
            tail_wave(m, &mut ch, 2.0 * t, 22.0 * (0.5 + 0.5 * tl), 0.0, 10.0, 0.6);
            for ear in &m.ears {
                let sx = side_x(ear.side);
                for &b in &ear.bones {
                    ch.rot[b].x -= 5.0 * DEG;
                    ch.rot[b].z -= sx * 8.0 * DEG;
                }
            }
        }
        "shy" => {
            for &b in &m.neck {
                ch.rot[b].x += 10.0 * DEG / nn * 2.0;
                ch.rot[b].y -= 8.0 * DEG / nn * 2.0;
            }
            if let Some(sk) = m.skull {
                ch.rot[sk].x += 8.0 * DEG;
                ch.rot[sk].y -= 8.0 * DEG;
            }
            tail_wave(m, &mut ch, 0.0, 0.0, 0.0, -60.0, 0.0);
            for ear in &m.ears {
                for (j, &b) in ear.bones.iter().enumerate() {
                    ch.rot[b].x -= if j == 0 { 22.0 } else { 10.0 } * DEG;
                }
            }
        }
        _ => {
            let mut order: Vec<(usize, f32)> = Vec::new();
            if let Some(sk) = m.skull {
                order.push((sk, 10.0));
            }
            order.extend(m.neck.iter().rev().map(|&b| (b, 8.0)));
            order.extend(m.torso.iter().rev().map(|&b| (b, 5.0)));
            order.extend(m.tail.iter().map(|&b| (b, 8.0)));
            for (i, (b, amp)) in order.iter().enumerate() {
                let a = amp * DEG * (TAU * 5.0 * t - 0.45 * i as f32).sin();
                ch.rot[*b] += m.axis * a;
            }
        }
    }
    ch
}
