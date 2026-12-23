//! Findings (docs/motion-authoring.md sections 3.2 to 3.4): the record, its content-derived id
//! and the one exception coverage rule.

use crate::context::{subject_matches, Declarations, ExceptionInfo};
use crate::util::{inside, overlap, short_hash};
use serde::{Deserialize, Serialize};
use thrum_gen_core::Severity;
use thrum_gen_motion::{EmotionKey, ExceptionKind, MotionOp};
use thrum_gen_rig::Articulation;

/// `fnd-` followed by 16 hex digits.
pub type FindingId = String;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionFinding {
    pub id: FindingId,
    pub validator: String,
    pub severity: Severity,
    pub summary: String,
    pub subject: Vec<String>,
    pub interval: Interval,
    pub evidence: Vec<Evidence>,
    pub responsible: Vec<String>,
    pub attribution: Attribution,
    pub covered_by: Option<String>,
    pub context: Vec<BeatContext>,
    pub suggest: Vec<MotionOp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Attribution {
    Recorded,
    Ablation,
    Ambiguous,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interval {
    pub from_s: f32,
    pub to_s: f32,
    pub beats: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub metric: String,
    pub value: f32,
    pub expected: Band,
    pub at_s: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Band {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
}

impl Band {
    pub fn max(v: f32) -> Band {
        Band { min: None, max: Some(v) }
    }
    pub fn min(v: f32) -> Band {
        Band { min: Some(v), max: None }
    }
    pub fn none() -> Band {
        Band::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeatContext {
    pub beat: String,
    pub purpose: String,
    pub emotion: Option<EmotionKey>,
}

/// `fnd-` + the first 16 hex digits of the hash of the validator, the sorted subjects and the
/// sorted beats. Times are not hashed.
pub fn finding_id(validator: &str, subjects: &[String], beats: &[String]) -> FindingId {
    let mut s: Vec<&String> = subjects.iter().collect();
    s.sort();
    s.dedup();
    let mut b: Vec<&String> = beats.iter().collect();
    b.sort();
    b.dedup();
    format!("fnd-{}", short_hash(&serde_json::json!({ "validator": validator, "subject": s, "beats": b }), 16))
}

/// The exception kinds that cover each validator (section 3.4).
pub fn exception_covers(kind: ExceptionKind, validator: &str) -> bool {
    match kind {
        ExceptionKind::Slide => matches!(validator, "contact.slide" | "contact.lost" | "solve.limit_vs_plant"),
        ExceptionKind::Penetrate => matches!(validator, "contact.penetration" | "contact.self_penetration"),
        ExceptionKind::HangTime => matches!(validator, "contact.float" | "flight.ballistic" | "balance.unsupported" | "root.disagrees"),
        ExceptionKind::Imbalance => validator == "balance.unsupported",
        ExceptionKind::BreakLimit => matches!(validator, "limit.exceeded" | "reach.unreachable"),
        ExceptionKind::Snap => matches!(validator, "continuity.velocity" | "continuity.acceleration" | "continuity.snap"),
        ExceptionKind::OverCompress => matches!(validator, "deform.area_compress" | "deform.volume_loss"),
        ExceptionKind::Stretch => matches!(validator, "deform.area_stretch" | "deform.volume_gain"),
    }
}

/// The outcome of the coverage rule for one interval.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Coverage {
    /// The first exception (in declaration order) whose span holds the whole interval.
    pub covered_by: Option<String>,
    /// When not covered: the exception overlapping the most, with the covered fraction.
    pub overlap: Option<(String, f32)>,
}

/// Apply the coverage rule: an exception of a kind that covers `validator`, whose subjects match,
/// covers the interval when its span holds all of it; partial overlap is reported.
pub fn coverage(art: &Articulation, exceptions: &[ExceptionInfo], validator: &str, subjects: &[String], from: f32, to: f32) -> Coverage {
    let mut out = Coverage::default();
    let len = (to - from).max(1e-6);
    for e in exceptions {
        if !exception_covers(e.kind, validator) || !subject_matches(art, subjects, &e.subjects) {
            continue;
        }
        if inside(from, to, e.from_s, e.to_s) {
            out.covered_by = Some(e.id.clone());
            out.overlap = None;
            return out;
        }
        let f = (overlap(from, to, e.from_s, e.to_s) / len).min(1.0);
        if f > 0.0 && out.overlap.as_ref().is_none_or(|(_, g)| f > *g) {
            out.overlap = Some((e.id.clone(), f));
        }
    }
    out
}

/// The beats with their purposes and emotions, for the ids given.
pub fn beat_context(decl: &Declarations, beats: &[String]) -> Vec<BeatContext> {
    beats.iter().filter_map(|id| decl.beat(id)).map(|b| BeatContext { beat: b.id.clone(), purpose: b.purpose.clone(), emotion: b.emotion.clone() }).collect()
}

/// Severity order for sorting reports: errors first.
pub(crate) fn severity_rank(s: Severity) -> u8 {
    match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
    }
}

/// Sort findings by severity, then `from_s`, then validator, then id.
pub fn sort_findings(findings: &mut [MotionFinding]) {
    findings.sort_by(|a, b| {
        severity_rank(a.severity)
            .cmp(&severity_rank(b.severity))
            .then(a.interval.from_s.total_cmp(&b.interval.from_s))
            .then(a.validator.cmp(&b.validator))
            .then(a.id.cmp(&b.id))
    });
}
