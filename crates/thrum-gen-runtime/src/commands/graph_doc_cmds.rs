//! `graph.*` document commands (docs/relationship-observatory.md section 4.1): creation, display,
//! overview, validation, revisions, branches, diff, schema and vocabulary.

use super::graph_support::{
    author_of, author_params, bounded, creature_opt_params, doc_hash, finding_json, findings_json, graph_hash, graph_of_selector, graph_params, head_of,
    header, json_value, no_session_handle, optional_creature, read_graph, revision_of, templates_for, unknown, write_params, write_result, GraphRef,
};
use super::motion_support::{short, tidy};
use super::{def, opt, req, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::path::Path;
use thrum_gen_core::revlog::effective_chain;
use thrum_gen_core::{has_errors, OntogenError, Result, RevisionId, Severity};
use thrum_gen_graph::{
    adopt as adopt_branch, apply, branch as add_branch, diff, document_hash, is_explicit, preview, rollback, validate, validate_with_templates, write_document,
    Context, GraphDocument, GraphDraft, GraphOp, Mechanism, NodeKind, PerformanceGraph, GRAPH_SCHEMA, LOG_PREFIX,
};
use thrum_gen_observe::coverage::{coverage, matrix_text, CoverageOptions};
use thrum_gen_relate::{check_graph, ResolveCache};

// ------------------------------------------------------------------ counts and text

fn counts(g: &PerformanceGraph) -> Value {
    let n = |k: NodeKind| g.performances.iter().filter(|x| x.kind == k).count();
    let (mut ex, mut ru, mut au) = (0, 0, 0);
    for r in &g.relationships {
        if matches!(r.mechanism, Mechanism::Authored { .. }) {
            au += 1;
        } else if is_explicit(g, r) {
            ex += 1;
        } else {
            ru += 1;
        }
    }
    json!({ "postures": g.postures.len(), "holds": n(NodeKind::Hold), "activities": n(NodeKind::Activity), "actions": n(NodeKind::Action),
        "reactions": n(NodeKind::Reaction), "travels": n(NodeKind::Travel),
        "relationships": { "explicit": ex, "rules": ru, "authored": au }, "compat_rules": g.compatibility.len(), "style_sheets": g.styles.len() })
}

fn mechanism_line(r: &thrum_gen_graph::Relationship) -> String {
    match &r.mechanism {
        Mechanism::Choreography { phases } => format!("choreography {} phases", phases.len()),
        m => m.kind().to_string(),
    }
}

fn relationship_row(g: &PerformanceGraph, r: &thrum_gen_graph::Relationship) -> Value {
    json!({ "id": r.id, "from": r.from.to_string(), "to": r.to.to_string(), "mechanism": mechanism_line(r), "variants": r.variants.keys().collect::<Vec<_>>(),
        "class": if matches!(r.mechanism, Mechanism::Authored { .. }) { "authored" } else if is_explicit(g, r) { "explicit" } else { "rule" } })
}

fn element(g: &PerformanceGraph, id: &str) -> Result<Value> {
    if let Some(p) = g.posture(id) {
        return Ok(json!({ "kind": "posture", "element": p }));
    }
    if let Some(n) = g.node(id) {
        return Ok(json!({ "kind": "node", "element": n }));
    }
    if let Some(r) = g.relationship(id) {
        return Ok(json!({ "kind": "relationship", "element": r }));
    }
    if let Some((rid, ph)) = id.split_once('/') {
        if let Some(r) = g.relationship(rid) {
            if let Mechanism::Choreography { phases } = &r.mechanism {
                if let Some(p) = phases.iter().find(|p| p.id == ph) {
                    return Ok(json!({ "kind": "phase", "relationship": rid, "element": p }));
                }
            }
            return Err(OntogenError::new("graph.unknown_element", format!("relationship `{rid}` has no phase `{ph}`")).subject(id.to_string()).hint(format!(
                "phases: {}",
                match &r.mechanism {
                    Mechanism::Choreography { phases } => phases.iter().map(|p| p.id.clone()).collect::<Vec<_>>().join(", "),
                    _ => String::new(),
                }
            )));
        }
    }
    if let Some((rid, v)) = id.split_once(':') {
        if let Some(var) = g.relationship(rid).and_then(|r| r.variants.get(v)) {
            return Ok(json!({ "kind": "variant", "relationship": rid, "element": var }));
        }
    }
    if let Some(s) = g.styles.get(id) {
        return Ok(json!({ "kind": "style", "element": s }));
    }
    let mut all: Vec<String> = g.postures.iter().map(|p| p.id.clone()).collect();
    all.extend(g.performances.iter().map(|n| n.id.clone()));
    all.extend(g.relationships.iter().map(|r| r.id.clone()));
    all.extend(g.styles.keys().cloned());
    Err(super::graph_support::unknown("element", id, &all).hint(format!(
        "nearest: {}; phases are `<relationship>/<phase>`, variants `<relationship>:<variant>`",
        super::graph_support::nearest_names(&all, id, 5).join(", ")
    )))
}

// ------------------------------------------------------------------ graph.new

fn graph_new(session: &mut Session, p: &Params) -> Result<Value> {
    let id = p.need("id")?;
    if !thrum_gen_graph::is_graph_slug(id) {
        return Err(OntogenError::new("graph.id", format!("`{id}` is not an id; ids are `[a-z][a-z0-9_.-]*`")).subject(id.to_string()));
    }
    let mut g = PerformanceGraph::new(id, p.str("name").unwrap_or(id));
    if let Some(d) = p.json("defaults") {
        let v = json_value(d, "defaults")?;
        let mut cur = serde_json::to_value(&g.defaults)?;
        if let (Value::Object(c), Value::Object(n)) = (&mut cur, v) {
            for (k, val) in n {
                c.insert(k, val);
            }
        }
        g.defaults = serde_json::from_value(cur).map_err(|e| OntogenError::new("graph.schema", format!("`defaults`: {e}")).subject("defaults"))?;
    }
    if p.flag("bind") {
        let body = optional_creature(session, p)?.ok_or_else(|| OntogenError::new("command.missing_param", "`bind` needs `creature`").subject("creature"))?;
        let a = &body.prep.articulation;
        g.binding.signature = Some(a.signature.clone());
        g.binding.proportion_key = Some(a.proportion_key.clone());
        g.binding.reference_length = Some(a.reference_length);
    }
    let findings = validate(&g);
    let doc = GraphDocument::new(g.clone());
    let mut result = Map::new();
    result.insert("graph".into(), json!({ "id": g.id, "name": g.name, "graph_hash": graph_hash(&g) }));
    result.insert("diagnostics".into(), json!(findings_json(&findings, 20).0));
    let target = p.str("out").map(str::to_string);
    let mut written = false;
    if let (false, Some(path)) = (p.flag("dry"), &target) {
        no_session_handle(path)?;
        if let Some(parent) = Path::new(path).parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", parent.display())))?;
        }
        write_document(Path::new(path), &doc)?;
        written = true;
    }
    result.insert("out".into(), json!(target));
    result.insert("written".into(), json!(written));
    Ok(tidy(Value::Object(result)))
}

// ------------------------------------------------------------------ graph.show

fn graph_show(_: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let mut r = header(&g);
    r.insert(
        "summary".into(),
        json!({ "id": g.graph.id, "name": g.graph.name, "graph_hash": graph_hash(&g.graph), "revision": g.at.as_str(), "branch": g.branch,
            "branches": g.doc.log.heads.keys().collect::<Vec<_>>(), "counts": counts(&g.graph) }),
    );
    if let Some(e) = p.str("element") {
        r.insert("element".into(), element(&g.graph, e)?);
    }
    let detail = p.str("detail").unwrap_or("standard");
    let limit = p.u64("limit").map_or(40, |v| v as usize);
    let sections = p.list("sections").unwrap_or_default();
    let want = |s: &str| sections.iter().any(|x| x == s);
    let gr = &g.graph;
    if want("postures") {
        let rows: Vec<Value> = gr
            .postures
            .iter()
            .map(|x| {
                if detail == "summary" {
                    json!({ "id": x.id, "family": x.family, "class": x.class })
                } else if detail == "full" {
                    serde_json::to_value(x).unwrap_or(Value::Null)
                } else {
                    json!({ "id": x.id, "family": x.family, "class": x.class, "stable": x.stable, "body": x.body, "supports": x.supports, "rests": x.rests.iter().map(|r| &r.id).collect::<Vec<_>>(), "placement": x.placement })
                }
            })
            .collect();
        let (rows, cut) = bounded(rows, limit);
        r.insert("postures".into(), json!(rows));
        if cut > 0 {
            r.insert("truncated".into(), json!({ "postures": cut }));
        }
    }
    if want("nodes") {
        let rows: Vec<Value> = gr
            .performances
            .iter()
            .map(|n| json!({ "id": n.id, "family": n.family, "kind": n.kind, "claims": n.contract.claims.iter().map(|c| format!("{}:{:?}", c.resource, c.mode)).collect::<Vec<_>>(), "holds": n.contract.holds.as_ref().map(|h| h.to_string()) }))
            .collect();
        r.insert("nodes".into(), json!(bounded(rows, limit).0));
    }
    if want("relationships") || want("rules") {
        let rows: Vec<Value> = gr
            .relationships
            .iter()
            .filter(|x| !want("rules") || want("relationships") || !is_explicit(gr, x))
            .map(|x| {
                if detail == "full" {
                    serde_json::to_value(x).unwrap_or(Value::Null)
                } else if detail == "standard" {
                    let mut v = relationship_row(gr, x);
                    if let Mechanism::Choreography { phases } = &x.mechanism {
                        v["phases"] = json!(phases.iter().map(|ph| json!({ "id": ph.id, "act": ph.act.kind(), "share": ph.share })).collect::<Vec<_>>());
                    }
                    v["constraints"] = json!(x.constraints);
                    v["timing"] = json!(x.timing);
                    v
                } else {
                    relationship_row(gr, x)
                }
            })
            .collect();
        let (rows, cut) = bounded(rows, limit);
        r.insert("relationships".into(), json!(rows));
        if cut > 0 {
            r.insert("truncated".into(), json!({ "relationships": cut }));
        }
    }
    if want("styles") {
        r.insert("styles".into(), json!(gr.styles));
    }
    if want("compat") {
        r.insert("compat".into(), json!(gr.compatibility));
    }
    if want("defaults") {
        r.insert("defaults".into(), json!(gr.defaults));
    }
    if want("binding") {
        r.insert("binding".into(), json!(gr.binding));
    }
    if p.flag("full") {
        r.insert("resolved".into(), serde_json::to_value(gr)?);
    }
    if let Some(out) = p.str("out") {
        std::fs::write(out, serde_json::to_string_pretty(gr)?)
            .map_err(|e| OntogenError::new("io.write_failed", format!("cannot write `{out}`: {e}")).subject(out))?;
        r.insert("out".into(), json!(out));
    }
    Ok(tidy(Value::Object(r)))
}

// ------------------------------------------------------------------ graph.overview

/// The one-screen text of a graph, the coverage matrix when a body is given.
pub(super) fn overview_text(g: &GraphRef, body: Option<&super::graph_support::Body>, max_chars: usize) -> Result<(String, Value)> {
    let gr = &g.graph;
    let mut t = String::new();
    t.push_str(&format!(
        "graph {} ({}) rev {} on {}  branches: {}  hash {}\n",
        gr.id,
        gr.name,
        g.at.as_str().chars().take(12).collect::<String>(),
        g.branch,
        g.doc.log.heads.keys().cloned().collect::<Vec<_>>().join(","),
        graph_hash(gr)
    ));
    t.push_str(&format!(
        "postures ({}): {}\n",
        gr.postures.len(),
        gr.postures.iter().map(|p| format!("{}{}", p.id, if p.stable { "" } else { "*" })).collect::<Vec<_>>().join(" ")
    ));
    let kinds = [
        ("hold", NodeKind::Hold),
        ("activity", NodeKind::Activity),
        ("action", NodeKind::Action),
        ("reaction", NodeKind::Reaction),
        ("travel", NodeKind::Travel),
    ];
    t.push_str("nodes: ");
    t.push_str(
        &kinds
            .iter()
            .map(|(n, k)| {
                let ids: Vec<&str> = gr.performances.iter().filter(|x| x.kind == *k).map(|x| x.id.as_str()).collect();
                format!("{n} {}{}", ids.len(), if ids.is_empty() { String::new() } else { format!(" [{}]", ids.join(" ")) })
            })
            .collect::<Vec<_>>()
            .join("; "),
    );
    t.push('\n');
    t.push_str(&format!("relationships ({}):\n", gr.relationships.len()));
    for r in &gr.relationships {
        t.push_str(&format!(
            "  {:<16} {} > {}  {}{}\n",
            r.id,
            r.from,
            r.to,
            mechanism_line(r),
            if r.variants.is_empty() { String::new() } else { format!("  variants: {}", r.variants.keys().cloned().collect::<Vec<_>>().join(",")) }
        ));
    }
    let mut issues: Vec<String> = Vec::new();
    let findings = validate(gr);
    for f in findings.iter().filter(|f| f.severity != Severity::Info).take(5) {
        issues.push(format!("{} {}: {}", if f.severity == Severity::Error { "error" } else { "warn" }, f.code, f.message));
    }
    let mut summary = json!({ "structural_findings": findings.len() });
    if let Some(b) = body {
        let ctx = b.context(gr);
        let binding = check_graph(&ctx);
        t.push_str(&format!("binding: {}\n", binding.class));
        for p in binding.postures.iter().filter(|p| !p.realisable) {
            issues.push(format!("posture {} cannot be realised: {}", p.id, p.reasons.first().map_or(String::new(), |r| r.detail.clone())));
        }
        for r in binding.relationships.iter().filter(|r| !r.available) {
            issues.push(format!("relationship {} unavailable: {}", r.id, r.reasons.first().map_or(String::new(), |x| x.detail.clone())));
        }
        let mut cache = ResolveCache::new();
        let rep = coverage(&ctx, &mut cache, &CoverageOptions::default(), None);
        t.push_str(&format!(
            "coverage: {} pairs, {} covered; {}  relationships used {} of {}  work {} units\n",
            rep.pairs,
            rep.covered_pairs,
            rep.counts.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "),
            rep.relationships_used,
            rep.explicit_relationships + rep.rule_relationships + rep.authored_relationships,
            rep.units
        ));
        t.push_str(&matrix_text(&rep));
        t.push('\n');
        for (a, b2) in rep.unsupported.iter().take(3) {
            issues.push(format!("unsupported: {a} to {b2}"));
        }
        if !rep.generic_pairs.is_empty() {
            issues.push(format!(
                "{} pairs depend on the generic reconfiguration (first: {} to {})",
                rep.generic_pairs.len(),
                rep.generic_pairs[0].0,
                rep.generic_pairs[0].1
            ));
        }
        if !rep.unused_relationships.is_empty() {
            issues.push(format!("relationships chosen for no pair: {}", rep.unused_relationships.join(", ")));
        }
        summary["pairs"] = json!(rep.pairs);
        summary["covered_pairs"] = json!(rep.covered_pairs);
        summary["binding"] = json!(binding.class);
    } else {
        t.push_str("(no creature: binding and coverage need `creature`)\n");
    }
    t.push_str("worst issues:\n");
    if issues.is_empty() {
        t.push_str("  none\n");
    }
    for i in issues.iter().take(8) {
        t.push_str(&format!("  {i}\n"));
    }
    summary["issues"] = json!(issues.len());
    if t.len() > max_chars {
        t.truncate(max_chars.saturating_sub(4));
        t.push_str(" ...");
    }
    Ok((t, summary))
}

fn graph_overview(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = optional_creature(session, p)?;
    let (text, summary) = overview_text(&g, body.as_ref(), p.u64("max_chars").map_or(6000, |v| v as usize))?;
    let mut r = header(&g);
    r.insert("summary".into(), summary);
    r.insert("text".into(), json!(text));
    Ok(tidy(Value::Object(r)))
}

// ------------------------------------------------------------------ graph.validate

fn graph_validate(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let (store, missing) = templates_for(&g.graph, &g.path, p.str("templates"));
    let findings = if g.graph.performances.is_empty() || !missing.is_empty() { validate(&g.graph) } else { validate_with_templates(&g.graph, &store) };
    let limit = p.u64("limit").map_or(40, |v| v as usize);
    let (diags, cut) = findings_json(&findings, limit);
    let mut valid = !has_errors(&findings);
    let mut r = header(&g);
    let mut warnings: Vec<String> = missing.iter().map(|m| format!("template not read: {m}")).collect();
    let body = optional_creature(session, p)?;
    if let Some(b) = &body {
        if p.bool_or("realise", true) {
            let ctx = b.context(&g.graph);
            let binding = check_graph(&ctx);
            if binding.postures.iter().any(|x| !x.realisable) {
                valid = false;
            }
            warnings.extend(
                binding.relationships.iter().filter(|x| !x.available).map(|x| {
                    format!("relationship `{}` is not available on this body: {}", x.id, x.reasons.first().map_or(String::new(), |y| y.detail.clone()))
                }),
            );
            r.insert("binding".into(), serde_json::to_value(&binding)?);
        }
    }
    r.insert("valid".into(), json!(valid));
    r.insert("summary".into(), json!({ "errors": findings.iter().filter(|f| f.severity == Severity::Error).count(), "warnings": findings.iter().filter(|f| f.severity == Severity::Warning).count(), "diagnostics": findings.len() }));
    r.insert("diagnostics".into(), json!(diags));
    if cut > 0 {
        r.insert("truncated".into(), json!({ "diagnostics": cut }));
    }
    r.insert("warnings".into(), json!(warnings));
    Ok(tidy(Value::Object(r)))
}

// ------------------------------------------------------------------ revisions

fn parse_ops(p: &Params) -> Result<(Vec<GraphOp>, Option<String>, Vec<String>)> {
    let raw = match (p.json("ops"), p.str("ops_file")) {
        (Some(v), _) => json_value(v, "ops")?,
        (None, Some(f)) => json_value(&Value::String(f.to_string()), "ops_file")?,
        _ => return Err(OntogenError::new("command.missing_param", "pass `ops` (a JSON list of graph ops) or `ops_file`").subject("ops")),
    };
    let (list, reason, addresses) = match raw {
        Value::Array(a) => (a, None, Vec::new()),
        Value::Object(mut o) if o.contains_key("ops") => {
            let reason = o.get("reason").and_then(|r| r.as_str()).map(str::to_string);
            let addresses =
                o.get("addresses").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            (o.remove("ops").and_then(|v| v.as_array().cloned()).unwrap_or_default(), reason, addresses)
        }
        v @ Value::Object(_) => (vec![v], None, Vec::new()),
        _ => return Err(OntogenError::new("command.invalid_param", "`ops` is a list of op objects tagged by `op`").subject("ops")),
    };
    let mut ops = Vec::new();
    let mut problems = Vec::new();
    for (i, v) in list.into_iter().enumerate() {
        match serde_json::from_value::<GraphOp>(v) {
            Ok(op) => ops.push(op),
            Err(e) => problems.push(json!({ "code": "graph.op", "severity": "error", "message": e.to_string(), "op_index": i,
                "hint": "ops are tagged by `op`; `graph.vocabulary` topic `ops` lists them" })),
        }
    }
    if !problems.is_empty() {
        let e = OntogenError::new("graph.revision", format!("{} op(s) do not parse: {}", problems.len(), problems[0]["message"].as_str().unwrap_or("")));
        return Err(e.subject("ops").hint(serde_json::to_string(&problems).unwrap_or_default()));
    }
    Ok((ops, reason, addresses))
}

fn draft_of(p: &Params) -> Result<GraphDraft> {
    let (ops, reason, addresses) = parse_ops(p)?;
    Ok(GraphDraft { reason: p.str("reason").map(str::to_string).or(reason).unwrap_or_default(), addresses: p.list("addresses").unwrap_or(addresses), ops })
}

fn expected_head(g: &GraphRef, p: &Params) -> Result<RevisionId> {
    match p.str("expected_head") {
        Some(sel) => revision_of(&g.doc, &g.branch, sel),
        None => Ok(g.head.clone()),
    }
}

fn revision_row(doc: &GraphDocument, id: &RevisionId) -> Value {
    match doc.log.revisions.iter().find(|r| r.id == *id) {
        Some(r) => {
            json!({ "id": r.id.as_str(), "parent": r.parent.as_ref().map(|x| x.as_str()), "seq": r.seq, "author": r.author, "reason": r.reason,
            "addresses": r.addresses, "ops": r.ops.len(), "expanded": r.expanded.len() })
        }
        None => Value::Null,
    }
}

fn diff_json(d: &thrum_gen_graph::GraphDiff, limit: usize) -> Value {
    let (added, ca) = bounded(d.added.iter().map(|e| json!({ "id": e.element, "group": e.group })).collect(), limit);
    let (removed, cr) = bounded(d.removed.iter().map(|e| json!({ "id": e.element, "group": e.group })).collect(), limit);
    let (changed, cc) = bounded(d.changed.iter().map(|e| json!({ "id": e.element, "group": e.group, "fields": e.fields })).collect(), limit);
    json!({ "identical": d.is_empty(), "summary": d.summary, "added": added, "removed": removed, "changed": changed, "truncated": ca + cr + cc })
}

fn revise(session: &mut Session, p: &Params, write: bool) -> Result<Value> {
    let g = read_graph(p)?;
    if p.has("revision") {
        return Err(OntogenError::new("graph.revision", "a revision is appended to a branch head; `revision` is not allowed here").subject("revision"));
    }
    let draft = draft_of(p)?;
    let (store, _) = templates_for(&g.graph, &g.path, p.str("templates"));
    let ctx = Context { repertoires: None, templates: if g.graph.performances.is_empty() { None } else { Some(&store) } };
    let expected = expected_head(&g, p)?;
    let limit = p.u64("limit").map_or(40, |v| v as usize);
    let pv = preview(&g.doc, &g.branch, Some(&expected), &draft, &ctx)?;
    let (diags, cut) = findings_json(&pv.findings, limit);
    let accepted = pv.valid();
    let mut r = header(&g);
    r.insert("accepted".into(), json!(accepted));
    if !accepted {
        if write {
            return Err(thrum_gen_graph::revise::rejection("the revision would leave the graph invalid", pv.findings.clone()));
        }
        r.insert("message".into(), json!("the revision would leave the graph invalid"));
        r.insert("diagnostics".into(), json!(diags));
        r.insert("written".into(), json!(false));
        return Ok(tidy(Value::Object(r)));
    }
    r.insert("diff".into(), diff_json(&pv.diff, limit));
    r.insert("expansion".into(), json!(pv.expanded.iter().map(|o| serde_json::to_value(o).unwrap_or(Value::Null)).take(limit).collect::<Vec<_>>()));
    r.insert("diagnostics".into(), json!(diags));
    if cut > 0 {
        r.insert("truncated".into(), json!({ "diagnostics": cut }));
    }
    // Untouched elements are byte-identical.
    let touched = pv.diff.touched();
    r.insert("untouched".into(), json!({ "touched": touched.len(), "identical": true }));
    let body = optional_creature(session, p)?;
    if let Some(b) = &body {
        let mut cache = ResolveCache::new();
        let before_ctx = b.context(&g.graph);
        let opts = CoverageOptions::default();
        let before = coverage(&before_ctx, &mut cache, &opts, None);
        let after_ctx = b.context(&pv.graph);
        let after = coverage(&after_ctx, &mut cache, &opts, None);
        let mut changed = Vec::new();
        for pa in &after.pairs_detail {
            if let Some(pb) = before.pairs_detail.iter().find(|x| x.from == pa.from && x.to == pa.to) {
                if pb.class != pa.class {
                    changed.push(json!({ "from": pa.from, "to": pa.to, "was": pb.class.name(), "now": pa.class.name(), "was_relationship": pb.class.relationship(), "now_relationship": pa.class.relationship() }));
                }
            }
        }
        r.insert("coverage".into(), json!({ "before": before.counts, "after": after.counts, "changed_pairs": bounded(changed, limit).0 }));
    } else {
        r.insert("coverage".into(), Value::Null);
    }
    if write {
        let author = author_of(session, p);
        let mut next = g.doc.clone();
        if p.flag("dry") {
            r.insert("written".into(), json!(false));
            return Ok(tidy(Value::Object(r)));
        }
        let applied = apply(&mut next, &g.branch, Some(&expected), &author, &draft, &ctx)?;
        r.insert("revision".into(), revision_row(&next, &applied.revision));
        r.insert("head".into(), json!(applied.revision.as_str()));
        r.insert("graph_hash".into(), json!(graph_hash(&applied.graph)));
        let before = doc_hash(&g.doc)?;
        return write_result(&next, p, Some(&before), r);
    }
    r.insert("revision_preview".into(), json!({ "parent": expected.as_str(), "reason": draft.reason, "addresses": draft.addresses }));
    r.insert("written".into(), json!(false));
    Ok(tidy(Value::Object(r)))
}

fn graph_revise_preview(s: &mut Session, p: &Params) -> Result<Value> {
    revise(s, p, false)
}
fn graph_revise_apply(s: &mut Session, p: &Params) -> Result<Value> {
    revise(s, p, true)
}

fn graph_rollback(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let to = revision_of(&g.doc, &g.branch, p.need("to")?)?;
    let expected = expected_head(&g, p)?;
    let reason = p.str("reason").map_or_else(|| format!("roll back to {}", to.as_str()), str::to_string);
    let author = author_of(session, p);
    let mut next = g.doc.clone();
    let applied = rollback(&mut next, &g.branch, Some(&expected), &author, &reason, &to)?;
    let mut r = header(&g);
    r.insert("accepted".into(), json!(true));
    r.insert("revision".into(), revision_row(&next, &applied.revision));
    r.insert("head".into(), json!(applied.revision.as_str()));
    r.insert("diff".into(), diff_json(&applied.diff, 40));
    r.insert("graph_hash".into(), json!(graph_hash(&applied.graph)));
    let before = doc_hash(&g.doc)?;
    write_result(&next, p, Some(&before), r)
}

fn graph_log(_: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let doc = &g.doc;
    let chain = effective_chain(&doc.log, &g.branch, LOG_PREFIX)?;
    let chain_ids: Vec<RevisionId> = chain.iter().map(|&i| doc.log.revisions[i].id.clone()).collect();
    let limit = p.u64("limit").map_or(20, |v| v as usize);
    let element = p.str("element");
    let mut walk = Vec::new();
    let mut at = doc.log.heads.get(&g.branch).cloned();
    while let Some(id) = at {
        let Some(r) = doc.log.revisions.iter().find(|r| r.id == id) else { break };
        at = r.parent.clone();
        walk.push(r);
    }
    let total = walk.len();
    let mut rows = Vec::new();
    for rev in &walk {
        let parent = rev.parent.clone().unwrap_or_else(RevisionId::root);
        let touched: Vec<String> = thrum_gen_graph::diff_revisions(doc, &parent, &rev.id).map(|d| d.touched().into_iter().collect()).unwrap_or_default();
        if let Some(e) = element {
            if !touched.iter().any(|t| t == e || t.ends_with(&format!(":{e}")) || t.contains(&format!("/{e}"))) {
                continue;
            }
        }
        let mut row = revision_row(doc, &rev.id);
        row["effective"] = json!(chain_ids.contains(&rev.id));
        row["touched"] = json!(touched.iter().take(12).collect::<Vec<_>>());
        rows.push(row);
        if rows.len() >= limit {
            break;
        }
    }
    let mut r = header(&g);
    r.insert("count".into(), json!(rows.len()));
    r.insert("revisions".into(), json!(rows));
    r.insert("head".into(), json!(head_of(doc, &g.branch).as_str()));
    r.insert("active".into(), json!(doc.log.active));
    r.insert("branches".into(), json!(doc.log.heads.keys().collect::<Vec<_>>()));
    r.insert("truncated".into(), json!(total > limit && element.is_none()));
    Ok(tidy(Value::Object(r)))
}

fn graph_branch_create(_: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let name = p.need("name")?;
    let from = match p.str("from") {
        Some(f) => revision_of(&g.doc, &g.branch, f)?,
        None => g.head.clone(),
    };
    let mut next = g.doc.clone();
    add_branch(&mut next, name, &from)?;
    let mut r = header(&g);
    r.insert("branch_created".into(), json!({ "name": name, "from": from.as_str() }));
    let before = doc_hash(&g.doc)?;
    write_result(&next, p, Some(&before), r)
}

fn graph_branch_adopt(_: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let name = p.need("name")?;
    let mut next = g.doc.clone();
    adopt_branch(&mut next, name)?;
    let mut r = header(&g);
    r.insert("active".into(), json!(name));
    let before = doc_hash(&g.doc)?;
    write_result(&next, p, Some(&before), r)
}

fn graph_branch_list(_: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let mut r = header(&g);
    r.insert("active".into(), json!(g.doc.log.active));
    r.insert("branches".into(), json!(g.doc.log.heads.iter().map(|(k, v)| json!({ "name": k, "head": v.as_str() })).collect::<Vec<_>>()));
    if g.doc.log.heads.is_empty() {
        r.insert("branches".into(), json!([{ "name": g.doc.log.active, "head": "root" }]));
    }
    Ok(tidy(Value::Object(r)))
}

fn graph_diff(_: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let (ra, a) = graph_of_selector(&g, p.need("a")?)?;
    let (rb, b) = graph_of_selector(&g, p.need("b")?)?;
    let mut d = diff(&a, &b);
    if let Some(rel) = p.str("relationship") {
        let keep = |e: &str| e.contains(rel);
        d.added.retain(|e| keep(&e.element));
        d.removed.retain(|e| keep(&e.element));
        d.changed.retain(|e| keep(&e.element));
    }
    let mut r = header(&g);
    r.insert("a".into(), json!({ "selector": p.str("a"), "revision": ra.as_str() }));
    r.insert("b".into(), json!({ "selector": p.str("b"), "revision": rb.as_str() }));
    r.insert("elements".into(), diff_json(&d, p.u64("limit").map_or(50, |v| v as usize)));
    r.insert("identical".into(), json!(d.is_empty()));
    Ok(tidy(Value::Object(r)))
}

// ------------------------------------------------------------------ graph.schema, graph.vocabulary

const GRAPH_SCHEMA_TEXT: &str = include_str!("../../../../assets/gen/schemas/graph.schema.json");

fn graph_schema(_: &mut Session, p: &Params) -> Result<Value> {
    let v: Value = serde_json::from_str(GRAPH_SCHEMA_TEXT)?;
    let defs: Vec<String> =
        v.get("$defs").or_else(|| v.get("definitions")).and_then(|d| d.as_object()).map(|o| o.keys().cloned().collect()).unwrap_or_default();
    if let Some(name) = p.str("definition") {
        let d = v.get("$defs").or_else(|| v.get("definitions")).and_then(|d| d.get(name));
        return match d {
            Some(d) => Ok(json!({ "schema": GRAPH_SCHEMA, "definition": name, "value": d })),
            None => Err(super::graph_support::unknown("definition", name, &defs)),
        };
    }
    if p.flag("full") {
        return Ok(json!({ "schema": GRAPH_SCHEMA, "value": v }));
    }
    Ok(json!({ "schema": GRAPH_SCHEMA, "title": v.get("title"), "definitions": defs, "hint": "pass `definition` for one, `full` for all" }))
}

fn graph_vocabulary(_: &mut Session, p: &Params) -> Result<Value> {
    let topics = p.list("topics").unwrap_or_default();
    let all = ["acts", "conditions", "selectors", "style", "triggers", "claims", "enums", "ops"];
    for t in &topics {
        if !all.contains(&t.as_str()) {
            return Err(OntogenError::new("command.invalid_param", format!("no topic `{t}`")).subject(t.clone()).hint(format!("topics: {}", all.join(", "))));
        }
    }
    let want = |t: &str| topics.is_empty() || topics.iter().any(|x| x == t);
    let mut r = Map::new();
    if want("acts") {
        r.insert("acts".into(), json!([
            { "kind": "anticipate", "fields": { "amount": "0..1 scale of the small move against what follows" } },
            { "kind": "shift_weight", "fields": { "off": "selector (supports to unload)", "onto": "selector", "amount": "0..1 of the way to the target" } },
            { "kind": "release", "fields": { "supports": "selector; the supports leave the ground and stay free" }, "note": "the support stays free through the end of the bridge" },
            { "kind": "feet", "fields": { "steps": "[{select, to: destination|here|under, start: trigger, stagger_s, lift, ease, drag 0..1, tolerance_len}]" } },
            { "kind": "rock", "fields": { "cycles": "u32", "amplitude": "attitude shift", "advance_len": "L" } },
            { "kind": "slide", "fields": { "select": "selector", "to": "place", "drag": "0..1" } },
            { "kind": "pivot", "fields": { "about": "[rest ids]", "pitch": "destination|degrees", "yaw": "destination|degrees" } },
            { "kind": "move_body", "fields": { "to": "destination|here|offset", "lead": "together|front|rear", "via": "[{at 0..1, height 0..1, fore_aft_len, pitch_deg}]" } },
            { "kind": "rest", "fields": { "rests": "[rest ids] (empty: the destination's required rests)" } },
            { "kind": "unrest", "fields": { "rests": "[rest ids] (empty: the start rests the destination lacks)" } },
            { "kind": "fold", "fields": { "select": "selector", "ratio": "reach ratio or null" } },
            { "kind": "unfold", "fields": { "select": "selector", "ratio": "reach ratio or null" } },
            { "kind": "shape", "fields": { "chains": "[{chain, delay_s, ease, overshoot, settle}]" } },
            { "kind": "settle", "fields": { "targets": "[selector]", "amount": "overshoot", "time_s": "seconds" } },
            { "kind": "stop", "fields": { "square": "bool" }, "note": "not lowered by the supports strategy: reported and skipped" },
            { "kind": "turn", "fields": { "to": "target", "rate_dps": "degrees per second or null" } },
            { "kind": "follow", "fields": { "target": "follower id", "frequency_hz": "opt", "damping": "opt", "gain": "opt", "drag": "opt" } },
            { "kind": "reach", "fields": { "effector": "support id", "to": "target ref", "hold_s": "seconds" } },
            { "kind": "perform", "fields": { "performance": "ref", "mask": "[channels]" } },
            { "kind": "hold", "fields": { "seconds": "pause" } },
        ]));
    }
    if want("conditions") {
        r.insert("conditions".into(), json!([
            { "kind": "reach", "fields": "effector, landmark, within_len, at" }, { "kind": "planted", "fields": "select, min" }, { "kind": "free", "fields": "select" },
            { "kind": "resting", "fields": "select, min" }, { "kind": "stable", "fields": "margin_len" }, { "kind": "still", "fields": "max_speed" },
            { "kind": "moving", "fields": "speed [lo, hi]" }, { "kind": "settled", "fields": "max_speed" }, { "kind": "body", "fields": "height, pitch_deg, roll_deg bands" },
            { "kind": "support_at", "fields": "select, of, within_len" }, { "kind": "loaded", "fields": "select, load [lo, hi]" }, { "kind": "posture", "fields": "select" },
            { "kind": "style", "fields": "key, range" }, { "kind": "target", "fields": "slot" }, { "kind": "capability", "fields": "group, min" }, { "kind": "not", "fields": "condition" },
        ]));
    }
    if want("selectors") {
        r.insert("selectors".into(), json!({
            "grammar": "union ::= inter {'|' inter}; inter ::= unary {'&' unary}; unary ::= {'!'} atom",
            "atoms": ["*", "<id> (glob with *)", "family:<name>", "@<group>", "side:left|right|center", "girdle:<n>|last", "rest:<id>", "landmark:<id>", "bone:<id>", "goal:<name>",
                      "set:kept|moved|freed|landing", "entry", "destination", "bridge:<relationship>  (origin: mid-bridge)", "phase:<relationship>.<phase>  (origin: mid-phase)"],
            "origin_scores": "phase: 6, bridge: 5, id: 4, family: 3, union or group: 2, *: 0 (plus 1 per `when`, at most 3)" }));
    }
    if want("style") {
        let keys: Vec<Value> = thrum_gen_motion::style_keys().iter().map(|k| json!({ "key": k.key, "neutral": k.neutral, "min": k.min, "max": if k.max.is_finite() { json!(k.max) } else { Value::Null }, "doc": k.doc })).collect();
        let rel: Vec<Value> =
            thrum_gen_graph::REL_STYLE_KEYS.iter().map(|k| json!({ "key": k.key, "neutral": k.neutral, "range": format!("{:?}", k.range) })).collect();
        r.insert("style".into(), json!({ "motion_keys": keys, "relationship_keys": rel }));
    }
    if want("triggers") {
        r.insert("triggers".into(), json!([
            { "kind": "start", "fields": "delay_s" }, { "kind": "with", "fields": "phase, offset_s" }, { "kind": "after", "fields": "phase, at (0..1 of its duration), offset_s" },
            { "kind": "event", "fields": "event (contact:<rest>, land:<support>, lift:<support>), offset_s" }]));
    }
    if want("claims") {
        r.insert("claims".into(), json!({ "modes": ["exclusive", "additive", "shared", "support_free", "support_planted", "support_resting"], "goal_parts": ["eyes", "head", "neck"] }));
    }
    if want("enums") {
        r.insert("enums".into(), json!({ "posture_class": ["standing", "sitting", "lying", "crouching", "coiled", "travelling", "other"], "support_state": ["planted", "resting", "free"],
            "node_kind": ["hold", "activity", "action", "reaction", "travel"], "interrupt_policy": ["free", "finish", "protect", "recover"],
            "mechanism": ["compose", "continuous", "choreography", "authored"], "synthesis": ["allow", "cached", "deny"], "compat_verdict": ["allow", "forbid", "suspend"],
            "plan_origin": ["authored", "explicit", "continuous", "rule", "generic", "recovery"] }));
    }
    if want("ops") {
        r.insert(
            "ops".into(),
            json!([
                "add_posture",
                "remove_posture",
                "set_posture",
                "set_posture_pose",
                "set_body",
                "set_motion",
                "set_support_bands",
                "add_rest",
                "set_rest",
                "remove_rest",
                "set_reach_bands",
                "set_placement",
                "add_node",
                "remove_node",
                "set_node",
                "add_claim",
                "set_claim",
                "remove_claim",
                "add_entry",
                "set_entry",
                "remove_entry",
                "add_exit",
                "set_exit",
                "remove_exit",
                "set_holds",
                "set_interrupts",
                "add_relationship",
                "remove_relationship",
                "set_relationship",
                "set_mechanism",
                "set_destination",
                "add_phase",
                "set_phase",
                "remove_phase",
                "move_phase",
                "set_trigger",
                "set_constraints",
                "set_timing",
                "set_relationship_interrupts",
                "add_variant",
                "set_variant_style",
                "add_variant_op",
                "remove_variant_op",
                "remove_variant",
                "add_patch",
                "set_patch",
                "remove_patch",
                "set_authored",
                "clear_authored",
                "add_compat_rule",
                "remove_compat_rule",
                "set_style_sheet",
                "remove_style_sheet",
                "set_default_style",
                "set_defaults",
                "set_binding",
                "import_repertoire",
                "rollback"
            ]),
        );
    }
    Ok(Value::Object(r))
}

// ------------------------------------------------------------------ registry

pub(super) fn specs() -> Vec<CommandSpec> {
    let detail = || -> Vec<ParamSpec> {
        vec![
            def("detail", Ty::Enum(&["summary", "standard", "full"]), "standard", "How much of each element is returned."),
            opt("limit", Ty::U64, "Most items of each long list; the rest is counted in `truncated`."),
        ]
    };
    let with = |mut a: Vec<ParamSpec>, b: Vec<ParamSpec>| -> Vec<ParamSpec> {
        a.extend(b);
        a
    };
    let revise_params = || -> Vec<ParamSpec> {
        let mut v = graph_params().into_iter().filter(|p| p.name != "revision").collect::<Vec<_>>();
        v.extend(creature_opt_params());
        v.extend(author_params());
        v.extend([
            opt("ops", Ty::Json, "The ops: a JSON list, one op object or `{ops, reason, addresses}` (or the path of a JSON file); each op is tagged by `op` (`graph.vocabulary` topic `ops`)."),
            opt("ops_file", Ty::Path, "A JSON file holding the ops, as `ops`."),
            opt("templates", Ty::Path, "Directory the `file` performance references resolve in (default beside the graph)."),
            opt("limit", Ty::U64, "Most items of each long list."),
        ]);
        v
    };
    vec![
        CommandSpec::new(
            "graph.new",
            "Create a graph document with its id, defaults and binding and no postures, nodes or relationships; the first revision adds the content.",
            with(vec![req("id", Ty::Str, "Graph id, `[a-z][a-z0-9_.-]*`."), opt("name", Ty::Str, "Display name (default the id)."), opt("defaults", Ty::Json, "Overrides of the graph defaults (`inertial_settle_s`, `generic`, `style`, `synthesis`, ...)."),
                 def("bind", Ty::Bool, "false", "Record the signature, proportion key and reference length of `creature` in the binding."),
                 opt("out", Ty::Path, "Where to write the document."), def("dry", Ty::Bool, "false", "Do everything except write.")], creature_opt_params()),
            "`graph` {id, name, graph_hash}, `diagnostics`, `out`, `written`.",
            graph_new,
        ),
        CommandSpec::new(
            "graph.show",
            "The resolved graph at a head or revision: counts, sections (postures, nodes, relationships, rules, styles, compat, defaults, binding) by level of detail, or one element by id (a phase is `<relationship>/<phase>`, a variant `<relationship>:<variant>`).",
            with(with(graph_params(), detail()), vec![opt("sections", Ty::List, "Sections to list: postures, nodes, relationships, rules, styles, compat, defaults, binding."), opt("element", Ty::Str, "One element by id."),
                 def("full", Ty::Bool, "false", "Include the whole resolved document."), opt("out", Ty::Path, "Write the resolved graph as JSON here.")]),
            "the header, `summary` {counts...}, the sections asked for, `element`, `truncated`.",
            graph_show,
        ),
        CommandSpec::new(
            "graph.overview",
            "One screen of text: postures, nodes by kind, relationships, and with a creature the binding, the coverage classes as a compact letter matrix and the worst issues.",
            with(with(graph_params(), creature_opt_params()), vec![def("max_chars", Ty::U64, "6000", "Longest text returned.")]),
            "the header, `summary`, `text`.",
            graph_overview,
        ),
        CommandSpec::new(
            "graph.validate",
            "Structural validation of a head (with templates: claim coverage and hold-matches-posture) and, with a creature, the binding: whether every posture realises and every relationship's strategy is available on the body.",
            with(with(graph_params(), creature_opt_params()), vec![opt("templates", Ty::Path, "Directory the `file` performance references resolve in."), def("realise", Ty::Bool, "true", "With a creature, realise every posture."), opt("limit", Ty::U64, "Most diagnostics listed.")]),
            "the header, `valid`, `summary`, `diagnostics`, `binding` {class, postures, relationships, missing}, `warnings`.",
            graph_validate,
        ),
        CommandSpec::new(
            "graph.revise.preview",
            "Check a revision on a copy without recording it: acceptance, the element diff, the expansion of each op, and with a creature the coverage classes before and after.",
            revise_params(),
            "the header, `accepted`, `diff`, `expansion`, `untouched`, `coverage` {before, after, changed_pairs}, `revision_preview`, `written: false`; rejected: `diagnostics`.",
            graph_revise_preview,
        ),
        CommandSpec::new(
            "graph.revise.apply",
            "Append a revision to a branch and write the document. A revision that would leave the graph invalid is refused and nothing is written.",
            with(revise_params(), write_params()),
            "the header, `accepted`, `revision`, `head`, `diff`, `coverage`, `out`, `written`, `hash_before`, `hash_after`.",
            graph_revise_apply,
        )
        .varying(),
        CommandSpec::new(
            "graph.rollback",
            "Restore an earlier state by appending a rollback revision; nothing is deleted.",
            with(with(graph_params().into_iter().filter(|p| p.name != "revision").collect(), author_params()), with(vec![req("to", Ty::Str, "Revision selector to restore.")], write_params())),
            "the header, `revision`, `head`, `diff`, `out`, `written`.",
            graph_rollback,
        ),
        CommandSpec::new(
            "graph.log",
            "The revision chain of a branch with what each revision touched.",
            with(graph_params(), vec![def("limit", Ty::U64, "20", "Most recent revisions."), opt("element", Ty::Str, "Only revisions that touched this element id.")]),
            "the header, `revisions` [{id, parent, seq, author, reason, ops, addresses, touched, effective}], `head`, `active`, `branches`.",
            graph_log,
        ),
        CommandSpec::new(
            "graph.branch.create",
            "Add a branch at a revision (default the head).",
            with(with(graph_params(), vec![req("name", Ty::Str, "New branch name."), opt("from", Ty::Str, "Revision selector it starts at.")]), write_params()),
            "the header, `branch_created`, `out`, `written`.",
            graph_branch_create,
        ),
        CommandSpec::new(
            "graph.branch.adopt",
            "Make a branch the active one (the head `relate.*` and `stage.*` read by default).",
            with(with(graph_params(), vec![req("name", Ty::Str, "Branch to make active.")]), write_params()),
            "the header, `active`, `out`, `written`.",
            graph_branch_adopt,
        ),
        CommandSpec::new("graph.branch.list", "The branches of a graph document and their heads.", graph_params(), "the header, `active`, `branches`.", graph_branch_list),
        CommandSpec::new(
            "graph.diff",
            "The difference of two revisions by element id: postures, nodes, relationships, each phase (`phase:<relationship>/<phase>`), variants, patches, compatibility rules, styles.",
            with(graph_params(), vec![req("a", Ty::Str, "Revision selector."), req("b", Ty::Str, "Revision selector."), opt("relationship", Ty::Str, "Restrict to elements naming this relationship."), def("limit", Ty::U64, "50", "Most changed elements listed.")]),
            "the header, `a`, `b`, `elements` {identical, summary, added, removed, changed}, `identical`.",
            graph_diff,
        ),
        CommandSpec::new(
            "graph.schema",
            "The JSON Schema of a graph document: its definitions, one definition, or all.",
            vec![opt("definition", Ty::Str, "One definition by name."), def("full", Ty::Bool, "false", "The whole schema.")],
            "`schema`, `definitions`, or `definition` and `value`.",
            graph_schema,
        ),
        CommandSpec::new(
            "graph.vocabulary",
            "The words a graph is written in: acts, conditions, the selector grammar, style keys with ranges, triggers, claims, enums and ops.",
            vec![opt("topics", Ty::List, "acts, conditions, selectors, style, triggers, claims, enums, ops (default all).")],
            "one key per topic.",
            graph_vocabulary,
        ),
    ]
}

#[allow(dead_code)]
fn _unused(_: &Value) -> Value {
    finding_json(&thrum_gen_core::Diagnostic::error("x", "y"));
    short("");
    let _ = document_hash;
    let _ = unknown;
    Value::Null
}
