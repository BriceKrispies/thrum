//! Motion diagnostics: sample one cycle (or the clip) and measure foot contact quality,
//! joint-limit pressure and leg stretch.

use crate::channels::IDLE_LOOP;
use crate::gait::{foot_path, frac, leg_duty, leg_phase, make_gait, Gait};
use crate::life::Clock;
use crate::model::Group;
use crate::model::Model;
use crate::params::{AnimParams, P};
use crate::{check_name, duration_of, eval_full, gait_of};
use glam::{Mat4, Vec3};
use serde::Serialize;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, AnimationRequest, Emotion, Pose, Result, RigData};
use thrum_gen_rig::world_matrices;

/// Samples per cycle (the cycle is closed with one more).
const SAMPLES: usize = 120;
/// A foot counts as touching the ground below this anchor height, in metres.
const CONTACT_HEIGHT: f32 = 0.004;
/// Slide above this root-mean-square speed (m/s) is flagged.
const SLIDE_LIMIT: f32 = 0.01;
/// Hip-to-ankle distance relative to the longest reachable one above which a leg is over-reaching.
const STRETCH_LIMIT: f32 = 0.975;
/// Penetration below the ground (m) above which a foot is flagged.
const PENETRATION_LIMIT: f32 = 0.002;
/// RMS bone rotation (degrees) that consecutive quarter-cycle poses must differ by.
const KEY_DISTANCE: f32 = 1.5;

/// Contact quality of one supporting foot over the sampled motion.
#[derive(Debug, Clone, Serialize)]
pub struct FootReport {
    /// Node id of the leg.
    pub leg: String,
    /// Whether the foot is planted for at least two consecutive samples.
    pub has_stance: bool,
    /// Largest speed (m/s) at which a planted foot moves relative to the ground.
    pub max_stance_slide: f32,
    /// Lowest height of the foot's ground-contact anchor (m).
    pub min_height: f32,
    /// Deepest any part of the foot (anchor, ankle, toe) goes below the ground (m).
    pub max_penetration: f32,
    /// Highest height of the anchor (m).
    pub max_lift: f32,
}

/// Measurements of one animation over one cycle or clip.
#[derive(Debug, Clone, Serialize)]
pub struct MotionReport {
    pub animation: String,
    /// Sampled duration in seconds.
    pub duration: f32,
    pub samples: usize,
    pub feet: Vec<FootReport>,
    /// Bones pulled back inside their joint limits, summed over all samples.
    pub joint_limit_clamps: u32,
    /// Largest hip-to-ankle distance relative to the longest distance the leg can reach.
    pub max_stretch: f32,
    /// Largest distance between a foot's ground target and where the leg put it (m).
    /// Zero for `sit` and `rest`, whose targets are not tracked.
    pub max_target_miss: f32,
    /// Root-mean-square slide speed (m/s) over all planted feet and samples.
    pub rms_foot_slide: f32,
    /// `rms_foot_slide * duration`: how far a planted foot drifts over one cycle (m).
    pub slide_per_cycle: f32,
    pub all_feet_have_stance: bool,
    /// Vertical range of the pelvis over the cycle (m).
    pub pelvis_vertical_range: f32,
    /// Lateral range of the pelvis over the cycle (m): the weight shift over the support legs.
    pub lateral_shift_range: f32,
    /// How far (in cycles, `0..1`) the tail tip's lateral motion trails the pelvis yaw.
    pub tail_phase_lag: f32,
    /// Per leg, the fraction of the full stride it uses (1 when it reached the whole stride at
    /// the key heights).
    pub leg_stride_scale: Vec<f32>,
    /// How far the body was lowered below the key heights for the legs to reach (m); zero when
    /// the hips keep their bind height.
    pub body_drop: f32,
    /// Whether poses a quarter cycle apart all differ by more than `KEY_DISTANCE` degrees (RMS
    /// bone rotation).
    pub distinct_keys: bool,
    /// Distance the body travels per cycle (m); zero for animations that are not gaits.
    pub stride_length: f32,
    /// `stride_length` over the mean leg length.
    pub stride_over_leg: f32,
    /// Mean height of the hips over the cycle relative to their height in the standing `stance`.
    pub hip_height_ratio: f32,
    /// Smallest gap in side view between a fore and a hind ankle of the same side over the cycle,
    /// as a share of the trunk length; 1 when the body has no such pair.
    pub min_foot_separation: f32,
    /// Problems found: `foot_slide`, `over_reach`, `penetration`, `no_stance`, `joint_limits`.
    pub issues: Vec<String>,
}

fn gait_for(m: &Model, p: &P, animation: &str) -> Option<Gait> {
    let request = AnimationRequest { animation: animation.to_string(), ..AnimationRequest::default() };
    gait_of(&request).map(|(kind, turn)| make_gait(m, p, kind, None, turn))
}

/// Velocity of a point fixed to the ground, seen in the body frame, at body-frame position `q`.
fn ground_velocity(g: &Gait, q: Vec3) -> Vec3 {
    Vec3::new(-g.omega * q.z, 0.0, -g.speed + g.omega * q.x)
}

/// Sample `animation` over one cycle (looping animations) or the whole clip (`sit`, `rest`)
/// at natural speed and measure it.
///
/// For gaits, a foot is planted while its stance phase lasts and its slide is the
/// difference between its velocity and that of the ground under it. For other animations
/// a foot is planted while its anchor touches the ground and the ground does not move.
pub fn motion_report(rig: &RigData, graph: &AnatomyGraph, params: &AnimParams, animation: &str) -> Result<MotionReport> {
    check_name(graph, animation, false)?;
    let m = Model::new(rig, graph)?;
    let p = P::parse(params);
    let duration = duration_of(&m, &p, animation);
    let gait = gait_for(&m, &p, animation);
    let nl = m.legs.len();

    // Per sample and leg: anchor, lowest foot point, stance flag, target, stretch.
    let mut anchors = vec![vec![Vec3::ZERO; nl]; SAMPLES + 1];
    let mut stance = vec![vec![false; nl]; SAMPLES + 1];
    let mut clamps = 0u32;
    let mut pelvis_y = Vec::new();
    let mut pelvis_x = Vec::new();
    let mut yaw = Vec::new();
    let mut tail_x = Vec::new();
    let mut quarter: Vec<Pose> = Vec::new();
    let tail_tip = m.tail.last().copied();
    let mut stretch = 0.0f32;
    let mut miss = 0.0f32;
    let mut lowest = vec![f32::MAX; nl];
    let mut highest = vec![f32::MIN; nl];
    let mut penetration = vec![0.0f32; nl];
    let mut min_anchor = vec![f32::MAX; nl];
    let mut ankle_z = vec![vec![0.0f32; nl]; SAMPLES + 1];
    let mut hip_mean = Vec::new();

    for k in 0..=SAMPLES {
        let t = if k == SAMPLES { duration } else { duration * k as f32 / SAMPLES as f32 };
        let request = AnimationRequest { animation: animation.to_string(), time: t, ..AnimationRequest::default() };
        let (pose, c) = eval_full(&m, graph, &p, &request, Clock::Live)?;
        clamps += c;
        if k < SAMPLES && k % (SAMPLES / 4) == 0 {
            quarter.push(pose.clone());
        }
        let world: Vec<Mat4> = world_matrices(rig, &pose).iter().map(Mat4::from_cols_array).collect();
        if k < SAMPLES {
            let mut pelvis_at = 0.0;
            if let Some(pel) = m.pelvis() {
                let o = world[pel].transform_point3(Vec3::ZERO);
                pelvis_y.push(o.y);
                pelvis_x.push(o.x);
                pelvis_at = o.x;
                let fwd = world[pel].transform_vector3(Vec3::Z);
                yaw.push(fwd.x.atan2(fwd.z));
            }
            // The tail tip's sideways position relative to the pelvis, so the body's own shift
            // does not hide the follow-through.
            if let Some(tb) = tail_tip {
                tail_x.push(world[tb].transform_point3(Vec3::Y * rig.bones[tb].length).x - pelvis_at);
            }
        }
        let mut hip_sum = 0.0f32;
        for (li, leg) in m.legs.iter().enumerate() {
            let (upper, lower_foot) = (leg_bone(&m, li, true), leg_bone(&m, li, false));
            let foot = world[lower_foot];
            let anchor = foot.transform_point3(leg.q_anchor);
            let ankle = foot.transform_point3(Vec3::ZERO);
            let toe = foot.transform_point3(Vec3::Y * rig.bones[lower_foot].length);
            let hip = world[upper].transform_point3(Vec3::ZERO);
            anchors[k][li] = anchor;
            ankle_z[k][li] = ankle.z;
            hip_sum += hip.y;
            stretch = stretch.max(hip.distance(ankle) / leg.dmax().max(1e-6));
            min_anchor[li] = min_anchor[li].min(anchor.y);
            lowest[li] = lowest[li].min(anchor.y.min(ankle.y).min(toe.y));
            highest[li] = highest[li].max(anchor.y);
            penetration[li] = penetration[li].max(-(anchor.y.min(ankle.y).min(toe.y)));
            stance[k][li] = match &gait {
                Some(g) => frac(t / g.cycle - leg_phase(&m, leg, g.kind)) < leg_duty(g, li, p.limp_of(&leg.id)),
                None => anchor.y < CONTACT_HEIGHT,
            };
            if let Some(g) = &gait {
                let target = foot_path(&m, li, g, &p, t).pos;
                miss = miss.max(target.distance(anchor));
            } else if matches!(animation, "idle" | "look" | "express") {
                miss = miss.max(leg.anchor.distance(anchor));
            }
        }
        if nl > 0 {
            hip_mean.push(hip_sum / nl as f32);
        }
    }

    // Hip height against the standing pose, and the side-view gap between fore and hind ankles.
    let stand = {
        let request = AnimationRequest { animation: "stance".to_string(), ..AnimationRequest::default() };
        let (pose, _) = eval_full(&m, graph, &p, &request, Clock::Live)?;
        let world: Vec<Mat4> = world_matrices(rig, &pose).iter().map(Mat4::from_cols_array).collect();
        let sum: f32 = (0..nl).map(|li| world[leg_bone(&m, li, true)].transform_point3(Vec3::ZERO).y).sum();
        if nl > 0 {
            sum / nl as f32
        } else {
            0.0
        }
    };
    let hip_height_ratio = if hip_mean.is_empty() || stand < 1e-6 { 1.0 } else { hip_mean.iter().sum::<f32>() / hip_mean.len() as f32 / stand };
    let trunk = match (m.torso.first(), m.torso.last()) {
        (Some(&a), Some(&b)) => (m.bind_wp[b] - m.bind_wp[a]).length(),
        _ => 0.0,
    };
    let mut min_foot_separation = 1.0f32;
    if trunk > 1e-4 {
        for (fi, fl) in m.legs.iter().enumerate().filter(|(_, l)| l.group == Group::Front) {
            for (hi, _) in m.legs.iter().enumerate().filter(|(_, l)| l.group == Group::Hind && l.side == fl.side) {
                for row in &ankle_z {
                    min_foot_separation = min_foot_separation.min((row[fi] - row[hi]).abs() / trunk);
                }
            }
        }
    }

    // Slide: displacement of a planted foot over an interval against the ground's.
    let mut max_slide = vec![0.0f32; nl];
    let mut has_stance = vec![false; nl];
    let (mut sum_sq, mut count) = (0.0f64, 0usize);
    let dt = duration / SAMPLES as f32;
    for li in 0..nl {
        for k in 0..SAMPLES {
            if !(stance[k][li] && stance[k + 1][li]) {
                continue;
            }
            has_stance[li] = true;
            let (a, b) = (anchors[k][li], anchors[k + 1][li]);
            let ground = match &gait {
                Some(g) => ground_velocity(g, (a + b) * 0.5),
                None => Vec3::ZERO,
            };
            let v = (b - a) / dt - ground;
            let slide = Vec3::new(v.x, 0.0, v.z).length();
            max_slide[li] = max_slide[li].max(slide);
            sum_sq += f64::from(slide) * f64::from(slide);
            count += 1;
        }
    }
    let rms = if count > 0 { (sum_sq / count as f64).sqrt() as f32 } else { 0.0 };

    let feet: Vec<FootReport> = m
        .legs
        .iter()
        .enumerate()
        .map(|(li, leg)| FootReport {
            leg: leg.id.clone(),
            has_stance: has_stance[li],
            max_stance_slide: max_slide[li],
            min_height: min_anchor[li],
            max_penetration: penetration[li].max(0.0),
            max_lift: highest[li],
        })
        .collect();
    let all_feet_have_stance = feet.iter().all(|f| f.has_stance);

    let mut issues = Vec::new();
    if rms > SLIDE_LIMIT {
        issues.push("foot_slide".to_string());
    }
    if stretch > STRETCH_LIMIT {
        issues.push("over_reach".to_string());
    }
    if feet.iter().any(|f| f.max_penetration > PENETRATION_LIMIT) {
        issues.push("penetration".to_string());
    }
    if !all_feet_have_stance {
        issues.push("no_stance".to_string());
    }
    if clamps > 0 {
        issues.push("joint_limits".to_string());
    }
    let range = |v: &[f32]| v.iter().cloned().fold(f32::MIN, f32::max) - v.iter().cloned().fold(f32::MAX, f32::min);
    let (pelvis_vertical_range, lateral_shift_range) = if pelvis_y.is_empty() { (0.0, 0.0) } else { (range(&pelvis_y), range(&pelvis_x)) };
    let tail_phase_lag = phase_lag(&yaw, &tail_x);
    let distinct_keys = quarter.len() == 4 && (0..4).all(|i| pose_distance(&quarter[i], &quarter[(i + 1) % 4]) > KEY_DISTANCE);
    let leg_stride_scale: Vec<f32> = (0..nl).map(|li| gait.as_ref().map_or(1.0, |g| g.leg_f.get(li).copied().unwrap_or(1.0))).collect();
    let body_drop = gait.as_ref().map_or(0.0, |g| g.base_drop);
    Ok(MotionReport {
        animation: animation.to_string(),
        duration,
        samples: SAMPLES,
        feet,
        joint_limit_clamps: clamps,
        max_stretch: stretch,
        max_target_miss: miss,
        rms_foot_slide: rms,
        slide_per_cycle: rms * duration,
        all_feet_have_stance,
        pelvis_vertical_range,
        lateral_shift_range,
        tail_phase_lag,
        leg_stride_scale,
        body_drop,
        distinct_keys,
        stride_length: gait.as_ref().map_or(0.0, |g| g.stride),
        stride_over_leg: gait.as_ref().map_or(0.0, |g| g.stride / m.lref.max(1e-6)),
        hip_height_ratio,
        min_foot_separation,
        issues,
    })
}

/// Rig index of a leg's `upper` (hip) or `foot` bone.
fn leg_bone(m: &Model, li: usize, upper: bool) -> usize {
    use crate::model::BoneKind;
    m.kind
        .iter()
        .position(|k| match (k, upper) {
            (BoneKind::LegUpper(l), true) | (BoneKind::LegFoot(l), false) => *l == li,
            _ => false,
        })
        .unwrap_or(0)
}

/// Delay, in cycles, at which `follower` best matches `lead` (both periodic over the same cycle).
fn phase_lag(lead: &[f32], follower: &[f32]) -> f32 {
    let n = lead.len().min(follower.len());
    if n < 4 {
        return 0.0;
    }
    let mean = |v: &[f32]| v[..n].iter().sum::<f32>() / n as f32;
    let (ml, mf) = (mean(lead), mean(follower));
    let mut best = (f32::MIN, 0usize);
    for lag in 0..n {
        let corr: f32 = (0..n).map(|k| (lead[k] - ml) * (follower[(k + lag) % n] - mf)).sum();
        if corr > best.0 {
            best = (corr, lag);
        }
    }
    best.1 as f32 / n as f32
}

/// RMS rotation (degrees) between the bones of two poses.
fn pose_distance(a: &Pose, b: &Pose) -> f32 {
    let n = a.locals.len().min(b.locals.len()).max(1);
    let sum: f32 = a
        .locals
        .iter()
        .zip(&b.locals)
        .map(|(x, y)| {
            let d: f32 = x.rotation.iter().zip(&y.rotation).map(|(p, q)| p * q).sum();
            let ang = (2.0 * d.abs().min(1.0).acos()).to_degrees();
            ang * ang
        })
        .sum();
    (sum / n as f32).sqrt()
}

/// What an emotion does to the face and the head, measured over one idle loop.
#[derive(Debug, Clone, Serialize)]
pub struct EmotionReport {
    pub emotion: String,
    pub intensity: f32,
    /// Steady blend-shape weights: the smallest weight each shape takes over the loop, so blinks
    /// do not count.
    pub morphs: BTreeMap<String, f32>,
    /// Mean change of the head's pitch (degrees, positive is nose up) against the same idle
    /// without the emotion.
    pub head_pitch_delta_deg: f32,
}

/// Measure `emotion` at `intensity` on an idle creature: its blend-shape weights and how far it
/// pitches the head from neutral.
pub fn emotion_report(rig: &RigData, graph: &AnatomyGraph, params: &AnimParams, emotion: &str, intensity: f32) -> Result<EmotionReport> {
    let m = Model::new(rig, graph)?;
    let p = P::parse(params);
    const N: usize = 64;
    let pitch = |pose: &Pose| -> f32 {
        let world: Vec<Mat4> = world_matrices(rig, pose).iter().map(Mat4::from_cols_array).collect();
        m.skull.map_or(0.0, |sk| world[sk].transform_vector3(Vec3::Y).normalize_or_zero().y.clamp(-1.0, 1.0).asin().to_degrees())
    };
    let mut steady: Option<BTreeMap<String, f32>> = None;
    let mut delta = 0.0f32;
    for k in 0..N {
        let t = IDLE_LOOP * k as f32 / N as f32;
        let base = AnimationRequest { animation: "idle".to_string(), time: t, ..AnimationRequest::default() };
        let with = AnimationRequest { emotion: Some(Emotion { name: emotion.to_string(), intensity }), ..base.clone() };
        let (neutral, _) = eval_full(&m, graph, &p, &base, Clock::Live)?;
        let (pose, _) = eval_full(&m, graph, &p, &with, Clock::Live)?;
        delta += (pitch(&pose) - pitch(&neutral)) / N as f32;
        steady = Some(match steady {
            None => pose.morphs.clone(),
            Some(prev) => prev.into_iter().filter_map(|(name, w)| pose.morphs.get(&name).map(|v| (name, w.min(*v)))).collect(),
        });
    }
    Ok(EmotionReport { emotion: emotion.to_string(), intensity, morphs: steady.unwrap_or_default(), head_pitch_delta_deg: delta })
}
