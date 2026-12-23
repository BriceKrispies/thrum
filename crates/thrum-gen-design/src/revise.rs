//! Recorded design revisions (docs/design-ir.md, section 9).
//!
//! A [`RevisionLog`] is append-only. Applying it walks from the effective head back to the root
//! through `parent` links (a `Rollback` revision continues the walk at its target instead of its
//! parent) and applies the remaining revisions in order. [`apply_transaction`] appends one
//! revision only if the result satisfies the design invariants, module schemas and ranges, and
//! the identity guard.

use crate::critique::{Category, Evidence, Finding};
use crate::grammar::resolve_shape;
use crate::id::{Impression, IssueId, ModuleId, PartId, RelationId, RevisionId, Subject};
use crate::identity::{accept_changes, allows, measure_signature, signature_drift};
use crate::ir::{CreatureDesign, MeshCorrection, Param, ProfileRef, RelationKind, ShapeAspect, Source};
use crate::module::ModuleRegistry;
use crate::profile::ProfileSet;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use thrum_gen_core::Severity;

/// One edit. Part-level edits on a mirrored part apply to its counterpart too (the right side is
/// generated as the mirror of the left), except `MeshCorrection`, which is explicit per part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RevisionOp {
    SetParam {
        part: PartId,
        param: String,
        value: f32,
    },
    /// Relative, so the revision keeps its meaning as the creature grows.
    ScaleParam {
        part: PartId,
        param: String,
        factor: f32,
    },
    SetModule {
        part: PartId,
        module: ModuleId,
    },
    SetIntent {
        impression: Impression,
        weight: f32,
    },
    SetShape {
        part: PartId,
        target: ShapeAspect,
        value: f32,
    },
    SetRelation {
        relation: RelationId,
        field: String,
        value: f32,
    },
    /// `palette` takes a string; `null` removes a key.
    SetSurface {
        key: String,
        value: serde_json::Value,
    },
    SetProfile {
        profile: String,
    },
    MeshCorrection {
        part: PartId,
        correction: MeshCorrection,
    },
    /// Add, change, disable or remove an operator of the head's sculpt stack
    /// (docs/head-sculpt.md). Edits are kept in order on the design and applied by operator name
    /// on top of the head archetype's default stack when the mesh is built.
    Sculpt {
        edit: thrum_gen_core::sculpt::SculptEdit,
    },
    /// Must be the only op of its revision. [`RevisionId::root`] rolls back to the design before
    /// any revision.
    Rollback {
        to: RevisionId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorKind {
    Human,
    Agent,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Author {
    pub kind: AuthorKind,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesignRevision {
    /// Content hash of `(parent, seq, ops, reason)`.
    pub id: RevisionId,
    pub parent: Option<RevisionId>,
    /// Position in the log.
    pub seq: u32,
    pub ops: Vec<RevisionOp>,
    pub reason: String,
    pub author: Author,
    #[serde(default)]
    pub resolves: Vec<IssueId>,
    /// Identity-signature keys (or protected part ids) this revision may move.
    #[serde(default)]
    pub allow_identity_change: Vec<String>,
}

#[derive(Serialize)]
struct RevisionContent<'a> {
    parent: &'a Option<RevisionId>,
    seq: u32,
    ops: &'a [RevisionOp],
    reason: &'a str,
}

impl DesignRevision {
    /// The id this revision's content hashes to.
    pub fn compute_id(parent: &Option<RevisionId>, seq: u32, ops: &[RevisionOp], reason: &str) -> thrum_gen_core::Result<RevisionId> {
        RevisionId::of(&RevisionContent { parent, seq, ops, reason })
    }

    fn rollback_target(&self) -> Option<&RevisionId> {
        self.ops.iter().find_map(|op| match op {
            RevisionOp::Rollback { to } => Some(to),
            _ => None,
        })
    }
}

/// The revisions of one creature, append-only, and the head they are applied up to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RevisionLog {
    pub revisions: Vec<DesignRevision>,
    pub head: Option<RevisionId>,
}

/// A revision as an author proposes it; parent, seq and id are filled in deterministically.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposedRevision {
    pub ops: Vec<RevisionOp>,
    pub reason: String,
    pub author: Author,
    #[serde(default)]
    pub resolves: Vec<IssueId>,
    #[serde(default)]
    pub allow_identity_change: Vec<String>,
}

/// What applying revisions needs besides the design: module schemas (for `SetModule`) and
/// profiles (for `SetIntent` and `SetProfile`, which re-resolve shape targets).
#[derive(Clone, Copy)]
pub struct DesignContext<'a> {
    pub modules: &'a ModuleRegistry,
    pub profiles: &'a ProfileSet,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RevisionError {
    IdMismatch {
        revision: RevisionId,
        expected: RevisionId,
    },
    Seq {
        revision: RevisionId,
        expected: u32,
        found: u32,
    },
    DuplicateId {
        revision: RevisionId,
    },
    /// The parent is unknown or not earlier in the log.
    Parent {
        revision: RevisionId,
        parent: RevisionId,
    },
    UnknownHead {
        head: RevisionId,
    },
    RollbackNotAlone {
        revision: RevisionId,
    },
    RollbackTarget {
        revision: RevisionId,
        to: RevisionId,
    },
    Empty {
        revision: RevisionId,
    },
    UnknownPart {
        revision: RevisionId,
        part: PartId,
    },
    UnknownParam {
        revision: RevisionId,
        part: PartId,
        param: String,
    },
    UnknownModule {
        revision: RevisionId,
        module: ModuleId,
    },
    UnknownShape {
        revision: RevisionId,
        part: PartId,
        target: ShapeAspect,
    },
    UnknownRelation {
        revision: RevisionId,
        relation: RelationId,
    },
    RelationField {
        revision: RevisionId,
        relation: RelationId,
        message: String,
    },
    ProfileUnavailable {
        revision: RevisionId,
        profile: String,
    },
    Palette {
        revision: RevisionId,
    },
    NonFinite {
        revision: RevisionId,
        what: String,
    },
    Sculpt {
        revision: RevisionId,
        message: String,
    },
    Hash {
        message: String,
    },
}

impl RevisionError {
    pub fn code(&self) -> &'static str {
        match self {
            RevisionError::IdMismatch { .. } => "revision.id",
            RevisionError::Seq { .. } => "revision.seq",
            RevisionError::DuplicateId { .. } => "revision.duplicate",
            RevisionError::Parent { .. } => "revision.parent",
            RevisionError::UnknownHead { .. } => "revision.head",
            RevisionError::RollbackNotAlone { .. } => "revision.rollback_mixed",
            RevisionError::RollbackTarget { .. } => "revision.rollback_target",
            RevisionError::Empty { .. } => "revision.empty",
            RevisionError::UnknownPart { .. } => "revision.part_unknown",
            RevisionError::UnknownParam { .. } => "revision.param_unknown",
            RevisionError::UnknownModule { .. } => "revision.module_unknown",
            RevisionError::UnknownShape { .. } => "revision.shape_unknown",
            RevisionError::UnknownRelation { .. } => "revision.relation_unknown",
            RevisionError::RelationField { .. } => "revision.relation_field",
            RevisionError::ProfileUnavailable { .. } => "revision.profile_unavailable",
            RevisionError::Palette { .. } => "revision.palette",
            RevisionError::NonFinite { .. } => "revision.non_finite",
            RevisionError::Sculpt { .. } => "revision.sculpt",
            RevisionError::Hash { .. } => "revision.hash",
        }
    }

    fn subject(&self) -> Subject {
        match self {
            RevisionError::UnknownPart { part, .. } | RevisionError::UnknownParam { part, .. } | RevisionError::UnknownShape { part, .. } => {
                Subject::Part(part.clone())
            }
            RevisionError::UnknownRelation { relation, .. } | RevisionError::RelationField { relation, .. } => Subject::Relation(relation.clone()),
            _ => Subject::Design,
        }
    }
}

impl fmt::Display for RevisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RevisionError::IdMismatch { revision, expected } => {
                write!(f, "revision `{revision}` hashes to `{expected}`; its content was changed")
            }
            RevisionError::Seq { revision, expected, found } => write!(f, "revision `{revision}` has seq {found}, expected {expected}"),
            RevisionError::DuplicateId { revision } => write!(f, "revision `{revision}` appears twice in the log"),
            RevisionError::Parent { revision, parent } => {
                write!(f, "revision `{revision}` names parent `{parent}`, which is not an earlier revision")
            }
            RevisionError::UnknownHead { head } => write!(f, "the log's head `{head}` is not in the log"),
            RevisionError::RollbackNotAlone { revision } => write!(f, "revision `{revision}` mixes a rollback with other ops"),
            RevisionError::RollbackTarget { revision, to } => {
                write!(f, "revision `{revision}` rolls back to `{to}`, which is not an earlier revision")
            }
            RevisionError::Empty { revision } => write!(f, "revision `{revision}` has no ops"),
            RevisionError::UnknownPart { revision, part } => write!(f, "revision `{revision}` edits part `{part}`, which does not exist"),
            RevisionError::UnknownParam { revision, part, param } => {
                write!(f, "revision `{revision}` edits parameter `{param}` of part `{part}`, which does not exist")
            }
            RevisionError::UnknownModule { revision, module } => {
                write!(f, "revision `{revision}` switches to module `{module}`, which is not registered")
            }
            RevisionError::UnknownShape { revision, part, target } => {
                write!(f, "revision `{revision}` sets shape target `{target}` of part `{part}`, which the part does not have")
            }
            RevisionError::UnknownRelation { revision, relation } => {
                write!(f, "revision `{revision}` edits relation `{relation}`, which does not exist")
            }
            RevisionError::RelationField { revision, relation, message } => {
                write!(f, "revision `{revision}` on relation `{relation}`: {message}")
            }
            RevisionError::ProfileUnavailable { revision, profile } => {
                write!(f, "revision `{revision}` needs profile `{profile}`, which is not loaded")
            }
            RevisionError::Palette { revision } => {
                write!(f, "revision `{revision}` sets the palette to something other than a palette id string")
            }
            RevisionError::NonFinite { revision, what } => write!(f, "revision `{revision}`: {what} is not finite"),
            RevisionError::Sculpt { revision, message } => write!(f, "revision `{revision}`: {message}"),
            RevisionError::Hash { message } => write!(f, "revision content cannot be hashed: {message}"),
        }
    }
}
impl std::error::Error for RevisionError {}

/// Check the log's integrity and return each revision's index by id.
fn check_log(log: &RevisionLog) -> Result<BTreeMap<&RevisionId, usize>, RevisionError> {
    let mut index: BTreeMap<&RevisionId, usize> = BTreeMap::new();
    for (i, rev) in log.revisions.iter().enumerate() {
        if rev.seq as usize != i {
            return Err(RevisionError::Seq { revision: rev.id.clone(), expected: i as u32, found: rev.seq });
        }
        let expected = DesignRevision::compute_id(&rev.parent, rev.seq, &rev.ops, &rev.reason).map_err(|e| RevisionError::Hash { message: e.message })?;
        if rev.id != expected {
            return Err(RevisionError::IdMismatch { revision: rev.id.clone(), expected });
        }
        if let Some(parent) = &rev.parent {
            if !index.contains_key(parent) {
                return Err(RevisionError::Parent { revision: rev.id.clone(), parent: parent.clone() });
            }
        }
        if rev.ops.is_empty() {
            return Err(RevisionError::Empty { revision: rev.id.clone() });
        }
        if let Some(to) = rev.rollback_target() {
            if rev.ops.len() != 1 {
                return Err(RevisionError::RollbackNotAlone { revision: rev.id.clone() });
            }
            if !to.is_root() && !index.contains_key(to) {
                return Err(RevisionError::RollbackTarget { revision: rev.id.clone(), to: to.clone() });
            }
        }
        if rev.id.is_root() || index.insert(&rev.id, i).is_some() {
            return Err(RevisionError::DuplicateId { revision: rev.id.clone() });
        }
    }
    if let Some(head) = &log.head {
        if !index.contains_key(head) {
            return Err(RevisionError::UnknownHead { head: head.clone() });
        }
    }
    Ok(index)
}

/// Indices of the revisions that make up the design at `log.head`, root first.
pub fn effective_chain(log: &RevisionLog) -> Result<Vec<usize>, RevisionError> {
    let index = check_log(log)?;
    let mut chain = Vec::new();
    let mut at = log.head.as_ref();
    // Parents and rollback targets are always earlier revisions, so this walk ends.
    while let Some(id) = at {
        let i = index[id];
        let rev = &log.revisions[i];
        match rev.rollback_target() {
            // The root target ends the walk: nothing before it applies.
            Some(to) => at = (!to.is_root()).then_some(to),
            None => {
                chain.push(i);
                at = rev.parent.as_ref();
            }
        }
    }
    chain.reverse();
    Ok(chain)
}

/// The design `base` with the revisions of `log` applied from the root to the effective head.
pub fn apply(base: &CreatureDesign, log: &RevisionLog, ctx: DesignContext<'_>) -> Result<CreatureDesign, RevisionError> {
    let mut design = base.clone();
    for i in effective_chain(log)? {
        apply_revision(&mut design, &log.revisions[i], ctx)?;
    }
    Ok(design)
}

fn apply_revision(design: &mut CreatureDesign, rev: &DesignRevision, ctx: DesignContext<'_>) -> Result<(), RevisionError> {
    for op in &rev.ops {
        apply_op(design, op, &rev.id, ctx)?;
    }
    if !rev.allow_identity_change.is_empty() {
        let measured = measure_signature(design, design.identity.signature.tolerance);
        accept_changes(&mut design.identity.signature, &measured, &rev.allow_identity_change);
    }
    Ok(())
}

/// `part` and its mirror counterpart, each checked to exist.
fn with_mirror(design: &CreatureDesign, part: &PartId, rev: &RevisionId) -> Result<Vec<PartId>, RevisionError> {
    if !design.plan.parts.contains_key(part) {
        return Err(RevisionError::UnknownPart { revision: rev.clone(), part: part.clone() });
    }
    let mut out = vec![part.clone()];
    out.extend(design.mirror_of(part).cloned());
    Ok(out)
}

fn finite(v: f32, what: impl FnOnce() -> String, rev: &RevisionId) -> Result<(), RevisionError> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(RevisionError::NonFinite { revision: rev.clone(), what: what() })
    }
}

fn edit_param(design: &mut CreatureDesign, part: &PartId, param: &str, rev: &RevisionId, edit: impl Fn(f32) -> f32) -> Result<(), RevisionError> {
    for id in with_mirror(design, part, rev)? {
        let p = design.plan.parts.get_mut(&id).and_then(|x| x.params.get_mut(param)).ok_or_else(|| RevisionError::UnknownParam {
            revision: rev.clone(),
            part: id.clone(),
            param: param.to_string(),
        })?;
        p.value = edit(p.value);
        p.source = Source::Revision(rev.clone());
    }
    Ok(())
}

fn reresolve(design: &mut CreatureDesign, profile: &str, rev: &RevisionId, ctx: DesignContext<'_>) -> Result<(), RevisionError> {
    let p = ctx.profiles.get(profile).ok_or_else(|| RevisionError::ProfileUnavailable { revision: rev.clone(), profile: profile.to_string() })?;
    *design = resolve_shape(design, p);
    Ok(())
}

fn apply_op(design: &mut CreatureDesign, op: &RevisionOp, rev: &RevisionId, ctx: DesignContext<'_>) -> Result<(), RevisionError> {
    match op {
        RevisionOp::SetParam { part, param, value } => {
            finite(*value, || format!("the value of `{param}`"), rev)?;
            edit_param(design, part, param, rev, |_| *value)
        }
        RevisionOp::ScaleParam { part, param, factor } => {
            finite(*factor, || format!("the factor on `{param}`"), rev)?;
            edit_param(design, part, param, rev, |v| v * factor)
        }
        RevisionOp::SetModule { part, module } => {
            let schema = ctx.modules.get(module).ok_or_else(|| RevisionError::UnknownModule { revision: rev.clone(), module: module.clone() })?;
            for id in with_mirror(design, part, rev)? {
                let p = design.plan.parts.get_mut(&id).expect("with_mirror returns existing parts");
                let mut params = BTreeMap::new();
                for spec in schema.params_for(&id) {
                    let param = match p.params.remove(&spec.name) {
                        Some(kept) => kept,
                        None => {
                            let source = Source::Revision(rev.clone());
                            Param::declared(spec.default, spec.range, spec.unit, source, spec.binding.instantiate(p))
                        }
                    };
                    params.insert(spec.name.clone(), param);
                }
                p.params = params;
                p.module = module.clone();
            }
            Ok(())
        }
        RevisionOp::SetIntent { impression, weight } => {
            finite(*weight, || format!("the weight of `{impression}`"), rev)?;
            design.intent.impressions.insert(impression.clone(), *weight);
            let profile = design.profile.id.clone();
            reresolve(design, &profile, rev, ctx)
        }
        RevisionOp::SetShape { part, target, value } => {
            finite(*value, || format!("shape target `{target}`"), rev)?;
            for id in with_mirror(design, part, rev)? {
                let t = design.plan.parts.get_mut(&id).and_then(|x| x.shape.get_mut(target)).ok_or_else(|| RevisionError::UnknownShape {
                    revision: rev.clone(),
                    part: id.clone(),
                    target: *target,
                })?;
                t.value = *value;
                t.source = Source::Revision(rev.clone());
            }
            Ok(())
        }
        RevisionOp::SetRelation { relation, field, value } => {
            finite(*value, || format!("field `{field}` of `{relation}`"), rev)?;
            // A junction of the head form (docs/sculptural-anatomy.md section 2.5): its default
            // record is code, the edit is recorded in the design's `junctions`.
            if design.relation(relation).is_none() {
                let table = crate::junction::default_table();
                if let Some(j) = crate::junction::junction_named(&table, &relation.to_string()) {
                    let mut edit = design.junctions.get(&j.id).cloned().unwrap_or_default();
                    let mut spec = j.clone();
                    crate::junction::apply_edit(&mut spec, &edit)
                        .and_then(|_| spec.set_field(field, *value))
                        .map_err(|message| RevisionError::RelationField { revision: rev.clone(), relation: relation.clone(), message })?;
                    crate::junction::edit_field(&mut edit, field, *value);
                    design.junctions.insert(j.id.clone(), edit);
                    return Ok(());
                }
            }
            let mut ids = vec![relation.clone()];
            let a = relation.a().mirrored().unwrap_or_else(|| relation.a().clone());
            let b = relation.b().mirrored().unwrap_or_else(|| relation.b().clone());
            let mirror = RelationId::new(relation.kind(), &a, &b).expect("the kind of an existing relation id is a valid word");
            if mirror != *relation && design.relation(&mirror).is_some() {
                ids.push(mirror);
            }
            for id in ids {
                let r = design
                    .plan
                    .relations
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or_else(|| RevisionError::UnknownRelation { revision: rev.clone(), relation: id.clone() })?;
                r.kind.set_field(field, *value).map_err(|message| RevisionError::RelationField { revision: rev.clone(), relation: id.clone(), message })?;
            }
            Ok(())
        }
        RevisionOp::SetSurface { key, value } => {
            if key == "palette" {
                let serde_json::Value::String(palette) = value else { return Err(RevisionError::Palette { revision: rev.clone() }) };
                design.surface.palette = palette.clone();
            } else if value.is_null() {
                design.surface.values.remove(key);
            } else {
                design.surface.values.insert(key.clone(), value.clone());
            }
            Ok(())
        }
        RevisionOp::SetProfile { profile } => reresolve(design, profile, rev, ctx),
        RevisionOp::MeshCorrection { part, correction } => {
            finite(correction.offset, || "the correction offset".into(), rev)?;
            finite(correction.smooth, || "the correction smoothing".into(), rev)?;
            let p = design.plan.parts.get_mut(part).ok_or_else(|| RevisionError::UnknownPart { revision: rev.clone(), part: part.clone() })?;
            p.corrections.push(correction.clone());
            Ok(())
        }
        RevisionOp::Sculpt { edit } => {
            if let Some(message) = edit.problem() {
                return Err(RevisionError::Sculpt { revision: rev.clone(), message });
            }
            design.sculpt.push(edit.clone());
            Ok(())
        }
        // Rollback revisions are never applied: the chain walk follows them to their target.
        RevisionOp::Rollback { .. } => Ok(()),
    }
}

/// Why a proposed revision was not committed.
#[derive(Clone, Debug, PartialEq)]
pub struct Rejection {
    pub findings: Vec<Finding>,
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "revision rejected: ")?;
        let lines: Vec<&str> = self.findings.iter().map(|x| x.summary.as_str()).collect();
        f.write_str(&lines.join("; "))
    }
}
impl std::error::Error for Rejection {}

fn rejected(err: RevisionError) -> Rejection {
    let validator = format!("revise.apply:{}", err.code());
    Rejection {
        findings: vec![Finding::deterministic(&validator, err.subject(), Category::Anatomy, Severity::Error).summary(err.to_string()).violating(err.code())],
    }
}

/// Append `proposed` to `log` if the resulting design satisfies the design invariants (module
/// schemas, ranges, relations, tree) and the identity guard; return the new log and design.
pub fn apply_transaction(
    base: &CreatureDesign,
    log: &RevisionLog,
    proposed: ProposedRevision,
    ctx: DesignContext<'_>,
) -> Result<(RevisionLog, CreatureDesign), Rejection> {
    apply(base, log, ctx).map_err(rejected)?;
    let seq = log.revisions.len() as u32;
    let parent = log.head.clone();
    let id = DesignRevision::compute_id(&parent, seq, &proposed.ops, &proposed.reason).map_err(|e| rejected(RevisionError::Hash { message: e.message }))?;
    let revision = DesignRevision {
        id: id.clone(),
        parent,
        seq,
        ops: proposed.ops,
        reason: proposed.reason,
        author: proposed.author,
        resolves: proposed.resolves,
        allow_identity_change: proposed.allow_identity_change,
    };
    let mut next = log.clone();
    next.revisions.push(revision);
    next.head = Some(id);
    let candidate = apply(base, &next, ctx).map_err(rejected)?;

    let mut findings = Vec::new();
    if let Err(errors) = candidate.validate(ctx.modules) {
        for e in errors {
            findings.push(
                Finding::deterministic(&format!("revise.invariant:{}", e.code()), e.subject(), Category::Anatomy, Severity::Error)
                    .summary(e.to_string())
                    .violating(e.code()),
            );
        }
    }
    let reference = &candidate.identity.signature;
    let measured = measure_signature(&candidate, reference.tolerance);
    let allowed = &next.revisions[seq as usize].allow_identity_change;
    for d in signature_drift(reference, &measured).into_iter().filter(|d| !allows(allowed, &d.key)) {
        let subject =
            d.key.strip_prefix("param:").and_then(|rest| rest.split_once('#')).and_then(|(p, _)| PartId::new(p).ok()).map_or(Subject::Design, Subject::Part);
        findings.push(
            Finding::deterministic(&format!("revise.identity:{}", d.key), subject, Category::ArtDirection, Severity::Error)
                .summary(format!(
                    "identity value `{}` would move from {} to {}; name it in allow_identity_change to permit this",
                    d.key, d.reference, d.measured
                ))
                .evidence(Evidence::note(format!("reference {}, measured {}", d.reference, d.measured)))
                .violating("identity_guard"),
        );
    }
    if findings.is_empty() {
        Ok((next, candidate))
    } else {
        Err(Rejection { findings })
    }
}

/// A changed parameter value. `None` means the parameter does not exist on that side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamChange {
    pub part: PartId,
    pub param: String,
    pub from: Option<f32>,
    pub to: Option<f32>,
    pub from_source: Option<Source>,
    pub to_source: Option<Source>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModuleChange {
    pub part: PartId,
    pub from: ModuleId,
    pub to: ModuleId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapeChange {
    pub part: PartId,
    pub target: ShapeAspect,
    pub from: Option<f32>,
    pub to: Option<f32>,
    pub source: Option<Source>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelationChange {
    pub relation: RelationId,
    pub from: Option<RelationKind>,
    pub to: Option<RelationKind>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IntentChange {
    pub impression: Impression,
    pub from: Option<f32>,
    pub to: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceChange {
    pub key: String,
    pub from: Option<serde_json::Value>,
    pub to: Option<serde_json::Value>,
}

/// What differs between two designs, by part, parameter, relation, intent and surface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct DesignDiff {
    pub parts_added: Vec<PartId>,
    pub parts_removed: Vec<PartId>,
    pub modules: Vec<ModuleChange>,
    pub params: Vec<ParamChange>,
    pub shapes: Vec<ShapeChange>,
    pub corrections: Vec<PartId>,
    pub relations: Vec<RelationChange>,
    pub intent: Vec<IntentChange>,
    pub surface: Vec<SurfaceChange>,
    pub profile: Option<(ProfileRef, ProfileRef)>,
}

impl DesignDiff {
    pub fn is_empty(&self) -> bool {
        *self == DesignDiff::default()
    }
}

fn keys<'a, K: Ord + 'a, V>(a: &'a BTreeMap<K, V>, b: &'a BTreeMap<K, V>) -> BTreeSet<&'a K> {
    a.keys().chain(b.keys()).collect()
}

/// Differences from `a` to `b`.
pub fn diff(a: &CreatureDesign, b: &CreatureDesign) -> DesignDiff {
    let mut out = DesignDiff::default();
    for id in keys(&a.plan.parts, &b.plan.parts) {
        let (pa, pb) = match (a.plan.parts.get(id), b.plan.parts.get(id)) {
            (Some(pa), Some(pb)) => (pa, pb),
            (None, _) => {
                out.parts_added.push(id.clone());
                continue;
            }
            (_, None) => {
                out.parts_removed.push(id.clone());
                continue;
            }
        };
        if pa.module != pb.module {
            out.modules.push(ModuleChange { part: id.clone(), from: pa.module.clone(), to: pb.module.clone() });
        }
        for name in keys(&pa.params, &pb.params) {
            let (x, y) = (pa.params.get(name), pb.params.get(name));
            if x.map(|p| p.value) != y.map(|p| p.value) {
                out.params.push(ParamChange {
                    part: id.clone(),
                    param: name.clone(),
                    from: x.map(|p| p.value),
                    to: y.map(|p| p.value),
                    from_source: x.map(|p| p.source.clone()),
                    to_source: y.map(|p| p.source.clone()),
                });
            }
        }
        for target in keys(&pa.shape, &pb.shape) {
            let (x, y) = (pa.shape.get(target), pb.shape.get(target));
            if x.map(|t| t.value) != y.map(|t| t.value) {
                out.shapes.push(ShapeChange {
                    part: id.clone(),
                    target: *target,
                    from: x.map(|t| t.value),
                    to: y.map(|t| t.value),
                    source: y.map(|t| t.source.clone()),
                });
            }
        }
        if pa.corrections != pb.corrections {
            out.corrections.push(id.clone());
        }
    }
    let ra: BTreeMap<&RelationId, &RelationKind> = a.plan.relations.iter().map(|r| (&r.id, &r.kind)).collect();
    let rb: BTreeMap<&RelationId, &RelationKind> = b.plan.relations.iter().map(|r| (&r.id, &r.kind)).collect();
    for id in keys(&ra, &rb) {
        let (x, y) = (ra.get(id), rb.get(id));
        if x != y {
            out.relations.push(RelationChange { relation: (*id).clone(), from: x.map(|k| (*k).clone()), to: y.map(|k| (*k).clone()) });
        }
    }
    for imp in keys(&a.intent.impressions, &b.intent.impressions) {
        let (x, y) = (a.intent.impressions.get(imp).copied(), b.intent.impressions.get(imp).copied());
        if x != y {
            out.intent.push(IntentChange { impression: imp.clone(), from: x, to: y });
        }
    }
    let surface = |d: &CreatureDesign| -> BTreeMap<String, serde_json::Value> {
        let mut m: BTreeMap<String, serde_json::Value> = d.surface.values.clone();
        m.insert("palette".into(), serde_json::Value::String(d.surface.palette.clone()));
        for (key, v) in [
            ("regions", serde_json::to_value(&d.surface.regions)),
            ("markings", serde_json::to_value(&d.surface.markings)),
            ("aging", serde_json::to_value(&d.surface.aging)),
        ] {
            m.insert(key.into(), v.unwrap_or(serde_json::Value::Null));
        }
        m
    };
    let (sa, sb) = (surface(a), surface(b));
    for key in keys(&sa, &sb) {
        let (x, y) = (sa.get(key), sb.get(key));
        if x != y {
            out.surface.push(SurfaceChange { key: key.clone(), from: x.cloned(), to: y.cloned() });
        }
    }
    if a.profile != b.profile {
        out.profile = Some((a.profile.clone(), b.profile.clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{design, part, profiles, registry};

    fn ctx<'a>(modules: &'a ModuleRegistry, profiles: &'a ProfileSet) -> DesignContext<'a> {
        DesignContext { modules, profiles }
    }

    fn proposal(ops: Vec<RevisionOp>) -> ProposedRevision {
        ProposedRevision {
            ops,
            reason: "tune".into(),
            author: Author { kind: AuthorKind::Agent, name: "critic".into() },
            resolves: Vec::new(),
            allow_identity_change: Vec::new(),
        }
    }

    fn set(p: &str, param: &str, value: f32) -> RevisionOp {
        RevisionOp::SetParam { part: part(p), param: param.into(), value }
    }

    #[test]
    fn same_chain_gives_the_same_design_hash() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let ops = vec![set("head/muzzle", "length", 0.9), RevisionOp::ScaleParam { part: part("tail"), param: "length".into(), factor: 1.1 }];
        let (log, d1) = apply_transaction(&base, &RevisionLog::default(), proposal(ops.clone()), ctx(&m, &p)).unwrap();
        let (log2, d2) = apply_transaction(&base, &RevisionLog::default(), proposal(ops), ctx(&m, &p)).unwrap();
        assert_eq!(log, log2, "ids, parents and seqs are deterministic");
        assert_eq!(d1.hash().unwrap(), d2.hash().unwrap());
        assert_eq!(apply(&base, &log, ctx(&m, &p)).unwrap().hash().unwrap(), d1.hash().unwrap(), "replay reproduces the committed design");
        assert_eq!(d1.part(&part("head/muzzle")).unwrap().params["length"].source, Source::Revision(log.head.clone().unwrap()));
    }

    #[test]
    fn rollback_to_the_root_restores_the_unrevised_design() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let (log1, _) = apply_transaction(&base, &RevisionLog::default(), proposal(vec![set("head/muzzle", "length", 0.9)]), ctx(&m, &p)).unwrap();
        let (log2, d2) = apply_transaction(&base, &log1, proposal(vec![RevisionOp::Rollback { to: RevisionId::root() }]), ctx(&m, &p)).unwrap();
        assert_eq!(d2, base);
        assert!(effective_chain(&log2).unwrap().is_empty());
        let (_, d3) = apply_transaction(&base, &log2, proposal(vec![set("tail", "length", 1.2)]), ctx(&m, &p)).unwrap();
        assert_eq!(d3.part(&part("head/muzzle")).unwrap().params["length"].value, base.part(&part("head/muzzle")).unwrap().params["length"].value);
    }

    #[test]
    fn a_sculpt_edit_is_recorded_and_rolled_back() {
        use thrum_gen_core::sculpt::SculptEdit;
        let (m, p) = (registry(), profiles());
        let base = design();
        let edit = SculptEdit::Set { name: "cheek.mass".into(), param: "amount".into(), value: 0.04 };
        let (log1, d1) = apply_transaction(&base, &RevisionLog::default(), proposal(vec![RevisionOp::Sculpt { edit: edit.clone() }]), ctx(&m, &p)).unwrap();
        assert_eq!(d1.sculpt, vec![edit.clone()]);
        let off = SculptEdit::Enable { name: "stop.groove".into(), enabled: false };
        let (log2, d2) = apply_transaction(&base, &log1, proposal(vec![RevisionOp::Sculpt { edit: off.clone() }]), ctx(&m, &p)).unwrap();
        assert_eq!(d2.sculpt, vec![edit, off]);
        // The overrides carry the edits to the mesh stage.
        assert_eq!(crate::resolve::resolve_overrides(&base, &d2).unwrap().sculpt, d2.sculpt);
        let first = log1.head.clone().unwrap();
        let (_, d3) = apply_transaction(&base, &log2, proposal(vec![RevisionOp::Rollback { to: first }]), ctx(&m, &p)).unwrap();
        assert_eq!(d3, d1, "rollback restores the stack edits at its target");
        let (_, d4) = apply_transaction(&base, &log2, proposal(vec![RevisionOp::Rollback { to: RevisionId::root() }]), ctx(&m, &p)).unwrap();
        assert!(d4.sculpt.is_empty());
        assert_eq!(d4, base);
        // A malformed edit is refused.
        let bad = SculptEdit::Set { name: "cheek.mass".into(), param: "colour".into(), value: 1.0 };
        assert!(apply_transaction(&base, &RevisionLog::default(), proposal(vec![RevisionOp::Sculpt { edit: bad }]), ctx(&m, &p)).is_err());
    }

    #[test]
    fn rollback_restores_the_earlier_design_exactly() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let (log1, d1) = apply_transaction(&base, &RevisionLog::default(), proposal(vec![set("head/muzzle", "length", 0.9)]), ctx(&m, &p)).unwrap();
        let first = log1.head.clone().unwrap();
        let (log2, d2) = apply_transaction(&base, &log1, proposal(vec![set("tail", "length", 1.2)]), ctx(&m, &p)).unwrap();
        assert_ne!(d1, d2);
        let (log3, d3) = apply_transaction(&base, &log2, proposal(vec![RevisionOp::Rollback { to: first.clone() }]), ctx(&m, &p)).unwrap();
        assert_eq!(d3, d1, "rollback restores the design at its target");
        assert_eq!(log3.revisions.len(), 3, "nothing is deleted");
        // Revisions after a rollback build on the restored design.
        let (_, d4) = apply_transaction(&base, &log3, proposal(vec![set("tail", "lift", 0.7)]), ctx(&m, &p)).unwrap();
        assert_eq!(d4.part(&part("tail")).unwrap().params["length"], d1.part(&part("tail")).unwrap().params["length"]);
        // Rollback to the empty root restores the base.
        let mut to_base = log3.clone();
        to_base.head = None;
        assert_eq!(apply(&base, &to_base, ctx(&m, &p)).unwrap(), base);
    }

    #[test]
    fn out_of_range_params_are_rejected() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let rejection = apply_transaction(&base, &RevisionLog::default(), proposal(vec![set("head/muzzle", "length", 5.0)]), ctx(&m, &p)).unwrap_err();
        assert!(
            rejection.findings.iter().any(|f| f.violated.contains(&"design.param_value".to_string()) && f.subject == Subject::Part(part("head/muzzle"))),
            "{rejection}"
        );
        let unknown = apply_transaction(&base, &RevisionLog::default(), proposal(vec![set("head/muzzle", "snout", 1.0)]), ctx(&m, &p)).unwrap_err();
        assert!(unknown.findings[0].summary.contains("snout"));
    }

    #[test]
    fn identity_drift_is_rejected_unless_allowed() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let eye = |d: &CreatureDesign| d.part(&part("head/eye.left")).unwrap().params["size"].value;
        let big = eye(&base) + 0.4;
        let rejection = apply_transaction(&base, &RevisionLog::default(), proposal(vec![set("head/eye.left", "size", big)]), ctx(&m, &p)).unwrap_err();
        assert!(
            rejection.findings.iter().any(|f| f.violated.contains(&"identity_guard".to_string()) && f.summary.contains("head/eye.left#size")),
            "{rejection}"
        );
        // A small move stays inside the tolerance.
        let small = eye(&base) + 0.01;
        assert!(apply_transaction(&base, &RevisionLog::default(), proposal(vec![set("head/eye.left", "size", small)]), ctx(&m, &p)).is_ok());
        // Allowed: the change commits, both eyes move (mirror), and the reference follows.
        let mut allowed = proposal(vec![set("head/eye.left", "size", big)]);
        allowed.allow_identity_change = vec!["head/eye.left".into(), "head/eye.right".into()];
        let (log, d) = apply_transaction(&base, &RevisionLog::default(), allowed, ctx(&m, &p)).unwrap();
        assert_eq!(eye(&d), big);
        assert_eq!(d.part(&part("head/eye.right")).unwrap().params["size"].value, big);
        assert_eq!(d.identity.signature.values["param:head/eye.left#size"].value, big);
        // A later unrelated revision is not rejected for the accepted change.
        assert!(apply_transaction(&base, &log, proposal(vec![set("tail", "length", 1.1)]), ctx(&m, &p)).is_ok());
    }

    #[test]
    fn diff_reports_exactly_the_changed_params() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let (_, d) = apply_transaction(&base, &RevisionLog::default(), proposal(vec![set("tail", "length", 1.2)]), ctx(&m, &p)).unwrap();
        let diff = diff(&base, &d);
        assert_eq!(diff.params.len(), 1, "{diff:?}");
        let change = &diff.params[0];
        assert_eq!((change.part.as_str(), change.param.as_str(), change.to), ("tail", "length", Some(1.2)));
        assert!(matches!(change.to_source, Some(Source::Revision(_))));
        assert!(diff.shapes.is_empty() && diff.relations.is_empty() && diff.intent.is_empty() && diff.surface.is_empty());
        assert!(super::diff(&d, &d).is_empty());
    }

    #[test]
    fn set_intent_re_resolves_from_the_base() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let juvenile = Impression::new("juvenile").unwrap();
        // Juvenile also scales the eyes, which are protected: the change must name them.
        let op = |w: f32| {
            let mut prop = proposal(vec![RevisionOp::SetIntent { impression: juvenile.clone(), weight: w }]);
            prop.allow_identity_change = vec!["head/eye.left".into(), "head/eye.right".into()];
            prop
        };
        let mut unallowed = op(1.0);
        unallowed.allow_identity_change.clear();
        let refused = apply_transaction(&base, &RevisionLog::default(), unallowed, ctx(&m, &p)).unwrap_err();
        assert!(refused.findings.iter().any(|f| f.violated.contains(&"identity_guard".to_string())), "{refused}");
        let (_, young) = apply_transaction(&base, &RevisionLog::default(), op(1.0), ctx(&m, &p)).unwrap();
        let (log, old) = apply_transaction(&base, &RevisionLog::default(), op(0.0), ctx(&m, &p)).unwrap();
        let muzzle = |d: &CreatureDesign| d.part(&part("head/muzzle")).unwrap().params["length"].value;
        assert!(muzzle(&young) < muzzle(&old));
        // Setting the same weight again changes nothing: effects never compound.
        let (_, again) = apply_transaction(&base, &log, op(0.0), ctx(&m, &p)).unwrap();
        assert_eq!(muzzle(&again), muzzle(&old));
        let bad = apply_transaction(&base, &RevisionLog::default(), op(1.5), ctx(&m, &p)).unwrap_err();
        assert!(bad.findings.iter().any(|f| f.violated.contains(&"design.impression".to_string())));
    }

    #[test]
    fn tampered_logs_are_refused() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let (mut log, _) = apply_transaction(&base, &RevisionLog::default(), proposal(vec![set("tail", "length", 1.2)]), ctx(&m, &p)).unwrap();
        log.revisions[0].reason = "something else".into();
        assert!(matches!(apply(&base, &log, ctx(&m, &p)), Err(RevisionError::IdMismatch { .. })));
    }

    #[test]
    fn set_module_rebuilds_params_from_the_new_schema() {
        let (m, p) = (registry(), profiles());
        let base = design();
        let op = RevisionOp::SetModule { part: part("head/ear.left"), module: ModuleId::new("ear.pricked").unwrap() };
        let (_, d) = apply_transaction(&base, &RevisionLog::default(), proposal(vec![op]), ctx(&m, &p)).unwrap();
        for side in ["head/ear.left", "head/ear.right"] {
            let ear = d.part(&part(side)).unwrap();
            assert_eq!(ear.module.as_str(), "ear.pricked");
            assert!(ear.params.contains_key("tip"), "new parameter created from the schema");
            assert!(ear.params.contains_key("length"), "shared parameter kept");
            assert!(!ear.params.contains_key("droop"), "parameter the new module lacks is dropped");
        }
    }
}
