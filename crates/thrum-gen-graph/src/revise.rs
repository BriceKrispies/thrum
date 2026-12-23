//! Graph documents and their revisions (docs/performance-graph.md sections 1 and 8).
//!
//! A [`GraphDocument`] holds a base graph and a revision log on `thrum_gen_core::revlog`.
//! [`resolve`] applies the stored primitive ops of a branch's effective chain to the base; it
//! never reads a file. [`apply`] expands a draft against the resolved head, validates the result
//! (a revision that would break a structural check is refused and the head does not move, G1) and
//! appends a revision. [`preview`] does the same on a copy and returns the diff and the
//! validation without recording anything.

use crate::diff::{diff, GraphDiff};
use crate::model::{PerformanceGraph, GRAPH_SCHEMA};
use crate::ops::{apply_primitive, expand, GraphOp, RepertoireSource};
use crate::validate::{validate, validate_with_templates, Finding};
use serde::{Deserialize, Serialize};
use std::path::Path;
use thrum_gen_core::revlog::{self, canonical_document_bytes, document_content_hash, NewRevision, Revision, RevisionLog};
use thrum_gen_core::{has_errors, Author, AuthorKind, ContentHash, Diagnostic, OntogenError, Result, RevisionId, Severity};
use thrum_gen_motion::TemplateStore;

/// The prefix of the revision-log integrity codes of graph documents (`graph.revision_*`).
pub const LOG_PREFIX: &str = "graph.";

pub type GraphLog = RevisionLog<GraphOp>;
pub type GraphRevision = Revision<GraphOp>;

/// A base graph and its revision log (`ontogen.graph/1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphDocument {
    pub schema: String,
    pub base: PerformanceGraph,
    pub log: GraphLog,
}

impl GraphDocument {
    /// An unrevised document.
    pub fn new(base: PerformanceGraph) -> GraphDocument {
        GraphDocument { schema: GRAPH_SCHEMA.to_string(), base, log: GraphLog::default() }
    }
}

/// A revision as an author proposes it; the author is supplied by the calling command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphDraft {
    pub reason: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    pub ops: Vec<GraphOp>,
}

/// What a revision needs from outside the graph: where an imported repertoire comes from, and
/// the templates the nodes refer to (validation reads their beats and parameters).
#[derive(Clone, Copy, Default)]
pub struct Context<'a> {
    pub repertoires: Option<&'a dyn RepertoireSource>,
    pub templates: Option<&'a TemplateStore>,
}

/// A draft applied to a copy of the head: the graph it would produce, what changed, and what
/// validation says. Nothing is recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    /// The resolved graph after the draft.
    pub graph: PerformanceGraph,
    /// The primitive ops the draft expanded to.
    pub expanded: Vec<GraphOp>,
    /// The elements the draft changed.
    pub diff: GraphDiff,
    /// Every finding of validation, warnings included.
    pub findings: Vec<Finding>,
}

impl Preview {
    /// True when no finding is an error: the draft would be accepted.
    pub fn valid(&self) -> bool {
        !has_errors(&self.findings)
    }
}

/// A recorded revision and the resolved graph it produced.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub revision: RevisionId,
    pub graph: PerformanceGraph,
    pub diff: GraphDiff,
    pub findings: Vec<Finding>,
}

fn op_failure(e: OntogenError, rev: &str) -> OntogenError {
    OntogenError { message: format!("revision `{rev}`: {}", e.message), ..e }.subject(rev)
}

/// The graph at the head of `branch`.
pub fn resolve(doc: &GraphDocument, branch: &str) -> Result<PerformanceGraph> {
    let chain = revlog::effective_chain(&doc.log, branch, LOG_PREFIX)?;
    replay(doc, &chain)
}

fn replay(doc: &GraphDocument, chain: &[usize]) -> Result<PerformanceGraph> {
    let mut g = doc.base.clone();
    for &i in chain {
        let rev = &doc.log.revisions[i];
        for op in &rev.expanded {
            apply_primitive(&mut g, op).map_err(|e| op_failure(e, rev.id.as_str()))?;
        }
    }
    Ok(g)
}

/// The graph at the head of the active branch.
pub fn resolve_active(doc: &GraphDocument) -> Result<PerformanceGraph> {
    resolve(doc, &doc.log.active)
}

/// The graph as it was at revision `revision` (the base for the root), following the effective
/// chain that ends there.
pub fn resolve_at(doc: &GraphDocument, revision: &RevisionId) -> Result<PerformanceGraph> {
    if revision.is_root() {
        return Ok(doc.base.clone());
    }
    let mut scratch = doc.log.clone();
    scratch.heads.insert("at".to_string(), revision.clone());
    scratch.active = "at".to_string();
    let chain = revlog::effective_chain(&scratch, "at", LOG_PREFIX)?;
    replay(doc, &chain)
}

/// The structural diff between two revisions of a document.
pub fn diff_revisions(doc: &GraphDocument, from: &RevisionId, to: &RevisionId) -> Result<GraphDiff> {
    Ok(diff(&resolve_at(doc, from)?, &resolve_at(doc, to)?))
}

/// An error listing every finding, coded by the first error among them.
pub fn rejection(message: &str, findings: Vec<Finding>) -> OntogenError {
    let code = findings.iter().find(|d| d.severity == Severity::Error).map_or("graph.schema", |d| d.code.as_str()).to_string();
    let subjects: Vec<String> = findings.iter().filter(|d| d.severity == Severity::Error).flat_map(|d| d.subjects.clone()).collect();
    OntogenError::new(&code, message).subjects(subjects).with_diagnostics(findings)
}

fn current_head(doc: &GraphDocument, branch: &str) -> Result<RevisionId> {
    match doc.log.heads.get(branch) {
        Some(h) => Ok(h.clone()),
        None if doc.log.heads.is_empty() && branch == doc.log.active => Ok(RevisionId::root()),
        None => Err(OntogenError::new("graph.revision_head", format!("no branch `{branch}`")).subject(branch)),
    }
}

fn check_findings(g: &PerformanceGraph, ctx: &Context<'_>) -> Vec<Finding> {
    match ctx.templates {
        Some(t) => validate_with_templates(g, t),
        None => validate(g),
    }
}

/// Expand, apply and validate `draft` against the head of `branch` without recording it. With
/// `expected_head` set, the branch head (the root when unrevised) must equal it
/// (`graph.revision_conflict`). Findings that are errors do not make this fail: they are in the
/// result ([`Preview::valid`]); [`apply`] refuses such a draft.
pub fn preview(doc: &GraphDocument, branch: &str, expected_head: Option<&RevisionId>, draft: &GraphDraft, ctx: &Context<'_>) -> Result<Preview> {
    let head = current_head(doc, branch)?;
    if let Some(expected) = expected_head {
        if *expected != head {
            return Err(OntogenError::new("graph.revision_conflict", format!("branch `{branch}` is at `{head}`, not `{expected}`"))
                .subject(branch)
                .subject(head.as_str())
                .hint("resolve the branch again and re-form the revision against its current head"));
        }
    }
    if draft.reason.trim().is_empty() {
        return Err(OntogenError::new("graph.revision_reason", "a revision needs a reason").hint("say why the change is made"));
    }
    let before = resolve(doc, branch)?;
    let (graph, expanded) = if draft.ops.iter().any(|op| matches!(op, GraphOp::Rollback { .. })) {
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
        let mut g = before.clone();
        let mut expanded = Vec::new();
        for op in &draft.ops {
            for prim in expand(&g, op, ctx.repertoires)? {
                apply_primitive(&mut g, &prim)?;
                expanded.push(prim);
            }
        }
        (g, expanded)
    };
    let findings = check_findings(&graph, ctx);
    let diff = diff(&before, &graph);
    Ok(Preview { graph, expanded, diff, findings })
}

/// Apply `draft` to `branch`: expand it against the resolved head, validate the result and
/// append the revision. A draft whose result has an error finding is refused with that finding's
/// code, and the document is unchanged.
pub fn apply(
    doc: &mut GraphDocument,
    branch: &str,
    expected_head: Option<&RevisionId>,
    author: &Author,
    draft: &GraphDraft,
    ctx: &Context<'_>,
) -> Result<Applied> {
    let p = preview(doc, branch, expected_head, draft, ctx)?;
    if !p.valid() {
        return Err(rejection("the revision would leave the graph invalid", p.findings));
    }
    let new =
        NewRevision { author: author.clone(), reason: draft.reason.clone(), addresses: draft.addresses.clone(), ops: draft.ops.clone(), expanded: p.expanded };
    let revision = revlog::append(&mut doc.log, branch, expected_head, new, LOG_PREFIX)?;
    Ok(Applied { revision, graph: p.graph, diff: p.diff, findings: p.findings })
}

/// Roll `branch` back to `to` (a revision on the branch, or the root). The rollback is the only
/// op of its revision.
pub fn rollback(doc: &mut GraphDocument, branch: &str, expected_head: Option<&RevisionId>, author: &Author, reason: &str, to: &RevisionId) -> Result<Applied> {
    let draft = GraphDraft { reason: reason.to_string(), addresses: Vec::new(), ops: vec![GraphOp::Rollback { to: to.clone() }] };
    apply(doc, branch, expected_head, author, &draft, &Context::default())
}

/// Add branch `name` at revision `from` (or the root).
pub fn branch(doc: &mut GraphDocument, name: &str, from: &RevisionId) -> Result<()> {
    revlog::branch(&mut doc.log, name, from, LOG_PREFIX)
}

/// Make `name` the active branch.
pub fn adopt(doc: &mut GraphDocument, name: &str) -> Result<()> {
    revlog::adopt(&mut doc.log, name, LOG_PREFIX)
}

/// The document hash: the content hash of the whole document, log included.
pub fn document_hash(doc: &GraphDocument) -> Result<ContentHash> {
    document_content_hash(doc)
}

/// Check the schema string, the log integrity and the base graph.
pub fn validate_document(doc: &GraphDocument) -> Vec<Finding> {
    let mut out = Vec::new();
    if doc.schema != GRAPH_SCHEMA {
        out.push(Diagnostic::error("graph.schema", format!("schema `{}` is not `{GRAPH_SCHEMA}`", doc.schema)).subject(doc.schema.as_str()));
    }
    if let Err(e) = revlog::check_log(&doc.log, LOG_PREFIX) {
        let mut d = Diagnostic::error(&e.code, e.message);
        d.subjects = e.subjects;
        out.push(d);
    }
    out.extend(validate(&doc.base));
    out
}

/// Parse a graph document: shape (`graph.schema`, or `graph.selector` for a selector that does
/// not parse), the schema string and the log integrity.
pub fn parse_document(text: &str) -> Result<GraphDocument> {
    let doc: GraphDocument = serde_json::from_str(text).map_err(|e| {
        let msg = e.to_string();
        let code = if msg.contains("[graph.selector]") { "graph.selector" } else { "graph.schema" };
        OntogenError::new(code, msg).hint("check field names and shapes against docs/performance-graph.md")
    })?;
    if doc.schema != GRAPH_SCHEMA {
        return Err(OntogenError::new("graph.schema", format!("schema `{}` is not `{GRAPH_SCHEMA}`", doc.schema)).subject(doc.schema.as_str()));
    }
    revlog::check_log(&doc.log, LOG_PREFIX)?;
    Ok(doc)
}

/// Read and parse a graph document.
pub fn load_document(path: &Path) -> Result<GraphDocument> {
    let text = std::fs::read_to_string(path).map_err(|e| OntogenError::from(e).subject(path.display().to_string()))?;
    parse_document(&text)
}

/// Canonical JSON of a document.
pub fn canonical_document(doc: &GraphDocument) -> Result<Vec<u8>> {
    canonical_document_bytes(doc)
}

/// Write `doc` as canonical JSON to a temporary file in the same directory and rename it over
/// `path`, so a reader never sees a partial file.
pub fn write_document(path: &Path, doc: &GraphDocument) -> Result<()> {
    let bytes = canonical_document(doc)?;
    let name = path.file_name().ok_or_else(|| OntogenError::new("io.failure", format!("`{}` names no file", path.display())))?.to_string_lossy().into_owned();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, &bytes).map_err(|e| OntogenError::from(e).subject(tmp.display().to_string()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(OntogenError::from(e).subject(path.display().to_string()));
    }
    Ok(())
}
