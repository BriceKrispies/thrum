//! Scores in 0..100 from piecewise-linear mappings of the motion metrics.
//!
//! Every mapping is `ramp(x, good, bad)`: 100 when `x` is at or better than `good`,
//! 0 when it is at or worse than `bad`, linear in between (works in either direction).
//! A non-finite input scores 0. The constants below are working thresholds chosen for a
//! creature about 0.35 m tall; they are proxies for measurable defects, not a judgement
//! of how the motion looks.
use crate::metrics::MotionMetrics;
use serde::{Deserialize, Serialize};

pub const DISCLAIMER: &str = "These scores are automated proxies for measurable defects (foot slide, penetration, limit violations, pose discontinuities, balance, idle repetition). They do not establish that the motion looks alive or reads well. A human review is still required.";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scores {
    pub locomotion_stability: f32,
    pub contact_quality: f32,
    pub animation_continuity: f32,
    pub behavioral_consistency: f32,
    pub idle_liveliness: f32,
    pub overall: f32,
    pub disclaimer: String,
}

/// 100 at `good`, 0 at `bad`, linear between.
fn ramp(x: f32, good: f32, bad: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    if (bad - good).abs() < f32::EPSILON {
        return if x == good { 100.0 } else { 0.0 };
    }
    (100.0 * (x - bad) / (good - bad)).clamp(0.0, 100.0)
}

fn clamp100(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Compute the scores.
///
/// * contact quality: the worse of foot slide (100 at <= 0.5 mm per tick, 0 at >= 10 mm)
///   and penetration (100 at <= 1 mm, 0 at >= 10 mm).
/// * locomotion stability: 0.35 unbalanced fraction (0 -> 0.2), 0.25 minimum balance
///   margin (>= 0 m -> <= -0.05 m), 0.2 unreached fraction (0.02 -> 0.3), 0.2 peak body
///   acceleration (8 -> 40 m/s^2).
/// * animation continuity: 0.35 discontinuity rate (0 -> 0.5% of ticks), 0.3 joint
///   acceleration p99 (500 -> 2500 rad/s^2), 0.15 joint speed p99 (8 -> 25 rad/s), 0.2
///   mean limit excess (0 -> 0.1 rad).
/// * behavioral consistency: 0.8 fraction of expectations passed, 0.2 wasted motion
///   (0.5 -> 3); halved when the run was not deterministic.
/// * idle liveliness: with fewer than 720 idle ticks it is not assessed and reports a
///   neutral 50. Otherwise the larger of a motion term (idle centre-of-mass speed RMS
///   0 -> 0.002 m/s) and a blink term (0 -> 4 per minute) so that a frozen creature with
///   no blinks scores 0, multiplied by a mechanical-loop factor (idle repetition 0.8
///   -> 0.98) and a restlessness factor (RMS 0.05 -> 0.15 m/s).
/// * overall: the mean of the five scores.
pub fn score(m: &MotionMetrics, expectations_passed: f32, deterministic: bool) -> Scores {
    let contact_quality = ramp(m.foot_slide_max, 0.0005, 0.01).min(ramp(m.penetration_max, 0.001, 0.01));

    let locomotion_stability = 0.35 * ramp(m.unbalanced_fraction, 0.0, 0.2)
        + 0.25 * ramp(m.balance_margin_min, 0.0, -0.05)
        + 0.2 * ramp(m.unreached_fraction, 0.02, 0.3)
        + 0.2 * ramp(m.body_accel_max, 8.0, 40.0);

    let disc_rate = if m.ticks == 0 { 0.0 } else { m.discontinuities as f32 / m.ticks as f32 };
    let animation_continuity = 0.35 * ramp(disc_rate, 0.0, 0.005)
        + 0.3 * ramp(m.joint_accel_p99, 500.0, 2500.0)
        + 0.15 * ramp(m.joint_speed_p99, 8.0, 25.0)
        + 0.2 * ramp(m.limit_excess_mean, 0.0, 0.1);

    let passed = if expectations_passed.is_finite() { expectations_passed.clamp(0.0, 1.0) } else { 0.0 };
    let mut behavioral_consistency = 0.8 * passed * 100.0 + 0.2 * ramp(m.wasted_motion, 0.5, 3.0);
    if !deterministic {
        behavioral_consistency *= 0.5;
    }

    let idle_liveliness = if m.idle_ticks < 720 {
        50.0
    } else {
        let alive = ramp(m.idle_com_speed_rms, 0.002, 0.0).max(ramp(m.blinks_per_minute, 4.0, 0.0));
        let loopy = ramp(m.idle_repetition, 0.8, 0.98) / 100.0;
        let restless = ramp(m.idle_com_speed_rms, 0.05, 0.15) / 100.0;
        alive * loopy * restless
    };

    let (a, b, c, d, e) = (
        clamp100(locomotion_stability),
        clamp100(contact_quality),
        clamp100(animation_continuity),
        clamp100(behavioral_consistency),
        clamp100(idle_liveliness),
    );
    Scores {
        locomotion_stability: a,
        contact_quality: b,
        animation_continuity: c,
        behavioral_consistency: d,
        idle_liveliness: e,
        overall: clamp100((a + b + c + d + e) / 5.0),
        disclaimer: DISCLAIMER.to_string(),
    }
}
