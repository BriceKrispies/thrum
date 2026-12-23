//! Artistic critique records (docs/motion-authoring.md section 4): observations and rechecks in
//! an append-only critique file, their validation, and statuses derived per branch from the
//! revision chain.

use crate::finding::Interval;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use thrum_gen_core::revlog::effective_chain;
use thrum_gen_core::{canonical_bytes, Author, OntogenError, Result, RevisionId};
use thrum_gen_motion::{apply_primitive, expand, resolve, MotionOp, Performance, PerformanceDocument, Timeline, LOG_PREFIX};
use thrum_gen_rig::Articulation;

pub const CRITIQUE_SCHEMA: &str = "ontogen.motion-critique/1";

/// The signals the observatory produces, by name, that an observation may cite.
pub const SIGNAL_NAMES: &[&str] = &[
    "onset.order",
    "onset.lag",
    "follower.lag",
    "follower.settle",
    "anticipation.depth",
    "anticipation.lead",
    "overshoot",
    "settle.time",
    "hold.length",
    "move.count",
    "peak.speed",
    "spacing.evenness",
    "twinning",
    "silhouette.lobes",
    "limb.overlap",
    "range_of_motion",
    "rhythm.contrast",
    "gaze.lead",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    PoseAppeal,
    Silhouette,
    Personality,
    Timing,
    Spacing,
    Clarity,
    Weight,
    Rhythm,
    Anticipation,
    FollowThrough,
    EmotionalProgression,
    SecondaryMotion,
    Coherence,
    Overall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Works,
    Weak,
    Fails,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecheckOutcome {
    Resolved,
    Persists,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObservationEvidence {
    Image { image: String },
    Signal { name: String, subject: String, value: f32 },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    #[serde(default)]
    pub beats: Vec<String>,
    #[serde(default)]
    pub interval: Option<Interval>,
    #[serde(default)]
    pub subjects: Vec<String>,
    #[serde(default)]
    pub read_target: Option<String>,
    #[serde(default)]
    pub quality: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionObservation {
    /// `obs-<n>`, assigned by the store.
    #[serde(default)]
    pub id: String,
    pub author: Author,
    pub about: About,
    pub aspect: Aspect,
    pub verdict: Verdict,
    pub statement: String,
    pub evidence: Vec<ObservationEvidence>,
    #[serde(default)]
    pub suggests: Vec<MotionOp>,
    pub revision: RevisionId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recheck {
    pub observation: String,
    pub revision: RevisionId,
    pub outcome: RecheckOutcome,
    pub author: Author,
    pub statement: String,
    pub evidence: Vec<ObservationEvidence>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CritiqueFile {
    pub schema: String,
    pub performance: String,
    pub observations: Vec<MotionObservation>,
    pub rechecks: Vec<Recheck>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationStatus {
    Open,
    Addressed,
    Resolved,
    Persists,
}

/// What an observation is checked against: the document, the articulation (for subjects) and
/// the image ids of the performance's evidence manifests.
#[derive(Clone, Copy)]
pub struct CritiqueContext<'a> {
    pub document: &'a PerformanceDocument,
    pub articulation: Option<&'a Articulation>,
    pub images: &'a BTreeSet<String>,
}

fn reject(code: &str, field: &str, id: &str, message: String) -> OntogenError {
    OntogenError::new(code, message).subject(field).subject(id).hint("fix the named field and submit the observation again")
}

/// True when `rev` is the root or a revision of the log.
fn in_log(doc: &PerformanceDocument, rev: &RevisionId) -> bool {
    rev.is_root() || doc.log.revisions.iter().any(|r| r.id == *rev)
}

/// The performance at a revision of the document.
pub fn performance_at(doc: &PerformanceDocument, rev: &RevisionId) -> Result<Performance> {
    if !in_log(doc, rev) {
        return Err(OntogenError::new("critique.unknown_revision", format!("`{rev}` is not a revision of the log")).subject(rev.as_str()));
    }
    let mut scratch = doc.clone();
    let mut name = "observe/at".to_string();
    while scratch.log.heads.contains_key(&name) {
        name.push('-');
    }
    thrum_gen_motion::branch(&mut scratch, &name, rev)?;
    resolve(&scratch, &name)
}

/// Revision ids from `rev` back to the root, following parents and rollback targets.
pub fn ancestry(doc: &PerformanceDocument, rev: &RevisionId) -> Vec<RevisionId> {
    let mut out = Vec::new();
    let mut at = Some(rev.clone());
    let mut guard = 0;
    while let Some(id) = at {
        guard += 1;
        if guard > doc.log.revisions.len() + 2 || id.is_root() {
            break;
        }
        let Some(r) = doc.log.revisions.iter().find(|r| r.id == id) else { break };
        out.push(id.clone());
        at = match r.rollback_target() {
            Some(t) => Some(t.clone()),
            None => r.parent.clone(),
        };
    }
    out
}

fn check_evidence(field_id: &str, evidence: &[ObservationEvidence], images: &BTreeSet<String>) -> Result<()> {
    if evidence.is_empty() {
        return Err(reject("critique.evidence", "evidence", field_id, "an observation needs at least one piece of evidence".into()));
    }
    for e in evidence {
        match e {
            ObservationEvidence::Image { image } => {
                if !images.contains(image) {
                    return Err(reject("critique.unknown_image", "evidence", image, format!("no evidence manifest of the performance lists image `{image}`")));
                }
            }
            ObservationEvidence::Signal { name, value, .. } => {
                if !SIGNAL_NAMES.contains(&name.as_str()) {
                    return Err(reject("critique.unknown_signal", "evidence", name, format!("the observatory produces no signal `{name}`")));
                }
                if !value.is_finite() {
                    return Err(reject("critique.unknown_signal", "evidence", name, "a signal value must be finite".into()));
                }
            }
        }
    }
    Ok(())
}

/// Validate an observation against the performance at its revision (section 4.3).
pub fn validate_observation(ctx: &CritiqueContext, obs: &MotionObservation) -> Result<()> {
    let id = if obs.id.is_empty() { "new" } else { obs.id.as_str() };
    if obs.statement.trim().is_empty() {
        return Err(reject("critique.statement", "statement", id, "an observation needs a statement".into()));
    }
    check_evidence(id, &obs.evidence, ctx.images)?;
    if !in_log(ctx.document, &obs.revision) {
        return Err(reject("critique.unknown_revision", "revision", obs.revision.as_str(), format!("`{}` is not a revision of the log", obs.revision)));
    }
    let perf = performance_at(ctx.document, &obs.revision)?;
    for b in &obs.about.beats {
        if perf.beat_index(b).is_none() {
            return Err(reject("critique.unknown_beat", "about.beats", b, format!("the performance has no beat `{b}`")));
        }
    }
    if let Some(r) = &obs.about.read_target {
        if !perf.intent.must_read.iter().any(|m| m.id == *r) {
            return Err(reject("critique.unknown_read_target", "about.read_target", r, format!("the intent has no read target `{r}`")));
        }
    }
    if let Some(q) = &obs.about.quality {
        if !perf.intent.qualities.contains_key(q) {
            return Err(reject("critique.unknown_quality", "about.quality", q, format!("the intent has no quality `{q}`")));
        }
    }
    if let Some(art) = ctx.articulation {
        for s in &obs.about.subjects {
            if art.control(s).is_none() && art.channel(s).is_none() && !art.landmarks.contains_key(s) {
                return Err(reject("critique.unknown_subject", "about.subjects", s, format!("the body has no control or landmark `{s}`")));
            }
        }
    }
    if let Some(iv) = &obs.about.interval {
        for b in &iv.beats {
            if perf.beat_index(b).is_none() {
                return Err(reject("critique.unknown_beat", "about.interval", b, format!("the performance has no beat `{b}`")));
            }
        }
        if let Ok(tl) = Timeline::fixed(&perf.timing, &perf.style) {
            if !(iv.from_s >= -1e-5 && iv.to_s <= tl.total + 1e-5 && iv.from_s <= iv.to_s) {
                return Err(reject(
                    "critique.interval",
                    "about.interval",
                    id,
                    format!("{}..{} s lies outside the performance (0..={} s)", iv.from_s, iv.to_s, tl.total),
                ));
            }
            for b in &iv.beats {
                if let Some(rb) = tl.beat(b) {
                    if iv.to_s < rb.start - 1e-5 || iv.from_s > rb.start + rb.duration + 1e-5 {
                        return Err(reject("critique.interval", "about.interval", b, format!("the interval lies beyond beat `{b}`")));
                    }
                }
            }
        }
    }
    for op in &obs.suggests {
        let mut p = perf.clone();
        let ok = match expand(&p, op, None) {
            Ok(prims) => prims.iter().all(|o| apply_primitive(&mut p, o).is_ok()),
            Err(e) => e.code == "motion.needs_evaluator",
        };
        if !ok {
            return Err(reject("critique.suggest", "suggests", &op.name(), format!("suggested op `{}` does not apply to the performance", op.name())));
        }
    }
    Ok(())
}

impl CritiqueFile {
    pub fn new(performance: &str) -> CritiqueFile {
        CritiqueFile { schema: CRITIQUE_SCHEMA.into(), performance: performance.to_string(), observations: Vec::new(), rechecks: Vec::new() }
    }

    pub fn observation(&self, id: &str) -> Option<&MotionObservation> {
        self.observations.iter().find(|o| o.id == id)
    }

    /// Validate and append an observation; the store assigns `obs-<n>` and returns it.
    pub fn observe(&mut self, ctx: &CritiqueContext, mut obs: MotionObservation) -> Result<String> {
        obs.id = String::new();
        validate_observation(ctx, &obs)?;
        let id = format!("obs-{}", self.observations.len() + 1);
        obs.id = id.clone();
        self.observations.push(obs);
        Ok(id)
    }

    /// Validate and append a recheck: the observation exists, and the revision is the
    /// addressing revision or a descendant of it on one chain.
    pub fn recheck(&mut self, ctx: &CritiqueContext, r: Recheck) -> Result<()> {
        if self.observation(&r.observation).is_none() {
            return Err(reject("critique.unknown_observation", "observation", &r.observation, format!("there is no observation `{}`", r.observation)));
        }
        if r.statement.trim().is_empty() {
            return Err(reject("critique.statement", "statement", &r.observation, "a recheck needs a statement".into()));
        }
        check_evidence(&r.observation, &r.evidence, ctx.images)?;
        if !in_log(ctx.document, &r.revision) {
            return Err(reject("critique.unknown_revision", "revision", r.revision.as_str(), format!("`{}` is not a revision of the log", r.revision)));
        }
        let chain = ancestry(ctx.document, &r.revision);
        let addressed = ctx.document.log.revisions.iter().any(|rev| rev.addresses.contains(&r.observation) && chain.contains(&rev.id));
        if !addressed {
            return Err(reject(
                "critique.recheck_revision",
                "revision",
                r.revision.as_str(),
                format!("`{}` neither addresses `{}` nor descends from a revision that does", r.revision, r.observation),
            ));
        }
        self.rechecks.push(r);
        Ok(())
    }

    /// The status of an observation on a branch (section 4.2).
    pub fn status(&self, doc: &PerformanceDocument, branch: &str, observation: &str) -> Result<ObservationStatus> {
        let obs = self
            .observation(observation)
            .ok_or_else(|| reject("critique.unknown_observation", "observation", observation, format!("there is no observation `{observation}`")))?;
        if obs.verdict == Verdict::Works {
            return Ok(ObservationStatus::Resolved);
        }
        let chain = effective_chain(&doc.log, branch, LOG_PREFIX)?;
        let ids: Vec<&RevisionId> = chain.iter().map(|&i| &doc.log.revisions[i].id).collect();
        let pos = |id: &RevisionId| ids.iter().position(|x| *x == id);
        let last_address = chain.iter().enumerate().filter(|(_, &i)| doc.log.revisions[i].addresses.iter().any(|a| a == observation)).map(|(p, _)| p).max();
        let last_recheck = self
            .rechecks
            .iter()
            .enumerate()
            .filter(|(_, r)| r.observation == observation)
            .filter_map(|(k, r)| pos(&r.revision).map(|p| (p, k, r.outcome)))
            .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        Ok(match (last_recheck, last_address) {
            (Some((p, _, outcome)), addr) if addr.is_none_or(|a| p >= a) => match outcome {
                RecheckOutcome::Resolved => ObservationStatus::Resolved,
                RecheckOutcome::Persists => ObservationStatus::Persists,
            },
            (_, Some(_)) => ObservationStatus::Addressed,
            _ => ObservationStatus::Open,
        })
    }

    /// The status of every observation on a branch.
    pub fn statuses(&self, doc: &PerformanceDocument, branch: &str) -> Result<BTreeMap<String, ObservationStatus>> {
        self.observations.iter().map(|o| Ok((o.id.clone(), self.status(doc, branch, &o.id)?))).collect()
    }

    /// Observations open or persisting on a branch.
    pub fn open_on(&self, doc: &PerformanceDocument, branch: &str) -> Result<Vec<String>> {
        Ok(self
            .statuses(doc, branch)?
            .into_iter()
            .filter(|(_, s)| matches!(s, ObservationStatus::Open | ObservationStatus::Persists))
            .map(|(k, _)| k)
            .collect())
    }
}

/// Parse a critique file and check its schema.
pub fn parse_critique(text: &str) -> Result<CritiqueFile> {
    let f: CritiqueFile = serde_json::from_str(text)?;
    if f.schema != CRITIQUE_SCHEMA {
        return Err(OntogenError::new("critique.schema", format!("schema `{}` is not `{CRITIQUE_SCHEMA}`", f.schema)).subject(f.schema.as_str()));
    }
    Ok(f)
}

/// Read a critique file.
pub fn load_critique(path: &Path) -> Result<CritiqueFile> {
    let text = std::fs::read_to_string(path).map_err(|e| OntogenError::from(e).subject(path.display().to_string()))?;
    parse_critique(&text)
}

/// Write a critique file as canonical JSON to a temporary file beside it, then rename it over
/// `path`, so a reader never sees a partial file.
pub fn write_critique(path: &Path, file: &CritiqueFile) -> Result<()> {
    let bytes = canonical_bytes(file)?;
    let name = path.file_name().ok_or_else(|| OntogenError::new("io.failure", format!("`{}` names no file", path.display())))?.to_string_lossy().into_owned();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, &bytes).map_err(|e| OntogenError::from(e).subject(tmp.display().to_string()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(OntogenError::from(e).subject(path.display().to_string()));
    }
    Ok(())
}
