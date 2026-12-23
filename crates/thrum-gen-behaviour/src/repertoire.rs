//! Checking a repertoire against a body, ranking and selection with bridges (docs/performer.md
//! sections 6 and 12). Everything here is pure, ordered and tie-broken; nothing is drawn at
//! random.

use crate::templates::TemplateStore;
use crate::types::{intent_posture, motion_posture, Motion, Step, StepRole};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use thrum_gen_core::Diagnostic;
use thrum_gen_intent::{Intention, Posture, Reason};
use thrum_gen_motion::{template_beats, validate_repertoire_with, Capability, MotionTemplate, Precondition, Repertoire, Requirement, Slot};
use thrum_gen_rig::Articulation;

/// Bridges are searched to this many capabilities.
pub const BRIDGE_DEPTH: usize = 3;

/// The body slot's posture and motion: the six-value state space of bridges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BodyState {
    pub posture: Posture,
    pub motion: Motion,
}

impl BodyState {
    pub fn new(posture: Posture, motion: Motion) -> BodyState {
        BodyState { posture, motion }
    }
}

/// True when `pre` accepts `s`; an absent field accepts anything.
pub fn pre_holds(pre: &Precondition, s: BodyState) -> bool {
    pre.posture.as_ref().is_none_or(|list| list.contains(&motion_posture(s.posture))) && pre.motion.is_none_or(|m| m == s.motion)
}

/// The state after a capability's effects; an absent field leaves that part unchanged.
pub fn apply_effects(cap: &Capability, s: BodyState) -> BodyState {
    BodyState { posture: cap.effects.posture.map_or(s.posture, intent_posture), motion: cap.effects.motion.unwrap_or(s.motion) }
}

/// The number of constraints a capability declares: its `requires` entries plus the present
/// fields of `pre`.
pub fn specificity(cap: &Capability) -> usize {
    cap.requires.len() + usize::from(cap.pre.posture.is_some()) + usize::from(cap.pre.motion.is_some())
}

/// Capability indices in ranking order: priority descending, specificity descending, id
/// ascending (byte order).
pub fn rank(rep: &Repertoire) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rep.capabilities.len()).collect();
    order.sort_by(|&a, &b| {
        let (ca, cb) = (&rep.capabilities[a], &rep.capabilities[b]);
        cb.priority.cmp(&ca.priority).then(specificity(cb).cmp(&specificity(ca))).then(ca.id.as_bytes().cmp(cb.id.as_bytes()))
    });
    order
}

/// The requirements a template's performance declares in `binding.requires`.
pub fn template_requires(template: &MotionTemplate) -> Vec<Requirement> {
    template.performance.pointer("/binding/requires").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
}

/// Why `art` does not meet `r`, or `None`.
pub fn unmet(art: &Articulation, r: &Requirement) -> Option<String> {
    match r {
        Requirement::Control { id } => art.control(id).is_none().then(|| format!("the body has no control `{id}`")),
        Requirement::Role { role, min } => {
            let have = art.group(role).len() as u32;
            (have < *min).then(|| format!("needs {min} of `{role}`, the body has {have}"))
        }
    }
}

/// The first unmet requirement of a capability and its template, as a reason.
pub fn requirements_reason(cap: &Capability, template: Option<&MotionTemplate>, art: &Articulation) -> Option<Reason> {
    let from_template = template.map(template_requires).unwrap_or_default();
    cap.requires.iter().chain(from_template.iter()).find_map(|r| unmet(art, r)).map(|m| Reason::new(Some(&cap.id), "perform.requirements", m))
}

/// Check a repertoire against a body: the structural checks of `validate_repertoire` with file
/// templates resolved by their pinned hashes, phases in template order (`repertoire.beat`), and
/// `perform.degraded` (info) for every capability whose requirements or mask the body cannot
/// meet.
pub fn check_repertoire(rep: &Repertoire, templates: &TemplateStore, art: &Articulation) -> Vec<Diagnostic> {
    let mut out = validate_repertoire_with(rep, &|path, hash| templates.resolve(path, hash));
    for cap in &rep.capabilities {
        let template = templates.template_of(&cap.performance);
        if let Some(t) = template {
            let beats = template_beats(t);
            let order: Vec<Option<usize>> =
                cap.phases.entry.iter().chain(&cap.phases.hold).chain(&cap.phases.exit).map(|b| beats.iter().position(|x| x == b)).collect();
            if order.iter().flatten().collect::<Vec<_>>().windows(2).any(|w| w[1] < w[0]) {
                out.push(
                    Diagnostic::error("repertoire.beat", format!("the phases of `{}` are not in the order of the template's beats", cap.id))
                        .subject(cap.id.as_str()),
                );
            }
        }
        if let Some(r) = requirements_reason(cap, template, art) {
            out.push(Diagnostic::info("perform.degraded", format!("this body cannot perform `{}`: {}", cap.id, r.detail)).subject(cap.id.as_str()));
        }
        if cap.slot != Slot::Body {
            for p in &cap.mask {
                if thrum_gen_rig::match_channels(art, p).is_empty() {
                    out.push(
                        Diagnostic::info("perform.degraded", format!("mask pattern `{p}` of `{}` names no channel of this body", cap.id))
                            .subject(cap.id.as_str()),
                    );
                }
            }
        }
    }
    out
}

/// Breadth-first search over the six states from `from` to a state where `goal` holds, through
/// bridge capabilities (in ranking order, ignoring `serves`), at most [`BRIDGE_DEPTH`] deep.
/// `usable` says whether a bridge can be bound for the intention. Returns the bridge indices in
/// order; `Some(vec![])` when `goal` already holds.
pub fn bridge_search(rep: &Repertoire, from: BodyState, goal: &Precondition, usable: &mut dyn FnMut(usize) -> bool) -> Option<Vec<usize>> {
    if pre_holds(goal, from) {
        return Some(Vec::new());
    }
    let bridges: Vec<usize> = rank(rep).into_iter().filter(|&i| rep.capabilities[i].bridge && rep.capabilities[i].slot == Slot::Body).collect();
    let mut usable_cache: Vec<Option<bool>> = vec![None; rep.capabilities.len()];
    let mut visited = vec![from];
    let mut queue: VecDeque<(BodyState, Vec<usize>)> = VecDeque::from([(from, Vec::new())]);
    while let Some((state, path)) = queue.pop_front() {
        if path.len() >= BRIDGE_DEPTH {
            continue;
        }
        for &b in &bridges {
            let cap = &rep.capabilities[b];
            if !pre_holds(&cap.pre, state) {
                continue;
            }
            let ok = *usable_cache[b].get_or_insert_with(|| usable(b));
            if !ok {
                continue;
            }
            let next = apply_effects(cap, state);
            if visited.contains(&next) {
                continue;
            }
            visited.push(next);
            let mut p = path.clone();
            p.push(b);
            if pre_holds(goal, next) {
                return Some(p);
            }
            queue.push_back((next, p));
        }
    }
    None
}

/// One candidate judged on its own (docs/performer.md section 6): its steps (bridges, then the
/// candidate serving), or why it cannot serve.
fn judge(rep: &Repertoire, c: usize, state: BodyState, applicable: &mut dyn FnMut(usize) -> Result<(), Reason>) -> Result<Vec<Step>, Reason> {
    let cap = &rep.capabilities[c];
    applicable(c)?;
    if cap.slot != Slot::Body || pre_holds(&cap.pre, state) {
        return Ok(vec![Step { capability: c, role: StepRole::Serve }]);
    }
    let mut usable = |b: usize| applicable(b).is_ok();
    match bridge_search(rep, state, &cap.pre, &mut usable) {
        Some(path) => {
            let mut steps: Vec<Step> = path.into_iter().map(|b| Step { capability: b, role: StepRole::Bridge }).collect();
            steps.push(Step { capability: c, role: StepRole::Serve });
            Ok(steps)
        }
        None => Err(Reason::new(
            Some(&cap.id),
            "perform.precondition",
            format!("{:?}/{:?} does not meet the precondition and no bridge of at most {BRIDGE_DEPTH} reaches it", state.posture, state.motion),
        )),
    }
}

/// Selection (docs/performer.md section 6) with a caller's applicability check: `applicable(c)`
/// returns the reason a capability cannot be bound for the intention (requirements, binds,
/// targets, template binding), or `Ok`. Returns the steps, or every reason in ranking order.
pub fn select_with(
    rep: &Repertoire,
    intention: &Intention,
    state: BodyState,
    applicable: &mut dyn FnMut(usize) -> Result<(), Reason>,
) -> Result<Vec<Step>, Vec<Reason>> {
    let candidates: Vec<usize> = rank(rep).into_iter().filter(|&i| rep.capabilities[i].serves.contains(&intention.kind)).collect();
    if candidates.is_empty() {
        return Err(vec![Reason::new(None, "perform.unserved", format!("no capability serves `{}`", intention.kind))]);
    }
    let mut reasons = Vec::new();
    for c in candidates {
        match judge(rep, c, state, applicable) {
            Ok(steps) => return Ok(steps),
            Err(r) => reasons.push(r),
        }
    }
    Err(reasons)
}

/// What became of one capability in a selection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CandidateOutcome {
    /// It serves the intention, after these bridges (capability ids, in order).
    Chosen { bridges: Vec<String> },
    /// It could serve, but a candidate ranked before it was chosen.
    Outranked { by: String },
    /// It cannot serve the intention now: precondition, requirement, binding or target.
    Rejected { reason: Reason },
    /// It does not serve this intention's kind.
    NotServing {},
}

/// One capability of the repertoire as a selection saw it: its rank key and its outcome.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub capability: String,
    /// Position in the ranking (0 first).
    pub rank: usize,
    pub priority: i32,
    pub specificity: usize,
    pub slot: Slot,
    pub bridge: bool,
    pub outcome: CandidateOutcome,
}

/// Selection explained (for `perform.plan`): every capability of the repertoire in ranking
/// order with its rank key (priority, specificity, id) and what became of it. Candidates of the
/// intention's kind are each judged as [`select_with`] judges them, after the chosen one too, so
/// a lower-ranked capability that could have served is reported as `outranked`.
pub fn explain_selection(rep: &Repertoire, intention: &Intention, state: BodyState, applicable: &mut dyn FnMut(usize) -> Result<(), Reason>) -> Vec<Candidate> {
    let mut chosen: Option<String> = None;
    let mut out = Vec::new();
    for (k, c) in rank(rep).into_iter().enumerate() {
        let cap = &rep.capabilities[c];
        let outcome = if !cap.serves.contains(&intention.kind) {
            CandidateOutcome::NotServing {}
        } else {
            match judge(rep, c, state, applicable) {
                Ok(steps) => match &chosen {
                    Some(by) => CandidateOutcome::Outranked { by: by.clone() },
                    None => {
                        chosen = Some(cap.id.clone());
                        let bridges = steps.iter().filter(|s| s.role == StepRole::Bridge).map(|s| rep.capabilities[s.capability].id.clone()).collect();
                        CandidateOutcome::Chosen { bridges }
                    }
                },
                Err(reason) => CandidateOutcome::Rejected { reason },
            }
        };
        out.push(Candidate {
            capability: cap.id.clone(),
            rank: k,
            priority: cap.priority,
            specificity: specificity(cap),
            slot: cap.slot,
            bridge: cap.bridge,
            outcome,
        });
    }
    out
}

/// [`explain_selection`] with the applicability checks of [`select`].
pub fn explain(
    rep: &Repertoire,
    templates: &TemplateStore,
    intention: &Intention,
    state: BodyState,
    art: &Articulation,
    scene: &thrum_gen_motion::Scene,
) -> Vec<Candidate> {
    explain_selection(rep, intention, state, &mut |c| applicable_without_compile(rep, templates, intention, art, scene, c))
}

/// The applicability checks that need no compile: requirements of the capability and its
/// template against the body, and binds that need a target the intention lacks or the scene
/// cannot resolve.
fn applicable_without_compile(
    rep: &Repertoire,
    templates: &TemplateStore,
    intention: &Intention,
    art: &Articulation,
    scene: &thrum_gen_motion::Scene,
    c: usize,
) -> Result<(), Reason> {
    let cap = &rep.capabilities[c];
    let template = templates.template_of(&cap.performance);
    if let Some(r) = requirements_reason(cap, template, art) {
        return Err(r);
    }
    if crate::bind::needs_target(cap) {
        let t = intention
            .target
            .as_ref()
            .ok_or_else(|| Reason::new(Some(&cap.id), "perform.bind_target", format!("`{}` has no target and `{}` binds one", intention.id, cap.id)))?;
        if let thrum_gen_intent::IntentionTarget::Scene { name } = t {
            if scene.target(name).is_none() {
                return Err(Reason::new(Some(&cap.id), "perform.target_unknown", format!("the scene has no target `{name}`")));
            }
        }
    }
    Ok(())
}

/// Selection with the applicability checks that need no compile: requirements of the
/// capability and its template against the body, and binds that need a target the intention
/// lacks or the scene cannot resolve.
#[allow(clippy::result_large_err)] // the contract's signature: `Unserved` is data, not an error
pub fn select(
    rep: &Repertoire,
    templates: &TemplateStore,
    intention: &Intention,
    state: BodyState,
    art: &Articulation,
    scene: &thrum_gen_motion::Scene,
) -> Result<Vec<Step>, crate::types::Unserved> {
    let mut applicable = |c: usize| applicable_without_compile(rep, templates, intention, art, scene, c);
    select_with(rep, intention, state, &mut applicable).map_err(|reasons| crate::types::Unserved { intention: intention.clone(), reasons })
}
