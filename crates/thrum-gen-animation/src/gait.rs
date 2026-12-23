//! Gait timing, per-leg phases and contact-aware foot paths.
//!
//! Everything is expressed in the treadmill frame: the body stays over the
//! origin and the ground slides backward under it at the body speed.

use crate::ik::{solve_leg, solve_once};
use crate::keys::{keyset, sample};
use crate::model::{Family, Group, Leg, Model, DEG};
use crate::params::P;
use glam::{Quat, Vec3};
use std::f32::consts::{PI, TAU};
use thrum_gen_core::Side;

const GRAVITY: f32 = 9.81;

/// A locomotion gait family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Walk,
    Trot,
    Run,
}

impl Kind {
    /// Distance covered per cycle as a multiple of the leg length, and the
    /// Froude-style cycle constant in `cycle = c * sqrt(leg / g)`.
    fn constants(self) -> (f32, f32) {
        match self {
            Kind::Walk => (0.9, 3.4),
            Kind::Trot => (1.25, 2.8),
            Kind::Run => (1.6, 2.2),
        }
    }
    /// How far the motion has moved from a walk toward a run, `0..1`.
    pub fn mix(self) -> f32 {
        match self {
            Kind::Walk => 0.0,
            Kind::Trot => 0.5,
            Kind::Run => 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Gait {
    pub kind: Kind,
    pub stride: f32,
    pub cycle: f32,
    pub speed: f32,
    pub duty: f32,
    /// Turning command `-1..1` (positive turns left).
    pub turn: f32,
    /// Yaw rate in rad/s (positive turns left).
    pub omega: f32,
    /// Gain on the vertical bob from body mass and energy.
    pub bounce_f: f32,
    /// Extra lateral offset of each foot from its bind position (m), left foot positive.
    pub width: f32,
    /// Mean of `vault` (m): how far the hips ride below the key heights on average.
    pub base_drop: f32,
    /// Extra lowering of the hips (m) at each of `VAULT_N` evenly spaced cycle phases: the hip
    /// is lowest at double support and rises over the planted foot, just enough for every leg to
    /// reach. Zero where the legs reach without it.
    pub vault: [f32; VAULT_N],
    /// Per-leg fraction of the stance a leg uses (1 is the full stride; less shortens the
    /// leg's stride because it could not reach the full one at the key heights).
    pub leg_f: [f32; MAX_LEGS],
    /// Share of the keys' upward excursion (the rise of the pelvis and the extension of the
    /// trunk) that the legs' reach allows; 1 when they reach it all.
    pub up_scale: f32,
}

pub(crate) const MAX_LEGS: usize = 8;
/// Samples of the hip vault table, evenly spaced over the cycle.
pub(crate) const VAULT_N: usize = 32;
/// Smallest fraction of the stride a leg is shortened to when it cannot reach the full one.
const MIN_LEG_F: f32 = 0.85;
/// Largest share of the belly's bind clearance the body is lowered by to let the legs reach.
const BELLY_DROP_SHARE: f32 = 0.4;
/// Share of the stance at which the heel starts to roll up, and the roll (rad) at toe-off.
const TOE_START: f32 = 0.72;
const TOE_AMP: f32 = 0.32;
/// Smallest gap between same-side fore and hind ankles, as a share of the trunk length.
const MIN_SEPARATION: f32 = 0.2;
/// Smallest share of the nominal stride the fit shortens the stride to.
const MIN_STRIDE_F: f32 = 0.3;
/// Share of its reach a leg may use at the key heights (the IK clamps at 0.98).
const GAIT_REACH_USE: f32 = 0.97;
/// Largest distance, as a share of the leg's length, between a foot's target and where the leg
/// solved with its joint limits puts it, for the leg to count as reaching the target.
const LAND_TOLERANCE: f32 = 0.003;

pub(crate) fn frac(x: f32) -> f32 {
    x - x.floor()
}

/// Stance fraction of the cycle from the body plan and the creature's heft.
pub(crate) fn base_duty(m: &Model, kind: Kind) -> f32 {
    let (base, per_heft, lo, hi) = match (m.family, kind) {
        (Family::Biped, Kind::Walk) => (0.6, 0.04, 0.5, 0.75),
        (Family::Biped, Kind::Trot) => (0.45, 0.02, 0.4, 0.55),
        (Family::Biped, Kind::Run) => (0.38, 0.02, 0.25, 0.48),
        (_, Kind::Walk) => (0.65, 0.04, 0.55, 0.8),
        (_, Kind::Trot) => (0.52, 0.015, 0.5, 0.58),
        (_, Kind::Run) => (0.4, 0.02, 0.28, 0.5),
    };
    (base + per_heft * m.heft).clamp(lo, hi)
}

pub(crate) fn make_gait(m: &Model, p: &P, kind: Kind, speed: Option<f32>, turn: f32) -> Gait {
    let (k, c) = kind.constants();
    // Anatomy first: heavier bodies take slightly shorter strides, wider stance, less bounce.
    let stride_f = (1.0 - 0.05 * m.heft) * (1.0 + 0.3 * (p.boldness - 0.5));
    let cadence_f = (1.0 + 0.6 * (p.energy - 0.5)) * (1.0 + 0.25 * (0.5 - p.boldness));
    let stride = p.stride_scale * k * m.lref * stride_f;
    let duty = base_duty(m, kind);
    let bounce_f = ((1.0 - 0.18 * m.heft) * (1.0 + (p.energy - 0.5))).max(0.1);
    let width = 0.03 * m.lref * m.heft;
    let natural = c * (m.lref / GRAVITY).sqrt() / (p.cadence_scale * cadence_f);
    let cycle = match speed {
        Some(s) if s.is_finite() && s > 1e-4 => (stride / s).clamp(0.2, 4.0),
        _ => natural.clamp(0.2, 4.0),
    };
    let speed = stride / cycle;
    let turn = if turn.is_finite() { turn.clamp(-1.0, 1.0) } else { 0.0 };
    let mut g = Gait {
        kind,
        stride,
        cycle,
        speed,
        duty,
        turn,
        omega: turn * speed / (2.5 * m.lref),
        bounce_f,
        width,
        base_drop: 0.0,
        vault: [0.0; VAULT_N],
        leg_f: [1.0; MAX_LEGS],
        up_scale: 1.0,
    };
    // The fit never sees a limp: it is applied afterwards to the limping leg's duty alone.
    let mut healthy = p.clone();
    healthy.limp.clear();
    fit_legs(m, &healthy, &mut g);
    g
}

/// Cycle phases at which the hind (pelvis) and front girdles touch down: the left leg of each.
pub(crate) fn girdle_refs(m: &Model, kind: Kind) -> (f32, f32) {
    let left = |pred: &dyn Fn(Group) -> bool| m.legs.iter().find(|l| l.side == Side::Left && pred(l.group)).map(|l| leg_phase(m, l, kind));
    let hind = left(&|g| matches!(g, Group::Hind | Group::Biped)).or_else(|| m.legs.first().map(|l| leg_phase(m, l, kind))).unwrap_or(0.0);
    let front = left(&|g| g == Group::Front).unwrap_or(hind);
    (hind, front)
}

/// Mean half stance width: the lateral distance of the feet from the midline.
pub(crate) fn half_width(m: &Model) -> f32 {
    if m.legs.is_empty() {
        0.1 * m.lref
    } else {
        (m.legs.iter().map(|l| l.anchor.x.abs()).sum::<f32>() / m.legs.len() as f32).max(0.02 * m.lref)
    }
}

/// The key-driven channels of the body at a cycle phase, in metres and radians.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Sig {
    pub vert: f32,
    pub comp: f32,
    pub flex: f32,
    pub nod: f32,
    /// Positive with the left side loaded (the left hip drops).
    pub roll: f32,
    pub yaw: f32,
    pub shift: f32,
    pub chest_yaw: f32,
    pub chest_roll: f32,
    pub tail: f32,
    /// Vertical bob of the neck base (m).
    pub bob: f32,
}

/// Largest sine of trunk flexion that keeps the front hips' vertical swing within a share of
/// the leg length: a long trunk on short legs flexes less.
fn flex_cap(m: &Model) -> f32 {
    let pel_z = m.pelvis().map_or(0.0, |b| m.bind_wp[b].z);
    let lever = m.legs.iter().filter(|l| l.group == Group::Front).map(|l| l.hip.z - pel_z).fold(0.0f32, f32::max);
    if lever > 1e-3 {
        (0.06 * m.lref / lever).clamp(0.0, 0.12)
    } else {
        0.12
    }
}

/// Lowering of the hips (m) at cycle phase `phi`, from the table, eased between its samples.
pub(crate) fn vault_at(table: &[f32; VAULT_N], phi: f32) -> f32 {
    let x = (phi - phi.floor()) * VAULT_N as f32;
    let i = x.floor();
    let t = x - i;
    let i = (i as usize) % VAULT_N;
    let j = (i + 1) % VAULT_N;
    let e = 0.5 - 0.5 * (PI * t).cos();
    table[i] + (table[j] - table[i]) * e
}

pub(crate) fn body_signals(m: &Model, p: &P, g: &Gait, phi: f32) -> Sig {
    let ks = keyset(m.family, g.kind);
    let (rh, rf) = girdle_refs(m, g.kind);
    let (ph, pf) = (phi - rh, phi - rf);
    let tn = g.turn.abs();
    let osc = 1.0 - 0.75 * tn;
    let bg = p.bounce * 2.0 * g.bounce_f;
    let act = 1.0 + 1.6 * (p.energy - 0.5);
    let sg = p.spine_sway * 2.0 * act * osc;
    let tg = p.tail_sway * 2.0 * act * osc;
    let l = m.lref;
    let cap = flex_cap(m);
    Sig {
        vert: {
            let v = sample(&ks.vert, ph, false) * l * bg;
            let v = if v > 0.0 { v * g.up_scale } else { v };
            v - vault_at(&g.vault, phi)
        },
        comp: sample(&ks.comp, ph, false) * l * bg,
        flex: {
            let f = (sample(&ks.flex, ph, false) * DEG * bg * 1.4).clamp(-cap, cap);
            if f < 0.0 {
                f * g.up_scale
            } else {
                f
            }
        },
        nod: sample(&ks.nod, pf, false) * DEG * 1.5 * (0.5 + 0.5 * bg) * (1.0 - tn),
        roll: sample(&ks.roll, ph, true) * DEG * sg,
        yaw: sample(&ks.yaw, ph, true) * DEG * sg,
        shift: sample(&ks.shift, ph, true) * half_width(m) * sg,
        chest_yaw: sample(&ks.chest_yaw, ph, true) * DEG * sg,
        chest_roll: sample(&ks.chest_roll, pf, true) * DEG * sg,
        tail: sample(&ks.tail, ph, true) * DEG * tg,
        // The head is lowest as a forelimb touches down and highest at mid-stance.
        bob: -(TAU * 2.0 * pf).cos() * 0.05 * l * (0.5 + 0.5 * bg) * (p.head_bob * 2.0).min(2.0) * (1.0 - tn),
    }
}

/// Where a leg's hip moves (x, y, z, metres) from its bind position under the key channels.
fn hip_offset(m: &Model, p: &P, leg: &Leg, sig: &Sig) -> Vec3 {
    let front = leg.group == Group::Front;
    let x = leg.hip.x;
    let mut dy = sig.vert - x * sig.roll.sin();
    let mut dz = m.com_dz + 0.06 * m.lref * (p.boldness - 0.5) - x * sig.yaw.sin();
    if front {
        let pel_z = m.pelvis().map_or(0.0, |b| m.bind_wp[b].z);
        let lever = leg.hip.z - pel_z;
        dy += -x * sig.chest_roll.sin() - lever * sig.flex.sin();
        dz += sig.comp - x * sig.chest_yaw.sin();
    }
    Vec3::new(sig.shift, dy, dz)
}

/// Where the ankle of a leg is when its foot anchor is at `fp`: the anchor stays put and the
/// foot rolls about it.
fn ankle_of(leg: &Leg, fp: &FootPath) -> Vec3 {
    fp.pos + Quat::from_rotation_x(fp.pitch) * (leg.ankle - leg.anchor)
}

/// Hip-to-ankle distance of leg `li` at time `t`, with the leg's stance scaled by `f`. A
/// rolled foot is solved with the real leg IK, so the ankle's own limits count.
fn reach_dist(m: &Model, p: &P, g: &Gait, sig: &Sig, li: usize, t: f32, f: f32) -> f32 {
    let leg = &m.legs[li];
    let hip = leg.hip + hip_offset(m, p, leg, sig);
    let fp = foot_path_f(m, li, g, p, t, f);
    if fp.pitch.abs() > 1e-4 {
        solve_once(leg, hip, fp.pos, fp.pitch).reach
    } else {
        (ankle_of(leg, &fp) - hip).length()
    }
}

fn sample_time(g: &Gait, s: usize) -> f32 {
    s as f32 / VAULT_N as f32 * g.cycle
}

/// Whether leg `li` reaches every foot target of the cycle with its stance scaled by `f`.
///
/// Reaching is judged by the leg as built, not only by its bone lengths: the foot must also land
/// on its target when the leg is solved with its joint limits (a knee that may not open past its
/// limit, an ankle that may not turn far enough), so a leg set at other angles than the role's
/// own (a bird's femur forward, a long metatarsus) shortens its stride instead of sliding.
fn reaches(m: &Model, p: &P, g: &Gait, sigs: &[Sig], li: usize, f: f32) -> bool {
    let leg = &m.legs[li];
    let limit = GAIT_REACH_USE * leg.dmax();
    let tol = LAND_TOLERANCE * leg.length;
    sigs.iter().enumerate().all(|(s, sig)| {
        let t = sample_time(g, s);
        if reach_dist(m, p, g, sig, li, t, f) > limit {
            return false;
        }
        let fp = foot_path_f(m, li, g, p, t, f);
        let hip = leg.hip + hip_offset(m, p, leg, sig);
        solve_leg(leg, hip, fp.pos, fp.pitch).anchor.distance(fp.pos) <= tol
    })
}

fn signals(m: &Model, p: &P, g: &Gait) -> Vec<Sig> {
    (0..VAULT_N).map(|s| body_signals(m, p, g, s as f32 / VAULT_N as f32)).collect()
}

/// How far the hips may ride below the key heights: the mean over the cycle may be a share
/// (`body_drop_max`) of the hip height, and the brief dip at double support up to three times
/// that, within a share of the belly's clearance. Returns `(mean, peak)`.
fn max_lowering(m: &Model, p: &P) -> (f32, f32) {
    let mean = p.body_drop_max * m.legs.iter().map(|l| l.hip.y).fold(0.0, f32::max);
    let mut peak = 3.0 * mean;
    if let Some(belly) = m.belly_y.filter(|y| *y > 1e-4) {
        peak = peak.min(BELLY_DROP_SHARE * belly);
    }
    (mean.min(peak), peak)
}

/// Lowering of the hips (m) that leg `li` needs at sample `s` to reach its foot, with the
/// stance scaled by `f`; infinite when the foot is out of reach sideways or along the body.
fn need_lowering(m: &Model, p: &P, g: &Gait, sig: &Sig, li: usize, s: usize, f: f32) -> f32 {
    let leg = &m.legs[li];
    let hip = leg.hip + hip_offset(m, p, leg, sig);
    let ankle = ankle_of(leg, &foot_path_f(m, li, g, p, sample_time(g, s), f));
    let limit = 0.995 * GAIT_REACH_USE * leg.dmax();
    let (dx, dz) = (ankle.x - hip.x, ankle.z - hip.z);
    let room = limit * limit - dx * dx - dz * dz;
    if room <= 0.0 {
        return f32::INFINITY;
    }
    ((hip.y - ankle.y) - room.sqrt()).max(0.0)
}

/// Fit the hip vault for the current stride and rise: the table of lowerings that lets every
/// leg reach, widened a little and eased so the body glides. Returns whether it stays within `cap`.
fn fit_vault(m: &Model, p: &P, g: &mut Gait, caps: (f32, f32), f: f32) -> bool {
    let (mean_cap, cap) = caps;
    g.vault = [0.0; VAULT_N];
    let sigs = signals(m, p, g);
    let mut raw = [0.0f32; VAULT_N];
    for (s, sig) in sigs.iter().enumerate() {
        for li in 0..m.legs.len() {
            raw[s] = raw[s].max(need_lowering(m, p, g, sig, li, s, f));
        }
    }
    if g.kind != Kind::Walk {
        // A trot or run is lowest at mid-stance and highest in flight, the opposite of a walk's
        // vault: its keyed bounce stays and the whole trajectory is lowered by a constant.
        let need = raw.iter().cloned().fold(0.0f32, f32::max);
        g.vault = [need.min(mean_cap); VAULT_N];
        g.base_drop = g.vault[0];
        return need <= mean_cap;
    }
    let mut ok = raw.iter().all(|v| *v <= cap);
    for v in raw.iter_mut() {
        *v = v.min(cap);
    }
    // Widen every need by two samples each way, then ease with a three-tap filter: the result
    // never drops below the need at any sample.
    let mut wide = [0.0f32; VAULT_N];
    for (s, w) in wide.iter_mut().enumerate() {
        for d in 0..5 {
            *w = w.max(raw[(s + VAULT_N + d - 2) % VAULT_N]);
        }
    }
    for s in 0..VAULT_N {
        let v = 0.25 * wide[(s + VAULT_N - 1) % VAULT_N] + 0.5 * wide[s] + 0.25 * wide[(s + 1) % VAULT_N];
        g.vault[s] = v.min(cap);
    }
    // A heavy body rides flatter: the vault's swing about its mean scales with the bounce gain,
    // and the mean rises by what the flatter swing gives up, so every leg still reaches.
    let amp = g.bounce_f.clamp(0.3, 1.0);
    if amp < 1.0 {
        let mean = g.vault.iter().sum::<f32>() / VAULT_N as f32;
        let dmax = g.vault.iter().map(|v| v - mean).fold(0.0f32, f32::max);
        for v in g.vault.iter_mut() {
            *v = (mean + amp * (*v - mean) + (1.0 - amp) * dmax).max(0.0);
        }
    }
    g.base_drop = g.vault.iter().sum::<f32>() / VAULT_N as f32;
    ok &= g.base_drop <= mean_cap;
    ok
}

/// One attempt at a stride and rise: fit the vault, then check with the final hip motion.
fn try_fit(m: &Model, p: &P, g: &mut Gait, caps: (f32, f32), f: f32) -> bool {
    if !fit_vault(m, p, g, caps, f) {
        return false;
    }
    let sigs = signals(m, p, g);
    (0..m.legs.len()).all(|li| reaches(m, p, g, &sigs, li, f))
}

/// Whether same-side fore and hind ankles stay clear of each other in side view.
fn separated(m: &Model, p: &P, g: &Gait) -> bool {
    let (Some(&first), Some(&last)) = (m.torso.first(), m.torso.last()) else {
        return true;
    };
    let trunk = (m.bind_wp[last] - m.bind_wp[first]).length();
    if trunk < 1e-4 {
        return true;
    }
    let z = |li: usize, t: f32| {
        let leg = &m.legs[li];
        ankle_of(leg, &foot_path_f(m, li, g, p, t, 1.0)).z
    };
    for (fi, fl) in m.legs.iter().enumerate().filter(|(_, l)| l.group == Group::Front) {
        for (hi, _) in m.legs.iter().enumerate().filter(|(_, l)| l.group == Group::Hind && l.side == fl.side) {
            for s in 0..VAULT_N {
                let t = sample_time(g, s);
                if (z(fi, t) - z(hi, t)).abs() < MIN_SEPARATION * trunk {
                    return false;
                }
            }
        }
    }
    true
}

/// Decide the stride, the rise and the hip vault. The hips ride over each planted foot: lowest
/// at double support, higher at mid-stance, lowered just enough (up to the allowed drop) for
/// every leg to reach its stride extremes with the foot rolled up at toe-off. A stride that
/// cannot be reached within the allowed drop is shortened. The hip motion the fit checks is the
/// one `body_signals` returns, which the pose also uses.
fn fit_legs(m: &Model, p: &P, g: &mut Gait) {
    if m.legs.is_empty() || m.legs.len() > MAX_LEGS {
        return;
    }
    let caps = max_lowering(m, p);
    // A trot keeps one diagonal pair on the ground at all times, so it cannot shorten its stance
    // below half the cycle.
    let min_f = if g.kind == Kind::Trot { (0.5 / g.duty).clamp(MIN_LEG_F, 1.0) } else { MIN_LEG_F };
    let nominal = g.stride;
    let mut fitted;
    loop {
        // First give up the keys' upward excursion; the hips are lowered (the vault) only where
        // the legs cannot reach otherwise, so bent legs keep the keys' heights untouched.
        fitted = false;
        for up in [1.0f32, 0.75, 0.5, 0.25, 0.0] {
            g.up_scale = up;
            g.vault = [0.0; VAULT_N];
            g.base_drop = 0.0;
            let sigs = signals(m, p, g);
            if (0..m.legs.len()).all(|li| reaches(m, p, g, &sigs, li, min_f)) {
                fitted = true;
                break;
            }
        }
        if !fitted {
            g.up_scale = 0.0;
            fitted = try_fit(m, p, g, caps, min_f);
        }
        if fitted && separated(m, p, g) {
            break;
        }
        if p.stride_scale <= 1.0 && g.stride > MIN_STRIDE_F * nominal {
            g.stride *= 0.92;
            g.speed = g.stride / g.cycle;
        } else {
            break;
        }
    }
    if !fitted {
        g.up_scale = 0.0;
        fit_vault(m, p, g, caps, min_f);
    }
    let sigs = signals(m, p, g);
    for li in 0..m.legs.len() {
        g.leg_f[li] = [1.0, 0.95, 0.9].into_iter().find(|f| *f >= min_f && reaches(m, p, g, &sigs, li, *f)).unwrap_or(min_f);
    }
}

/// Phase (fraction of the cycle) at which this leg touches down.
pub(crate) fn leg_phase(m: &Model, leg: &Leg, kind: Kind) -> f32 {
    let left = leg.side == Side::Left;
    match m.family {
        Family::Quadruped => match (leg.group, left, kind) {
            (Group::Hind, true, Kind::Walk) => 0.0,
            (Group::Front, true, Kind::Walk) => 0.25,
            (Group::Hind, false, Kind::Walk) => 0.5,
            (Group::Front, false, Kind::Walk) => 0.75,
            (Group::Front, true, _) | (Group::Hind, false, _) => 0.0,
            (_, _, Kind::Trot | Kind::Run) => 0.5,
            (_, true, Kind::Walk) => 0.0,
            (_, false, Kind::Walk) => 0.5,
        },
        _ => {
            if left {
                0.0
            } else {
                0.5
            }
        }
    }
}

/// Stance duty of one leg: shortened when the leg could not reach the full stride, and by a limp.
pub(crate) fn leg_duty(g: &Gait, li: usize, limp: f32) -> f32 {
    (g.duty * g.leg_f.get(li).copied().unwrap_or(1.0) * (1.0 - 0.35 * limp)).clamp(0.05, 0.95)
}

fn sinc(a: f32) -> f32 {
    if a.abs() < 1e-3 {
        1.0 - a * a / 6.0
    } else {
        a.sin() / a
    }
}

fn one_minus_cos_over(a: f32) -> f32 {
    if a.abs() < 1e-3 {
        a / 2.0 - a * a * a / 24.0
    } else {
        (1.0 - a.cos()) / a
    }
}

pub(crate) struct FootPath {
    pub pos: Vec3,
    pub pitch: f32,
}

/// Position on the ground of a planted point that passes through the leg's
/// neutral anchor position `tau` seconds after the middle of the stance.
fn planted(leg: &Leg, g: &Gait, tau: f32, off: f32) -> Vec3 {
    let a = g.omega * tau;
    let bx = g.speed * tau * one_minus_cos_over(a);
    let bz = g.speed * tau * sinc(a);
    let qx = leg.anchor.x + off - bx;
    let qz = leg.anchor.z - bz;
    let (s, c) = a.sin_cos();
    Vec3::new(qx * c - qz * s, leg.anchor.y, qx * s + qz * c)
}

/// Where the foot anchor of leg `leg` should be at time `t`.
pub(crate) fn foot_path(m: &Model, li: usize, g: &Gait, p: &P, t: f32) -> FootPath {
    foot_path_f(m, li, g, p, t, g.leg_f.get(li).copied().unwrap_or(1.0))
}

/// Roll (rad, toe down) of the foot at toe-off: the heel lifts while the anchor stays planted.
fn toe_off(leg: &Leg, g: &Gait) -> f32 {
    (TOE_AMP + 0.1 * g.kind.mix()).min(leg.toe_safe).max(0.0)
}

/// [`foot_path`] with the leg's stride fraction `f` given explicitly.
fn foot_path_f(m: &Model, li: usize, g: &Gait, p: &P, t: f32, f: f32) -> FootPath {
    let leg = &m.legs[li];
    let limp = p.limp_of(&leg.id);
    let duty = (g.duty * f * (1.0 - 0.35 * limp)).clamp(0.05, 0.95);
    let u = frac(t / g.cycle - leg_phase(m, leg, g.kind));
    let off = match leg.side {
        Side::Left => g.width,
        Side::Right => -g.width,
        Side::Center => 0.0,
    };
    let t_st = duty * g.cycle;
    let roll = toe_off(leg, g);
    if u < duty {
        let s = u / duty;
        let r = ((s - TOE_START) / (1.0 - TOE_START)).clamp(0.0, 1.0);
        let pitch = roll * r * r * (3.0 - 2.0 * r);
        FootPath { pos: planted(leg, g, (s - 0.5) * t_st, off), pitch }
    } else {
        let q = (u - duty) / (1.0 - duty);
        let lo = planted(leg, g, 0.5 * t_st, off);
        let td = planted(leg, g, -0.5 * t_st, off);
        let e = q - (TAU * q).sin() / TAU;
        let mut pos = lo.lerp(td, e);
        // A run dips the body low, so its swing legs lift a little less to stay inside the knee's range.
        let lift = p.step_height * (1.0 - 0.2 * g.kind.mix()) * leg.length * (1.0 - 0.4 * limp);
        let s = (PI * q).sin();
        // The roll of toe-off fades out early in the swing; the swing's own pitch ramps in and out
        // with the lift so it and its slope vanish at both ends.
        let hold = if q < 0.3 { 0.5 + 0.5 * (PI * q / 0.3).cos() } else { 0.0 };
        let pitch = 0.45 * (TAU * q).sin() * s * s + roll * hold;
        // Pitching about the anchor swings the ends of the foot below it; lift by that much. A
        // toe-down roll only lifts the heel, up to what the toe can take.
        let sp = pitch.sin();
        let drop = if sp < 0.0 { leg.foot_reach * -sp } else { leg.foot_reach * (sp - leg.toe_safe.sin()).max(0.0) };
        pos.y = (pos.y + lift * s * s).max(0.0) + drop;
        FootPath { pos, pitch }
    }
}
