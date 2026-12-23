//! Motion documents and their revisions (docs/motion-ir.md sections 1 and 10).
//!
//! A [`PerformanceDocument`] holds a base performance and a revision log. [`resolve`] applies
//! the stored primitive ops of a branch's effective chain to the base; it never evaluates,
//! never reads a file and never runs a verb. [`apply`] expands a draft against the resolved
//! head, validates the result and appends a revision only when it is valid.

use crate::canonical::{canonical_bytes, content_hash, from_json};
use crate::ir::Performance;
use crate::ops::{apply_primitive, expand_with_diagnostics, Evaluator, MotionOp};
use crate::validate::validate;
use serde::{Deserialize, Serialize};
use std::path::Path;
use thrum_gen_core::revlog::{self, NewRevision, Revision, RevisionLog};
use thrum_gen_core::{has_errors, Author, AuthorKind, ContentHash, Diagnostic, OntogenError, Result, RevisionId, Severity};

pub const MOTION_SCHEMA: &str = "ontogen.motion/1";
/// The prefix of the revision-log integrity codes of motion documents.
pub const LOG_PREFIX: &str = "motion.";

pub type MotionLog = RevisionLog<MotionOp>;
pub type MotionRevision = Revision<MotionOp>;

/// A base performance and its revision log (`ontogen.motion/1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerformanceDocument {
    pub schema: String,
    /// `EVAL_VERSION` of the gesture and cycle libraries the document was last written with.
    pub eval_version: u32,
    /// The performance as first created.
    pub base: Performance,
    pub log: MotionLog,
}

impl PerformanceDocument {
    /// An unrevised document.
    pub fn new(base: Performance, eval_version: u32) -> PerformanceDocument {
        PerformanceDocument { schema: MOTION_SCHEMA.to_string(), eval_version, base, log: MotionLog::default() }
    }
}

/// A revision as an author proposes it; the author is supplied by the calling command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionDraft {
    pub reason: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    pub ops: Vec<MotionOp>,
}

/// The outcome of a draft that passed validation.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    /// The resolved performance after the draft.
    pub performance: Performance,
    /// The primitive ops the draft expanded to.
    pub expanded: Vec<MotionOp>,
    /// Warnings and notes from validation.
    pub diagnostics: Vec<Diagnostic>,
}

/// A recorded revision and the resolved performance it produced.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub revision: RevisionId,
    pub performance: Performance,
    pub diagnostics: Vec<Diagnostic>,
}

/// The performance at the head of `branch`.
pub fn resolve(doc: &PerformanceDocument, branch: &str) -> Result<Performance> {
    let chain = revlog::effective_chain(&doc.log, branch, LOG_PREFIX)?;
    let mut perf = doc.base.clone();
    for i in chain {
        let rev = &doc.log.revisions[i];
        for op in &rev.expanded {
            apply_primitive(&mut perf, op)
                .map_err(|e| OntogenError { message: format!("revision `{}`: {}", rev.id, e.message), ..e }.subject(rev.id.as_str()))?;
        }
    }
    Ok(perf)
}

/// The performance at the head of the active branch.
pub fn resolve_active(doc: &PerformanceDocument) -> Result<Performance> {
    resolve(doc, &doc.log.active)
}

/// An error listing every diagnostic, coded by the first error among them.
pub fn rejection(message: &str, diagnostics: Vec<Diagnostic>) -> OntogenError {
    let code = diagnostics.iter().find(|d| d.severity == Severity::Error).map_or("motion.schema", |d| d.code.as_str()).to_string();
    let subjects: Vec<String> = diagnostics.iter().filter(|d| d.severity == Severity::Error).flat_map(|d| d.subjects.clone()).collect();
    OntogenError::new(&code, message).subjects(subjects).with_diagnostics(diagnostics)
}

fn current_head(doc: &PerformanceDocument, branch: &str) -> Result<RevisionId> {
    match doc.log.heads.get(branch) {
        Some(h) => Ok(h.clone()),
        None if doc.log.heads.is_empty() && branch == doc.log.active => Ok(RevisionId::root()),
        None => Err(OntogenError::new("motion.revision_head", format!("no branch `{branch}`")).subject(branch)),
    }
}

/// Expand, apply and validate `draft` against the head of `branch` without recording it.
/// With `expected_head` set, the branch's head (the root when unrevised) must equal it
/// (`motion.revision_conflict`).
pub fn preview(
    doc: &PerformanceDocument,
    branch: &str,
    expected_head: Option<&RevisionId>,
    draft: &RevisionDraft,
    evaluator: Option<&dyn Evaluator>,
) -> Result<Preview> {
    let head = current_head(doc, branch)?;
    if let Some(expected) = expected_head {
        if *expected != head {
            return Err(OntogenError::new("motion.revision_conflict", format!("branch `{branch}` is at `{head}`, not `{expected}`"))
                .subject(branch)
                .subject(head.as_str())
                .hint("resolve the branch again and re-form the revision against its current head"));
        }
    }
    if draft.reason.trim().is_empty() {
        return Err(OntogenError::new("motion.revision_reason", "a revision needs a reason").hint("say why the change is made"));
    }
    let mut warnings = Vec::new();
    let (performance, expanded) = if draft.ops.iter().any(|op| matches!(op, MotionOp::Rollback { .. })) {
        // The log checks the rollback rules; resolve a scratch log with the rollback appended.
        let mut scratch = doc.clone();
        let new = NewRevision {
            author: Author::new(AuthorKind::Tool, "preview"),
            reason: draft.reason.clone(),
            addresses: draft.addresses.clone(),
            ops: draft.ops.clone(),
            expanded: draft.ops.clone(),
        };
        revlog::append(&mut scratch.log, branch, None, new, LOG_PREFIX)?;
        (resolve(&scratch, branch)?, draft.ops.clone())
    } else {
        let mut perf = resolve(doc, branch)?;
        let mut expanded = Vec::new();
        for op in &draft.ops {
            let (prims, raised) = expand_with_diagnostics(&perf, op, evaluator)?;
            warnings.extend(raised);
            for prim in prims {
                apply_primitive(&mut perf, &prim)?;
                expanded.push(prim);
            }
        }
        (perf, expanded)
    };
    let mut diagnostics = validate(&performance);
    if has_errors(&diagnostics) {
        return Err(rejection("the revision would leave the performance invalid", diagnostics));
    }
    diagnostics.extend(warnings);
    Ok(Preview { performance, expanded, diagnostics })
}

/// Apply `draft` to `branch`: expand it against the resolved head, validate the result and
/// append the revision. On any failure the document is unchanged.
pub fn apply(
    doc: &mut PerformanceDocument,
    branch: &str,
    expected_head: Option<&RevisionId>,
    author: &Author,
    draft: &RevisionDraft,
    evaluator: Option<&dyn Evaluator>,
) -> Result<Applied> {
    let p = preview(doc, branch, expected_head, draft, evaluator)?;
    let new =
        NewRevision { author: author.clone(), reason: draft.reason.clone(), addresses: draft.addresses.clone(), ops: draft.ops.clone(), expanded: p.expanded };
    let revision = revlog::append(&mut doc.log, branch, expected_head, new, LOG_PREFIX)?;
    Ok(Applied { revision, performance: p.performance, diagnostics: p.diagnostics })
}

/// Roll `branch` back to `to` (a revision on the branch, or the root).
pub fn rollback(
    doc: &mut PerformanceDocument,
    branch: &str,
    expected_head: Option<&RevisionId>,
    author: &Author,
    reason: &str,
    to: &RevisionId,
) -> Result<Applied> {
    let draft = RevisionDraft { reason: reason.to_string(), addresses: Vec::new(), ops: vec![MotionOp::Rollback { to: to.clone() }] };
    apply(doc, branch, expected_head, author, &draft, None)
}

/// Add branch `name` at revision `from` (or the root).
pub fn branch(doc: &mut PerformanceDocument, name: &str, from: &RevisionId) -> Result<()> {
    revlog::branch(&mut doc.log, name, from, LOG_PREFIX)
}

/// Make `name` the active branch.
pub fn adopt(doc: &mut PerformanceDocument, name: &str) -> Result<()> {
    revlog::adopt(&mut doc.log, name, LOG_PREFIX)
}

/// The document hash: the content hash of the whole document, log included.
pub fn document_hash(doc: &PerformanceDocument) -> Result<ContentHash> {
    content_hash(doc)
}

/// Check the schema string, the log's integrity and the base performance.
pub fn validate_document(doc: &PerformanceDocument) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if doc.schema != MOTION_SCHEMA {
        out.push(Diagnostic::error("motion.schema", format!("schema `{}` is not `{MOTION_SCHEMA}`", doc.schema)).subject(doc.schema.as_str()));
    }
    if let Err(e) = revlog::check_log(&doc.log, LOG_PREFIX) {
        let mut d = Diagnostic::error(&e.code, e.message);
        d.subjects = e.subjects;
        out.push(d);
    }
    out.extend(validate(&doc.base));
    out
}

/// The warning `motion.eval_version` when the document was written with other libraries.
pub fn check_eval_version(doc: &PerformanceDocument, current: u32) -> Option<Diagnostic> {
    (doc.eval_version != current).then(|| {
        Diagnostic::warning("motion.eval_version", format!("the document was written with eval version {}, the libraries are at {current}", doc.eval_version))
            .hint("`motion.migrate` re-expands the revisions with the current libraries")
    })
}

/// Parse a motion document: shape (`motion.schema`), schema string and log integrity.
pub fn parse_document(text: &str) -> Result<PerformanceDocument> {
    let doc: PerformanceDocument = from_json(text)?;
    if doc.schema != MOTION_SCHEMA {
        return Err(OntogenError::new("motion.schema", format!("schema `{}` is not `{MOTION_SCHEMA}`", doc.schema)).subject(doc.schema.as_str()));
    }
    revlog::check_log(&doc.log, LOG_PREFIX)?;
    Ok(doc)
}

/// Read and parse a motion document.
pub fn load_document(path: &Path) -> Result<PerformanceDocument> {
    let text = std::fs::read_to_string(path).map_err(|e| OntogenError::from(e).subject(path.display().to_string()))?;
    parse_document(&text)
}

/// Write `doc` as canonical JSON to a temporary file in the same directory and rename it over
/// `path`, so a reader never sees a partial file.
pub fn write_document(path: &Path, doc: &PerformanceDocument) -> Result<()> {
    let bytes = canonical_bytes(doc)?;
    let name = path.file_name().ok_or_else(|| OntogenError::new("io.failure", format!("`{}` names no file", path.display())))?.to_string_lossy().into_owned();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, &bytes).map_err(|e| OntogenError::from(e).subject(tmp.display().to_string()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        // Leave nothing behind on failure; the original file is untouched.
        let _ = std::fs::remove_file(&tmp);
        return Err(OntogenError::from(e).subject(path.display().to_string()));
    }
    Ok(())
}
