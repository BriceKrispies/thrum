//! Critique reports (docs/design-ir.md, section 10).
//!
//! Deterministic validators produce [`Finding`]s with [`FindingSource::Deterministic`].
//! Subjective observations come from outside as [`Observation`] JSON and are kept in a separate
//! list; the two are never mixed into one score, and the system never fabricates observations.

use crate::id::{IssueId, PartId, Subject};
use crate::ir::{Band, CreatureDesign};
use crate::revise::RevisionOp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use thrum_gen_core::{ContentHash, Severity};

pub const OBSERVATION_SCHEMA: &str = "ontogen.observation/1";

/// Finding categories A to G.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Silhouette,
    Anatomy,
    Form,
    Detail,
    Surface,
    Deformation,
    ArtDirection,
}

impl Category {
    pub const ALL: [Category; 7] =
        [Category::Silhouette, Category::Anatomy, Category::Form, Category::Detail, Category::Surface, Category::Deformation, Category::ArtDirection];

    pub fn letter(self) -> char {
        match self {
            Category::Silhouette => 'A',
            Category::Anatomy => 'B',
            Category::Form => 'C',
            Category::Detail => 'D',
            Category::Surface => 'E',
            Category::Deformation => 'F',
            Category::ArtDirection => 'G',
        }
    }

    /// User-facing name.
    pub fn title(self) -> &'static str {
        match self {
            Category::Silhouette => "Silhouette",
            Category::Anatomy => "Anatomy",
            Category::Form => "Form",
            Category::Detail => "Detail",
            Category::Surface => "Surface",
            Category::Deformation => "Deformation",
            Category::ArtDirection => "ArtDirection",
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.letter(), self.title())
    }
}

/// One piece of evidence: a measured metric against what was expected, or a note.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub metric: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<Band>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Evidence {
    pub fn measured(metric: &str, value: f32, expected: Band) -> Evidence {
        Evidence { metric: metric.to_string(), value: Some(value), expected: Some(expected), note: String::new() }
    }
    pub fn note(note: impl Into<String>) -> Evidence {
        Evidence { metric: "note".to_string(), value: None, expected: None, note: note.into() }
    }
}

/// Parts a finding affects and roughly how much geometry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub parts: Vec<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertices: Option<u32>,
}

/// How to confirm a fix: validators to rerun and views to compare.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Verification {
    pub rerun: Vec<String>,
    pub views: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FindingSource {
    Deterministic { validator: String },
    Observation { observer: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    /// `hash(validator id, subject)`; for observations `hash("observation:<observer>:<category>", subject)`.
    pub id: IssueId,
    pub subject: Subject,
    pub category: Category,
    pub severity: Severity,
    /// `0..1`.
    pub confidence: f32,
    pub summary: String,
    pub evidence: Vec<Evidence>,
    pub views: Vec<String>,
    /// Constraint or rule ids.
    pub violated: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<Vec<RevisionOp>>,
    pub scope: Scope,
    pub auto_repair: bool,
    pub verification: Verification,
    pub source: FindingSource,
}

impl Finding {
    /// A deterministic finding with confidence 1 that asks to rerun its own validator.
    pub fn deterministic(validator: &str, subject: Subject, category: Category, severity: Severity) -> Finding {
        Finding {
            id: IssueId::of(validator, &subject),
            subject,
            category,
            severity,
            confidence: 1.0,
            summary: String::new(),
            evidence: Vec::new(),
            views: Vec::new(),
            violated: Vec::new(),
            recommendation: None,
            scope: Scope::default(),
            auto_repair: false,
            verification: Verification { rerun: vec![validator.to_string()], views: Vec::new(), note: String::new() },
            source: FindingSource::Deterministic { validator: validator.to_string() },
        }
    }
    pub fn summary(mut self, text: impl Into<String>) -> Finding {
        self.summary = text.into();
        self
    }
    pub fn evidence(mut self, e: Evidence) -> Finding {
        self.evidence.push(e);
        self
    }
    pub fn violating(mut self, rule: &str) -> Finding {
        self.violated.push(rule.to_string());
        self
    }
    pub fn scope_part(mut self, part: &PartId) -> Finding {
        self.scope.parts.push(part.clone());
        self
    }
    pub fn scope_parts(mut self, parts: impl IntoIterator<Item = PartId>) -> Finding {
        self.scope.parts.extend(parts);
        self
    }
    pub fn recommend(mut self, ops: Vec<RevisionOp>) -> Finding {
        self.recommendation = Some(ops);
        self
    }
}

/// An observation submitted from outside (`critique observe`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    /// Must equal [`OBSERVATION_SCHEMA`].
    pub schema: String,
    /// Who observed it (agent or reviewer id).
    pub observer: String,
    pub subject: Subject,
    pub category: Category,
    pub severity: Severity,
    pub confidence: f32,
    pub summary: String,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub views: Vec<String>,
    #[serde(default)]
    pub violated: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<Vec<RevisionOp>>,
    #[serde(default)]
    pub scope: Scope,
}

/// An observation that cannot be accepted, by its position in the submitted list.
#[derive(Clone, Debug, PartialEq)]
pub enum ObservationError {
    Parse { index: usize, message: String },
    Schema { index: usize, found: String },
    EmptyObserver { index: usize },
    EmptySummary { index: usize },
    UnknownSubject { index: usize, subject: Subject },
    UnknownScopePart { index: usize, part: PartId },
    Confidence { index: usize, confidence: f32 },
}

impl fmt::Display for ObservationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ObservationError::Parse { index, message } => write!(f, "observation #{index} is not a valid observation: {message}"),
            ObservationError::Schema { index, found } => {
                write!(f, "observation #{index} has schema `{found}`, expected `{OBSERVATION_SCHEMA}`")
            }
            ObservationError::EmptyObserver { index } => write!(f, "observation #{index} does not name its observer"),
            ObservationError::EmptySummary { index } => write!(f, "observation #{index} has no summary"),
            ObservationError::UnknownSubject { index, subject } => {
                write!(f, "observation #{index} is about {subject}, which is not in the design")
            }
            ObservationError::UnknownScopePart { index, part } => {
                write!(f, "observation #{index} scopes part `{part}`, which is not in the design")
            }
            ObservationError::Confidence { index, confidence } => {
                write!(f, "observation #{index} has confidence {confidence}, outside [0, 1]")
            }
        }
    }
}
impl std::error::Error for ObservationError {}

impl Observation {
    /// Parse one observation or an array of them.
    pub fn parse(value: serde_json::Value) -> Result<Vec<Observation>, Vec<ObservationError>> {
        let list = match value {
            serde_json::Value::Array(a) => a,
            other => vec![other],
        };
        let mut out = Vec::with_capacity(list.len());
        let mut errors = Vec::new();
        for (index, v) in list.into_iter().enumerate() {
            match serde_json::from_value::<Observation>(v) {
                Ok(o) => out.push(o),
                Err(e) => errors.push(ObservationError::Parse { index, message: e.to_string() }),
            }
        }
        if errors.is_empty() {
            Ok(out)
        } else {
            Err(errors)
        }
    }

    fn check(&self, index: usize, design: &CreatureDesign, out: &mut Vec<ObservationError>) {
        if self.schema != OBSERVATION_SCHEMA {
            out.push(ObservationError::Schema { index, found: self.schema.clone() });
        }
        if self.observer.trim().is_empty() {
            out.push(ObservationError::EmptyObserver { index });
        }
        if self.summary.trim().is_empty() {
            out.push(ObservationError::EmptySummary { index });
        }
        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            out.push(ObservationError::Confidence { index, confidence: self.confidence });
        }
        let exists = match &self.subject {
            Subject::Part(p) => design.plan.parts.contains_key(p),
            Subject::Relation(r) => design.relation(r).is_some(),
            Subject::Design => true,
        };
        if !exists {
            out.push(ObservationError::UnknownSubject { index, subject: self.subject.clone() });
        }
        for p in self.scope.parts.iter().filter(|p| !design.plan.parts.contains_key(*p)) {
            out.push(ObservationError::UnknownScopePart { index, part: p.clone() });
        }
    }

    /// The validator-equivalent id an observation is keyed by.
    pub fn validator_key(&self) -> String {
        format!("observation:{}:{}", self.observer, self.category.title())
    }

    fn into_finding(self) -> Finding {
        let id = IssueId::of(&self.validator_key(), &self.subject);
        Finding {
            id,
            subject: self.subject,
            category: self.category,
            severity: self.severity,
            confidence: self.confidence,
            summary: self.summary,
            evidence: self.evidence,
            views: self.views,
            violated: self.violated,
            recommendation: self.recommendation,
            scope: self.scope,
            auto_repair: false,
            verification: Verification::default(),
            source: FindingSource::Observation { observer: self.observer },
        }
    }
}

/// Deterministic findings and outside observations about one design, in separate lists.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CritiqueReport {
    /// Hash of the design the report is about.
    pub design: ContentHash,
    pub deterministic: Vec<Finding>,
    pub observations: Vec<Finding>,
}

impl CritiqueReport {
    /// A report over deterministic findings, sorted by issue id (one finding per id, the last wins).
    pub fn new(design: ContentHash, findings: Vec<Finding>) -> CritiqueReport {
        CritiqueReport { design, deterministic: dedupe(findings), observations: Vec::new() }
    }

    /// Validate observations against `design` and merge them into the observation list. Nothing
    /// is merged unless every observation is acceptable. A resubmitted observation (same
    /// observer, category and subject) replaces the earlier one.
    pub fn observe(&mut self, design: &CreatureDesign, observations: Vec<Observation>) -> Result<(), Vec<ObservationError>> {
        let mut errors = Vec::new();
        for (index, o) in observations.iter().enumerate() {
            o.check(index, design, &mut errors);
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let mut all = std::mem::take(&mut self.observations);
        all.extend(observations.into_iter().map(Observation::into_finding));
        self.observations = dedupe(all);
        Ok(())
    }

    pub fn counts_by_category(&self) -> BTreeMap<Category, (usize, usize)> {
        let mut out: BTreeMap<Category, (usize, usize)> = BTreeMap::new();
        for f in &self.deterministic {
            out.entry(f.category).or_default().0 += 1;
        }
        for f in &self.observations {
            out.entry(f.category).or_default().1 += 1;
        }
        out
    }
}

fn dedupe(findings: Vec<Finding>) -> Vec<Finding> {
    let mut by_id: BTreeMap<IssueId, Finding> = BTreeMap::new();
    for f in findings {
        by_id.insert(f.id.clone(), f);
    }
    by_id.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{design, part};
    use serde_json::json;

    fn observation(subject: serde_json::Value) -> serde_json::Value {
        json!({
            "schema": OBSERVATION_SCHEMA,
            "observer": "reviewer.a",
            "subject": subject,
            "category": "silhouette",
            "severity": "warning",
            "confidence": 0.7,
            "summary": "the ears merge with the skull in side view",
            "views": ["left"]
        })
    }

    #[test]
    fn categories_carry_letters_and_user_facing_names() {
        let letters: String = Category::ALL.iter().map(|c| c.letter()).collect();
        assert_eq!(letters, "ABCDEFG");
        assert_eq!(Category::ArtDirection.title(), "ArtDirection");
        assert_eq!(serde_json::to_value(Category::ArtDirection).unwrap(), json!("art_direction"));
    }

    #[test]
    fn observations_about_unknown_subjects_are_rejected() {
        let d = design();
        let mut report = CritiqueReport::new(d.hash().unwrap(), Vec::new());
        let obs = Observation::parse(observation(json!({"part": "head/horn.left"}))).unwrap();
        let errors = report.observe(&d, obs).unwrap_err();
        assert!(matches!(&errors[0], ObservationError::UnknownSubject { index: 0, .. }), "{errors:?}");
        assert!(errors[0].to_string().contains("head/horn.left"));
        assert!(report.observations.is_empty(), "nothing is merged from a rejected batch");

        let relation = json!({"relation": "attached_to:head/ear.left->head/horn.left"});
        assert!(report.observe(&d, Observation::parse(observation(relation)).unwrap()).is_err());
    }

    #[test]
    fn invalid_category_and_confidence_are_rejected() {
        let d = design();
        let mut bad_category = observation(json!({"part": "head"}));
        bad_category["category"] = json!("vibes");
        assert!(matches!(Observation::parse(bad_category).unwrap_err()[0], ObservationError::Parse { index: 0, .. }));

        let mut report = CritiqueReport::new(d.hash().unwrap(), Vec::new());
        let mut overconfident = observation(json!({"part": "head"}));
        overconfident["confidence"] = json!(1.5);
        let errors = report.observe(&d, Observation::parse(overconfident).unwrap()).unwrap_err();
        assert!(matches!(errors[0], ObservationError::Confidence { .. }));
    }

    #[test]
    fn observations_merge_into_their_own_list_with_stable_ids() {
        let d = design();
        let det = Finding::deterministic("profile.curvature.exponent", Subject::Part(part("head")), Category::ArtDirection, Severity::Warning);
        let mut report = CritiqueReport::new(d.hash().unwrap(), vec![det.clone()]);
        let obs = Observation::parse(json!([observation(json!({"part": "head/ear.left"})), observation(json!("design"))])).unwrap();
        report.observe(&d, obs.clone()).unwrap();
        assert_eq!(report.deterministic, vec![det]);
        assert_eq!(report.observations.len(), 2);
        assert!(report.observations.iter().all(|f| matches!(&f.source, FindingSource::Observation { observer } if observer == "reviewer.a")));
        // Resubmitting the same observation keeps one finding with the same id.
        let ids: Vec<IssueId> = report.observations.iter().map(|f| f.id.clone()).collect();
        report.observe(&d, obs).unwrap();
        assert_eq!(report.observations.iter().map(|f| f.id.clone()).collect::<Vec<_>>(), ids);
        assert_eq!(report.counts_by_category()[&Category::Silhouette], (0, 2));
    }
}
