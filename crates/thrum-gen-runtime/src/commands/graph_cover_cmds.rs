//! `graph.coverage`, `graph.reachability`, `graph.compat`, `graph.concurrency`, `graph.allow` and
//! `graph.capture_posture` (docs/relationship-observatory.md sections 4.2 to 4.4).

use super::graph_support::{
    author_of, author_params, bounded, creature_req_params, doc_hash, graph_hash, graph_params, header, read_graph, required_creature, templates_for, unknown,
    write_params, write_result,
};
use super::motion_support::tidy;
use super::relate_analysis::compile_and_analyse;
use super::relate_state::parse_state;
use super::{def, opt, req, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_graph::{
    apply, compatibility, preview, Claim, ClaimMode, CompatClass, Context, Entry, GraphDraft, GraphOp, Posture, Rest, Selector, SupportBand, SupportPlace,
    SupportState,
};
use thrum_gen_observe::coverage::{
    compat_matrix, compat_text, concurrency, coverage, matrix_text, node_timeline, reachability, CoverageOptions, PairFinding, ResolutionClass,
};
use thrum_gen_relate::{classify_plain, ResolveCache};

fn pair_json(p: &thrum_gen_observe::coverage::PairCoverage) -> Value {
    json!({ "from": p.from, "to": p.to, "pair": p.pair, "class": p.class, "depends_on_generic": p.depends_on_generic,
        "candidates_passed_over": p.candidates_passed_over, "units": p.units, "findings": p.findings.len() })
}

fn graph_coverage(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let ctx = body.context(&g.graph);
    let mut cache = ResolveCache::new();
    let diagnose = p.flag("diagnose");
    let opts = CoverageOptions { diagnose, filter: p.str("filter").map(str::to_string), limit: p.u64("limit").map_or(10, |v| v as usize) };
    let mut diag = |pc: &thrum_gen_observe::coverage::PairCoverage, res: &thrum_gen_relate::Resolved| -> Vec<PairFinding> {
        let Some(bridge) = &res.bridge else { return Vec::new() };
        let Some(rel) = pc.class.relationship().or(match &res.resolution {
            thrum_gen_relate::Resolution::Bridge { plan } => {
                plan.relationship.as_deref().or((plan.origin == thrum_gen_relate::PlanOrigin::Generic).then_some("generic"))
            }
            _ => None,
        }) else {
            return Vec::new();
        };
        let class = format!("{}:{}:free", pc.from, "");
        let _ = class;
        let start_class = format!("{}:canonical:free", pc.from);
        match compile_and_analyse(session, &body, &ctx, bridge, rel, &start_class, None) {
            Ok((_, a)) => a
                .findings
                .iter()
                .map(|f| PairFinding {
                    id: f.id.clone(),
                    validator: f.validator.clone(),
                    severity: f.severity.clone(),
                    summary: f.summary.clone(),
                    relationship: Some(f.relationship.clone()),
                    at_s: Some(f.at_s),
                    start_class: f.start_class.clone(),
                })
                .collect(),
            Err(e) => vec![PairFinding {
                id: "fnd-compile".into(),
                validator: "relation.compile".into(),
                severity: "error".into(),
                summary: e.message,
                relationship: Some(rel.to_string()),
                at_s: None,
                start_class,
            }],
        }
    };
    let rep = coverage(&ctx, &mut cache, &opts, if diagnose { Some(&mut diag) } else { None });
    let limit = p.u64("rows").map_or(40, |v| v as usize);
    let mut r = header(&g);
    r.insert(
        "summary".into(),
        json!({ "holds": rep.holds, "actions": rep.actions, "reactions": rep.reactions, "pairs": rep.pairs, "covered_pairs": rep.covered_pairs, "counts": rep.counts,
            "relationships": { "explicit": rep.explicit_relationships, "rule": rep.rule_relationships, "authored": rep.authored_relationships },
            "relationships_used": rep.relationships_used, "relationships_per_pair": rep.relationships_per_pair,
            "pairs_covered_per_relationship_used": if rep.relationships_used > 0 { rep.covered_pairs as f32 / rep.relationships_used as f32 } else { 0.0 },
            "generic_pairs": rep.generic_pairs.len(), "unsupported": rep.unsupported.len(), "diagnosed": rep.diagnosed, "work_units": rep.units,
            "mode": if diagnose { "diagnose: each resolved pair synthesised from its canonical start" } else { "analytic: pre-checks and the continuity test, no synthesis" } }),
    );
    if p.bool_or("text", true) {
        r.insert("text".into(), json!(matrix_text(&rep)));
    }
    r.insert("unsupported".into(), json!(rep.unsupported.iter().take(limit).collect::<Vec<_>>()));
    r.insert("generic_pairs".into(), json!(rep.generic_pairs.iter().take(limit).collect::<Vec<_>>()));
    r.insert("unused_relationships".into(), json!(rep.unused_relationships));
    let (rows, cut) = bounded(rep.pairs_detail.iter().filter(|x| !matches!(x.class, ResolutionClass::Here {})).map(pair_json).collect(), limit);
    r.insert("pairs".into(), json!(rows));
    if cut > 0 {
        r.insert("truncated".into(), json!({ "pairs": cut }));
    }
    if diagnose {
        let mut findings: Vec<Value> = Vec::new();
        for pc in &rep.pairs_detail {
            for f in &pc.findings {
                findings.push(
                    json!({ "pair": format!("{} > {}", pc.from, pc.to), "id": f.id, "validator": f.validator, "severity": f.severity, "summary": f.summary,
                    "relationship": f.relationship, "at_s": f.at_s, "start_class": f.start_class }),
                );
            }
        }
        let (fs, cut) = bounded(findings, p.u64("findings_limit").map_or(40, |v| v as usize));
        r.insert("findings".into(), json!(fs));
        if cut > 0 {
            r.insert("truncated_findings".into(), json!(cut));
        }
    }
    Ok(tidy(Value::Object(r)))
}

fn graph_reachability(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let ctx = body.context(&g.graph);
    let from = p.need("from")?;
    let mut cache = ResolveCache::new();
    let reach = reachability(&ctx, &mut cache, from, !p.flag("synthesize")).ok_or_else(|| {
        unknown("posture", from, &g.graph.postures.iter().map(|x| x.id.clone()).collect::<Vec<_>>())
            .hint("`from` is a posture id (the canonical state of a hold is its posture realised)")
    })?;
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for x in &reach {
        *counts.entry(x.class.name()).or_default() += 1;
    }
    let mut text = format!("from {from}:\n");
    for x in &reach {
        let extra = match &x.class {
            ResolutionClass::Via { path, .. } => format!(" via {}", path.join(", ")),
            c => c.relationship().map_or(String::new(), |r| format!(" ({r})")),
        };
        text.push_str(&format!("  {} {:<22}{}\n", x.class.letter(), x.target, extra));
    }
    let mut r = header(&g);
    r.insert("from".into(), json!(from));
    r.insert("summary".into(), json!({ "targets": reach.len(), "counts": counts, "unreachable": reach.iter().filter(|x| matches!(x.class, ResolutionClass::Unsupported { .. })).count() }));
    r.insert("text".into(), json!(text));
    r.insert("reach".into(), json!(bounded(reach, p.u64("limit").map_or(60, |v| v as usize)).0));
    Ok(tidy(Value::Object(r)))
}

// ------------------------------------------------------------------ compat and concurrency

fn graph_compat(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let (store, _) = templates_for(&g.graph, &g.path, p.str("templates"));
    let m = compat_matrix(&g.graph, &body.prep.articulation, &p.list("nodes").unwrap_or_default(), Some(&store));
    let mut r = header(&g);
    r.insert("summary".into(), json!({ "nodes": m.nodes.len(), "counts": m.counts, "asymmetric": m.asymmetric.len() }));
    r.insert("text".into(), json!(compat_text(&m)));
    if let (Some(a), Some(b)) = (p.str("a"), p.str("b")) {
        let ia = m.nodes.iter().position(|n| n == a).ok_or_else(|| unknown("node", a, &m.nodes))?;
        let ib = m.nodes.iter().position(|n| n == b).ok_or_else(|| unknown("node", b, &m.nodes))?;
        r.insert(
            "pair".into(),
            json!({ "active": a, "candidate": b, "verdict": m.cells[ia][ib].verdict, "deciding": m.cells[ia][ib].deciding,
            "reverse": { "verdict": m.cells[ib][ia].verdict, "deciding": m.cells[ib][ia].deciding } }),
        );
    }
    r.insert("asymmetric".into(), json!(m.asymmetric));
    let cells: Vec<Value> = m
        .nodes
        .iter()
        .enumerate()
        .flat_map(|(i, a)| {
            m.cells[i]
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(j, c)| json!({ "active": a, "candidate": m.nodes[j], "verdict": c.verdict, "deciding": c.deciding.iter().take(2).collect::<Vec<_>>() }))
                .collect::<Vec<_>>()
        })
        .collect();
    r.insert("cells".into(), json!(bounded(cells, p.u64("limit").map_or(40, |v| v as usize)).0));
    Ok(tidy(Value::Object(r)))
}

fn graph_concurrency(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let (store, _) = templates_for(&g.graph, &g.path, p.str("templates"));
    let ids = p.list("nodes").unwrap_or_default();
    if ids.is_empty() {
        return Err(OntogenError::new("command.missing_param", "`nodes` lists the performances run together, lowest layer first")
            .subject("nodes")
            .hint(format!("nodes: {}", g.graph.performances.iter().map(|n| n.id.clone()).collect::<Vec<_>>().join(", "))));
    }
    let o = concurrency(&g.graph, &body.prep.articulation, &ids, Some(&store)).map_err(|e| OntogenError::new("graph.unknown_node", e).subject("nodes"))?;
    let mut r = header(&g);
    r.insert("summary".into(), json!({ "nodes": ids, "verdict": o.verdict, "conflicts": o.conflicts.len() }));
    r.insert("conflicts".into(), json!(o.conflicts));
    r.insert("ownership".into(), json!(bounded(o.rows, p.u64("limit").map_or(60, |v| v as usize)).0));
    Ok(tidy(Value::Object(r)))
}

fn graph_allow(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let node_id = p.need("node")?;
    let node = g.graph.node(node_id).ok_or_else(|| unknown("node", node_id, &g.graph.performances.iter().map(|n| n.id.clone()).collect::<Vec<_>>()))?;
    let posture = Selector::parse(p.need("posture")?)?;
    let (store, _) = templates_for(&g.graph, &g.path, p.str("templates"));
    let matching: Vec<&Posture> = g.graph.postures.iter().filter(|x| posture.matches_named(&x.id, Some(&x.family))).collect();
    if matching.is_empty() {
        return Err(OntogenError::new("graph.unknown_posture", format!("`{posture}` selects no posture"))
            .subject(posture.to_string())
            .hint(format!("postures: {}", g.graph.postures.iter().map(|x| x.id.clone()).collect::<Vec<_>>().join(", "))));
    }
    // The claims of the node against each hold of those postures: an entry that contradicts the claims is rejected.
    let mut report = Vec::new();
    let mut contradictions = Vec::new();
    let cand = node_timeline(&g.graph, node, Some(&store), 99);
    for h in g.graph.performances.iter().filter(|n| n.kind.governs_body()) {
        let Some(hp) = &h.contract.holds else { continue };
        if !matching.iter().any(|x| hp.matches_named(&x.id, Some(&x.family))) {
            continue;
        }
        let v = compatibility(&g.graph, &body.prep.articulation, &node_timeline(&g.graph, h, Some(&store), 0), &cand);
        let class = v.class();
        report.push(json!({ "hold": h.id, "verdict": v }));
        if class == CompatClass::Exclusive {
            contradictions.push(format!("hold `{}` and `{node_id}` conflict: {}", h.id, serde_json::to_string(&v).unwrap_or_default()));
        }
    }
    if !contradictions.is_empty() {
        return Err(OntogenError::new("graph.allow_contradicts", format!("`{node_id}` cannot be entered in `{posture}`: {}", contradictions.join("; ")))
            .subject(node_id.to_string())
            .hint("free the supports the node needs in the hold's posture (`graph.revise.apply` with `set_support_bands`) or choose a posture whose hold does not claim them"));
    }
    let draft = GraphDraft {
        reason: p.str("reason").map_or_else(|| format!("allow `{node_id}` in {posture}"), str::to_string),
        addresses: p.list("addresses").unwrap_or_default(),
        ops: vec![GraphOp::AddEntry {
            node: node_id.to_string(),
            entry: Entry { posture: posture.clone(), when: Vec::new(), bind: BTreeMap::new(), start_beat: None },
        }],
    };
    let ctx = Context { repertoires: None, templates: if g.graph.performances.is_empty() { None } else { Some(&store) } };
    let pv = preview(&g.doc, &g.branch, Some(&g.head), &draft, &ctx)?;
    let mut r = header(&g);
    r.insert("accepted".into(), json!(pv.valid()));
    r.insert("holds".into(), json!(report));
    r.insert("diff".into(), json!({ "summary": pv.diff.summary, "changed": pv.diff.changed.iter().map(|c| &c.element).collect::<Vec<_>>(), "added": pv.diff.added.iter().map(|c| &c.element).collect::<Vec<_>>() }));
    if !pv.valid() {
        return Err(thrum_gen_graph::revise::rejection("the entry would leave the graph invalid", pv.findings));
    }
    // The resolution after the change, from each hold's canonical posture.
    let after_ctx = body.context(&pv.graph);
    let mut cache = ResolveCache::new();
    let mut resolutions = Vec::new();
    for x in &matching {
        if let Some(st) = thrum_gen_relate::canonical_posture_state(&after_ctx, &mut cache, x) {
            let req_info = thrum_gen_relate::RequestInfo { id: node_id.into(), kind: "action".into(), ..Default::default() };
            let res = thrum_gen_relate::resolve(
                &after_ctx,
                &mut cache,
                &st,
                &thrum_gen_relate::Target::Node { id: node_id.into() },
                &req_info,
                &thrum_gen_relate::ResolveOptions { analytic_only: true, ..Default::default() },
            );
            resolutions.push(json!({ "from": x.id, "class": thrum_gen_observe::coverage::class_of(&res.resolution).name() }));
        }
    }
    r.insert("resolution".into(), json!(resolutions));
    if p.flag("dry") {
        r.insert("written".into(), json!(false));
        return Ok(tidy(Value::Object(r)));
    }
    let author = author_of(session, p);
    let mut next = g.doc.clone();
    let applied = apply(&mut next, &g.branch, Some(&g.head), &author, &draft, &ctx)?;
    r.insert("head".into(), json!(applied.revision.as_str()));
    let before = doc_hash(&g.doc)?;
    write_result(&next, p, Some(&before), r)
}

// ------------------------------------------------------------------ graph.capture_posture

fn graph_capture_posture(session: &mut Session, p: &Params) -> Result<Value> {
    let g = read_graph(p)?;
    let body = required_creature(session, p)?;
    let ctx = body.context(&g.graph);
    let id = p.need("id")?;
    if !thrum_gen_graph::is_graph_slug(id) {
        return Err(OntogenError::new("graph.id", format!("`{id}` is not an id; ids are `[a-z][a-z0-9_.-]*`")).subject(id.to_string()));
    }
    let sref = parse_state(session, &body, &ctx, &g.graph, p.need("state")?, p)?;
    let m = &sref.state.measured;
    let band = |v: f32, w: f32| [v - w, v + w];
    let mut supports: Vec<SupportBand> = Vec::new();
    let mut placement: Vec<SupportPlace> = Vec::new();
    let mut reach = Vec::new();
    for (i, s) in m.supports.iter().enumerate() {
        let sel = Selector::parse(&ctx.art.supports[i].effector)?;
        supports.push(SupportBand { select: sel.clone(), state: s.state, count: [1, 1] });
        let w = p.f32("margin_len").unwrap_or(0.05);
        reach.push(thrum_gen_graph::ReachBand { select: sel.clone(), ratio: [(s.reach_ratio - 0.1).max(0.0), (s.reach_ratio + 0.1).min(1.0)] });
        if s.state != SupportState::Free {
            placement.push(SupportPlace { select: sel, fore_aft_len: band(s.fore_aft_len, w), lateral_len: band(s.lateral_len, w) });
        }
    }
    let mut rests: Vec<Rest> = Vec::new();
    for r in m.rests.iter().filter(|r| r.touching) {
        if let Some(geo) = ctx.rests.get(&r.id) {
            rests.push(Rest {
                id: r.id.clone(),
                on: geo.on.clone(),
                offset_len: [0.0; 3],
                radius_len: geo.radius_len,
                required: true,
                tolerance_len: geo.tolerance_len,
            });
        }
    }
    let best = classify_plain(&ctx, m).first().map(|b| b.posture.clone());
    let family = p
        .str("family")
        .map(str::to_string)
        .or_else(|| best.as_ref().and_then(|b| g.graph.posture(b)).map(|x| x.family.clone()))
        .unwrap_or_else(|| "upright".into());
    let class = p
        .str("class")
        .map_or_else(|| best.as_ref().and_then(|b| g.graph.posture(b)).map(|x| x.class), |c| serde_json::from_value(json!(c)).ok())
        .unwrap_or(thrum_gen_graph::PostureClass::Other);
    let wb = p.f32("margin_len").unwrap_or(0.05);
    let posture = Posture {
        id: id.to_string(),
        family,
        class,
        supports,
        rests,
        reach,
        placement,
        body: thrum_gen_graph::BodyBand {
            height: band(m.body_height, 0.05),
            fore_aft_len: band(m.fore_aft_len, 2.0 * wb),
            pitch_deg: band(m.pitch_deg, 5.0),
            roll_deg: band(m.roll_deg, 5.0),
        },
        motion: thrum_gen_graph::MotionBand { speed: [0.0, 0.15], yaw_rate_deg: [-30.0, 30.0] },
        pose: m.control.clone(),
        stable: true,
        notes: format!("captured from {}", sref.reference),
    };
    let op = GraphOp::AddPosture { posture: posture.clone() };
    // Does the captured posture realise and classify as itself?
    let mut check_graph = g.graph.clone();
    check_graph.postures.retain(|x| x.id != id);
    check_graph.postures.push(posture.clone());
    let cctx = body.context(&check_graph);
    let root = thrum_gen_motion::Placement { position: [0.0; 3], heading_deg: 0.0 };
    let a = thrum_gen_relate::realise_attempt(&cctx, &posture, &Default::default(), &root);
    let mut r = header(&g);
    r.insert("state".into(), super::relate_state::state_json(&ctx, &sref));
    r.insert("posture".into(), serde_json::to_value(&posture)?);
    r.insert("op".into(), serde_json::to_value(&op)?);
    r.insert("realises".into(), json!({ "ok": a.reasons.is_empty(), "reasons": a.reasons.iter().take(4).map(|x| &x.detail).collect::<Vec<_>>() }));
    r.insert("inside_itself".into(), json!(classify_plain(&cctx, m).iter().find(|x| x.posture == id).is_some_and(|x| x.inside)));
    r.insert("hint".into(), json!("apply with `graph.revise.apply` ops=[<op>]; bands are the measured values widened by `margin_len`"));
    if let Some(out) = p.str("out") {
        std::fs::write(out, serde_json::to_string_pretty(&posture)?)
            .map_err(|e| OntogenError::new("io.write_failed", format!("cannot write `{out}`: {e}")).subject(out))?;
        r.insert("out".into(), json!(out));
    }
    let _ = (Claim::clone, ClaimMode::Exclusive, graph_hash);
    Ok(tidy(Value::Object(r)))
}

pub(super) fn specs() -> Vec<CommandSpec> {
    let with = |mut a: Vec<ParamSpec>, b: Vec<ParamSpec>| -> Vec<ParamSpec> {
        a.extend(b);
        a
    };
    vec![
        CommandSpec::new(
            "graph.coverage",
            "For every ordered pair of holds (and stable postures no hold names), and for actions and reactions from each hold: which means connects them (explicit, authored, rule, generic, continuous, via, compose, already there, unsupported), as a compact letter matrix and counts, how many relationships cover how many pairs, the pairs that depend on the generic reconfiguration and the unsupported ones with reasons. `diagnose` synthesises each resolved pair from its canonical start and lists the findings of the continuity and bridge analysis.",
            with(with(graph_params(), creature_req_params()), vec![
                def("diagnose", Ty::Bool, "false", "Synthesise and analyse each resolved pair (slower)."),
                opt("filter", Ty::Str, "With `diagnose`: only pairs whose from or to matches this id (`*` globs)."),
                def("limit", Ty::U64, "10", "With `diagnose`: most pairs diagnosed."),
                def("rows", Ty::U64, "40", "Most pair rows listed."),
                def("findings_limit", Ty::U64, "40", "Most findings listed."),
                def("text", Ty::Bool, "true", "Include the text matrix."),
            ]),
            "the header, `summary` {counts, relationships used, pairs covered per relationship used, generic, unsupported, work_units}, `text`, `unsupported`, `generic_pairs`, `unused_relationships`, `pairs`, and with `diagnose` `findings`.",
            graph_coverage,
        ),
        CommandSpec::new(
            "graph.reachability",
            "What a request could reach from a posture: every hold, action and reaction with the class of the means (and the intermediate postures of a `via`), and for each unreachable target the reasons.",
            with(with(graph_params(), creature_req_params()), vec![req("from", Ty::Str, "Posture id the body starts in."), def("synthesize", Ty::Bool, "false", "Synthesise each candidate instead of stopping at the analytic checks."), opt("limit", Ty::U64, "Most targets listed.")]),
            "the header, `from`, `summary`, `text`, `reach` [{target, class, units}].",
            graph_reachability,
        ),
        CommandSpec::new(
            "graph.compat",
            "The compatibility of every ordered pair of performances (or the listed ones) derived from claim ownership, as a text matrix and, for a pair, the deciding claims in both orders.",
            with(with(graph_params(), creature_req_params()), vec![opt("nodes", Ty::List, "Restrict to these nodes."), opt("a", Ty::Str, "With `b`: the active node of one pair."), opt("b", Ty::Str, "With `a`: the candidate node."), opt("templates", Ty::Path, "Directory of the node templates (beats)."), opt("limit", Ty::U64, "Most cells listed.")]),
            "the header, `summary`, `text`, `pair`, `asymmetric`, `cells`.",
            graph_compat,
        ),
        CommandSpec::new(
            "graph.concurrency",
            "Who owns which resource when the listed performances run together (lowest layer first), with every conflict and the verdict of the set.",
            with(with(graph_params(), creature_req_params()), vec![req("nodes", Ty::List, "Node ids run together, lowest layer first."), opt("templates", Ty::Path, "Directory of the node templates (beats)."), opt("limit", Ty::U64, "Most ownership rows listed.")]),
            "the header, `summary`, `conflicts`, `ownership`.",
            graph_concurrency,
        ),
        CommandSpec::new(
            "graph.allow",
            "Allow a node to be entered in the postures a selector names: adds the entry, checks its claims against the holds of those postures (an entry that contradicts them is refused) and reports the resulting resolution from each posture.",
            with(with(with(graph_params().into_iter().filter(|p| p.name != "revision").collect(), creature_req_params()), author_params()), with(vec![req("node", Ty::Str, "The node to allow."), req("posture", Ty::Str, "Posture selector it may be entered in."), opt("templates", Ty::Path, "Directory of the node templates.")], write_params())),
            "the header, `accepted`, `holds`, `diff`, `resolution`, `head`, `out`, `written`.",
            graph_allow,
        )
        .varying(),
        CommandSpec::new(
            "graph.capture_posture",
            "Derive a posture from a measured state (`posture:<id>`, `pose:<json>`, `performance:<file>@<t>`, `bridge:...`): support bands from the contacts, placement, reach and body bands from the measured values widened by a margin, rests that touch, the pose. Returns the posture and the `add_posture` op, and whether it realises and classifies as itself.",
            with(with(graph_params(), creature_req_params()), vec![req("state", Ty::Str, "State reference."), req("id", Ty::Str, "Id of the new posture."), opt("family", Ty::Str, "Family (default the best match's)."), opt("class", Ty::Str, "Posture class (default the best match's)."), def("margin_len", Ty::F64, "0.05", "Widening of the measured bands, L."), opt("bridge_from", Ty::Str, "For a `bridge:` state: the state it is synthesised from."), opt("out", Ty::Path, "Write the posture JSON here.")]),
            "the header, `state`, `posture`, `op`, `realises`, `inside_itself`.",
            graph_capture_posture,
        ),
    ]
}
