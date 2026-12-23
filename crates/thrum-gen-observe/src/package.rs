//! Evidence packages and variation sets as data (docs/motion-authoring.md sections 4.4 and 7),
//! the time selections of sheets (docs/observatory.md section 6.3) and the rhythm signals a
//! package and a comparison report.

use crate::context::Declarations;
use crate::diagnose::{Counts, DiagnosisReport};
use crate::finding::Interval;
use crate::manifest::EvidenceManifest;
use crate::rhythm::RhythmReport;
use crate::timeline::frame_grid;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result, RevisionId};
use thrum_gen_motion::{Duration, EmotionKey, MotionOp, ParamValue, Performance, PoseRole, ReadTarget, ShotCamera};

pub const EVIDENCE_SCHEMA: &str = "ontogen.motion-evidence/1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    pub name: String,
    pub subject: String,
    pub interval: Interval,
    pub value: f32,
    pub unit: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IntentRestated {
    pub brief: String,
    pub qualities: BTreeMap<String, f32>,
    pub camera: Option<ShotCamera>,
    pub must_read: Vec<ReadTarget>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BeatEvidence {
    pub beat: String,
    pub purpose: String,
    pub emotion: Option<EmotionKey>,
    pub reads: Vec<ReadTarget>,
    pub key_poses: Vec<String>,
    pub sheet: String,
    pub onion: String,
    pub trails: String,
    pub signals: Vec<Signal>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiagnosisDigest {
    pub counts: Counts,
    pub findings: Vec<String>,
}

impl DiagnosisDigest {
    pub fn of(r: &DiagnosisReport) -> DiagnosisDigest {
        DiagnosisDigest {
            counts: Counts { error: r.summary.error, warning: r.summary.warning, info: r.summary.info },
            findings: r.findings.iter().map(|f| f.id.clone()).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvidencePackage {
    pub schema: String,
    pub performance: String,
    pub revision: RevisionId,
    pub branch: String,
    pub intent: IntentRestated,
    pub beats: Vec<BeatEvidence>,
    pub whole: Vec<String>,
    pub open_observations: Vec<String>,
    pub diagnostics: DiagnosisDigest,
    pub signals: Vec<Signal>,
    pub manifest: EvidenceManifest,
}

/// The intent of a performance restated for a package.
pub fn intent_restated(perf: &Performance) -> IntentRestated {
    IntentRestated {
        brief: perf.intent.brief.clone(),
        qualities: perf.intent.qualities.clone(),
        camera: perf.intent.camera.clone(),
        must_read: perf.intent.must_read.clone(),
    }
}

/// The rhythm summary as signals: hold lengths, moves and peak speeds per part, onset lags,
/// follower lags, anticipation, overshoot and settle per move, contrast and twinning.
pub fn rhythm_signals(r: &RhythmReport, decl: &Declarations) -> Vec<Signal> {
    let iv = |a: f32, b: f32| Interval { from_s: a, to_s: b, beats: decl.beats_touching(a, b) };
    let whole = iv(0.0, decl.duration);
    let mut out = Vec::new();
    for p in &r.parts {
        let hold: f32 = p.holds.iter().map(|h| h.duration).sum();
        out.push(Signal { name: "hold.length".into(), subject: p.part.clone(), interval: whole.clone(), value: hold, unit: "s".into() });
        out.push(Signal { name: "move.count".into(), subject: p.part.clone(), interval: whole.clone(), value: p.moves.len() as f32, unit: "count".into() });
        let peak = p.moves.iter().filter_map(|m| m.peak_speed_l_s).fold(0.0f32, f32::max);
        out.push(Signal { name: "peak.speed".into(), subject: p.part.clone(), interval: whole.clone(), value: peak, unit: "L/s".into() });
    }
    for o in &r.onsets {
        let (a, b) = (decl.pose_key(&o.from_key).map_or(0.0, |k| k.t), decl.pose_key(&o.to_key).map_or(0.0, |k| k.t));
        for p in &o.parts {
            if let Some(l) = p.lag_s {
                out.push(Signal { name: "onset.lag".into(), subject: format!("{}@{}", p.part, o.from_key), interval: iv(a, b), value: l, unit: "s".into() });
            }
        }
    }
    for f in &r.followers {
        if let Some(l) = f.lag_s {
            out.push(Signal { name: "follower.lag".into(), subject: f.follower.clone(), interval: whole.clone(), value: l, unit: "s".into() });
        }
    }
    for m in &r.anticipation {
        let i = iv(m.from_s, m.to_s);
        let subject = format!("{}@{:.3}", m.part, m.from_s);
        out.push(Signal { name: "anticipation.depth".into(), subject: subject.clone(), interval: i.clone(), value: m.anticipation_depth, unit: "L".into() });
        out.push(Signal { name: "anticipation.lead".into(), subject: subject.clone(), interval: i.clone(), value: m.anticipation_lead, unit: "s".into() });
        out.push(Signal { name: "overshoot".into(), subject: subject.clone(), interval: i.clone(), value: m.overshoot, unit: "L".into() });
        out.push(Signal { name: "settle.time".into(), subject, interval: i, value: m.settle_time, unit: "s".into() });
    }
    out.push(Signal { name: "rhythm.contrast".into(), subject: "performance".into(), interval: whole.clone(), value: r.contrast, unit: "ratio".into() });
    if let Some(t) = &r.twinning {
        out.push(Signal { name: "twinning".into(), subject: "performance".into(), interval: whole, value: t.max, unit: "ratio".into() });
    }
    out
}

/// The times of a sheet or a variation set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Times {
    Uniform {
        count: u32,
    },
    Every {
        frames: u32,
        fps: f32,
    },
    AtKeys {
        #[serde(default)]
        roles: Vec<PoseRole>,
    },
    AtBeats {
        which: BeatEdge,
    },
    List {
        times: Vec<f32>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeatEdge {
    Start,
    End,
    Both,
}

/// Resolve a time selection over `[from, to]`, sorted and without duplicates.
pub fn resolve_times(decl: &Declarations, times: &Times, from: f32, to: f32) -> Result<Vec<f32>> {
    let mut out: Vec<f32> = match times {
        Times::Uniform { count } => match *count {
            0 => Vec::new(),
            1 => vec![from],
            n => (0..n).map(|i| from + (to - from) * i as f32 / (n - 1) as f32).collect(),
        },
        Times::Every { frames, fps } => {
            if *frames == 0 {
                return Err(OntogenError::new("observe.times", "`every` needs at least one frame").hint("give frames >= 1"));
            }
            let g = frame_grid(from, to, *fps)?;
            (g.first..=g.last).step_by(*frames as usize).map(|f| (f as f64 / *fps as f64) as f32).collect()
        }
        Times::AtKeys { roles } => decl.pose_keys.iter().filter(|k| roles.is_empty() || roles.contains(&k.role)).map(|k| k.t).collect(),
        Times::AtBeats { which } => decl
            .beats
            .iter()
            .flat_map(|b| match which {
                BeatEdge::Start => vec![b.from_s],
                BeatEdge::End => vec![b.to_s],
                BeatEdge::Both => vec![b.from_s, b.to_s],
            })
            .collect(),
        Times::List { times } => times.clone(),
    };
    out.retain(|t| *t >= from - 1e-6 && *t <= to + 1e-6);
    out.sort_by(f32::total_cmp);
    out.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    Ok(out)
}

// ------------------------------------------------------------------ variations

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariationSet {
    pub id: String,
    pub base: RevisionId,
    pub alternatives: Vec<Alternative>,
    pub times: Times,
    pub views: Vec<String>,
    #[serde(default)]
    pub focus: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alternative {
    pub label: String,
    pub change: Change,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Ops { ops: Vec<MotionOp> },
    Sweep { target: SweepTarget, values: Vec<f32> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SweepTarget {
    StyleKey { key: String },
    GaitParam { source: String, param: String },
    SourceParam { source: String, param: String },
    DynamicField { dynamic: String, field: String },
    PoseValue { source: String, pose: String, channel: String },
    BeatDuration { beat: String },
}

/// One candidate of a variation set: its label, branch name and ops.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub label: String,
    pub branch: String,
    pub ops: Vec<MotionOp>,
}

/// `var-<n>-<label>`: the label lower-cased, characters outside `[a-z0-9_.-]` replaced by `-`.
pub fn variation_branch(set_id: &str, label: &str) -> String {
    let n = set_id.strip_prefix("var-").unwrap_or(set_id);
    let clean: String = label.to_lowercase().chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c) { c } else { '-' }).collect();
    format!("var-{n}-{clean}")
}

fn sweep_op(perf: &Performance, target: &SweepTarget, v: f32) -> Result<(String, MotionOp)> {
    Ok(match target {
        SweepTarget::StyleKey { key } => (key.clone(), MotionOp::SetStyle { key: key.clone(), value: Some(v) }),
        SweepTarget::GaitParam { source, param } => (param.clone(), MotionOp::SetGaitParam { source: source.clone(), param: param.clone(), value: Some(v) }),
        SweepTarget::SourceParam { source, param } => {
            (param.clone(), MotionOp::SetSourceParam { source: source.clone(), param: param.clone(), value: ParamValue::Value { value: v } })
        }
        SweepTarget::DynamicField { dynamic, field } => {
            let mut d = perf
                .dynamics
                .iter()
                .find(|d| d.id == *dynamic)
                .cloned()
                .ok_or_else(|| OntogenError::new("observe.unknown_dynamic", format!("there is no dynamic `{dynamic}`")).subject(dynamic.as_str()))?;
            match field.as_str() {
                "frequency_hz" => d.frequency_hz = v,
                "damping" => d.damping = v,
                "gain" => d.gain = v,
                "falloff" => d.falloff = v,
                "drag" => d.drag = v,
                "gravity" => d.gravity = v,
                _ => {
                    return Err(OntogenError::new("observe.sweep_field", format!("`{field}` is not a numeric field of a dynamic"))
                        .subject(field.as_str())
                        .hint("use frequency_hz, damping, gain, falloff, drag or gravity"))
                }
            }
            (field.clone(), MotionOp::SetDynamic { dynamic: d })
        }
        SweepTarget::PoseValue { source, pose, channel } => (
            channel.clone(),
            MotionOp::SetPoseValues { source: source.clone(), pose: pose.clone(), values: BTreeMap::from([(channel.clone(), v)]), remove: Vec::new() },
        ),
        SweepTarget::BeatDuration { beat } => (
            beat.clone(),
            MotionOp::SetBeat {
                beat: beat.clone(),
                duration: Some(Duration::Fixed { seconds: v }),
                label: None,
                purpose: None,
                emotion: None,
                warp: None,
                clear: Vec::new(),
            },
        ),
    })
}

/// Expand a variation set into candidates: each sweep value becomes the one op that sets it,
/// labelled `key=value`. Between 2 and 12 candidates with unique labels.
pub fn expand_variations(perf: &Performance, set: &VariationSet) -> Result<Vec<Candidate>> {
    let mut out: Vec<Candidate> = Vec::new();
    for alt in &set.alternatives {
        match &alt.change {
            Change::Ops { ops } => out.push(Candidate { label: alt.label.clone(), branch: variation_branch(&set.id, &alt.label), ops: ops.clone() }),
            Change::Sweep { target, values } => {
                for v in values {
                    let (key, op) = sweep_op(perf, target, *v)?;
                    let label = format!("{key}={v}");
                    out.push(Candidate { branch: variation_branch(&set.id, &label), label, ops: vec![op] });
                }
            }
        }
    }
    if !(2..=12).contains(&out.len()) {
        return Err(OntogenError::new("observe.variations", format!("a variation set has 2 to 12 candidates, not {}", out.len()))
            .hint("give between 2 and 12 alternatives or sweep values"));
    }
    for (i, c) in out.iter().enumerate() {
        if out[..i].iter().any(|o| o.label == c.label) {
            return Err(OntogenError::new("observe.variations", format!("label `{}` is used twice", c.label)).subject(c.label.as_str()));
        }
    }
    Ok(out)
}
