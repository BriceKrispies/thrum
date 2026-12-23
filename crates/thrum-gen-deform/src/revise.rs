//! Revisions (section 17): ops, their application, `resolve`, apply and preview with an expected
//! head, and the atomic document write.

use crate::deformer::Deformer;
use crate::metrics::{DeformMetrics, MeasureContext};
use crate::poseset::{pose_set, quick_pose_set, NamedPose, PoseClass};
use crate::spec::*;
use crate::validate::{validate, validate_document};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::Path;
use thrum_gen_core::revlog::{append, document_content_hash, effective_chain, NewRevision};
use thrum_gen_core::{Author, Diagnostic, MeshData, OntogenError, Result, RevisionId, RevisionOp, RigData, Severity};
use thrum_gen_rig::Articulation;

const PREFIX: &str = "deform.";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DeformOp {
    AddElement(AddElement),
    RemoveElement(RemoveElement),
    SetElement(SetElement),
    MoveElement(MoveElement),
    SetSelector(SetSelector),
    SetDriver(SetDriver),
    SetRecipe(SetRecipe),
    SetFitSamples(SetFitSamples),
    AddSculpt(AddSculpt),
    SetSculpt(SetSculpt),
    RemoveSculpt(RemoveSculpt),
    SetBudget(SetBudget),
    Rollback(Rollback),
    Patch(Patch),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddElement {
    pub element: Element,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveElement {
    pub element: String,
}
/// Replaces the named fields of the element's `spec`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetElement {
    pub element: String,
    pub set: Map<String, Value>,
}
/// Moves the element before another; without `before`, to the end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveElement {
    pub element: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSelector {
    pub element: String,
    pub select: Selector,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetDriver {
    pub element: String,
    pub driver: Driver,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetRecipe {
    pub element: String,
    pub recipe: Recipe,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetFitSamples {
    pub element: String,
    pub samples: Vec<Sample>,
}
/// The operation travels as `sculpt`, since `op` is the tag of every revision operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddSculpt {
    pub element: String,
    pub sculpt: SculptOp,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSculpt {
    pub element: String,
    pub op_id: String,
    pub set: Map<String, Value>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveSculpt {
    pub element: String,
    pub op_id: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetBudget {
    pub budget: Budget,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rollback {
    pub to: RevisionId,
}
/// JSON pointer into the spec; the result must validate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub path: String,
    pub value: Value,
}

impl RevisionOp for DeformOp {
    fn rollback_target(&self) -> Option<&RevisionId> {
        match self {
            DeformOp::Rollback(r) => Some(&r.to),
            _ => None,
        }
    }
}

impl DeformOp {
    /// The element ids the op names.
    pub fn elements(&self) -> Vec<String> {
        match self {
            DeformOp::AddElement(o) => vec![o.element.id.clone()],
            DeformOp::RemoveElement(o) => vec![o.element.clone()],
            DeformOp::SetElement(o) => vec![o.element.clone()],
            DeformOp::MoveElement(o) => vec![o.element.clone()],
            DeformOp::SetSelector(o) => vec![o.element.clone()],
            DeformOp::SetDriver(o) => vec![o.element.clone()],
            DeformOp::SetRecipe(o) => vec![o.element.clone()],
            DeformOp::SetFitSamples(o) => vec![o.element.clone()],
            DeformOp::AddSculpt(o) => vec![o.element.clone()],
            DeformOp::SetSculpt(o) => vec![o.element.clone()],
            DeformOp::RemoveSculpt(o) => vec![o.element.clone()],
            DeformOp::SetBudget(_) | DeformOp::Rollback(_) | DeformOp::Patch(_) => Vec::new(),
        }
    }
}

fn rev_err(msg: impl Into<String>, subject: &str) -> OntogenError {
    OntogenError::new("deform.revision", msg).subject(subject.to_string())
}

fn index(spec: &DeformSpec, id: &str) -> Result<usize> {
    spec.elements.iter().position(|e| e.id == id).ok_or_else(|| rev_err(format!("no element `{id}`"), id))
}

fn merge_fields<T: Serialize + for<'de> Deserialize<'de>>(target: &T, set: &Map<String, Value>, subject: &str) -> Result<T> {
    let mut v = serde_json::to_value(target)?;
    let Some(obj) = v.as_object_mut() else {
        return Err(rev_err("the target is not an object", subject));
    };
    for (k, x) in set {
        if k == "kind" || k == "id" {
            return Err(rev_err(format!("`{k}` cannot be set; replace the element instead"), subject));
        }
        obj.insert(k.clone(), x.clone());
    }
    serde_json::from_value(v).map_err(|e| rev_err(format!("the result does not parse: {e}"), subject))
}

fn sculpt_ops<'a>(spec: &'a mut DeformSpec, element: &str) -> Result<&'a mut Vec<SculptOp>> {
    let i = index(spec, element)?;
    match &mut spec.elements[i].spec {
        ElementSpec::Corrective(CorrectiveSpec { recipe: Recipe::Sculpt(s), .. }) => Ok(&mut s.ops),
        _ => Err(rev_err(format!("`{element}` is not a sculpt corrective"), element)),
    }
}

fn corrective<'a>(spec: &'a mut DeformSpec, element: &str) -> Result<&'a mut CorrectiveSpec> {
    let i = index(spec, element)?;
    match &mut spec.elements[i].spec {
        ElementSpec::Corrective(c) => Ok(c),
        _ => Err(rev_err(format!("`{element}` is not a corrective"), element)),
    }
}

/// Apply one primitive op to a spec. A rollback changes nothing here: `resolve` follows it.
pub fn apply_op(spec: &DeformSpec, op: &DeformOp) -> Result<DeformSpec> {
    let mut s = spec.clone();
    match op {
        DeformOp::AddElement(o) => {
            if s.element(&o.element.id).is_some() {
                return Err(rev_err(format!("element `{}` already exists", o.element.id), &o.element.id));
            }
            s.elements.push(o.element.clone());
        }
        DeformOp::RemoveElement(o) => {
            let i = index(&s, &o.element)?;
            s.elements.remove(i);
        }
        DeformOp::SetElement(o) => {
            let i = index(&s, &o.element)?;
            s.elements[i].spec = merge_fields(&s.elements[i].spec, &o.set, &o.element)?;
        }
        DeformOp::MoveElement(o) => {
            let i = index(&s, &o.element)?;
            let e = s.elements.remove(i);
            match &o.before {
                Some(b) => {
                    let j = index(&s, b)?;
                    s.elements.insert(j, e);
                }
                None => s.elements.push(e),
            }
        }
        DeformOp::SetSelector(o) => {
            let i = index(&s, &o.element)?;
            s.elements[i].select = o.select.clone();
        }
        DeformOp::SetDriver(o) => corrective(&mut s, &o.element)?.driver = o.driver.clone(),
        DeformOp::SetRecipe(o) => corrective(&mut s, &o.element)?.recipe = o.recipe.clone(),
        DeformOp::SetFitSamples(o) => match &mut corrective(&mut s, &o.element)?.recipe {
            Recipe::Fit(f) => f.samples = o.samples.clone(),
            Recipe::Sculpt(_) => return Err(rev_err(format!("`{}` is not a fit corrective", o.element), &o.element)),
        },
        DeformOp::AddSculpt(o) => {
            let ops = sculpt_ops(&mut s, &o.element)?;
            if ops.iter().any(|x| x.id == o.sculpt.id) {
                return Err(rev_err(format!("sculpt operation `{}` already exists", o.sculpt.id), &o.element));
            }
            ops.push(o.sculpt.clone());
        }
        DeformOp::SetSculpt(o) => {
            let ops = sculpt_ops(&mut s, &o.element)?;
            let k = ops.iter().position(|x| x.id == o.op_id).ok_or_else(|| rev_err(format!("no sculpt operation `{}`", o.op_id), &o.element))?;
            ops[k] = merge_fields(&ops[k], &o.set, &o.op_id)?;
        }
        DeformOp::RemoveSculpt(o) => {
            let ops = sculpt_ops(&mut s, &o.element)?;
            let k = ops.iter().position(|x| x.id == o.op_id).ok_or_else(|| rev_err(format!("no sculpt operation `{}`", o.op_id), &o.element))?;
            ops.remove(k);
        }
        DeformOp::SetBudget(o) => s.budget = o.budget.clone(),
        DeformOp::Rollback(_) => {}
        DeformOp::Patch(o) => {
            let mut v = serde_json::to_value(&s)?;
            patch_value(&mut v, &o.path, o.value.clone()).map_err(|m| rev_err(m, &o.path))?;
            s = serde_json::from_value(v).map_err(|e| rev_err(format!("the patched spec does not parse: {e}"), &o.path))?;
        }
    }
    Ok(s)
}

fn patch_value(root: &mut Value, path: &str, value: Value) -> std::result::Result<(), String> {
    if path.is_empty() {
        *root = value;
        return Ok(());
    }
    if let Some(slot) = root.pointer_mut(path) {
        *slot = value;
        return Ok(());
    }
    let (parent, last) = path.rsplit_once('/').ok_or_else(|| format!("`{path}` is not a JSON pointer"))?;
    let last = last.replace("~1", "/").replace("~0", "~");
    match root.pointer_mut(parent) {
        Some(Value::Object(m)) => {
            m.insert(last, value);
            Ok(())
        }
        Some(Value::Array(a)) if last == "-" => {
            a.push(value);
            Ok(())
        }
        _ => Err(format!("`{path}` names nothing in the spec")),
    }
}

/// The spec at the head of `branch`: the base with the effective chain's expanded ops applied
/// oldest first. Pure.
pub fn resolve(base: &DeformSpec, log: &thrum_gen_core::RevisionLog<DeformOp>, branch: &str) -> Result<DeformSpec> {
    let chain = effective_chain(log, branch, PREFIX)?;
    let mut spec = base.clone();
    for i in chain {
        for op in &log.revisions[i].expanded {
            spec = apply_op(&spec, op)?;
        }
    }
    Ok(spec)
}

/// Content hash of a spec in the document number form.
pub fn spec_hash(spec: &DeformSpec) -> Result<String> {
    Ok(document_content_hash(spec)?.0)
}

/// What an author supplies for a revision.
#[derive(Clone, Debug, PartialEq)]
pub struct DeformRevision {
    pub author: Author,
    pub reason: String,
    pub addresses: Vec<String>,
    pub ops: Vec<DeformOp>,
}

fn diag_err(diags: Vec<Diagnostic>) -> OntogenError {
    let first = diags.iter().find(|d| d.severity == Severity::Error).map_or("deform.revision".to_string(), |d| d.code.clone());
    let subjects: Vec<String> = diags.iter().filter(|d| d.severity == Severity::Error).flat_map(|d| d.subjects.clone()).collect();
    OntogenError::new(&first, "the revision does not validate; nothing was changed").subjects(subjects).with_diagnostics(diags)
}

/// The spec a revision would produce on `branch`, with its validation diagnostics.
fn prospective(doc: &DeformDocument, branch: &str, rev: &DeformRevision) -> Result<(DeformSpec, DeformSpec, Vec<Diagnostic>)> {
    if rev.reason.trim().is_empty() {
        return Err(rev_err("a revision needs a reason", branch).hint("say why the change is made"));
    }
    let before = resolve(&doc.base, &doc.log, branch)?;
    let mut after = before.clone();
    let rollback = rev.ops.iter().find_map(RevisionOp::rollback_target);
    if let Some(to) = rollback {
        if rev.ops.len() != 1 {
            return Err(OntogenError::new("deform.revision_rollback", "a rollback must be the only operation of its revision"));
        }
        if !to.is_root() && !doc.log.revisions.iter().any(|r| &r.id == to) {
            return Err(rev_err(format!("rollback target `{to}` is not in the log"), to.as_str()));
        }
        let mut probe = doc.log.clone();
        probe.heads.insert(branch.to_string(), to.clone());
        after = if to.is_root() { doc.base.clone() } else { resolve(&doc.base, &probe, branch)? };
    } else {
        for op in &rev.ops {
            after = apply_op(&after, op)?;
        }
    }
    let diags = validate(&after);
    Ok((before, after, diags))
}

/// Validate and append a revision to `branch`. With `expected_head`, the branch head must equal
/// it. On any error nothing changes and the diagnostics are returned in the error.
pub fn apply_revision(doc: &mut DeformDocument, branch: &str, expected_head: Option<&RevisionId>, rev: DeformRevision) -> Result<RevisionId> {
    let integrity = validate_document(doc);
    if integrity.iter().any(|d| d.severity == Severity::Error && d.code.starts_with("deform.revision")) {
        return Err(diag_err(integrity));
    }
    let (_, _, diags) = prospective(doc, branch, &rev)?;
    if diags.iter().any(|d| d.severity == Severity::Error) {
        return Err(diag_err(diags));
    }
    let new = NewRevision { author: rev.author, reason: rev.reason, addresses: rev.addresses, expanded: rev.ops.clone(), ops: rev.ops };
    let mut log = doc.log.clone();
    let id = append(&mut log, branch, expected_head, new, PREFIX)?;
    doc.log = log;
    Ok(id)
}

/// A metric that moved, per part and pose.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricChange {
    pub pose: String,
    pub part: String,
    pub metric: String,
    pub before: f32,
    pub after: f32,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionPreview {
    pub diagnostics: Vec<Diagnostic>,
    /// Finding ids the revision resolves (the same list as `fixed`, kept for existing callers).
    pub resolved: Vec<String>,
    /// Finding ids the revision resolves.
    #[serde(default)]
    pub fixed: Vec<String>,
    /// Finding ids it introduces.
    pub introduced: Vec<String>,
    /// Finding ids present before and after.
    #[serde(default)]
    pub unchanged: Vec<String>,
    pub changes: Vec<MetricChange>,
    /// Poses evaluated.
    #[serde(default)]
    pub poses: usize,
}

/// Which poses a preview evaluates.
#[derive(Clone, Debug, PartialEq)]
pub enum PoseScope {
    /// The quick subset (`single` at the extremes).
    Quick,
    /// The poses whose controls move bones that weight the touched elements, plus the quick
    /// subset (section 5.5).
    Affected,
    /// Every generated pose.
    All,
    /// The caller's poses.
    Named(Vec<NamedPose>),
}

fn changes(pose: &str, a: &DeformMetrics, b: &DeformMetrics, out: &mut Vec<MetricChange>) {
    for (part, pa) in &a.parts {
        let Some(pb) = b.parts.get(part) else {
            continue;
        };
        let mut put = |metric: &str, x: f32, y: f32| {
            if (x - y).abs() > 1e-6 {
                out.push(MetricChange { pose: pose.to_string(), part: part.clone(), metric: metric.to_string(), before: x, after: y });
            }
        };
        put("area_ratio", pa.area_ratio, pb.area_ratio);
        if let (Some(x), Some(y)) = (pa.volume_ratio, pb.volume_ratio) {
            put("volume_ratio", x, y);
        }
        put("inverted", pa.inverted as f32, pb.inverted as f32);
        put("bad_area_share", pa.bad_area_share, pb.bad_area_share);
        if let (Some(x), Some(y)) = (pa.fit_gap, pb.fit_gap) {
            put("fit_gap", x, y);
        }
    }
}

/// Bones that move vertices of the touched elements in either deformer.
fn touched_bones(d: &Deformer, ids: &BTreeSet<String>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for id in ids {
        let Some(mask) = d.mask(id) else {
            continue;
        };
        for (i, &m) in mask.iter().enumerate() {
            if m <= 0.0 {
                continue;
            }
            for k in 0..4 {
                if d.mesh.weights.get(i).is_some_and(|w| w[k] > 0.0) {
                    let mut b = d.mesh.joints[i][k] as usize;
                    if crate::select::is_helper(&d.rig, b) {
                        b = d.rig.bones[b].parent.map_or(b, |p| p as usize);
                    }
                    if let Some(bone) = d.rig.bones.get(b) {
                        out.insert(bone.id.clone());
                    }
                }
            }
        }
    }
    out
}

/// The poses a preview evaluates (section 5.5): those whose controls move a touched bone, plus
/// the quick subset.
fn preview_poses(art: &Articulation, bones: &BTreeSet<String>) -> Vec<NamedPose> {
    let mut out = quick_pose_set(art);
    let mut seen: BTreeSet<String> = out.iter().map(|p| p.name.clone()).collect();
    for p in pose_set(art, &PoseClass::GENERATED) {
        let moves = p.state.values.keys().any(|ch| art.channel(ch).is_some_and(|(c, _)| c.bones.iter().any(|b| bones.contains(b))));
        if moves && seen.insert(p.name.clone()) {
            out.push(p);
        }
    }
    out
}

/// Preview a revision over the poses of section 5.5 ([`PoseScope::Affected`]). Nothing is
/// appended.
#[allow(clippy::too_many_arguments)]
pub fn preview_revision(
    doc: &DeformDocument,
    mesh: &MeshData,
    rig: &RigData,
    art: &Articulation,
    branch: &str,
    expected_head: Option<&RevisionId>,
    rev: &DeformRevision,
    ctx: &MeasureContext,
) -> Result<RevisionPreview> {
    preview_revision_scoped(doc, mesh, rig, art, branch, expected_head, rev, ctx, PoseScope::Affected)
}

/// Preview a revision: the diagnostics, the findings it fixes, introduces and leaves unchanged
/// over the poses of `scope`, and the metric changes. Nothing is appended.
#[allow(clippy::too_many_arguments)]
pub fn preview_revision_scoped(
    doc: &DeformDocument,
    mesh: &MeshData,
    rig: &RigData,
    art: &Articulation,
    branch: &str,
    expected_head: Option<&RevisionId>,
    rev: &DeformRevision,
    ctx: &MeasureContext,
    scope: PoseScope,
) -> Result<RevisionPreview> {
    if let Some(expected) = expected_head {
        let current = doc.log.heads.get(branch).cloned().unwrap_or_else(RevisionId::root);
        if *expected != current {
            return Err(
                OntogenError::new("deform.revision_conflict", format!("branch `{branch}` is at `{current}`, not `{expected}`")).subject(branch.to_string())
            );
        }
    }
    let (before, after, diagnostics) = prospective(doc, branch, rev)?;
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Ok(RevisionPreview { diagnostics, ..Default::default() });
    }
    let db = Deformer::new(mesh, rig, art, &before)?;
    let da = Deformer::new(mesh, rig, art, &after)?;
    let poses = match scope {
        PoseScope::Quick => quick_pose_set(art),
        PoseScope::All => pose_set(art, &PoseClass::GENERATED),
        PoseScope::Named(p) => p,
        PoseScope::Affected => {
            let mut ids: BTreeSet<String> = rev.ops.iter().flat_map(DeformOp::elements).collect();
            if rev.ops.iter().any(|o| matches!(o, DeformOp::Rollback(_) | DeformOp::Patch(_) | DeformOp::SetBudget(_))) {
                ids.extend(before.elements.iter().chain(&after.elements).map(|e| e.id.clone()));
            }
            let mut bones = touched_bones(&db, &ids);
            bones.extend(touched_bones(&da, &ids));
            preview_poses(art, &bones)
        }
    };
    let vb = db.validate_poses_detailed(&poses, ctx, &[]);
    let va = da.validate_poses_detailed(&poses, ctx, &[]);
    let (mut fb, mut fa, mut ch) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for (b, a) in vb.iter().zip(&va) {
        fb.extend(b.findings.iter().map(|f| f.id.clone()));
        fa.extend(a.findings.iter().map(|f| f.id.clone()));
        changes(&b.name, &b.metrics, &a.metrics, &mut ch);
    }
    let fixed: Vec<String> = fb.difference(&fa).cloned().collect();
    Ok(RevisionPreview {
        diagnostics,
        resolved: fixed.clone(),
        fixed,
        introduced: fa.difference(&fb).cloned().collect(),
        unchanged: fb.intersection(&fa).cloned().collect(),
        changes: ch,
        poses: poses.len(),
    })
}

/// Parse a document and check its schema and log.
pub fn parse_document(text: &str) -> Result<DeformDocument> {
    let doc: DeformDocument = serde_json::from_str(text).map_err(|e| OntogenError::new("deform.schema", format!("the document does not parse: {e}")))?;
    let diags = validate_document(&doc);
    if diags.iter().any(|d| d.severity == Severity::Error) {
        return Err(diag_err(diags));
    }
    Ok(doc)
}

/// Write a document atomically: to a temporary file beside it, then renamed over it.
pub fn write_document(path: &Path, doc: &DeformDocument) -> Result<()> {
    let text = serde_json::to_string_pretty(&thrum_gen_core::revlog::canonical_document_value(doc)?)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("deform.json");
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, text.as_bytes())?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}
