//! Emotion layer: face controls plus body language, layered on any animation.
//!
//! An emotion is a [`Spec`] of targets at full intensity. [`apply`] scales every target by
//! the (personality-adjusted) intensity and adds it to the animation's channels, so the
//! base pose is untouched at intensity zero. Face controls that the rig does not have are
//! skipped silently; body language uses the ordinary spine, neck, tail, ear and foot
//! channels, and the feet keep their ground targets so the leg IK re-plants them.

use crate::channels::{side_x, smooth01, Channels, IDLE_LOOP};
use crate::model::{Control, Model, DEG};
use crate::params::P;
use crate::pose::Built;
use glam::Vec3;
use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};
use thrum_gen_core::{Emotion, OntogenError, Result, Side};

/// Emotion names, in the order of `docs/organism.md` section 11.
pub const EMOTIONS: [&str; 8] = ["neutral", "curiosity", "happiness", "fear", "anger", "fatigue", "affection", "alertness"];

/// Largest pitch (degrees) the emotions add by their carriage terms; the measured head pitch
/// stays within 20 degrees with the idle sway on top.
pub(crate) const HEAD_PITCH_LIMIT: f32 = 16.0;

/// Targets of one emotion at intensity one. Angles are degrees, `*_frac` and lid values
/// are fractions of a control's joint range, lengths are fractions of the leg length.
#[derive(Clone, Copy, Default)]
pub(crate) struct Spec {
    // Face. Lids: -1 wide open .. +1 closed.
    pub lid_up: f32,
    pub lid_lo: f32,
    /// Brow lowering toward the eye (positive) or raising (negative), per side.
    pub brow_l: f32,
    pub brow_r: f32,
    /// Raise (positive) or drop (negative) the inner end of both brows.
    pub brow_in: f32,
    /// Mean jaw opening and the amplitude of its panting, as fractions of the range.
    pub jaw: f32,
    pub pant: f32,
    /// Gaze darting amplitude (deg) and a steady downward gaze (deg).
    pub dart_yaw: f32,
    pub dart_pitch: f32,
    pub gaze_down: f32,
    /// Ears: forward (positive) or back, outward swing, and an extra swing of the left ear only.
    pub ear_fwd: f32,
    pub ear_side: f32,
    pub ear_swivel: f32,
    /// Blinks per second and the duration of one blink in seconds.
    pub blink_rate: f32,
    pub blink_s: f32,
    // Body.
    pub posture: f32,
    pub neck_up: f32,
    pub skull_up: f32,
    /// Forward (positive) or back shift of the neck's base, as a fraction of the leg length.
    pub neck_fwd: f32,
    pub roll: f32,
    pub crouch: f32,
    pub shift: f32,
    pub spine: f32,
    pub arch: f32,
    pub tail_lift: f32,
    pub tail_wag: f32,
    pub wag_hz: f32,
    pub tail_damp: f32,
    pub width: f32,
    pub bounce: f32,
    /// How much the idle's voluntary motion is damped.
    pub calm: f32,
    /// Blend-shape weights at intensity one (`smile`, `snarl`, `wide.left`, ...).
    pub morphs: &'static [(&'static str, f32)],
}

fn spec(name: &str) -> Option<Spec> {
    let n = Spec { blink_rate: 0.25, blink_s: 0.18, ..Spec::default() };
    Some(match name {
        "neutral" => n,
        "curiosity" => Spec {
            lid_up: -0.5,
            lid_lo: -0.2,
            brow_l: -1.0,
            brow_r: 0.0,
            brow_in: 0.0,
            ear_fwd: 14.0,
            ear_swivel: 20.0,
            blink_rate: 0.2,
            posture: 0.35,
            neck_up: 8.0,
            skull_up: -5.0,
            roll: 18.0,
            shift: 0.03,
            spine: 0.04,
            calm: 0.2,
            jaw: 0.0,
            morphs: &[("brow_up.left", 0.9), ("wide.left", 0.5), ("wide.right", 0.5), ("pucker", 0.2)],
            ..n
        },
        "happiness" => Spec {
            lid_up: 0.15,
            lid_lo: 0.6,
            brow_l: -0.3,
            brow_r: -0.3,
            jaw: 0.43,
            pant: 0.08,
            ear_side: 10.0,
            blink_rate: 0.3,
            posture: 0.3,
            neck_up: 4.0,
            skull_up: 2.0,
            bounce: 0.02,
            tail_lift: 35.0,
            tail_wag: 24.0,
            wag_hz: 2.0,
            arch: 4.0,
            brow_in: 0.1,
            morphs: &[("smile", 0.8), ("squint.left", 0.5), ("squint.right", 0.5), ("brow_up.left", 0.3), ("brow_up.right", 0.3), ("jaw_open", 0.25)],
            ..n
        },
        "fear" => Spec {
            lid_up: -1.0,
            lid_lo: -1.0,
            brow_l: -0.6,
            brow_r: -0.6,
            brow_in: 1.0,
            jaw: 0.05,
            pant: 0.04,
            dart_yaw: 10.0,
            dart_pitch: 4.0,
            ear_fwd: -28.0,
            ear_side: 4.0,
            blink_rate: 0.45,
            blink_s: 0.14,
            posture: -0.5,
            neck_up: -3.0,
            neck_fwd: -0.1,
            crouch: 0.09,
            shift: -0.07,
            spine: -0.07,
            tail_lift: -70.0,
            tail_damp: 0.5,
            width: 0.04,
            calm: 0.5,
            morphs: &[("wide.left", 1.0), ("wide.right", 1.0), ("brow_up.left", 1.0), ("brow_up.right", 1.0), ("frown", 0.5), ("jaw_open", 0.15)],
            ..n
        },
        "anger" => Spec {
            lid_up: 0.5,
            lid_lo: 0.6,
            brow_l: 1.0,
            brow_r: 1.0,
            brow_in: -1.0,
            jaw: 0.1,
            ear_fwd: -24.0,
            blink_rate: 0.1,
            posture: -0.25,
            neck_up: -6.0,
            skull_up: -3.0,
            neck_fwd: 0.08,
            crouch: 0.06,
            shift: 0.07,
            spine: 0.06,
            tail_lift: -14.0,
            tail_wag: 6.0,
            wag_hz: 3.0,
            tail_damp: 0.6,
            width: 0.05,
            calm: 0.8,
            morphs: &[
                ("snarl", 0.8),
                ("sneer.left", 0.5),
                ("sneer.right", 0.5),
                ("brow_down.left", 1.0),
                ("brow_down.right", 1.0),
                ("squint.left", 0.5),
                ("squint.right", 0.5),
            ],
            ..n
        },
        "fatigue" => Spec {
            lid_up: 0.7,
            lid_lo: 0.3,
            brow_l: 0.2,
            brow_r: 0.2,
            brow_in: 1.0,
            jaw: 0.2,
            pant: 0.05,
            gaze_down: 10.0,
            ear_fwd: -18.0,
            ear_side: 12.0,
            blink_s: 0.35,
            posture: -0.4,
            neck_up: -4.0,
            skull_up: -2.0,
            crouch: 0.04,
            spine: -0.05,
            arch: -2.0,
            tail_lift: -25.0,
            tail_damp: 0.8,
            width: 0.02,
            calm: 0.9,
            blink_rate: 0.35,
            morphs: &[("blink.left", 0.6), ("blink.right", 0.6), ("brow_down.left", 0.2), ("brow_down.right", 0.2), ("frown", 0.5)],
            ..n
        },
        "affection" => Spec {
            lid_up: 0.65,
            lid_lo: 0.3,
            brow_l: 0.05,
            brow_r: 0.05,
            brow_in: 0.5,
            jaw: 0.05,
            gaze_down: 3.0,
            ear_side: 14.0,
            blink_rate: 0.2,
            blink_s: 0.3,
            posture: -0.4,
            neck_up: -8.0,
            skull_up: 2.0,
            roll: 8.0,
            crouch: 0.02,
            shift: 0.06,
            tail_wag: 12.0,
            wag_hz: 1.0,
            width: 0.02,
            calm: 0.3,
            morphs: &[("blink.left", 0.4), ("blink.right", 0.4), ("smile", 0.5), ("cheek_puff", 0.2)],
            ..n
        },
        "alertness" => Spec {
            lid_up: -1.0,
            lid_lo: -1.0,
            brow_l: -0.7,
            brow_r: -0.7,
            brow_in: 0.3,
            ear_fwd: 16.0,
            blink_rate: 0.1,
            blink_s: 0.16,
            posture: 0.5,
            neck_up: 5.0,
            spine: 0.03,
            tail_lift: 28.0,
            tail_damp: 0.9,
            calm: 0.9,
            morphs: &[("wide.left", 0.6), ("wide.right", 0.6), ("brow_up.left", 0.5), ("brow_up.right", 0.5)],
            ..n
        },
        _ => return None,
    })
}

/// An emotion that is in effect: its targets and the scaled intensity.
pub(crate) struct Active {
    pub spec: Spec,
    pub i: f32,
}

impl Active {
    /// Extra damping of the idle's voluntary motion.
    pub fn calm(&self) -> f32 {
        (self.spec.calm * self.i).clamp(0.0, 1.0)
    }
}

/// Resolve a request's emotion. `None` when the intensity is zero, so the base pose is
/// returned unchanged; an unknown name is an error even then.
pub(crate) fn activate(p: &P, e: &Emotion) -> Result<Option<Active>> {
    let Some(spec) = spec(&e.name) else {
        return Err(OntogenError::new("animation.unknown_emotion", format!("emotion `{}` is not defined", e.name))
            .subject(e.name.clone())
            .hint(format!("valid emotions: {}", EMOTIONS.join(", "))));
    };
    let raw = if e.intensity.is_finite() { e.intensity.clamp(0.0, 1.0) } else { 0.0 };
    if raw <= 0.0 {
        return Ok(None);
    }
    // Personality changes how strongly a creature shows an emotion.
    let gain = match e.name.as_str() {
        "fear" => 1.0 + 0.6 * (0.5 - p.boldness),
        "anger" => 1.0 + 0.5 * (p.boldness - 0.5),
        "alertness" => 1.0 + 0.3 * (p.boldness - 0.5),
        "curiosity" => 1.0 + 0.6 * (p.curiosity - 0.5),
        "happiness" => 1.0 + 0.4 * (p.energy - 0.5),
        "fatigue" => 1.0 + 0.4 * (0.5 - p.energy),
        "affection" => 1.0 + 0.6 * (p.affection - 0.5),
        _ => 1.0,
    };
    Ok(Some(Active { spec, i: (raw * gain).clamp(0.0, 1.25) }))
}

fn frac(x: f32) -> f32 {
    x - x.floor()
}

/// Deterministic jitter in `-0.5..0.5` for blink `k`.
fn jitter(k: u32) -> f32 {
    ((k.wrapping_mul(2_654_435_761) >> 16) & 0xff) as f32 / 255.0 - 0.5
}

/// Blink closure `0..1` at loop phase `u` (in turns). The blinks sit at fixed, slightly
/// irregular positions inside the loop, so the schedule repeats exactly every loop.
fn blink_value(u: f32, loop_len: f32, rate: f32, duration: f32) -> f32 {
    let n = (rate * loop_len).round().max(1.0);
    let half = (0.5 * duration / loop_len).min(0.45 / n);
    let u = frac(u);
    let mut best = 0.0f32;
    for k in 0..(n as u32) {
        let centre = (k as f32 + 0.5 + 0.6 * jitter(k)) / n;
        let d = (u - centre).abs();
        let d = d.min(1.0 - d);
        if d < half {
            best = best.max(0.5 + 0.5 * (PI * d / half).cos());
        }
    }
    best
}

/// Face control targets of an emotion at one time, already scaled by its intensity: lids and
/// brows as fractions of their ranges, the jaw opening including panting, and a steady downward
/// gaze in degrees. With the life layer on, these are combined with the state-driven face.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FaceTargets {
    pub lid_up: f32,
    pub lid_lo: f32,
    pub brow_l: f32,
    pub brow_r: f32,
    pub brow_in: f32,
    pub jaw: f32,
    pub gaze_down: f32,
}

/// Joint range of `bone` on `axis`: `(min, max)` in degrees.
pub(crate) fn range(m: &Model, bone: usize, axis: usize) -> (f32, f32) {
    let j = &m.rig.bones[bone].joint;
    let (a, b) = (j.min_deg[axis], j.max_deg[axis]);
    (a.min(b), a.max(b))
}

/// Rotation (radians) for a signed fraction `f` of the joint range on `axis`: positive
/// fractions use the positive limit, negative ones the negative limit.
pub(crate) fn frac_rad(m: &Model, bone: usize, axis: usize, f: f32) -> f32 {
    let (lo, hi) = range(m, bone, axis);
    let deg = if f >= 0.0 { f * hi } else { -f * lo };
    deg.clamp(lo * 0.97, hi * 0.97).to_radians()
}

pub(crate) fn deg_rad(m: &Model, bone: usize, axis: usize, deg: f32) -> f32 {
    let (lo, hi) = range(m, bone, axis);
    deg.clamp(lo * 0.97, hi * 0.97).to_radians()
}

/// Right-side control bones are exact mirrors of the left, so the same Y or Z angle moves
/// them the opposite way: it is negated on the right to make both sides do the same thing.
pub(crate) fn mirror(side: Side) -> f32 {
    if side == Side::Right {
        -1.0
    } else {
        1.0
    }
}

pub(crate) fn side_of(list: &[Control], side: Side) -> impl Iterator<Item = &Control> + '_ {
    list.iter().filter(move |c| c.side == side)
}

/// Layer `e` on `ch`. `t` is the animation time, `loop_len` the loop the emotion's own
/// cycles (blinks, wag, panting, bounce) repeat in, and `ground` (`0..1`) how much of the
/// lower-body language applies: it is zero for the bind pose and fades out as the creature
/// sits or lies down. With `life` on, the face controls (lids, brows, jaw, eyes) and blinks are
/// left to the life layer, which receives the returned targets; otherwise they are written here
/// with the emotion's own periodic blinks and gaze darting.
pub(crate) fn apply(m: &Model, ch: &mut Channels, e: &Active, t: f32, loop_len: f32, ground: f32, life: bool) -> (BTreeMap<String, f32>, FaceTargets) {
    let s = &e.spec;
    let i = e.i;
    let loop_len = if loop_len.is_finite() && loop_len > 1e-3 { loop_len } else { IDLE_LOOP };
    let u = t / loop_len;
    let cycles = |hz: f32| (hz * loop_len).round().max(1.0);
    let nn = m.neck.len().max(1) as f32;
    let spine = m.spine();

    // The head's pitch from the emotion stays within `HEAD_PITCH_LIMIT`: when the carriage would
    // exceed it, the posture, arch, neck and skull terms are scaled down together and the rest
    // of the feeling is carried by the trunk, tail, ears and weight.
    let pitch_up = i * (s.posture * (3.0 * spine.len() as f32 + 8.0 * m.neck.len() as f32 + 3.0) + s.neck_up + s.skull_up + s.arch);
    let pc = if pitch_up.abs() > HEAD_PITCH_LIMIT { HEAD_PITCH_LIMIT / pitch_up.abs() } else { 1.0 };
    let (posture, neck_up, skull_up, arch) = (s.posture * pc, s.neck_up * pc, s.skull_up * pc, s.arch * pc);
    for &b in spine {
        ch.rot[b].x -= posture * i * 3.0 * DEG * ground;
        ch.rot[b].x -= arch * i * DEG * ground / spine.len() as f32;
        ch.trans[b] += m.axis * (s.spine * i * m.lref * ground / spine.len() as f32);
    }
    for &b in &m.neck {
        ch.rot[b].x -= posture * i * 8.0 * DEG + neck_up * i * DEG / nn;
    }
    if let Some(&b) = m.neck.first() {
        ch.trans[b] += Vec3::Z * (s.neck_fwd * i * m.lref);
    }
    if let Some(sk) = m.skull {
        ch.rot[sk].x -= posture * i * 3.0 * DEG + skull_up * i * DEG;
        ch.rot[sk].z += s.roll * i * DEG;
    }
    if let Some(pel) = m.pelvis() {
        let dip = s.bounce * i * m.lref * 0.5 * (1.0 - (TAU * cycles(2.0) * u).cos());
        ch.trans[pel].y -= (s.crouch * i * m.lref + dip) * ground;
        ch.trans[pel].z += s.shift * i * m.lref * ground;
    }
    if ground > 0.0 {
        for (li, leg) in m.legs.iter().enumerate() {
            if let Some(f) = ch.feet[li].as_mut() {
                f.pos.x += side_x(leg.side) * s.width * i * m.lref * ground;
            }
        }
    }

    // Tail carriage.
    let nt = m.tail.len().max(1) as f32;
    let keep = (1.0 - s.tail_damp * i).max(0.0);
    for (k, &b) in m.tail.iter().enumerate() {
        ch.rot[b] *= keep;
        ch.rot[b].x += s.tail_lift * i * DEG / nt;
        if s.tail_wag != 0.0 {
            let g = (k + 1) as f32 / nt;
            let ph = TAU * cycles(s.wag_hz) * u - 0.6 * k as f32;
            ch.rot[b].y += s.tail_wag * i * DEG * (0.35 + 0.65 * g) * ph.sin();
        }
    }

    // Ears.
    for ear in &m.ears {
        let sx = side_x(ear.side);
        let swivel = if sx > 0.0 { s.ear_swivel } else { 0.0 };
        for (j, &b) in ear.bones.iter().enumerate() {
            let w = if j == 0 { 1.0 } else { 0.6 };
            ch.rot[b].x += s.ear_fwd * i * DEG * w;
            ch.rot[b].z -= sx * (s.ear_side + swivel) * i * DEG * w;
        }
    }

    let targets = FaceTargets {
        lid_up: s.lid_up * i,
        lid_lo: s.lid_lo * i,
        brow_l: s.brow_l * i,
        brow_r: s.brow_r * i,
        brow_in: s.brow_in * i,
        jaw: ((s.jaw + s.pant * (TAU * cycles(3.0) * u).sin()) * i).max(0.0),
        gaze_down: s.gaze_down * i,
    };

    // Face controls. Blinks only appear once the emotion has some weight.
    let blink = if life { 0.0 } else { blink_value(u, loop_len, s.blink_rate, s.blink_s) * smooth01(i / 0.25) };
    let face = !life;
    for c in m.controls.upper_lids.iter().filter(|_| face) {
        let base = s.lid_up * i;
        let f = base + (0.97 - base) * blink;
        ch.ctl[c.bone].x = frac_rad(m, c.bone, 0, f);
    }
    for c in m.controls.lower_lids.iter().filter(|_| face) {
        let f = s.lid_lo * i + 0.4 * blink;
        ch.ctl[c.bone].x = frac_rad(m, c.bone, 0, f);
    }
    for side in [Side::Left, Side::Right].into_iter().filter(|_| face) {
        let lower = if side == Side::Left { s.brow_l } else { s.brow_r };
        for c in side_of(&m.controls.brows, side) {
            ch.ctl[c.bone].x = frac_rad(m, c.bone, 0, lower * i);
            ch.ctl[c.bone].z = mirror(side) * frac_rad(m, c.bone, 2, s.brow_in * i);
        }
    }
    if let Some(jaw) = m.controls.jaw.filter(|_| face) {
        let f = (s.jaw + s.pant * (TAU * cycles(3.0) * u).sin()) * i;
        ch.ctl[jaw].x = frac_rad(m, jaw, 0, f.max(0.0));
    }
    let nd = cycles(1.5);
    for c in m.controls.eyes.iter().filter(|_| face) {
        let yaw = s.dart_yaw * (TAU * nd * u).sin();
        let pitch = s.gaze_down + s.dart_pitch * (TAU * nd * u + 1.3).sin();
        ch.ctl[c.bone].x += deg_rad(m, c.bone, 0, pitch * i);
        ch.ctl[c.bone].z += mirror(c.side) * deg_rad(m, c.bone, 2, yaw * i);
    }

    // Squash and stretch: emotions that compress the spine (fear, fatigue) compress the neck and
    // tail too (up to 5%); happiness bounces them.
    let bounce = if s.bounce > 0.0 { (TAU * cycles(2.0) * u).sin() } else { 0.0 };
    let squash = (-0.05 * (-s.spine).max(0.0) / 0.07 + 0.03 * bounce) * i;
    for &b in &m.neck {
        ch.stretch[b] += squash;
    }
    for &b in &m.tail {
        ch.stretch[b] += 0.5 * squash;
    }

    // Blend shapes, scaled by the intensity; blinks drive the blink shapes to 1.
    let mut morphs: BTreeMap<String, f32> = BTreeMap::new();
    for (name, w) in s.morphs {
        morphs.insert((*name).to_string(), (w * i).clamp(0.0, 1.0));
    }
    let jaw_open = ((s.jaw + s.pant * (TAU * cycles(3.0) * u).sin()) * i).clamp(0.0, 1.0);
    if jaw_open > 0.0 && !morphs.contains_key("jaw_open") {
        morphs.insert("jaw_open".to_string(), jaw_open);
    }
    if face {
        for side in ["left", "right"] {
            let key = format!("blink.{side}");
            let held = morphs.get(&key).copied().unwrap_or(0.0);
            morphs.insert(key, held.max(blink));
        }
    }
    (morphs, targets)
}

/// Turn the eyes toward `target` (model space) given the posed head in `built`.
/// The eyes follow the target in proportion to the emotion's intensity.
pub(crate) fn aim_eyes(m: &Model, built: &Built, ch: &mut Channels, e: &Active, target: Vec3) {
    for c in &m.controls.eyes {
        let Some(parent) = m.parent[c.bone] else {
            continue;
        };
        let rest = built.wrot[parent] * m.bind_q[c.bone];
        let Some(dir) = (target - built.wpos[c.bone]).try_normalize() else {
            continue;
        };
        let d = rest.inverse() * dir;
        // Rx(a) * Rz(c) carries +Y to (-sin c, cos c cos a, cos c sin a).
        let cz = -d.x.clamp(-1.0, 1.0).asin();
        let ax = if d.y.abs() + d.z.abs() > 1e-6 { d.z.atan2(d.y) } else { 0.0 };
        ch.ctl[c.bone].x += deg_rad(m, c.bone, 0, ax.to_degrees() * e.i);
        ch.ctl[c.bone].z += deg_rad(m, c.bone, 2, cz.to_degrees() * e.i);
    }
}
