//! Comparing a run with a stored baseline.
use crate::run::ScenarioResult;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How much a metric may move before the change is reported: it must exceed both the
/// relative tolerance (a fraction of the baseline value) and the metric's absolute floor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tolerances {
    pub relative: f32,
    pub absolute: BTreeMap<String, f32>,
}

impl Default for Tolerances {
    fn default() -> Self {
        let floors = [
            ("foot_slide_max", 0.0005),
            ("foot_slide_mean", 0.0002),
            ("penetration_max", 0.001),
            ("unreached_fraction", 0.02),
            ("limit_excess_max", 0.02),
            ("limit_excess_mean", 0.005),
            ("joint_speed_max", 0.5),
            ("joint_speed_p99", 0.5),
            ("joint_accel_max", 100.0),
            ("joint_accel_p99", 50.0),
            ("discontinuities", 1.0),
            ("balance_margin_min", 0.005),
            ("unbalanced_fraction", 0.02),
            ("body_accel_max", 0.5),
            ("body_accel_mean", 0.2),
            ("body_jerk_max", 20.0),
            ("wasted_motion", 0.2),
            ("idle_com_speed_rms", 0.0005),
            ("idle_repetition", 0.05),
            ("gaze_error_mean", 0.05),
            ("speed_error_mean", 0.03),
            ("stride_period_error", 0.03),
            ("stride_period_cv", 0.02),
            ("bounce_error", 0.05),
            ("pitch_error", 0.05),
            ("hanging_fraction", 0.01),
            ("body_contact_ticks", 1.0),
            ("plausibility_violation_fraction", 0.02),
            ("plausibility_short_mean", 0.02),
        ];
        Self { relative: 0.15, absolute: floors.iter().map(|(k, v)| (k.to_string(), *v)).collect() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricChange {
    pub actor: String,
    pub metric: String,
    pub baseline: f32,
    pub current: f32,
    pub delta: f32,
    pub worse: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub scenario: String,
    pub regressions: Vec<MetricChange>,
    pub improvements: Vec<MetricChange>,
    pub expectation_regressions: Vec<String>,
    pub hash_changed: bool,
    pub clean: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    LowerBetter,
    HigherBetter,
}

/// Metrics with a direction. Everything else is neutral and never regresses.
fn direction(metric: &str) -> Option<Direction> {
    match metric {
        "foot_slide_max"
        | "foot_slide_mean"
        | "penetration_max"
        | "unreached_fraction"
        | "limit_excess_max"
        | "limit_excess_mean"
        | "joint_accel_max"
        | "joint_accel_p99"
        | "discontinuities"
        | "unbalanced_fraction"
        | "body_accel_max"
        | "body_accel_mean"
        | "body_jerk_max"
        | "wasted_motion"
        | "idle_repetition"
        | "gaze_error_mean"
        | "speed_error_mean"
        | "stride_period_error"
        | "stride_period_cv"
        | "bounce_error"
        | "pitch_error"
        | "hanging_fraction"
        | "body_contact_ticks"
        | "plausibility_violation_fraction"
        | "plausibility_short_mean" => Some(Direction::LowerBetter),
        "balance_margin_min" => Some(Direction::HigherBetter),
        _ => None,
    }
}

pub fn compare_to_baseline(baseline: &ScenarioResult, current: &ScenarioResult, tol: &Tolerances) -> Comparison {
    let mut regressions = Vec::new();
    let mut improvements = Vec::new();
    for cur in &current.actors {
        let Some(base) = baseline.actors.iter().find(|a| a.id == cur.id) else { continue };
        for &name in crate::metrics::MotionMetrics::names() {
            let Some(dir) = direction(name) else { continue };
            let (Some(b), Some(c)) = (base.metrics.get(name), cur.metrics.get(name)) else { continue };
            if !b.is_finite() || !c.is_finite() {
                continue;
            }
            let delta = c - b;
            let floor = tol.absolute.get(name).copied().unwrap_or(0.0);
            let threshold = floor.max(tol.relative * b.abs());
            if delta.abs() <= threshold {
                continue;
            }
            let worse = match dir {
                Direction::LowerBetter => delta > 0.0,
                Direction::HigherBetter => delta < 0.0,
            };
            let change = MetricChange { actor: cur.id.clone(), metric: name.to_string(), baseline: b, current: c, delta, worse };
            if worse {
                regressions.push(change);
            } else {
                improvements.push(change);
            }
        }
    }
    let mut expectation_regressions = Vec::new();
    for now in &current.expectations {
        if now.passed {
            continue;
        }
        if baseline.expectations.iter().any(|b| b.passed && b.expectation == now.expectation) {
            expectation_regressions.push(format!("{:?}: {}", now.expectation, now.detail));
        }
    }
    let clean = regressions.is_empty() && expectation_regressions.is_empty();
    Comparison {
        scenario: current.scenario.clone(),
        regressions,
        improvements,
        expectation_regressions,
        hash_changed: baseline.final_hash != current.final_hash,
        clean,
    }
}
