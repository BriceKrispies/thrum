//! The `Performer` (docs/performer.md section 10): construction, `intend` with selection,
//! bridges, binding, amends and queues, and the read-only accessors. The tick loop is in
//! `run.rs`.

use crate::bind::{bind, BindContext};
use crate::cache::{CacheStats, CompileCache};
use crate::events::EventLog;
use crate::followers::Followers;
use crate::instance::{yaw_of, Instance, Phase};
use crate::repertoire::{apply_effects, check_repertoire, requirements_reason, select_with, BodyState};
use crate::slots::Injected;
use crate::style::{combine_authored, performer_style, quantise_style, STYLE_MANNER_KEYS};
use crate::templates::TemplateStore;
use crate::transition::{capture_start, quantise_start};
use crate::types::*;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use thrum_gen_core::{has_errors, AnatomyGraph, ContentHash, Diagnostic, OntogenError, Result, RigData, Severity};
use thrum_gen_intent::{Intention, Percept, Preempt, Reason, SceneFact};
use thrum_gen_motion::{instantiate, Capability, MotionTemplate, Performance, Repertoire, Scene, Slot, Style};
use thrum_gen_perform::{CompiledPerformance, Frame, Subject};
use thrum_gen_rig::Articulation;

pub(crate) const BODY: usize = 0;
pub(crate) const SLOTS: [Slot; 4] = [Slot::Body, Slot::Attention, Slot::Expression, Slot::Reflex];

pub(crate) fn slot_index(s: Slot) -> usize {
    match s {
        Slot::Body => 0,
        Slot::Attention => 1,
        Slot::Expression => 2,
        Slot::Reflex => 3,
    }
}

/// One planned step: capability index, role, variant.
pub(crate) type PlannedStep = (usize, StepRole, Option<usize>);

/// The intention a slot is performing.
#[derive(Clone, Debug)]
pub(crate) struct Running {
    pub intention: Intention,
    pub plan: Plan,
    pub steps: Vec<PlannedStep>,
    pub step: usize,
    pub inst: Instance,
    pub auto: bool,
    pub hard: bool,
    /// Ticks into the fade-in of a non-body instance that started in an empty slot.
    pub fade_in: Option<(u32, u32)>,
}

/// An instance being blended out.
#[derive(Clone, Debug)]
pub(crate) struct Outgoing {
    pub inst: Instance,
    pub k: u32,
    pub n: u32,
    /// A re-plan of the same capability (a live target moved, or an amend): only the root
    /// trajectories are blended; the control state and goals are the new plan's, which starts
    /// from the old one's velocity and gait clocks.
    pub root_only: bool,
    /// The clock of the same instance before its hold wrapped back to the hold's start: the
    /// control state cross-fades over the wrap, so a hold whose ends differ does not jump.
    pub looping: bool,
}

/// An adopted or scheduled intention waiting for its slot.
#[derive(Clone, Debug)]
pub(crate) struct Pending {
    pub intention: Intention,
    pub plan: Plan,
    pub steps: Vec<PlannedStep>,
    pub adopt_tick: u64,
    pub auto: bool,
    /// An amend of the running intention resumes at this beat.
    pub resume: Option<String>,
    /// The exit rule applied to the running instance once its leave began.
    pub leaving: Option<thrum_gen_motion::ExitMode>,
    pub issues: Vec<Reason>,
}

#[derive(Clone, Debug)]
pub(crate) struct SlotState {
    pub slot: Slot,
    pub current: Option<Running>,
    pub outgoing: Option<Outgoing>,
    pub pending: Option<Pending>,
    pub queue: VecDeque<Intention>,
    /// Body only: the instance whose last pose holds while nothing runs.
    pub frozen: Option<Instance>,
}

/// What a slot is doing, for tracing and the observatory.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotView {
    pub intention: String,
    pub capability: String,
    pub phase: PhaseKind,
    /// Seconds into the instance's compiled performance.
    pub local_time: f32,
    /// The intention is the performer's default intention.
    pub auto: bool,
}

/// The performer: from intentions to frames, for one body.
pub struct Performer {
    pub(crate) graph: AnatomyGraph,
    pub(crate) rig: RigData,
    pub(crate) art: Articulation,
    pub(crate) personality: Personality,
    pub(crate) rep: Repertoire,
    pub(crate) templates: TemplateStore,
    pub(crate) scene: Scene,
    pub(crate) config: PerformerConfig,
    pub(crate) condition: Condition,
    pub(crate) detail: Detail,
    pub(crate) hashes: Vec<ContentHash>,
    pub(crate) clock: u64,
    pub(crate) acc: u64,
    pub(crate) state: PerformerState,
    pub(crate) slots: Vec<SlotState>,
    pub(crate) cache: CompileCache<Arc<CompiledPerformance>>,
    pub(crate) followers: Followers,
    pub(crate) injected: Vec<Injected>,
    pub(crate) live: BTreeMap<String, [f32; 3]>,
    pub(crate) frame: Frame,
    pub(crate) prev: Frame,
    pub(crate) events: EventLog,
    pub(crate) auto_n: u64,
    pub(crate) default_blocked: bool,
    pub(crate) plan_slot: usize,
    pub(crate) findings: Vec<Diagnostic>,
    /// The rest pose, held before any intention and whenever the body slot is empty.
    pub(crate) rest: Instance,
}

/// A stable 64-bit FNV-1a hash.
pub(crate) fn fnv64(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.iter() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The variant of a capability for an intention: a stable hash of (creature seed, intention id)
/// on the cumulative normalised weights, in declaration order.
pub fn choose_variant(cap: &Capability, seed: u64, intention_id: &str) -> Option<usize> {
    if cap.variants.is_empty() {
        return None;
    }
    let total: f64 = cap.variants.iter().map(|v| f64::from(v.weight.max(0.0))).sum();
    if total.is_nan() || total <= 0.0 {
        return None;
    }
    let h = fnv64(&[&seed.to_le_bytes(), intention_id.as_bytes()]);
    let u = (h >> 11) as f64 / (1u64 << 53) as f64 * total;
    let mut acc = 0.0;
    let mut last = None;
    for (i, v) in cap.variants.iter().enumerate() {
        let w = f64::from(v.weight.max(0.0));
        if w <= 0.0 {
            continue;
        }
        acc += w;
        last = Some(i);
        if u < acc {
            return Some(i);
        }
    }
    last
}

/// The authored style of a template's performance.
pub(crate) fn authored_style(t: &MotionTemplate) -> Style {
    t.performance.get("style").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
}

fn rest_performance(scene: &Scene, initial: &PerformerState) -> Result<Performance> {
    let scene_value = serde_json::to_value(scene).map_err(|e| OntogenError::new("perform.compile", e.to_string()))?;
    let v = serde_json::json!({
        "id": "performer-rest", "name": "rest",
        "intent": { "brief": "the pose held before any intention", "qualities": {}, "must_read": [] },
        "timing": { "beats": [ { "id": "rest", "label": "rest", "duration": { "kind": "fixed", "seconds": 1 }, "purpose": "" } ], "looping": false },
        "layers": [],
        "constraints": [ { "id": "feet", "spec": { "kind": "plant", "effector": "@supports", "at": { "kind": "current" } },
                           "span": { "from": { "beat": "rest", "at": 0 }, "to": { "beat": "rest", "at": 1 } },
                           "blend_in": 0, "blend_out": 0, "weight": 1, "tolerance": 0.004 } ],
        "dynamics": [],
        "style": { "id": "neutral", "values": {}, "notes": "" },
        "policies": { "limits": [], "exceptions": [] },
        "scene": scene_value,
        "start": { "position": initial.position, "heading_deg": initial.heading },
        "binding": { "requires": [] },
        "seed": 0
    });
    thrum_gen_motion::from_value(v)
}

fn rest_capability() -> Capability {
    Capability {
        id: "performer.rest".into(),
        serves: Vec::new(),
        slot: Slot::Body,
        mask: Vec::new(),
        bridge: false,
        performance: thrum_gen_motion::PerformanceRef::File { path: String::new(), hash: String::new() },
        variants: Vec::new(),
        binds: Vec::new(),
        requires: Vec::new(),
        pre: Default::default(),
        effects: Default::default(),
        interrupt: thrum_gen_motion::Interrupt { at: thrum_gen_motion::InterruptAt::Always {}, exit: thrum_gen_motion::ExitMode::Skip {} },
        phases: thrum_gen_motion::Phases { entry: Vec::new(), hold: Vec::new(), exit: Vec::new(), until: None },
        reached: thrum_gen_motion::ReachedWhen::Immediately {},
        protect: false,
        max_latency: None,
        priority: 0,
        blend_in: None,
        notes: String::new(),
    }
}

/// What a planning attempt produced.
pub(crate) struct Planned {
    pub steps: Vec<PlannedStep>,
    pub plan: Plan,
    pub issues: Vec<Reason>,
}

impl Performer {
    /// A performer for one body. `check_repertoire` runs first; error findings fail with
    /// `perform.repertoire`, info findings (capabilities this body cannot perform) are kept in
    /// [`Performer::findings`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        subject: Subject<'_>,
        personality: &Personality,
        repertoire: &Repertoire,
        templates: &TemplateStore,
        scene: &Scene,
        initial: PerformerState,
        config: PerformerConfig,
    ) -> Result<Performer> {
        let findings = check_repertoire(repertoire, templates, subject.articulation);
        if has_errors(&findings) {
            let first = findings.iter().find(|d| d.severity == Severity::Error).map(|d| format!("[{}] {}", d.code, d.message)).unwrap_or_default();
            return Err(OntogenError::new("perform.repertoire", format!("repertoire `{}` has errors: {first}", repertoire.id))
                .subject(repertoire.id.as_str())
                .with_diagnostics(findings));
        }
        if let Some(d) = config.default_intention.as_ref() {
            d.validate()?;
        }
        let mut hashes = Vec::with_capacity(repertoire.capabilities.len());
        for cap in &repertoire.capabilities {
            let t = templates.template_of(&cap.performance);
            hashes.push(thrum_gen_motion::content_hash(&(cap, t))?);
        }
        let rest = rest_performance(scene, &initial)?;
        let cp = thrum_gen_perform::compile(&rest, &subject, &thrum_gen_perform::CompileOptions::default())
            .map_err(|e| OntogenError::new("perform.compile", format!("the rest pose does not compile: {}", e.message)).with_diagnostics(e.diagnostics))?;
        let data = CapabilityInstance {
            capability: "performer.rest".into(),
            capability_hash: ContentHash::default(),
            slot: Slot::Body,
            role: StepRole::Serve,
            variant: None,
            params: BTreeMap::new(),
            targets: BTreeMap::new(),
            style: Style::default(),
            blend_in: 0.0,
            start: thrum_gen_locomotion::StartState::at_rest(rest.start.clone()),
        };
        let mut frozen = Instance::new(usize::MAX, &rest_capability(), Intention::new("performer.rest", "rest"), data, rest, Arc::new(cp));
        frozen.phase = Phase::Done;
        let slots = SLOTS.iter().map(|&slot| SlotState { slot, current: None, outgoing: None, pending: None, queue: VecDeque::new(), frozen: None }).collect();
        let detail = config.detail;
        let mut p = Performer {
            graph: subject.graph.clone(),
            rig: subject.rig.clone(),
            art: subject.articulation.clone(),
            personality: personality.clone(),
            rep: repertoire.clone(),
            templates: templates.clone(),
            scene: scene.clone(),
            cache: CompileCache::new(config.cache_bytes),
            config,
            condition: Condition::default(),
            detail,
            hashes,
            clock: 0,
            acc: 0,
            state: PerformerState { current: None, ..initial },
            slots,
            followers: Followers::new(),
            injected: Vec::new(),
            live: BTreeMap::new(),
            frame: Frame {
                time: 0.0,
                root: thrum_gen_core::Transform::IDENTITY,
                pose: thrum_gen_core::Pose { locals: Vec::new(), morphs: BTreeMap::new() },
                channels: Vec::new(),
                contacts: Vec::new(),
                notes: Vec::new(),
            },
            prev: Frame {
                time: 0.0,
                root: thrum_gen_core::Transform::IDENTITY,
                pose: thrum_gen_core::Pose { locals: Vec::new(), morphs: BTreeMap::new() },
                channels: Vec::new(),
                contacts: Vec::new(),
                notes: Vec::new(),
            },
            events: EventLog::default(),
            auto_n: 0,
            default_blocked: false,
            plan_slot: BODY,
            findings: findings.into_iter().filter(|d| d.severity != Severity::Error).collect(),
            rest: frozen.clone(),
        };
        p.slots[BODY].frozen = Some(frozen);
        p.compose_and_solve();
        p.prev = p.frame.clone();
        p.update_state();
        if initial.posture != thrum_gen_intent::Posture::Standing {
            p.adopt_initial_posture(initial.posture)?;
        }
        Ok(p)
    }

    pub(crate) fn subject(&self) -> Subject<'_> {
        Subject { graph: &self.graph, rig: &self.rig, articulation: &self.art }
    }

    /// The compiled performance driving the body now.
    pub(crate) fn body_cp(&self) -> Arc<CompiledPerformance> {
        let s = &self.slots[BODY];
        match (&s.current, &s.frozen) {
            (Some(r), _) => r.inst.cp.clone(),
            (None, Some(f)) => f.cp.clone(),
            (None, None) => match &s.outgoing {
                Some(o) => o.inst.cp.clone(),
                None => self.rest.cp.clone(),
            },
        }
    }

    /// The body state a new intention is planned against: the current state with the effects of
    /// the running body plan's remaining steps and of the pending body plan applied.
    pub(crate) fn predicted(&self) -> BodyState {
        let mut s = BodyState::new(self.state.posture, self.state.motion);
        let slot = &self.slots[BODY];
        if let Some(r) = &slot.current {
            for (i, (c, _, _)) in r.steps.iter().enumerate().skip(r.step) {
                if i == r.step && r.inst.settled {
                    continue;
                }
                s = apply_effects(&self.rep.capabilities[*c], s);
            }
        }
        if let Some(p) = &slot.pending {
            for (c, _, _) in &p.steps {
                s = apply_effects(&self.rep.capabilities[*c], s);
            }
        }
        s
    }

    pub(crate) fn bind_context(&self) -> BindContext<'_> {
        BindContext {
            scene: &self.scene,
            live: &self.live,
            root: self.state.position,
            heading_deg: self.state.heading,
            reference_length: self.art.reference_length,
        }
    }

    pub(crate) fn template_for(&self, cap: usize, variant: Option<usize>) -> Option<&MotionTemplate> {
        let c = &self.rep.capabilities[cap];
        match variant.and_then(|v| c.variants.get(v)) {
            Some(v) => self.templates.template_of(&v.performance),
            None => self.templates.template_of(&c.performance),
        }
    }

    /// Whether capability `c` can serve `i` now: requirements against the body, binding and
    /// instantiation of its template.
    fn applicable(&self, i: &Intention, ctx: &BindContext, c: usize) -> std::result::Result<(), Reason> {
        let cap = &self.rep.capabilities[c];
        let template = self.templates.template_of(&cap.performance);
        if let Some(r) = requirements_reason(cap, template, &self.art) {
            return Err(r);
        }
        let template = template.ok_or_else(|| Reason::new(Some(&cap.id), "perform.binding", "the capability's template does not resolve".to_string()))?;
        let bound = bind(cap, template, i, ctx)?;
        instantiate(template, &bound.params, &bound.scene_targets)
            .map_err(|e| Reason::new(Some(&cap.id), "perform.binding", format!("[{}] {}", e.code, e.message)))?;
        Ok(())
    }

    /// Selection explained for `i` against the predicted state (for `perform.plan`): every
    /// capability in ranking order with its rank key and why it was or was not chosen. Nothing
    /// is scheduled.
    pub fn explain_selection(&self, i: &Intention) -> Vec<crate::repertoire::Candidate> {
        let ctx = self.bind_context();
        crate::repertoire::explain_selection(&self.rep, i, self.predicted(), &mut |c| self.applicable(i, &ctx, c))
    }

    /// Selection, bridges and binding for `i` against `state` (docs/performer.md section 6).
    pub(crate) fn plan_intention(&self, i: &Intention, state: BodyState) -> std::result::Result<Planned, Vec<Reason>> {
        let ctx = self.bind_context();
        let mut applicable = |c: usize| self.applicable(i, &ctx, c);
        let steps = select_with(&self.rep, i, state, &mut applicable)?;
        let mut planned: Vec<PlannedStep> = Vec::new();
        let mut instances = Vec::new();
        let mut issues = Vec::new();
        let start = quantise_start(&self.capture_start_now(), &self.scene, self.art.reference_length);
        let mut s = state;
        for step in &steps {
            let cap = &self.rep.capabilities[step.capability];
            let variant = if step.role == StepRole::Serve { choose_variant(cap, self.config.seed, &i.id) } else { None };
            let template = self.template_for(step.capability, variant).or_else(|| self.templates.template_of(&cap.performance));
            let (variant, template) = match template {
                Some(t) => (variant, t),
                None => return Err(vec![Reason::new(Some(&cap.id), "perform.binding", "the capability's template does not resolve".to_string())]),
            };
            let bound = bind(cap, template, i, &ctx).map_err(|r| vec![r])?;
            if step.role == StepRole::Serve {
                for key in i.manner.keys() {
                    if !bound.manner_read.contains(key) && !STYLE_MANNER_KEYS.contains(&key.as_str()) {
                        issues.push(Reason::new(Some(&cap.id), "perform.manner_ignored", format!("manner `{key}` is read by no bind and no style rule")));
                    }
                }
                if self.detail == Detail::Reduced && cap.slot != Slot::Body {
                    issues.push(Reason::new(Some(&cap.id), "perform.detail", "the slot is not evaluated at reduced detail".to_string()));
                }
            }
            let style = quantise_style(&combine_authored(&authored_style(template), &performer_style(&self.personality, &self.condition, &i.manner)));
            instances.push(CapabilityInstance {
                capability: cap.id.clone(),
                capability_hash: self.capability_hash(step.capability, variant),
                slot: cap.slot,
                role: step.role,
                variant,
                params: bound.params,
                targets: bound.targets,
                style,
                blend_in: cap.blend_in.unwrap_or(self.rep.defaults.blend_in),
                start: start.clone(),
            });
            planned.push((step.capability, step.role, variant));
            s = apply_effects(cap, s);
        }
        let plan = Plan {
            intention: i.id.clone(),
            steps: instances,
            predicted: PerformerStateSummary { posture: s.posture, motion: s.motion },
            adopt_tick: self.clock + u64::from(self.config.adopt_lead_ticks),
            transitions: Vec::new(),
        };
        Ok(Planned { steps: planned, plan, issues })
    }

    pub(crate) fn capability_hash(&self, cap: usize, variant: Option<usize>) -> ContentHash {
        match variant {
            None => self.hashes.get(cap).cloned().unwrap_or_default(),
            Some(_) => {
                let c = &self.rep.capabilities[cap];
                thrum_gen_motion::content_hash(&(c, self.template_for(cap, variant))).unwrap_or_default()
            }
        }
    }

    /// Start in a posture other than standing: the body holds the settled pose of the first
    /// capability (in ranking order) whose effect is that posture and that this body can
    /// perform, at the start of its hold (else at its end), placed at the initial root. With no
    /// such capability: `perform.posture_unavailable`.
    fn adopt_initial_posture(&mut self, posture: thrum_gen_intent::Posture) -> Result<()> {
        let found = crate::repertoire::rank(&self.rep).into_iter().find(|&c| {
            let cap = &self.rep.capabilities[c];
            cap.slot == Slot::Body
                && cap.effects.posture.is_some_and(|p| intent_posture(p) == posture)
                && requirements_reason(cap, self.templates.template_of(&cap.performance), &self.art).is_none()
        });
        let Some(c) = found else {
            return Err(OntogenError::new(
                "perform.posture_unavailable",
                format!("no capability of repertoire `{}` leaves this body {posture:?}", self.rep.id),
            )
            .subject(self.rep.id.as_str())
            .hint("start standing, or add a capability whose effects set that posture"));
        };
        let cap = &self.rep.capabilities[c];
        let kind = cap.serves.first().cloned().unwrap_or_else(|| "rest".to_string());
        // A target two reference lengths ahead, for a capability that binds one.
        let l = self.art.reference_length.max(1e-3);
        let h = self.state.heading.to_radians();
        let ahead = [self.state.position[0] + 2.0 * l * h.sin(), self.state.position[1], self.state.position[2] + 2.0 * l * h.cos()];
        let intention = Intention::new("performer.initial", kind).with_target(thrum_gen_intent::IntentionTarget::point(ahead));
        let mut inst = self.start_step(BODY, &intention, (c, StepRole::Serve, None), None, None, false)?;
        let settled = inst.times.hold.map_or(inst.times.total, |(hs, _)| hs);
        inst.jump_to(settled);
        inst.prev_local = inst.local;
        inst.phase = Phase::Done;
        inst.settled = true;
        self.slots[BODY].frozen = Some(inst);
        self.injected.clear();
        self.followers.reset();
        self.compose_and_solve();
        self.prev = self.frame.clone();
        self.injected.clear();
        self.update_state();
        self.state.posture = posture;
        Ok(())
    }

    /// The start state of the body at this moment.
    pub(crate) fn capture_start_now(&self) -> thrum_gen_locomotion::StartState {
        let cp = self.body_cp();
        let body = self.slots[BODY].current.as_ref().map(|r| &r.inst);
        capture_start(&self.frame, Some(&self.prev), body, &cp, &self.art, &self.scene)
    }

    /// Plan an intention and schedule it (docs/performer.md section 10). An intention equal to
    /// the current or pending one is a duplicate; the same id and kind with a changed target or
    /// manner amends it; the same id with another kind is `perform.id_reuse`.
    pub fn intend(&mut self, i: Intention) -> Result<Intended> {
        i.validate()?;
        self.intend_internal(i, false)
    }

    pub(crate) fn intend_internal(&mut self, i: Intention, auto: bool) -> Result<Intended> {
        // Identity: duplicates, amends and reuse.
        let mut amend: Option<(usize, u8)> = None;
        for (si, s) in self.slots.iter().enumerate() {
            let known =
                [s.current.as_ref().filter(|r| !r.auto).map(|r| (&r.intention, 0u8)), s.pending.as_ref().filter(|p| !p.auto).map(|p| (&p.intention, 1u8))];
            for (k, w) in known.into_iter().flatten().chain(s.queue.iter().map(|q| (q, 2u8))) {
                if k.id != i.id {
                    continue;
                }
                if k.kind != i.kind {
                    return Err(OntogenError::new("perform.id_reuse", format!("intention `{}` was `{}` and is now `{}`", i.id, k.kind, i.kind))
                        .subject(i.id.as_str())
                        .hint("give a new intention a new id"));
                }
                if *k == i || (k.target == i.target && k.manner == i.manner) {
                    return Ok(Intended::Duplicate);
                }
                amend = Some((si, w));
            }
        }
        let planned = match self.plan_intention(&i, self.predicted()) {
            Ok(p) => p,
            Err(reasons) => {
                if !auto {
                    self.events.unserved(&i.id, reasons.clone());
                } else {
                    self.default_blocked = true;
                }
                return Ok(Intended::Unserved(Unserved { intention: i, reasons }));
            }
        };
        if let Some((si, where_)) = amend {
            return Ok(self.amend(si, where_, i, planned));
        }
        let slot = planned.plan.steps.last().map_or(BODY, |s| slot_index(s.slot));
        let busy = self.slots[slot].current.as_ref().is_some_and(|r| !r.auto) || self.slots[slot].pending.is_some();
        if i.preempt == Preempt::None && busy && !auto {
            self.slots[slot].queue.push_back(i);
            self.plan_slot = slot;
            return Ok(Intended::Planned(planned.plan));
        }
        if let Some(old) = self.slots[slot].pending.take() {
            if !old.auto {
                self.events.interrupted(&old.intention.id, &i.id, thrum_gen_intent::ExitMode::Skip {});
            }
        }
        let plan = planned.plan.clone();
        self.slots[slot].pending = Some(Pending {
            intention: i,
            plan: planned.plan,
            steps: planned.steps,
            adopt_tick: plan.adopt_tick,
            auto,
            resume: None,
            leaving: None,
            issues: planned.issues,
        });
        self.plan_slot = slot;
        Ok(Intended::Planned(plan))
    }

    /// An amend: re-plan from the current state without restarting completed phases.
    fn amend(&mut self, si: usize, where_: u8, i: Intention, planned: Planned) -> Intended {
        let new_slot = planned.plan.steps.last().map_or(BODY, |s| slot_index(s.slot));
        match where_ {
            2 => {
                if let Some(q) = self.slots[si].queue.iter_mut().find(|q| q.id == i.id) {
                    *q = i;
                }
                Intended::Amended(planned.plan)
            }
            1 => {
                if let Some(p) = self.slots[si].pending.as_mut() {
                    p.intention = i;
                    p.plan = planned.plan.clone();
                    p.steps = planned.steps;
                    p.issues = planned.issues;
                }
                Intended::Amended(planned.plan)
            }
            _ => {
                let Some(run) = self.slots[si].current.as_mut() else { return Intended::Amended(planned.plan) };
                let serve = planned.steps.last().copied();
                let running_serve = run.steps.get(run.step).filter(|s| s.1 == StepRole::Serve).copied();
                match (serve, running_serve) {
                    (Some(new), Some(old)) if new.0 == old.0 && new_slot == si => {
                        // Same capability: resume at the beat in progress.
                        let beat = run.inst.times.beat_at(run.inst.local).map(|b| b.0.clone());
                        let beat = match run.inst.phase {
                            Phase::Holding => run.inst.times.hold_beats.first().cloned().or(beat),
                            _ => beat,
                        };
                        let mut plan = planned.plan.clone();
                        plan.steps = plan.steps.split_off(plan.steps.len() - 1);
                        self.slots[si].pending = Some(Pending {
                            intention: i,
                            plan: plan.clone(),
                            steps: vec![new],
                            adopt_tick: plan.adopt_tick,
                            auto: false,
                            resume: beat,
                            leaving: None,
                            issues: planned.issues,
                        });
                        self.plan_slot = si;
                        Intended::Amended(plan)
                    }
                    (Some(_), None) if new_slot == si => {
                        // A bridge is running: the serving step binds the amended intention when it starts.
                        run.intention = i;
                        let keep = run.step + 1;
                        let done: Vec<PlannedStep> = run.steps[..keep].to_vec();
                        let rest: Vec<PlannedStep> = planned.steps.into_iter().filter(|s| s.1 == StepRole::Serve).collect();
                        run.steps = done.into_iter().chain(rest).collect();
                        Intended::Amended(planned.plan)
                    }
                    _ => {
                        // Another capability: it replaces the running one under its own pre-emption.
                        let plan = planned.plan.clone();
                        self.slots[new_slot].pending = Some(Pending {
                            intention: i,
                            plan: planned.plan,
                            steps: planned.steps,
                            adopt_tick: plan.adopt_tick,
                            auto: false,
                            resume: None,
                            leaving: None,
                            issues: planned.issues,
                        });
                        self.plan_slot = new_slot;
                        Intended::Amended(plan)
                    }
                }
            }
        }
    }

    /// The style of the next instantiated instance.
    pub fn set_condition(&mut self, c: Condition) {
        self.condition = c;
    }

    /// Switch the level of detail; returning to full resets the follower bank to the kinematic
    /// pose.
    pub fn set_detail(&mut self, d: Detail) {
        if d == Detail::Full && self.detail == Detail::Reduced {
            self.followers.reset();
        }
        self.detail = d;
    }

    pub fn detail(&self) -> Detail {
        self.detail
    }

    /// The percept of the state and of the events since the previous call.
    pub fn percept(&mut self, facts: Vec<SceneFact>) -> Percept {
        let current = self.slots[BODY].current.as_ref().filter(|r| !r.auto).map(|r| r.intention.id.clone());
        Percept {
            tick: self.clock,
            position: self.state.position,
            heading: self.state.heading,
            posture: self.state.posture,
            moving: self.state.motion == Motion::Moving,
            current,
            events: self.events.take_percept(),
            facts,
        }
    }

    pub fn state(&self) -> &PerformerState {
        &self.state
    }

    /// The tick.
    pub fn clock(&self) -> u64 {
        self.clock
    }

    /// The pending plan of the slot planned last, else its current one.
    pub fn plan(&self) -> Option<&Plan> {
        let s = &self.slots[self.plan_slot];
        s.pending.as_ref().map(|p| &p.plan).or(s.current.as_ref().map(|r| &r.plan))
    }

    /// What a slot is performing.
    pub fn slot_view(&self, slot: Slot) -> Option<SlotView> {
        let s = &self.slots[slot_index(slot)];
        s.current.as_ref().map(|r| SlotView {
            intention: r.intention.id.clone(),
            capability: self.rep.capabilities[r.inst.cap].id.clone(),
            phase: if s.outgoing.as_ref().is_some_and(|o| !o.looping) && slot == Slot::Body { PhaseKind::Transition } else { r.inst.phase_kind() },
            local_time: r.inst.local,
            auto: r.auto,
        })
    }

    /// The latest stepped frame.
    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    pub fn cache_stats(&self) -> CacheStats {
        self.cache.stats()
    }

    /// Info findings of `check_repertoire` (capabilities this body cannot perform).
    pub fn findings(&self) -> &[Diagnostic] {
        &self.findings
    }

    pub fn repertoire(&self) -> &Repertoire {
        &self.rep
    }

    /// The heading of the latest frame, degrees.
    pub(crate) fn frame_heading(&self) -> f32 {
        yaw_of(self.frame.root.rotation).to_degrees()
    }
}
