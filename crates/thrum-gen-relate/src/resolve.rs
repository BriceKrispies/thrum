//! Relationship resolution (docs/motion-relationships.md section 4): from a captured state and a
//! target, which plan gets the body there, and what was considered on the way.
//!
//! The order, for each entry posture of the target: already there; explicit and authored
//! relationships; the implicit continuous blend (the continuity test of 4.2); rules by
//! specificity; the generic reconfiguration; a path through at most two intermediate stable
//! postures; otherwise `Unsupported` with the reasons and what would help. Every candidate is
//! charged in work units, passes analytic pre-checks before it is synthesised, and a candidate
//! whose synthesis fails is remembered in the negative cache. The result is a pure function of
//! the graph, the body, the state and the request: the caches change cost, never the answer.
//!
//! Provisional constants (continuity test, work formula) are marked where they are used; they
//! are starting values to be calibrated against the example performances.

use crate::bridge::{condition_holds, synthesize_styled, Bridge};
use crate::capture::{capture, PhysicalState};
use crate::classify::{classify_plain, pose_distance};
use crate::context::{support_indices, RelateContext};
use crate::measure::RootFrame;
use crate::realise::{realise_attempt, RealisedPosture};
use crate::reason::{Reason, ReasonKind};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::{Hash, Hasher};
use thrum_gen_graph::{
    candidates, Act, CandidateClass, DestinationOverrides, FromState, Mechanism, Node, Posture, Relationship, ResolveEnv, Selector, StateOrigin, SupportState,
    ToTarget,
};
use thrum_gen_motion::Placement;

/// The version of resolution and synthesis; the negative cache is cleared when it changes.
pub const RELATE_VERSION: u32 = 1;
/// Entries the negative cache holds.
pub const NEGATIVE_CACHE: usize = 256;
/// Provisional: widening of a placement band in the continuity test, in `L`.
pub const CONTINUITY_PLACEMENT_SLACK_LEN: f32 = 0.03;
/// Provisional: slack on the body's pitch and roll bands in the continuity test, degrees.
pub const CONTINUITY_ATTITUDE_DEG: f32 = 8.0;
/// Provisional: largest correction rate the inertial offset may need, by channel class.
pub const CONTINUITY_RATE_BODY_LEN: f32 = 1.5;
pub const CONTINUITY_RATE_CHAIN: f32 = 3.0;
pub const CONTINUITY_RATE_ANGLE_DEG: f32 = 240.0;
/// Unknowns of a posture realisation, for the work formula `13 (n + 1)`.
const REALISE_UNKNOWNS: u64 = 5;

/// How the plan came to be chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanOrigin {
    Authored,
    Explicit,
    Continuous,
    Rule,
    Generic,
    Recovery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MechanismKind {
    Compose,
    Continuous,
    Choreography,
    Authored,
}

/// What a request asks of the body, as the stage builds it for each decision.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RequestInfo {
    pub id: String,
    /// `hold`, `activity`, `action`, `reaction`, `travel` or `posture`.
    pub kind: String,
    pub priority: i32,
    /// A reaction resolves with the best immediate candidate only.
    pub reaction: bool,
    /// Style values laid over the effective style.
    pub manner: BTreeMap<String, f32>,
    /// A relationship id, or `<id>/<variant>`, tried first.
    pub prefer: Option<String>,
    pub variant: Option<String>,
}

/// What is asked for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Posture { id: String },
    Node { id: String },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolveOptions {
    /// Where the state came from; selects relationships with a `bridge:` or `phase:` origin.
    pub origin: StateOrigin,
    /// Stop at analytic pre-checks and the continuity test: no synthesis (cheap coverage).
    pub analytic_only: bool,
    /// Postures the state counts as coming from besides those it is inside (the nearest match of a
    /// body between postures, the destination of the bridge it was cut from).
    #[serde(default)]
    pub extra_from: Vec<String>,
    /// Leave out the implicit continuous blend (a caller that adopts a continuous state itself).
    #[serde(default)]
    pub skip_continuous: bool,
    /// Accept a synthesised bridge whose checks fail (the stage runs the body it has; the
    /// failures stay in the bridge's report).
    #[serde(default)]
    pub lenient_checks: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgePlan {
    /// `None`: the implicit continuous bridge and the generic reconfiguration.
    pub relationship: Option<String>,
    pub origin: PlanOrigin,
    pub mechanism: MechanismKind,
    pub destination: String,
    pub variant: Option<String>,
    /// Index of the destination among the entry postures of the target.
    pub entry: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Resolution {
    /// An entry of the target already holds of the state and the target needs no bridge.
    AlreadyThere {
        posture: String,
    },
    /// The target runs alongside what is there.
    Compose {},
    Bridge {
        plan: BridgePlan,
    },
    /// Through intermediate stable postures; `steps` are in order.
    Path {
        via: Vec<String>,
        steps: Vec<BridgePlan>,
    },
    Unsupported {
        reasons: Vec<Reason>,
    },
}

impl Resolution {
    /// The class name of the resolution, as the coverage matrix uses it.
    pub fn class(&self) -> &'static str {
        match self {
            Resolution::AlreadyThere { .. } => "here",
            Resolution::Compose {} => "compose",
            Resolution::Bridge { plan } => match plan.origin {
                PlanOrigin::Explicit => "explicit",
                PlanOrigin::Authored => "authored",
                PlanOrigin::Rule => "rule",
                PlanOrigin::Generic => "generic",
                PlanOrigin::Continuous => "continuous",
                PlanOrigin::Recovery => "generic",
            },
            Resolution::Path { .. } => "via",
            Resolution::Unsupported { .. } => "unsupported",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    Chosen {},
    Passed { reasons: Vec<Reason> },
    CachedNegative { key: String },
    NotTried { why: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Considered {
    pub relationship: Option<String>,
    pub variant: Option<String>,
    pub origin: PlanOrigin,
    pub destination: String,
    pub outcome: Outcome,
    pub units: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    pub units: u64,
    pub candidates: u32,
}

#[derive(Serialize)]
pub struct Resolved {
    pub resolution: Resolution,
    pub considered: Vec<Considered>,
    pub work: Work,
    /// The synthesised bridge of the chosen plan (for a path, of its first step).
    #[serde(skip)]
    pub bridge: Option<Bridge>,
}

/// The caches of resolution. They change cost, never the answer (R1).
#[derive(Default)]
pub struct ResolveCache {
    negative: BTreeMap<u64, Vec<Reason>>,
    order: VecDeque<u64>,
    realised: BTreeMap<u64, RealisedPosture>,
    pub negative_hits: u32,
    pub realise_hits: u32,
}

impl ResolveCache {
    pub fn new() -> ResolveCache {
        ResolveCache::default()
    }
    pub fn negative_len(&self) -> usize {
        self.order.len()
    }
    fn remember(&mut self, key: u64, reasons: Vec<Reason>) {
        if self.negative.insert(key, reasons).is_none() {
            self.order.push_back(key);
            while self.order.len() > NEGATIVE_CACHE {
                if let Some(old) = self.order.pop_front() {
                    self.negative.remove(&old);
                }
            }
        }
    }
}

fn hash_of(parts: &[String]) -> u64 {
    let mut h = DefaultHasher::new();
    RELATE_VERSION.hash(&mut h);
    for p in parts {
        p.hash(&mut h);
    }
    h.finish()
}

fn q(x: f32) -> i64 {
    (x * 1e3).round() as i64
}

/// The key of a candidate: everything synthesis reads (relationship as resolved, destination,
/// quantised start state, style), so a hit is exactly the answer synthesis would have given.
fn candidate_key(state: &PhysicalState, rel: &Relationship, variant: Option<&str>, dest: &str, manner: &BTreeMap<String, f32>) -> u64 {
    let mut parts = vec![
        serde_json::to_string(rel).unwrap_or_default(),
        variant.unwrap_or("").to_string(),
        dest.to_string(),
        format!("{:?}", manner.iter().map(|(k, v)| (k.clone(), q(*v))).collect::<Vec<_>>()),
        format!("{:?}", state.start.channels.iter().map(|(k, v)| (k.clone(), q(*v))).collect::<Vec<_>>()),
        format!("{:?}", state.start.rates.iter().map(|(k, v)| (k.clone(), q(*v * 0.1))).collect::<Vec<_>>()),
        format!("{:?}", state.start.root.position.map(q)),
        q(state.start.root.heading_deg).to_string(),
    ];
    for s in &state.start.supports {
        parts.push(serde_json::to_string(s).unwrap_or_default());
    }
    hash_of(&parts)
}

// ------------------------------------------------------------------ the generic reconfiguration

/// The built-in reconfiguration (docs/motion-relationships.md section 5.4) as a relationship: the
/// supports go to the destination's places, the body moves there together, the rests the
/// destination lacks are released and the ones it adds are taken, and the body settles.
pub fn generic_relationship() -> Relationship {
    let phase = |id: &str, act: serde_json::Value, start: serde_json::Value, share: f32| serde_json::json!({ "id": id, "act": act, "start": start, "share": share, "ease": { "kind": "smooth" } });
    let v = serde_json::json!({
        "id": "generic", "from": "*", "to": "*", "priority": -100, "requires": [], "intent": "The built-in reconfiguration between two postures.", "notes": "",
        "mechanism": { "kind": "choreography", "phases": [
            phase("feet", serde_json::json!({ "kind": "feet", "steps": [ { "select": "@supports", "to": { "kind": "destination" },
                "start": { "kind": "start", "delay_s": 0.0 }, "stagger_s": 0.05, "lift": 0.1, "ease": { "kind": "smooth" }, "drag": 0.0, "tolerance_len": 0.06 } ] }),
                serde_json::json!({ "kind": "start", "delay_s": 0.0 }), 0.3),
            phase("unrest", serde_json::json!({ "kind": "unrest", "rests": [] }), serde_json::json!({ "kind": "after", "phase": "feet", "at": 0.5, "offset_s": 0.0 }), 0.15),
            phase("body", serde_json::json!({ "kind": "move_body", "to": { "kind": "destination" }, "lead": "together", "via": [] }),
                serde_json::json!({ "kind": "after", "phase": "feet", "at": 0.6, "offset_s": 0.0 }), 0.4),
            phase("rest", serde_json::json!({ "kind": "rest", "rests": [] }), serde_json::json!({ "kind": "after", "phase": "body", "at": 0.85, "offset_s": 0.0 }), 0.1),
            phase("settle", serde_json::json!({ "kind": "settle", "targets": ["body"], "amount": 0.3, "time_s": 0.3 }),
                serde_json::json!({ "kind": "after", "phase": "body", "at": 0.8, "offset_s": 0.0 }), 0.12),
        ] },
        "constraints": { "keep_planted": [], "min_planted": 2, "balance_margin_len": 0.0, "body_clearance_len": 0.0, "max_slip": 0.1, "allow": [] },
        "timing": { "duration_s": [0.8, 2.5] },
        "interrupts": { "default": { "kind": "free" }, "at": {}, "min_priority": 0 }
    });
    serde_json::from_value(v).unwrap_or_else(|e| unreachable!("the generic relationship is well formed: {e}"))
}

// ------------------------------------------------------------------ realisation, cached

fn realise_cached(
    ctx: &RelateContext,
    cache: &mut ResolveCache,
    posture: &Posture,
    overrides: &DestinationOverrides,
    root: &Placement,
    units: &mut u64,
) -> (RealisedPosture, Vec<Reason>) {
    let key = hash_of(&[
        posture.id.clone(),
        serde_json::to_string(posture).unwrap_or_default(),
        serde_json::to_string(overrides).unwrap_or_default(),
        format!("{:?}", root.position.map(q)),
        q(root.heading_deg).to_string(),
    ]);
    if let Some(r) = cache.realised.get(&key) {
        cache.realise_hits += 1;
        return (r.clone(), Vec::new());
    }
    *units += 13 * (REALISE_UNKNOWNS + 1);
    let a = realise_attempt(ctx, posture, overrides, root);
    if a.reasons.is_empty() {
        if cache.realised.len() >= 64 {
            cache.realised.clear();
        }
        cache.realised.insert(key, a.realised.clone());
    }
    (a.realised, a.reasons)
}

// ------------------------------------------------------------------ the continuity test

/// The continuity test of section 4.2 for a state and a realised destination: every quantity a
/// band test. Returns the failures.
pub fn continuity_test(
    ctx: &RelateContext,
    state: &PhysicalState,
    dest: &RealisedPosture,
    posture: &Posture,
    max_body_len: f32,
    max_pose: f32,
    settle_s: f32,
) -> Vec<Reason> {
    let m = &state.measured;
    let art = ctx.art;
    let mut out: Vec<Reason> = Vec::new();
    // Supports: classes, then placement.
    let touching = |s: SupportState| matches!(s, SupportState::Planted | SupportState::Resting);
    for (i, d) in dest.supports.iter().enumerate() {
        let Some(have) = m.supports.get(i) else { continue };
        if touching(have.state) != touching(d.state) {
            out.push(
                Reason::new(
                    d.support.clone(),
                    ReasonKind::ContinuityFailed,
                    0.0,
                    format!("{} is {:?} in the state and {:?} in `{}`", d.support, have.state, d.state, posture.id),
                )
                .remedy("a relationship that lifts or places this support is needed"),
            );
        }
    }
    if let Some(rp) = ctx.resolved_posture(&posture.id) {
        for (bi, band) in posture.placement.iter().enumerate() {
            for &s in rp.placement.get(bi).map(Vec::as_slice).unwrap_or(&[]) {
                let Some(r) = m.supports.get(s) else { continue };
                if !touching(r.state) {
                    continue;
                }
                let w = CONTINUITY_PLACEMENT_SLACK_LEN;
                let over = |v: f32, b: [f32; 2]| (b[0] - w - v).max(v - (b[1] + w)).max(0.0);
                let d = over(r.fore_aft_len, band.fore_aft_len).max(over(r.lateral_len, band.lateral_len));
                if d > 0.0 {
                    out.push(Reason::new(
                        r.support.clone(),
                        ReasonKind::ContinuityFailed,
                        d,
                        format!("{} is {d:.2} L outside the placement band of `{}` widened by {w} L", r.support, posture.id),
                    ));
                }
            }
        }
    }
    // Rests: the set touching is the set required.
    let required: BTreeSet<&str> = dest.rests.iter().filter(|r| r.required).map(|r| r.id.as_str()).collect();
    let touching_rests: BTreeSet<&str> = m.rests.iter().filter(|r| r.touching).map(|r| r.id.as_str()).collect();
    if required != touching_rests {
        out.push(Reason::new(
            "rests",
            ReasonKind::ContinuityFailed,
            0.0,
            format!("rests touching are {touching_rests:?}, `{}` requires {required:?}", posture.id),
        ));
    }
    // Body: distance to the band box, and the attitude bands.
    let scale = if m.body_height > 1e-3 { m.body_height_len / m.body_height } else { 1.0 };
    let over = |v: f32, b: [f32; 2]| (b[0] - v).max(v - b[1]).max(0.0);
    let dh = over(m.body_height, posture.body.height) * scale;
    let dz = over(m.fore_aft_len, posture.body.fore_aft_len);
    let body_d = dh.hypot(dz);
    if body_d > max_body_len {
        out.push(Reason::new(
            "body",
            ReasonKind::ContinuityFailed,
            body_d - max_body_len,
            format!("the body is {body_d:.2} L from the band of `{}`; at most {max_body_len} L", posture.id),
        ));
    }
    let da = over(m.pitch_deg, posture.body.pitch_deg).max(over(m.roll_deg, posture.body.roll_deg));
    if da > CONTINUITY_ATTITUDE_DEG {
        out.push(Reason::new(
            "body",
            ReasonKind::ContinuityFailed,
            0.0,
            format!("pitch or roll is {da:.1} degrees outside `{}`; at most {CONTINUITY_ATTITUDE_DEG}", posture.id),
        ));
    }
    // Pose.
    let pd = pose_distance(ctx, m, posture);
    if pd > max_pose {
        out.push(
            Reason::new("pose", ReasonKind::ContinuityFailed, 0.0, format!("max-normalised pose distance {pd:.2} exceeds {max_pose}"))
                .remedy("an authored or choreographed relationship between these two postures"),
        );
    }
    // Decay window: the inertial offset the switch creates decays at w = ln(100)/settle with no
    // initial rate difference, so its peak rate is w |x0|; it must stay within the class limit.
    let w = 100f32.ln() / settle_s.max(0.05);
    let mut worst = (0.0f32, String::new(), 0.0f32);
    for (ch, want) in &dest.control {
        let have = state.start.channels.get(ch).copied().unwrap_or_else(|| art.channel(ch).map_or(0.0, |(_, c)| c.neutral));
        let class_limit = if ch.starts_with("body:move") {
            CONTINUITY_RATE_BODY_LEN
        } else if ch.starts_with("body:") || ch.starts_with("head") || ch.starts_with("neck") || ch.contains("gaze") {
            CONTINUITY_RATE_ANGLE_DEG
        } else {
            CONTINUITY_RATE_CHAIN
        };
        let ratio = w * (have - want).abs() / class_limit;
        if ratio > worst.0 {
            worst = (ratio, ch.clone(), w * (have - want).abs());
        }
    }
    if worst.0 > 1.0 {
        out.push(Reason::new(
            worst.1.clone(),
            ReasonKind::ContinuityFailed,
            0.0,
            format!("the offset on `{}` would need a correction rate {:.2} of the class limit over {settle_s} s", worst.1, worst.0),
        ));
    }
    out
}

/// The compatibility of a node against the hold of the postures a state is inside, from claims
/// alone (a node's beats are one span here: the verdict is the worst over the whole instance).
fn compose_verdict(ctx: &RelateContext, inside: &[String], n: &Node) -> Option<thrum_gen_graph::Compatibility> {
    use thrum_gen_graph::{compatibility, merge_claims, posture_claims, timeline_of, BeatSpan, ResolvedBeats};
    let g = ctx.graph;
    let beats = |node: &Node| -> ResolvedBeats {
        let t = match &node.performance {
            thrum_gen_motion::PerformanceRef::Inline { template } => Some(template.performance.clone()),
            _ => None,
        };
        let mut spans: Vec<BeatSpan> = Vec::new();
        if let Some(bs) = t.as_ref().and_then(|t| t.pointer("/timing/beats")).and_then(|b| b.as_array()) {
            let mut at = 0.0f32;
            for b in bs {
                let d = b.pointer("/duration/seconds").and_then(|d| d.as_f64()).unwrap_or(1.0) as f32;
                spans.push(BeatSpan { id: b.get("id").and_then(|i| i.as_str()).unwrap_or("beat").to_string(), start_s: at, end_s: at + d });
                at += d;
            }
        }
        if spans.is_empty() {
            spans.push(BeatSpan { id: "main".into(), start_s: 0.0, end_s: 1.0 });
        }
        ResolvedBeats { beats: spans }
    };
    let hold = g.performances.iter().find(|h| {
        h.kind.governs_body()
            && h.contract.holds.as_ref().is_some_and(|s| inside.iter().any(|p| g.posture(p).is_some_and(|x| s.matches_named(&x.id, Some(&x.family)))))
    })?;
    let derived = hold
        .contract
        .holds
        .as_ref()
        .and_then(|s| inside.iter().filter_map(|p| g.posture(p)).find(|x| s.matches_named(&x.id, Some(&x.family))))
        .map(posture_claims)
        .unwrap_or_default();
    let ht = timeline_of(hold, &merge_claims(&hold.contract.claims, &derived), &beats(hold), 0.0, 0);
    let nt = timeline_of(n, &n.contract.claims, &beats(n), 0.0, 1);
    Some(compatibility(g, ctx.art, &ht, &nt))
}

// ------------------------------------------------------------------ pre-checks

fn selector_binds(ctx: &RelateContext, sel: &Selector) -> bool {
    let env = ResolveEnv::new(ctx.art).with_rests(ctx.graph.rest_ids());
    !support_indices(ctx.art, &env, sel).0.is_empty()
}

/// The analytic pre-checks of 4.3: no sampling. Returns the reasons that reject the candidate.
fn pre_check(ctx: &RelateContext, state: Option<&PhysicalState>, rel: &Relationship, variant: Option<&str>) -> Vec<Reason> {
    let mut out = Vec::new();
    let el = format!("relationship {}", rel.id);
    let mechanism = match &rel.mechanism {
        Mechanism::Authored { fallback: Some(f), .. } => f.as_ref(),
        m => m,
    };
    match mechanism {
        Mechanism::Authored { .. } => out.push(Reason::new(
            el.clone(),
            ReasonKind::Unsupported,
            0.0,
            "an authored mechanism without a fallback is instantiated by the stage, not synthesised here",
        )),
        Mechanism::Choreography { phases } => {
            if ctx.art.supports.len() < 2 {
                out.push(Reason::new(el.clone(), ReasonKind::CapabilityMissing, 0.0, "the `supports` strategy needs a body with at least two supports"));
            }
            let var = variant.and_then(|v| rel.variants.get(v));
            if let (Some(v), None) = (variant, var) {
                out.push(Reason::new(
                    el.clone(),
                    ReasonKind::Unsupported,
                    0.0,
                    format!("no variant `{v}`; variants: {}", rel.variants.keys().cloned().collect::<Vec<_>>().join(", ")),
                ));
            }
            for sel in &rel.constraints.keep_planted {
                if !selector_binds(ctx, sel) {
                    out.push(Reason::new(el.clone(), ReasonKind::CapabilityMissing, 0.0, format!("keep_planted `{sel}` selects no support on this body")));
                }
            }
            for p in phases {
                let sel = match &p.act {
                    Act::ShiftWeight { off, .. } => Some(off),
                    Act::Release { supports } => Some(supports),
                    Act::Fold { select, .. } | Act::Unfold { select, .. } | Act::Slide { select, .. } => Some(select),
                    _ => None,
                };
                if let Some(sel) = sel.filter(|s| !s.to_string().contains("rest:")) {
                    if !selector_binds(ctx, sel) {
                        out.push(Reason::new(
                            el.clone(),
                            ReasonKind::CapabilityMissing,
                            0.0,
                            format!("phase `{}` selects `{sel}`, which binds to no support", p.id),
                        ));
                    }
                }
            }
            // The first lift: the supports that stay must be able to carry the weight.
            let lifts = state.is_some_and(|st| {
                phases.iter().any(|p| {
                    let sel = match &p.act {
                        Act::Release { supports } => Some(supports),
                        _ => None,
                    };
                    sel.is_some_and(|sel| {
                        let env = ResolveEnv::new(ctx.art).with_rests(ctx.graph.rest_ids());
                        support_indices(ctx.art, &env, sel).0.iter().any(|&i| st.measured.supports.get(i).is_some_and(|m| m.state == SupportState::Planted))
                    })
                })
            });
            if let (true, Some(state)) = (lifts, state) {
                let able = state.measured.supports.iter().filter(|s| s.capacity && s.touching).count() as u32;
                if able < rel.constraints.min_planted + 1 && state.measured.supports.iter().any(|s| s.state == SupportState::Planted) {
                    // A lift needs min_planted supports to remain.
                    out.push(Reason::new(
                        el.clone(),
                        ReasonKind::MinPlanted,
                        0.0,
                        format!(
                            "{able} supports can bear weight; a lift leaves {} and `min_planted` is {}",
                            able.saturating_sub(1),
                            rel.constraints.min_planted
                        ),
                    ));
                }
            }
        }
        _ => {}
    }
    out
}

// ------------------------------------------------------------------ the resolution

struct Cand<'a> {
    rel: Option<&'a Relationship>,
    origin: PlanOrigin,
}

fn mechanism_kind(m: &Mechanism) -> MechanismKind {
    match m {
        Mechanism::Compose {} => MechanismKind::Compose,
        Mechanism::Continuous { .. } => MechanismKind::Continuous,
        Mechanism::Choreography { .. } => MechanismKind::Choreography,
        Mechanism::Authored { .. } => MechanismKind::Authored,
    }
}

/// The entry postures of a target, in order, and the node it names.
fn entries<'a>(ctx: &'a RelateContext, target: &Target) -> Result<(Vec<&'a Posture>, Option<&'a Node>), Vec<Reason>> {
    let g = ctx.graph;
    match target {
        Target::Posture { id } => match g.posture(id) {
            Some(p) => Ok((vec![p], None)),
            None => Err(vec![Reason::new(
                id.clone(),
                ReasonKind::Unsupported,
                0.0,
                format!("the graph has no posture `{id}`; postures: {}", g.postures.iter().map(|p| p.id.clone()).collect::<Vec<_>>().join(", ")),
            )]),
        },
        Target::Node { id } => {
            let Some(n) = g.node(id) else {
                return Err(vec![Reason::new(
                    id.clone(),
                    ReasonKind::Unsupported,
                    0.0,
                    format!("the graph has no node `{id}`; nodes: {}", g.performances.iter().map(|n| n.id.clone()).collect::<Vec<_>>().join(", ")),
                )]);
            };
            let mut v: Vec<&Posture> = Vec::new();
            for e in &n.contract.entry {
                for p in &g.postures {
                    if e.posture.matches_named(&p.id, Some(&p.family)) && !v.iter().any(|x| x.id == p.id) {
                        v.push(p);
                    }
                }
            }
            if v.is_empty() {
                if let Some(h) = &n.contract.holds {
                    v = g.postures.iter().filter(|p| h.matches_named(&p.id, Some(&p.family))).collect();
                }
            }
            if v.is_empty() {
                return Err(vec![Reason::new(id.clone(), ReasonKind::Unsupported, 0.0, format!("node `{id}` has no entry posture"))]);
            }
            Ok((v, Some(n)))
        }
    }
}

struct Run<'a, 'c> {
    ctx: &'a RelateContext<'a>,
    cache: &'c mut ResolveCache,
    req: &'a RequestInfo,
    opts: &'a ResolveOptions,
    considered: Vec<Considered>,
    work: Work,
    first_bridge: Option<Bridge>,
    /// Path hops that are explicit relationships or rules only (the first pass of the path search).
    no_generic: bool,
}

impl<'a, 'c> Run<'a, 'c> {
    /// Try one candidate toward one destination posture.
    fn try_candidate(
        &mut self,
        state: &PhysicalState,
        cand: &Cand<'a>,
        dest: &Posture,
        entry: usize,
        variant: Option<&str>,
    ) -> Option<(BridgePlan, Option<Bridge>)> {
        let ctx = self.ctx;
        let generic;
        let rel: &Relationship = match cand.rel {
            Some(r) => r,
            None if cand.origin == PlanOrigin::Generic => {
                generic = generic_relationship();
                &generic
            }
            None => {
                // The implicit continuous blend.
                let mut units = 0u64;
                let root = Placement { position: state.start.root.position, heading_deg: state.start.root.heading_deg };
                let (r, reasons) = realise_cached(ctx, self.cache, dest, &DestinationOverrides::default(), &root, &mut units);
                self.work.units += units;
                let mut fails = reasons;
                if fails.is_empty() {
                    fails = continuity_test(ctx, state, &r, dest, 0.15, 0.25, ctx.graph.defaults.inertial_settle_s);
                }
                return self.finish(cand, None, dest, entry, variant, MechanismKind::Continuous, fails, units, None);
            }
        };
        let rel_variant = variant.or(self.req.variant.as_deref());
        // The `when` predicates, on the state, against the destination as realised.
        let mut units = 0u64;
        let root = Placement { position: state.start.root.position, heading_deg: state.start.root.heading_deg };
        let (realised, reasons) = realise_cached(ctx, self.cache, dest, &rel.destination, &root, &mut units);
        self.work.units += units;
        if !reasons.is_empty() {
            return self.finish(cand, Some(rel), dest, entry, rel_variant, mechanism_kind(&rel.mechanism), reasons, units, None);
        }
        let style: BTreeMap<String, f32> = self.req.manner.clone();
        for c in &rel.when {
            if !condition_holds(ctx, state, &realised, &style, c) {
                let r = Reason::new(
                    format!("relationship {}", rel.id),
                    ReasonKind::GateFailed,
                    0.0,
                    format!("the start state does not satisfy `when` {}", serde_json::to_string(c).unwrap_or_default()),
                );
                return self.finish(cand, Some(rel), dest, entry, rel_variant, mechanism_kind(&rel.mechanism), vec![r], units, None);
            }
        }
        match &rel.mechanism {
            Mechanism::Compose {} => self.finish(cand, Some(rel), dest, entry, rel_variant, MechanismKind::Compose, Vec::new(), units, None),
            Mechanism::Continuous { max_body_len, max_pose } => {
                let fails =
                    continuity_test(ctx, state, &realised, dest, *max_body_len, *max_pose, rel.timing.settle_s.unwrap_or(ctx.graph.defaults.inertial_settle_s));
                self.finish(cand, Some(rel), dest, entry, rel_variant, MechanismKind::Continuous, fails, units, None)
            }
            _ => {
                let pre = pre_check(ctx, Some(state), rel, rel_variant);
                if !pre.is_empty() {
                    return self.finish(cand, Some(rel), dest, entry, rel_variant, mechanism_kind(&rel.mechanism), pre, units, None);
                }
                let key = candidate_key(state, rel, rel_variant, &dest.id, &self.req.manner);
                if let Some(reasons) = self.cache.negative.get(&key) {
                    self.cache.negative_hits += 1;
                    let _ = reasons;
                    self.considered.push(Considered {
                        relationship: Some(rel.id.clone()),
                        variant: rel_variant.map(str::to_string),
                        origin: cand.origin,
                        destination: dest.id.clone(),
                        outcome: Outcome::CachedNegative { key: format!("{key:016x}") },
                        units: 0,
                    });
                    return None;
                }
                if self.opts.analytic_only {
                    return self.finish(cand, Some(rel), dest, entry, rel_variant, mechanism_kind(&rel.mechanism), Vec::new(), units, None);
                }
                let synth_rel;
                let rel_for_synth = match &rel.mechanism {
                    Mechanism::Authored { fallback: Some(f), .. } => {
                        synth_rel = Relationship { mechanism: (**f).clone(), ..rel.clone() };
                        &synth_rel
                    }
                    _ => rel,
                };
                // Work: sampling of the bridge (96 samples of the path check, plus the 1/60 s
                // reach repair over its duration, provisional).
                let res = synthesize_styled(ctx, state, rel_for_synth, rel_variant, dest, &self.req.manner);
                match res {
                    Ok(b) => {
                        let u = 96 + (b.duration_s * 60.0).ceil() as u64 * 2;
                        self.work.units += u;
                        let fails: Vec<Reason> = b
                            .report
                            .checks
                            .iter()
                            .filter(|c| !c.passed && !self.opts.lenient_checks)
                            .map(|c| {
                                Reason::new(
                                    format!("relationship {}", rel.id),
                                    ReasonKind::ValidationFailed,
                                    0.0,
                                    format!("check `{}` failed: {:.3} against {:.3}", c.name, c.value, c.limit),
                                )
                            })
                            .collect();
                        if !fails.is_empty() {
                            self.cache.remember(key, fails.clone());
                        }
                        self.finish(cand, Some(rel), dest, entry, rel_variant, mechanism_kind(&rel.mechanism), fails, units + u, Some(b))
                    }
                    Err(reasons) => {
                        self.work.units += 96;
                        self.cache.remember(key, reasons.clone());
                        self.finish(cand, Some(rel), dest, entry, rel_variant, mechanism_kind(&rel.mechanism), reasons, units + 96, None)
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &mut self,
        cand: &Cand<'a>,
        rel: Option<&Relationship>,
        dest: &Posture,
        entry: usize,
        variant: Option<&str>,
        mechanism: MechanismKind,
        reasons: Vec<Reason>,
        units: u64,
        bridge: Option<Bridge>,
    ) -> Option<(BridgePlan, Option<Bridge>)> {
        self.work.candidates += 1;
        let relationship = rel.filter(|r| r.id != "generic" || cand.origin != PlanOrigin::Generic).map(|r| r.id.clone());
        let ok = reasons.is_empty();
        self.considered.push(Considered {
            relationship: relationship.clone(),
            variant: variant.map(str::to_string),
            origin: cand.origin,
            destination: dest.id.clone(),
            outcome: if ok { Outcome::Chosen {} } else { Outcome::Passed { reasons } },
            units,
        });
        ok.then(|| {
            (BridgePlan { relationship, origin: cand.origin, mechanism, destination: dest.id.clone(), variant: variant.map(str::to_string), entry }, bridge)
        })
    }
}

/// Resolve `target` from `state`. See the module documentation for the order.
pub fn resolve(ctx: &RelateContext, cache: &mut ResolveCache, state: &PhysicalState, target: &Target, req: &RequestInfo, opts: &ResolveOptions) -> Resolved {
    let mut run = Run { ctx, cache, req, opts, considered: Vec::new(), work: Work::default(), first_bridge: None, no_generic: false };
    let resolution = resolve_inner(&mut run, state, target, 0);
    Resolved { resolution, considered: run.considered, work: run.work, bridge: run.first_bridge.take() }
}

fn resolve_inner(run: &mut Run, state: &PhysicalState, target: &Target, depth: usize) -> Resolution {
    let ctx = run.ctx;
    let g = ctx.graph;
    // A performance with no entry condition runs wherever its claims are compatible with the hold.
    if let Target::Node { id } = target {
        if let Some(n) = g.node(id).filter(|n| !n.kind.governs_body() && n.contract.entry.is_empty()) {
            let inside: Vec<String> = classify_plain(ctx, &state.measured).iter().filter(|m| m.inside).map(|m| m.posture.clone()).collect();
            let verdict = compose_verdict(ctx, &inside, n);
            return match verdict {
                None | Some(thrum_gen_graph::Compatibility::Compatible {}) | Some(thrum_gen_graph::Compatibility::Yielding { .. }) => Resolution::Compose {},
                Some(v) => Resolution::Unsupported {
                    reasons: vec![Reason::new(
                        id.clone(),
                        ReasonKind::Unsupported,
                        0.0,
                        format!(
                            "`{id}` conflicts with the hold of this posture and has no entry posture to bridge to: {}",
                            serde_json::to_string(&v).unwrap_or_default()
                        ),
                    )
                    .remedy("give the node an entry posture (`graph.allow`), or free the supports it needs in the hold's posture")],
                },
            };
        }
    }
    let (entries, node) = match entries(ctx, target) {
        Ok(v) => v,
        Err(r) => return Resolution::Unsupported { reasons: r },
    };
    let matches = classify_plain(ctx, &state.measured);
    let inside: Vec<String> = matches.iter().filter(|m| m.inside).map(|m| m.posture.clone()).collect();

    // 1. Already there.
    if let Some(p) = entries.iter().find(|p| inside.contains(&p.id)) {
        let node_kind = node.map(|n| n.kind);
        return match node_kind {
            Some(k) if !k.governs_body() => Resolution::Compose {},
            _ => Resolution::AlreadyThere { posture: p.id.clone() },
        };
    }

    // Entry postures nearest first, then by id.
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by_key(|&i| (q(pose_distance(ctx, &state.measured, entries[i])), entries[i].id.clone()));
    let max_candidates: u32 = if run.req.reaction { 1 } else { g.defaults.max_candidates.max(1) };
    let mut all_reasons: Vec<Reason> = Vec::new();
    let tried_before = run.work.candidates;

    for &ei in &order {
        let dest = entries[ei];
        let mut from_postures = inside.clone();
        for e in &run.opts.extra_from {
            if !from_postures.contains(e) {
                from_postures.push(e.clone());
            }
        }
        let from = FromState { postures: from_postures, node: None, origin: run.opts.origin.clone() };
        let to = ToTarget { postures: vec![dest.id.clone()], node: node.map(|n| n.id.clone()) };
        let cs = candidates(g, &from, &to);
        // Ordering: explicit, then the implicit continuous blend, then rules (ties by pose
        // distance of the state to the posture the rule starts from), then generic.
        let (mut explicit, mut rules): (Vec<_>, Vec<_>) = cs.iter().partition(|c| c.class == CandidateClass::Explicit);
        let from_distance = |rel: &Relationship| -> i64 {
            g.postures
                .iter()
                .filter(|p| rel.from.matches_named(&p.id, Some(&p.family)))
                .map(|p| q(pose_distance(ctx, &state.measured, p)))
                .min()
                .unwrap_or(i64::MAX)
        };
        rules.sort_by_key(|c| {
            (std::cmp::Reverse(c.specificity), std::cmp::Reverse(c.relationship.priority), from_distance(c.relationship), c.relationship.id.clone())
        });
        explicit.sort_by_key(|c| {
            (std::cmp::Reverse(c.authored as u8), std::cmp::Reverse(c.relationship.priority), from_distance(c.relationship), c.relationship.id.clone())
        });
        let mut list: Vec<Cand> = Vec::new();
        for c in &explicit {
            list.push(Cand { rel: Some(c.relationship), origin: if c.authored { PlanOrigin::Authored } else { PlanOrigin::Explicit } });
        }
        if !run.opts.skip_continuous {
            list.push(Cand { rel: None, origin: PlanOrigin::Continuous });
        }
        for c in &rules {
            list.push(Cand { rel: Some(c.relationship), origin: if c.authored { PlanOrigin::Authored } else { PlanOrigin::Rule } });
        }
        // The generic reconfiguration is the last resort, after the path search below.
        // `prefer` moves one candidate to the front.
        if let Some(pref) = &run.req.prefer {
            let (id, var) = pref.split_once('/').map_or((pref.as_str(), None), |(a, b)| (a, Some(b)));
            if let Some(pos) = list.iter().position(|c| c.rel.is_some_and(|r| r.id == id)) {
                let c = list.remove(pos);
                list.insert(0, c);
            }
            let _ = var;
        }
        let prefer_variant = run.req.prefer.as_ref().and_then(|p| p.split_once('/').map(|(_, v)| v.to_string()));
        for cand in &list {
            if run.work.candidates - tried_before >= max_candidates {
                run.considered.push(Considered {
                    relationship: cand.rel.map(|r| r.id.clone()),
                    variant: None,
                    origin: cand.origin,
                    destination: dest.id.clone(),
                    outcome: Outcome::NotTried { why: format!("{max_candidates} candidates were tried; `defaults.max_candidates` bounds the work") },
                    units: 0,
                });
                continue;
            }
            let variant = prefer_variant.as_deref().filter(|_| run.req.prefer.as_ref().is_some_and(|p| cand.rel.is_some_and(|r| p.starts_with(&r.id))));
            if let Some((plan, bridge)) = run.try_candidate(state, cand, dest, ei, variant) {
                if run.first_bridge.is_none() {
                    run.first_bridge = bridge;
                }
                return if plan.mechanism == MechanismKind::Compose { Resolution::Compose {} } else { Resolution::Bridge { plan } };
            }
            if run.req.reaction {
                break;
            }
        }
        for c in run.considered.iter().rev().take_while(|c| c.destination == dest.id) {
            if let Outcome::Passed { reasons } = &c.outcome {
                for r in reasons {
                    if !all_reasons.iter().any(|x| x.detail == r.detail) && all_reasons.len() < 12 {
                        all_reasons.push(r.clone());
                    }
                }
            }
        }
    }

    // 6. Path: through at most two intermediate stable postures, searched in id order. Each
    // intermediate is reached from the actual state, the rest from the intermediate's canonical
    // realisation. Reactions do not search.
    if depth == 0 && !run.req.reaction {
        let dest_ids: BTreeSet<&str> = entries.iter().map(|p| p.id.as_str()).collect();
        let mut mids: Vec<&Posture> = g.postures.iter().filter(|p| p.stable && !dest_ids.contains(p.id.as_str()) && !inside.contains(&p.id)).collect();
        mids.sort_by(|a, b| a.id.cmp(&b.id));
        for pass in 0..2 {
            run.no_generic = pass == 0;
            for m1 in &mids {
                if run.work.candidates - tried_before >= 3 * max_candidates {
                    break;
                }
                let first = resolve_direct(run, state, m1);
                let Some((plan1, bridge1)) = first else { continue };
                let s1 = canonical_state(ctx, run.cache, m1, state, &mut run.work.units);
                let Some(s1) = s1 else { continue };
                // One more hop to the target from m1.
                let sub = resolve_inner(run, &s1, target, depth + 1);
                match sub {
                    Resolution::Bridge { plan } => {
                        run.first_bridge = bridge1;
                        return Resolution::Path { via: vec![m1.id.clone()], steps: vec![plan1, plan] };
                    }
                    Resolution::Path { via, mut steps } if via.len() < 2 => {
                        run.first_bridge = bridge1;
                        let mut v = vec![m1.id.clone()];
                        v.extend(via);
                        let mut all = vec![plan1];
                        all.append(&mut steps);
                        return Resolution::Path { via: v, steps: all };
                    }
                    _ => {}
                }
            }
        }
        run.no_generic = false;
    }
    // 7. The generic reconfiguration, when no relationship and no path leads there.
    if g.defaults.generic && !run.no_generic {
        for &ei in &order {
            let dest = entries[ei];
            if run.work.candidates - tried_before >= 4 * max_candidates {
                break;
            }
            let cand = Cand { rel: None, origin: PlanOrigin::Generic };
            if let Some((plan, bridge)) = run.try_candidate(state, &cand, dest, ei, None) {
                if run.first_bridge.is_none() {
                    run.first_bridge = bridge;
                }
                return Resolution::Bridge { plan };
            }
        }
    }
    if all_reasons.is_empty() {
        all_reasons.push(Reason::new(format!("{target:?}"), ReasonKind::Unsupported, 0.0, "no relationship applies and `defaults.generic` is off".to_string()));
    }
    let mut last = all_reasons.pop();
    all_reasons.extend(last.take().map(|r| r.remedy("add a relationship from this state's posture to the target, or turn `defaults.generic` on")));
    Resolution::Unsupported { reasons: all_reasons }
}

/// One hop to a single posture, without a path search.
fn resolve_direct(run: &mut Run, state: &PhysicalState, dest: &Posture) -> Option<(BridgePlan, Option<Bridge>)> {
    let ctx = run.ctx;
    let g = ctx.graph;
    let matches = classify_plain(ctx, &state.measured);
    let mut inside: Vec<String> = matches.iter().filter(|m| m.inside).map(|m| m.posture.clone()).collect();
    for e in &run.opts.extra_from {
        if !inside.contains(e) {
            inside.push(e.clone());
        }
    }
    let from = FromState { postures: inside, node: None, origin: run.opts.origin.clone() };
    let to = ToTarget { postures: vec![dest.id.clone()], node: None };
    let cs = candidates(g, &from, &to);
    let mut list: Vec<Cand> = cs
        .iter()
        .map(|c| Cand { rel: Some(c.relationship), origin: if c.class == CandidateClass::Explicit { PlanOrigin::Explicit } else { PlanOrigin::Rule } })
        .collect();
    if !run.opts.skip_continuous {
        list.push(Cand { rel: None, origin: PlanOrigin::Continuous });
    }
    if g.defaults.generic && !run.no_generic {
        list.push(Cand { rel: None, origin: PlanOrigin::Generic });
    }
    for cand in &list {
        if let Some(r) = run.try_candidate(state, cand, dest, 0, None) {
            return Some(r);
        }
    }
    None
}

/// The state of a body standing in `posture` at the root of `like`.
fn canonical_state(ctx: &RelateContext, cache: &mut ResolveCache, posture: &Posture, like: &PhysicalState, units: &mut u64) -> Option<PhysicalState> {
    let root = Placement { position: like.start.root.position, heading_deg: like.start.root.heading_deg };
    let (r, reasons) = realise_cached(ctx, cache, posture, &DestinationOverrides::default(), &root, units);
    if !reasons.is_empty() {
        return None;
    }
    let doc = crate::capture::state_of_realised(ctx, &r);
    let _ = RootFrame { origin: root.position, heading_deg: root.heading_deg };
    Some(capture(ctx, doc, crate::capture::StateOrigin::Posture { posture: posture.id.clone() }))
}

/// The state of a body standing in `posture` at the origin (the canonical start of coverage).
pub fn canonical_posture_state(ctx: &RelateContext, cache: &mut ResolveCache, posture: &Posture) -> Option<PhysicalState> {
    let like = PhysicalState {
        start: thrum_gen_motion::StartStateDoc {
            channels: BTreeMap::new(),
            rates: BTreeMap::new(),
            root: Placement { position: [0.0; 3], heading_deg: 0.0 },
            root_velocity: [0.0; 3],
            yaw_rate_deg: 0.0,
            supports: Vec::new(),
            gait: None,
            clocks: BTreeMap::new(),
        },
        measured: crate::measure::Measured {
            body_height: 0.0,
            body_height_len: 0.0,
            fore_aft_len: 0.0,
            lateral_len: 0.0,
            pitch_deg: 0.0,
            roll_deg: 0.0,
            supports: Vec::new(),
            rests: Vec::new(),
            speed: 0.0,
            yaw_rate_deg: 0.0,
            settling: 0.0,
            balance_margin_len: 0.0,
            control: BTreeMap::new(),
        },
        origin: crate::capture::StateOrigin::Pose {},
    };
    let mut u = 0;
    canonical_state(ctx, cache, posture, &like, &mut u)
}

// ------------------------------------------------------------------ binding a graph to a body

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostureBinding {
    pub id: String,
    pub realisable: bool,
    pub reasons: Vec<Reason>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelationshipBinding {
    pub id: String,
    /// The synthesis strategy the mechanism needs.
    pub strategy: String,
    pub available: bool,
    pub reasons: Vec<Reason>,
}

/// What a graph needs of a body and what the body gives (`graph.validate` with a creature).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphBinding {
    /// `exact`, `degraded` (only relationships are unavailable) or `invalid` (a posture cannot be realised).
    pub class: String,
    pub postures: Vec<PostureBinding>,
    pub relationships: Vec<RelationshipBinding>,
    pub missing: Vec<Reason>,
}

/// Bind every posture and relationship of the graph to the body.
pub fn check_graph(ctx: &RelateContext) -> GraphBinding {
    let root = Placement { position: [0.0; 3], heading_deg: 0.0 };
    let mut postures = Vec::new();
    let mut missing: Vec<Reason> = Vec::new();
    for p in &ctx.graph.postures {
        let a = realise_attempt(ctx, p, &DestinationOverrides::default(), &root);
        if !a.reasons.is_empty() {
            missing.extend(a.reasons.iter().cloned());
        }
        postures.push(PostureBinding { id: p.id.clone(), realisable: a.reasons.is_empty(), reasons: a.reasons });
    }
    let mut relationships = Vec::new();
    for r in &ctx.graph.relationships {
        let reasons = pre_check(ctx, None, r, None);
        let strategy = match &r.mechanism {
            Mechanism::Choreography { .. } => "supports",
            Mechanism::Continuous { .. } => "inertial",
            Mechanism::Authored { .. } => "authored",
            Mechanism::Compose {} => "compose",
        };
        relationships.push(RelationshipBinding { id: r.id.clone(), strategy: strategy.into(), available: reasons.is_empty(), reasons });
    }
    let class = if postures.iter().any(|p| !p.realisable) {
        "invalid"
    } else if relationships.iter().any(|r| !r.available) {
        "degraded"
    } else {
        "exact"
    };
    GraphBinding { class: class.into(), postures, relationships, missing }
}
