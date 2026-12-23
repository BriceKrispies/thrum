//! Element ids by kind, and the nearest-id hints of unknown-element errors.

use crate::canonical::canonical_value;
use crate::ir::{Performance, Source};
use crate::ops::MotionOp;
use serde_json::Value;
use thrum_gen_core::OntogenError;

/// A kind of addressable element. Kinds that live inside a source or a beat take its id; with
/// `None` they list the elements of every source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElementKind {
    Beat,
    Layer,
    Source,
    Pose { source: Option<String> },
    Constraint,
    Dynamic,
    Exception,
    LimitPolicy,
    Arc,
    Target,
    ReadTarget,
    Quality,
    StyleKey,
    BeatStyleKey { beat: Option<String> },
    Step { source: Option<String> },
    Track { source: Option<String> },
    GaitParam { source: Option<String> },
    FootfallPin { source: Option<String> },
}

impl ElementKind {
    /// The words used for this kind in messages.
    pub fn label(&self) -> &'static str {
        match self {
            ElementKind::Beat => "beat",
            ElementKind::Layer => "layer",
            ElementKind::Source => "source",
            ElementKind::Pose { .. } => "pose key",
            ElementKind::Constraint => "constraint",
            ElementKind::Dynamic => "dynamic",
            ElementKind::Exception => "exception",
            ElementKind::LimitPolicy => "limit policy",
            ElementKind::Arc => "arc",
            ElementKind::Target => "target",
            ElementKind::ReadTarget => "read target",
            ElementKind::Quality => "quality",
            ElementKind::StyleKey => "style key",
            ElementKind::BeatStyleKey { .. } => "beat style key",
            ElementKind::Step { .. } => "step",
            ElementKind::Track { .. } => "track",
            ElementKind::GaitParam { .. } => "gait parameter",
            ElementKind::FootfallPin { .. } => "footfall pin",
        }
    }

    /// The kind named by `label`, scoped to `scope` (a source or beat id) where it applies.
    pub fn from_label(label: &str, scope: Option<String>) -> Option<ElementKind> {
        Some(match label {
            "beat" => ElementKind::Beat,
            "layer" => ElementKind::Layer,
            "source" => ElementKind::Source,
            "pose key" => ElementKind::Pose { source: scope },
            "constraint" => ElementKind::Constraint,
            "dynamic" => ElementKind::Dynamic,
            "exception" => ElementKind::Exception,
            "limit policy" => ElementKind::LimitPolicy,
            "arc" => ElementKind::Arc,
            "target" => ElementKind::Target,
            "read target" => ElementKind::ReadTarget,
            "quality" => ElementKind::Quality,
            "style key" => ElementKind::StyleKey,
            "beat style key" => ElementKind::BeatStyleKey { beat: scope },
            "step" => ElementKind::Step { source: scope },
            "track" => ElementKind::Track { source: scope },
            "gait parameter" => ElementKind::GaitParam { source: scope },
            "footfall pin" => ElementKind::FootfallPin { source: scope },
            _ => return None,
        })
    }
}

fn in_scope(scope: &Option<String>, id: &str) -> bool {
    scope.as_deref().is_none_or(|s| s == id)
}

/// The ids of every element of `kind` in the performance, in document order. Footfall pins are
/// written `<support>/<index>`.
pub fn element_ids(perf: &Performance, kind: ElementKind) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match &kind {
        ElementKind::Beat => out.extend(perf.timing.beats.iter().map(|b| b.id.clone())),
        ElementKind::Layer => out.extend(perf.layers.iter().map(|l| l.id.clone())),
        ElementKind::Source => out.extend(perf.sources().map(|s| s.id().to_string())),
        ElementKind::Constraint => out.extend(perf.constraints.iter().map(|c| c.id.clone())),
        ElementKind::Dynamic => out.extend(perf.dynamics.iter().map(|d| d.id.clone())),
        ElementKind::Exception => out.extend(perf.policies.exceptions.iter().map(|e| e.id.clone())),
        ElementKind::LimitPolicy => out.extend(perf.policies.limits.iter().map(|p| p.id.clone())),
        ElementKind::Arc => out.extend(perf.intent.arcs.iter().map(|a| a.id.clone())),
        ElementKind::Target => out.extend(perf.scene.targets.iter().map(|t| t.id.clone())),
        ElementKind::ReadTarget => out.extend(perf.intent.must_read.iter().map(|r| r.id.clone())),
        ElementKind::Quality => out.extend(perf.intent.qualities.keys().cloned()),
        ElementKind::StyleKey => out.extend(perf.style.values.keys().cloned()),
        ElementKind::BeatStyleKey { beat } => {
            for b in perf.timing.beats.iter().filter(|b| in_scope(beat, &b.id)) {
                out.extend(b.style.keys().cloned());
            }
        }
        ElementKind::Pose { source }
        | ElementKind::Step { source }
        | ElementKind::Track { source }
        | ElementKind::GaitParam { source }
        | ElementKind::FootfallPin { source } => {
            for s in perf.sources().filter(|s| in_scope(source, s.id())) {
                match (&kind, s) {
                    (ElementKind::Pose { .. }, Source::Poses(p)) => out.extend(p.keys.iter().map(|k| k.id.clone())),
                    (ElementKind::Step { .. }, Source::Steps(st)) => out.extend(st.steps.iter().map(|x| x.id.clone())),
                    (ElementKind::Track { .. }, Source::Keys(k)) => out.extend(k.tracks.keys().cloned()),
                    (ElementKind::GaitParam { .. }, Source::Locomotion(l)) => out.extend(l.gait.keys().cloned()),
                    (ElementKind::FootfallPin { .. }, Source::Locomotion(l)) => out.extend(l.pins.iter().map(|p| format!("{}/{}", p.support, p.index))),
                    _ => {}
                }
            }
        }
    }
    out
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// Up to `n` of `ids`, nearest to `wanted` by edit distance, ties in id order.
pub fn nearest_ids(ids: &[String], wanted: &str, n: usize) -> Vec<String> {
    let mut ranked: Vec<(usize, &String)> = ids.iter().map(|id| (edit_distance(id, wanted), id)).collect();
    ranked.sort();
    ranked.dedup_by(|a, b| a.1 == b.1);
    ranked.into_iter().take(n).map(|(_, id)| id.clone()).collect()
}

/// Marks the hint of an unknown-element error until [`enrich`] replaces it.
const MARK: char = '\u{1}';

/// An op naming an element of `label` kind that does not exist; the hint is filled in by
/// [`enrich`] with the nearest ids of the same kind.
pub(crate) fn unknown(label: &str, id: &str) -> OntogenError {
    OntogenError::new("motion.op", format!("no {label} `{id}`")).subject(id).hint(format!("{MARK}{label}"))
}

fn scope_of(op: Option<&MotionOp>, kind_label: &str) -> Option<String> {
    let field = if kind_label == "beat style key" { "beat" } else { "source" };
    match op.and_then(|op| canonical_value(op).ok()) {
        Some(Value::Object(m)) => m.get(field).and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// Replace the marked hint of an unknown-element error with the nearest ids of the same kind.
pub(crate) fn enrich(perf: &Performance, op: Option<&MotionOp>, mut e: OntogenError) -> OntogenError {
    let Some(label) = e.hint.as_deref().and_then(|h| h.strip_prefix(MARK)).map(str::to_string) else {
        return e;
    };
    let Some(kind) = ElementKind::from_label(&label, scope_of(op, &label)) else {
        e.hint = None;
        return e;
    };
    let wanted = e.subjects.first().cloned().unwrap_or_default();
    let near = nearest_ids(&element_ids(perf, kind), &wanted, 5);
    e.hint = Some(if near.is_empty() { format!("there is no {label} to name here") } else { format!("nearest {label} ids: {}", near.join(", ")) });
    e
}
