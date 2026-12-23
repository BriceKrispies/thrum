//! Relationship lookup (docs/motion-relationships.md section 4.1): the candidates for a
//! transition from a state to a target, by specificity. Pure queries over the graph data:
//! nothing here synthesises, measures or realises.

use crate::model::PerformanceGraph;
use crate::relationship::{Mechanism, Relationship};
use crate::selector::Selector;
use serde::{Deserialize, Serialize};

/// Where the state came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StateOrigin {
    /// Not part of a bridge.
    #[default]
    Free,
    /// Part-way through a bridge of that relationship.
    Bridge { relationship: String },
    /// In that phase of that relationship.
    Phase { relationship: String, phase: String },
}

/// The start of a transition: the postures the state is in (the best `inside` matches), the
/// node governing the body, and where the state came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FromState {
    pub postures: Vec<String>,
    pub node: Option<String>,
    pub origin: StateOrigin,
}

/// The end of a transition: the entry postures of the target, and the target node.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToTarget {
    pub postures: Vec<String>,
    pub node: Option<String>,
}

/// Whether a relationship is an explicit connection or a rule over many pairs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateClass {
    /// `from` and `to` name two nodes, or a node and a posture of its own hold.
    Explicit,
    /// A rule: selectors over postures and families.
    Rule,
}

/// A relationship that applies to a (from, to) pair, with what orders it.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate<'a> {
    pub relationship: &'a Relationship,
    pub class: CandidateClass,
    /// The sum of the two selector scores plus the `when` predicates (at most 3).
    pub specificity: u32,
    /// An `Authored` mechanism (tried before synthesised ones among explicit relationships).
    pub authored: bool,
    /// Candidates with equal order keys share a group; resolution breaks the tie by pose distance.
    pub tie_group: u32,
}

/// The score of a selector as one side of a relationship: an origin `phase:` 6, `bridge:` 5, a
/// node or posture id 4, a `family:` 3, a union, group or wildcard id 2, `*` 0. An intersection
/// scores as its most specific operand; a negation scores 0.
pub fn selector_score(s: &Selector) -> u32 {
    match s {
        Selector::Phase { .. } => 6,
        Selector::Bridge(_) => 5,
        Selector::Id(p) if !p.contains('*') => 4,
        Selector::Id(_) => 2,
        Selector::Family(_) => 3,
        Selector::Any => 0,
        Selector::Not(_) => 0,
        Selector::All(v) => v.iter().map(selector_score).max().unwrap_or(0),
        Selector::Union(_) => 2,
        _ => 2,
    }
}

/// The specificity of a relationship: both selector scores plus one per `when` predicate (at most 3).
pub fn specificity(r: &Relationship) -> u32 {
    selector_score(&r.from) + selector_score(&r.to) + (r.when.len() as u32).min(3)
}

fn origin_match(s: &Selector, origin: &StateOrigin) -> bool {
    match s {
        Selector::Bridge(r) => {
            matches!(origin, StateOrigin::Bridge { relationship } | StateOrigin::Phase { relationship, .. } if relationship == r)
        }
        Selector::Phase { relationship, phase } => {
            matches!(origin, StateOrigin::Phase { relationship: r, phase: p } if r == relationship && p == phase)
        }
        _ => false,
    }
}

/// Evaluate `s` for one subject (an id and family) in a state of the given origin.
fn eval(s: &Selector, id: &str, family: Option<&str>, origin: &StateOrigin) -> bool {
    match s {
        Selector::Bridge(_) | Selector::Phase { .. } => origin_match(s, origin),
        Selector::Not(i) => !eval(i, id, family, origin),
        Selector::All(v) => v.iter().all(|x| eval(x, id, family, origin)),
        Selector::Union(v) => v.iter().any(|x| eval(x, id, family, origin)),
        other => other.matches_named(id, family),
    }
}

fn subjects<'a>(graph: &'a PerformanceGraph, postures: &'a [String], node: &'a Option<String>) -> Vec<(&'a str, Option<&'a str>)> {
    let mut out: Vec<(&str, Option<&str>)> = vec![("", None)];
    for p in postures {
        out.push((p.as_str(), graph.posture(p).map(|x| x.family.as_str())));
    }
    if let Some(n) = node {
        out.push((n.as_str(), graph.node(n).map(|x| x.family.as_str())));
    }
    out
}

fn side_matches(graph: &PerformanceGraph, s: &Selector, postures: &[String], node: &Option<String>, origin: &StateOrigin) -> bool {
    // The empty subject lets an origin atom or `*` match a state that is in no posture; an id
    // never matches it.
    subjects(graph, postures, node).into_iter().any(|(id, fam)| {
        (!id.is_empty() || matches!(s, Selector::Any | Selector::Bridge(_) | Selector::Phase { .. } | Selector::Not(_) | Selector::All(_) | Selector::Union(_)))
            && eval(s, id, fam, origin)
    })
}

/// True when `r` is explicit: `from` and `to` each name one node, or one names a node and the
/// other a posture that node `holds`.
pub fn is_explicit(graph: &PerformanceGraph, r: &Relationship) -> bool {
    let (Some(f), Some(t)) = (r.from.is_plain_id(), r.to.is_plain_id()) else { return false };
    match (graph.node(f), graph.node(t)) {
        (Some(_), Some(_)) => true,
        (Some(n), None) => graph.posture(t).is_some_and(|p| holds(n, &p.id, &p.family)),
        (None, Some(n)) => graph.posture(f).is_some_and(|p| holds(n, &p.id, &p.family)),
        (None, None) => false,
    }
}

fn holds(n: &crate::node::Node, posture: &str, family: &str) -> bool {
    n.contract.holds.as_ref().is_some_and(|h| h.matches_named(posture, Some(family)))
}

/// The relationships that apply to a transition from `from` to `to`, in the order resolution
/// tries them (docs/motion-relationships.md section 4.1, steps 2 and 4): explicit relationships
/// first, authored mechanisms before synthesised ones, then by `priority` descending; then
/// rules by specificity descending and `priority` descending. Within an equal key the order is
/// the relationship id bytewise, and the candidates share a `tie_group` so that resolution can
/// apply its pose-distance tie-break to them. The recovery relationship (`defaults.recovery`)
/// is not a candidate.
pub fn candidates<'a>(graph: &'a PerformanceGraph, from: &FromState, to: &ToTarget) -> Vec<Candidate<'a>> {
    let mut out: Vec<Candidate<'a>> = graph
        .relationships
        .iter()
        .filter(|r| graph.defaults.recovery.as_deref() != Some(r.id.as_str()))
        .filter(|r| side_matches(graph, &r.from, &from.postures, &from.node, &from.origin))
        .filter(|r| side_matches(graph, &r.to, &to.postures, &to.node, &StateOrigin::Free))
        .map(|r| Candidate {
            relationship: r,
            class: if is_explicit(graph, r) { CandidateClass::Explicit } else { CandidateClass::Rule },
            specificity: specificity(r),
            authored: matches!(r.mechanism, Mechanism::Authored { .. }),
            tie_group: 0,
        })
        .collect();
    let key = |c: &Candidate<'_>| match c.class {
        CandidateClass::Explicit => (0u8, std::cmp::Reverse(c.authored as u32), std::cmp::Reverse(0u32), std::cmp::Reverse(c.relationship.priority)),
        CandidateClass::Rule => (1u8, std::cmp::Reverse(0), std::cmp::Reverse(c.specificity), std::cmp::Reverse(c.relationship.priority)),
    };
    out.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| a.relationship.id.cmp(&b.relationship.id)));
    let mut group = 0u32;
    for i in 0..out.len() {
        if i > 0 && key(&out[i]) != key(&out[i - 1]) {
            group += 1;
        }
        out[i].tie_group = group;
    }
    out
}

/// The relationship `defaults.recovery` names, when it exists.
pub fn recovery(graph: &PerformanceGraph) -> Option<&Relationship> {
    graph.defaults.recovery.as_deref().and_then(|id| graph.relationship(id))
}
