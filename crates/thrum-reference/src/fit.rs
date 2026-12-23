//! Deterministic, bounded parameter fitting against reference images.
//!
//! The search is a coordinate pattern search. The evaluator is supplied by the caller and
//! typically renders the model with the candidate parameters and compares it to the references.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::metrics::SilhouetteMetrics;
use crate::ReferenceError;

/// One tunable parameter. `path` is the name the evaluator understands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FitParam {
    pub path: String,
    pub value: f32,
    pub min: f32,
    pub max: f32,
}

/// Search settings. Steps are fractions of each parameter's range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FitConfig {
    /// Total evaluations, including the initial one.
    pub max_evals: usize,
    pub initial_step: f32,
    /// The search converges when the step falls below this.
    pub min_step: f32,
    /// Multiplier applied to the step after a sweep with no acceptance. Must be in (0, 1).
    pub shrink: f32,
    /// A candidate must beat the best score by more than this to be accepted.
    pub min_improvement: f32,
}

impl Default for FitConfig {
    fn default() -> Self {
        Self { max_evals: 60, initial_step: 0.2, min_step: 0.02, shrink: 0.5, min_improvement: 1e-4 }
    }
}

/// The result of evaluating one parameter set. Higher `score` is better. Any entry in
/// `violations` makes the candidate unacceptable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FitScore {
    pub score: f32,
    pub metrics: BTreeMap<String, f32>,
    pub violations: Vec<String>,
}

/// Scores a full parameter set. An `Err` marks that candidate as failed and the search goes on.
pub trait FitEvaluator {
    fn evaluate(&mut self, values: &BTreeMap<String, f32>) -> Result<FitScore, String>;
}

/// A change of one parameter in a candidate.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ParamChange {
    pub path: String,
    pub from: f32,
    pub to: f32,
}

/// One evaluated candidate, recorded in evaluation order.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Candidate {
    pub index: usize,
    pub changes: Vec<ParamChange>,
    pub score: Option<FitScore>,
    pub error: Option<String>,
    pub accepted: bool,
    /// Score minus the best score at the time of evaluation. Zero for errored candidates.
    pub improvement: f32,
}

/// The outcome of [`fit`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FitResult {
    pub initial: FitScore,
    pub best: FitScore,
    pub initial_values: BTreeMap<String, f32>,
    pub best_values: BTreeMap<String, f32>,
    pub candidates: Vec<Candidate>,
    /// Total evaluator calls, including the initial one.
    pub evals: usize,
    pub converged: bool,
    /// Largest `|score change|` any candidate of that parameter produced.
    pub sensitivity: BTreeMap<String, f32>,
    /// Parameters whose sensitivity stayed below `min_improvement`: the views do not constrain them.
    pub unconstrained: Vec<String>,
    pub notes: Vec<String>,
}

/// Bounded coordinate pattern search.
///
/// Evaluates the starting values. Then, for each parameter in the given order, tries
/// `value + step * range` and `value - step * range`, clamped to the bounds. A move that does not
/// change the value is skipped. A candidate is accepted when it evaluates, has no violations and
/// beats the best score by more than `min_improvement`; on acceptance the search moves on to the
/// next parameter. After a sweep with no acceptance the step is multiplied by `shrink`. The
/// search stops when the step falls below `min_step` (converged) or `max_evals` is reached.
/// Every evaluated candidate is recorded, including rejected and errored ones.
pub fn fit(params: &[FitParam], cfg: &FitConfig, eval: &mut dyn FitEvaluator) -> Result<FitResult, ReferenceError> {
    validate_fit_inputs(params, cfg)?;

    let mut values: BTreeMap<String, f32> = params.iter().map(|p| (p.path.clone(), p.value)).collect();
    let initial_values = values.clone();
    let initial = eval.evaluate(&values).map_err(|e| ReferenceError::Invalid(format!("initial evaluation failed: {e}")))?;
    let mut best = initial.clone();
    let mut best_values = values.clone();
    let mut evals = 1usize;
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut sensitivity: BTreeMap<String, f32> = params.iter().map(|p| (p.path.clone(), 0.0)).collect();
    let mut step = cfg.initial_step;
    let mut converged = false;

    'sweeps: loop {
        let mut accepted_in_sweep = false;
        for p in params {
            for direction in [1.0f32, -1.0] {
                if evals >= cfg.max_evals {
                    break 'sweeps;
                }
                let current = values[&p.path];
                let target = (current + direction * step * (p.max - p.min)).clamp(p.min, p.max);
                if target == current {
                    continue;
                }
                let mut trial = values.clone();
                trial.insert(p.path.clone(), target);
                evals += 1;
                let index = candidates.len();
                let changes = vec![ParamChange { path: p.path.clone(), from: current, to: target }];
                match eval.evaluate(&trial) {
                    Ok(score) => {
                        let delta = score.score - best.score;
                        if let Some(s) = sensitivity.get_mut(&p.path) {
                            *s = s.max(delta.abs());
                        }
                        let accepted = score.violations.is_empty() && delta > cfg.min_improvement;
                        if accepted {
                            values = trial;
                            best = score.clone();
                            best_values = values.clone();
                            accepted_in_sweep = true;
                        }
                        candidates.push(Candidate { index, changes, score: Some(score), error: None, accepted, improvement: delta });
                        if accepted {
                            break;
                        }
                    }
                    Err(error) => candidates.push(Candidate { index, changes, score: None, error: Some(error), accepted: false, improvement: 0.0 }),
                }
            }
        }
        if evals >= cfg.max_evals {
            break;
        }
        if !accepted_in_sweep {
            step *= cfg.shrink;
            if step < cfg.min_step {
                converged = true;
                break;
            }
        }
    }

    let unconstrained: Vec<String> = sensitivity.iter().filter(|(_, s)| **s < cfg.min_improvement).map(|(path, _)| path.clone()).collect();

    let mut notes = vec!["A higher alignment score is evidence of image agreement only, not of artistic quality.".to_string()];
    if !unconstrained.is_empty() {
        notes.push(format!(
            "Parameters {} are not determined by the supplied views (hidden geometry is ambiguous from a single view).",
            unconstrained.join(", ")
        ));
    }
    if !initial.violations.is_empty() {
        notes.push("The starting values violate constraints; only violation-free moves were accepted.".to_string());
    }
    if !converged {
        notes.push(format!("Stopped at max_evals ({}) before the step converged.", cfg.max_evals));
    }

    Ok(FitResult { initial, best, initial_values, best_values, candidates, evals, converged, sensitivity, unconstrained, notes })
}

/// Score of a silhouette, with optional landmark and image-size penalties. Larger is better.
///
/// `iou - 5 * boundary_mean / image_diag_px - 5 * landmark_mean_px / image_diag_px` where the
/// landmark term is included only when a landmark mean is available. The boundary and landmark
/// errors are normalized by the image diagonal, so a 10 px error on a 1000 px image costs as much
/// as a 2 px error on a 200 px image. This is evidence of image agreement only.
pub fn alignment_score(m: &SilhouetteMetrics, landmark_mean_px: Option<f32>, image_diag_px: f32) -> f32 {
    let diag = image_diag_px.max(f32::EPSILON);
    let mut score = m.iou - 0.5 * (m.boundary_mean / diag) * 10.0;
    if let Some(landmark) = landmark_mean_px {
        score -= 0.5 * (landmark / diag) * 10.0;
    }
    score
}

fn bad(message: impl Into<String>) -> ReferenceError {
    ReferenceError::Invalid(message.into())
}

fn validate_fit_inputs(params: &[FitParam], cfg: &FitConfig) -> Result<(), ReferenceError> {
    if params.is_empty() {
        return Err(bad("no parameters to fit"));
    }
    if cfg.max_evals == 0 {
        return Err(bad("max_evals must be at least 1"));
    }
    if !(cfg.initial_step.is_finite() && cfg.initial_step > 0.0) {
        return Err(bad("initial_step must be a positive finite number"));
    }
    if !(cfg.min_step.is_finite() && cfg.min_step > 0.0) {
        return Err(bad("min_step must be a positive finite number"));
    }
    if !(cfg.shrink > 0.0 && cfg.shrink < 1.0) {
        return Err(bad("shrink must be in (0, 1)"));
    }
    if !(cfg.min_improvement.is_finite() && cfg.min_improvement >= 0.0) {
        return Err(bad("min_improvement must be a non-negative finite number"));
    }
    let mut seen = BTreeSet::new();
    for p in params {
        if !seen.insert(p.path.as_str()) {
            return Err(bad(format!("duplicate parameter `{}`", p.path)));
        }
        if !(p.min.is_finite() && p.max.is_finite() && p.value.is_finite()) || p.min > p.max {
            return Err(bad(format!("parameter `{}` has invalid bounds", p.path)));
        }
        if !(p.min..=p.max).contains(&p.value) {
            return Err(bad(format!("parameter `{}` = {} outside [{}, {}]", p.path, p.value, p.min, p.max)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Score is `-sum((v - target)^2)` over the targeted parameters. Records every value it sees.
    struct Quadratic {
        targets: BTreeMap<String, f32>,
        bounds: BTreeMap<String, (f32, f32)>,
        out_of_bounds: bool,
        calls: usize,
    }

    impl Quadratic {
        fn new(targets: &[(&str, f32)], params: &[FitParam]) -> Self {
            Self {
                targets: targets.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
                bounds: params.iter().map(|p| (p.path.clone(), (p.min, p.max))).collect(),
                out_of_bounds: false,
                calls: 0,
            }
        }
    }

    impl FitEvaluator for Quadratic {
        fn evaluate(&mut self, values: &BTreeMap<String, f32>) -> Result<FitScore, String> {
            self.calls += 1;
            for (k, v) in values {
                let (lo, hi) = self.bounds[k];
                if *v < lo || *v > hi {
                    self.out_of_bounds = true;
                }
            }
            let score: f32 = self.targets.iter().map(|(k, t)| -(values[k] - t).powi(2)).sum();
            Ok(FitScore { score, metrics: BTreeMap::new(), violations: vec![] })
        }
    }

    fn params(names: &[&str]) -> Vec<FitParam> {
        names.iter().map(|n| FitParam { path: n.to_string(), value: 0.5, min: 0.0, max: 1.0 }).collect()
    }

    #[test]
    fn converges_to_targets_within_bounds_and_is_deterministic() {
        let ps = params(&["a", "b", "c", "ignored"]);
        let targets = [("a", 0.3), ("b", 0.7), ("c", 0.55)];
        let cfg = FitConfig { max_evals: 200, ..Default::default() };

        let mut first_eval = Quadratic::new(&targets, &ps);
        let first = fit(&ps, &cfg, &mut first_eval).expect("fit");
        let mut second_eval = Quadratic::new(&targets, &ps);
        let second = fit(&ps, &cfg, &mut second_eval).expect("fit");

        assert_eq!(first.candidates, second.candidates, "runs must be identical");
        assert!(!first_eval.out_of_bounds, "evaluator saw out-of-bounds values");
        assert!(first.best.score > first.initial.score, "score must improve");
        assert!(first.evals <= 200);
        for (name, target) in targets {
            let v = first.best_values[name];
            assert!((v - target).abs() < 0.05, "{name} = {v}, target {target}");
        }
        assert!(first.unconstrained.contains(&"ignored".to_string()));
        assert!(first.notes.iter().any(|n| n.contains("image agreement only")));
    }

    #[test]
    fn violating_candidates_are_never_accepted() {
        struct Capped;
        impl FitEvaluator for Capped {
            fn evaluate(&mut self, values: &BTreeMap<String, f32>) -> Result<FitScore, String> {
                let a = values["a"];
                Ok(FitScore { score: a, metrics: BTreeMap::new(), violations: if a > 0.5 { vec!["a above 0.5".into()] } else { vec![] } })
            }
        }
        let ps = params(&["a"]);
        let result = fit(&ps, &FitConfig::default(), &mut Capped).expect("fit");
        assert!(result.best.violations.is_empty());
        assert!(result.best_values["a"] <= 0.5);
        assert!(result.candidates.iter().any(|c| !c.accepted && c.score.as_ref().is_some_and(|s| !s.violations.is_empty())));
    }

    #[test]
    fn errored_candidates_are_recorded_and_skipped() {
        struct Flaky;
        impl FitEvaluator for Flaky {
            fn evaluate(&mut self, values: &BTreeMap<String, f32>) -> Result<FitScore, String> {
                if values["a"] > 0.5 {
                    return Err("render failed".into());
                }
                Ok(FitScore { score: -(values["a"] - 0.2).powi(2), metrics: BTreeMap::new(), violations: vec![] })
            }
        }
        let ps = params(&["a"]);
        let result = fit(&ps, &FitConfig::default(), &mut Flaky).expect("fit");
        assert!(result.candidates.iter().any(|c| c.error.as_deref() == Some("render failed")));
        assert!(result.best_values["a"] < 0.5 + 1e-6);
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        let mut eval = Quadratic::new(&[], &[]);
        let out_of_range = vec![FitParam { path: "a".into(), value: 2.0, min: 0.0, max: 1.0 }];
        assert!(fit(&out_of_range, &FitConfig::default(), &mut eval).is_err());
        assert!(fit(&[], &FitConfig::default(), &mut eval).is_err());
        let bad_shrink = FitConfig { shrink: 1.0, ..Default::default() };
        assert!(fit(&params(&["a"]), &bad_shrink, &mut eval).is_err());
    }

    #[test]
    fn alignment_score_penalises_boundary_and_landmark_error() {
        let m = SilhouetteMetrics {
            iou: 0.9,
            reference_area: 0,
            model_area: 0,
            area_ratio: 1.0,
            reference_bbox: None,
            model_bbox: None,
            bbox_center_offset: [0.0, 0.0],
            bbox_scale: [1.0, 1.0],
            aspect_reference: 0.0,
            aspect_model: 0.0,
            boundary_mean: 10.0,
            boundary_max: 10.0,
            aligned_iou: 0.9,
            diagnosis: crate::metrics::Mismatch::Aligned,
        };
        // 0.9 - 5 * 10 / 100 = 0.4 with no landmark term.
        assert!((alignment_score(&m, None, 100.0) - 0.4).abs() < 1e-5);
        // Landmark mean 4 px adds 5 * 4 / 100 = 0.2 more penalty.
        assert!((alignment_score(&m, Some(4.0), 100.0) - 0.2).abs() < 1e-5);
    }
}
