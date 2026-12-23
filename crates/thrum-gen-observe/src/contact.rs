//! Contacts (docs/observatory.md section 7.1): per support, the contact series measured from
//! landmark positions and `Scene::height`, planted spans with their violations, unlabelled
//! resting contact and disagreement with the solver's own slip.

use crate::constants::*;
use crate::finding::coverage;
use crate::sample::{SampleSet, TrailFrame, Which};
use crate::util::runs;
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};
use thrum_gen_core::Result;
use thrum_gen_locomotion::Footfall;
use thrum_gen_perform::{CompiledPerformance, ContactPhase};

/// A planned footfall with the travelling source that planned it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlannedFootfall {
    pub source: String,
    pub footfall: Footfall,
}

impl PlannedFootfall {
    /// The element id of the footfall: `<source>#<support>.<index>`.
    pub fn element(&self) -> String {
        format!("{}#{}.{}", self.source, self.footfall.support, self.footfall.index)
    }
}

/// The planned footfalls of a compiled performance, from the plans of its travelling sources in
/// planning order. Every consumer reads footfalls through this one function.
pub fn plan_footfalls(compiled: &CompiledPerformance) -> Vec<PlannedFootfall> {
    compiled.plans().flat_map(|p| p.footfalls.iter().map(|f| PlannedFootfall { source: p.source.clone(), footfall: f.clone() })).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactStatus {
    Holds,
    Slides,
    Penetrates,
    Floats,
    FailsConstraint,
}

impl ContactStatus {
    /// Severity order: higher is more severe.
    fn rank(self) -> u8 {
        match self {
            ContactStatus::Holds => 0,
            ContactStatus::Floats => 1,
            ContactStatus::Slides => 2,
            ContactStatus::Penetrates => 3,
            ContactStatus::FailsConstraint => 4,
        }
    }
    /// The validator a violation of this kind belongs to.
    pub fn validator(self) -> &'static str {
        match self {
            ContactStatus::Holds => "",
            ContactStatus::Slides => "contact.slide",
            ContactStatus::Penetrates => "contact.penetration",
            ContactStatus::Floats => "contact.float",
            ContactStatus::FailsConstraint => "contact.lost",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactSeries {
    pub t: Vec<f32>,
    pub state: Vec<ContactPhase>,
    /// Metres above `Scene::height` (negative is penetration).
    pub clearance: Vec<f32>,
    /// Measured horizontal speed, metres per second.
    pub slip: Vec<f32>,
    /// The solver's distance to the plant target, metres.
    pub error: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactMeasure {
    pub max_slip: f32,
    pub rms_slip: f32,
    pub drift: f32,
    pub min_clearance: f32,
    pub max_clearance: f32,
    pub max_error: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Violation {
    pub kind: ContactStatus,
    pub from_s: f32,
    pub to_s: f32,
    pub peak: f32,
    pub limit: f32,
    /// Time of the peak.
    pub at_s: f32,
    /// What the peak measures: `drift`, `slip`, `clearance`, `depth` or `error` (metres or m/s).
    pub metric: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactSpan {
    pub from_s: f32,
    pub to_s: f32,
    pub intended_by: Vec<String>,
    pub measured: ContactMeasure,
    pub violations: Vec<Violation>,
    pub status: ContactStatus,
    pub covered_by: Option<String>,
    /// The plant tolerance used, metres (0 when none was declared).
    pub tolerance_m: f32,
    /// First and last sample index (into the whole set).
    pub samples: [usize; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SupportReport {
    pub effector: String,
    pub series: ContactSeries,
    pub spans: Vec<ContactSpan>,
    /// Penetration while swinging or free.
    pub free_violations: Vec<Violation>,
    /// Swing or free runs resting on the ground without a declaration.
    pub unlabelled: Vec<[f32; 2]>,
    /// Times where the solver's slip and the measured slip disagree.
    pub solver_disagreement: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FootfallRef {
    pub support: String,
    pub index: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FootfallMeasure {
    pub footfall: FootfallRef,
    pub slip_max: f32,
    pub drift: f32,
    pub clearance_min: f32,
    pub error_max: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContactSummary {
    pub spans: usize,
    pub holds: usize,
    pub slides: usize,
    pub penetrates: usize,
    pub floats: usize,
    pub fails_constraint: usize,
    pub unlabelled: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactReport {
    pub reference_length_m: f32,
    pub supports: Vec<SupportReport>,
    pub footfalls: Vec<FootfallMeasure>,
    pub summary: ContactSummary,
}

fn horizontal(a: Vec3) -> f32 {
    Vec2::new(a.x, a.z).length()
}

/// Horizontal speed by central difference on (possibly non-uniform) times.
pub(crate) fn horizontal_speed(t: &[f32], p: &[Vec3]) -> Vec<f32> {
    let n = p.len();
    (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(1), (i + 1).min(n - 1));
            let dt = t[b] - t[a];
            if b == a || dt <= 0.0 {
                0.0
            } else {
                horizontal(p[b] - p[a]) / dt
            }
        })
        .collect()
}

/// Runs of at least `min` samples where `cond` holds, restricted to `[lo, hi]`.
fn cond_runs(cond: &[bool], lo: usize, hi: usize, min: usize) -> Vec<(usize, usize)> {
    runs(&cond[lo..=hi]).into_iter().map(|(a, b)| (a + lo, b + lo)).filter(|(a, b)| b - a + 1 >= min).collect()
}

/// Measure contacts for the given support effectors (every support when `None`).
pub fn contacts(set: &SampleSet, effectors: Option<&[String]>, th: &Thresholds) -> Result<ContactReport> {
    let c = set.compiled();
    let art = c.articulation();
    let decl = set.declarations();
    let scene = &set.performance().scene;
    let l = set.reference_length();
    let min_run = th.samples(MIN_RUN);
    let list: Vec<String> = match effectors {
        Some(e) => e.to_vec(),
        None => art.supports.iter().map(|s| s.effector.clone()).collect(),
    };
    let data = set.data(Which::All);
    let t: Vec<f32> = data.iter().map(|s| s.t).collect();
    let n = t.len();
    let mut supports = Vec::new();
    let mut summary = ContactSummary::default();
    for eff in &list {
        let p = set.positions(Which::All, eff, &TrailFrame::World {})?;
        let id = c.effector_id(eff);
        let states: Vec<Option<&thrum_gen_perform::ContactState>> =
            data.iter().map(|s| id.and_then(|id| s.frame.contacts.iter().find(|k| k.effector == id))).collect();
        let state: Vec<ContactPhase> = states.iter().map(|s| s.map_or(ContactPhase::Free, |k| k.state)).collect();
        let error: Vec<f32> = states.iter().map(|s| s.map_or(0.0, |k| k.error)).collect();
        let clearance: Vec<f32> = p.iter().map(|q| q.y - scene.height(q.x, q.z)).collect();
        let mut slip = horizontal_speed(&t, &p);
        let planted: Vec<bool> = state.iter().map(|s| *s == ContactPhase::Planted).collect();
        // Within a planted run the speed is differenced inside the run only, so a release or a
        // touch-down at its ends does not count as slip of the stance.
        for (a, b) in runs(&planted) {
            if b > a {
                let local = horizontal_speed(&t[a..=b], &p[a..=b]);
                slip[a..=b].copy_from_slice(&local);
            }
        }
        let mut spans = Vec::new();
        for (a, b) in runs(&planted).into_iter().filter(|(a, b)| b - a + 1 >= min_run) {
            let mut intended: Vec<String> = Vec::new();
            for s in &states[a..=b] {
                if let Some(o) = s.and_then(|k| k.constraint) {
                    let e = c.origin(o).element.clone();
                    if !e.is_empty() && !intended.contains(&e) {
                        intended.push(e);
                    }
                }
            }
            for f in plan_footfalls(c).iter().filter(|f| f.footfall.support == *eff && f.footfall.touch_down <= t[b] && f.footfall.lift_off >= t[a]) {
                let r = f.element();
                if !intended.contains(&r) {
                    intended.push(r);
                }
            }
            let tol = intended.iter().filter_map(|i| decl.constraint(i)).map(|ci| ci.tolerance).fold(0.0f32, f32::max);
            let anchor: Vec<Vec3> = (a..=b).map(|i| states[i].and_then(|k| k.target).map_or(p[a], Vec3::from_array)).collect();
            let drift: Vec<f32> = (a..=b).map(|i| horizontal(p[i] - anchor[i - a])).collect();
            let measured = ContactMeasure {
                max_slip: slip[a..=b].iter().copied().fold(0.0, f32::max),
                rms_slip: (slip[a..=b].iter().map(|s| s * s).sum::<f32>() / (b - a + 1) as f32).sqrt(),
                drift: drift.iter().copied().fold(0.0, f32::max),
                min_clearance: clearance[a..=b].iter().copied().fold(f32::INFINITY, f32::min),
                max_clearance: clearance[a..=b].iter().copied().fold(f32::NEG_INFINITY, f32::max),
                max_error: error[a..=b].iter().copied().fold(0.0, f32::max),
            };
            let drift_lim = (th.get(SLIP_DRIFT_MAX) * l).max(tol);
            let slip_lim = th.get(SLIP_SPEED_MAX) * l;
            let tol_or = if tol > 0.0 { tol } else { th.get(PLANT_TOLERANCE_DEFAULT) * l };
            let mut drift_all = vec![0.0f32; n];
            drift_all[a..=b].copy_from_slice(&drift);
            let mut violations = Vec::new();
            let slide: Vec<bool> = (0..n).map(|i| i >= a && i <= b && (drift_all[i] > drift_lim || slip[i] > slip_lim)).collect();
            for (x, y) in cond_runs(&slide, a, b, min_run) {
                let dmax = (x..=y).max_by(|&i, &j| drift_all[i].total_cmp(&drift_all[j])).unwrap_or(x);
                let smax = (x..=y).max_by(|&i, &j| slip[i].total_cmp(&slip[j])).unwrap_or(x);
                let v = if drift_all[dmax] > drift_lim {
                    Violation {
                        kind: ContactStatus::Slides,
                        from_s: t[x],
                        to_s: t[y],
                        peak: drift_all[dmax],
                        limit: drift_lim,
                        at_s: t[dmax],
                        metric: "drift".into(),
                    }
                } else {
                    Violation { kind: ContactStatus::Slides, from_s: t[x], to_s: t[y], peak: slip[smax], limit: slip_lim, at_s: t[smax], metric: "slip".into() }
                };
                violations.push(v);
            }
            let float_lim = th.get(FLOAT_MAX) * l;
            // Floating is judged at mid-stance: CONTACT_SETTLE after touch-down and before lift-off.
            let settle = th.get(CONTACT_SETTLE);
            let floats: Vec<bool> = (0..n).map(|i| clearance[i] > float_lim && t[i] >= t[a] + settle - 1e-6 && t[i] <= t[b] - settle + 1e-6).collect();
            for (x, y) in cond_runs(&floats, a, b, min_run) {
                let k = (x..=y).max_by(|&i, &j| clearance[i].total_cmp(&clearance[j])).unwrap_or(x);
                violations.push(Violation {
                    kind: ContactStatus::Floats,
                    from_s: t[x],
                    to_s: t[y],
                    peak: clearance[k],
                    limit: float_lim,
                    at_s: t[k],
                    metric: "clearance".into(),
                });
            }
            let pen_lim = th.get(PENETRATION_MAX) * l;
            let pen: Vec<bool> = clearance.iter().map(|c| *c < -pen_lim).collect();
            for (x, y) in cond_runs(&pen, a, b, min_run) {
                let k = (x..=y).min_by(|&i, &j| clearance[i].total_cmp(&clearance[j])).unwrap_or(x);
                violations.push(Violation {
                    kind: ContactStatus::Penetrates,
                    from_s: t[x],
                    to_s: t[y],
                    peak: -clearance[k],
                    limit: pen_lim,
                    at_s: t[k],
                    metric: "depth".into(),
                });
            }
            let fails: Vec<bool> = error.iter().map(|e| *e > tol_or).collect();
            for (x, y) in cond_runs(&fails, a, b, min_run) {
                let k = (x..=y).max_by(|&i, &j| error[i].total_cmp(&error[j])).unwrap_or(x);
                violations.push(Violation {
                    kind: ContactStatus::FailsConstraint,
                    from_s: t[x],
                    to_s: t[y],
                    peak: error[k],
                    limit: tol_or,
                    at_s: t[k],
                    metric: "error".into(),
                });
            }
            let worst = violations.iter().max_by(|x, y| x.kind.rank().cmp(&y.kind.rank()).then(y.from_s.total_cmp(&x.from_s)));
            let status = worst.map_or(ContactStatus::Holds, |v| v.kind);
            let covered_by = worst.and_then(|v| coverage(art, &decl.exceptions, v.kind.validator(), std::slice::from_ref(eff), v.from_s, v.to_s).covered_by);
            summary.spans += 1;
            match status {
                ContactStatus::Holds => summary.holds += 1,
                ContactStatus::Slides => summary.slides += 1,
                ContactStatus::Penetrates => summary.penetrates += 1,
                ContactStatus::Floats => summary.floats += 1,
                ContactStatus::FailsConstraint => summary.fails_constraint += 1,
            }
            spans.push(ContactSpan {
                from_s: t[a],
                to_s: t[b],
                intended_by: intended,
                measured,
                violations,
                status,
                covered_by,
                tolerance_m: tol,
                samples: [a, b],
            });
        }
        // Penetration while not planted.
        let pen_lim = th.get(PENETRATION_MAX) * l;
        let free_pen: Vec<bool> = (0..n).map(|i| !planted[i] && clearance[i] < -pen_lim).collect();
        let mut free_violations = Vec::new();
        if n > 0 {
            for (x, y) in cond_runs(&free_pen, 0, n - 1, min_run) {
                let k = (x..=y).min_by(|&i, &j| clearance[i].total_cmp(&clearance[j])).unwrap_or(x);
                free_violations.push(Violation {
                    kind: ContactStatus::Penetrates,
                    from_s: t[x],
                    to_s: t[y],
                    peak: -clearance[k],
                    limit: pen_lim,
                    at_s: t[k],
                    metric: "depth".into(),
                });
            }
        }
        // Unlabelled resting contact.
        let rest_c = th.get(REST_CLEARANCE) * l;
        let rest_v = th.get(REST_SPEED) * l;
        let resting: Vec<bool> = (0..n).map(|i| !planted[i] && clearance[i] < rest_c && slip[i] < rest_v).collect();
        let hold_min = th.get(HOLD_MIN_S);
        let unlabelled: Vec<[f32; 2]> =
            runs(&resting).into_iter().filter(|(a, b)| b - a + 1 >= min_run && t[*b] - t[*a] >= hold_min - 1e-6).map(|(a, b)| [t[a], t[b]]).collect();
        summary.unlabelled += unlabelled.len();
        let agree = th.get(SOLVER_AGREE) * l;
        let solver_disagreement: Vec<f32> =
            (0..n).filter(|&i| planted[i] && (states[i].map_or(0.0, |k| k.slip) - slip[i]).abs() > agree).map(|i| t[i]).collect();
        supports.push(SupportReport {
            effector: eff.clone(),
            series: ContactSeries { t: t.clone(), state, clearance, slip, error },
            spans,
            free_violations,
            unlabelled,
            solver_disagreement,
        });
    }
    // Footfall measures, matched by (support, index).
    let mut footfalls = Vec::new();
    for pf in plan_footfalls(c) {
        let f = &pf.footfall;
        let Some(s) = supports.iter().find(|s| s.effector == f.support) else { continue };
        let p = set.positions(Which::All, &f.support, &TrailFrame::World {})?;
        let idx: Vec<usize> = (0..n).filter(|&i| t[i] >= f.touch_down - 1e-6 && t[i] <= f.lift_off + 1e-6).collect();
        let Some(&first) = idx.first() else { continue };
        footfalls.push(FootfallMeasure {
            footfall: FootfallRef { support: f.support.clone(), index: f.index },
            slip_max: idx.iter().map(|&i| s.series.slip[i]).fold(0.0, f32::max),
            drift: idx.iter().map(|&i| horizontal(p[i] - p[first])).fold(0.0, f32::max),
            clearance_min: idx.iter().map(|&i| s.series.clearance[i]).fold(f32::INFINITY, f32::min),
            error_max: idx.iter().map(|&i| s.series.error[i]).fold(0.0, f32::max),
        });
    }
    Ok(ContactReport { reference_length_m: l, supports, footfalls, summary })
}
