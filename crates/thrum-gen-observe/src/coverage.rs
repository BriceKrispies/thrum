//! Coverage and reachability of a performance graph (docs/relationship-observatory.md section 3):
//! for every ordered pair of holds (and stable postures no hold names) and for actions and
//! reactions from each hold, which means gets the body there, and the claim tables behind
//! `graph.compat` and `graph.concurrency`.
//!
//! Pairs are resolved from canonical starts (the hold's posture realised on the body at the
//! origin) with [`thrum_gen_relate::resolve`]. A pair is `unsupported` only when resolution says
//! so from the canonical start. Mid-transition states are explored by `relate.sweep`, not here.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_graph::{
    compatibility, merge_claims, posture_claims, timeline_of, BeatSpan, ClaimTimeline, CompatClass, Compatibility, Mechanism, Node, NodeKind, PerformanceGraph,
    Posture, ResolvedBeats,
};
use thrum_gen_relate::{
    canonical_posture_state, resolve, MechanismKind, PlanOrigin, Reason, RelateContext, RequestInfo, Resolution, ResolveCache, ResolveOptions, Target,
};
use thrum_gen_rig::Articulation;

// ------------------------------------------------------------------ pairs

/// What the pair connects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairKind {
    HoldHold,
    HoldAction,
    HoldReaction,
}

/// The class of a resolution, as the matrix and the counts name it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResolutionClass {
    /// The target already holds.
    Here {},
    Explicit {
        relationship: String,
    },
    Authored {
        relationship: String,
    },
    Rule {
        relationship: String,
    },
    Generic {},
    Continuous {
        relationship: Option<String>,
    },
    Via {
        path: Vec<String>,
        classes: Vec<String>,
    },
    Compose {},
    Unsupported {
        reasons: Vec<Reason>,
    },
}

impl ResolutionClass {
    /// The class name used in `counts`.
    pub fn name(&self) -> &'static str {
        match self {
            ResolutionClass::Here {} => "here",
            ResolutionClass::Explicit { .. } => "explicit",
            ResolutionClass::Authored { .. } => "authored",
            ResolutionClass::Rule { .. } => "rule",
            ResolutionClass::Generic {} => "generic",
            ResolutionClass::Continuous { .. } => "continuous",
            ResolutionClass::Via { .. } => "via",
            ResolutionClass::Compose {} => "compose",
            ResolutionClass::Unsupported { .. } => "unsupported",
        }
    }
    /// The one-letter code of the compact matrix.
    pub fn letter(&self) -> char {
        match self {
            ResolutionClass::Here {} => '=',
            ResolutionClass::Explicit { .. } => 'E',
            ResolutionClass::Authored { .. } => 'A',
            ResolutionClass::Rule { .. } => 'R',
            ResolutionClass::Generic {} => 'G',
            ResolutionClass::Continuous { .. } => 'C',
            ResolutionClass::Via { .. } => 'V',
            ResolutionClass::Compose {} => 'O',
            ResolutionClass::Unsupported { .. } => 'U',
        }
    }
    /// The relationship the class names, if one.
    pub fn relationship(&self) -> Option<&str> {
        match self {
            ResolutionClass::Explicit { relationship } | ResolutionClass::Authored { relationship } | ResolutionClass::Rule { relationship } => {
                Some(relationship)
            }
            ResolutionClass::Continuous { relationship } => relationship.as_deref(),
            _ => None,
        }
    }
}

/// The class of a resolution.
pub fn class_of(r: &Resolution) -> ResolutionClass {
    let of_plan = |p: &thrum_gen_relate::BridgePlan| match (p.origin, &p.relationship) {
        (PlanOrigin::Explicit, Some(r)) => ResolutionClass::Explicit { relationship: r.clone() },
        (PlanOrigin::Authored, Some(r)) => ResolutionClass::Authored { relationship: r.clone() },
        (PlanOrigin::Rule, Some(r)) => ResolutionClass::Rule { relationship: r.clone() },
        (PlanOrigin::Continuous, r) => ResolutionClass::Continuous { relationship: r.clone() },
        (PlanOrigin::Recovery, _) | (PlanOrigin::Generic, _) => ResolutionClass::Generic {},
        (_, _) => ResolutionClass::Generic {},
    };
    match r {
        Resolution::AlreadyThere { .. } => ResolutionClass::Here {},
        Resolution::Compose {} => ResolutionClass::Compose {},
        Resolution::Bridge { plan } => of_plan(plan),
        Resolution::Path { via, steps } => ResolutionClass::Via { path: via.clone(), classes: steps.iter().map(|s| of_plan(s).name().to_string()).collect() },
        Resolution::Unsupported { reasons } => ResolutionClass::Unsupported { reasons: reasons.clone() },
    }
}

/// A finding of a diagnosed pair.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairFinding {
    pub id: String,
    pub validator: String,
    pub severity: String,
    pub summary: String,
    pub relationship: Option<String>,
    pub at_s: Option<f32>,
    pub start_class: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairCoverage {
    pub from: String,
    pub to: String,
    pub pair: PairKind,
    pub class: ResolutionClass,
    pub depends_on_generic: bool,
    pub candidates_passed_over: u32,
    pub units: u64,
    pub findings: Vec<PairFinding>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CoverageOptions {
    /// Synthesise each resolved pair (not only the analytic pre-checks) and call the diagnoser.
    pub diagnose: bool,
    /// Only pairs whose from or to matches this id (`*` globs).
    pub filter: Option<String>,
    /// Most pairs diagnosed.
    pub limit: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CoverageReport {
    pub holds: u32,
    pub actions: u32,
    pub reactions: u32,
    pub pairs: u32,
    pub counts: BTreeMap<String, u32>,
    pub explicit_relationships: u32,
    pub rule_relationships: u32,
    pub authored_relationships: u32,
    /// Pairs that are not unsupported.
    pub covered_pairs: u32,
    /// Relationships chosen for at least one pair.
    pub relationships_used: u32,
    /// (explicit + rule + authored) / pairs.
    pub relationships_per_pair: f32,
    pub generic_pairs: Vec<(String, String)>,
    pub unsupported: Vec<(String, String)>,
    pub unused_relationships: Vec<String>,
    /// The names of the rows and columns of the matrix: holds first, then actions, then reactions.
    pub rows: Vec<String>,
    pub cols: Vec<String>,
    pub pairs_detail: Vec<PairCoverage>,
    pub units: u64,
    pub diagnosed: u32,
}

/// One thing a pair is made of.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub target: Target,
    /// The posture realised as the canonical start (holds and postures).
    pub start_posture: Option<String>,
    pub kind: Option<NodeKind>,
}

fn glob(pattern: &str, s: &str) -> bool {
    if !pattern.contains('*') {
        return pattern == s;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut at = 0usize;
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() {
            continue;
        }
        match s[at..].find(p) {
            Some(k) => {
                if i == 0 && k != 0 {
                    return false;
                }
                at += k + p.len();
            }
            None => return false,
        }
    }
    parts.last().is_none_or(|l| l.is_empty() || s.ends_with(l))
}

/// The holds (hold and travel nodes, then stable postures no hold names), actions and reactions.
pub fn items_of(graph: &PerformanceGraph) -> (Vec<Item>, Vec<Item>, Vec<Item>) {
    let mut holds: Vec<Item> = Vec::new();
    let mut named: BTreeSet<String> = BTreeSet::new();
    for n in graph.performances.iter().filter(|n| n.kind.governs_body()) {
        let start = n
            .contract
            .holds
            .as_ref()
            .and_then(|h| graph.postures.iter().find(|p| h.matches_named(&p.id, Some(&p.family))))
            .or_else(|| n.contract.entry.iter().find_map(|e| graph.postures.iter().find(|p| e.posture.matches_named(&p.id, Some(&p.family)))))
            .map(|p| p.id.clone());
        if let Some(h) = &n.contract.holds {
            for p in graph.postures.iter().filter(|p| h.matches_named(&p.id, Some(&p.family))) {
                named.insert(p.id.clone());
            }
        }
        holds.push(Item { id: n.id.clone(), target: Target::Node { id: n.id.clone() }, start_posture: start, kind: Some(n.kind) });
    }
    for p in graph.postures.iter().filter(|p| p.stable && !named.contains(&p.id)) {
        holds.push(Item { id: p.id.clone(), target: Target::Posture { id: p.id.clone() }, start_posture: Some(p.id.clone()), kind: None });
    }
    let by_kind = |k: NodeKind| -> Vec<Item> {
        graph
            .performances
            .iter()
            .filter(|n| n.kind == k)
            .map(|n| Item { id: n.id.clone(), target: Target::Node { id: n.id.clone() }, start_posture: None, kind: Some(k) })
            .collect()
    };
    (holds, by_kind(NodeKind::Action), by_kind(NodeKind::Reaction))
}

/// A pair diagnoser: called with the pair and, when the pair resolved to a bridge, the
/// resolution with its synthesised bridge; returns findings.
pub type Diagnoser<'a> = dyn FnMut(&PairCoverage, &thrum_gen_relate::Resolved) -> Vec<PairFinding> + 'a;

/// The coverage of a graph on a body.
pub fn coverage(ctx: &RelateContext, cache: &mut ResolveCache, opts: &CoverageOptions, mut diagnoser: Option<&mut Diagnoser<'_>>) -> CoverageReport {
    let graph = ctx.graph;
    let (holds, actions, reactions) = items_of(graph);
    let mut report =
        CoverageReport { holds: holds.len() as u32, actions: actions.len() as u32, reactions: reactions.len() as u32, ..CoverageReport::default() };
    report.rows = holds.iter().map(|h| h.id.clone()).collect();
    report.cols = holds.iter().chain(&actions).chain(&reactions).map(|h| h.id.clone()).collect();
    for r in &graph.relationships {
        if graph.defaults.recovery.as_deref() == Some(r.id.as_str()) {
            continue;
        }
        if matches!(r.mechanism, Mechanism::Authored { .. }) {
            report.authored_relationships += 1;
        } else if thrum_gen_graph::is_explicit(graph, r) {
            report.explicit_relationships += 1;
        } else {
            report.rule_relationships += 1;
        }
    }
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut starts: BTreeMap<String, Option<thrum_gen_relate::PhysicalState>> = BTreeMap::new();
    let mut diagnosed = 0u32;
    let limit = if opts.limit == 0 { usize::MAX } else { opts.limit };
    let targets: Vec<(&Item, PairKind)> = holds
        .iter()
        .map(|h| (h, PairKind::HoldHold))
        .chain(actions.iter().map(|a| (a, PairKind::HoldAction)))
        .chain(reactions.iter().map(|a| (a, PairKind::HoldReaction)))
        .collect();
    for from in &holds {
        let Some(sp) = from.start_posture.as_ref().and_then(|id| graph.posture(id)) else { continue };
        let state = starts.entry(from.id.clone()).or_insert_with(|| canonical_posture_state(ctx, cache, sp)).clone();
        for (to, kind) in &targets {
            if to.id == from.id {
                continue;
            }
            report.pairs += 1;
            let selected = opts.filter.as_deref().is_none_or(|f| glob(f, &from.id) || glob(f, &to.id));
            let Some(state) = &state else {
                let reasons = vec![Reason::new(
                    from.id.clone(),
                    thrum_gen_relate::ReasonKind::Unsupported,
                    0.0,
                    format!("posture `{}` cannot be realised on this body", sp.id),
                )];
                *report.counts.entry("unsupported".into()).or_default() += 1;
                report.unsupported.push((from.id.clone(), to.id.clone()));
                report.pairs_detail.push(PairCoverage {
                    from: from.id.clone(),
                    to: to.id.clone(),
                    pair: *kind,
                    class: ResolutionClass::Unsupported { reasons },
                    depends_on_generic: false,
                    candidates_passed_over: 0,
                    units: 0,
                    findings: Vec::new(),
                });
                continue;
            };
            let do_diagnose = opts.diagnose && selected && diagnosed < limit as u32 && diagnoser.is_some();
            let ropts = ResolveOptions { origin: Default::default(), analytic_only: !do_diagnose, ..Default::default() };
            let req = RequestInfo { id: format!("{}>{}", from.id, to.id), kind: "posture".into(), ..RequestInfo::default() };
            let res = resolve(ctx, cache, state, &to.target, &req, &ropts);
            let class = class_of(&res.resolution);
            let passed = res
                .considered
                .iter()
                .filter(|c| matches!(c.outcome, thrum_gen_relate::Outcome::Passed { .. } | thrum_gen_relate::Outcome::CachedNegative { .. }))
                .count() as u32;
            let generic = match &class {
                ResolutionClass::Generic {} => true,
                ResolutionClass::Via { classes, .. } => classes.iter().any(|c| c == "generic"),
                _ => false,
            };
            if let Some(r) = class.relationship() {
                used.insert(r.to_string());
            }
            if let ResolutionClass::Via { .. } = &class {
                if let Resolution::Path { steps, .. } = &res.resolution {
                    used.extend(steps.iter().filter_map(|s| s.relationship.clone()));
                }
            }
            *report.counts.entry(class.name().to_string()).or_default() += 1;
            if generic {
                report.generic_pairs.push((from.id.clone(), to.id.clone()));
            }
            if matches!(class, ResolutionClass::Unsupported { .. }) {
                report.unsupported.push((from.id.clone(), to.id.clone()));
            } else {
                report.covered_pairs += 1;
            }
            let mut pc = PairCoverage {
                from: from.id.clone(),
                to: to.id.clone(),
                pair: *kind,
                class,
                depends_on_generic: generic,
                candidates_passed_over: passed,
                units: res.work.units,
                findings: Vec::new(),
            };
            report.units += res.work.units;
            if do_diagnose {
                diagnosed += 1;
                if let Some(d) = diagnoser.as_mut() {
                    pc.findings = d(&pc, &res);
                }
            }
            report.pairs_detail.push(pc);
        }
    }
    report.diagnosed = diagnosed;
    report.relationships_used = used.len() as u32;
    report.relationships_per_pair = if report.pairs > 0 {
        (report.explicit_relationships + report.rule_relationships + report.authored_relationships) as f32 / report.pairs as f32
    } else {
        0.0
    };
    report.unused_relationships = graph
        .relationships
        .iter()
        .filter(|r| graph.defaults.recovery.as_deref() != Some(r.id.as_str()) && !used.contains(&r.id))
        .map(|r| r.id.clone())
        .collect();
    report
}

/// The compact letter matrix of a coverage report: rows are starts, columns targets; `.` is the
/// diagonal. A legend line follows.
pub fn matrix_text(report: &CoverageReport) -> String {
    let w = report.rows.iter().map(String::len).max().unwrap_or(4).max(4);
    let mut cell: BTreeMap<(&str, &str), char> = BTreeMap::new();
    for p in &report.pairs_detail {
        cell.insert((p.from.as_str(), p.to.as_str()), p.class.letter());
    }
    let mut out = String::new();
    // Column headers: the index of the column, then the legend of indices.
    out.push_str(&format!("{:w$}  ", "from \\ to", w = w));
    for i in 0..report.cols.len() {
        out.push_str(&format!("{:>2}", i + 1));
    }
    out.push('\n');
    for r in &report.rows {
        out.push_str(&format!("{r:w$}  "));
        for c in &report.cols {
            let ch = if r == c { '.' } else { cell.get(&(r.as_str(), c.as_str())).copied().unwrap_or(' ') };
            out.push_str(&format!(" {ch}"));
        }
        out.push('\n');
    }
    out.push_str("columns: ");
    out.push_str(&report.cols.iter().enumerate().map(|(i, c)| format!("{}={c}", i + 1)).collect::<Vec<_>>().join(" "));
    out.push_str("\nE explicit  A authored  R rule  G generic  C continuous  V via  O compose  = already there  U unsupported  . self");
    out
}

// ------------------------------------------------------------------ reachability

/// One target a request could reach from a state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reach {
    pub target: String,
    pub class: ResolutionClass,
    pub units: u64,
}

/// Every hold, action and reaction a request could reach from `from_posture`, with the class.
pub fn reachability(ctx: &RelateContext, cache: &mut ResolveCache, from_posture: &str, analytic_only: bool) -> Option<Vec<Reach>> {
    let graph = ctx.graph;
    let sp = graph.posture(from_posture)?;
    let state = canonical_posture_state(ctx, cache, sp)?;
    let (holds, actions, reactions) = items_of(graph);
    let mut out = Vec::new();
    for t in holds.iter().chain(&actions).chain(&reactions) {
        if t.id == from_posture {
            continue;
        }
        let req = RequestInfo { id: t.id.clone(), kind: "posture".into(), ..RequestInfo::default() };
        let res = resolve(ctx, cache, &state, &t.target, &req, &ResolveOptions { origin: Default::default(), analytic_only, ..Default::default() });
        out.push(Reach { target: t.id.clone(), class: class_of(&res.resolution), units: res.work.units });
    }
    Some(out)
}

// ------------------------------------------------------------------ compatibility and ownership

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompatCell {
    pub verdict: String,
    /// What decided it: the conflicts, needs or suspended spans, one line each.
    pub deciding: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompatMatrix {
    pub nodes: Vec<String>,
    /// Row: the active node; column: the candidate.
    pub cells: Vec<Vec<CompatCell>>,
    pub asymmetric: Vec<(String, String)>,
    pub counts: BTreeMap<String, u32>,
}

/// Beat spans of a node from its template (fixed beat durations), or one beat of a second.
pub fn beats_of(node: &Node, templates: Option<&thrum_gen_motion::TemplateStore>) -> ResolvedBeats {
    let template: Option<thrum_gen_motion::MotionTemplate> = match &node.performance {
        thrum_gen_motion::PerformanceRef::Inline { template } => Some((**template).clone()),
        thrum_gen_motion::PerformanceRef::File { path, .. } => templates.and_then(|t| t.get(path).cloned()),
    };
    let mut spans: Vec<BeatSpan> = Vec::new();
    if let Some(t) = &template {
        if let Some(beats) = t.performance.pointer("/timing/beats").and_then(|b| b.as_array()) {
            let mut at = 0.0f32;
            for b in beats {
                let d = b.pointer("/duration/seconds").and_then(|d| d.as_f64()).unwrap_or(1.0) as f32;
                spans.push(BeatSpan { id: b.get("id").and_then(|i| i.as_str()).unwrap_or("beat").to_string(), start_s: at, end_s: at + d });
                at += d;
            }
        }
    }
    if spans.is_empty() {
        spans.push(BeatSpan { id: "main".into(), start_s: 0.0, end_s: 1.0 });
    }
    ResolvedBeats { beats: spans }
}

/// The claim timeline of one instance of a node started at 0: its declared claims, plus for a
/// hold the claims its posture derives.
pub fn node_timeline(graph: &PerformanceGraph, node: &Node, templates: Option<&thrum_gen_motion::TemplateStore>, order: u64) -> ClaimTimeline {
    let derived: Vec<thrum_gen_graph::Claim> = match (&node.contract.holds, node.kind.governs_body()) {
        (Some(h), true) => graph.postures.iter().find(|p: &&Posture| h.matches_named(&p.id, Some(&p.family))).map(posture_claims).unwrap_or_default(),
        _ => Vec::new(),
    };
    let effective = merge_claims(&node.contract.claims, &derived);
    timeline_of(node, &effective, &beats_of(node, templates), 0.0, order)
}

fn describe(c: &Compatibility) -> (String, Vec<String>) {
    match c {
        Compatibility::Compatible {} => ("compatible".into(), Vec::new()),
        Compatibility::Yielding { suspended } => {
            ("yielding".into(), suspended.iter().map(|s| format!("`{}` yields {} from {:.2} s", s.node, s.resource, s.from_s)).collect())
        }
        Compatibility::Accommodation { need } => {
            ("accommodation".into(), need.iter().map(|n| format!("hold `{}` must set {} {:?} from {:.2} s", n.hold, n.support, n.mode, n.from_s)).collect())
        }
        Compatibility::Exclusive { conflicts } => {
            ("exclusive".into(), conflicts.iter().map(|c| format!("with `{}` on {}: {}", c.with, c.resource, c.why)).collect())
        }
    }
}

/// The verdict of every ordered pair of the given nodes (all nodes when empty).
pub fn compat_matrix(graph: &PerformanceGraph, art: &Articulation, ids: &[String], templates: Option<&thrum_gen_motion::TemplateStore>) -> CompatMatrix {
    let nodes: Vec<&Node> =
        if ids.is_empty() { graph.performances.iter().collect() } else { graph.performances.iter().filter(|n| ids.contains(&n.id)).collect() };
    let tl: Vec<ClaimTimeline> = nodes.iter().enumerate().map(|(i, n)| node_timeline(graph, n, templates, i as u64)).collect();
    let mut cells = Vec::new();
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    let mut classes: BTreeMap<(usize, usize), CompatClass> = BTreeMap::new();
    for (i, a) in tl.iter().enumerate() {
        let mut row = Vec::new();
        for (j, b) in tl.iter().enumerate() {
            if i == j {
                row.push(CompatCell { verdict: "self".into(), deciding: Vec::new() });
                continue;
            }
            let v = compatibility(graph, art, a, b);
            classes.insert((i, j), v.class());
            let (verdict, deciding) = describe(&v);
            *counts.entry(verdict.clone()).or_default() += 1;
            row.push(CompatCell { verdict, deciding });
        }
        cells.push(row);
    }
    let mut asymmetric = Vec::new();
    for i in 0..nodes.len() {
        for j in (i + 1)..nodes.len() {
            if classes.get(&(i, j)) != classes.get(&(j, i)) {
                asymmetric.push((nodes[i].id.clone(), nodes[j].id.clone()));
            }
        }
    }
    CompatMatrix { nodes: nodes.iter().map(|n| n.id.clone()).collect(), cells, asymmetric, counts }
}

/// The compact text of a compatibility matrix: `+` compatible, `y` yielding, `a` accommodation,
/// `X` exclusive, `.` self.
pub fn compat_text(m: &CompatMatrix) -> String {
    let w = m.nodes.iter().map(String::len).max().unwrap_or(4).max(6);
    let mut out = format!("{:w$}  ", "active \\ new");
    for i in 0..m.nodes.len() {
        out.push_str(&format!("{:>2}", i + 1));
    }
    out.push('\n');
    for (i, r) in m.nodes.iter().enumerate() {
        out.push_str(&format!("{r:w$}  "));
        for c in &m.cells[i] {
            let ch = match c.verdict.as_str() {
                "compatible" => '+',
                "yielding" => 'y',
                "accommodation" => 'a',
                "exclusive" => 'X',
                _ => '.',
            };
            out.push_str(&format!(" {ch}"));
        }
        out.push('\n');
    }
    out.push_str("columns: ");
    out.push_str(&m.nodes.iter().enumerate().map(|(i, c)| format!("{}={c}", i + 1)).collect::<Vec<_>>().join(" "));
    out.push_str("\n+ compatible  y yielding  a accommodation  X exclusive  . self");
    out
}

/// Which resource each node of a set owns, and the verdict of the set.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnershipRow {
    pub node: String,
    pub resource: String,
    pub mode: String,
    pub from_s: f32,
    pub to_s: Option<f32>,
    pub beat: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ownership {
    pub rows: Vec<OwnershipRow>,
    pub conflicts: Vec<String>,
    pub verdict: String,
}

/// Ownership of a set of nodes started together at 0 in the given order (lowest layer first).
pub fn concurrency(
    graph: &PerformanceGraph,
    art: &Articulation,
    ids: &[String],
    templates: Option<&thrum_gen_motion::TemplateStore>,
) -> Result<Ownership, String> {
    let mut nodes: Vec<&Node> = Vec::new();
    for id in ids {
        nodes.push(
            graph
                .node(id)
                .ok_or_else(|| format!("no node `{id}`; nodes: {}", graph.performances.iter().map(|n| n.id.clone()).collect::<Vec<_>>().join(", ")))?,
        );
    }
    let tls: Vec<ClaimTimeline> = nodes.iter().enumerate().map(|(i, n)| node_timeline(graph, n, templates, i as u64)).collect();
    let mut rows = Vec::new();
    for t in &tls {
        for c in &t.claims {
            rows.push(OwnershipRow {
                node: c.node.clone(),
                resource: c.resource.to_string(),
                mode: format!("{:?}", c.mode).to_lowercase(),
                from_s: c.from_s,
                to_s: c.to_s.is_finite().then_some(c.to_s),
                beat: c.beat.clone(),
            });
        }
    }
    let mut conflicts = Vec::new();
    let mut verdict = CompatClass::Compatible;
    for i in 0..tls.len() {
        for j in (i + 1)..tls.len() {
            let v = compatibility(graph, art, &tls[i], &tls[j]);
            if v.class() > verdict {
                verdict = v.class();
            }
            let (name, lines) = describe(&v);
            if name != "compatible" {
                conflicts.push(format!("`{}` then `{}`: {name}{}", nodes[i].id, nodes[j].id, lines.first().map_or(String::new(), |l| format!(" ({l})"))));
            }
        }
    }
    Ok(Ownership { rows, conflicts, verdict: format!("{verdict:?}").to_lowercase() })
}

// MechanismKind is part of the plan the report reads; keep the import used.
#[allow(dead_code)]
fn _kinds(_: MechanismKind) {}
