//! `motion.*` revisions, branches, the log, explanations and gesture expansions
//! (docs/motion-api.md sections 5.2, 5.3 and 6.4).

use super::motion_cmds::{diff_json, elements_of, error_json, prep_of};
use super::motion_support::{
    binding_json, branch_names, branch_of, canonical, compile_cached, creature_params, detail_params, diag_json, doc_hash, head_of, header, layers_param,
    load_selected, parse_op_list, parse_select, perf_at, performance_params, raw_ops, read_doc, revision_id, short, subject, tidy, write_params, write_result,
    Compiled, TimeCtx,
};
use super::pose_support::{nearest, Prepared};
use super::{def, opt, req, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use thrum_gen_core::revlog::effective_chain;
use thrum_gen_core::{Author, AuthorKind, Diagnostic, OntogenError, Result, RevisionId, Severity};
use thrum_gen_motion::{apply, preview, resolve, resolved_hash, Evaluator, MotionOp, Performance, PerformanceDocument, RevisionDraft};
use thrum_gen_perform::{IssueKind, SubjectEvaluator};

// ------------------------------------------------------------------ revisions

fn author_of(session: &Session, p: &Params) -> Author {
    let kind = match p.str("author_kind") {
        Some("human") => AuthorKind::Human,
        Some("agent") => AuthorKind::Agent,
        _ => AuthorKind::Tool,
    };
    Author { kind, name: p.str("author").map_or_else(|| session.origin.clone(), str::to_string) }
}

fn expected_head(doc: &PerformanceDocument, p: &Params, branch: &str) -> Result<RevisionId> {
    match p.str("expected_head") {
        None => Ok(head_of(doc, branch)),
        Some(sel) => revision_id(doc, sel).map_err(|e| e.subject("expected_head")),
    }
}

/// A diagnostic JSON as a core diagnostic: the op index goes in the message and the subjects, the
/// nearest names in the hint.
fn core_of(d: &Value) -> Diagnostic {
    let index = d["op_index"].as_u64();
    let mut message = d["message"].as_str().unwrap_or("").to_string();
    let mut subjects: Vec<String> = d["subjects"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if let Some(i) = index {
        message = format!("op {i}: {message}");
        subjects.push(format!("op:{i}"));
    }
    let mut hint = d["hint"].as_str().unwrap_or("").to_string();
    if let Some(closest) = d["closest"].as_array().filter(|c| !c.is_empty()) {
        if !hint.contains("nearest") {
            hint = format!(
                "{hint}{}nearest: {}",
                if hint.is_empty() { "" } else { "; " },
                closest.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
            );
        }
    }
    let mut c = Diagnostic::new(Severity::Error, d["code"].as_str().unwrap_or("motion.revision"), message);
    c.subjects = subjects;
    c.hint = (!hint.is_empty()).then_some(hint);
    c
}

fn op_label(op: &MotionOp) -> String {
    op.name()
}

/// The ids of every element, for the nearest-name hint of an op that names one that does not exist.
fn closest_elements(perf: &Performance, subjects: &[String], message: &str) -> Vec<String> {
    if !message.starts_with("no ") {
        return Vec::new();
    }
    let ids: Vec<String> = elements_of(perf).into_iter().map(|e| e.1).collect();
    subjects.first().map(|s| nearest(ids, s, 5)).unwrap_or_default()
}

/// Every problem of a draft that does not apply: each op on its own against the head, then the whole
/// draft's own error with the first op after which it fails.
fn rejection_diagnostics(
    doc: &PerformanceDocument,
    branch: &str,
    perf: &Performance,
    draft: &RevisionDraft,
    indices: &[usize],
    whole: Option<&OntogenError>,
    evaluator: Option<&dyn Evaluator>,
) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let single = |ops: Vec<MotionOp>| RevisionDraft { reason: draft.reason.clone(), addresses: Vec::new(), ops };
    for (i, op) in draft.ops.iter().enumerate() {
        if let Err(e) = preview(doc, branch, None, &single(vec![op.clone()]), evaluator) {
            let list: Vec<(String, String, Vec<String>, Option<String>)> = if e.diagnostics.is_empty() {
                vec![(e.code.clone(), e.message.clone(), e.subjects.clone(), e.hint.clone())]
            } else {
                e.diagnostics
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .map(|d| (d.code.clone(), d.message.clone(), d.subjects.clone(), d.hint.clone()))
                    .collect()
            };
            for (code, message, subjects, hint) in list {
                if seen.insert((code.clone(), message.clone())) {
                    let closest = closest_elements(perf, &subjects, &message);
                    out.push(diag_json(
                        &code,
                        Severity::Error,
                        &format!("{} ({})", message, op_label(op)),
                        &subjects,
                        Some(indices[i]),
                        &closest,
                        hint.as_deref(),
                    ));
                }
            }
        }
    }
    // The first prefix of the draft that fails: the op that made the result invalid.
    let Some(whole) = whole else {
        return out;
    };
    let first_failing =
        (1..=draft.ops.len()).find(|k| preview(doc, branch, None, &single(draft.ops[..*k].to_vec()), evaluator).is_err()).map(|k| indices[k - 1]);
    let base: Vec<(String, String, Vec<String>, Option<String>)> = if whole.diagnostics.is_empty() {
        vec![(whole.code.clone(), whole.message.clone(), whole.subjects.clone(), whole.hint.clone())]
    } else {
        whole
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| (d.code.clone(), d.message.clone(), d.subjects.clone(), d.hint.clone()))
            .collect()
    };
    for (code, message, subjects, hint) in base {
        if seen.insert((code.clone(), message.clone())) {
            out.push(diag_json(&code, Severity::Error, &message, &subjects, first_failing, &[], hint.as_deref()));
        }
    }
    out
}

fn is_binding_kind(k: IssueKind) -> bool {
    matches!(k, IssueKind::MissingControl | IssueKind::MissingComponent | IssueKind::MissingLandmark)
}

/// The names the revision introduced that do not bind to the body, as rejection diagnostics.
fn binding_diagnostics(prep: &Prepared, before: &Compiled, after: &Compiled, ops_json: &[String]) -> Vec<Value> {
    let known: Vec<_> = before.compiled.binding().issues.iter().map(|i| (i.kind, i.element.clone(), i.name.clone())).collect();
    let art = &prep.articulation;
    let mut out = Vec::new();
    for issue in &after.compiled.binding().issues {
        if !is_binding_kind(issue.kind) || known.contains(&(issue.kind, issue.element.clone(), issue.name.clone())) {
            continue;
        }
        let (code, closest, hint) = match issue.kind {
            IssueKind::MissingControl => ("binding.missing_control", nearest(art.controls.iter().map(|c| c.id.clone()), &issue.name, 5), String::new()),
            IssueKind::MissingComponent => {
                let control = issue.name.rsplit_once(':').map_or(issue.name.as_str(), |(c, _)| c);
                let hint = art
                    .control(control)
                    .map(|c| format!("components of `{control}`: {}", c.components.iter().map(|k| k.name.as_str()).collect::<Vec<_>>().join(", ")))
                    .unwrap_or_default();
                ("binding.missing_component", nearest(thrum_gen_rig::channel_names(art), &issue.name, 5), hint)
            }
            _ => ("binding.missing_landmark", nearest(art.landmarks.keys().cloned(), &issue.name, 5), String::new()),
        };
        let index = ops_json.iter().position(|o| o.contains(&format!("\"{}\"", issue.name)));
        out.push(diag_json(
            code,
            Severity::Error,
            &format!("`{}` does not bind to this body ({}): {}", issue.name, issue.element, issue.reason),
            std::slice::from_ref(&issue.name),
            index,
            &closest,
            (!hint.is_empty()).then_some(hint.as_str()),
        ));
    }
    out
}

/// The names each op introduces that do not bind, found by applying every op alone to the head.
#[allow(clippy::too_many_arguments)]
fn single_op_binding(
    s: &mut Session,
    prep: &Prepared,
    head_c: &Compiled,
    doc: &PerformanceDocument,
    branch: &str,
    draft: &RevisionDraft,
    indices: &[usize],
    select: &thrum_gen_perform::Select,
    ev: Option<&dyn Evaluator>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, op) in draft.ops.iter().enumerate() {
        let one = RevisionDraft { reason: draft.reason.clone(), addresses: Vec::new(), ops: vec![op.clone()] };
        let Ok(p) = preview(doc, branch, None, &one, ev) else { continue };
        let Ok(c) = compile_cached(s, prep, &p.performance, select) else { continue };
        let text = [serde_json::to_string(op).unwrap_or_default()];
        for mut d in binding_diagnostics(prep, head_c, &c, &text) {
            d["op_index"] = json!(indices[i]);
            out.push(d);
        }
    }
    out
}

fn revision_row(doc: &PerformanceDocument, id: &RevisionId, full: bool) -> Value {
    match doc.log.revisions.iter().find(|r| r.id == *id) {
        Some(r) => {
            let mut row = json!({ "id": r.id.as_str(), "parent": r.parent.as_ref().map(|x| x.as_str()), "seq": r.seq, "author": r.author, "reason": r.reason,
                "addresses": r.addresses, "ops": r.ops.len(), "expanded": r.expanded.len() });
            if full {
                row["ops"] = canonical(&r.ops);
                row["expanded"] = canonical(&r.expanded);
            }
            row
        }
        None => Value::Null,
    }
}

fn untouched(before: &Performance, after: &Performance) -> Result<Value> {
    let (ea, eb) = (thrum_gen_motion::diff::elements(before)?, thrum_gen_motion::diff::elements(after)?);
    let d = thrum_gen_motion::diff(before, after)?;
    let touched = d.touched();
    let pick = |m: &std::collections::BTreeMap<String, (&'static str, Value)>| -> Vec<(String, Value)> {
        m.iter().filter(|(k, _)| !touched.contains(*k)).map(|(k, v)| (k.clone(), v.1.clone())).collect()
    };
    let (ua, ub) = (pick(&ea), pick(&eb));
    let (ha, hb) = (thrum_gen_core::content_hash(&ua)?, thrum_gen_core::content_hash(&ub)?);
    Ok(json!({ "elements": ub.len(), "identical": ha == hb, "hash": short(&hb.0) }))
}

/// `mirror_pose` ops without `signs` get the articulation's mirror sign of every channel of the pose.
fn fill_mirror_signs(ops: &mut [MotionOp], perf: &Performance, art: &thrum_gen_rig::Articulation) {
    for op in ops {
        let MotionOp::MirrorPose { source, pose, signs, .. } = op else { continue };
        if signs.is_some() {
            continue;
        }
        let channels: Vec<String> = perf
            .sources()
            .find_map(|src| match src {
                thrum_gen_motion::Source::Poses(ps) if ps.id == *source => ps.keys.iter().find(|k| k.id == *pose).map(|k| k.pose.keys().cloned().collect()),
                _ => None,
            })
            .unwrap_or_default();
        let map: std::collections::BTreeMap<String, f32> = channels
            .into_iter()
            .filter_map(|c| {
                let sign = art.channel(c.as_str()).map(|(_, comp)| comp.mirror_sign)?;
                Some((c, sign))
            })
            .collect();
        *signs = Some(map);
    }
}

fn revise(session: &mut Session, p: &Params, write: bool) -> Result<Value> {
    with_call_art(session, p, |s| {
        let path = p.need("performance")?;
        if p.has("revision") {
            return Err(OntogenError::new("motion.revision", "a revision is appended to a branch head; `revision` is not allowed here").subject("revision"));
        }
        let doc = read_doc(path)?;
        let branch = branch_of(&doc, p)?;
        let expected = expected_head(&doc, p, &branch)?;
        let before = resolve(&doc, &branch)?;
        let prep = prep_of(s, p)?;
        let select = parse_select(p.json("layers"), &before)?;
        let head_compiled: Option<Compiled> = match &prep {
            Some(prep) => compile_cached(s, prep, &before, &select).ok(),
            None => None,
        };
        let ctx = TimeCtx::new(&before, head_compiled.as_ref().map(|c| &*c.compiled))?;
        let (raw, object_reason, object_addresses) = raw_ops(p)?;
        let ops_json: Vec<String> = raw.iter().map(Value::to_string).collect();
        let (mut ops, indices, shape, resolved) = parse_op_list(&ctx, raw);
        if let Some(prep) = &prep {
            fill_mirror_signs(&mut ops, &before, &prep.articulation);
        }
        let reason = p.str("reason").map(str::to_string).or(object_reason).unwrap_or_default();
        let addresses = p.list("addresses").unwrap_or(object_addresses);
        let reject = |diags: Vec<Value>, message: &str| -> Result<Value> {
            if write {
                let core: Vec<Diagnostic> = diags.iter().map(core_of).collect();
                let first = core.first().map_or("motion.revision", |d| d.code.as_str()).to_string();
                let code = if first == "motion.revision_reason" { first } else { "motion.revision".to_string() };
                let mut e = OntogenError::new(&code, message).with_diagnostics(core.clone());
                e.subjects = core.iter().flat_map(|d| d.subjects.clone()).collect();
                e.hint = core.first().and_then(|d| d.hint.clone());
                Err(e)
            } else {
                Ok(json!({ "accepted": false, "message": message, "diagnostics": diags, "written": false }))
            }
        };
        let draft = RevisionDraft { reason, addresses, ops };
        let author = author_of(s, p);
        let evaluator: Option<SubjectEvaluator> = prep.as_ref().map(|prep| SubjectEvaluator::new(subject(prep)));
        let ev: Option<&dyn Evaluator> = evaluator.as_ref().map(|e| e as &dyn Evaluator);
        if !shape.is_empty() {
            // Ops that do not parse are reported together with every problem the others have on their own.
            let mut diags = shape;
            diags.extend(rejection_diagnostics(&doc, &branch, &before, &draft, &indices, None, ev));
            if let (Some(prep), Some(head_c)) = (&prep, &head_compiled) {
                diags.extend(single_op_binding(s, prep, head_c, &doc, &branch, &draft, &indices, &select, ev));
            }
            diags.sort_by_key(|d| d["op_index"].as_u64().unwrap_or(u64::MAX));
            return reject(diags, "the revision's ops do not parse");
        }
        if draft.reason.trim().is_empty() {
            return reject(
                vec![diag_json(
                    "motion.revision_reason",
                    Severity::Error,
                    "a revision needs a reason",
                    &["reason".into()],
                    None,
                    &[],
                    Some("say why the change is made"),
                )],
                "a revision needs a reason",
            );
        }
        let mut next = doc.clone();
        let applied = match apply(&mut next, &branch, Some(&expected), &author, &draft, ev) {
            Ok(a) => a,
            Err(e) if e.code == "motion.revision_conflict" || e.code == "motion.revision_head" => {
                return Err(e.hint(format!(
                    "the branch head is `{}`; read it with `motion.log` (limit 1) and form the revision again",
                    head_of(&doc, &branch).as_str()
                )));
            }
            Err(e) => {
                let mut diags = rejection_diagnostics(&doc, &branch, &before, &draft, &indices, Some(&e), ev);
                if let (Some(prep), Some(head_c)) = (&prep, &head_compiled) {
                    diags.extend(single_op_binding(s, prep, head_c, &doc, &branch, &draft, &indices, &select, ev));
                }
                diags.sort_by_key(|d| d["op_index"].as_u64().unwrap_or(u64::MAX));
                return reject(diags, "the revision is rejected");
            }
        };
        let after = applied.performance.clone();
        let mut after_compiled: Option<Compiled> = None;
        if let (Some(prep), Some(head_c)) = (&prep, &head_compiled) {
            match compile_cached(s, prep, &after, &select) {
                Ok(after_c) => {
                    let diags = binding_diagnostics(prep, head_c, &after_c, &ops_json);
                    if !diags.is_empty() {
                        return reject(diags, "a name the revision introduces does not bind to the body");
                    }
                    after_compiled = Some(after_c);
                }
                Err(e) => {
                    return reject(
                        vec![diag_json(&e.code, Severity::Error, &e.message, &e.subjects, None, &[], e.hint.as_deref())],
                        "the revised performance does not compile against the body",
                    );
                }
            }
        }
        let rev = next.log.revisions.iter().find(|r| r.id == applied.revision).cloned();
        let diff = diff_json(&before, &after, 50)?;
        let created: Vec<Value> = diff["elements"]["added"].as_array().cloned().unwrap_or_default().iter().map(|e| e["id"].clone()).collect();
        let full = p.str("detail") == Some("full");
        let mut result = Map::new();
        result.insert("accepted".into(), json!(true));
        result.insert("branch".into(), json!(branch));
        result.insert("diff".into(), diff);
        result.insert("expansion".into(), json!(created));
        result.insert("untouched".into(), untouched(&before, &after)?);
        result.insert("diagnostics".into(), json!(applied.diagnostics.iter().map(|d| super::motion_support::core_diag_json(d, None)).collect::<Vec<_>>()));
        result.insert("resolved".into(), json!(resolved));
        result.insert("performance_hash".into(), json!(short(&resolved_hash(&after)?.0)));
        result.insert("performance_hash_before".into(), json!(short(&resolved_hash(&before)?.0)));
        let expanded = rev.as_ref().map(|r| canonical(&r.expanded)).unwrap_or(Value::Null);
        if write {
            result.insert("revision".into(), revision_row(&next, &applied.revision, full));
            result.insert("head".into(), json!(applied.revision.as_str()));
            result.insert("expanded".into(), expanded);
            let before_hash = doc_hash(&doc)?;
            write_result(&next, p, Some(&before_hash), result).map(tidy)
        } else {
            let row = revision_row(&next, &applied.revision, true);
            result
                .insert("revision_preview".into(), json!({ "parent": row["parent"], "seq": row["seq"], "reason": draft.reason, "addresses": draft.addresses }));
            result.insert("expanded".into(), expanded);
            result.insert("written".into(), json!(false));
            if let (Some(prep), Some(head_c), Some(after_c)) = (&prep, &head_compiled, &after_compiled) {
                super::motion_compare_cmds::preview_extras(s, p, prep, head_c, after_c, &doc, &next, &branch, &before, &after, &applied.revision, &mut result)?;
            }
            Ok(tidy(Value::Object(result)))
        }
    })
}

fn revise_preview(session: &mut Session, p: &Params) -> Result<Value> {
    revise(session, p, false)
}

fn revise_apply(session: &mut Session, p: &Params) -> Result<Value> {
    revise(session, p, true)
}

fn revise_params(write: bool) -> Vec<ParamSpec> {
    let mut v: Vec<ParamSpec> = performance_params().into_iter().filter(|p| p.name != "revision").collect();
    v.extend(creature_params(false));
    v.push(layers_param());
    v.extend([
        def("quality", Ty::Enum(super::handlers::QUALITIES), "low", "Mesh quality of the creature the revision is checked against."),
        opt("ops", Ty::Json, "The ops: a JSON list, one op object or `{ops, reason, addresses}` (or the path of a JSON file); each op is tagged by `op` (`motion.vocabulary` with `topics: ops`). Times may be written in every form of `motion.vocabulary` topic `time`."),
        opt("ops_file", Ty::Path, "A JSON file holding the ops, as `ops`."),
        opt("reason", Ty::Str, "Why the change is made (required unless `ops` carries it)."),
        opt("addresses", Ty::List, "Finding or observation ids this revision responds to (recorded as given)."),
        opt("author", Ty::Str, "Author name recorded with the revision (default: the session origin)."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "tool", "Kind of author."),
        opt("expected_head", Ty::Str, "The head the branch must be at (default: the head read by this call); another head fails with `motion.revision_conflict`."),
        def("detail", Ty::Enum(&["summary", "standard", "full"]), "standard", "`full` lists the ops and the primitive ops they expanded to in the revision."),
    ]);
    if write {
        v.extend(write_params());
    } else {
        v.extend([
            def("quick", Ty::Bool, "false", "Skip the diagnosis: only the validation diagnostics and the diff."),
            opt("thresholds", Ty::Json, "Overrides of observatory constants by name for the diagnostics delta."),
            def("rate", Ty::F64, "60", "Sampling rate of the diagnostics delta, 24..240."),
            opt("out_dir", Ty::Path, "Write a before | after comparison sheet here (needs a creature)."),
            def("images", Ty::Bool, "true", "`false` writes no sheet."),
            opt("times", Ty::Json, "Time set of the sheet; default `uniform:8`."),
            opt("views", Ty::List, "Views of the sheet; default `shot,side`."),
            opt("size", Ty::U64, "Tile size of the sheet."),
        ]);
    }
    v
}

// ------------------------------------------------------------------ rollback, log, branches

fn motion_rollback(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = read_doc(p.need("performance")?)?;
    let branch = branch_of(&doc, p)?;
    let to = revision_id(&doc, p.need("to")?)?;
    let expected = expected_head(&doc, p, &branch)?;
    let reason = p.str("reason").map_or_else(|| format!("roll back to {}", to.as_str()), str::to_string);
    let before = resolve(&doc, &branch)?;
    let mut next = doc.clone();
    let author = author_of(session, p);
    let applied = thrum_gen_motion::rollback(&mut next, &branch, Some(&expected), &author, &reason, &to)?;
    let restored = perf_at(&next, &branch, &to)?;
    let (rh, ah) = (resolved_hash(&restored)?.0, resolved_hash(&applied.performance)?.0);
    let mut result = Map::new();
    result.insert("accepted".into(), json!(true));
    result.insert("branch".into(), json!(branch));
    result.insert("diff".into(), diff_json(&before, &applied.performance, 50)?);
    result.insert("revision".into(), revision_row(&next, &applied.revision, false));
    result.insert("head".into(), json!(applied.revision.as_str()));
    result.insert("performance_hash".into(), json!(short(&ah)));
    result.insert("restored".into(), json!({ "revision": to.as_str(), "performance_hash": short(&rh), "matches": rh == ah }));
    let before_hash = doc_hash(&doc)?;
    write_result(&next, p, Some(&before_hash), result).map(tidy)
}

fn motion_log(_: &mut Session, p: &Params) -> Result<Value> {
    let doc = read_doc(p.need("performance")?)?;
    let branch = branch_of(&doc, p)?;
    let chain = effective_chain(&doc.log, &branch, thrum_gen_motion::LOG_PREFIX)?;
    let chain_ids: Vec<String> = chain.iter().map(|&i| doc.log.revisions[i].id.as_str().to_string()).collect();
    let limit = p.u64("limit").unwrap_or(20) as usize;
    let mut walk = Vec::new();
    let mut at = doc.log.head(&branch).cloned();
    while let Some(id) = at {
        let Some(r) = doc.log.revisions.iter().find(|r| r.id == id) else { break };
        at = r.parent.clone();
        walk.push(r);
    }
    let total = walk.len();
    let mut rows = Vec::new();
    for r in walk.iter().take(limit) {
        let parent = r.parent.clone().unwrap_or_else(RevisionId::root);
        let summary = match (perf_at(&doc, &branch, &parent), perf_at(&doc, &branch, &r.id)) {
            (Ok(a), Ok(b)) => thrum_gen_motion::diff(&a, &b).map(|d| json!(d.summary)).unwrap_or(Value::Null),
            _ => Value::Null,
        };
        let mut row = revision_row(&doc, &r.id, false);
        row["effective"] = json!(chain_ids.contains(&r.id.as_str().to_string()));
        row["changes"] = summary;
        row["addressed"] = json!(r.addresses.iter().map(|a| json!({ "id": a, "status": null })).collect::<Vec<_>>());
        rows.push(row);
    }
    let mut touched: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for &i in &chain {
        let r = &doc.log.revisions[i];
        let parent = r.parent.clone().unwrap_or_else(RevisionId::root);
        if let (Ok(a), Ok(b)) = (perf_at(&doc, &branch, &parent), perf_at(&doc, &branch, &r.id)) {
            if let Ok(d) = thrum_gen_motion::diff(&a, &b) {
                for e in d.touched() {
                    *touched.entry(e).or_insert(0) += 1;
                }
            }
        }
    }
    Ok(tidy(json!({ "revisions": rows, "head": head_of(&doc, &branch).as_str(), "active": doc.log.active, "branch": branch, "branches": doc.log.heads,
        "effective_chain": chain_ids, "chain_hash": thrum_gen_core::content_hash(&chain_ids)?, "touched": touched, "count": total, "truncated": total.saturating_sub(limit) })))
}

/// The log's branch faults are `motion.branch` in the command layer.
fn branch_error(mut e: OntogenError) -> OntogenError {
    if e.code == "motion.revision_head" {
        e.code = "motion.branch".to_string();
    }
    e
}

fn branch_create(_: &mut Session, p: &Params) -> Result<Value> {
    let mut doc = read_doc(p.need("performance")?)?;
    let before = doc_hash(&doc)?;
    let from = match p.str("from") {
        Some(sel) => revision_id(&doc, sel)?,
        None => head_of(&doc, &doc.log.active.clone()),
    };
    let name = p.need("name")?;
    thrum_gen_motion::branch(&mut doc, name, &from).map_err(branch_error)?;
    let mut result = Map::new();
    result.insert("branch".into(), json!(name));
    result.insert("from".into(), json!(from.as_str()));
    result.insert("heads".into(), json!(doc.log.heads));
    result.insert("active".into(), json!(doc.log.active));
    write_result(&doc, p, Some(&before), result)
}

fn branch_adopt(_: &mut Session, p: &Params) -> Result<Value> {
    let mut doc = read_doc(p.need("performance")?)?;
    let before = doc_hash(&doc)?;
    let previous = doc.log.active.clone();
    thrum_gen_motion::adopt(&mut doc, p.need("name")?).map_err(branch_error)?;
    let mut result = Map::new();
    result.insert("active".into(), json!(doc.log.active));
    result.insert("previous".into(), json!(previous));
    result.insert("heads".into(), json!(doc.log.heads));
    write_result(&doc, p, Some(&before), result)
}

fn branch_list(_: &mut Session, p: &Params) -> Result<Value> {
    let doc = read_doc(p.need("performance")?)?;
    let rows: Vec<Value> = branch_names(&doc)
        .iter()
        .map(|name| {
            let head = head_of(&doc, name);
            let seq = doc.log.revisions.iter().find(|r| r.id == head).map(|r| r.seq);
            let hash = perf_at(&doc, name, &head).ok().and_then(|perf| resolved_hash(&perf).ok()).map(|h| short(&h.0));
            json!({ "name": name, "head": head.as_str(), "seq": seq, "active": *name == doc.log.active, "hash": hash })
        })
        .collect();
    Ok(json!({ "branches": rows, "active": doc.log.active, "document_hash": doc_hash(&doc)? }))
}

// ------------------------------------------------------------------ explain and expand

/// The keys of every pose source that write `channel`, the one at or before `t` and the one after it.
fn keys_around(ctx: &TimeCtx, perf: &Performance, channel: &str, t: f32) -> Vec<Value> {
    let mut out = Vec::new();
    for s in perf.sources() {
        if let thrum_gen_motion::Source::Poses(ps) = s {
            let mut rows: Vec<(f32, &thrum_gen_motion::PoseKey)> =
                ps.keys.iter().filter(|k| k.pose.contains_key(channel)).filter_map(|k| ctx.timeline.seconds_unchecked(&k.at).ok().map(|t| (t, k))).collect();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            let describe = |(kt, k): &(f32, &thrum_gen_motion::PoseKey)| json!({ "id": k.id, "role": k.role, "t": kt, "value": k.pose.get(channel), "interp": k.interp, "note": k.note });
            let before = rows.iter().rev().find(|r| r.0 <= t + 1e-5).map(describe);
            let after = rows.iter().find(|r| r.0 > t + 1e-5).map(describe);
            if before.is_some() || after.is_some() {
                out.push(json!({ "source": ps.id, "before": before, "after": after }));
            }
        }
    }
    out
}

fn motion_explain(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let sel = load_selected(p)?;
        let prep = prep_of(s, p)?.ok_or_else(|| OntogenError::new("command.missing_param", "`creature` is required").subject("creature"))?;
        let select = parse_select(p.json("layers"), &sel.perf)?;
        let c = compile_cached(s, &prep, &sel.perf, &select)?;
        let ctx = TimeCtx::new(&sel.perf, Some(&c.compiled))?;
        let t = ctx.at(p.need("at")?)?;
        let mut result = header(p.need("performance")?, &sel, p.str("creature"), Some(&c), false);
        result.insert("time".into(), ctx.info(t));
        let art = c.compiled.articulation();
        match (p.str("channel"), p.str("landmark")) {
            (Some(ch), None) => {
                if c.compiled.channel_id(ch).is_none() {
                    let comps = ch
                        .rsplit_once(':')
                        .and_then(|(ctl, _)| art.control(ctl))
                        .map(|k| format!("; components of `{}`: {}", k.id, k.components.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ")))
                        .unwrap_or_default();
                    return Err(OntogenError::new("observe.subject", format!("this body has no channel `{ch}`"))
                        .subject(ch)
                        .hint(format!("nearest: {}{comps}", nearest(thrum_gen_rig::channel_names(art), ch, 5).join(", "))));
                }
                result.insert("explanation".into(), canonical(&thrum_gen_perform::explain(&c.compiled, ch, t)?));
                result.insert("keys".into(), json!(keys_around(&ctx, &sel.perf, ch, t)));
            }
            (None, Some(lm)) => {
                if !art.landmarks.contains_key(lm) {
                    return Err(OntogenError::new("observe.subject", format!("this body has no landmark `{lm}`"))
                        .subject(lm)
                        .hint(format!("nearest: {}", nearest(art.landmarks.keys().cloned(), lm, 5).join(", "))));
                }
                result.insert("explanation".into(), canonical(&thrum_gen_perform::explain_landmark(&c.compiled, lm, t)?));
            }
            _ => return Err(OntogenError::new("command.missing_param", "give exactly one of `channel` and `landmark`").subjects(["channel", "landmark"])),
        }
        let _ = binding_json;
        Ok(tidy(Value::Object(result)))
    })
}

fn motion_expand(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let sel = load_selected(p)?;
        let prep = prep_of(s, p)?.ok_or_else(|| OntogenError::new("command.missing_param", "`creature` is required").subject("creature"))?;
        let select = parse_select(p.json("layers"), &sel.perf)?;
        let c = compile_cached(s, &prep, &sel.perf, &select)?;
        let source = p.need("source")?;
        let Some(e) = thrum_gen_perform::expand(&c.compiled, source) else {
            let gestures: Vec<String> = sel.perf.sources().filter(|s| matches!(s, thrum_gen_motion::Source::Gesture(_))).map(|s| s.id().to_string()).collect();
            return Err(OntogenError::new("motion.unknown_source", format!("`{source}` is not a gesture source of this performance"))
                .subject(source)
                .hint(format!("gesture sources: {}; cycles are closed-form, locomotion, steps and leaps are planned", gestures.join(", "))));
        };
        let mut result = header(p.need("performance")?, &sel, p.str("creature"), Some(&c), false);
        result.insert("source".into(), json!(e.source));
        result.insert("gesture".into(), json!(e.gesture));
        result.insert(
            "pose_keys".into(),
            json!(e.poses.as_ref().map(|ps| ps
                .keys
                .iter()
                .zip(&e.phases)
                .map(|(k, ph)| json!({ "id": k.id, "phase": ph, "at": k.at, "role": k.role, "pose": k.pose }))
                .collect::<Vec<_>>())),
        );
        result.insert("constraints".into(), canonical(&e.constraints));
        result.insert("leaps".into(), json!(e.leap.as_ref().map(|l| vec![canonical(l)]).unwrap_or_default()));
        let _ = error_json;
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ registry

pub fn specs() -> Vec<CommandSpec> {
    let perf_only = || performance_params().into_iter().filter(|p| p.name == "performance").collect::<Vec<_>>();
    let mut rollback = perf_only();
    rollback.extend([
        opt("branch", Ty::Str, "Branch to roll back; default the active branch."),
        req("to", Ty::Str, "An ancestor of the branch head on that branch: a revision id, a prefix of one, or `root`."),
        opt("reason", Ty::Str, "Why; default `roll back to <id>`."),
        opt("author", Ty::Str, "Author name recorded."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "tool", "Kind of author."),
        opt("expected_head", Ty::Str, "The head the branch must be at (default: the head read by this call)."),
    ]);
    rollback.extend(write_params());

    let mut log = perf_only();
    log.extend([opt("branch", Ty::Str, "Branch to read; default the active branch."), opt("limit", Ty::U64, "Most recent revisions listed; default 20.")]);

    let mut create = perf_only();
    create.extend([
        req("name", Ty::Str, "New branch name, `[a-z][a-z0-9_.-]*`."),
        opt("from", Ty::Str, "Revision selector the branch starts at; default the head of the active branch."),
    ]);
    create.extend(write_params());
    let mut adopt_p = perf_only();
    adopt_p.extend([req("name", Ty::Str, "Branch to make active.")]);
    adopt_p.extend(write_params());

    let mut explain = performance_params();
    explain.extend(creature_params(true));
    explain.push(layers_param());
    explain.extend([
        def("quality", Ty::Enum(super::handlers::QUALITIES), "low", "Mesh quality of the creature."),
        req("at", Ty::Str, "A time: seconds, `beat:<id>[:<at>|:end][+/-s]`, `key:<source>/<id>`, `frame:<n>`."),
        opt("channel", Ty::Str, "`<control>:<component>`: every layer, source and key that contributed to its value."),
        opt("landmark", Ty::Str, "A landmark: the controls that move it."),
    ]);
    let mut expand = performance_params();
    expand.extend(creature_params(true));
    expand.push(layers_param());
    expand
        .extend([def("quality", Ty::Enum(super::handlers::QUALITIES), "low", "Mesh quality of the creature."), req("source", Ty::Str, "A gesture source id.")]);
    let _ = detail_params;

    vec![
        CommandSpec::new(
            "motion.revise.preview",
            "Check a revision on a copy: accepted or every diagnostic with its op index and the nearest valid names, the element diff, what each verb expanded to, proof that untouched elements are identical. Writes nothing.",
            revise_params(false),
            "`accepted`; accepted: `revision_preview`, `diff`, `expansion`, `expanded`, `untouched`, `diagnostics`, `resolved`, `performance_hash`, `written: false`; rejected: `message`, `diagnostics` [{code, severity, message, subjects, op_index, closest, hint}].",
            revise_preview,
        ),
        CommandSpec::new(
            "motion.revise.apply",
            "Append a revision to a branch head and write the document. A rejected revision writes nothing and fails with `motion.revision` listing every diagnostic with its op index; a stale `expected_head` fails with `motion.revision_conflict`.",
            revise_params(true),
            "`accepted`, `revision` {id, parent, seq, author, reason, addresses, ops, expanded}, `expanded`, `expansion`, `head`, `branch`, `diff`, `untouched`, `diagnostics`, `resolved`, `performance_hash`, `out`, `written`, `hash_before`, `hash_after`, `document_hash`.",
            revise_apply,
        )
        .stateful(),
        CommandSpec::new(
            "motion.rollback",
            "Restore an earlier state by appending a rollback revision; nothing is deleted and later revisions build on the restored state.",
            rollback,
            "As `motion.revise.apply`, plus `restored` {revision, performance_hash, matches}.",
            motion_rollback,
        )
        .stateful(),
        CommandSpec::new(
            "motion.log",
            "The revision chain of a branch, newest first, with what each revision changed and addressed.",
            log,
            "`revisions` [{id, parent, seq, author, reason, ops, expanded, addresses, effective, changes}], `head`, `active`, `branches`, `effective_chain`, `chain_hash`, `touched`, `count`, `truncated`.",
            motion_log,
        ),
        CommandSpec::new("motion.branch.create", "Add a branch at a revision (default: the head of the active branch).", create, "`branch`, `from`, `heads`, `active`, `out`, `written`, `hash_before`, `hash_after`, `document_hash`.", branch_create).stateful(),
        CommandSpec::new("motion.branch.adopt", "Make a branch the one commands use by default. No branch is deleted or rewritten.", adopt_p, "`active`, `previous`, `heads`, `out`, `written`, `hash_before`, `hash_after`, `document_hash`.", branch_adopt).stateful(),
        CommandSpec::new("motion.branch.list", "The branches of a document with their heads, sequence numbers and resolved performance hashes.", perf_only(), "`branches` [{name, head, seq, active, hash}], `active`, `document_hash`.", branch_list),
        CommandSpec::new(
            "motion.explain",
            "Why a channel or landmark has its value at a time: every layer, source and key with its origin, in evaluation order, summing to the value.",
            explain,
            "`{...header}`, `time`, `explanation` {channel or landmark, time, value, neutral, contributions}, `keys`.",
            motion_explain,
        ),
        CommandSpec::new(
            "motion.expand",
            "What a gesture source expands to: the generated pose keys, constraints and leap, each with the phase it came from.",
            expand,
            "`{...header}`, `source`, `gesture`, `pose_keys`, `constraints`, `leaps`.",
            motion_expand,
        ),
    ]
}
