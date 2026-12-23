//! Shared helpers of the `graph.*` and `relate.*` commands: reading a graph document at a branch
//! head or a revision selector, the header every result starts with, writing documents, and the
//! body a graph is read against (docs/relationship-observatory.md sections 1.3 to 1.7).

use super::motion_support::{creature_params, short, tidy};
use super::pose_support::{analysis_options, prepare, Prepared};
use super::{def, opt, req, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use thrum_gen_core::revlog;
use thrum_gen_core::{Author, AuthorKind, OntogenError, Result, RevisionId, Severity};
use thrum_gen_graph::{document_hash, load_document, resolve, resolve_at, write_document, Finding, GraphDocument, PerformanceGraph, LOG_PREFIX};
use thrum_gen_motion::{MotionTemplate, Scene, TemplateStore};
use thrum_gen_relate::RelateContext;

/// A graph document read for one call.
pub(super) struct GraphRef {
    pub path: String,
    pub doc: GraphDocument,
    pub branch: String,
    pub head: RevisionId,
    /// The revision the graph was read at (the head unless `revision` was given).
    pub at: RevisionId,
    pub selector: Option<String>,
    pub graph: PerformanceGraph,
}

/// `[graph]`: the document, a branch and a revision selector.
pub(super) fn graph_params() -> Vec<ParamSpec> {
    vec![
        req("graph", Ty::Path, "Performance graph document (`*.graph.json`)."),
        opt("branch", Ty::Str, "Branch to read; default the document's active branch."),
        opt("revision", Ty::Str, "A revision selector read instead of the branch head: `head`, `head~2`, `main~3`, `rev-<hex>`, `seq:<n>`, a branch name or `root`; excludes `branch`."),
    ]
}

/// The parameters of a command that writes a document.
pub(super) fn write_params() -> Vec<ParamSpec> {
    vec![
        def("dry", Ty::Bool, "false", "Do everything except write the document."),
        opt("out", Ty::Path, "Where to write the document. Default: the `graph` file itself, in place."),
    ]
}

pub(super) fn author_params() -> Vec<ParamSpec> {
    vec![
        opt("reason", Ty::Str, "Why the change is made (required)."),
        opt("addresses", Ty::List, "Finding ids this revision responds to (recorded as given)."),
        opt("author", Ty::Str, "Author name recorded with the revision (default: the session origin)."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "tool", "Kind of author."),
        opt(
            "expected_head",
            Ty::Str,
            "The head the branch must be at (default: the head read by this call); another head fails with `graph.revision_conflict`.",
        ),
    ]
}

pub(super) fn author_of(session: &Session, p: &Params) -> Author {
    let kind = match p.str("author_kind") {
        Some("human") => AuthorKind::Human,
        Some("agent") => AuthorKind::Agent,
        _ => AuthorKind::Tool,
    };
    Author { kind, name: p.str("author").map_or_else(|| session.origin.clone(), str::to_string) }
}

pub(super) fn no_session_handle(path: &str) -> Result<()> {
    if path.starts_with("mem:") || path.starts_with("live:") {
        return Err(OntogenError::new("graph.read", format!("`{path}`: graph documents are files in this version, not session handles"))
            .subject(path)
            .hint("pass the path of a `*.graph.json` file"));
    }
    Ok(())
}

/// The ids of the revisions on the effective chain of `branch`, oldest first.
fn chain_ids(doc: &GraphDocument, branch: &str) -> Result<Vec<RevisionId>> {
    let chain = revlog::effective_chain(&doc.log, branch, LOG_PREFIX)?;
    Ok(chain.iter().map(|&i| doc.log.revisions[i].id.clone()).collect())
}

pub(super) fn head_of(doc: &GraphDocument, branch: &str) -> RevisionId {
    doc.log.heads.get(branch).cloned().unwrap_or_else(RevisionId::root)
}

pub(super) fn branch_of(doc: &GraphDocument, p: &Params) -> Result<String> {
    let branch = p.str("branch").map_or_else(|| doc.log.active.clone(), str::to_string);
    if doc.log.heads.contains_key(&branch) || (doc.log.heads.is_empty() && branch == doc.log.active) {
        return Ok(branch);
    }
    Err(OntogenError::new("graph.branch", format!("the document has no branch `{branch}`"))
        .subject(branch)
        .hint(format!("branches: {}", doc.log.heads.keys().cloned().collect::<Vec<_>>().join(", "))))
}

/// A revision selector (docs/relationship-observatory.md section 1.3).
pub(super) fn revision_of(doc: &GraphDocument, branch: &str, selector: &str) -> Result<RevisionId> {
    let sel = selector.trim();
    let (base, count) = match sel.split_once('~') {
        Some((b, c)) => {
            let n = if c.is_empty() {
                1
            } else {
                c.parse::<usize>().map_err(|_| OntogenError::new("graph.unknown_revision", format!("`{sel}`: `{c}` is not a count")).subject(sel))?
            };
            (b, n)
        }
        None => (sel, 0),
    };
    let on_branch = |b: &str| -> Result<Vec<RevisionId>> {
        if doc.log.heads.contains_key(b) || (doc.log.heads.is_empty() && b == doc.log.active) {
            chain_ids(doc, b)
        } else {
            Err(OntogenError::new("graph.unknown_revision", format!("`{sel}`: no branch `{b}`"))
                .subject(sel)
                .hint(format!("branches: {}", doc.log.heads.keys().cloned().collect::<Vec<_>>().join(", "))))
        }
    };
    let (chain, id): (Vec<RevisionId>, Option<RevisionId>) = if base == "head" || base.is_empty() {
        (chain_ids(doc, branch)?, None)
    } else if base == "active" {
        (chain_ids(doc, &doc.log.active)?, None)
    } else if base == "root" {
        (Vec::new(), None)
    } else if let Some(n) = base.strip_prefix("seq:") {
        let n: u32 = n.parse().map_err(|_| OntogenError::new("graph.unknown_revision", format!("`{sel}`: `{n}` is not a sequence number")).subject(sel))?;
        let chain = chain_ids(doc, branch)?;
        let found = doc.log.revisions.iter().find(|r| r.seq == n && chain.contains(&r.id)).map(|r| r.id.clone());
        match found {
            Some(f) => (chain, Some(f)),
            None => {
                return Err(OntogenError::new("graph.unknown_revision", format!("`{sel}`: branch `{branch}` has no revision with sequence {n}"))
                    .subject(sel)
                    .hint(format!("the branch has {} revisions on its chain", chain.len())))
            }
        }
    } else if base.starts_with("rev-") {
        let id = RevisionId::parse(base).map_err(|_| OntogenError::new("graph.unknown_revision", format!("`{base}` is not a revision id")).subject(sel))?;
        if !doc.log.revisions.iter().any(|r| r.id == id) {
            let recent = doc.log.revisions.iter().rev().take(5).map(|r| r.id.as_str().to_string()).collect::<Vec<_>>().join(", ");
            return Err(OntogenError::new("graph.unknown_revision", format!("no revision `{base}` in this document"))
                .subject(sel)
                .hint(format!("recent revisions: {recent}")));
        }
        // The chain that ends at it.
        let mut at = Some(id.clone());
        let mut walk = Vec::new();
        while let Some(i) = at {
            let Some(r) = doc.log.revisions.iter().find(|r| r.id == i) else { break };
            walk.push(r.id.clone());
            at = r.parent.clone();
        }
        walk.reverse();
        (walk, Some(id))
    } else {
        (on_branch(base)?, None)
    };
    let top = match id {
        Some(i) => chain.iter().position(|c| *c == i).map_or(chain.len(), |k| k + 1),
        None => chain.len(),
    };
    if count > top {
        return Err(OntogenError::new("graph.unknown_revision", format!("`{sel}` runs past the first revision ({top} on the chain)")).subject(sel));
    }
    let at = top - count;
    Ok(if at == 0 { RevisionId::root() } else { chain[at - 1].clone() })
}

/// The graph at `rev` on `branch`.
pub(super) fn graph_at(doc: &GraphDocument, branch: &str, rev: &RevisionId) -> Result<PerformanceGraph> {
    if rev.is_root() {
        return Ok(doc.base.clone());
    }
    if *rev == head_of(doc, branch) {
        return resolve(doc, branch);
    }
    resolve_at(doc, rev)
}

/// Read the document of a call and resolve its graph.
pub(super) fn read_graph(p: &Params) -> Result<GraphRef> {
    let path = p.need("graph")?.to_string();
    no_session_handle(&path)?;
    let doc = load_document(Path::new(&path))?;
    if p.has("branch") && p.has("revision") {
        return Err(OntogenError::new("command.invalid_param", "`branch` and `revision` exclude each other").subject("revision"));
    }
    let branch = branch_of(&doc, p)?;
    let head = head_of(&doc, &branch);
    let (at, selector) = match p.str("revision") {
        Some(sel) => (revision_of(&doc, &branch, sel)?, Some(sel.to_string())),
        None => (head.clone(), None),
    };
    let graph = graph_at(&doc, &branch, &at)?;
    Ok(GraphRef { path, doc, branch, head, at, selector, graph })
}

/// Read a second graph (`<path>#<selector>`) or the same document at another selector.
pub(super) fn graph_of_selector(g: &GraphRef, selector: &str) -> Result<(RevisionId, PerformanceGraph)> {
    let rev = revision_of(&g.doc, &g.branch, selector)?;
    let graph = graph_at(&g.doc, &g.branch, &rev)?;
    Ok((rev, graph))
}

pub(super) fn graph_hash(g: &PerformanceGraph) -> String {
    thrum_gen_core::content_hash(g).map(|h| short(&h.0)).unwrap_or_default()
}

/// The header every result that names a graph starts with.
pub(super) fn header(g: &GraphRef) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("graph".into(), json!(g.graph.id));
    m.insert("ref".into(), json!(g.path));
    m.insert("revision".into(), json!(g.at.as_str()));
    if let Some(s) = &g.selector {
        m.insert("selector".into(), json!(s));
    }
    m.insert("branch".into(), json!(g.branch));
    m.insert("graph_hash".into(), json!(graph_hash(&g.graph)));
    m
}

/// A finding as a JSON diagnostic.
pub(super) fn finding_json(f: &Finding) -> Value {
    let mut v = json!({ "code": f.code, "severity": f.severity, "message": f.message, "subjects": f.subjects });
    if let Some(h) = &f.hint {
        v["hint"] = json!(h);
    }
    v
}

/// Findings, errors first, at most `limit`; the number cut.
pub(super) fn findings_json(fs: &[Finding], limit: usize) -> (Vec<Value>, usize) {
    let mut v: Vec<&Finding> = fs.iter().collect();
    v.sort_by_key(|f| match f.severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        _ => 2,
    });
    let cut = v.len().saturating_sub(limit);
    (v.into_iter().take(limit).map(finding_json).collect(), cut)
}

/// Write `doc` (to `out`, or the graph path in place) unless `dry`.
pub(super) fn write_result(doc: &GraphDocument, p: &Params, before: Option<&str>, mut result: Map<String, Value>) -> Result<Value> {
    let target = p.str("out").or_else(|| p.str("graph")).map(str::to_string);
    let dry = p.flag("dry");
    let after = document_hash(doc)?;
    let mut written = false;
    if let (false, Some(path)) = (dry, &target) {
        no_session_handle(path)?;
        if let Some(parent) = Path::new(path).parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", parent.display())))?;
        }
        write_document(Path::new(path), doc)?;
        written = true;
    }
    result.insert("out".into(), json!(target));
    result.insert("written".into(), json!(written));
    result.insert("hash_before".into(), json!(before));
    result.insert("hash_after".into(), json!(short(&after.0)));
    Ok(tidy(Value::Object(result)))
}

pub(super) fn doc_hash(doc: &GraphDocument) -> Result<String> {
    Ok(short(&document_hash(doc)?.0))
}

// ------------------------------------------------------------------ the body

/// A creature prepared for a graph. The relate context borrows from it.
pub(super) struct Body {
    pub prep: Prepared,
    pub scene: Scene,
}

impl Body {
    pub fn context<'a>(&'a self, graph: &'a PerformanceGraph) -> RelateContext<'a> {
        RelateContext::new(&self.prep.articulation, &self.prep.art.geometry.rig, &self.scene, graph)
    }
}

/// `[creature]` where the creature is optional.
pub(super) fn optional_creature(session: &mut Session, p: &Params) -> Result<Option<Body>> {
    match p.str("creature") {
        None => Ok(None),
        Some(c) => Ok(Some(Body { prep: prepare(session, c, p.u64("tick"), analysis_options())?, scene: Scene::default() })),
    }
}

pub(super) fn required_creature(session: &mut Session, p: &Params) -> Result<Body> {
    let c = p.need("creature")?;
    Ok(Body { prep: prepare(session, c, p.u64("tick"), analysis_options())?, scene: Scene::default() })
}

pub(super) fn creature_opt_params() -> Vec<ParamSpec> {
    creature_params(false)
}

pub(super) fn creature_req_params() -> Vec<ParamSpec> {
    creature_params(true)
}

// ------------------------------------------------------------------ templates

/// The templates the file nodes of a graph name, read from `dir` (default the graph's directory).
pub(super) fn templates_for(graph: &PerformanceGraph, graph_path: &str, dir: Option<&str>) -> (TemplateStore, Vec<String>) {
    let base: PathBuf = dir.map(PathBuf::from).unwrap_or_else(|| Path::new(graph_path).parent().map(Path::to_path_buf).unwrap_or_default());
    let mut store = TemplateStore::new();
    let mut missing = Vec::new();
    for n in &graph.performances {
        if let thrum_gen_motion::PerformanceRef::File { path, .. } = &n.performance {
            let file = base.join(path);
            match std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<MotionTemplate>(&t).ok()) {
                Some(t) => {
                    let _ = store.insert(path.clone(), t);
                }
                None => missing.push(format!("{} (node `{}`)", file.display(), n.id)),
            }
        }
    }
    (store, missing)
}

/// A JSON parameter that is a value or the path of a JSON file.
pub(super) fn json_value(v: &Value, name: &str) -> Result<Value> {
    match v {
        Value::String(s) if !s.trim_start().starts_with(['{', '[', '"']) => {
            let text = std::fs::read_to_string(s)
                .map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{s}`: {e}")).subject(name).subject(s.as_str()))?;
            serde_json::from_str(&text).map_err(|e| OntogenError::new("command.invalid_param", format!("`{s}` is not JSON: {e}")).subject(name))
        }
        Value::String(s) => serde_json::from_str(s).map_err(|e| OntogenError::new("command.invalid_param", format!("`{name}` is not JSON: {e}")).subject(name)),
        other => Ok(other.clone()),
    }
}

/// At most `n` of a list, the number cut.
pub(super) fn bounded<T>(mut v: Vec<T>, n: usize) -> (Vec<T>, usize) {
    let cut = v.len().saturating_sub(n);
    v.truncate(n);
    (v, cut)
}

/// The `n` nearest of `names` to `target` by edit distance.
pub(super) fn nearest_names(names: &[String], target: &str, n: usize) -> Vec<String> {
    let mut v: Vec<(usize, &String)> = names.iter().map(|x| (edit(x, target), x)).collect();
    v.sort();
    v.into_iter().take(n).map(|x| x.1.clone()).collect()
}

fn edit(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        for j in 1..=b.len() {
            let c = usize::from(a[i - 1] != b[j - 1]);
            cur.push((prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + c));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// An error for a name that is not an element, with the nearest valid names.
pub(super) fn unknown(kind: &str, name: &str, names: &[String]) -> OntogenError {
    OntogenError::new(&format!("graph.unknown_{kind}"), format!("the graph has no {kind} `{name}`"))
        .subject(name.to_string())
        .hint(format!("nearest: {}", nearest_names(names, name, 5).join(", ")))
}
