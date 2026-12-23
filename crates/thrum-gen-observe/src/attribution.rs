//! Attribution (docs/motion-authoring.md section 3.5): recorded origins and the body channels
//! that moved most, and the bounded deep attribution that removes candidates one at a time and
//! in pairs and re-measures through a recompile supplied by the caller.

use crate::constants::*;
use crate::context::{channel_range, driving_channels, landmark_bone, owning_control};
use crate::finding::{Attribution, Band, Evidence, MotionFinding};
use crate::sample::{sample_set_shared, SampleRequest, SampleSet};
use crate::util::short_hash;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use thrum_gen_core::Result;
use thrum_gen_motion::Performance;
use thrum_gen_perform::CompiledPerformance;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MovedChannel {
    pub channel: String,
    /// The largest change from the interval's start, in the channel's unit.
    pub delta: f32,
    /// The same as a fraction of the channel's range.
    pub normalised: f32,
    pub sources: Vec<String>,
}

/// The channels driving `subjects` that moved most over `[from, to]`, judged at the ends and
/// at `worst`, at most `n`.
pub fn moved_channels(set: &SampleSet, subjects: &[String], from: f32, to: f32, worst: f32, n: usize) -> Vec<MovedChannel> {
    let c = set.compiled();
    let art = c.articulation();
    let decl = set.declarations();
    let mut channels: Vec<String> = Vec::new();
    for s in subjects {
        for ch in driving_channels(art, c.rig(), s) {
            if !channels.contains(&ch) {
                channels.push(ch);
            }
        }
    }
    let frames: Vec<&thrum_gen_perform::Frame> = [from, to, worst].iter().map(|&t| set.frames[set.nearest(t)].as_ref()).collect();
    let mut out: Vec<MovedChannel> = channels
        .iter()
        .filter_map(|ch| {
            let id = c.channel_id(ch)?;
            let v: Vec<f32> = frames.iter().map(|f| f.channels.get(id.index()).copied().unwrap_or(0.0)).collect();
            let (d1, d2) = (v[1] - v[0], v[2] - v[0]);
            let delta = if d2.abs() > d1.abs() { d2 } else { d1 };
            let normalised = delta.abs() / channel_range(art, ch);
            (normalised > 1e-6).then(|| MovedChannel { channel: ch.clone(), delta, normalised, sources: decl.sources_writing(ch) })
        })
        .collect();
    out.sort_by(|a, b| b.normalised.total_cmp(&a.normalised).then(a.channel.cmp(&b.channel)));
    out.truncate(n);
    out
}

/// Recorded attribution: the primary suspects, then the sources of the channels that moved most,
/// with a `moved:<channel>` evidence entry per channel.
pub fn recorded(set: &SampleSet, primary: &[String], subjects: &[String], from: f32, to: f32, worst: f32, th: &Thresholds) -> (Vec<String>, Vec<Evidence>) {
    let mut responsible: Vec<String> = primary.to_vec();
    let mut evidence = Vec::new();
    for m in moved_channels(set, subjects, from, to, worst, th.samples(ATTRIBUTION_CHANNELS)) {
        evidence.push(Evidence { metric: format!("moved:{}", m.channel), value: m.delta, expected: Band::none(), at_s: worst });
        for s in m.sources {
            if !responsible.contains(&s) {
                responsible.push(s);
            }
        }
    }
    (responsible, evidence)
}

/// One removal of deep attribution.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Removal {
    MuteLayer { layer: String },
    RemoveSource { source: String },
    RemovePoseChannel { source: String, pose: String, channel: String },
    DisableConstraint { constraint: String },
    BypassDynamic { dynamic: String },
    NeutralStyle { key: String },
}

impl Removal {
    /// The authored element the removal takes out.
    pub fn element(&self) -> &str {
        match self {
            Removal::MuteLayer { layer } => layer,
            Removal::RemoveSource { source } => source,
            Removal::RemovePoseChannel { pose, .. } => pose,
            Removal::DisableConstraint { constraint } => constraint,
            Removal::BypassDynamic { dynamic } => dynamic,
            Removal::NeutralStyle { key } => key,
        }
    }

    /// Apply to a copy of the performance; false when the element is not there.
    pub fn apply(&self, perf: &mut Performance) -> bool {
        match self {
            Removal::MuteLayer { layer } => perf.layers.iter_mut().find(|l| l.id == *layer).map(|l| l.mute = true).is_some(),
            Removal::RemoveSource { source } => {
                for l in &mut perf.layers {
                    if let Some(i) = l.sources.iter().position(|s| s.id() == source) {
                        l.sources.remove(i);
                        return true;
                    }
                }
                false
            }
            Removal::RemovePoseChannel { source, pose, channel } => match perf.source_mut(source) {
                Some(thrum_gen_motion::Source::Poses(p)) => p.keys.iter_mut().find(|k| k.id == *pose).is_some_and(|k| k.pose.remove(channel).is_some()),
                _ => false,
            },
            Removal::DisableConstraint { constraint } => perf.constraints.iter_mut().find(|c| c.id == *constraint).map(|c| c.weight = 0.0).is_some(),
            Removal::BypassDynamic { dynamic } => perf.dynamics.iter_mut().find(|d| d.id == *dynamic).map(|d| d.gain = 0.0).is_some(),
            Removal::NeutralStyle { key } => perf.style.values.remove(key).is_some(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AblationCandidate {
    pub removal: Removal,
    pub score: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AblationResult {
    pub elements: Vec<String>,
    pub value: f32,
    pub reduction: f32,
    pub removed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeepAttribution {
    pub attribution: Attribution,
    pub responsible: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub tried: Vec<AblationResult>,
}

/// Results keyed by (performance hash, finding id, candidate set).
#[derive(Clone, Debug, Default)]
pub struct AblationCache {
    map: BTreeMap<String, DeepAttribution>,
}

/// The candidates of deep attribution for a finding, ranked by recorded movement and cut to
/// `ATTRIBUTION_CANDIDATES`.
pub fn candidates(set: &SampleSet, f: &MotionFinding, th: &Thresholds) -> Vec<AblationCandidate> {
    let c = set.compiled();
    let art = c.articulation();
    let decl = set.declarations();
    let (from, to) = (f.interval.from_s, f.interval.to_s);
    let worst = f.evidence.first().map_or(from, |e| e.at_s);
    let moved = moved_channels(set, &f.subject, from, to, worst, usize::MAX);
    let score_of = |chs: &[String]| moved.iter().filter(|m| chs.contains(&m.channel)).map(|m| m.normalised).sum::<f32>();
    let active = |a: f32, b: f32| b >= from - 1e-6 && a <= to + 1e-6;
    let mut out: Vec<AblationCandidate> = Vec::new();
    for l in &decl.layers {
        let chs: Vec<String> = decl.sources.iter().filter(|s| s.layer == l.id && active(s.from_s, s.to_s)).flat_map(|s| s.channels.clone()).collect();
        let s = score_of(&chs);
        if s > 0.0 && !l.mute {
            out.push(AblationCandidate { removal: Removal::MuteLayer { layer: l.id.clone() }, score: s });
        }
    }
    for src in decl.sources.iter().filter(|s| active(s.from_s, s.to_s)) {
        let s = score_of(&src.channels);
        if s > 0.0 {
            out.push(AblationCandidate { removal: Removal::RemoveSource { source: src.id.clone() }, score: s });
        }
    }
    let all_moved: Vec<String> = moved.iter().map(|m| m.channel.clone()).collect();
    let mut keys: Vec<&crate::context::PoseKeyInfo> = Vec::new();
    for t in [from, to] {
        let (b, a) = decl.keys_around(t, &all_moved);
        keys.extend([b, a].into_iter().flatten());
    }
    keys.extend(decl.pose_keys.iter().filter(|k| k.t >= from && k.t <= to && k.values.keys().any(|ch| all_moved.contains(ch))));
    keys.sort_by(|a, b| a.id.cmp(&b.id));
    keys.dedup_by(|a, b| a.id == b.id);
    for k in keys {
        if let Some(m) = moved.iter().find(|m| k.values.contains_key(&m.channel)) {
            out.push(AblationCandidate {
                removal: Removal::RemovePoseChannel { source: k.source.clone(), pose: k.id.clone(), channel: m.channel.clone() },
                score: m.normalised,
            });
        }
    }
    for ci in decl.constraints.iter().filter(|c| active(c.from_s, c.to_s)) {
        let names = ci.effectors.iter().any(|e| f.subject.contains(e))
            || matches!(&ci.spec, thrum_gen_motion::ConstraintSpec::Keep { landmark, .. } if f.subject.contains(landmark))
            || f.responsible.contains(&ci.id);
        if names {
            out.push(AblationCandidate { removal: Removal::DisableConstraint { constraint: ci.id.clone() }, score: 0.0 });
        }
    }
    let owners: Vec<String> = f
        .subject
        .iter()
        .filter_map(|s| {
            landmark_bone(art, s).and_then(|b| owning_control(art, &b)).map(|c| c.id.clone()).or_else(|| s.strip_suffix(".tip").map(str::to_string))
        })
        .collect();
    for d in decl.dynamics.iter().filter(|d| owners.contains(&d.target) || f.subject.contains(&d.target)) {
        out.push(AblationCandidate { removal: Removal::BypassDynamic { dynamic: d.id.clone() }, score: 0.0 });
    }
    let top = moved.first().map_or(0.0, |m| m.normalised);
    for (k, v) in &set.performance().style.values {
        if *v != thrum_gen_motion::style::neutral(k) {
            out.push(AblationCandidate { removal: Removal::NeutralStyle { key: k.clone() }, score: top });
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.removal.cmp(&b.removal)));
    out.dedup_by(|a, b| a.removal == b.removal);
    out.truncate(th.samples(ATTRIBUTION_CANDIDATES));
    out
}

/// The worst value of a finding's primary metric and its band edge.
fn primary_metric(f: &MotionFinding) -> Option<(String, f32, Band)> {
    let e = f.evidence.iter().find(|e| !(e.metric.starts_with("moved:") || e.metric.starts_with("ablation:") || e.metric == "exception_overlap"))?;
    let worst = f.evidence.iter().filter(|x| x.metric == e.metric).map(|x| x.value).fold(e.value, |a, b| {
        if e.expected.min.is_some() && e.expected.max.is_none() {
            a.min(b)
        } else {
            a.max(b)
        }
    });
    Some((e.metric.clone(), worst, e.expected.clone()))
}

/// Deep attribution of one finding. `recompile` compiles an ablated performance against the same
/// creature and selection.
pub fn deep_attribution(
    set: &SampleSet,
    f: &MotionFinding,
    th: &Thresholds,
    recompile: &dyn Fn(&Performance) -> Result<CompiledPerformance>,
    cache: Option<&mut AblationCache>,
) -> Result<DeepAttribution> {
    let cands = candidates(set, f, th);
    let key = format!("{}|{}|{}", short_hash(set.performance(), 16), f.id, short_hash(&cands.iter().map(|c| c.removal.clone()).collect::<Vec<_>>(), 16));
    if let Some(c) = &cache {
        if let Some(hit) = c.map.get(&key) {
            return Ok(hit.clone());
        }
    }
    let Some((metric, base, band)) = primary_metric(f) else {
        return Ok(DeepAttribution { attribution: Attribution::Ambiguous, responsible: f.responsible.clone(), evidence: Vec::new(), tried: Vec::new() });
    };
    let higher_worse = band.max.is_some() || band.min.is_none();
    let edge = band.max.or(band.min).unwrap_or(0.0);
    let excess = (base - edge).abs().max(1e-9);
    let margin = 0.25f32;
    let measure = |removals: &[&Removal]| -> Result<Option<AblationResult>> {
        let mut perf = set.performance().clone();
        for r in removals {
            if !r.apply(&mut perf) {
                return Ok(None);
            }
        }
        let compiled = match recompile(&perf) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let dur = compiled.duration();
        let req = SampleRequest { from: (f.interval.from_s - margin).max(0.0), to: (f.interval.to_s + margin).min(dur), step: set.step, extra: Vec::new() };
        if req.to < req.from {
            return Ok(None);
        }
        let ablated = sample_set_shared(Arc::new(perf), Arc::new(compiled), &req)?;
        let report = crate::diagnose::diagnose(&ablated, th)?;
        let elements: Vec<String> = removals.iter().map(|r| r.element().to_string()).collect();
        Ok(Some(match report.findings.iter().find(|x| x.id == f.id) {
            Some(x) => {
                let v = x
                    .evidence
                    .iter()
                    .filter(|e| e.metric == metric)
                    .map(|e| e.value)
                    .fold(if higher_worse { f32::NEG_INFINITY } else { f32::INFINITY }, |a, b| if higher_worse { a.max(b) } else { a.min(b) });
                let v = if v.is_finite() { v } else { edge };
                let reduction = if higher_worse { base - v } else { v - base };
                AblationResult { elements, value: v, reduction, removed: false }
            }
            None => AblationResult { elements, value: edge, reduction: excess, removed: true },
        }))
    };
    let mut tried = Vec::new();
    for c in &cands {
        if let Some(r) = measure(&[&c.removal])? {
            tried.push(r);
        }
    }
    for i in 0..cands.len() {
        for j in i + 1..cands.len() {
            if let Some(r) = measure(&[&cands[i].removal, &cands[j].removal])? {
                tried.push(r);
            }
        }
    }
    let need = th.get(ATTRIBUTION_REDUCTION) * excess;
    let mut hits: Vec<&AblationResult> = tried.iter().filter(|r| r.removed || r.reduction >= need).collect();
    hits.sort_by(|a, b| b.reduction.total_cmp(&a.reduction).then(a.elements.len().cmp(&b.elements.len())).then(a.elements.cmp(&b.elements)));
    let out = if hits.is_empty() {
        DeepAttribution { attribution: Attribution::Ambiguous, responsible: f.responsible.clone(), evidence: Vec::new(), tried: tried.clone() }
    } else {
        let mut responsible = Vec::new();
        let mut evidence = Vec::new();
        for h in &hits {
            for e in &h.elements {
                if !responsible.contains(e) {
                    responsible.push(e.clone());
                }
            }
            evidence.push(Evidence {
                metric: format!("ablation:{}", h.elements.join("+")),
                value: h.reduction,
                expected: Band::min(need),
                at_s: f.interval.from_s,
            });
        }
        DeepAttribution { attribution: Attribution::Ablation, responsible, evidence, tried: tried.clone() }
    };
    if let Some(c) = cache {
        c.map.insert(key, out.clone());
    }
    Ok(out)
}

/// A finding with deep attribution applied.
pub fn with_deep(mut f: MotionFinding, deep: &DeepAttribution) -> MotionFinding {
    f.attribution = deep.attribution;
    if deep.attribution == Attribution::Ablation {
        f.responsible = deep.responsible.clone();
        f.evidence.extend(deep.evidence.iter().cloned());
    }
    f
}
