//! Deformation over a performance (docs/observatory.md section 7.2): sampled frames become
//! named poses, measured and judged by `thrum-gen-deform`; this module adds only time.

use crate::sample::{SampleSet, Which};
use crate::util::fmt3;
use serde::{Deserialize, Serialize};
use thrum_gen_core::{OntogenError, Result, Severity};
use thrum_gen_deform::{findings, merge_findings, CoveredSpan, DeformFinding, Deformer, MeasureContext, MetricOptions, NamedPose, PoseClass};
use thrum_gen_motion::ExceptionKind;
use thrum_gen_perform::sample;
use thrum_gen_rig::ControlState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeatScalar {
    #[default]
    AreaRatio,
    EdgeStretch,
    DisplacementFromLbs,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DeformationOptions {
    /// A regular grid of poses at this step instead of key times and channel extremes.
    #[serde(default)]
    pub step: Option<f32>,
    /// Parts to report series for (all when empty).
    #[serde(default)]
    pub parts: Vec<String>,
    #[serde(default)]
    pub bands: Option<MetricOptions>,
    /// Number of heat times (default 3).
    #[serde(default)]
    pub heat: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartSeries {
    pub part: String,
    /// `area_ratio`, `volume_ratio`, `inverted` or `collapsed`.
    pub metric: String,
    pub t: Vec<f32>,
    pub v: Vec<f32>,
    pub band: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeatTime {
    pub t: f32,
    pub finding: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeformationReport {
    /// Pose names and their times.
    pub poses: Vec<(String, f32)>,
    pub series: Vec<PartSeries>,
    /// Ranked by severity, then by distance outside the band.
    pub findings: Vec<DeformFinding>,
    pub heat: Vec<HeatTime>,
}

/// The pose name of a performance frame: `perf:<id>@<seconds, 3 decimals>`.
pub fn pose_name(performance: &str, t: f32) -> String {
    format!("perf:{performance}@{}", fmt3(t))
}

/// The times measured: pose-key times and per-channel extremes, or a regular grid.
pub fn deformation_times(set: &SampleSet, step: Option<f32>) -> Result<Vec<f32>> {
    let mut times: Vec<f32> = Vec::new();
    match step {
        Some(s) => {
            if !(s.is_finite() && s > 1e-4) {
                return Err(OntogenError::new("observe.step", format!("step {s} s is not usable")).hint("use a positive step"));
            }
            let n = ((set.to - set.from) as f64 / s as f64 + 1e-4).floor() as usize;
            times.extend((0..=n).map(|i| crate::util::grid_time(set.from, s, i).min(set.to)));
        }
        None => {
            let decl = set.declarations();
            times.extend(decl.pose_keys.iter().map(|k| k.t).filter(|t| *t >= set.from - 1e-6 && *t <= set.to + 1e-6));
            let grid = set.times_of(Which::Grid);
            let c = set.compiled();
            for i in 0..c.channel_count() {
                let id = thrum_gen_perform::ChannelId(i as u32);
                let name = c.channel_name(id);
                if name.starts_with("root:") {
                    continue;
                }
                let v: Vec<f32> = (0..grid.len()).filter_map(|k| set.grid_frame(k).and_then(|f| f.channels.get(i).copied())).collect();
                if v.len() != grid.len() || v.is_empty() {
                    continue;
                }
                let (lo, hi) = v.iter().enumerate().fold((0, 0), |(lo, hi), (k, x)| (if *x < v[lo] { k } else { lo }, if *x > v[hi] { k } else { hi }));
                if v[hi] - v[lo] > 1e-4 {
                    times.push(grid[lo]);
                    times.push(grid[hi]);
                }
            }
        }
    }
    times.sort_by(f32::total_cmp);
    let half = 0.5 * set.step;
    times.dedup_by(|a, b| (*a - *b).abs() < half);
    Ok(times)
}

/// Exceptions of kind `over_compress` and `stretch` as covered spans.
pub fn covered_spans(set: &SampleSet) -> Vec<CoveredSpan> {
    set.declarations()
        .exceptions
        .iter()
        .filter(|e| matches!(e.kind, ExceptionKind::OverCompress | ExceptionKind::Stretch))
        .map(|e| CoveredSpan {
            kind: serde_json::to_value(e.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
            subjects: e.subjects.clone(),
            from_s: e.from_s,
            to_s: e.to_s,
            id: e.id.clone(),
        })
        .collect()
}

fn state_of(set: &SampleSet, channels: &[f32]) -> ControlState {
    let mut s = ControlState::new();
    for (k, v) in set.compiled().channels_named(channels) {
        if !k.starts_with("root:") {
            s.set(k, v);
        }
    }
    s
}

fn severity_rank(s: Severity) -> u8 {
    match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
    }
}

/// Distance of a finding's value outside its band.
pub fn band_excess(f: &DeformFinding) -> f32 {
    if f.value < f.band[0] {
        f.band[0] - f.value
    } else if f.value > f.band[1] {
        f.value - f.band[1]
    } else {
        0.0
    }
}

/// Measure deformation over the performance with a deformer built for the same creature.
pub fn deformation(set: &SampleSet, deformer: &Deformer, opts: &DeformationOptions) -> Result<DeformationReport> {
    let c = set.compiled();
    let times = deformation_times(set, opts.step)?;
    let options = opts.bands.clone().unwrap_or_default();
    let ctx = MeasureContext { attached: &[], options: options.clone() };
    let covered = covered_spans(set);
    let id = &set.declarations().performance;
    let mut poses = Vec::new();
    let mut all = Vec::new();
    let mut series: Vec<PartSeries> = Vec::new();
    for &t in &times {
        let frame = sample(c, t);
        let named = NamedPose { name: pose_name(id, t), class: PoseClass::Frame, state: state_of(set, &frame.channels), time_s: Some(t) };
        let m = deformer.measure_pose(&frame.pose, &named.state, &ctx);
        for (part, pm) in &m.parts {
            if !opts.parts.is_empty() && !opts.parts.contains(part) {
                continue;
            }
            let mut push = |metric: &str, v: f32, band: [f32; 2]| match series.iter_mut().find(|s| s.part == *part && s.metric == metric) {
                Some(s) => {
                    s.t.push(t);
                    s.v.push(v);
                }
                None => series.push(PartSeries { part: part.clone(), metric: metric.to_string(), t: vec![t], v: vec![v], band }),
            };
            push("area_ratio", pm.area_ratio, options.part_area_warn);
            if let Some(v) = pm.volume_ratio {
                push("volume_ratio", v, options.volume_warn);
            }
            push("inverted", pm.inverted as f32, [0.0, 0.0]);
            push("collapsed", pm.collapsed as f32, [0.0, 0.0]);
        }
        all.extend(findings(&m, &named, &frame.pose, deformer.spec(), &ctx, &covered));
        poses.push((named.name.clone(), t));
    }
    let mut out = merge_findings(all);
    out.extend(deformer.fit_findings()?);
    out.sort_by(|a, b| severity_rank(a.severity).cmp(&severity_rank(b.severity)).then(band_excess(b).total_cmp(&band_excess(a))).then(a.id.cmp(&b.id)));
    let mut heat: Vec<HeatTime> = Vec::new();
    for f in &out {
        if heat.len() >= opts.heat.unwrap_or(3) {
            break;
        }
        if let Some((_, t)) = poses.iter().find(|(n, _)| *n == f.pose) {
            if !heat.iter().any(|h| (h.t - t).abs() < 1e-6) {
                heat.push(HeatTime { t: *t, finding: f.id.clone() });
            }
        }
    }
    heat.sort_by(|a, b| a.t.total_cmp(&b.t));
    Ok(DeformationReport { poses, series, findings: out, heat })
}

/// The per-vertex scalar of the surface at `t`, for the heat pass.
pub fn vertex_scalars(set: &SampleSet, deformer: &Deformer, t: f32, scalar: HeatScalar, bands: Option<&MetricOptions>) -> Result<Vec<f32>> {
    let c = set.compiled();
    if !(t.is_finite() && t >= -1e-5 && t <= c.duration() + 1e-5) {
        return Err(OntogenError::new("observe.time_range", format!("time {t} s is outside the performance (0..={} s)", c.duration())));
    }
    let frame = sample(c, t.clamp(0.0, c.duration()));
    let ctx = MeasureContext { attached: &[], options: bands.cloned().unwrap_or_default() };
    let m = deformer.measure_pose(&frame.pose, &state_of(set, &frame.channels), &ctx);
    Ok(match scalar {
        HeatScalar::AreaRatio => m.vertex.area_ratio,
        HeatScalar::EdgeStretch => m.vertex.edge_stretch,
        HeatScalar::DisplacementFromLbs => m.vertex.displacement_from_lbs,
    })
}
