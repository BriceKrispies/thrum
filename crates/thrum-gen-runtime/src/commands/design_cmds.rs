//! The authoring commands (docs/design-ir.md, section 14): `design *` reads the resolved Creature
//! Design IR, `profile *` and `library *` the art-direction profiles and construction modules it is
//! built from, and `revise *` records semantic revisions in the creature document, previewed and
//! applied transactionally, with the measured effect on the realized creature.

use super::handlers::{creature_param, quality, summary, QUALITIES};
use super::render_cmds::at_tick;
use super::{art_param, def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::design::{self as d, DesignedAnatomy};
use crate::session::Session;
use crate::synth::SynthOptions;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use thrum_gen_core::{CreatureDocument, MeshQuality, OntogenError, Result, Severity};
use thrum_gen_design::revise::effective_chain;
use thrum_gen_design::{
    apply, apply_transaction, diff, Author, AuthorKind, Category, CreatureDesign, DesignContext, DesignDiff, DesignRevision, Finding, IssueId, LevelMask,
    Param, PartId, ProposedRevision, Rejection, RevisionId, RevisionLog, RevisionOp, Subject,
};

// ------------------------------------------------------------------ shared

/// The creature (at `tick` when given) and its designed anatomy under the session's profiles.
fn designed_of(session: &mut Session, p: &Params) -> Result<(CreatureDocument, DesignedAnatomy)> {
    let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
    let designed = session.synth.designed(&doc, LevelMask::ALL)?;
    Ok((doc, designed))
}

pub(super) fn tick_param() -> super::ParamSpec {
    opt("tick", Ty::U64, "Developmental tick to read the design at: earlier than now rewinds, later advances (in memory only).")
}

fn part_id(text: &str, param: &str) -> Result<PartId> {
    PartId::new(text).map_err(|e| {
        OntogenError::new("command.invalid_param", format!("`{text}` is not a part id: {e}"))
            .subject(param)
            .hint("part ids are lowercase paths such as `head/ear.left` or `limb.hind.left/haunch`; `design parts` lists them")
    })
}

/// A part of `design`, or `design.part_unknown` naming it and the parts that are close.
pub(super) fn known_part(design: &CreatureDesign, text: &str) -> Result<PartId> {
    let id = part_id(text, "part")?;
    if design.part(&id).is_some() {
        return Ok(id);
    }
    let first = text.split('/').next().unwrap_or(text);
    let mut near: Vec<String> = design.plan.parts.keys().filter(|k| k.as_str().starts_with(first) || k.leaf() == id.leaf()).map(ToString::to_string).collect();
    if near.is_empty() {
        near = design.plan.parts.keys().filter(|k| !k.as_str().contains('/')).map(ToString::to_string).collect();
    }
    Err(OntogenError::new("design.part_unknown", format!("the creature's design has no part `{text}`"))
        .subject(text.to_string())
        .hint(format!("parts like it: {}; `design parts` lists every part", near.join(", "))))
}

fn subject_touches(subject: &Subject, part: &PartId, design: &CreatureDesign) -> bool {
    match subject {
        Subject::Part(p) => p == part,
        Subject::Relation(r) => design.relation(r).is_some_and(|r| &r.a == part || &r.b == part),
        Subject::Design => false,
    }
}

fn param_json(name: &str, p: &Param, default: Option<&Param>) -> Value {
    json!({
        "name": name, "value": p.value, "default": default.map(|x| x.value), "base": p.base,
        "range": [p.range.lo(), p.range.hi()], "unit": p.unit, "source": p.source, "base_source": p.base_source,
        "binding": p.binding.to_string(), "binding_detail": p.binding,
    })
}

fn relations_of(design: &CreatureDesign, part: &PartId) -> Vec<Value> {
    design
        .plan
        .relations
        .iter()
        .filter(|r| &r.a == part || &r.b == part)
        .map(|r| json!({ "id": r.id, "kind": r.kind, "a": r.a, "b": r.b, "end": if &r.a == part { "a" } else { "b" } }))
        .collect()
}

// ------------------------------------------------------------------ design *

fn design_show(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let (doc, dz) = designed_of(s, p)?;
        Ok(json!({
            "creature": summary(&doc),
            "base_profile": doc.design_profile(),
            "profile": dz.design.profile,
            "revision_head": dz.log.head,
            "revisions": dz.log.revisions.len(),
            "design_hash": dz.design.hash()?,
            "default_design_hash": dz.default.hash()?,
            "overrides": dz.overrides,
            "design": dz.design,
        }))
    })
}

const LEVEL_NAMES: &[&str] = &["primary", "secondary", "tertiary"];

fn design_parts(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let (doc, dz) = designed_of(s, p)?;
        let level = p.str("level");
        let class = p.str("class");
        let rows: Vec<Value> = dz
            .design
            .plan
            .parts
            .values()
            .filter(|x| level.is_none_or(|l| x.level.name() == l))
            .filter(|x| class.is_none_or(|c| x.class.name() == c))
            .map(|x| {
                json!({
                    "id": x.id, "level": x.level, "class": x.class, "module": x.module,
                    "params": x.params.keys().collect::<Vec<_>>(), "protected": x.protected,
                    "revised": x.params.values().any(|q| q.source.is_revision()) || x.shape.values().any(|t| t.source.is_revision()),
                    "mirror": dz.design.mirror_of(&x.id),
                })
            })
            .collect();
        Ok(json!({ "creature": summary(&doc), "count": rows.len(), "parts": rows }))
    })
}

fn design_part(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let (doc, dz) = designed_of(s, p)?;
        let id = known_part(&dz.design, p.need("part")?)?;
        let part = dz.design.part(&id).expect("known part");
        let default = dz.default.part(&id);
        let params: Vec<Value> = part.params.iter().map(|(name, q)| param_json(name, q, default.and_then(|x| x.params.get(name)))).collect();
        let children: Vec<&PartId> = dz.design.plan.parts.keys().filter(|k| dz.design.structural_parent(k) == Some(&id)).collect();
        let mut findings: Vec<Finding> = thrum_gen_anatomy::validate_relations(&dz.design, &dz.graph);
        findings.extend(thrum_gen_anatomy::validate_modules(&dz.design, &dz.graph));
        findings.retain(|f| subject_touches(&f.subject, &id, &dz.design));
        Ok(json!({
            "creature": summary(&doc),
            "part": {
                "id": part.id, "level": part.level, "class": part.class, "module": part.module, "anatomy": part.anatomy,
                "protected": part.protected, "params": params, "shape": part.shape, "corrections": part.corrections,
            },
            "mirror": dz.design.mirror_of(&id),
            "structural_parent": dz.design.structural_parent(&id),
            "children": children,
            "relations": relations_of(&dz.design, &id),
            "realized": d::anatomy_measure(&dz.design, &dz.graph, &id),
            "findings": findings,
        }))
    })
}

fn design_relations(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let (doc, dz) = designed_of(s, p)?;
        let part = match p.str("part") {
            Some(t) => Some(known_part(&dz.design, t)?),
            None => None,
        };
        let keep = |a: &PartId, b: &PartId| part.as_ref().is_none_or(|x| x == a || x == b);
        let relations: Vec<Value> = dz
            .design
            .plan
            .relations
            .iter()
            .filter(|r| keep(&r.a, &r.b))
            .map(|r| {
                let default = dz.default.relation(&r.id).map(|x| &x.kind);
                json!({ "id": r.id, "kind": r.kind, "a": r.a, "b": r.b, "revised": default != Some(&r.kind) })
            })
            .collect();
        let findings: Vec<Finding> = thrum_gen_anatomy::validate_relations(&dz.design, &dz.graph)
            .into_iter()
            .filter(|f| part.as_ref().is_none_or(|x| subject_touches(&f.subject, x, &dz.design)))
            .collect();
        Ok(json!({ "creature": summary(&doc), "count": relations.len(), "relations": relations, "findings": findings,
            "junctions": head_junctions(&dz.graph) }))
    })
}

/// The head form's junctions (docs/sculptural-anatomy.md section 2): each record as the head form
/// uses it, with the relation id `set_relation` edits it by and whether the archetype or a revision
/// edited it. Empty without a head on the head form.
pub(crate) fn head_junctions(graph: &thrum_gen_core::AnatomyGraph) -> Vec<Value> {
    let Some(f) = thrum_gen_design::head_form::selected(graph).then(|| thrum_gen_design::head_form::HeadForm::from_graph(graph)).flatten() else {
        return Vec::new();
    };
    f.table
        .iter()
        .map(|j| json!({ "relation": thrum_gen_design::junction::relation_id(j), "junction": j, "edited": graph.junctions.contains_key(&j.id) }))
        .collect()
}

fn design_intent(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let (doc, dz) = designed_of(s, p)?;
        let profiles = s.synth.profiles();
        let profile = profiles.set.get(&dz.design.profile.id);
        let impressions: Vec<Value> = dz
            .design
            .intent
            .impressions
            .iter()
            .map(|(imp, w)| {
                let rule = profile.and_then(|pr| pr.intent_rules.iter().find(|r| &r.impression == imp));
                let mapping = profile.and_then(|pr| pr.impressions.get(imp));
                json!({
                    "impression": imp, "weight": w, "default_weight": dz.default.intent.impressions.get(imp),
                    "rule": rule.map(|r| json!({ "id": r.id(), "explanation": r.explanation, "effects": r.effects })),
                    "mapping": mapping,
                })
            })
            .collect();
        Ok(json!({
            "creature": summary(&doc), "profile": dz.design.profile, "impressions": impressions,
            "intent": dz.design.intent, "identity": dz.design.identity.signature,
        }))
    })
}

/// Does `op` edit `part` (or its mirror) and, when given, `param`?
fn op_touches(op: &RevisionOp, part: &PartId, mirror: Option<&PartId>, param: Option<&str>) -> bool {
    let on = |p: &PartId| p == part || Some(p) == mirror;
    match op {
        RevisionOp::SetParam { part: p, param: q, .. } | RevisionOp::ScaleParam { part: p, param: q, .. } => on(p) && param.is_none_or(|x| x == q),
        RevisionOp::SetModule { part: p, .. } | RevisionOp::MeshCorrection { part: p, .. } => on(p),
        RevisionOp::SetShape { part: p, .. } => on(p) && param.is_none(),
        RevisionOp::SetRelation { relation, .. } => param.is_none() && (on(relation.a()) || on(relation.b())),
        // These re-resolve every intent- and profile-sourced value.
        RevisionOp::SetIntent { .. } | RevisionOp::SetProfile { .. } => true,
        RevisionOp::SetSurface { .. } | RevisionOp::Sculpt { .. } | RevisionOp::Rollback { .. } => false,
    }
}

fn design_explain(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let (doc, dz) = designed_of(s, p)?;
        let id = known_part(&dz.design, p.need("part")?)?;
        let part = dz.design.part(&id).expect("known part");
        let default = dz.default.part(&id);
        let wanted = p.str("param");
        if let Some(name) = wanted {
            if !part.params.contains_key(name) {
                return Err(OntogenError::new("design.param_unknown", format!("part `{id}` has no parameter `{name}`"))
                    .subjects([id.to_string(), format!("{id}#{name}")])
                    .hint(format!("parameters of `{id}` ({}): {}", part.module, part.params.keys().cloned().collect::<Vec<_>>().join(", "))));
            }
        }
        let mirror = dz.design.mirror_of(&id).cloned();
        let profiles = s.synth.profiles();
        let profile = profiles.set.get(&dz.design.profile.id);
        let schema = d::modules().get(&part.module);

        // Revisions on the effective chain that touched this part (or every intent value).
        let chain = effective_chain(&dz.log).map_err(d::revision_error)?;
        let revisions: Vec<&DesignRevision> =
            chain.iter().map(|&i| &dz.log.revisions[i]).filter(|r| r.ops.iter().any(|op| op_touches(op, &id, mirror.as_ref(), wanted))).collect();

        let params: Vec<Value> = part
            .params
            .iter()
            .filter(|(name, _)| wanted.is_none_or(|w| w == name.as_str()))
            .map(|(name, q)| {
                let before = default.and_then(|x| x.params.get(name));
                let mut sources = vec![json!({ "stage": "declared", "by": part.module, "value": q.base, "source": q.base_source })];
                if let Some(b) = before.filter(|b| b.value != b.base) {
                    sources.push(json!({ "stage": "art direction", "value": b.value, "source": b.source }));
                }
                for r in revisions.iter().filter(|r| r.ops.iter().any(|op| op_touches(op, &id, mirror.as_ref(), Some(name)))) {
                    let ops: Vec<&RevisionOp> = r.ops.iter().filter(|op| op_touches(op, &id, mirror.as_ref(), Some(name))).collect();
                    sources.push(json!({ "stage": "revision", "revision": r.id, "reason": r.reason, "author": r.author, "ops": ops }));
                }
                sources.push(json!({ "stage": "resolved", "value": q.value, "source": q.source }));
                let mut v = param_json(name, q, before);
                v["sources"] = json!(sources);
                v["spec"] = json!(schema.and_then(|sc| sc.param_for(&id, name)));
                v
            })
            .collect();

        // Profile rules whose effects select this part.
        let mut rules = Vec::new();
        if let Some(pr) = profile {
            let selects = |t: &thrum_gen_design::profile::TargetRef| {
                t.select.selects(&id, part.class)
                    && match (&t.aspect, wanted) {
                        (thrum_gen_design::profile::Aspect::Param(n), Some(w)) => n == w,
                        (thrum_gen_design::profile::Aspect::Shape(_), Some(_)) => false,
                        _ => true,
                    }
            };
            for r in &pr.intent_rules {
                let effects: Vec<_> = r.effects.iter().filter(|e| selects(&e.target)).collect();
                if !effects.is_empty() {
                    rules.push(json!({
                        "rule": r.id(), "kind": "intent", "impression": r.impression,
                        "weight": dz.design.intent.impressions.get(&r.impression), "explanation": r.explanation, "effects": effects,
                    }));
                }
            }
            for r in &pr.exaggeration {
                let effects: Vec<_> = r.effects.iter().filter(|e| selects(&e.target)).collect();
                if !effects.is_empty() {
                    rules.push(json!({ "rule": r.id, "kind": "exaggeration", "explanation": r.explanation, "effects": effects }));
                }
            }
        }
        let shape: Vec<Value> = part
            .shape
            .iter()
            .filter(|_| wanted.is_none())
            .map(|(aspect, t)| json!({ "target": aspect, "value": t, "default": default.and_then(|x| x.shape.get(aspect)) }))
            .collect();
        Ok(json!({
            "creature": summary(&doc),
            "part": id,
            "module": part.module,
            "module_context": schema.map(|sc| &sc.context),
            "level": part.level,
            "class": part.class,
            "anatomy": part.anatomy,
            "protected": part.protected,
            "mirror": mirror,
            "structural_parent": dz.design.structural_parent(&id),
            "params": params,
            "shape": shape,
            "relations": relations_of(&dz.design, &id),
            "rules": rules,
            "profile": dz.design.profile,
            "revisions": revisions.iter().map(|r| json!({ "id": r.id, "seq": r.seq, "reason": r.reason, "ops": r.ops })).collect::<Vec<_>>(),
            "realized": d::anatomy_measure(&dz.design, &dz.graph, &id),
        }))
    })
}

/// A design named by a `design diff` reference: `default` or `rev-<16 hex>` (of `--creature`), or
/// a creature reference (its resolved design).
fn design_ref(session: &mut Session, p: &Params, reference: &str) -> Result<(CreatureDesign, String)> {
    let mut base = || -> Result<(CreatureDocument, DesignedAnatomy)> {
        let creature = p.str("creature").ok_or_else(|| {
            OntogenError::new("command.missing_param", format!("`{reference}` names a revision, so `creature` is needed")).subject("creature")
        })?;
        let doc = session.load_creature(creature)?;
        let dz = session.synth.designed(&doc, LevelMask::ALL)?;
        Ok((doc, dz))
    };
    if reference == "default" {
        let (_, dz) = base()?;
        return Ok((dz.default, "default".to_string()));
    }
    if reference.starts_with("rev-") {
        let rev = RevisionId::parse(reference)
            .map_err(|e| OntogenError::new("command.invalid_param", format!("`{reference}` is not a revision id: {e}")).subject(reference.to_string()))?;
        let (_, dz) = base()?;
        if !dz.log.revisions.iter().any(|r| r.id == rev) {
            return Err(OntogenError::new("revision.unknown", format!("the creature's log has no revision `{rev}`"))
                .subject(rev.to_string())
                .hint("`revise log` lists the revisions"));
        }
        let log = RevisionLog { revisions: dz.log.revisions.clone(), head: Some(rev.clone()) };
        let profiles = session.synth.profiles();
        let design = apply(&dz.default, &log, DesignContext { modules: d::modules(), profiles: &profiles.set }).map_err(d::revision_error)?;
        return Ok((design, rev.to_string()));
    }
    let doc = session.load_creature(reference)?;
    let dz = session.synth.designed(&doc, LevelMask::ALL)?;
    Ok((dz.design, format!("{}@{}", doc.creature_id, d::head_label(&dz.log))))
}

fn design_diff(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let (a, la) = design_ref(s, p, p.need("a")?)?;
        let (b, lb) = design_ref(s, p, p.need("b")?)?;
        let delta = diff(&a, &b);
        Ok(json!({ "a": la, "b": lb, "a_hash": a.hash()?, "b_hash": b.hash()?, "empty": delta.is_empty(), "diff": delta }))
    })
}

// ------------------------------------------------------------------ profile *, library *

fn profile_list(session: &mut Session, _p: &Params) -> Result<Value> {
    let profiles = session.synth.profiles();
    Ok(json!({ "profiles": profiles.info, "problems": profiles.problems, "dirs": session.synth.profile_dirs }))
}

fn profile_show(session: &mut Session, p: &Params) -> Result<Value> {
    let profiles = session.synth.profiles();
    let (profile, source) = d::resolve_profile(&profiles, p.need("profile")?)?;
    Ok(json!({ "id": profile.id, "hash": profile.hash(), "source": source, "profile": profile }))
}

fn library_list(_session: &mut Session, _p: &Params) -> Result<Value> {
    let modules: Vec<Value> = d::modules()
        .iter()
        .map(|m| {
            let kinds: serde_json::Map<String, Value> =
                m.parts.iter().map(|k| (k.kind.clone(), json!(k.params.iter().map(|x| x.name.as_str()).collect::<Vec<_>>()))).collect();
            json!({ "id": m.id, "classes": m.context.classes, "structures": m.context.structures,
                "params": m.params.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), "parts": kinds })
        })
        .collect();
    Ok(json!({ "count": modules.len(), "modules": modules }))
}

fn library_show(_session: &mut Session, p: &Params) -> Result<Value> {
    let name = p.need("module")?;
    let module = d::modules().iter().find(|m| m.id.as_str() == name).ok_or_else(|| {
        OntogenError::new("library.module_unknown", format!("the construction library has no module `{name}`"))
            .subject(name.to_string())
            .hint(format!("modules: {}", d::modules().iter().map(|m| m.id.to_string()).collect::<Vec<_>>().join(", ")))
    })?;
    Ok(json!({ "module": module }))
}

// ------------------------------------------------------------------ revise *

fn invalid_ops(message: String) -> OntogenError {
    OntogenError::new("command.invalid_param", message).subject("ops").hint(
        "`ops` is a JSON array of revision ops (or a file holding one, or an object {ops, reason, allow_identity_change, resolves}); \
         ops: {\"op\":\"set_param\",\"part\",\"param\",\"value\"}, {\"op\":\"scale_param\",\"part\",\"param\",\"factor\"}, \
         {\"op\":\"set_module\",\"part\",\"module\"}, {\"op\":\"set_intent\",\"impression\",\"weight\"}, \
         {\"op\":\"set_shape\",\"part\",\"target\",\"value\"}, {\"op\":\"set_relation\",\"relation\",\"field\",\"value\"}, \
         {\"op\":\"set_surface\",\"key\",\"value\"}, {\"op\":\"set_profile\",\"profile\"}, {\"op\":\"mesh_correction\",\"part\",\"correction\"} \
         (schemas/revision.schema.json)",
    )
}

pub(super) fn author_of(session: &Session, p: &Params) -> Author {
    let kind = match p.str("author_kind") {
        Some("human") => AuthorKind::Human,
        Some("tool") => AuthorKind::Tool,
        _ => AuthorKind::Agent,
    };
    Author { kind, name: p.str("author").map_or_else(|| session.origin.clone(), str::to_string) }
}

/// The proposal a `revise preview|apply` call describes.
fn proposal(session: &Session, p: &Params) -> Result<ProposedRevision> {
    let raw = match p.json("ops") {
        Some(Value::String(path)) => d::read_json_file(Path::new(path), "ops")?,
        Some(v) => v.clone(),
        None => return Err(invalid_ops("give the revision's ops in `ops`".to_string())),
    };
    let mut extra = Map::new();
    let ops_value = match raw {
        Value::Array(_) => raw,
        Value::Object(o) if o.contains_key("op") => Value::Array(vec![Value::Object(o)]),
        Value::Object(mut o) => {
            let ops = o.remove("ops").ok_or_else(|| invalid_ops("the `ops` object has no `ops` array".to_string()))?;
            extra = o;
            ops
        }
        other => return Err(invalid_ops(format!("`ops` must be an array or object, got `{other}`"))),
    };
    let ops: Vec<RevisionOp> = serde_json::from_value(ops_value).map_err(|e| invalid_ops(format!("the revision ops do not parse: {e}")))?;
    if ops.is_empty() {
        return Err(invalid_ops("a revision needs at least one op".to_string()));
    }
    let reason = p.str("reason").map(str::to_string).or_else(|| extra.get("reason").and_then(Value::as_str).map(str::to_string));
    let reason = reason.filter(|r| !r.trim().is_empty()).ok_or_else(|| {
        OntogenError::new("command.missing_param", "a revision needs a `reason`: why the design should change")
            .subject("reason")
            .hint("the reason is recorded with the revision and enters its id")
    })?;
    let strings = |key: &str| -> Vec<String> {
        extra.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    let mut allow = strings("allow_identity_change");
    allow.extend(p.list("allow_identity_change").unwrap_or_default());
    let allow = d::allow_with_mirrors(allow);
    let mut resolves = Vec::new();
    for text in strings("resolves").into_iter().chain(p.list("resolves").unwrap_or_default()) {
        resolves.push(
            IssueId::parse(&text).map_err(|e| OntogenError::new("command.invalid_param", format!("`{text}` is not an issue id: {e}")).subject("resolves"))?,
        );
    }
    Ok(ProposedRevision { ops, reason, author: author_of(session, p), resolves, allow_identity_change: allow })
}

/// A copy of `doc` whose design records `log`, with its descriptors (the material a palette pin
/// selects) and hashes recomputed.
pub(super) fn with_log(doc: &CreatureDocument, log: &RevisionLog) -> Result<CreatureDocument> {
    let mut out = doc.clone();
    d::record_design(&mut out, doc.design_profile(), log)?;
    Ok(out)
}

/// Parts a design diff touches, with their mirrors.
fn affected_parts(before: &CreatureDesign, delta: &DesignDiff) -> BTreeSet<PartId> {
    let mut out = BTreeSet::new();
    out.extend(delta.params.iter().map(|c| c.part.clone()));
    out.extend(delta.shapes.iter().map(|c| c.part.clone()));
    out.extend(delta.modules.iter().map(|c| c.part.clone()));
    out.extend(delta.corrections.iter().cloned());
    for r in &delta.relations {
        out.insert(r.relation.a().clone());
        out.insert(r.relation.b().clone());
    }
    let mirrors: Vec<PartId> = out.iter().filter_map(|p| before.mirror_of(p).cloned()).collect();
    out.extend(mirrors);
    out
}

/// The measured effect of a revision: anatomy measurements of the affected design parts and the
/// mesh parts whose vertices changed.
fn measure_effect(
    session: &mut Session,
    p: &Params,
    doc: &CreatureDocument,
    candidate: &CreatureDocument,
    before: &CreatureDesign,
    after: &CreatureDesign,
    affected: &BTreeSet<PartId>,
) -> Result<Value> {
    let opts = SynthOptions::new(if p.has("quality") { quality(p) } else { MeshQuality::Low }, 16);
    let a = session.synth.synthesize(doc, opts)?;
    let b = session.synth.synthesize(candidate, opts)?;
    let anatomy: Vec<Value> = affected
        .iter()
        .map(|id| {
            let x = d::anatomy_measure(before, &a.geometry.graph, id);
            let y = d::anatomy_measure(after, &b.geometry.graph, id);
            let ratio = match (&x, &y) {
                (Some(x), Some(y)) if x.volume_m3 > 0.0 => Some(y.volume_m3 / x.volume_m3),
                _ => None,
            };
            json!({ "part": id, "before": x, "after": y, "volume_ratio": ratio })
        })
        .collect();
    let (ma, mb) = (d::mesh_part_measures(&a.geometry.mesh), d::mesh_part_measures(&b.geometry.mesh));
    let names: BTreeSet<&String> = ma.keys().chain(mb.keys()).collect();
    let mut changed = Vec::new();
    let mut unchanged = Vec::new();
    for name in names {
        let (x, y) = (ma.get(name), mb.get(name));
        if x == y {
            unchanged.push(name.clone());
        } else {
            changed.push(json!({ "part": name, "before": x, "after": y }));
        }
    }
    Ok(json!({
        "quality": opts.quality.name(),
        "geometry_hash": { "before": a.geometry.geometry_hash, "after": b.geometry.geometry_hash },
        "anatomy": anatomy,
        "mesh_parts_changed": changed,
        "mesh_parts_unchanged": unchanged,
        "unrealized": b.unrealized,
    }))
}

struct Evaluated {
    doc: CreatureDocument,
    base: DesignedAnatomy,
    outcome: std::result::Result<(RevisionLog, CreatureDesign), Rejection>,
}

/// Check `proposed` against `base`: the palette sugar translated to the palette pin, which as an
/// identity change needs `palette` in `allow_identity_change`; then the transactional apply.
pub(super) fn check_proposal(
    session: &mut Session,
    doc: &CreatureDocument,
    base: &DesignedAnatomy,
    mut proposed: ProposedRevision,
) -> Result<std::result::Result<(RevisionLog, CreatureDesign), Rejection>> {
    let pinned = d::translate_palette_ops(doc.inline_species()?, &mut proposed.ops)?;
    let moved: Vec<&String> = pinned.iter().filter(|id| **id != doc.material.palette).collect();
    if !moved.is_empty() && !proposed.allow_identity_change.iter().any(|k| k == "palette") {
        let finding = Finding::deterministic("revise.identity:palette", Subject::Design, Category::ArtDirection, Severity::Error)
            .summary(format!(
                "identity value `palette` would move from {} to {}; name it in allow_identity_change to permit this",
                doc.material.palette, moved[0]
            ))
            .violating("identity_guard");
        return Ok(Err(Rejection { findings: vec![finding] }));
    }
    let profiles = session.synth.profiles();
    Ok(apply_transaction(&base.default, &base.log, proposed, DesignContext { modules: d::modules(), profiles: &profiles.set }))
}

fn evaluate(session: &mut Session, p: &Params, proposed: ProposedRevision) -> Result<Evaluated> {
    let doc = session.load_creature(p.need("creature")?)?;
    let base = session.synth.designed(&doc, LevelMask::ALL)?;
    let outcome = check_proposal(session, &doc, &base, proposed)?;
    Ok(Evaluated { doc, base, outcome })
}

fn accepted_json(session: &mut Session, p: &Params, ev: &Evaluated, log: &RevisionLog, design: &CreatureDesign) -> Result<Value> {
    let revision = log.revisions.last();
    let delta = diff(&ev.base.design, design);
    let affected = affected_parts(&ev.base.design, &delta);
    let measurements = if p.bool_or("measure", true) {
        let candidate = with_log(&ev.doc, log)?;
        measure_effect(session, p, &ev.doc, &candidate, &ev.base.design, design, &affected)?
    } else {
        Value::Null
    };
    Ok(json!({
        "accepted": true, "findings": [], "revision": revision, "head": log.head,
        "diff": delta, "affected_parts": affected, "measurements": measurements, "design_hash": design.hash()?,
    }))
}

fn revise_preview(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let proposed = proposal(s, p)?;
        let ev = evaluate(s, p, proposed)?;
        let mut result = match &ev.outcome {
            Ok((log, design)) => accepted_json(s, p, &ev, log, design)?,
            Err(rejection) => json!({
                "accepted": false, "findings": rejection.findings, "subjects": d::finding_subjects(&rejection.findings),
                "message": rejection.to_string(),
            }),
        };
        result["creature"] = summary(&ev.doc);
        result["written"] = json!(false);
        Ok(result)
    })
}

/// Where `revise apply|rollback` writes: `out`, else the creature reference itself when it is a
/// file or a named handle (an automatic `mem:<id>@<hash>` snapshot is immutable, so a new one is kept).
fn write_target(p: &Params) -> Option<String> {
    p.str("out").map(str::to_string).or_else(|| {
        let c = p.str("creature")?;
        (!(c.starts_with("mem:") && c.contains('@'))).then(|| c.to_string())
    })
}

fn commit(session: &mut Session, p: &Params, proposed: ProposedRevision) -> Result<Value> {
    let ev = evaluate(session, p, proposed)?;
    let (log, design) = match &ev.outcome {
        Ok(x) => x.clone(),
        Err(rejection) => return Err(d::rejection_error(rejection)),
    };
    let mut result = accepted_json(session, p, &ev, &log, &design)?;
    let mut doc = ev.doc.clone();
    let profile = doc.design_profile().to_string();
    d::record_design(&mut doc, &profile, &log)?;
    if let Some(head) = &log.head {
        doc.provenance.operations.push(format!("revise:{head}"));
    }
    let target = write_target(p);
    let (handle, out) = session.store_creature(&doc, target.as_deref())?;
    result["state_hash_before"] = json!(ev.doc.hashes.state);
    result["state_hash_after"] = json!(doc.hashes.state);
    result["handle"] = json!(handle);
    result["out"] = json!(out);
    result["written"] = json!(true);
    result["creature"] = summary(&doc);
    Ok(result)
}

fn revise_apply(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let proposed = proposal(s, p)?;
        commit(s, p, proposed)
    })
}

fn revise_rollback(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let text = p.need("to")?;
        let parsed = if text == "root" { Ok(RevisionId::root()) } else { RevisionId::parse(text) };
        let to = parsed.map_err(|e| {
            OntogenError::new("command.invalid_param", format!("`{text}` is not a revision id: {e}"))
                .subject("to")
                .hint("`revise log` lists the revision ids; rolling back appends a revision that restores that one")
        })?;
        let reason = p.str("reason").map_or_else(
            || if to.is_root() { "roll back to the design before any revision".to_string() } else { format!("roll back to {to}") },
            str::to_string,
        );
        let proposed = ProposedRevision {
            ops: vec![RevisionOp::Rollback { to }],
            reason,
            author: author_of(s, p),
            resolves: Vec::new(),
            allow_identity_change: d::allow_with_mirrors(p.list("allow_identity_change").unwrap_or_default()),
        };
        commit(s, p, proposed)
    })
}

fn revise_log(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let log = d::revision_log(&doc)?;
    let chain = effective_chain(&log).map_err(d::revision_error)?;
    let effective: BTreeSet<usize> = chain.iter().copied().collect();
    let rows: Vec<Value> = log
        .revisions
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mut v = serde_json::to_value(r).unwrap_or(Value::Null);
            v["effective"] = json!(effective.contains(&i));
            v
        })
        .collect();
    let mut touched: BTreeMap<String, usize> = BTreeMap::new();
    for &i in &chain {
        for op in &log.revisions[i].ops {
            let key = match op {
                RevisionOp::SetParam { part, .. }
                | RevisionOp::ScaleParam { part, .. }
                | RevisionOp::SetModule { part, .. }
                | RevisionOp::SetShape { part, .. }
                | RevisionOp::MeshCorrection { part, .. } => part.to_string(),
                RevisionOp::SetRelation { relation, .. } => relation.to_string(),
                RevisionOp::SetSurface { key, .. } => format!("surface:{key}"),
                RevisionOp::SetIntent { impression, .. } => format!("intent:{impression}"),
                RevisionOp::SetProfile { profile } => format!("profile:{profile}"),
                RevisionOp::Sculpt { edit } => format!("sculpt:{}", edit.target()),
                RevisionOp::Rollback { .. } => continue,
            };
            *touched.entry(key).or_default() += 1;
        }
    }
    Ok(json!({
        "creature": summary(&doc), "profile": doc.design_profile(), "head": log.head, "count": log.revisions.len(),
        "effective_chain": chain.iter().map(|&i| &log.revisions[i].id).collect::<Vec<_>>(),
        "chain_hash": d::chain_hash(&log)?, "touched": touched, "revisions": rows,
    }))
}

// ------------------------------------------------------------------ specs

fn revise_params(write: bool) -> Vec<super::ParamSpec> {
    let mut v = vec![
        creature_param(),
        req("ops", Ty::Json, "The revision's ops: a JSON array of ops, one op object, an object {ops, reason, allow_identity_change, resolves}, or a path to a JSON file holding any of these. Ops (schemas/revision.schema.json): set_param {part, param, value}, scale_param {part, param, factor} (relative: keeps its meaning as the creature grows), set_module {part, module}, set_intent {impression, weight}, set_shape {part, target, value}, set_relation {relation, field, value} (also a head form junction by its relation id, `design relations` lists them: fields width, valley, strength, reach, profile 0 quadratic 1 cubic 2 circular, continuity 0 smooth 1 crease 2 lip, continuity_deg), set_surface {key, value} (look.*, marking.*, material.*, color.* keys of the material stage; `palette`), set_profile {profile}, mesh_correction {part, correction}, sculpt {edit} (the head's sculpt stack, docs/head-sculpt.md: add {op, after}, set {name, param, value}, enable {name, enabled}, remove {name}). Part-level ops on a mirrored part apply to its counterpart too.").follows("assets/gen/schemas/revision.schema.json"),
        opt("reason", Ty::Str, "Why the design should change (recorded; enters the revision id). Required unless the `ops` object carries `reason`."),
        opt("allow_identity_change", Ty::List, "Identity-signature keys this revision may move: `archetype`, `palette`, `markings`, `protected`, `param:<part>#<param>`, or a part id (all of its parameters). Without it, a revision that moves a signature value beyond its tolerance is rejected."),
        opt("resolves", Ty::List, "Issue ids (`iss-<16 hex>`) of critique findings this revision addresses."),
        opt("author", Ty::Str, "Author name recorded with the revision (default: the session origin, e.g. `cli`)."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "agent", "Kind of author."),
        def("measure", Ty::Bool, "true", "Synthesize the creature before and after and report the measured effect (anatomy volumes of the affected parts, mesh parts whose vertices changed)."),
        def("quality", Ty::Enum(QUALITIES), "low", "Mesh quality of the measurement."),
        art_param(),
    ];
    if write {
        v.push(opt("out", Ty::Path, "Where to write the revised creature: a file path, or `mem:<name>`/`live:<name>`. Default: the `creature` reference itself when it is a file or a named handle (written in place); for an automatic `mem:<id>@<hash>` snapshot a new snapshot is kept."));
    }
    v
}

pub fn specs() -> Vec<CommandSpec> {
    let part_help = "Part id (docs/design-ir.md, section 2), e.g. `head/ear.left`, `limb.hind.left/haunch`; `design parts` lists them.";
    vec![
        CommandSpec::new(
            "design.show",
            "The creature's resolved Creature Design IR (ontogen.design/1): identity, intent, parts and relations, surface, behaviour, profile, with the overrides the recorded revisions resolve to.",
            vec![creature_param(), tick_param(), art_param()],
            "`design` (the resolved design), `design_hash`, `default_design_hash` (before revisions), `profile`, `base_profile`, `revision_head`, `revisions` (count), `overrides` (by binding), `creature`.",
            design_show,
        ),
        CommandSpec::new(
            "design.parts",
            "List the design's semantic parts: id, form level, region class, construction module and parameter names.",
            vec![creature_param(), opt("level", Ty::Enum(LEVEL_NAMES), "Only parts of this form level."), opt("class", Ty::Str, "Only parts of this region class (trunk, limb, extremity, head, face, neck, appendage, ornament, ...)."), tick_param(), art_param()],
            "`parts`: [{id, level, class, module, params, protected, revised, mirror}], `count`, `creature`.",
            design_parts,
        ),
        CommandSpec::new(
            "design.part",
            "One part in full: parameters with value, default, range, unit, source and binding; shape targets; relations touching it; its realized measurement; validator findings about it.",
            vec![creature_param(), req("part", Ty::Str, part_help), tick_param(), art_param()],
            "`part` {id, level, class, module, anatomy, protected, params: [{name, value, default, base, range, unit, source, base_source, binding}], shape, corrections}, `mirror`, `structural_parent`, `children`, `relations`, `realized` {source, nodes, elements, volume_m3, centroid, extent}, `findings` (relation and module validators), `creature`.",
            design_part,
        ),
        CommandSpec::new(
            "design.relations",
            "The anatomical relationship graph (attached_to, emerges_from, flows_into, mirrors, ...), optionally of one part, with the relation validators' findings on the realized anatomy.",
            vec![creature_param(), opt("part", Ty::Str, "Only relations with this part at either end."), tick_param(), art_param()],
            "`relations`: [{id, kind (with its data), a, b, revised}], `findings` (relation validators), `count`, `creature`, `junctions`: the head form's junction table as it is built [{relation (the id `set_relation` edits it by), junction {id, op, a, b, width, unit, profile, valley, reach, continuity, strength, scale}, edited}], empty without a head on the head form (docs/sculptural-anatomy.md section 2).",
            design_relations,
        ),
        CommandSpec::new(
            "design.intent",
            "What the design should convey: impression weights with the profile's intent rule and mapping for each, shape language, focal order, silhouette intent, detail budgets, and the identity signature the guard protects.",
            vec![creature_param(), tick_param(), art_param()],
            "`impressions`: [{impression, weight, default_weight, rule, mapping}], `intent`, `identity` (signature), `profile`, `creature`.",
            design_intent,
        ),
        CommandSpec::new(
            "design.explain",
            "Why a part has the form it has: its construction module, each parameter's chain of sources (declared by the module, art direction, revisions, resolved), the relations it is in and the profile rules that touched it.",
            vec![creature_param(), req("part", Ty::Str, part_help), opt("param", Ty::Str, "Explain only this parameter."), tick_param(), art_param()],
            "`module`, `module_context`, `level`, `class`, `anatomy`, `params`: [{name, value, ..., sources: [{stage: declared|art direction|revision|resolved, ...}], spec}], `shape`, `relations`, `rules` (intent and exaggeration rules whose effects select the part), `revisions` (on the effective chain that touched it), `realized`, `profile`, `creature`.",
            design_explain,
        ),
        CommandSpec::new(
            "design.diff",
            "Differences between two designs, by part, parameter, shape target, module, relation, intent and surface. Each side is a creature reference (its resolved design), `default` (the creature's design before revisions) or a revision id `rev-<16 hex>` of `creature` (the design at that revision).",
            vec![req("a", Ty::Str, "First design: a creature file or handle, `default`, or `rev-<16 hex>`."), req("b", Ty::Str, "Second design, as `a`."), opt("creature", Ty::Path, "The creature `default` and revision ids refer to."), art_param()],
            "`diff` {parts_added, parts_removed, modules, params: [{part, param, from, to, from_source, to_source}], shapes, corrections, relations, intent, surface, profile}, `empty`, `a`, `b`, `a_hash`, `b_hash`.",
            design_diff,
        ),
        CommandSpec::new(
            "profile.list",
            "List the art-direction profiles (ontogen.artprofile/1): built in, then `*.json` in the profile directories (ONTOGEN_PROFILE_DIR, examples/profiles).",
            vec![],
            "`profiles`: [{id, version, name, description, hash, source}], `problems`: [{source, errors}] for files that do not load, `dirs`.",
            profile_list,
        ),
        CommandSpec::new(
            "profile.show",
            "One art-direction profile in full: shape families, curvature, angularity budget, exaggeration and intent rules, detail hierarchy, material and marking conventions, identity policy.",
            vec![req("profile", Ty::Str, "Profile id (see `profile list`) or a path to a profile .json file.")],
            "`profile` (the document), `id`, `hash`, `source`.",
            profile_show,
        ),
        CommandSpec::new(
            "library.list",
            "List the construction modules of the anatomy's library with the region classes and structures they realize and their parameter names.",
            vec![],
            "`modules`: [{id, classes, structures, params}], `count`.",
            library_list,
        ),
        CommandSpec::new(
            "library.show",
            "One construction module's schema: parameters with unit, range, default and binding template.",
            vec![req("module", Ty::Str, "Module id, e.g. `haunch`, `ear.floppy`; `library list` lists them.")],
            "`module` {id, context {classes, structures}, params: [{name, unit, range, default, binding}]}.",
            library_show,
        ),
        CommandSpec::new(
            "revise.preview",
            "Try a design revision on a copy: check it transactionally (design invariants, module schemas and ranges, the identity guard) and, when it is accepted, report the design diff and the measured effect on the creature. Nothing is written.",
            revise_params(false),
            "`accepted`; when accepted: `revision` (as it would be recorded), `head`, `diff`, `affected_parts`, `design_hash`, `measurements` {quality, geometry_hash {before, after}, anatomy: [{part, before, after, volume_ratio}] for the affected design parts (measured on the realized anatomy: the part's own masses, else its nodes), mesh_parts_changed: [{part, before, after}] with vertex count, centroid, bounds and a positions hash, mesh_parts_unchanged: [part ids whose vertices are bit-identical], unrealized: [what the revision sets that no stage realizes yet]}; when rejected: `findings` naming the parts, relations and constraints, `subjects`, `message`. Always `written: false`, `creature`.",
            revise_preview,
        )
        .stateful(),
        CommandSpec::new(
            "revise.apply",
            "Record a design revision in the creature document: checked as `revise preview` checks it, then appended to the log and written. A rejected revision writes nothing and fails with `revise.rejected` naming the parts, relations and constraints.",
            revise_params(true),
            "As `revise preview` (accepted), plus `state_hash_before`, `state_hash_after`, `handle`, `out`, `written: true`, `creature`.",
            revise_apply,
        )
        .stateful(),
        CommandSpec::new(
            "revise.rollback",
            "Restore the design at an earlier revision by appending a rollback revision (nothing is deleted); revisions recorded afterwards build on the restored design.",
            vec![
                creature_param(),
                req("to", Ty::Str, "Revision id `rev-<16 hex>` to restore (see `revise log`), or `root` for the design before any revision."),
                opt("reason", Ty::Str, "Why (default: `roll back to <id>`)."),
                opt("allow_identity_change", Ty::List, "Identity keys the restored design may move (see `revise apply`)."),
                opt("author", Ty::Str, "Author name (default: the session origin)."),
                def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "agent", "Kind of author."),
                def("measure", Ty::Bool, "true", "Report the measured effect, as `revise preview`."),
                def("quality", Ty::Enum(QUALITIES), "low", "Mesh quality of the measurement."),
                opt("out", Ty::Path, "Where to write; default as `revise apply`."),
                art_param(),
            ],
            "As `revise apply`.",
            revise_rollback,
        )
        .stateful(),
        CommandSpec::new(
            "revise.log",
            "The creature's recorded design revisions in log order, which are on the effective chain from the head, and what they touched.",
            vec![creature_param()],
            "`revisions`: [{id, parent, seq, ops, reason, author, resolves, allow_identity_change, effective}], `head`, `effective_chain`, `chain_hash`, `touched` (part, relation, surface key, intent or profile -> number of ops), `profile`, `count`, `creature`.",
            revise_log,
        ),
    ]
}
