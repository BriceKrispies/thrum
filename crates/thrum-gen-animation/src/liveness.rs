//! Liveness measures: does the face look at things, or stare?
//!
//! Every measure is taken from posed bones only (world matrices of the eyes, skull, lids, brows,
//! jaw and ears), never from the life layer's own schedule, so the same code measures any
//! version of the controller, including one without the life layer (`life = 0`). Definitions are
//! in `docs/animation.md`, "Liveness measures".

use crate::life::Clock;
use crate::model::Model;
use crate::params::{AnimParams, P};
use crate::{check_name, duration_of, eval_full};
use glam::{Mat4, Quat, Vec2, Vec3};
use serde::Serialize;
use thrum_gen_core::{AnatomyGraph, AnimationRequest, Result, RigData, Side};
use thrum_gen_rig::world_matrices;

/// World-gaze angular speed (deg/s) above which the eyes are in a saccade.
const SACCADE_SPEED: f32 = 90.0;
/// Eye-in-head angular speed (deg/s) below which the eyes count as locked to the skull.
const LOCK_SPEED: f32 = 2.0;
/// Saccades at least this large (deg) count as large shifts for the eye-head lead.
const LARGE_SHIFT: f32 = 10.0;
/// Head speed (deg/s) along a large shift that marks the start of the head's movement, and the
/// travel (deg) that movement must reach.
const HEAD_SPEED: f32 = 20.0;
const HEAD_ONSET: f32 = 1.0;
/// Upper-lid closure, as a share of its closing limit, above which the lid counts as blinking.
const BLINK_CLOSED: f32 = 0.85;
/// A blink within this window (s) after a saccade onset (or just before it) is gaze-evoked.
const EVOKED_BEFORE: f32 = 0.05;
const EVOKED_AFTER: f32 = 0.15;

/// `min`, `median`, `max` of a list (zeros when empty).
#[derive(Debug, Clone, Default, Serialize)]
pub struct Spread {
    pub min: f32,
    pub median: f32,
    pub max: f32,
}

fn spread(v: &[f32]) -> Spread {
    if v.is_empty() {
        return Spread::default();
    }
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    Spread { min: s[0], median: s[s.len() / 2], max: s[s.len() - 1] }
}

/// Drift of the gaze point in the world while fixating.
#[derive(Debug, Clone, Serialize)]
pub struct GazeDrift {
    /// RMS angle (deg) between each eye's gaze and the direction to its mean gaze point over the
    /// fixation, and the RMS distance (m) of the gaze point (at the look-ahead distance) from
    /// that mean. `None` without eye controls.
    pub eyes_rms_deg: Option<f32>,
    pub eyes_rms_m: Option<f32>,
    /// The same for the bare skull-forward ray over the same intervals.
    pub skull_rms_deg: f32,
    pub skull_rms_m: f32,
    /// Seconds of fixation measured, and the look-ahead distance (m) the gaze points are at.
    pub fixation_seconds: f32,
    pub distance_m: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SaccadeStats {
    pub count: usize,
    pub per_second: f32,
    pub amplitude_deg: Spread,
    pub duration_ms: Spread,
    /// Least-squares fit `duration = intercept + slope * amplitude` (the main sequence); zero
    /// with fewer than three saccades.
    pub slope_ms_per_deg: f32,
    pub intercept_ms: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct EyeHeadLead {
    /// Saccades of at least 10 degrees, and how many of them the head joined.
    pub large_shifts: usize,
    pub with_head: usize,
    /// How long (ms) the eyes' onset preceded the head's, mean and smallest; positive is the
    /// eyes first.
    pub mean_lead_ms: f32,
    pub min_lead_ms: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlinkStats {
    pub count: usize,
    pub per_minute: f32,
    pub mean_interval_s: f32,
    /// Standard deviation of the intervals over their mean.
    pub interval_cv: f32,
    /// Highest normalised autocorrelation of the upper-lid closure signal at lags from 0.4 s to
    /// half the window: near 1 for a fixed schedule, low for an irregular one.
    pub periodicity: f32,
    /// Share of blinks that begin with a saccade (from 0.05 s before to 0.15 s after its onset).
    pub with_gaze_shift: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct StateRanges {
    pub arousal: [f32; 2],
    pub comfort: [f32; 2],
    pub fatigue: [f32; 2],
    pub curiosity: [f32; 2],
}

/// How alive the face is over a stretch of an animation.
#[derive(Debug, Clone, Serialize)]
pub struct LivenessReport {
    pub animation: String,
    pub start: f32,
    pub seconds: f32,
    pub fps: f32,
    /// Whether the life layer was on.
    pub life: bool,
    /// Share of samples in which every eye is still relative to the skull (in-head angular speed
    /// below 2 deg/s): 1 is a stare locked to the skull. `None` without eye controls.
    pub gaze_locked_fraction: Option<f32>,
    pub world_gaze: GazeDrift,
    pub saccades: SaccadeStats,
    pub eye_head_lead: EyeHeadLead,
    pub blinks: BlinkStats,
    /// RMS angle (deg) between each left face control (lids, brows, ears) and the mirror image
    /// of its right partner, over time.
    pub left_right_asymmetry_deg: f32,
    /// How much the face controls repeat every animation loop: `1 - rms(F(t + loop) - F(t)) /
    /// (sqrt 2 * rms(F - mean F))`; 1 repeats exactly (a still face counts as 1), 0 is unrelated.
    pub loop_repetition: f32,
    /// Seconds of the motion loop used for `loop_repetition`.
    pub loop_seconds: f32,
    /// Ranges of the internal state over the window (absent with the life layer off).
    pub state: Option<StateRanges>,
}

/// Local rotation of bone `i` relative to its bind, as a unit quaternion.
fn delta(m: &Model, locals: &[thrum_gen_core::Transform], i: usize) -> Quat {
    let q = (m.bind_q[i].inverse() * Quat::from_array(locals[i].rotation)).normalize();
    if q.w < 0.0 {
        -q
    } else {
        q
    }
}

/// Mirror a local rotation of a right-side control onto the left: Y and Z angles negate.
fn mirror(q: Quat) -> Quat {
    Quat::from_xyzw(q.x, -q.y, -q.z, q.w)
}

/// Angle (rad) between two unit vectors, accurate near zero (unlike `acos` of the dot product,
/// whose float error alone reads as a few degrees per second at high sampling rates).
fn ang(a: Vec3, b: Vec3) -> f32 {
    a.cross(b).length().atan2(a.dot(b))
}

/// Yaw and elevation (deg) of a direction.
fn yaw_elev(v: Vec3) -> Vec2 {
    Vec2::new(v.x.atan2(v.z), v.y.clamp(-1.0, 1.0).asin()) * (180.0 / std::f32::consts::PI)
}

struct Sample {
    eye_pos: Vec<Vec3>,
    eye_dir: Vec<Vec3>,
    /// Eye gaze in the skull frame.
    in_head: Vec<Vec3>,
    skull_pos: Vec3,
    skull_dir: Vec3,
    /// Head direction (yaw, elevation, deg) relative to the same time without the life layer.
    head_offset: Vec2,
    /// Upper lid closure as a share of its closing limit (max over lids).
    lid: f32,
    face: Vec<f32>,
    asym: Vec<f32>,
}

/// Measure liveness over `seconds` of `request` (its `time` is the start), sampled at `fps`.
pub fn liveness_report(rig: &RigData, graph: &AnatomyGraph, params: &AnimParams, request: &AnimationRequest, seconds: f32, fps: f32) -> Result<LivenessReport> {
    check_name(graph, &request.animation, false)?;
    let m = Model::new(rig, graph)?;
    let p = P::parse(params);
    let mut off = p.clone();
    off.life = false;
    let seconds = if seconds.is_finite() { seconds.clamp(1.0, 600.0) } else { 20.0 };
    let fps = if fps.is_finite() { fps.clamp(30.0, 480.0) } else { 120.0 };
    let n = (seconds * fps).round() as usize;
    let dt = 1.0 / fps;
    let start = if request.time.is_finite() { request.time } else { 0.0 };
    let loop_seconds = duration_of(&m, &p, &request.animation);
    let (zmin, zmax) = m.bind_wp.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v.z), b.max(v.z)));
    let reach = (3.0 * (zmax - zmin).max(0.2)).clamp(0.8, 15.0);
    let skull = m.skull.unwrap_or(0);
    let eyes: Vec<usize> = m.controls.eyes.iter().map(|c| c.bone).collect();
    let mut face_bones: Vec<usize> = eyes.clone();
    face_bones.extend(m.controls.upper_lids.iter().chain(&m.controls.lower_lids).chain(&m.controls.brows).map(|c| c.bone));
    face_bones.extend(m.controls.jaw);
    for ear in &m.ears {
        face_bones.extend(ear.bones.iter().copied());
    }
    // Left/right pairs of lids, brows and ear bases, matched by side.
    let mut pairs = Vec::new();
    for list in [&m.controls.upper_lids, &m.controls.lower_lids, &m.controls.brows] {
        let l = list.iter().find(|c| c.side == Side::Left);
        let r = list.iter().find(|c| c.side == Side::Right);
        if let (Some(l), Some(r)) = (l, r) {
            pairs.push((l.bone, r.bone));
        }
    }
    let le = m.ears.iter().find(|e| e.side == Side::Left).and_then(|e| e.bones.first());
    let re = m.ears.iter().find(|e| e.side == Side::Right).and_then(|e| e.bones.first());
    if let (Some(&l), Some(&r)) = (le, re) {
        pairs.push((l, r));
    }
    let lid_hi: Vec<(usize, f32)> = m
        .controls
        .upper_lids
        .iter()
        .map(|c| {
            let j = &rig.bones[c.bone].joint;
            (c.bone, j.max_deg[0].max(j.min_deg[0]))
        })
        .collect();

    let mut samples = Vec::with_capacity(n + 1);
    let mut states = Vec::new();
    for i in 0..=n {
        let t = start + i as f32 * dt;
        let req = AnimationRequest { time: t, ..request.clone() };
        let (pose, _) = eval_full(&m, graph, &p, &req, Clock::Live)?;
        let (base, _) = eval_full(&m, graph, &off, &req, Clock::Live)?;
        let w: Vec<Mat4> = world_matrices(rig, &pose).iter().map(Mat4::from_cols_array).collect();
        // Directions as skinned: through the world matrices, which carry the neck's squash and
        // stretch. The eye's direction in the head uses the inverse of the skull's matrix.
        let wb: Vec<Mat4> = world_matrices(rig, &base).iter().map(Mat4::from_cols_array).collect();
        let dir = |w: &[Mat4], i: usize| w[i].transform_vector3(Vec3::Y).normalize();
        let sk_inv = w[skull].inverse();
        let eye_dir: Vec<Vec3> = eyes.iter().map(|&e| dir(&w, e)).collect();
        let lid = lid_hi
            .iter()
            .map(|&(b, hi)| {
                let d = delta(&m, &pose.locals, b);
                let x = 2.0 * d.x.atan2(d.w);
                if hi > 1e-3 {
                    x.to_degrees() / hi
                } else {
                    0.0
                }
            })
            .fold(0.0f32, f32::max);
        let mut face = Vec::new();
        for &b in &face_bones {
            let v = delta(&m, &pose.locals, b).to_scaled_axis() * (180.0 / std::f32::consts::PI);
            face.extend([v.x, v.y, v.z]);
        }
        let asym = pairs.iter().map(|&(l, r)| delta(&m, &pose.locals, l).angle_between(mirror(delta(&m, &pose.locals, r))).to_degrees()).collect();
        samples.push(Sample {
            eye_pos: eyes.iter().map(|&e| w[e].transform_point3(Vec3::ZERO)).collect(),
            in_head: eye_dir.iter().map(|d| sk_inv.transform_vector3(*d).normalize()).collect(),
            eye_dir,
            skull_pos: w[skull].transform_point3(Vec3::ZERO),
            skull_dir: dir(&w, skull),
            head_offset: yaw_elev(dir(&w, skull)) - yaw_elev(dir(&wb, skull)),
            lid,
            face,
            asym,
        });
        if p.life {
            if let Some(s) = crate::life_state(&m, &p, &req, t) {
                states.push(s);
            }
        }
    }

    let has_eyes = !eyes.is_empty();
    let mean_dir = |v: &[Vec3]| v.iter().copied().sum::<Vec3>().normalize_or_zero();
    let mean_angle = |a: &[Vec3], b: &[Vec3]| -> f32 {
        if a.is_empty() {
            0.0
        } else {
            a.iter().zip(b).map(|(x, y)| ang(*x, *y).to_degrees()).sum::<f32>() / a.len() as f32
        }
    };

    // Gaze locked to the skull.
    let gaze_locked_fraction = has_eyes.then(|| {
        let locked =
            (1..=n).filter(|&i| samples[i].in_head.iter().zip(&samples[i - 1].in_head).all(|(a, b)| ang(*a, *b).to_degrees() * fps < LOCK_SPEED)).count();
        locked as f32 / n.max(1) as f32
    });

    // Saccades: runs of world-gaze speed above the threshold.
    // A saccade is an eye movement: the gaze moves fast in the world and the eye moves in the
    // head. (A head nod carries a locked eye fast through the world without being one.)
    let speed: Vec<f32> = (0..=n)
        .map(|i| {
            if i == 0 || !has_eyes {
                return 0.0;
            }
            let world = mean_angle(&samples[i].eye_dir, &samples[i - 1].eye_dir) * fps;
            let head = mean_angle(&samples[i].in_head, &samples[i - 1].in_head) * fps;
            if head > 0.5 * SACCADE_SPEED {
                world
            } else {
                0.0
            }
        })
        .collect();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 1;
    while i <= n {
        if speed[i] > SACCADE_SPEED {
            let a = i;
            while i <= n && speed[i] > SACCADE_SPEED {
                i += 1;
            }
            runs.push((a, i - 1));
        } else {
            i += 1;
        }
    }
    let amps: Vec<f32> = runs.iter().map(|&(a, b)| mean_angle(&samples[a - 1].eye_dir, &samples[b].eye_dir)).collect();
    let durs: Vec<f32> = runs.iter().map(|&(a, b)| (b - a + 1) as f32 * dt * 1000.0).collect();
    let (slope, intercept) = if amps.len() >= 3 {
        let ma = amps.iter().sum::<f32>() / amps.len() as f32;
        let md = durs.iter().sum::<f32>() / durs.len() as f32;
        let sxy: f32 = amps.iter().zip(&durs).map(|(a, d)| (a - ma) * (d - md)).sum();
        let sxx: f32 = amps.iter().map(|a| (a - ma) * (a - ma)).sum();
        let s = if sxx > 1e-6 { sxy / sxx } else { 0.0 };
        (s, md - s * ma)
    } else {
        (0.0, 0.0)
    };

    // Fixations: the stretches between saccades, at least 0.1 s long.
    let mut fix: Vec<(usize, usize)> = Vec::new();
    let mut from = 0usize;
    for &(a, b) in runs.iter().chain(std::iter::once(&(n + 1, n + 1))) {
        if a > from + (0.1 * fps) as usize {
            fix.push((from, a - 1));
        }
        from = b + 1;
    }
    let drift = |pos: &dyn Fn(&Sample) -> Vec<Vec3>, dir: &dyn Fn(&Sample) -> Vec<Vec3>| -> (f32, f32) {
        let (mut sa, mut sm, mut k) = (0.0f64, 0.0f64, 0usize);
        for &(a, b) in &fix {
            let ne = pos(&samples[a]).len();
            for e in 0..ne {
                let pts: Vec<Vec3> = (a..=b).map(|j| pos(&samples[j])[e] + dir(&samples[j])[e] * reach).collect();
                let mean = pts.iter().copied().sum::<Vec3>() / pts.len() as f32;
                for (j, pt) in (a..=b).zip(&pts) {
                    let o = pos(&samples[j])[e];
                    let ang = ang(dir(&samples[j])[e], (mean - o).normalize_or_zero()).to_degrees();
                    sa += f64::from(ang * ang);
                    sm += f64::from(pt.distance_squared(mean));
                    k += 1;
                }
            }
        }
        if k == 0 {
            (0.0, 0.0)
        } else {
            ((sa / k as f64).sqrt() as f32, (sm / k as f64).sqrt() as f32)
        }
    };
    let (eyes_deg, eyes_m) = drift(&|s| s.eye_pos.clone(), &|s| s.eye_dir.clone());
    let (skull_deg, skull_m) = drift(&|s| vec![s.skull_pos], &|s| vec![s.skull_dir]);
    let fixation_seconds = fix.iter().map(|&(a, b)| (b - a + 1) as f32 * dt).sum();

    // Eye-head lead on large shifts.
    let (mut large, mut with_head, mut leads) = (0usize, 0usize, Vec::new());
    for (k, &(a, _)) in runs.iter().enumerate() {
        if amps[k] < LARGE_SHIFT {
            continue;
        }
        large += 1;
        let back = (0.15 * fps) as usize;
        // Not before the previous saccade ended: its head movement is its own.
        let prev_end = if k > 0 { runs[k - 1].1 + 1 } else { 0 };
        let r0 = a.saturating_sub(back).max(prev_end);
        // The head's movement along the direction of the gaze shift, from just before it.
        let (g0, g1) = (yaw_elev(mean_dir(&samples[a - 1].eye_dir)), yaw_elev(mean_dir(&samples[runs[k].1].eye_dir)));
        let Some(u) = (g1 - g0).try_normalize() else {
            continue;
        };
        // The head's onset is the start of a new movement along the shift: its speed along `u`
        // crosses `HEAD_SPEED` from below and it then travels at least `HEAD_ONSET`. A head still
        // finishing the previous shift is not this shift's onset.
        let along = |j: usize| samples[j].head_offset.dot(u);
        let v = |j: usize| (along(j) - along(j - 1)) * fps;
        let end = (a + (0.6 * fps) as usize).min(n);
        let horizon = (0.3 * fps) as usize;
        let onset = (r0.max(2)..=end).find(|&j| v(j) > HEAD_SPEED && v(j - 1) <= HEAD_SPEED && along((j + horizon).min(n)) - along(j - 1) > HEAD_ONSET);
        if let Some(j) = onset {
            with_head += 1;
            leads.push((j as f32 - a as f32) * dt * 1000.0);
        }
    }
    let eye_head_lead = EyeHeadLead {
        large_shifts: large,
        with_head,
        mean_lead_ms: if leads.is_empty() { 0.0 } else { leads.iter().sum::<f32>() / leads.len() as f32 },
        min_lead_ms: if leads.is_empty() { 0.0 } else { leads.iter().copied().fold(f32::INFINITY, f32::min) },
    };

    // Blinks from the upper lids.
    let lid: Vec<f32> = samples.iter().map(|s| s.lid).collect();
    let mut onsets = Vec::new();
    let mut closed = false;
    for (j, &c) in lid.iter().enumerate() {
        if !closed && c > BLINK_CLOSED {
            onsets.push(j);
            closed = true;
        } else if closed && c < 0.5 * BLINK_CLOSED {
            closed = false;
        }
    }
    let intervals: Vec<f32> = onsets.windows(2).map(|w| (w[1] - w[0]) as f32 * dt).collect();
    let mean_interval = if intervals.is_empty() { 0.0 } else { intervals.iter().sum::<f32>() / intervals.len() as f32 };
    let cv = if intervals.len() >= 2 && mean_interval > 0.0 {
        (intervals.iter().map(|v| (v - mean_interval).powi(2)).sum::<f32>() / intervals.len() as f32).sqrt() / mean_interval
    } else {
        0.0
    };
    // Closure above the lid's resting level, so a held lid position does not correlate.
    let mut sorted = lid.clone();
    sorted.sort_by(f32::total_cmp);
    let rest = sorted[sorted.len() / 2];
    let x: Vec<f32> = lid.iter().map(|v| (v - rest).max(0.0)).collect();
    let energy: f32 = x.iter().map(|v| v * v).sum();
    let periodicity = if energy > 1e-6 && !onsets.is_empty() {
        let lo = (0.4 * fps) as usize;
        let hi = x.len() / 2;
        (lo..hi.max(lo + 1)).map(|lag| x.iter().zip(&x[lag.min(x.len())..]).map(|(a, b)| a * b).sum::<f32>() / energy).fold(0.0, f32::max)
    } else {
        0.0
    };
    let evoked = onsets
        .iter()
        .filter(|&&o| {
            runs.iter().any(|&(a, _)| {
                let d = (o as f32 - a as f32) * dt;
                (-EVOKED_BEFORE..=EVOKED_AFTER).contains(&d)
            })
        })
        .count();
    let blinks = BlinkStats {
        count: onsets.len(),
        per_minute: onsets.len() as f32 * 60.0 / seconds,
        mean_interval_s: mean_interval,
        interval_cv: cv,
        periodicity,
        with_gaze_shift: if onsets.is_empty() { 0.0 } else { evoked as f32 / onsets.len() as f32 },
    };

    // Symmetry and loop repetition of the face.
    let asym: Vec<f32> = samples.iter().flat_map(|s| s.asym.iter().copied()).collect();
    let left_right_asymmetry_deg = if asym.is_empty() { 0.0 } else { (asym.iter().map(|v| v * v).sum::<f32>() / asym.len() as f32).sqrt() };
    let lag = (loop_seconds * fps).round() as usize;
    let dim = samples[0].face.len();
    let loop_repetition = if dim == 0 || lag == 0 || lag > n {
        1.0
    } else {
        let mean: Vec<f32> = (0..dim).map(|d| samples.iter().map(|s| s.face[d]).sum::<f32>() / samples.len() as f32).collect();
        let var: f32 = samples.iter().map(|s| s.face.iter().zip(&mean).map(|(v, mu)| (v - mu).powi(2)).sum::<f32>()).sum::<f32>() / samples.len() as f32;
        let diff: f32 = (0..=n - lag).map(|j| samples[j].face.iter().zip(&samples[j + lag].face).map(|(a, b)| (a - b).powi(2)).sum::<f32>()).sum::<f32>()
            / (n - lag + 1) as f32;
        if var.sqrt() < 0.1 {
            1.0
        } else {
            (1.0 - diff.sqrt() / (2.0f32.sqrt() * var.sqrt())).clamp(0.0, 1.0)
        }
    };

    let state = (!states.is_empty()).then(|| {
        let r = |f: &dyn Fn(&crate::life::State) -> f32| [states.iter().map(f).fold(f32::MAX, f32::min), states.iter().map(f).fold(f32::MIN, f32::max)];
        StateRanges { arousal: r(&|s| s.arousal), comfort: r(&|s| s.comfort), fatigue: r(&|s| s.fatigue), curiosity: r(&|s| s.curiosity) }
    });

    Ok(LivenessReport {
        animation: request.animation.clone(),
        start,
        seconds,
        fps,
        life: p.life,
        gaze_locked_fraction,
        world_gaze: GazeDrift {
            eyes_rms_deg: has_eyes.then_some(eyes_deg),
            eyes_rms_m: has_eyes.then_some(eyes_m),
            skull_rms_deg: skull_deg,
            skull_rms_m: skull_m,
            fixation_seconds,
            distance_m: reach,
        },
        saccades: SaccadeStats {
            count: runs.len(),
            per_second: runs.len() as f32 / seconds,
            amplitude_deg: spread(&amps),
            duration_ms: spread(&durs),
            slope_ms_per_deg: slope,
            intercept_ms: intercept,
        },
        eye_head_lead,
        blinks,
        left_right_asymmetry_deg,
        loop_repetition,
        loop_seconds,
        state,
    })
}
