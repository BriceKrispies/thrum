//! `deform.*`: how the surface follows the skeleton, and the creator's decisions about it
//! (docs/motion-api.md section 10, docs/deformation.md). A deform document is a file
//! (`*.deform.json`) holding a spec and its revision log; every command that measures binds the spec
//! to a creature. Everything but `deform.inspect`'s image needs no GPU.

use super::handlers::{creature_param, quality, summary, QUALITIES};
use super::pose_support::{camera_json, frame_bounds, manifest_image, prepare, prepare_doc, render_posed, resolve_pose, tidy, DeformDraw, Prepared, IDENTITY};
use super::render_cmds::{preset_for, render_options, save_png, views_of};
use super::{art_param, def, opt, req, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::image::{contact_sheet, draw_text, fill_rect, text_width, Tile};
use crate::session::{write_atomic, Session, SharedDeformer};
use crate::synth::SynthOptions;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::MutexGuard;
use thrum_gen_core::revlog::{self, document_content_hash, effective_chain};
use thrum_gen_core::{Author, AuthorKind, Diagnostic, OntogenError, Pose, Result, Severity};
use thrum_gen_deform::{
    apply_revision, findings, merge_findings, parse_document, pose_set, quick_pose_set, resolve, spec_hash, validate, write_document, DeformDocument,
    DeformFinding, DeformMetrics, DeformOp, DeformRevision, DeformSpec, DeformedSurface, Deformer, MeasureContext, MetricOptions, NamedPose, PoseClass,
    Rollback,
};
use thrum_gen_render::{heat_color, HeatRange, RenderPassKind};
use thrum_gen_rig::{solve_pose, Articulation, ControlState};

const PREFIX: &str = "deform.";
/// Findings returned unless `limit` says otherwise.
const DEFAULT_FINDINGS: u64 = 10;
/// Distinct worst poses re-measured for the per-part summaries of `deform.validate`.
const SUMMARY_POSES: usize = 12;

// ------------------------------------------------------------------ documents

fn io_error(code: &str, what: &str, path: &str, e: impl std::fmt::Display) -> OntogenError {
    OntogenError::new(code, format!("cannot {what} `{path}`: {e}")).subject(path)
}

fn check_reference(path: &str) -> Result<()> {
    if path.starts_with("mem:") || path.starts_with("live:") {
        return Err(OntogenError::new("deform.reference", format!("`{path}`: deform documents are files, not session handles"))
            .subject(path)
            .hint("pass the path of a `*.deform.json` file"));
    }
    Ok(())
}

/// The deform document at `path`.
pub(crate) fn read_doc(path: &str) -> Result<DeformDocument> {
    check_reference(path)?;
    let text = std::fs::read_to_string(path).map_err(|e| io_error("io.read_failed", "read", path, e))?;
    parse_document(&text)
}

fn doc_hash(doc: &DeformDocument) -> Result<String> {
    Ok(document_content_hash(doc)?.0)
}

fn head_of(doc: &DeformDocument, branch: &str) -> revlog::RevisionId {
    doc.log.heads.get(branch).cloned().unwrap_or_else(revlog::RevisionId::root)
}

/// The branch a call acts on: `branch`, else the document's active one.
fn branch_of(doc: &DeformDocument, p: &Params) -> Result<String> {
    let branch = p.str("branch").map_or_else(|| doc.log.active.clone(), str::to_string);
    if doc.log.heads.contains_key(&branch) || (doc.log.heads.is_empty() && branch == doc.log.active) {
        return Ok(branch);
    }
    Err(OntogenError::new("deform.branch", format!("the document has no branch `{branch}`"))
        .subject(branch)
        .hint(format!("branches: {}", doc.log.heads.keys().cloned().collect::<Vec<_>>().join(", "))))
}

/// A revision selector: `root`, a branch name (its head) or a revision id of the log.
fn revision_id(doc: &DeformDocument, selector: &str) -> Result<revlog::RevisionId> {
    let selector = selector.trim();
    if selector == "root" {
        return Ok(revlog::RevisionId::root());
    }
    if let Some(head) = doc.log.heads.get(selector) {
        return Ok(head.clone());
    }
    if let Ok(id) = revlog::RevisionId::parse(selector) {
        if id.is_root() {
            return Ok(id);
        }
        if doc.log.revisions.iter().any(|r| r.id == id) {
            return Ok(id);
        }
    }
    let known = doc.log.revisions.iter().rev().take(5).map(|r| r.id.as_str().to_string()).collect::<Vec<_>>().join(", ");
    Err(OntogenError::new("deform.unknown_revision", format!("`{selector}` is neither `root`, a branch nor a revision of this document"))
        .subject(selector)
        .hint(format!("recent revisions: {known}")))
}

/// The spec at revision `id` on `branch`.
fn spec_at(doc: &DeformDocument, branch: &str, id: &revlog::RevisionId) -> Result<DeformSpec> {
    if id.is_root() {
        return Ok(doc.base.clone());
    }
    let mut probe = doc.log.clone();
    probe.heads.insert(branch.to_string(), id.clone());
    resolve(&doc.base, &probe, branch)
}

/// A deform spec chosen by a call: the document's resolved spec at a branch head or revision, or
/// the empty spec (the linear-blend baseline) when no `deform` is given.
pub(crate) struct Chosen {
    pub doc: Option<DeformDocument>,
    pub branch: String,
    pub head: revlog::RevisionId,
    pub spec: DeformSpec,
    pub hash: String,
}

pub(crate) fn choose(p: &Params) -> Result<Chosen> {
    let Some(path) = p.str("deform") else {
        let spec = DeformSpec::empty("baseline");
        let hash = spec_hash(&spec)?;
        return Ok(Chosen { doc: None, branch: "main".into(), head: revlog::RevisionId::root(), spec, hash });
    };
    let doc = read_doc(path)?;
    let branch = branch_of(&doc, p)?;
    let (head, spec) = match p.str("revision") {
        Some(sel) => {
            let id = revision_id(&doc, sel)?;
            let spec = spec_at(&doc, &branch, &id)?;
            (id, spec)
        }
        None => (head_of(&doc, &branch), resolve(&doc.base, &doc.log, &branch)?),
    };
    let hash = spec_hash(&spec)?;
    Ok(Chosen { doc: Some(doc), branch, head, spec, hash })
}

/// The parameters `pose.render` and `pose.sheet` take to draw the posed creature with a deform spec.
pub(crate) fn draw_params() -> Vec<ParamSpec> {
    let mut v = deform_ref_params(false);
    v.push(def(
        "surface",
        Ty::Enum(&["runtime", "reference"]),
        "runtime",
        "With `deform`: `runtime` draws what the engine draws (linear blend, helper bones and corrective morphs); `reference` draws the reference surface.",
    ));
    v
}

/// Parameters that name a deform document and a place in its log.
pub(crate) fn deform_ref_params(required: bool) -> Vec<ParamSpec> {
    let deform = if required {
        req("deform", Ty::Path, "Deform document (`*.deform.json` file).")
    } else {
        opt("deform", Ty::Path, "Deform document (`*.deform.json` file); omitted: no elements, the linear-blend baseline.")
    };
    vec![
        deform,
        opt("branch", Ty::Str, "Branch of the document's log (default: its active branch)."),
        opt("revision", Ty::Str, "A revision id, a branch name or `root`: the spec as it was there instead of at the branch head."),
    ]
}

pub(crate) fn lock(d: &SharedDeformer) -> Result<MutexGuard<'_, Deformer>> {
    d.lock().map_err(|_| OntogenError::new("internal.lock", "a deformer was poisoned by an earlier failure"))
}

/// Mesh quality and a small texture: what commands that never draw synthesize.
fn data_options(p: &Params) -> SynthOptions {
    SynthOptions::new(quality(p), 16)
}

fn prepare_data(s: &mut Session, p: &Params) -> Result<Prepared> {
    prepare(s, p.need("creature")?, p.u64("tick"), data_options(p))
}

fn deformer_of(s: &mut Session, prep: &Prepared, spec: &DeformSpec) -> Result<SharedDeformer> {
    s.deformer(&prep.art, &prep.articulation, spec)
}

fn json_or_path(v: &Value, name: &str) -> Result<Value> {
    match v {
        Value::String(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| io_error("io.read_failed", "read", path, e).subject(name))?;
            serde_json::from_str(&text).map_err(|e| OntogenError::new("command.invalid_param", format!("`{path}` is not JSON: {e}")).subject(name))
        }
        other => Ok(other.clone()),
    }
}

/// The metric options of a call: `bands` overrides, and `intersections` (`full`, `bounded` or `off`;
/// default bounded for a quick measurement and full otherwise).
fn bands_of(p: &Params, quick: bool) -> Result<MetricOptions> {
    let mut o: MetricOptions = match p.json("bands") {
        None => MetricOptions::default(),
        Some(v) => serde_json::from_value(json_or_path(v, "bands")?)
            .map_err(|e| OntogenError::new("command.invalid_param", format!("`bands` is not a set of metric bands: {e}")).subject("bands"))?,
    };
    match p.str("intersections").unwrap_or(if quick { "bounded" } else { "full" }) {
        "off" => o.intersections = false,
        "bounded" => {
            o.intersections = true;
            o.intersections_bounded = true;
        }
        _ => {
            o.intersections = true;
            o.intersections_bounded = false;
        }
    }
    Ok(o)
}

fn scope_of(p: &Params) -> Result<thrum_gen_deform::PoseScope> {
    match p.str("scope").unwrap_or(if p.flag("quick") { "quick" } else { "affected" }) {
        "quick" => Ok(thrum_gen_deform::PoseScope::Quick),
        "affected" => Ok(thrum_gen_deform::PoseScope::Affected),
        "all" => Ok(thrum_gen_deform::PoseScope::All),
        other => Err(OntogenError::new("command.invalid_param", format!("`{other}` is not a scope")).subject("scope").hint("quick, affected, all")),
    }
}

fn diagnostics_json(d: &[Diagnostic]) -> Value {
    serde_json::to_value(d).unwrap_or(Value::Null)
}

fn error_of(diags: &[Diagnostic], what: &str) -> Option<OntogenError> {
    let first = diags.iter().find(|d| d.severity == Severity::Error)?;
    let subjects: Vec<String> = diags.iter().filter(|d| d.severity == Severity::Error).flat_map(|d| d.subjects.clone()).collect();
    Some(OntogenError::new(&first.code, format!("{what} is invalid")).subjects(subjects).with_diagnostics(diags.to_vec()))
}

// ------------------------------------------------------------------ writing

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| io_error("io.write_failed", "create the directory of", &path.display().to_string(), e))?;
    }
    Ok(())
}

/// Write `doc` to `out` (or the `deform` path in place) unless `dry`; the fields every stateful
/// command reports.
fn write_result(doc: &DeformDocument, p: &Params, before: Option<&str>, mut result: Map<String, Value>) -> Result<Value> {
    let target = p.str("out").or_else(|| p.str("deform")).map(str::to_string);
    let dry = p.flag("dry");
    let after = doc_hash(doc)?;
    let mut written = false;
    if let (false, Some(path)) = (dry, &target) {
        check_reference(path)?;
        ensure_parent(Path::new(path))?;
        write_document(Path::new(path), doc)?;
        written = true;
    }
    result.insert("out".into(), json!(target));
    result.insert("written".into(), json!(written));
    result.insert("hash_before".into(), json!(before));
    result.insert("hash_after".into(), json!(after));
    result.insert("document_hash".into(), json!(after));
    Ok(Value::Object(result))
}

fn write_params() -> Vec<ParamSpec> {
    vec![
        def("dry", Ty::Bool, "false", "Do everything except write the document."),
        opt("out", Ty::Path, "Where to write the document. Default: the `deform` file itself (written in place)."),
    ]
}

// ------------------------------------------------------------------ deform.new

fn deform_new(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let id = p.need("id")?;
        let mut spec = DeformSpec::empty(id);
        if let Some(name) = p.str("name") {
            spec.name = name.to_string();
        }
        if let Some(v) = p.json("elements") {
            spec.elements = serde_json::from_value(json_or_path(v, "elements")?)
                .map_err(|e| OntogenError::new("deform.schema", format!("`elements` is not a list of elements: {e}")).subject("elements"))?;
        }
        if let Some(v) = p.json("budget") {
            spec.budget = serde_json::from_value(v.clone())
                .map_err(|e| OntogenError::new("deform.schema", format!("`budget` is not a budget: {e}")).subject("budget"))?;
        }
        let mut diagnostics = validate(&spec);
        if let Some(e) = error_of(&diagnostics, &format!("deform spec `{id}`")) {
            return Err(e);
        }
        if p.has("creature") {
            let prep = prepare_data(s, p)?;
            if p.flag("bind") {
                spec.binding.signature = Some(prep.articulation.signature.clone());
            }
            let shared = deformer_of(s, &prep, &spec)?;
            diagnostics = lock(&shared)?.issues().to_vec();
        }
        let doc = DeformDocument::new(spec.clone());
        if p.str("out").is_none() && !p.flag("dry") {
            return Err(OntogenError::new("command.missing_param", "`out` is required unless `dry` is true")
                .subject("out")
                .hint("pass the path of the `*.deform.json` file to create"));
        }
        let mut result = Map::new();
        result.insert("deform".into(), json!({ "id": spec.id, "name": spec.name, "document_hash": doc_hash(&doc)? }));
        result.insert("diagnostics".into(), diagnostics_json(&diagnostics));
        write_result(&doc, p, None, result)
    })
}

// ------------------------------------------------------------------ deform.recommend

/// A deform document whose base is the recommended spec for the body (docs/deformation.md).
fn deform_recommend(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let prep = prepare_data(s, p)?;
        let g = &prep.art.geometry;
        let mut spec = DeformSpec::recommended(&prep.articulation, &g.mesh, &g.rig);
        if let Some(id) = p.str("id") {
            spec.id = id.to_string();
        }
        if let Some(name) = p.str("name") {
            spec.name = name.to_string();
        }
        if p.bool_or("bind", true) {
            spec.binding.signature = Some(prep.articulation.signature.clone());
        }
        let diagnostics = validate(&spec);
        if let Some(e) = error_of(&diagnostics, "the recommended deform spec") {
            return Err(e);
        }
        let doc = DeformDocument::new(spec.clone());
        if p.str("out").is_none() && !p.flag("dry") {
            return Err(OntogenError::new("command.missing_param", "`out` is required unless `dry` is true")
                .subject("out")
                .hint("pass the path of the `*.deform.json` file to create"));
        }
        let mut result = Map::new();
        result.insert(
            "deform".into(),
            json!({ "id": spec.id, "name": spec.name, "document_hash": doc_hash(&doc)?, "elements": spec.elements.len(),
            "kinds": kinds_of(&spec) }),
        );
        result.insert("diagnostics".into(), diagnostics_json(&diagnostics));
        write_result(&doc, p, None, result)
    })
}

// ------------------------------------------------------------------ deform.show

fn select_summary(e: &thrum_gen_deform::Element) -> String {
    serde_json::to_string(&e.select).unwrap_or_default()
}

fn kinds_of(spec: &DeformSpec) -> BTreeMap<&'static str, usize> {
    let mut by_kind = BTreeMap::new();
    for e in &spec.elements {
        *by_kind.entry(e.spec.kind()).or_insert(0) += 1;
    }
    by_kind
}

fn branches_json(doc: &DeformDocument) -> Value {
    json!(doc.log.heads.iter().map(|(k, v)| (k.clone(), v.as_str().to_string())).collect::<BTreeMap<_, _>>())
}

fn deform_show(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let c = choose(p)?;
        let only = p.str("element");
        if let Some(id) = only {
            if c.spec.element(id).is_none() {
                return Err(OntogenError::new("deform.unknown_element", format!("the spec has no element `{id}`"))
                    .subject(id)
                    .hint(format!("elements: {}", c.spec.elements.iter().map(|e| e.id.clone()).collect::<Vec<_>>().join(", "))));
            }
        }
        let mut rows: Vec<Value> = c
            .spec
            .elements
            .iter()
            .filter(|e| only.is_none_or(|id| e.id == id))
            .map(|e| {
                let mut row = json!({ "id": e.id, "kind": e.spec.kind(), "note": e.note, "select_summary": select_summary(e) });
                if only.is_some() || p.flag("full") {
                    row["element"] = serde_json::to_value(e).unwrap_or(Value::Null);
                }
                row
            })
            .collect();
        let mut diagnostics = validate(&c.spec);
        let mut signature = json!({ "authored": c.spec.binding.signature, "actual": Value::Null });
        let mut issues = Value::Null;
        if p.has("creature") {
            let prep = prepare_data(s, p)?;
            let shared = deformer_of(s, &prep, &c.spec)?;
            let d = lock(&shared)?;
            let mesh = &prep.art.geometry.mesh;
            for row in &mut rows {
                let Some(id) = row["id"].as_str().map(str::to_string) else { continue };
                let selected: Vec<usize> = d.mask(&id).map_or_else(Vec::new, |m| m.iter().enumerate().filter(|(_, w)| **w > 0.0).map(|(i, _)| i).collect());
                let parts: BTreeSet<&str> =
                    selected.iter().filter_map(|&i| mesh.vertex_part.get(i).and_then(|&q| mesh.part_ids.get(usize::from(q))).map(String::as_str)).collect();
                row["vertices"] = json!(selected.len());
                row["parts"] = json!(parts);
                row["bound"] = json!(!selected.is_empty());
            }
            signature["actual"] = json!(prep.articulation.signature);
            issues = diagnostics_json(d.issues());
            diagnostics = d.issues().to_vec();
        }
        let mut summary_json = json!({ "id": c.spec.id, "name": c.spec.name, "elements": kinds_of(&c.spec), "budget": c.spec.budget,
            "spec_hash": c.hash, "revision": c.head.as_str(), "branch": c.branch });
        if let Some(doc) = &c.doc {
            summary_json["document_hash"] = json!(doc_hash(doc)?);
            summary_json["branches"] = branches_json(doc);
            summary_json["active"] = json!(doc.log.active);
        }
        let mut result = json!({ "summary": summary_json, "elements": rows, "diagnostics": diagnostics_json(&diagnostics),
            "issues": issues, "signature": signature, "total": c.spec.elements.len() });
        if p.flag("full") {
            result["spec"] = serde_json::to_value(&c.spec)?;
        }
        Ok(tidy(result))
    })
}

// ------------------------------------------------------------------ deform.revise.*

fn parse_ops(p: &Params) -> Result<Vec<DeformOp>> {
    let raw = match (p.json("ops"), p.str("ops_file")) {
        (Some(v), _) => json_or_path(v, "ops")?,
        (None, Some(path)) => json_or_path(&Value::String(path.to_string()), "ops_file")?,
        (None, None) => {
            return Err(OntogenError::new("command.missing_param", "give `ops` or `ops_file`")
                .subjects(["ops", "ops_file"])
                .hint("[{\"op\": \"add_element\", \"element\": {...}}]"))
        }
    };
    let list = match raw {
        Value::Object(mut m) if m.contains_key("ops") => m.remove("ops").unwrap_or(Value::Null),
        other => other,
    };
    serde_json::from_value(list).map_err(|e| {
        OntogenError::new("deform.revision", format!("`ops` is not a list of deform ops: {e}"))
            .subject("ops")
            .hint("each op is tagged by `op`: add_element, remove_element, set_element, set_selector, set_driver, set_recipe, set_budget, patch, ...")
    })
}

fn author_of(session: &Session, p: &Params) -> Author {
    let kind = match p.str("author_kind") {
        Some("human") => AuthorKind::Human,
        Some("tool") => AuthorKind::Tool,
        _ => AuthorKind::Agent,
    };
    Author { kind, name: p.str("author").map_or_else(|| session.origin.clone(), str::to_string) }
}

fn revision_of(session: &Session, p: &Params, ops: Vec<DeformOp>) -> Result<DeformRevision> {
    let reason = p.str("reason").unwrap_or_default().to_string();
    if reason.trim().is_empty() {
        return Err(OntogenError::new("deform.revision", "a revision needs a reason").subject("reason").hint("say why the change is made"));
    }
    Ok(DeformRevision { author: author_of(session, p), reason, addresses: p.list("addresses").unwrap_or_default(), ops })
}

fn expected_head(p: &Params, doc: &DeformDocument, branch: &str) -> Result<revlog::RevisionId> {
    match p.str("expected_head") {
        Some("root") => Ok(revlog::RevisionId::root()),
        Some(text) => revlog::RevisionId::parse(text).map_err(|e| e.subject("expected_head")),
        None => Ok(head_of(doc, branch)),
    }
}

/// What changed between two specs, by element id.
fn element_diff(before: &DeformSpec, after: &DeformSpec) -> Value {
    let value = |e: &thrum_gen_deform::Element| serde_json::to_value(e).unwrap_or(Value::Null);
    let ids = |s: &DeformSpec| s.elements.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
    let (a, b) = (ids(before), ids(after));
    let added: Vec<&String> = b.iter().filter(|i| !a.contains(i)).collect();
    let removed: Vec<&String> = a.iter().filter(|i| !b.contains(i)).collect();
    let changed: Vec<&String> = b.iter().filter(|i| a.contains(i)).filter(|i| before.element(i).map(value) != after.element(i).map(value)).collect();
    let common_before: Vec<&String> = a.iter().filter(|i| b.contains(i)).collect();
    let common_after: Vec<&String> = b.iter().filter(|i| a.contains(i)).collect();
    json!({ "added": added, "removed": removed, "changed": changed, "reordered": common_before != common_after,
        "budget_changed": before.budget != after.budget, "elements_before": a.len(), "elements_after": b.len() })
}

fn finding_ids(findings: &[DeformFinding]) -> BTreeSet<String> {
    findings.iter().map(|f| f.id.clone()).collect()
}

/// The findings of `spec` over `poses`, for the delta of a revision.
fn spec_findings(s: &mut Session, prep: &Prepared, spec: &DeformSpec, poses: &[NamedPose], ctx: &MeasureContext) -> Result<Vec<DeformFinding>> {
    let shared = deformer_of(s, prep, spec)?;
    let d = lock(&shared)?;
    d.validate_poses(poses, ctx, &[])
}

fn quick_poses(art: &Articulation) -> Vec<NamedPose> {
    quick_pose_set(art)
}

/// The findings delta of a revision: `fixed`, `introduced` and `unchanged` by finding id, over the
/// quick pose set (`quick`) or the poses the revision can move (`preview_revision`).
#[allow(clippy::too_many_arguments)]
fn delta(
    s: &mut Session,
    prep: &Prepared,
    p: &Params,
    doc: &DeformDocument,
    branch: &str,
    expected: &revlog::RevisionId,
    rev: &DeformRevision,
    before: &DeformSpec,
    after: &DeformSpec,
) -> Result<Value> {
    let ctx = MeasureContext { attached: &[], options: bands_of(p, p.bool_or("quick", false) || p.str("scope") == Some("quick"))? };
    if p.bool_or("quick", false) {
        let poses = quick_poses(&prep.articulation);
        let b = spec_findings(s, prep, before, &poses, &ctx)?;
        let a = spec_findings(s, prep, after, &poses, &ctx)?;
        let (ib, ia) = (finding_ids(&b), finding_ids(&a));
        return Ok(json!({
            "fixed": ib.difference(&ia).collect::<Vec<_>>(),
            "introduced": ia.difference(&ib).collect::<Vec<_>>(),
            "unchanged": ib.intersection(&ia).collect::<Vec<_>>(),
            "introduced_findings": a.iter().filter(|f| !ib.contains(&f.id)).collect::<Vec<_>>(),
            "poses": poses.len(), "scope": "quick", "changes": Value::Null,
        }));
    }
    let g = &prep.art.geometry;
    let scope = scope_of(p)?;
    let scope_name = p.str("scope").unwrap_or("affected").to_string();
    let preview = thrum_gen_deform::preview_revision_scoped(doc, &g.mesh, &g.rig, &prep.articulation, branch, Some(expected), rev, &ctx, scope)?;
    Ok(json!({
        "fixed": preview.fixed, "introduced": preview.introduced, "unchanged": preview.unchanged, "poses": preview.poses,
        "changes": preview.changes, "scope": scope_name, "diagnostics": diagnostics_json(&preview.diagnostics),
    }))
}

fn revision_json(doc: &DeformDocument, id: &revlog::RevisionId) -> Value {
    match doc.log.revisions.iter().find(|r| &r.id == id) {
        Some(r) => json!({ "id": r.id.as_str(), "parent": r.parent.as_ref().map(|x| x.as_str()), "seq": r.seq, "author": r.author,
            "reason": r.reason, "addresses": r.addresses, "ops": r.ops.len() }),
        None => Value::Null,
    }
}

/// Check a revision on a copy of the document: the new document, the new head and the specs.
fn try_revision(
    doc: &DeformDocument,
    branch: &str,
    expected: &revlog::RevisionId,
    rev: DeformRevision,
) -> Result<(DeformDocument, revlog::RevisionId, DeformSpec, DeformSpec)> {
    let before = resolve(&doc.base, &doc.log, branch)?;
    let mut next = doc.clone();
    let id = apply_revision(&mut next, branch, Some(expected), rev)?;
    let after = resolve(&next.base, &next.log, branch)?;
    Ok((next, id, before, after))
}

fn revise(session: &mut Session, p: &Params, write: bool) -> Result<Value> {
    with_call_art(session, p, |s| {
        let path = p.need("deform")?;
        if write && p.has("revision") {
            return Err(OntogenError::new("deform.revision", "a revision is appended to a branch head; `revision` is not allowed here").subject("revision"));
        }
        let doc = read_doc(path)?;
        let branch = branch_of(&doc, p)?;
        let expected = expected_head(p, &doc, &branch)?;
        let ops = parse_ops(p)?;
        let rev = revision_of(s, p, ops)?;
        let before_hash = doc_hash(&doc)?;
        let attempt = try_revision(&doc, &branch, &expected, rev.clone());
        let (next, id, before, after) = match attempt {
            Ok(v) => v,
            Err(e) if !write && e.code != "deform.revision_conflict" => {
                return Ok(
                    json!({ "accepted": false, "diagnostics": if e.diagnostics.is_empty() { json!([{ "code": e.code, "message": e.message }]) } else { diagnostics_json(&e.diagnostics) },
                    "error": { "code": e.code, "message": e.message, "subjects": e.subjects, "hint": e.hint }, "written": false }),
                );
            }
            Err(e) => return Err(e),
        };
        let mut result = Map::new();
        result.insert("accepted".into(), json!(true));
        result.insert("diagnostics".into(), diagnostics_json(&validate(&after)));
        result.insert("diff".into(), element_diff(&before, &after));
        result.insert("spec_hash_before".into(), json!(spec_hash(&before)?));
        result.insert("spec_hash".into(), json!(spec_hash(&after)?));
        if p.has("creature") {
            let prep = prepare_data(s, p)?;
            let d = delta(s, &prep, p, &doc, &branch, &expected, &rev, &before, &after)?;
            result.insert("effect".into(), d.clone());
            if let Some(obj) = d.as_object() {
                for key in ["fixed", "introduced", "unchanged", "changes"] {
                    if let Some(v) = obj.get(key) {
                        result.insert(key.into(), v.clone());
                    }
                }
            }
        }
        if !write {
            result.insert("written".into(), json!(false));
            result.insert("branch".into(), json!(branch));
            return Ok(tidy(Value::Object(result)));
        }
        result.insert("revision".into(), revision_json(&next, &id));
        result.insert("head".into(), json!(id.as_str()));
        result.insert("branch".into(), json!(branch));
        write_result(&next, p, Some(&before_hash), result).map(tidy)
    })
}

fn revise_preview(session: &mut Session, p: &Params) -> Result<Value> {
    revise(session, p, false)
}

fn revise_apply(session: &mut Session, p: &Params) -> Result<Value> {
    revise(session, p, true)
}

fn revise_params(write: bool) -> Vec<ParamSpec> {
    let mut v = deform_ref_params(true);
    if write {
        v.retain(|q| q.name != "revision");
    }
    v.extend([
        opt("creature", Ty::Path, "Creature to measure the revision on (a file or handle); without it the revision is only validated and recorded."),
        opt("tick", Ty::U64, "Developmental tick of the creature."),
        def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality of the creature the revision is measured on."),
        def("quick", Ty::Bool, "false", "Measure the quick pose subset only (`single` poses at plus and minus one) and report `fixed`, `introduced` and `unchanged` finding ids over it; without it the poses the revision can change are measured (`docs/deformation.md` section 5.5)."),
        opt("ops", Ty::Json, "The ops: a JSON list (or the path of a JSON file holding it), each tagged by `op` (`docs/motion-api.md` section 10.3)."),
        opt("ops_file", Ty::Path, "A JSON file holding the ops, as `ops`."),
        opt("reason", Ty::Str, "Why the change is made (required)."),
        opt("addresses", Ty::List, "Deform finding ids (`<code>@<part>@<pose>`) the revision responds to."),
        opt("author", Ty::Str, "Author name recorded with the revision (default: the session origin)."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "agent", "Kind of author."),
        opt("expected_head", Ty::Str, "The head the branch must be at (default: the head read at the start of the call); another head fails with `deform.revision_conflict`."),
        opt("bands", Ty::Json, "Metric band overrides (`MetricOptions`)."),
        opt("intersections", Ty::Enum(&["full", "bounded", "off"]), "Self-intersection analysis: `full`, `bounded` (only parts that moved and their neighbours) or `off`; default bounded for `quick`, full otherwise."),
        opt("scope", Ty::Enum(&["quick", "affected", "all"]), "Poses measured: the quick subset, the poses the revision can move (default) or every generated pose."),
        art_param(),
    ]);
    if write {
        v.extend(write_params());
    }
    v
}

// ------------------------------------------------------------------ deform.rollback / log / branches

fn deform_rollback(session: &mut Session, p: &Params) -> Result<Value> {
    let path = p.need("deform")?;
    let doc = read_doc(path)?;
    let branch = branch_of(&doc, p)?;
    let to = revision_id(&doc, p.need("to")?)?;
    let expected = expected_head(p, &doc, &branch)?;
    let reason = p.str("reason").map_or_else(|| format!("roll back to {}", to.as_str()), str::to_string);
    let rev = DeformRevision { author: author_of(session, p), reason, addresses: Vec::new(), ops: vec![DeformOp::Rollback(Rollback { to: to.clone() })] };
    let before_hash = doc_hash(&doc)?;
    let (next, id, before, after) = try_revision(&doc, &branch, &expected, rev)?;
    let restored = spec_at(&next, &branch, &to)?;
    let mut result = Map::new();
    result.insert("accepted".into(), json!(true));
    result.insert("diff".into(), element_diff(&before, &after));
    result.insert("spec_hash_before".into(), json!(spec_hash(&before)?));
    result.insert("spec_hash".into(), json!(spec_hash(&after)?));
    result.insert("revision".into(), revision_json(&next, &id));
    result.insert("head".into(), json!(id.as_str()));
    result.insert("branch".into(), json!(branch));
    result.insert("restored".into(), json!({ "revision": to.as_str(), "matches": spec_hash(&restored)? == spec_hash(&after)? }));
    write_result(&next, p, Some(&before_hash), result)
}

fn deform_log(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let doc = read_doc(p.need("deform")?)?;
        let branch = branch_of(&doc, p)?;
        let chain = effective_chain(&doc.log, &branch, PREFIX)?;
        let chain_ids: Vec<String> = chain.iter().map(|&i| doc.log.revisions[i].id.as_str().to_string()).collect();
        let limit = p.u64("limit").unwrap_or(20) as usize;
        // Revisions of the branch, newest first: walk the parents from its head.
        let mut walk = Vec::new();
        let mut at = doc.log.head(&branch).cloned();
        while let Some(id) = at {
            let Some(r) = doc.log.revisions.iter().find(|r| r.id == id) else { break };
            at = r.parent.clone();
            walk.push(r);
        }
        let total = walk.len();
        let shown: Vec<&thrum_gen_core::Revision<DeformOp>> = walk.into_iter().take(limit).collect();
        let prep = if p.has("creature") { Some(prepare_data(s, p)?) } else { None };
        let ctx = MeasureContext { attached: &[], options: MetricOptions::default() };
        let mut memo: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut rows = Vec::new();
        for r in shown {
            let mut row = json!({ "id": r.id.as_str(), "parent": r.parent.as_ref().map(|x| x.as_str()), "seq": r.seq, "author": r.author,
                "reason": r.reason, "addresses": r.addresses, "ops": r.ops.len(), "effective": chain_ids.contains(&r.id.as_str().to_string()) });
            if let (Some(prep), false) = (&prep, r.addresses.is_empty()) {
                let before = spec_at(&doc, &branch, &r.parent.clone().unwrap_or_else(revlog::RevisionId::root))?;
                let after = spec_at(&doc, &branch, &r.id)?;
                let poses = quick_poses(&prep.articulation);
                let mut ids_of = |spec: &DeformSpec, s: &mut Session| -> Result<BTreeSet<String>> {
                    let key = spec_hash(spec)?;
                    if let Some(v) = memo.get(&key) {
                        return Ok(v.clone());
                    }
                    let v = finding_ids(&spec_findings(s, prep, spec, &poses, &ctx)?);
                    memo.insert(key, v.clone());
                    Ok(v)
                };
                let (ib, ia) = (ids_of(&before, s)?, ids_of(&after, s)?);
                row["addressed"] = json!(r
                    .addresses
                    .iter()
                    .map(|id| {
                        let status = match (ib.contains(id), ia.contains(id)) {
                            (true, false) => "fixed",
                            (true, true) => "unchanged",
                            (false, true) => "introduced",
                            (false, false) => "not_found",
                        };
                        json!({ "id": id, "status": status })
                    })
                    .collect::<Vec<_>>());
            }
            rows.push(row);
        }
        let mut touched: BTreeMap<String, usize> = BTreeMap::new();
        for &i in &chain {
            for op in &doc.log.revisions[i].ops {
                for e in op.elements() {
                    *touched.entry(e).or_insert(0) += 1;
                }
            }
        }
        Ok(tidy(json!({ "revisions": rows, "head": head_of(&doc, &branch).as_str(), "active": doc.log.active, "branch": branch,
            "branches": branches_json(&doc), "effective_chain": chain_ids, "chain_hash": thrum_gen_core::content_hash(&chain_ids)?,
            "touched": touched, "count": total, "truncated": total > limit })))
    })
}

fn branch_rows(doc: &DeformDocument) -> Result<Vec<Value>> {
    let mut names: Vec<&String> = doc.log.heads.keys().collect();
    if names.is_empty() {
        names.push(&doc.log.active);
    }
    names
        .into_iter()
        .map(|name| {
            let head = head_of(doc, name);
            let seq = doc.log.revisions.iter().find(|r| r.id == head).map(|r| r.seq);
            let spec = spec_at(doc, name, &head)?;
            Ok(json!({ "name": name, "head": head.as_str(), "seq": seq, "active": *name == doc.log.active, "hash": spec_hash(&spec)? }))
        })
        .collect()
}

fn branch_create(_session: &mut Session, p: &Params) -> Result<Value> {
    let mut doc = read_doc(p.need("deform")?)?;
    let before = doc_hash(&doc)?;
    let from = match p.str("from") {
        Some(sel) => revision_id(&doc, sel)?,
        None => head_of(&doc, &doc.log.active.clone()),
    };
    let name = p.need("name")?;
    revlog::branch(&mut doc.log, name, &from, PREFIX)?;
    let mut result = Map::new();
    result.insert("branch".into(), json!(name));
    result.insert("from".into(), json!(from.as_str()));
    result.insert("heads".into(), branches_json(&doc));
    result.insert("active".into(), json!(doc.log.active));
    write_result(&doc, p, Some(&before), result)
}

fn branch_adopt(_session: &mut Session, p: &Params) -> Result<Value> {
    let mut doc = read_doc(p.need("deform")?)?;
    let before = doc_hash(&doc)?;
    let previous = doc.log.active.clone();
    revlog::adopt(&mut doc.log, p.need("name")?, PREFIX)?;
    let mut result = Map::new();
    result.insert("active".into(), json!(doc.log.active));
    result.insert("previous".into(), json!(previous));
    result.insert("heads".into(), branches_json(&doc));
    write_result(&doc, p, Some(&before), result)
}

fn branch_list(_session: &mut Session, p: &Params) -> Result<Value> {
    let doc = read_doc(p.need("deform")?)?;
    Ok(json!({ "branches": branch_rows(&doc)?, "active": doc.log.active, "document_hash": doc_hash(&doc)? }))
}

// ------------------------------------------------------------------ pose sets

fn class_name(c: PoseClass) -> String {
    serde_json::to_value(c).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn classes_of(p: &Params) -> Result<Vec<PoseClass>> {
    let Some(names) = p.list("classes") else {
        return Ok(PoseClass::GENERATED.to_vec());
    };
    names
        .iter()
        .map(|n| {
            let class: PoseClass = serde_json::from_value(Value::String(n.clone())).map_err(|_| {
                OntogenError::new("command.invalid_param", format!("unknown pose class `{n}`"))
                    .subject("classes")
                    .hint("single, pair, diagonal, attitude_pair, opposed, face_pair")
            })?;
            if class == PoseClass::Frame {
                return Err(OntogenError::new("command.invalid_param", "`frame` poses come from a performance, which this command does not read")
                    .subject("classes")
                    .hint("name the generated classes: single, pair, diagonal, attitude_pair, opposed, face_pair"));
            }
            Ok(class)
        })
        .collect()
}

/// Whether a pose moves a control the selectors name (ids, or a trailing `*` prefix).
fn pose_selected(pose: &NamedPose, select: &[String]) -> bool {
    pose.state.values.keys().any(|ch| {
        let control = ch.rsplit_once(':').map_or(ch.as_str(), |(c, _)| c);
        select.iter().any(|s| match s.strip_suffix('*') {
            Some(prefix) => control.starts_with(prefix),
            None => control == s,
        })
    })
}

fn generated_poses(art: &Articulation, p: &Params, default_quick: bool) -> Result<Vec<NamedPose>> {
    let mut poses = if p.bool_or("quick", default_quick) { quick_pose_set(art) } else { pose_set(art, &classes_of(p)?) };
    if let Some(select) = p.list("select").filter(|s| !s.is_empty()) {
        poses.retain(|pose| pose_selected(pose, &select));
    }
    Ok(poses)
}

fn deform_poseset(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let prep = prepare(s, p.need("creature")?, p.u64("tick"), super::pose_support::analysis_options())?;
        let poses = generated_poses(&prep.articulation, p, false)?;
        let mut by_class: BTreeMap<String, usize> = BTreeMap::new();
        for pose in &poses {
            *by_class.entry(class_name(pose.class)).or_insert(0) += 1;
        }
        let limit = p.u64("limit").unwrap_or(20) as usize;
        let states = p.flag("states");
        let rows: Vec<Value> = poses
            .iter()
            .take(limit)
            .map(|pose| {
                let mut row = json!({ "name": pose.name, "class": class_name(pose.class), "time_s": pose.time_s });
                if states {
                    row["state"] = json!(pose.state.values);
                }
                row
            })
            .collect();
        Ok(tidy(json!({ "count": poses.len(), "by_class": by_class, "poses": rows, "signature": prep.articulation.signature,
            "truncated": poses.len() > limit, "creature": summary(&prep.doc) })))
    })
}

/// Explicit poses of a `poses` object (name to pose, as `pose.sheet`), as frames.
fn explicit_poses(art: &Articulation, v: &Value) -> Result<Vec<NamedPose>> {
    let Value::Object(m) = v else {
        return Err(OntogenError::new("pose.parse", "`poses` is an object of name to pose").subject("poses").hint("{\"crouch\": {\"attitude:crouch\": 0.6}}"));
    };
    m.iter()
        .map(|(name, pose)| Ok(NamedPose { name: name.clone(), class: PoseClass::Frame, state: resolve_pose(art, pose, false)?.state, time_s: None }))
        .collect()
}

// ------------------------------------------------------------------ deform.validate

fn badness(f: &DeformFinding) -> f32 {
    let (lo, hi) = (f.band[0], f.band[1]);
    if f.value < lo {
        lo - f.value
    } else if f.value > hi {
        f.value - hi
    } else {
        0.0
    }
}

fn worst_first(v: &mut [DeformFinding]) {
    v.sort_by(|a, b| b.severity.cmp(&a.severity).then(badness(b).total_cmp(&badness(a))).then(a.id.cmp(&b.id)));
}

fn severity_name(s: Severity) -> String {
    serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn solve(art: &Articulation, rig: &thrum_gen_core::RigData, state: &ControlState) -> Pose {
    solve_pose(art, rig, state, &Default::default()).pose
}

/// The findings of `poses` on one surface: the runtime surface through `validate_poses`, the
/// reference surface through `measure` and `findings`.
fn find(d: &Deformer, prep: &Prepared, poses: &[NamedPose], ctx: &MeasureContext, reference: bool) -> Result<Vec<DeformFinding>> {
    if !reference {
        return d.validate_poses(poses, ctx, &[]);
    }
    let rig = &prep.art.geometry.rig;
    let mut all = Vec::new();
    for np in poses {
        let pose = solve(&prep.articulation, rig, &np.state);
        let m = d.measure(&d.deform(&pose, &np.state), &pose, ctx);
        all.extend(findings(&m, np, &pose, d.spec(), ctx, &[]));
    }
    Ok(merge_findings(all))
}

fn part_json(m: &thrum_gen_deform::PartMetrics) -> Value {
    json!({ "area_ratio": m.area_ratio, "volume_ratio": m.volume_ratio, "volume_unreliable": m.volume_unreliable,
        "bad_area_share": m.bad_area_share, "inverted": m.inverted, "collapsed": m.collapsed, "triangles": m.triangles, "fit_gap": m.fit_gap })
}

/// Per part: the extremes of area and volume ratio over `poses`, and the poses they occur at.
fn part_summaries(d: &Deformer, prep: &Prepared, poses: &[&NamedPose], ctx: &MeasureContext, reference: bool) -> Value {
    #[derive(Default)]
    struct Range {
        area: Option<(f32, String, f32, String)>,
        volume: Option<(f32, String, f32, String)>,
        inverted: u32,
    }
    fn widen(slot: &mut Option<(f32, String, f32, String)>, v: f32, pose: &str) {
        match slot {
            None => *slot = Some((v, pose.to_string(), v, pose.to_string())),
            Some((lo, lp, hi, hp)) => {
                if v < *lo {
                    (*lo, *lp) = (v, pose.to_string());
                }
                if v > *hi {
                    (*hi, *hp) = (v, pose.to_string());
                }
            }
        }
    }
    let rig = &prep.art.geometry.rig;
    let mut parts: BTreeMap<String, Range> = BTreeMap::new();
    for np in poses {
        let pose = solve(&prep.articulation, rig, &np.state);
        let m: DeformMetrics = if reference { d.measure(&d.deform(&pose, &np.state), &pose, ctx) } else { d.measure_pose(&pose, &np.state, ctx) };
        for (name, pm) in &m.parts {
            let r = parts.entry(name.clone()).or_default();
            widen(&mut r.area, pm.area_ratio, &np.name);
            if let (Some(v), false) = (pm.volume_ratio, pm.volume_unreliable) {
                widen(&mut r.volume, v, &np.name);
            }
            r.inverted = r.inverted.max(pm.inverted);
        }
    }
    let span = |s: &Option<(f32, String, f32, String)>| match s {
        Some((lo, lp, hi, hp)) => json!({ "min": lo, "at_min": lp, "max": hi, "at_max": hp }),
        None => Value::Null,
    };
    json!(parts
        .iter()
        .map(|(k, r)| (k.clone(), json!({ "area_ratio": span(&r.area), "volume_ratio": span(&r.volume), "inverted_max": r.inverted })))
        .collect::<BTreeMap<_, _>>())
}

fn deform_validate(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let c = choose(p)?;
        let prep = prepare_data(s, p)?;
        let reference = p.str("surface") == Some("reference");
        let poses = match p.json("poses") {
            Some(v) => explicit_poses(&prep.articulation, v)?,
            None => generated_poses(&prep.articulation, p, true)?,
        };
        if poses.is_empty() {
            return Err(OntogenError::new("deform.pose_unknown", "the pose set is empty").hint("check `classes` and `select`"));
        }
        let ctx = MeasureContext { attached: &[], options: bands_of(p, p.bool_or("quick", true))? };
        let shared = deformer_of(s, &prep, &c.spec)?;
        let d = lock(&shared)?;
        let mut found = find(&d, &prep, &poses, &ctx, reference)?;
        worst_first(&mut found);
        let limit = p.u64("limit").unwrap_or(DEFAULT_FINDINGS) as usize;
        let mut by_code: BTreeMap<String, usize> = BTreeMap::new();
        let mut by_severity: BTreeMap<String, usize> = BTreeMap::new();
        for f in &found {
            *by_code.entry(f.code.clone()).or_insert(0) += 1;
            *by_severity.entry(severity_name(f.severity)).or_insert(0) += 1;
        }
        // The worst finding of each validator, and the poses the per-part summaries are measured over.
        let mut worst_per_code: Vec<Value> = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for f in &found {
            if seen.insert(f.code.as_str()) {
                worst_per_code.push(json!({ "code": f.code, "part": f.part, "pose": f.pose, "value": f.value, "band": f.band,
                    "severity": severity_name(f.severity), "findings": by_code[&f.code] }));
            }
        }
        let mut names: Vec<&str> = Vec::new();
        for f in &found {
            if !names.contains(&f.pose.as_str()) && names.len() < SUMMARY_POSES {
                names.push(&f.pose);
            }
        }
        let mut summary_poses: Vec<&NamedPose> = names.iter().filter_map(|n| poses.iter().find(|q| q.name == *n)).collect();
        if summary_poses.is_empty() {
            summary_poses = poses.iter().take(SUMMARY_POSES).collect();
        }
        let parts = part_summaries(&d, &prep, &summary_poses, &ctx, reference);
        let valid = !found.iter().any(|f| f.severity == Severity::Error);
        let total = found.len();
        let mut shown: Vec<Value> = found.iter().take(limit).map(|f| serde_json::to_value(f).unwrap_or(Value::Null)).collect();
        shown.shrink_to_fit();
        let fit = if c.spec.elements.iter().any(|e| e.spec.kind() == "corrective") && !reference {
            json!({ "reports": d.fit_reports()?, "budget": d.budget_report()? })
        } else {
            Value::Null
        };
        let mut result = json!({ "valid": valid, "findings": shown, "total": total, "truncated": total > limit,
            "counts": { "by_severity": by_severity, "by_code": by_code }, "pose_count": poses.len(), "surface": if reference { "reference" } else { "runtime" },
            "worst_per_validator": worst_per_code, "parts": parts, "parts_measured_over": summary_poses.iter().map(|q| q.name.clone()).collect::<Vec<_>>(),
            "bands": ctx.options, "diagnostics": diagnostics_json(d.issues()), "fit": fit, "signature": prep.articulation.signature,
            "spec_hash": c.hash, "creature": summary(&prep.doc) });
        if let Some(out) = p.str("out") {
            ensure_parent(Path::new(out))?;
            write_atomic(Path::new(out), &serde_json::to_vec_pretty(&found)?)?;
            result["files"] = json!([out]);
        }
        Ok(tidy(result))
    })
}

// ------------------------------------------------------------------ deform.fit

fn deform_fit(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let c = choose(p)?;
        let prep = prepare_data(s, p)?;
        let shared = deformer_of(s, &prep, &c.spec)?;
        let d = lock(&shared)?;
        let only = p.list("element");
        let reports: Vec<_> = d.fit_reports()?.into_iter().filter(|r| only.as_ref().is_none_or(|e| e.contains(&r.corrective))).collect();
        let targets: Vec<Value> = d
            .corrective_targets()?
            .iter()
            .map(|t| {
                let max = t.d_pos.iter().map(|v| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()).fold(0.0f32, f32::max);
                json!({ "name": t.name, "vertices": t.indices.len(), "max_delta_m": max })
            })
            .collect();
        let result = json!({ "reports": reports, "targets": targets, "budget": d.budget_report()?, "findings": d.fit_findings()?,
            "diagnostics": diagnostics_json(d.issues()), "spec_hash": c.hash, "signature": prep.articulation.signature });
        if let Some(out) = p.str("out") {
            ensure_parent(Path::new(out))?;
            write_atomic(Path::new(out), &serde_json::to_vec_pretty(&result)?)?;
        }
        Ok(tidy(result))
    })
}

// ------------------------------------------------------------------ deform.inspect

/// A pose named in the pose set, or written as an expression or an object.
fn inspect_pose(art: &Articulation, v: &Value) -> Result<NamedPose> {
    if let Value::String(text) = v {
        let mut all = quick_pose_set(art);
        all.extend(pose_set(art, &PoseClass::GENERATED));
        if let Some(found) = all.into_iter().find(|q| q.name == *text) {
            return Ok(found);
        }
    }
    let spec = resolve_pose(art, v, false).map_err(|e| {
        if e.code == "pose.unknown_channel" || e.code == "pose.parse" {
            OntogenError::new("deform.pose_unknown", format!("`{v}` is neither a pose of the pose set nor a pose: {}", e.message)).subject("pose")
        } else {
            e
        }
    })?;
    let name = match v {
        Value::String(t) => t.clone(),
        _ => thrum_gen_deform::state_name(&spec.state),
    };
    Ok(NamedPose { name, class: PoseClass::Frame, state: spec.state, time_s: None })
}

fn tile_legend(image: &mut thrum_gen_core::TextureImage, range: &HeatRange, name: &str) {
    let (w, h) = (i64::from(image.width), i64::from(image.height));
    let y0 = h - 30;
    fill_rect(image, 0, y0 - 12, w, h, [20, 22, 26, 215]);
    let span = (w - 16).max(1);
    for x in 0..span {
        let c = heat_color(x as f32 / span as f32);
        fill_rect(image, 8 + x, y0, 9 + x, y0 + 8, [(c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, 255]);
    }
    let fmt = |v: f32| if v.abs() >= 0.1 || v == 0.0 { format!("{v:.2}") } else { format!("{v:.3}") };
    let (lo, mid, hi) = (fmt(range.lo), fmt(range.mid), fmt(range.hi));
    let ink = [235, 235, 235, 255];
    draw_text(image, 8, y0 + 11, &lo, 1, ink);
    draw_text(image, w / 2 - i64::from(text_width(&mid, 1)) / 2, y0 + 11, &mid, 1, ink);
    draw_text(image, w - 8 - i64::from(text_width(&hi, 1)), y0 + 11, &hi, 1, ink);
    draw_text(image, 8, y0 - 10, name, 1, ink);
}

/// One side of an inspection: a deformer, its measurements at the pose and its reference surface.
struct Side {
    runtime: DeformMetrics,
    reference: DeformedSurface,
    reference_metrics: DeformMetrics,
    hash: String,
}

fn measure_side(d: &Deformer, hash: &str, pose: &Pose, state: &ControlState, ctx: &MeasureContext) -> Side {
    let reference = d.deform(pose, state);
    Side { runtime: d.measure_pose(pose, state, ctx), reference_metrics: d.measure(&reference, pose, ctx), reference, hash: hash.to_string() }
}

#[derive(Clone, Copy)]
enum Scalar {
    AreaRatio,
    EdgeStretch,
    Displacement,
}

impl Scalar {
    fn name(self) -> &'static str {
        match self {
            Scalar::AreaRatio => "area_ratio",
            Scalar::EdgeStretch => "edge_stretch",
            Scalar::Displacement => "displacement_from_lbs",
        }
    }
    fn range(self) -> HeatRange {
        match self {
            Scalar::AreaRatio => HeatRange { lo: 0.5, mid: 1.0, hi: 1.5 },
            Scalar::EdgeStretch => HeatRange { lo: 0.5, mid: 1.0, hi: 2.0 },
            Scalar::Displacement => HeatRange { lo: -0.01, mid: 0.0, hi: 0.05 },
        }
    }
    fn values(self, side: &Side) -> Vec<f32> {
        match self {
            Scalar::AreaRatio => side.runtime.vertex.area_ratio.clone(),
            Scalar::EdgeStretch => side.runtime.vertex.edge_stretch.clone(),
            // How far the reference surface sits from linear blending.
            Scalar::Displacement => side.reference_metrics.vertex.displacement_from_lbs.clone(),
        }
    }
}

fn deform_inspect(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let images = p.bool_or("images", true);
        let out = p.str("out");
        if images && out.is_none() {
            return Err(OntogenError::new("command.missing_param", "`out` is required unless `images` is false")
                .subject("out")
                .hint("pass `out` with a PNG path, or `images: false` for the table and findings only"));
        }
        let c = choose(p)?;
        let doc = super::pose_support::load(s, p.need("creature")?, p.u64("tick"))?;
        let mut opts = render_options(p, &doc)?;
        // Data-only calls synthesize like the data commands do; images need the drawn quality and texture.
        let synth = if images { SynthOptions::new(opts.quality, opts.texture_size).with_levels(opts.levels) } else { data_options(p) };
        let prep = prepare_doc(s, doc, synth)?;
        let art = prep.articulation.clone();
        let named = inspect_pose(&art, p.json("pose").unwrap_or(&Value::Null))?;
        let pose = solve(&art, &prep.art.geometry.rig, &named.state);
        let ctx = MeasureContext { attached: &[], options: bands_of(p, true)? };

        let cur = deformer_of(s, &prep, &c.spec)?;
        // The spec to compare with, when it differs from the current one.
        let mut other: Option<(SharedDeformer, String, String)> = None;
        if let Some(sel) = p.str("compare_to") {
            let Some(doc) = &c.doc else {
                return Err(OntogenError::new("command.invalid_param", "`compare_to` needs a `deform` document").subject("compare_to"));
            };
            let id = revision_id(doc, sel)?;
            let spec = spec_at(doc, &c.branch, &id)?;
            let hash = spec_hash(&spec)?;
            if hash != c.hash {
                other = Some((deformer_of(s, &prep, &spec)?, hash, sel.to_string()));
            }
        }
        let g_cur = lock(&cur)?;
        let g_other = match &other {
            Some((shared, _, _)) => Some(lock(shared)?),
            None => None,
        };
        let side_cur = measure_side(&g_cur, &c.hash, &pose, &named.state, &ctx);
        let side_other = match (&g_other, &other) {
            (Some(g), Some((_, hash, _))) => Some(measure_side(g, hash, &pose, &named.state, &ctx)),
            _ => None,
        };
        let found = g_cur.validate_poses(std::slice::from_ref(&named), &ctx, &[])?;
        let table: BTreeMap<String, Value> = side_cur.runtime.parts.iter().map(|(k, v)| (k.clone(), part_json(v))).collect();

        let heat_info: Vec<Value> = [Scalar::AreaRatio, Scalar::EdgeStretch, Scalar::Displacement]
            .iter()
            .map(|k| json!({ "scalar": k.name(), "lo": k.range().lo, "mid": k.range().mid, "hi": k.range().hi }))
            .collect();
        let mut result = json!({
            "pose": { "name": named.name, "class": class_name(named.class), "state": named.state.values, "pose_hash": thrum_gen_core::content_hash(&pose)? },
            "metrics": table, "findings": found, "spec_hash": c.hash, "creature": summary(&prep.doc),
            "heat": heat_info,
        });
        if let (Some(o), Some((_, hash, sel))) = (&side_other, &other) {
            let rows: BTreeMap<String, Value> = o.runtime.parts.iter().map(|(k, v)| (k.clone(), part_json(v))).collect();
            let g = g_other.as_deref();
            let other_found = match g {
                Some(g) => g.validate_poses(std::slice::from_ref(&named), &ctx, &[])?,
                None => Vec::new(),
            };
            let (ib, ia): (BTreeSet<String>, BTreeSet<String>) = (finding_ids(&other_found), finding_ids(&found));
            result["compare"] = json!({ "to": sel, "spec_hash": hash, "metrics": rows,
                "fixed": ib.difference(&ia).collect::<Vec<_>>(), "introduced": ia.difference(&ib).collect::<Vec<_>>(),
                "findings_before": other_found.len(), "findings_after": found.len() });
        } else if p.has("compare_to") {
            result["compare"] = json!({ "to": p.str("compare_to"), "identical": true });
        }

        if let (true, Some(out)) = (images, out) {
            let views = views_of(p)?;
            let tile = p.ranged("size", 64, 2048)?.unwrap_or(512) as u32;
            let landmarks = thrum_gen_rig::landmark_positions(&art, &prep.art.geometry.rig, &pose);
            let bounds = frame_bounds(&prep.art, [&landmarks]);
            let mut rows: Vec<(String, TileSource)> = Vec::new();
            if let Some(o) = &side_other {
                let _ = o;
                rows.push(("beauty: before".into(), TileSource::beauty(false, true)));
                rows.push(("beauty: after".into(), TileSource::beauty(false, false)));
                rows.push(("heat: area_ratio before".into(), TileSource::heat(Scalar::AreaRatio, true)));
                rows.push(("heat: area_ratio after".into(), TileSource::heat(Scalar::AreaRatio, false)));
                rows.push(("heat: displacement_from_lbs before".into(), TileSource::heat(Scalar::Displacement, true)));
                rows.push(("heat: displacement_from_lbs after".into(), TileSource::heat(Scalar::Displacement, false)));
            } else {
                rows.push(("beauty (runtime)".into(), TileSource::beauty(false, false)));
                rows.push(("heat: area_ratio".into(), TileSource::heat(Scalar::AreaRatio, false)));
                rows.push(("heat: edge_stretch".into(), TileSource::heat(Scalar::EdgeStretch, false)));
                rows.push(("heat: displacement_from_lbs".into(), TileSource::heat(Scalar::Displacement, false)));
                if p.flag("reference") {
                    rows.push(("beauty (reference)".into(), TileSource::beauty(true, false)));
                }
            }
            let mut tiles = Vec::new();
            for (label, source) in &rows {
                let (deformer, side, key): (&Deformer, &Side, &str) = match (source.before, &g_other, &side_other) {
                    (true, Some(g), Some(o)) => (g, o, &o.hash),
                    _ => (&g_cur, &side_cur, &side_cur.hash),
                };
                for (view_name, view) in &views {
                    let mut o = opts.clone();
                    o.camera = preset_for(&opts.camera, *view);
                    (o.width, o.height) = (tile, tile);
                    let mut draw = DeformDraw::runtime(deformer, key, &named.state);
                    match source.heat {
                        Some(scalar) => {
                            o.pass = RenderPassKind::Heat;
                            o.fur = false;
                            draw.scalars = scalar.values(side);
                            draw.heat = scalar.range();
                            if matches!(scalar, Scalar::Displacement) {
                                draw.surface = Some(side.reference.clone());
                            }
                        }
                        None => {
                            o.pass = RenderPassKind::Beauty;
                            if source.reference {
                                draw.surface = Some(side.reference.clone());
                            }
                        }
                    }
                    let mut image = render_posed(s, &prep.art, &art, &pose, IDENTITY, &o, Some(bounds), Some(&draw))?;
                    let width = view_name.chars().count() as i64 * 6 + 4;
                    fill_rect(&mut image, 2, 2, 2 + width, 12, [20, 22, 26, 200]);
                    draw_text(&mut image, 4, 4, view_name, 1, [235, 235, 235, 255]);
                    if let Some(scalar) = source.heat {
                        tile_legend(&mut image, &scalar.range(), scalar.name());
                    }
                    tiles.push(Tile { image, label: label.clone() });
                }
            }
            opts.width = tile;
            let title = format!(
                "{} seed {} tick {}  {}  {}",
                prep.doc.species.id,
                prep.doc.seed,
                prep.doc.development.tick,
                named.name,
                &c.hash[..c.hash.len().min(12)]
            );
            let sheet = contact_sheet(&tiles, views.len() as u32, &title)?;
            ensure_parent(Path::new(out))?;
            let hash = save_png(&sheet, Path::new(out))?;
            let numbers = json!({ "rows": rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>(), "views": views.len(), "tile_size": tile });
            result["images"] =
                json!([manifest_image(out, &hash, json!(views.iter().map(|v| &v.0).collect::<Vec<_>>()), "deform.inspect", &opts.overlays, numbers)]);
            result["out"] = json!(out);
            result["png_hash"] = json!(hash);
            result["width"] = json!(sheet.width);
            result["height"] = json!(sheet.height);
            result["title"] = json!(title);
            result["legend"] = json!("each heat tile carries its own colour strip: cool end, neutral, warm end");
            result["camera"] = camera_json(&opts.camera);
        }
        Ok(tidy(result))
    })
}

/// What one row of an inspection sheet draws.
struct TileSource {
    heat: Option<Scalar>,
    reference: bool,
    before: bool,
}

impl TileSource {
    fn beauty(reference: bool, before: bool) -> TileSource {
        TileSource { heat: None, reference, before }
    }
    fn heat(scalar: Scalar, before: bool) -> TileSource {
        TileSource { heat: Some(scalar), reference: false, before }
    }
}

// ------------------------------------------------------------------ registry

fn creature_params() -> Vec<ParamSpec> {
    vec![
        creature_param(),
        opt("tick", Ty::U64, "Developmental tick of the creature."),
        def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality the surface is built and measured at."),
        art_param(),
    ]
}

pub fn specs() -> Vec<CommandSpec> {
    let mut new_params = vec![
        req("id", Ty::Str, "Slug of the spec: `[a-z][a-z0-9_.-]*`."),
        opt("name", Ty::Str, "Name (default: the id)."),
        opt("elements", Ty::Json, "A first list of elements (or the path of a JSON file holding it)."),
        opt("budget", Ty::Json, "`{max_targets, max_active, max_delta_vertices}`: 64, 16, 0 (no limit)."),
        opt("creature", Ty::Path, "Bind selectors against this creature and report the diagnostics (`deform.unbound`, ...)."),
        opt("tick", Ty::U64, "Developmental tick of the creature."),
        def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality of the creature."),
        def("bind", Ty::Bool, "false", "With `creature`: record its articulation signature in the spec."),
        art_param(),
    ];
    new_params.extend(write_params().into_iter().filter(|q| q.name != "out"));
    new_params.push(opt("out", Ty::Path, "The `*.deform.json` file to create (required unless `dry`)."));

    let mut recommend_params = creature_params();
    recommend_params.extend([
        opt("id", Ty::Str, "Slug of the spec; default `auto`."),
        opt("name", Ty::Str, "Name."),
        def("bind", Ty::Bool, "true", "Record the body's articulation signature in the spec."),
    ]);
    recommend_params.extend(write_params().into_iter().filter(|q| q.name != "out"));
    recommend_params.push(opt("out", Ty::Path, "The `*.deform.json` file to create (required unless `dry`)."));

    let mut show_params = deform_ref_params(true);
    show_params.extend([
        opt("creature", Ty::Path, "Bind the spec to this creature: what each element selects (`vertices`, `parts`), the build issues and the signature."),
        opt("tick", Ty::U64, "Developmental tick of the creature."),
        def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality of the creature."),
        opt("element", Ty::Str, "One element in full."),
        def("full", Ty::Bool, "false", "Add the whole resolved spec."),
        art_param(),
    ]);

    let mut rollback_params = deform_ref_params(true);
    rollback_params.retain(|q| q.name == "deform" || q.name == "branch");
    rollback_params.extend([
        req("to", Ty::Str, "An earlier revision of the branch: a revision id, a branch name or `root`."),
        opt("reason", Ty::Str, "Why (default: `roll back to <id>`)."),
        opt("author", Ty::Str, "Author name (default: the session origin)."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "agent", "Kind of author."),
        opt("expected_head", Ty::Str, "The head the branch must be at (default: the head read at the start of the call)."),
    ]);
    rollback_params.extend(write_params());

    let mut log_params = deform_ref_params(true);
    log_params.retain(|q| q.name == "deform" || q.name == "branch");
    log_params.extend([
        def("limit", Ty::U64, "20", "Most recent revisions listed."),
        opt("creature", Ty::Path, "Enables the finding statuses of `addresses` (validated over the quick pose set at each revision)."),
        opt("tick", Ty::U64, "Developmental tick of the creature."),
        def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality of the creature."),
        art_param(),
    ]);

    let mut branch_create_params = vec![
        req("deform", Ty::Path, "Deform document."),
        req("name", Ty::Str, "Branch name: lowercase letters, digits and `_ . - /`."),
        opt("from", Ty::Str, "Revision id, branch name or `root` to branch from (default: the head of the active branch)."),
    ];
    branch_create_params.extend(write_params());
    let mut branch_adopt_params = vec![req("deform", Ty::Path, "Deform document."), req("name", Ty::Str, "Branch to make active.")];
    branch_adopt_params.extend(write_params());

    let mut poseset_params = creature_params();
    poseset_params.extend([
        opt("classes", Ty::List, "Pose classes: single, pair, diagonal, attitude_pair, opposed, face_pair (default: all of them)."),
        def("quick", Ty::Bool, "false", "The quick subset (`single` poses at plus and minus one) instead of `classes`."),
        opt("select", Ty::List, "Keep the poses that move these controls (ids, or a prefix ending in `*`)."),
        def("limit", Ty::U64, "20", "Most poses listed; `count` and `by_class` are of the whole set."),
        def("states", Ty::Bool, "false", "Include each pose's control state."),
    ]);

    let mut validate_params = deform_ref_params(false);
    validate_params.retain(|q| q.name != "revision");
    validate_params.push(opt("revision", Ty::Str, "A revision id, a branch name or `root`: the spec as it was there."));
    validate_params.extend(creature_params());
    validate_params.extend([
        opt("classes", Ty::List, "Pose classes of the set (default: all generated)."),
        def("quick", Ty::Bool, "true", "The quick pose subset; `false` measures the whole set of `classes`."),
        opt("select", Ty::List, "Keep the poses that move these controls (ids, or a prefix ending in `*`)."),
        opt("poses", Ty::Json, "Explicit poses instead of the set: an object of name to pose, as `pose.sheet`."),
        def("surface", Ty::Enum(&["runtime", "reference"]), "runtime", "Which surface is measured (`reference` skips the fit and `deform.fit_gap`)."),
        def("limit", Ty::U64, "10", "Findings listed, worst first."),
        opt("bands", Ty::Json, "Metric band overrides (`MetricOptions`), echoed in the result."),
        opt(
            "intersections",
            Ty::Enum(&["full", "bounded", "off"]),
            "Self-intersection analysis; default bounded for the quick pose subset and full otherwise.",
        ),
        opt("out", Ty::Path, "Write every finding as JSON."),
    ]);

    let mut fit_params = deform_ref_params(false);
    fit_params.retain(|q| q.name != "revision");
    fit_params.push(opt("revision", Ty::Str, "A revision id, a branch name or `root`: the spec as it was there."));
    fit_params.extend(creature_params());
    fit_params.extend([opt("element", Ty::List, "Report only these correctives."), opt("out", Ty::Path, "Write the reports JSON.")]);

    let mut inspect_params = deform_ref_params(false);
    inspect_params.extend(creature_params());
    inspect_params.extend([
        req("pose", Ty::Json, "A pose-set name, a pose expression (`channel=value&...`) or a pose object."),
        opt("compare_to", Ty::Str, "A branch name, revision id or `root` of the same document: draws before and after."),
        def("reference", Ty::Bool, "false", "Add a row drawing the reference surface."),
        def("views", Ty::List, "three-quarter,side", "Views: front, side, rear, three-quarter, rear-three-quarter, top."),
        def("size", Ty::U64, "512", "Tile edge in pixels, 64..2048."),
        def("lighting", Ty::Enum(&["studio", "soft", "dramatic", "flat"]), "flat", "Lighting of the beauty rows."),
        def("zoom", Ty::F64, "1.25", "Framing zoom of the preset views."),
        def("clay", Ty::Bool, "false", "Plain grey clay in the beauty rows."),
        def("fur", Ty::Bool, "false", "Render-time fur in the beauty rows."),
        def("texture_size", Ty::U64, "512", "Baked texture size (16..4096)."),
        super::render_cmds::levels_param(),
        opt("overlays", Ty::List, "Overlays: ground, grid, shadows, wireframe, skeleton, joint_axes, normals, contacts."),
        opt("bands", Ty::Json, "Metric band overrides (`MetricOptions`)."),
        def("images", Ty::Bool, "true", "`false` returns the table and findings and draws nothing (no GPU needed)."),
        opt("out", Ty::Path, "Sheet PNG to write. Required unless `images` is false."),
    ]);
    inspect_params.retain(|q| q.name != "quality");
    inspect_params.push(def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality the surface is built, measured and drawn at."));

    vec![
        CommandSpec::new(
            "deform.new",
            "Create a deform document, empty or with a first list of elements.",
            new_params,
            "`deform` ({id, name, document_hash}), `diagnostics`, `out`, `written`, `hash_after`, `document_hash`.",
            deform_new,
        )
        .stateful(),
        CommandSpec::new(
            "deform.recommend",
            "Write a deform document whose base is the recommended spec for the body: weight smoothing and correctives chosen from its chains, limbs and joints.",
            recommend_params,
            "`deform` ({id, name, document_hash, elements, kinds}), `diagnostics`, `out`, `written`, `hash_after`, `document_hash`.",
            deform_recommend,
        )
        .stateful(),
        CommandSpec::new(
            "deform.show",
            "The resolved spec at a branch or revision and, with a creature, what each element selects (vertex counts, parts), the build issues and the signature.",
            show_params,
            "`summary` (id, spec_hash, revision, branch, branches, elements by kind, budget), `elements` ([{id, kind, note, select_summary, vertices, parts, bound}]), `diagnostics`, `issues`, `signature` ({authored, actual}), `total`, `spec` with `full`.",
            deform_show,
        ),
        CommandSpec::new(
            "deform.revise.preview",
            "Check a revision on a copy and report the diff, and with a creature the findings it fixes and introduces over the poses it can change (or the quick subset). Nothing is written.",
            revise_params(false),
            "`accepted`; rejected: `diagnostics`, `error`; accepted: `diff`, `spec_hash_before`, `spec_hash`, `fixed`, `introduced`, `unchanged` (quick only), `changes`, `effect`, `written: false`.",
            revise_preview,
        ),
        CommandSpec::new(
            "deform.revise.apply",
            "Append a revision to a branch and write the document; a rejected revision writes nothing. Takes the parameters of `deform.revise.preview`.",
            revise_params(true),
            "As `deform.revise.preview` accepted, plus `revision` ({id, parent, seq, author, reason, addresses, ops}), `head`, `out`, `written`, `hash_before`, `hash_after`, `document_hash`.",
            revise_apply,
        )
        .stateful(),
        CommandSpec::new(
            "deform.rollback",
            "Append a revision that restores an earlier revision of the branch.",
            rollback_params,
            "As `deform.revise.apply`, plus `restored` ({revision, matches}).",
            deform_rollback,
        )
        .stateful(),
        CommandSpec::new(
            "deform.log",
            "A branch's revisions, newest first, with their authors, reasons and the findings they address.",
            log_params,
            "`revisions` ([{id, parent, seq, author, reason, addresses, ops, effective, addressed}]), `head`, `active`, `branches`, `effective_chain`, `chain_hash`, `touched`, `count`, `truncated`.",
            deform_log,
        ),
        CommandSpec::new(
            "deform.branch.create",
            "Add a branch at a revision (default: the head of the active branch).",
            branch_create_params,
            "`branch`, `from`, `heads`, `active`, `out`, `written`, `hash_before`, `hash_after`.",
            branch_create,
        )
        .stateful(),
        CommandSpec::new(
            "deform.branch.adopt",
            "Make a branch the active one.",
            branch_adopt_params,
            "`active`, `previous`, `heads`, `out`, `written`, `hash_before`, `hash_after`.",
            branch_adopt,
        )
        .stateful(),
        CommandSpec::new(
            "deform.branch.list",
            "The branches of a document with their heads and the hash of the spec at each head.",
            vec![req("deform", Ty::Path, "Deform document.")],
            "`branches` ([{name, head, seq, active, hash}]), `active`, `document_hash`.",
            branch_list,
        ),
        CommandSpec::new(
            "deform.poseset",
            "The generated pose set the validation runs over: counts per class and the poses.",
            poseset_params,
            "`count`, `by_class`, `poses` ([{name, class, time_s, state?}]), `truncated`, `signature`.",
            deform_poseset,
        ),
        CommandSpec::new(
            "deform.validate",
            "Measure a pose set on the runtime (or reference) surface and report findings, worst first: one per validator and part with the worst pose, suggested ops, per-part metric ranges and the worst finding of each validator.",
            validate_params,
            "`valid`, `findings`, `total`, `truncated`, `counts`, `pose_count`, `surface`, `worst_per_validator`, `parts`, `parts_measured_over`, `bands`, `diagnostics`, `fit`, `signature`, `spec_hash`, `files`.",
            deform_validate,
        ),
        CommandSpec::new(
            "deform.fit",
            "Fit the correctives and report the residual against the reference at each sample, the corrective targets and the budget's merge and prune.",
            fit_params,
            "`reports`, `targets` ([{name, vertices, max_delta_m}]), `budget`, `findings`, `diagnostics`, `spec_hash`.",
            deform_fit,
        ),
        CommandSpec::new(
            "deform.inspect",
            "The surface at one pose as a diagnostic sheet: beauty (runtime), heat maps of area ratio, edge stretch and displacement from linear blending, each with its colour strip; with `compare_to` a before and after. Returns the part metric table and the findings of the pose.",
            inspect_params,
            "`pose`, `metrics` ({part: {area_ratio, volume_ratio, volume_unreliable, inverted, collapsed, triangles, bad_area_share, fit_gap}}), `findings`, `heat`, `compare`, `images`, `out`, `png_hash`, `width`, `height`, `title`.",
            deform_inspect,
        )
        .gpu(),
    ]
}
