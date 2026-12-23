//! Compatibility derived from ownership (docs/performance-graph.md section 5).
//!
//! Two performances can run together when their claims can be satisfied together at every
//! instant they overlap. [`timeline_of`] turns a performance and its effective claims into
//! timed claims; [`compatibility`] gives the verdict of a candidate against the timeline of
//! every active performance. The verdict is a deterministic function of the ordered pair
//! (active, candidate) and does not depend on the order of the active claims. It reads the
//! graph for its explicit [`CompatRule`]s and node families only: relationships do not enter.

use crate::model::{CompatRule, CompatVerdict, PerformanceGraph};
use crate::node::{Claim, ClaimMode, GoalPart, Node};
use crate::posture::{Posture, SupportState};
use crate::selector::{ResolveEnv, Selector, Want};
use crate::util::{glob, inf_f32};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use thrum_gen_rig::Articulation;

/// The total layer-order key, lowest first: `(rank, priority, start_order, id)`. Two distinct
/// performances never tie.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerKey {
    /// Hold and travel 0, activity 1, action 2, reaction 3.
    pub rank: u8,
    pub priority: i32,
    /// The Stage count of performances started; the candidate takes the next.
    pub start_order: u64,
    pub id: String,
}

impl LayerKey {
    /// The key of `node` started as the `start_order`-th performance.
    pub fn of(node: &Node, start_order: u64) -> LayerKey {
        LayerKey { rank: node.kind.rank(), priority: node.priority, start_order, id: node.id.clone() }
    }
}

/// A claim over an interval of stage seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimedClaim {
    pub node: String,
    pub key: LayerKey,
    pub resource: Selector,
    pub mode: ClaimMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<GoalPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u32>,
    pub from_s: f32,
    /// Positive infinity (written `null`) for an open-ended hold or activity.
    #[serde(with = "inf_f32")]
    pub to_s: f32,
    /// The first beat of the interval, when the claim is limited to beats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat: Option<String>,
}

/// The claims of a set of performances over time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimTimeline {
    pub claims: Vec<TimedClaim>,
}

impl ClaimTimeline {
    /// The union of two timelines (every active performance and the hold).
    pub fn merged(mut self, other: ClaimTimeline) -> ClaimTimeline {
        self.claims.extend(other.claims);
        self
    }
}

/// One beat of an instance, in seconds from the start of the instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeatSpan {
    pub id: String,
    pub start_s: f32,
    pub end_s: f32,
}

/// Each beat start and end in seconds for one instance: fixed durations divided by the
/// instance style tempo, derived durations from the compile (docs/motion-ir.md section 4).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedBeats {
    pub beats: Vec<BeatSpan>,
}

impl ResolvedBeats {
    /// Consecutive beats of the given durations, from 0.
    pub fn from_durations<'a, I: IntoIterator<Item = (&'a str, f32)>>(beats: I) -> ResolvedBeats {
        let mut t = 0.0f32;
        let mut out = Vec::new();
        for (id, d) in beats {
            out.push(BeatSpan { id: id.to_string(), start_s: t, end_s: t + d });
            t += d;
        }
        ResolvedBeats { beats: out }
    }

    /// The end of the last beat.
    pub fn length_s(&self) -> f32 {
        self.beats.iter().map(|b| b.end_s).fold(0.0, f32::max)
    }

    /// The beats of an instance that begins mid-template at `start_beat`: times shifted so that
    /// beat starts at 0 and earlier beats are dropped. `None` when the beat does not exist.
    pub fn starting_at(&self, start_beat: &str) -> Option<ResolvedBeats> {
        let i = self.beats.iter().position(|b| b.id == start_beat)?;
        let t0 = self.beats[i].start_s;
        Some(ResolvedBeats { beats: self.beats[i..].iter().map(|b| BeatSpan { id: b.id.clone(), start_s: b.start_s - t0, end_s: b.end_s - t0 }).collect() })
    }
}

/// The timeline of one instance of `node`.
///
/// A claim with `beats` becomes the union of those beats intervals shifted by `start_s`
/// (adjacent beats merge); a claim without `beats` spans the whole instance, or is open-ended
/// (`to_s = +inf`) for a hold, activity or travel. `beats` is the instance beats; for an entry
/// that begins mid-template pass [`ResolvedBeats::starting_at`].
pub fn timeline_of(node: &Node, effective: &[Claim], beats: &ResolvedBeats, start_s: f32, start_order: u64) -> ClaimTimeline {
    let key = LayerKey::of(node, start_order);
    let mut claims = Vec::new();
    for c in effective {
        let mut spans: Vec<(f32, f32, Option<String>)> = Vec::new();
        if c.beats.is_empty() {
            let to = if node.kind.open_ended() { f32::INFINITY } else { start_s + beats.length_s() };
            spans.push((start_s, to, None));
        } else {
            let mut named: Vec<&BeatSpan> = beats.beats.iter().filter(|b| c.beats.contains(&b.id)).collect();
            named.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
            for b in named {
                let (from, to) = (start_s + b.start_s, start_s + b.end_s);
                match spans.last_mut() {
                    Some(last) if from <= last.1 => last.1 = last.1.max(to),
                    _ => spans.push((from, to, Some(b.id.clone()))),
                }
            }
        }
        for (from_s, to_s, beat) in spans {
            claims.push(TimedClaim {
                node: node.id.clone(),
                key: key.clone(),
                resource: c.resource.clone(),
                mode: c.mode,
                parts: c.parts.clone(),
                min: c.min,
                from_s,
                to_s,
                beat,
            });
        }
    }
    ClaimTimeline { claims }
}

fn mode_strength(m: ClaimMode) -> (u8, u8) {
    match m {
        ClaimMode::Shared => (0, 0),
        ClaimMode::Additive => (0, 1),
        ClaimMode::Exclusive => (0, 2),
        ClaimMode::SupportResting => (1, 0),
        ClaimMode::SupportPlanted => (1, 1),
        ClaimMode::SupportFree => (1, 2),
    }
}

/// The claims a posture gives the hold governing the body in it (section 4.2): `posture`
/// exclusive, and for each support band a support claim on its selection with `min = count[0]`
/// (a `free` band claims `support_free` on the selection).
pub fn posture_claims(posture: &Posture) -> Vec<Claim> {
    let mut out = vec![Claim { resource: Selector::Id("posture".into()), mode: ClaimMode::Exclusive, beats: Vec::new(), parts: Vec::new(), min: None }];
    for band in &posture.supports {
        let mode = match band.state {
            SupportState::Planted => ClaimMode::SupportPlanted,
            SupportState::Resting => ClaimMode::SupportResting,
            SupportState::Free => ClaimMode::SupportFree,
        };
        out.push(Claim {
            resource: band.select.clone(),
            mode,
            beats: Vec::new(),
            parts: Vec::new(),
            min: (band.state != SupportState::Free && band.count[0] > 0).then_some(band.count[0]),
        });
    }
    out
}

/// Declared claims plus derived ones. Where both cover the same resource, beats and parts the
/// stronger mode wins (`shared < additive < exclusive`; support modes are a separate chain,
/// `support_resting < support_planted < support_free`). Order: declared claims first.
pub fn merge_claims(declared: &[Claim], derived: &[Claim]) -> Vec<Claim> {
    let mut out: Vec<Claim> = declared.to_vec();
    for d in derived {
        let same = out.iter_mut().find(|c| c.resource == d.resource && c.beats == d.beats && c.parts == d.parts && c.mode.is_support() == d.mode.is_support());
        match same {
            Some(c) => {
                if mode_strength(d.mode) > mode_strength(c.mode) {
                    c.mode = d.mode;
                }
                if d.mode.is_support() {
                    c.min = match (c.min, d.min) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (None, _) | (_, None) => None,
                    };
                }
            }
            None => out.push(d.clone()),
        }
    }
    out
}

// ------------------------------------------------------------------ verdict

/// A span during which a lower performance claim is suspended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimSpan {
    pub node: String,
    pub resource: Selector,
    pub from_s: f32,
    #[serde(with = "inf_f32")]
    pub to_s: f32,
}

/// What a hold must do before the candidate can run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Need {
    pub hold: String,
    pub support: Selector,
    pub mode: ClaimMode,
    pub from_s: f32,
    #[serde(with = "inf_f32")]
    pub to_s: f32,
    pub beat: Option<String>,
}

/// Two performances that cannot coexist over an interval.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conflict {
    pub with: String,
    pub resource: Selector,
    pub from_s: f32,
    #[serde(with = "inf_f32")]
    pub to_s: f32,
    pub beat: Option<String>,
    pub why: String,
}

/// The verdict of a candidate against the active set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Compatibility {
    /// Run together as they are.
    Compatible {},
    /// The lower performance claims are suspended for the spans.
    Yielding { suspended: Vec<ClaimSpan> },
    /// The hold must reorganise first (free a support, change posture).
    Accommodation { need: Vec<Need> },
    /// Cannot coexist; one replaces the other.
    Exclusive { conflicts: Vec<Conflict> },
}

/// The class of a verdict, ordered `Compatible < Yielding < Accommodation < Exclusive`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatClass {
    Compatible,
    Yielding,
    Accommodation,
    Exclusive,
}

impl Compatibility {
    pub fn class(&self) -> CompatClass {
        match self {
            Compatibility::Compatible {} => CompatClass::Compatible,
            Compatibility::Yielding { .. } => CompatClass::Yielding,
            Compatibility::Accommodation { .. } => CompatClass::Accommodation,
            Compatibility::Exclusive { .. } => CompatClass::Exclusive,
        }
    }
}

/// True when the verdict class of (a, b) differs from that of (b, a) (coverage reports it as `asymmetric`).
pub fn is_asymmetric(graph: &PerformanceGraph, art: &Articulation, a: &ClaimTimeline, b: &ClaimTimeline) -> bool {
    compatibility(graph, art, a, b).class() != compatibility(graph, art, b, a).class()
}

struct Prep<'a> {
    claim: &'a TimedClaim,
    ids: BTreeSet<String>,
}

fn prepare<'a>(env: &ResolveEnv<'_>, t: &'a ClaimTimeline) -> Vec<Prep<'a>> {
    t.claims
        .iter()
        .map(|claim| {
            let mut ids: BTreeSet<String> = claim.resource.resolve(env, Want::Resources).ids.into_iter().collect();
            if ids.is_empty() {
                // An unbound selector overlaps only an identical one.
                ids.insert(format!("sel:{}", claim.resource));
            }
            Prep { claim, ids }
        })
        .collect()
}

fn interval(a: &TimedClaim, b: &TimedClaim) -> Option<(f32, f32)> {
    let from = a.from_s.max(b.from_s);
    let to = a.to_s.min(b.to_s);
    (from < to).then_some((from, to))
}

fn parts_meet(a: &[GoalPart], b: &[GoalPart]) -> bool {
    a.is_empty() || b.is_empty() || a.iter().any(|p| b.contains(p))
}

fn overlap_ids(a: &Prep<'_>, b: &Prep<'_>) -> BTreeSet<String> {
    a.ids.intersection(&b.ids).filter(|id| !id.starts_with("goal:") || parts_meet(&a.claim.parts, &b.claim.parts)).cloned().collect()
}

#[derive(Clone, Debug)]
enum Out {
    Span(ClaimSpan),
    Need(Need),
    Conflict(Conflict),
}

struct Item {
    /// The active performance the pair involves.
    active: String,
    out: Out,
}

fn is_exclusive_class(m: ClaimMode) -> bool {
    matches!(m, ClaimMode::Exclusive | ClaimMode::SupportFree | ClaimMode::SupportPlanted | ClaimMode::SupportResting)
}

fn judge(a: &Prep<'_>, c: &Prep<'_>, all: &[&Prep<'_>], env: &ResolveEnv<'_>) -> Option<Item> {
    let (ac, cc) = (a.claim, c.claim);
    if ac.key == cc.key {
        return None;
    }
    let (from, to) = interval(ac, cc)?;
    let shared = overlap_ids(a, c);
    if shared.is_empty() {
        return None;
    }
    let (ma, mc) = (ac.mode, cc.mode);
    if ma == ClaimMode::Shared || mc == ClaimMode::Shared || (ma == ClaimMode::Additive && mc == ClaimMode::Additive) {
        return None;
    }
    let item = |out: Out| Some(Item { active: ac.node.clone(), out });
    let conflict = |why: String| {
        item(Out::Conflict(Conflict { with: ac.node.clone(), resource: cc.resource.clone(), from_s: from, to_s: to, beat: cc.beat.clone(), why }))
    };

    // Support against support: only free against planted or resting can conflict.
    if ma.is_support() && mc.is_support() {
        let (free, held) = match (ma, mc) {
            (ClaimMode::SupportFree, ClaimMode::SupportPlanted | ClaimMode::SupportResting) => (a, c),
            (ClaimMode::SupportPlanted | ClaimMode::SupportResting, ClaimMode::SupportFree) => (c, a),
            _ => return None,
        };
        let supports: BTreeSet<String> = held.claim.resource.resolve(env, Want::Supports).ids.into_iter().collect();
        let selected = if supports.is_empty() { held.ids.clone() } else { supports };
        let mut freed: BTreeSet<&String> = BTreeSet::new();
        for p in all {
            if p.claim.mode == ClaimMode::SupportFree && interval(p.claim, held.claim).is_some_and(|(f, t)| f < to && t > from) {
                freed.extend(p.ids.iter());
            }
        }
        let remaining = selected.iter().filter(|id| !freed.contains(id)).count() as u32;
        let required = held.claim.min.unwrap_or(selected.len() as u32);
        if remaining >= required {
            return None;
        }
        if held.claim.key.rank == 0 {
            return item(Out::Need(Need {
                hold: held.claim.node.clone(),
                support: free.claim.resource.clone(),
                mode: ClaimMode::SupportFree,
                from_s: from,
                to_s: to,
                beat: free.claim.beat.clone(),
            }));
        }
        return conflict(format!(
            "`{}` needs {} of `{}` {}, and `{}` frees them: {} would remain",
            held.claim.node,
            required,
            held.claim.resource,
            if held.claim.mode == ClaimMode::SupportPlanted { "planted" } else { "resting" },
            free.claim.node,
            remaining
        ));
    }

    let (ea, ec) = (is_exclusive_class(ma), is_exclusive_class(mc));
    if ea && ec {
        if shared.contains("posture") || shared.contains("root") {
            let what = if shared.contains("posture") { "posture" } else { "root" };
            return conflict(format!("`{}` and `{}` both claim the {what}", ac.node, cc.node));
        }
        return lower_yields(a, c, from, to, "both claim the resource exclusively");
    }
    // One exclusive claim against one additive claim: the additive side yields only when the
    // exclusive claimant is higher in layer order.
    let (ex, ad) = if ea { (a, c) } else { (c, a) };
    if ex.claim.key > ad.claim.key {
        return yield_or_conflict(ad, ac, from, to, "an exclusive claim above it drives the resource");
    }
    None
}

fn lower_yields(a: &Prep<'_>, c: &Prep<'_>, from: f32, to: f32, why: &str) -> Option<Item> {
    let lower = if a.claim.key < c.claim.key { a } else { c };
    yield_or_conflict(lower, a.claim, from, to, why)
}

fn yield_or_conflict(lower: &Prep<'_>, active_side: &TimedClaim, from: f32, to: f32, why: &str) -> Option<Item> {
    let active = active_side.node.clone();
    if lower.claim.key.rank == 1 {
        Some(Item { active, out: Out::Span(ClaimSpan { node: lower.claim.node.clone(), resource: lower.claim.resource.clone(), from_s: from, to_s: to }) })
    } else {
        Some(Item {
            active: active.clone(),
            out: Out::Conflict(Conflict {
                with: active,
                resource: lower.claim.resource.clone(),
                from_s: from,
                to_s: to,
                beat: lower.claim.beat.clone(),
                why: format!("`{}` cannot yield: {why}", lower.claim.node),
            }),
        })
    }
}

fn node_matches(rule_sel: &Selector, graph: &PerformanceGraph, node: &str) -> bool {
    fn atom(s: &Selector, graph: &PerformanceGraph, node: &str) -> bool {
        match s {
            Selector::Any => true,
            Selector::Id(p) => glob(p, node),
            Selector::Family(f) => graph.node(node).is_some_and(|n| n.family == *f),
            Selector::Not(i) => !atom(i, graph, node),
            Selector::All(v) => v.iter().all(|x| atom(x, graph, node)),
            Selector::Union(v) => v.iter().any(|x| atom(x, graph, node)),
            _ => false,
        }
    }
    atom(rule_sel, graph, node)
}

fn rule_for<'a>(graph: &'a PerformanceGraph, x: &str, y: &str) -> Option<&'a CompatRule> {
    let rank = |v: CompatVerdict| match v {
        CompatVerdict::Forbid => 0,
        CompatVerdict::Suspend => 1,
        CompatVerdict::Allow => 2,
    };
    graph
        .compatibility
        .iter()
        .filter(|r| (node_matches(&r.a, graph, x) && node_matches(&r.b, graph, y)) || (node_matches(&r.a, graph, y) && node_matches(&r.b, graph, x)))
        .min_by_key(|r| rank(r.verdict))
}

fn span_cmp(a: (&str, f32, &str), b: (&str, f32, &str)) -> Ordering {
    a.0.cmp(b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(b.2))
}

/// The verdict of `candidate` against `active`.
///
/// For every pair of an active claim and a candidate claim that name overlapping resources over
/// an overlapping interval the result is given by the table of section 5.1; the verdict is the
/// worst result over all pairs, and lists every span, need or conflict sorted by
/// `(resource, from_s, node)`. Explicit [`CompatRule`]s adjust the derived result of a pair of
/// performances in both orders; where several rules match one pair, `forbid` outranks `suspend`
/// and `suspend` outranks `allow`.
///
/// Choices the specification leaves open: a support claim against an `exclusive` or `additive`
/// claim on the same resource is treated as an `exclusive` claim; two `exclusive` claims on
/// `posture` or on `root` always conflict; a conflict names the active performance in `with`
/// and the candidate resource in `resource`.
pub fn compatibility(graph: &PerformanceGraph, art: &Articulation, active: &ClaimTimeline, candidate: &ClaimTimeline) -> Compatibility {
    let env = ResolveEnv::new(art).with_rests(graph.rest_ids());
    let act = prepare(&env, active);
    let cand = prepare(&env, candidate);
    let all: Vec<&Prep<'_>> = act.iter().chain(cand.iter()).collect();
    let mut items: Vec<Item> = Vec::new();
    for a in &act {
        for c in &cand {
            if let Some(i) = judge(a, c, &all, &env) {
                items.push(i);
            }
        }
    }

    // Explicit rules, per pair of performances.
    let candidates: BTreeSet<&str> = candidate.claims.iter().map(|c| c.node.as_str()).collect();
    let actives: BTreeSet<&str> = active.claims.iter().map(|c| c.node.as_str()).collect();
    for x in &actives {
        for y in &candidates {
            if x == y {
                continue;
            }
            let Some(rule) = rule_for(graph, x, y) else { continue };
            let xc: Vec<&TimedClaim> = active.claims.iter().filter(|c| c.node == *x).collect();
            let yc: Vec<&TimedClaim> = candidate.claims.iter().filter(|c| c.node == *y).collect();
            items.retain(|i| i.active != *x);
            match rule.verdict {
                CompatVerdict::Allow => {}
                CompatVerdict::Forbid => {
                    let mut windows: Vec<(f32, f32, Option<String>)> = Vec::new();
                    for a in &xc {
                        for c in &yc {
                            if let Some((f, t)) = interval(a, c) {
                                windows.push((f, t, c.beat.clone()));
                            }
                        }
                    }
                    if let Some(w) = windows.iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
                        items.push(Item {
                            active: (*x).to_string(),
                            out: Out::Conflict(Conflict {
                                with: (*x).to_string(),
                                resource: Selector::Any,
                                from_s: w.0,
                                to_s: windows.iter().map(|w| w.1).fold(w.1, f32::max),
                                beat: w.2.clone(),
                                why: if rule.reason.is_empty() { format!("a compatibility rule forbids `{x}` with `{y}`") } else { rule.reason.clone() },
                            }),
                        });
                    }
                }
                CompatVerdict::Suspend => {
                    let (Some(xk), Some(yk)) = (xc.first().map(|c| &c.key), yc.first().map(|c| &c.key)) else { continue };
                    let lower_is_x = xk < yk;
                    let (lo, hi) = if lower_is_x { (&xc, &yc) } else { (&yc, &xc) };
                    for l in lo {
                        for h in hi {
                            if let Some((f, t)) = interval(l, h) {
                                items.push(Item {
                                    active: (*x).to_string(),
                                    out: Out::Span(ClaimSpan { node: l.node.clone(), resource: l.resource.clone(), from_s: f, to_s: t }),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let mut spans = Vec::new();
    let mut needs = Vec::new();
    let mut conflicts = Vec::new();
    for i in items {
        match i.out {
            Out::Span(s) => spans.push(s),
            Out::Need(n) => needs.push(n),
            Out::Conflict(c) => conflicts.push(c),
        }
    }
    if !conflicts.is_empty() {
        conflicts.sort_by(|a, b| {
            span_cmp((&a.resource.to_string(), a.from_s, &a.with), (&b.resource.to_string(), b.from_s, &b.with)).then_with(|| a.why.cmp(&b.why))
        });
        conflicts.dedup();
        return Compatibility::Exclusive { conflicts };
    }
    if !needs.is_empty() {
        needs.sort_by(|a, b| span_cmp((&a.support.to_string(), a.from_s, &a.hold), (&b.support.to_string(), b.from_s, &b.hold)));
        needs.dedup();
        return Compatibility::Accommodation { need: needs };
    }
    if !spans.is_empty() {
        spans.sort_by(|a, b| span_cmp((&a.resource.to_string(), a.from_s, &a.node), (&b.resource.to_string(), b.from_s, &b.node)));
        spans.dedup();
        return Compatibility::Yielding { suspended: spans };
    }
    Compatibility::Compatible {}
}
