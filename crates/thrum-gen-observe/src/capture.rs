//! Capture plans (docs/observatory.md section 10): focused evidence for one finding, its padded
//! interval, the times to show, the overlay and strip of its validator's family, the box the
//! camera fits and the numeric slice behind the images.

use crate::diagnose::DiagnosisReport;
use crate::finding::{Evidence, MotionFinding};
use crate::sample::{SampleSet, TrailFrame, Watch, Which};
use crate::util::{diff1, diff2};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CaptureOptions {
    /// Default `max(0.25 s, 20% of the interval)`.
    #[serde(default)]
    pub margin: Option<f32>,
    /// Default 8 uniform times over the padded interval plus every evidence time, at most 12.
    #[serde(default)]
    pub times: Option<Vec<f32>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureSlice {
    pub t: Vec<f32>,
    #[serde(rename = "speed_L_s")]
    pub speed_l_s: Vec<f32>,
    #[serde(rename = "acceleration_L_s2")]
    pub acceleration_l_s2: Vec<f32>,
    pub limit: BTreeMap<String, f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvidencePlan {
    pub finding: String,
    pub validator: String,
    pub interval: [f32; 2],
    pub padded: [f32; 2],
    pub watch: Watch,
    pub times: Vec<f32>,
    /// `contact`, `continuity`, `deform`, `balance`, `loop` or `other`.
    pub family: String,
    pub overlays: Vec<String>,
    pub strip: Vec<String>,
    /// World box the camera fits: the watched landmarks over the padded interval, expanded by
    /// `0.6 L` (and down to the ground `1 L` around a contact).
    pub fit_box: [[f32; 3]; 2],
    pub slice: Option<CaptureSlice>,
    pub evidence: Vec<Evidence>,
    pub covered_by: Option<String>,
}

/// The finding with `id` in a report, or `observe.finding_stale`.
pub fn find_finding<'a>(report: &'a DiagnosisReport, id: &str) -> Result<&'a MotionFinding> {
    report.finding(id).ok_or_else(|| {
        OntogenError::new("observe.finding_stale", format!("no finding `{id}` on this revision"))
            .subject(id)
            .hint("diagnose the revision again and capture one of its findings")
    })
}

/// The family of a validator and its overlay and strip.
fn family(validator: &str) -> (&'static str, Vec<&'static str>, Vec<&'static str>) {
    let head = validator.split('.').next().unwrap_or("");
    match head {
        "contact" | "constraint" => ("contact", vec!["contacts", "trails", "footfall_map"], vec!["footfall_diagram", "clearance", "slip"]),
        "continuity" => ("continuity", vec!["trails", "speed", "events"], vec!["speed", "acceleration"]),
        "deform" => ("deform", vec!["heat"], vec!["metric_series"]),
        "balance" | "flight" => ("balance", vec!["com_trail", "support_region"], vec!["com_height", "com_acceleration"]),
        "loop" => ("loop", vec!["first_and_last"], vec!["mismatch_table"]),
        _ => ("other", vec!["trails"], vec!["speed"]),
    }
}

/// The capture plan of a finding over a sample set of the same revision.
pub fn evidence_plan(set: &SampleSet, f: &MotionFinding, o: &CaptureOptions) -> Result<EvidencePlan> {
    let c = set.compiled();
    let art = c.articulation();
    let l = set.reference_length();
    let (from, to) = (f.interval.from_s, f.interval.to_s);
    let margin = o.margin.unwrap_or_else(|| (0.2 * (to - from)).max(0.25));
    let padded = [(from - margin).max(0.0), (to + margin).min(c.duration())];
    let mut watch = Watch::default();
    for s in &f.subject {
        if s == "com" || s == "root" || art.landmarks.contains_key(s) {
            watch.landmarks.push(s.clone());
        } else if art.landmarks.contains_key(&format!("{s}.tip")) {
            watch.landmarks.push(format!("{s}.tip"));
            watch.controls.push(s.clone());
        } else if art.channel(s).is_some() || art.control(s).is_some() {
            watch.controls.push(s.clone());
        } else {
            watch.region = Some(s.clone());
        }
    }
    let (fam, overlays, strip) = family(&f.validator);
    let times = match &o.times {
        Some(t) => t.iter().copied().filter(|x| *x >= padded[0] - 1e-6 && *x <= padded[1] + 1e-6).collect(),
        None => {
            let mut t: Vec<f32> = f.evidence.iter().map(|e| e.at_s).filter(|x| *x >= padded[0] - 1e-6 && *x <= padded[1] + 1e-6).collect();
            t.truncate(12);
            let n = 8usize;
            for k in 0..n {
                if t.len() >= 12 {
                    break;
                }
                t.push(padded[0] + (padded[1] - padded[0]) * k as f32 / (n - 1) as f32);
            }
            t.sort_by(f32::total_cmp);
            t.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
            t
        }
    };
    let grid = set.times_of(Which::Grid);
    let idx: Vec<usize> = (0..grid.len()).filter(|&i| grid[i] >= padded[0] - 1e-6 && grid[i] <= padded[1] + 1e-6).collect();
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    let mut first_path: Option<Vec<Vec3>> = None;
    for lm in &watch.landmarks {
        let p = set.positions(Which::Grid, lm, &TrailFrame::World {})?;
        for &i in &idx {
            lo = lo.min(p[i]);
            hi = hi.max(p[i]);
        }
        if first_path.is_none() {
            first_path = Some(p);
        }
    }
    if !lo.is_finite() {
        for s in set.data(Which::Grid).iter().filter(|s| s.t >= padded[0] - 1e-6 && s.t <= padded[1] + 1e-6) {
            let r = s.root.w_axis.truncate();
            lo = lo.min(r);
            hi = hi.max(r);
        }
    }
    if !lo.is_finite() {
        lo = Vec3::ZERO;
        hi = Vec3::ZERO;
    }
    lo -= Vec3::splat(0.6 * l);
    hi += Vec3::splat(0.6 * l);
    if fam == "contact" {
        let scene = &set.performance().scene;
        let ground = scene.height(0.5 * (lo.x + hi.x), 0.5 * (lo.z + hi.z));
        lo = lo.min(Vec3::new(lo.x - 0.4 * l, ground, lo.z - 0.4 * l));
        hi = hi.max(Vec3::new(hi.x + 0.4 * l, hi.y, hi.z + 0.4 * l));
    }
    let slice = first_path.map(|p| {
        let h = set.step;
        let v = diff1(&p, h);
        let a = diff2(&p, h);
        let limit: BTreeMap<String, f32> = f.evidence.iter().filter_map(|e| e.expected.max.map(|m| (e.metric.clone(), m))).collect();
        CaptureSlice {
            t: idx.iter().map(|&i| grid[i]).collect(),
            speed_l_s: idx.iter().map(|&i| v[i].length() / l).collect(),
            acceleration_l_s2: idx.iter().map(|&i| a[i].length() / l).collect(),
            limit,
        }
    });
    Ok(EvidencePlan {
        finding: f.id.clone(),
        validator: f.validator.clone(),
        interval: [from, to],
        padded,
        watch,
        times,
        family: fam.to_string(),
        overlays: overlays.into_iter().map(str::to_string).collect(),
        strip: strip.into_iter().map(str::to_string).collect(),
        fit_box: [lo.to_array(), hi.to_array()],
        slice,
        evidence: f.evidence.clone(),
        covered_by: f.covered_by.clone(),
    })
}
