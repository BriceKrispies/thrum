//! The tick loop of the performer (docs/performer.md sections 7, 8 and 9): the fixed-point clock,
//! adoption and leave ticks, phase logic, transitions, slot composition, the single solve, the
//! follower bank, reached conditions and events.

use crate::bind::{bind, target_position, target_radius, BindContext};
use crate::followers::FollowerInput;
use crate::instance::{yaw_of, Instance, Phase, EPS};
use crate::performer::{authored_style, Outgoing, Pending, Performer, PlannedStep, Running, BODY};
use crate::slots::{apply_live, compose, planting, Injected, Overlay, RELEASE_TICKS};
use crate::style::{combine_authored, performer_style, quantise_style};
use crate::transition::{capture_start, quantise_start, quintic, transition_ticks};
use crate::types::*;
use glam::{Quat, Vec3};
use std::sync::Arc;
use thrum_gen_core::{OntogenError, Pose, Result, Transform};
use thrum_gen_intent::{Intention, Preempt, Reason};
use thrum_gen_locomotion::StartState;
use thrum_gen_motion::{instantiate, ExitMode, InterruptAt, Placement, ReachedWhen, Style};
use thrum_gen_perform::{compile, sample_channels, solve_with, ChannelId, CompileOptions, ContactPhase, Frame, SolveWith, SIM_DT, SIM_RATE};

/// Reference lengths a planted support may end from its solver target before the plant counts
/// as not held.
pub const PLANT_HOLD_LEN: f32 = 0.05;

/// Seconds of the cross-fade over a hold's loop wrap.
pub const LOOP_BLEND_S: f32 = 0.2;

/// One step in the fixed-point accumulator.
const STEP_UNITS: u64 = 1 << 32;

fn mix_seed(a: u64, b: u64) -> u64 {
    crate::performer::fnv64(&[&a.to_le_bytes(), &b.to_le_bytes()]) & ((1u64 << 53) - 1)
}

/// The exit rule hard pre-emption applies: `play` becomes `shorten(0.5)`.
fn hard_rule(e: &ExitMode) -> ExitMode {
    match e {
        ExitMode::Play {} => ExitMode::Shorten { factor: 0.5 },
        other => other.clone(),
    }
}

/// True when the instance is at one of its interrupt points (docs/performer.md section 9).
fn interrupt_point(at: &InterruptAt, inst: &Instance) -> bool {
    match at {
        InterruptAt::Always {} => true,
        InterruptAt::Never {} => false,
        InterruptAt::FromBeat { beat } => {
            let Some((ks, _)) = inst.times.beat(beat) else { return false };
            if inst.phase == Phase::Holding {
                return inst.times.hold.is_some_and(|(hs, _)| hs >= ks - EPS);
            }
            let (a, b) = (inst.prev_local, inst.local);
            if (a < ks - EPS && b >= ks - EPS) || (b - ks).abs() <= EPS {
                return true;
            }
            let k = inst.times.beats.iter().position(|x| x.0 == *beat).unwrap_or(usize::MAX);
            inst.times.beats.iter().skip(k).any(|(_, _, end)| a < end - EPS && b >= end - EPS)
        }
    }
}

/// Begin leaving: the exit rule applied at the leave tick. Returns whether the clock jumped.
fn apply_leave(inst: &mut Instance, rule: &ExitMode, cut: Option<u64>) -> bool {
    let mut jumped = false;
    match rule {
        ExitMode::Skip {} => {
            if inst.in_exit() {
                inst.end_local = Some(inst.current_beat_end());
            } else {
                inst.phase = Phase::Done;
            }
        }
        ExitMode::Shorten { factor } => {
            if inst.in_exit() {
                inst.rate = 1.0 / factor.clamp(0.1, 1.0);
            } else {
                jumped = inst.start_exit(*factor);
            }
        }
        ExitMode::Play {} => {
            if !inst.in_exit() {
                jumped = inst.start_exit(1.0);
            }
        }
    }
    inst.cut_tick = cut;
    jumped
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn slerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    Quat::from_array(a).normalize().slerp(Quat::from_array(b).normalize(), t).normalize().to_array()
}

impl Performer {
    /// Advance by `dt` seconds of display time: whole `SIM_DT` steps accumulate in fixed point,
    /// the steps now due run, and the latest stepped frame returns with the events of every step
    /// that ran. With no step due the previous frame returns with no events.
    pub fn tick(&mut self, dt: f32, live: &LiveInputs) -> Result<PerformerFrame> {
        if !(dt.is_finite() && dt >= 0.0) {
            return Err(OntogenError::new("perform.negative_dt", format!("tick of {dt} s")).hint("tick with a finite, non-negative step"));
        }
        for (name, p) in &live.targets {
            if p.iter().any(|v| !v.is_finite()) {
                return Err(OntogenError::new("perform.live_input", format!("live position of `{name}` is not finite")).subject(name.as_str()));
            }
        }
        for (name, p) in &live.targets {
            self.live.insert(name.clone(), *p);
        }
        let units = (f64::from(dt) * f64::from(SIM_RATE) * STEP_UNITS as f64).round();
        let units = if units >= u64::MAX as f64 / 2.0 { u64::MAX / 2 } else { units as u64 };
        let total = self.acc.saturating_add(units);
        let steps = total / STEP_UNITS;
        self.acc = total % STEP_UNITS;
        if steps == 0 {
            return Ok(PerformerFrame { frame: self.frame.clone(), state: self.state.clone(), events: Vec::new() });
        }
        for _ in 0..steps {
            self.step_once()?;
        }
        Ok(PerformerFrame { frame: self.frame.clone(), state: self.state.clone(), events: self.events.take_frame() })
    }

    /// The display pose between the last two stepped frames (`alpha` in `0..1`): bone transforms
    /// by lerp and slerp, the root heading by the shortest arc, contacts from the later frame.
    pub fn interpolated(&self, alpha: f32) -> Frame {
        let t = if alpha.is_finite() { alpha.clamp(0.0, 1.0) } else { 1.0 };
        let (a, b) = (&self.prev, &self.frame);
        let mut out = b.clone();
        out.time = a.time + (b.time - a.time) * t;
        out.root = crate::slots::blend_root(&a.root, &b.root, t);
        if a.pose.locals.len() == b.pose.locals.len() {
            for (o, (x, y)) in out.pose.locals.iter_mut().zip(a.pose.locals.iter().zip(&b.pose.locals)) {
                o.translation = lerp3(x.translation, y.translation, t);
                o.rotation = slerp4(x.rotation, y.rotation, t);
                o.scale = lerp3(x.scale, y.scale, t);
            }
        }
        for (k, v) in out.pose.morphs.iter_mut() {
            let from = a.pose.morphs.get(k).copied().unwrap_or(0.0);
            *v = from + (*v - from) * t;
        }
        if a.channels.len() == b.channels.len() {
            for (o, (x, y)) in out.channels.iter_mut().zip(a.channels.iter().zip(&b.channels)) {
                *o = x + (y - x) * t;
            }
        }
        out
    }

    fn step_once(&mut self) -> Result<()> {
        self.clock += 1;
        for si in 0..self.slots.len() {
            self.process_slot(si)?;
        }
        self.compose_and_solve();
        self.update_state();
        self.check_reached();
        self.check_replan();
        Ok(())
    }

    fn adoptable(&self, si: usize) -> bool {
        self.slots[si].pending.as_ref().is_some_and(|p| self.clock >= p.adopt_tick)
    }

    fn process_slot(&mut self, si: usize) -> Result<()> {
        let s = &mut self.slots[si];
        if let Some(out) = s.outgoing.as_mut() {
            out.k += 1;
            // A loop's outgoing clock stays at the hold's end; past it lie the exit beats.
            if !out.looping {
                out.inst.local += SIM_DT;
            }
            if out.k > out.n {
                s.outgoing = None;
            }
        }
        if let Some(run) = s.current.as_mut() {
            if let Some((k, n)) = run.fade_in.as_mut() {
                *k += 1;
                if *k > *n {
                    run.fade_in = None;
                }
            }
        }
        let mut advanced = false;
        for _ in 0..8 {
            self.begin_leave_if_due(si);
            if self.slots[si].current.is_none() {
                if self.adoptable(si) {
                    self.take_over(si, None)?;
                    advanced = true;
                    continue;
                }
                if si == BODY && self.slots[si].queue.is_empty() && self.slots[si].pending.is_none() && !self.default_blocked {
                    if let Some(d) = self.config.default_intention.clone() {
                        self.auto_n += 1;
                        let i = Intention { id: format!("auto.{}", self.auto_n), ..d };
                        self.intend_internal(i, true)?;
                        if self.adoptable(si) {
                            continue;
                        }
                    }
                }
                break;
            }
            if !advanced {
                advanced = true;
                let clock = self.clock;
                // A hold about to wrap: keep its clock as it was, to cross-fade over the wrap.
                let before_wrap = self.slots[si].current.as_ref().filter(|r| r.inst.wraps_next()).map(|r| r.inst.clone());
                let run = self.slots[si].current.as_mut().map(|r| {
                    let reached = r.inst.reached;
                    (r.inst.advance(clock, reached), r.inst.cap, r.inst.phase == Phase::Holding)
                });
                if let Some((adv, cap, holding)) = run {
                    if let (true, true, Some(old)) = (adv.jumped, holding, before_wrap) {
                        if self.slots[si].outgoing.is_none() {
                            let n = transition_ticks(LOOP_BLEND_S, 1.0, false);
                            let mut old = old;
                            if let Some((_, he)) = old.times.hold {
                                old.jump_to(he);
                            }
                            self.slots[si].outgoing = Some(Outgoing { inst: old, k: 1, n, root_only: false, looping: true });
                        }
                    }
                    if adv.jumped && si == BODY {
                        self.capture_plants();
                    }
                    if adv.settled && si == BODY {
                        self.apply_effects(cap);
                        if let Some(r) = self.slots[si].current.as_mut() {
                            r.inst.settled = true;
                        }
                    }
                }
            }
            if self.slots[si].current.as_ref().is_some_and(|r| r.inst.is_done()) {
                self.finish_current(si)?;
                continue;
            }
            break;
        }
        Ok(())
    }

    /// Start the leave of the running instance when an adopted intention waits for its slot.
    fn begin_leave_if_due(&mut self, si: usize) {
        if !self.adoptable(si) {
            return;
        }
        let clock = self.clock;
        let Some(p) = self.slots[si].pending.as_ref() else { return };
        if p.leaving.is_some() {
            return;
        }
        let (preempt, adopt, resume) = (p.intention.preempt, p.adopt_tick, p.resume.is_some());
        let Some(run) = self.slots[si].current.as_ref() else { return };
        let cap = &self.rep.capabilities[run.inst.cap];
        let latency = cap.max_latency.unwrap_or(self.rep.defaults.max_latency);
        let latency_ticks = (latency / SIM_DT + 1e-3).floor().max(0.0) as u64;
        let (rule, cut) = if resume {
            (ExitMode::Skip {}, None)
        } else {
            match preempt {
                Preempt::Hard => {
                    let protected = cap.protect && run.inst.phase != Phase::Holding && !run.inst.is_done();
                    if protected {
                        return;
                    }
                    let begin = if cap.protect { clock } else { adopt };
                    (hard_rule(&cap.interrupt.exit), Some(begin + latency_ticks))
                }
                _ => {
                    if !interrupt_point(&cap.interrupt.at, &run.inst) {
                        if run.inst.phase == Phase::Holding {
                            if let Some(r) = self.slots[si].current.as_mut() {
                                r.inst.release = true;
                            }
                        }
                        return;
                    }
                    (cap.interrupt.exit.clone(), None)
                }
            }
        };
        let jumped = match self.slots[si].current.as_mut() {
            Some(r) => apply_leave(&mut r.inst, &rule, cut),
            None => false,
        };
        if let Some(p) = self.slots[si].pending.as_mut() {
            p.leaving = Some(rule);
        }
        if jumped && si == BODY {
            self.capture_plants();
        }
    }

    /// The running instance has ended: hand the slot to a waiting intention, to the next step of
    /// the plan, or finish the intention and run its `then`.
    fn finish_current(&mut self, si: usize) -> Result<()> {
        let Some(run) = self.slots[si].current.take() else { return Ok(()) };
        let waiting = self.adoptable(si);
        let amend = waiting && self.slots[si].pending.as_ref().is_some_and(|p| p.resume.is_some() && p.intention.id == run.intention.id);
        if si == BODY && !run.inst.settled && !amend {
            self.apply_effects(run.inst.cap);
        }
        if waiting {
            if let Some(p) = self.slots[si].pending.as_ref() {
                if !run.auto && p.intention.id != run.intention.id {
                    let rule = p.leaving.clone().unwrap_or(ExitMode::Play {});
                    self.events.interrupted(&run.intention.id, &p.intention.id, exit_for_mind(&rule));
                }
            }
            return self.take_over(si, Some(run.inst));
        }
        if run.step + 1 < run.steps.len() {
            let next = run.step + 1;
            let step = run.steps[next];
            let inst = self.start_step(si, &run.intention, step, None, Some(&run.inst), run.hard)?;
            if !run.auto {
                let issues = self.instance_issues(&inst);
                self.events.degraded(&run.intention.id, issues);
            }
            let n = transition_ticks(inst.data.blend_in, inst.data.style.value("tempo"), run.hard);
            let mut plan = run.plan.clone();
            if let Some(slot) = plan.steps.get_mut(next) {
                *slot = inst.data.clone();
            }
            plan.transitions.push(Transition { from: Some(run.step), to: next, ticks: n, start_tick: self.clock });
            self.slots[si].outgoing = Some(Outgoing { inst: run.inst, k: 1, n, root_only: false, looping: false });
            self.slots[si].current = Some(Running { plan, step: next, inst, fade_in: None, ..run });
            return Ok(());
        }
        if !run.auto {
            self.events.finished(&run.intention.id);
        }
        let n = transition_ticks(run.inst.data.blend_in, run.inst.data.style.value("tempo"), false);
        if si == BODY {
            self.slots[si].frozen = Some(run.inst);
        } else {
            self.slots[si].outgoing = Some(Outgoing { inst: run.inst, k: 1, n, root_only: false, looping: false });
        }
        if let Some(then) = run.intention.then.clone() {
            self.intend_internal(*then, false)?;
        } else if let Some(q) = self.slots[si].queue.pop_front() {
            self.intend_internal(q, false)?;
        }
        Ok(())
    }

    /// The pending intention takes the slot, with a transition from `from` (or from what the
    /// slot holds).
    fn take_over(&mut self, si: usize, from: Option<Instance>) -> Result<()> {
        let Some(p) = self.slots[si].pending.take() else { return Ok(()) };
        let from = from.or_else(|| if si == BODY { self.slots[si].frozen.take() } else { self.slots[si].outgoing.take().map(|o| o.inst) });
        let hard = p.intention.preempt == Preempt::Hard;
        let Some(&first) = p.steps.first() else { return Ok(()) };
        let inst = match self.start_step(si, &p.intention, first, p.resume.as_deref(), from.as_ref(), hard) {
            Ok(i) => i,
            Err(e) => {
                if si == BODY && self.slots[si].frozen.is_none() {
                    self.slots[si].frozen = from;
                }
                return Err(e);
            }
        };
        let n = transition_ticks(inst.data.blend_in, inst.data.style.value("tempo"), hard);
        let mut plan = p.plan.clone();
        if let Some(slot) = plan.steps.get_mut(0) {
            *slot = inst.data.clone();
        }
        plan.transitions.push(Transition { from: None, to: 0, ticks: n, start_tick: self.clock });
        let mut issues = p.issues.clone();
        issues.extend(self.instance_issues(&inst));
        let fade_in = (from.is_none() && si != BODY).then_some((1, n));
        let same = from.as_ref().is_some_and(|f| f.intention.id == p.intention.id);
        let replan = p.resume.is_some() && from.as_ref().is_some_and(|f| f.intention.id == p.intention.id && f.cap == inst.cap);
        self.slots[si].outgoing = from.map(|inst| Outgoing { inst, k: 1, n, root_only: replan, looping: false });
        if !p.auto && !same && p.resume.is_none() {
            self.events.started(&p.intention.id);
        }
        if !p.auto {
            self.events.degraded(&p.intention.id, issues);
        }
        self.default_blocked = false;
        self.slots[si].current = Some(Running { intention: p.intention, plan, steps: p.steps, step: 0, inst, auto: p.auto, hard, fade_in });
        Ok(())
    }

    /// What an instance reports in `degraded` when it starts: the warnings of its compile (a
    /// gesture compressed into the time left, a plan adjusted, ...) and a hold that does not
    /// loop cleanly.
    fn instance_issues(&self, inst: &Instance) -> Vec<Reason> {
        let cap = inst.data.capability.as_str();
        let mut out: Vec<Reason> = inst
            .cp
            .warnings()
            .iter()
            .filter(|d| d.severity == thrum_gen_core::Severity::Warning)
            .map(|d| Reason::new(Some(cap), &d.code, d.message.clone()))
            .collect();
        out.extend(self.hold_mismatch(inst));
        out
    }

    /// `perform.hold_mismatch`: the hold's control state differs at its two ends. The detail
    /// names the worst channel and the elements whose keys move it inside the hold or across
    /// its ends (from the compiled key times).
    fn hold_mismatch(&self, inst: &Instance) -> Option<Reason> {
        let (hs, he) = inst.times.hold?;
        let (a, b) = (sample_channels(&inst.cp, hs), sample_channels(&inst.cp, he));
        let (worst_i, worst) =
            a.values.iter().zip(&b.values).map(|(x, y)| (x - y).abs()).enumerate().fold((0usize, 0.0f32), |acc, (i, d)| if d > acc.1 { (i, d) } else { acc });
        if worst <= 1e-3 {
            return None;
        }
        let channel = inst.cp.channel_name(ChannelId(worst_i as u32)).to_string();
        let keys = inst.cp.key_times();
        let mut elements: Vec<String> =
            keys.iter().filter(|k| k.channel == channel && k.time > hs + EPS && k.time < he - EPS).map(|k| k.origin.element.clone()).collect();
        if elements.is_empty() {
            // No key inside the hold: the channel interpolates across it between keys outside.
            let before = keys.iter().rfind(|k| k.channel == channel && k.time <= hs + EPS);
            let after = keys.iter().find(|k| k.channel == channel && k.time >= he - EPS);
            elements.extend(before.into_iter().chain(after).map(|k| k.origin.element.clone()));
        }
        elements.sort();
        elements.dedup();
        Some(Reason::new(
            Some(&inst.data.capability),
            "perform.hold_mismatch",
            format!("the hold does not loop cleanly: `{channel}` differs by {worst} at the loop point (keys of {elements:?})"),
        ))
    }

    /// Bind, style, instantiate and compile one step from the current state, place it on the
    /// real root, and capture the plants a body transition keeps.
    pub(crate) fn start_step(
        &mut self,
        si: usize,
        intention: &Intention,
        step: PlannedStep,
        resume: Option<&str>,
        from: Option<&Instance>,
        _hard: bool,
    ) -> Result<Instance> {
        let (cap_i, role, variant) = step;
        let cap = self.rep.capabilities[cap_i].clone();
        let body = si == BODY;
        let real_root = match from {
            Some(a) if body => a.sample_at(a.local).root,
            _ => self.frame.root,
        };
        let start_real = if body {
            let cp = self.body_cp();
            let mut s = capture_start(&self.frame, Some(&self.prev), from.filter(|_| body), &cp, &self.art, &self.scene);
            s.root = Placement {
                position: [real_root.translation[0], s.root.position[1], real_root.translation[2]],
                heading_deg: yaw_of(real_root.rotation).to_degrees(),
            };
            s
        } else {
            StartState::at_rest(Placement { position: real_root.translation, heading_deg: yaw_of(real_root.rotation).to_degrees() })
        };
        let template = self
            .template_for(cap_i, variant)
            .cloned()
            .ok_or_else(|| OntogenError::new("perform.compile", format!("the template of `{}` does not resolve", cap.id)).subject(cap.id.as_str()))?;
        let ctx = BindContext {
            scene: &self.scene,
            live: &self.live,
            root: start_real.root.position,
            heading_deg: start_real.root.heading_deg,
            reference_length: self.art.reference_length,
        };
        let bound = bind(&cap, &template, intention, &ctx)
            .map_err(|r| OntogenError::new("perform.compile", format!("`{}` no longer binds: [{}] {}", cap.id, r.code, r.detail)).subject(cap.id.as_str()))?;
        let rise = bound.rise.clone();
        let start_q = quantise_start(&start_real, &self.scene, self.art.reference_length);
        let style = quantise_style(&combine_authored(&authored_style(&template), &performer_style(&self.personality, &self.condition, &intention.manner)));
        let mut style = style;
        if resume.is_some() {
            // A re-plan continues the motion in progress: no hesitation before its first step.
            style.values.insert("hesitation".to_string(), 0.0);
        }
        let mut bound = bound;
        style_params(&template, &style, &mut bound.params);
        body_params(&template, &self.art, &mut bound.params);
        let mut perf = instantiate(&template, &bound.params, &bound.scene_targets).map_err(|e| {
            OntogenError::new("perform.compile", format!("`{}` does not instantiate: [{}] {}", cap.id, e.code, e.message)).subject(cap.id.as_str())
        })?;
        perf.style = Style { id: perf.style.id.clone(), values: style.values.clone(), notes: perf.style.notes.clone() };
        perf.scene.ground = self.scene.ground.clone();
        perf.scene.surfaces = self.scene.surfaces.clone();
        perf.start = start_q.root.clone();
        perf.seed = mix_seed(perf.seed, self.config.seed);
        let cp = self.compiled(&perf, &start_q, &cap.id)?;
        let data = CapabilityInstance {
            capability: cap.id.clone(),
            capability_hash: self.capability_hash(cap_i, variant),
            slot: cap.slot,
            role,
            variant,
            params: bound.params,
            targets: bound.targets,
            style: perf.style.clone(),
            blend_in: cap.blend_in.unwrap_or(self.rep.defaults.blend_in),
            start: start_q,
        };
        let mut inst = Instance::new(cap_i, &cap, intention.clone(), data, perf, cp);
        inst.rise = rise;
        let local = resume.and_then(|b| inst.times.beat(b)).map_or(0.0, |(s, _)| s);
        inst.start_at(local, self.clock);
        inst.prev_local = inst.local;
        inst.place_at(&real_root);
        if body {
            self.capture_plants();
        }
        Ok(inst)
    }

    /// A compiled performance from the cache, or compiled now and stored.
    fn compiled(&mut self, perf: &thrum_gen_motion::Performance, start: &StartState, cap: &str) -> Result<Arc<thrum_gen_perform::CompiledPerformance>> {
        let hash = thrum_gen_motion::content_hash(perf)?;
        let start_text = serde_json::to_string(start).map_err(|e| OntogenError::new("perform.compile", e.to_string()))?;
        let key = format!("{}|{}|{}|{}", hash, start_text, self.art.signature, self.art.proportion_key);
        if let Some(cp) = self.cache.get(&key, self.clock) {
            return Ok(cp);
        }
        let options = CompileOptions { start: Some(start.clone()), ..Default::default() };
        let cp = compile(perf, &self.subject(), &options).map_err(|e| {
            OntogenError::new("perform.compile", format!("`{cap}` failed to compile: [{}] {}", e.code, e.message)).subject(cap).with_diagnostics(e.diagnostics)
        })?;
        let cp = Arc::new(cp);
        let bytes = thrum_gen_motion::canonical_bytes(perf).map_or(0, |b| b.len()) * 8 + 64 * 1024;
        self.cache.insert(&key, cp.clone(), bytes, self.clock);
        Ok(cp)
    }

    /// Body effects of capability `cap` (docs/performer.md section 3.2).
    fn apply_effects(&mut self, cap: usize) {
        let Some(c) = self.rep.capabilities.get(cap) else { return };
        if let Some(p) = c.effects.posture {
            self.state.posture = intent_posture(p);
        }
        if let Some(m) = c.effects.motion {
            self.state.motion = m;
        }
    }

    /// Hold every support planted in the latest frame where it is, until the instance driving
    /// the body first lifts it.
    fn capture_plants(&mut self) {
        let cp = self.body_cp();
        let mut out: Vec<Injected> = Vec::new();
        for s in &self.art.supports {
            let Some(id) = cp.effector_id(&s.effector) else { continue };
            let Some(c) = self.frame.contacts.iter().find(|c| c.effector == id) else { continue };
            if c.state == ContactPhase::Planted {
                out.push(Injected { effector: s.effector.clone(), position: c.target.unwrap_or(c.position), seen_planted: false, unplanted: 0 });
            }
        }
        self.injected = out;
    }

    /// Sample every slot, compose, solve once, step the follower bank and release injected
    /// plants whose support the driving instance lifts.
    pub(crate) fn compose_and_solve(&mut self) {
        let detail = self.detail;
        let live = self.live.clone();
        let (cp, body_cf, local, raw) = {
            let s = &mut self.slots[BODY];
            let inst: &mut Instance = match (s.current.as_mut(), s.frozen.as_mut()) {
                (Some(r), _) => &mut r.inst,
                (None, Some(f)) => f,
                (None, None) => &mut self.rest,
            };
            let mut cf = inst.sample();
            apply_live(inst, &mut cf, &live);
            let raw = cf.goals.clone();
            (inst.cp.clone(), cf, inst.local, raw)
        };
        let outgoing = self.slots[BODY].outgoing.as_ref().map(|o| {
            let mut cf = o.inst.sample_at(o.inst.local);
            apply_live(&o.inst, &mut cf, &live);
            (cf, quintic(o.k as f32 / o.n.max(1) as f32), o.inst.cp.clone(), o.root_only)
        });
        let weights: Vec<f32> = {
            let mut w = Vec::new();
            let mut i = 0;
            for d in &cp.follower_params().dynamics {
                w.push(body_cf.followers.get(i).map_or(0.0, |f| f.weight));
                i += d.bones.len();
            }
            w
        };
        let mut overlays = Vec::new();
        if detail == Detail::Full {
            for si in 1..self.slots.len() {
                let s = &mut self.slots[si];
                let slot = s.slot;
                let w_cur = match (&s.outgoing, s.current.as_ref().and_then(|r| r.fade_in)) {
                    (Some(o), _) => quintic(o.k as f32 / o.n.max(1) as f32),
                    (None, Some((k, n))) => quintic(k as f32 / n.max(1) as f32),
                    (None, None) => 1.0,
                };
                let has_current = s.current.is_some();
                if let Some(o) = s.outgoing.as_ref() {
                    let mut cf = o.inst.sample_at(o.inst.local);
                    apply_live(&o.inst, &mut cf, &live);
                    let w = 1.0 - w_cur;
                    if let Some(mask) = o.inst.mask.clone() {
                        overlays.push(Overlay { slot, cf, mask, weight: if has_current { w } else { 1.0 - quintic(o.k as f32 / o.n.max(1) as f32) } });
                    }
                }
                if let Some(r) = s.current.as_mut() {
                    let mut cf = r.inst.sample();
                    apply_live(&r.inst, &mut cf, &live);
                    if let Some(mask) = r.inst.mask.clone() {
                        overlays.push(Overlay { slot, cf, mask, weight: w_cur });
                    }
                }
            }
        } else {
            for si in 1..self.slots.len() {
                if let Some(r) = self.slots[si].current.as_mut() {
                    r.inst.last_root = self.frame.root;
                }
            }
        }
        let from_params = outgoing.as_ref().filter(|o| !o.3).map(|(_, w, ocp, _)| (ocp.follower_params().clone(), *w));
        let out_cf = outgoing.map(|(cf, w, _, root_only)| (cf, w, root_only));
        let (cf, goals) = compose(&cp, body_cf, out_cf, overlays, &self.injected, detail);
        let mut frame = solve_with(&cp, &cf, &goals, SolveWith { use_compiled_goals: false });
        if detail == Detail::Full {
            let settle = cp.follower_settle(local);
            let from = from_params.as_ref().map(|(p, w)| (p, *w));
            let input = FollowerInput { params: cp.follower_params(), from, weights: &weights, settle };
            let root = frame.root;
            self.followers.step(&cp, &self.rig, &input, &root, &mut frame.pose);
        }
        frame.time = (self.clock as f64 * f64::from(SIM_DT)) as f32;
        // Injected plants end when the driving instance lifts their support.
        let mut keep = Vec::with_capacity(self.injected.len());
        for mut j in std::mem::take(&mut self.injected) {
            let Some(e) = cp.effector_id(&j.effector) else { continue };
            let (planted, swing) = planting(&raw, e.0);
            j.unplanted = if j.seen_planted && !planted { j.unplanted + 1 } else { 0 };
            if swing || j.unplanted >= RELEASE_TICKS {
                continue;
            }
            j.seen_planted |= planted;
            keep.push(j);
        }
        self.injected = keep;
        self.prev = std::mem::replace(&mut self.frame, frame);
        self.check_plants_held();
    }

    /// `degraded` with `perform.plant_slip` the first time a planted support of the body
    /// instance ends farther than [`PLANT_HOLD_LEN`] reference lengths from the target the solver
    /// aimed at (`ContactState.target_error`): a plant the limb could not hold.
    fn check_plants_held(&mut self) {
        let limit = PLANT_HOLD_LEN * self.art.reference_length.max(1e-6);
        let slips: Vec<(u32, f32)> =
            self.frame.contacts.iter().filter(|c| c.state == ContactPhase::Planted && c.target_error > limit).map(|c| (c.effector.0, c.target_error)).collect();
        if slips.is_empty() {
            return;
        }
        let cp = self.body_cp();
        let Some(run) = self.slots[BODY].current.as_mut() else { return };
        if run.auto {
            return;
        }
        let mut reasons = Vec::new();
        for (e, err) in slips {
            if run.inst.slipped.insert(e) {
                let name = cp.effector_name(thrum_gen_perform::EffectorId(e));
                reasons.push(Reason::new(
                    Some(&run.inst.data.capability),
                    "perform.plant_slip",
                    format!("the plant of `{name}` did not hold: {err:.4} m from its target at tick {}", self.clock),
                ));
            }
        }
        if !reasons.is_empty() {
            let id = run.intention.id.clone();
            self.events.degraded(&id, reasons);
        }
    }

    /// Position, heading, motion and the body slot's view from the latest frame.
    pub(crate) fn update_state(&mut self) {
        self.state.position = self.frame.root.translation;
        self.state.heading = self.frame_heading();
        let body = &self.slots[BODY];
        if let Some(r) = &body.current {
            if r.inst.travelling_at(r.inst.local) {
                self.state.motion = Motion::Moving;
            } else if self.state.motion == Motion::Moving && r.inst.has_travel() {
                self.state.motion = Motion::Still;
            }
        } else if self.state.motion == Motion::Moving && body.frozen.as_ref().is_some_and(|f| f.has_travel()) {
            self.state.motion = Motion::Still;
        }
        self.state.current = body.current.as_ref().map(|r| CurrentView {
            intention: r.intention.id.clone(),
            capability: self.rep.capabilities[r.inst.cap].id.clone(),
            phase: if body.outgoing.as_ref().is_some_and(|o| !o.looping) { PhaseKind::Transition } else { r.inst.phase_kind() },
        });
    }

    /// The `reached` event when a serving instance's goal condition first holds.
    fn check_reached(&mut self) {
        let body_root = Vec3::from_array(self.frame.root.translation);
        let l = self.art.reference_length.max(1e-6);
        for si in 0..self.slots.len() {
            let ctx = BindContext {
                scene: &self.scene,
                live: &self.live,
                root: self.state.position,
                heading_deg: self.state.heading,
                reference_length: self.art.reference_length,
            };
            let Some(r) = self.slots[si].current.as_ref() else { continue };
            if r.inst.reached || r.steps.get(r.step).is_none_or(|s| s.1 != StepRole::Serve) {
                continue;
            }
            let cap = &self.rep.capabilities[r.inst.cap];
            let holds = match &cap.reached {
                ReachedWhen::Immediately {} => true,
                ReachedWhen::PhaseDone { beat } => r.inst.beat_done(beat),
                // `within_len` reference lengths beyond where the instance's own travel plan stops
                // (the planner's stand-off), else beyond the target's surface; on the ground plane.
                // The end of a walk to the target therefore always satisfies it.
                ReachedWhen::AtTarget { within_len } => {
                    let root = if si == BODY { r.inst.root_position() } else { body_root };
                    match r.intention.target.as_ref().and_then(|t| target_position(t, &ctx).map(|p| (p, target_radius(t, &ctx)))) {
                        Some((p, radius)) => {
                            let stop = r.inst.planned_stop(p).unwrap_or(radius);
                            (p[0] - root.x).hypot(p[2] - root.z) <= stop + *within_len * l
                        }
                        None => false,
                    }
                }
            };
            if holds {
                let (id, auto) = (r.intention.id.clone(), r.auto);
                if let Some(r) = self.slots[si].current.as_mut() {
                    r.inst.reached = true;
                }
                if !auto {
                    self.events.reached(&id);
                }
            }
        }
    }

    /// Re-plan a body travel instance whose live target moved from where it was planned, at
    /// the next footfall of its plan (docs/performer.md section 8.2): a move of more than
    /// `replan_distance` reference lengths re-plans at once; a smaller move of more than
    /// `aim_tolerance` re-aims the last segment, which is the final stride of the plan (the
    /// remaining arc at most one stride). Both resume the beat in progress from the current
    /// start state toward the live position; the planner has no partial re-plan.
    fn check_replan(&mut self) {
        let l = self.art.reference_length.max(1e-6);
        let limit = self.config.replan_distance * l;
        let aim = self.config.aim_tolerance * l;
        let s = &self.slots[BODY];
        if s.pending.is_some() {
            return;
        }
        let Some(r) = s.current.as_ref() else { return };
        if r.auto || !r.inst.has_travel() || r.steps.get(r.step).is_none_or(|st| st.1 != StepRole::Serve) || !r.inst.travelling_at(r.inst.local) {
            return;
        }
        let moved = r
            .inst
            .compiled_targets
            .iter()
            .filter_map(|(slot, at)| match r.inst.data.targets.get(slot) {
                Some(thrum_gen_intent::IntentionTarget::Scene { name }) => self.live.get(name).map(|p| (p[0] - at[0]).hypot(p[2] - at[2])),
                _ => None,
            })
            .fold(0.0f32, f32::max);
        let replan = moved > limit;
        let reaim = !replan && moved > aim && in_last_stride(&r.inst);
        if !(replan || reaim) {
            return;
        }
        let (a, b) = (r.inst.prev_local, r.inst.local);
        let footfall = r.inst.cp.plans().any(|p| p.footfalls.iter().any(|f| a < f.touch_down && f.touch_down <= b));
        if !footfall {
            return;
        }
        let beat = r.inst.times.beat_at(r.inst.local).map(|x| x.0.clone());
        let mut plan = r.plan.clone();
        plan.adopt_tick = self.clock;
        let step = r.steps[r.step];
        let p = Pending {
            intention: r.intention.clone(),
            plan,
            steps: vec![step],
            adopt_tick: self.clock,
            auto: false,
            resume: beat,
            leaving: None,
            issues: Vec::new(),
        };
        self.slots[BODY].pending = Some(p);
    }

    /// The body's world contact positions in the latest frame, by support effector.
    pub fn contacts(&self) -> Vec<(String, ContactPhase, [f32; 3])> {
        let cp = self.body_cp();
        self.frame.contacts.iter().map(|c| (cp.effector_name(c.effector).to_string(), c.state, c.position)).collect()
    }

    /// The root transform the composed frame was solved with.
    pub fn root(&self) -> Transform {
        self.frame.root
    }

    /// A pose of the latest frame.
    pub fn pose(&self) -> &Pose {
        &self.frame.pose
    }
}

/// Template parameters named `style_<key>` that no bind set take the instance's run-time style
/// value of `<key>` (docs/performer.md section 5), clamped and quantised like a bound value, so
/// a template can carry personality into what the style keys do not reach (a gait's bounce).
pub(crate) fn style_params(template: &thrum_gen_motion::MotionTemplate, style: &Style, params: &mut std::collections::BTreeMap<String, f32>) {
    for (name, decl) in &template.params {
        let Some(key) = name.strip_prefix("style_") else { continue };
        if params.contains_key(name) {
            continue;
        }
        let key = key.replace('_', ".");
        let v = style.values.get(&key).or_else(|| style.values.get(name.trim_start_matches("style_"))).copied();
        if let Some(v) = v {
            params.insert(name.clone(), crate::bind::quantise_param(v.clamp(decl.min, decl.max), decl));
        }
    }
}

/// Margin over a support's minimum reach that [`fold_drop`] keeps.
pub const FOLD_MARGIN: f32 = 1.1;

/// The deepest `body:move.y` (reference lengths, negative) at which every support's attachment
/// stays at least [`FOLD_MARGIN`] times its minimum reach from its rest contact, and the body
/// above 0.2 of its lowest attachment height: how low the body can lie over planted feet with
/// no leg compressed to its fold limit.
pub fn fold_drop(art: &thrum_gen_rig::Articulation) -> f32 {
    let l = art.reference_length.max(1e-6);
    let mut drop = f32::INFINITY;
    for s in &art.supports {
        let w = [s.attach[0] - s.rest[0], s.attach[1] - s.rest[1], s.attach[2] - s.rest[2]];
        let h2 = w[0] * w[0] + w[2] * w[2];
        let r = FOLD_MARGIN * s.reach_min;
        let floor = 0.8 * w[1];
        let d = if r * r > h2 { (w[1] - (r * r - h2).sqrt()).min(floor) } else { floor };
        drop = drop.min(d.max(0.0));
    }
    if drop.is_finite() {
        -drop / l
    } else {
        0.0
    }
}

/// Template parameters the performer supplies from the body when no bind set them:
/// `fold_drop` is [`fold_drop`] (docs/performer.md section 3.1).
pub(crate) fn body_params(
    template: &thrum_gen_motion::MotionTemplate,
    art: &thrum_gen_rig::Articulation,
    params: &mut std::collections::BTreeMap<String, f32>,
) {
    if let Some(decl) = template.params.get("fold_drop") {
        if !params.contains_key("fold_drop") {
            params.insert("fold_drop".to_string(), crate::bind::quantise_param(fold_drop(art).clamp(decl.min, decl.max), decl));
        }
    }
}

/// True when the travel plan running at the instance's local time has at most one stride of
/// its arc left.
fn in_last_stride(inst: &Instance) -> bool {
    let t = inst.local;
    inst.cp.plans().filter(|p| !inst.leaps.contains(&p.source)).any(|p| {
        let (Some(first), Some(last)) = (p.root.first(), p.root.last()) else { return false };
        if t < first.t - EPS || t >= last.t - EPS {
            return false;
        }
        let arc = p.root.iter().take_while(|r| r.t <= t + EPS).last().map_or(0.0, |r| r.arc);
        p.distance - arc <= p.gait.stride.max(1e-3)
    })
}

/// A 64-bit digest of a frame's root, pose, channels and contacts, bit for bit.
pub fn frame_digest(frame: &Frame) -> u64 {
    let mut bytes: Vec<u8> = Vec::new();
    let mut put = |v: f32| bytes.extend_from_slice(&v.to_bits().to_le_bytes());
    for v in frame.root.translation.iter().chain(&frame.root.rotation) {
        put(*v);
    }
    for t in &frame.pose.locals {
        for v in t.translation.iter().chain(&t.rotation).chain(&t.scale) {
            put(*v);
        }
    }
    for v in &frame.channels {
        put(*v);
    }
    for c in &frame.contacts {
        put(c.effector.0 as f32);
        put(c.state as u8 as f32);
        for v in c.position.iter().chain(c.target.iter().flatten()) {
            put(*v);
        }
    }
    crate::performer::fnv64(&[&bytes])
}

/// The velocity of the root between two frames, metres per second.
pub fn root_speed(a: &Frame, b: &Frame) -> f32 {
    Vec3::from_array(b.root.translation).distance(Vec3::from_array(a.root.translation)) / SIM_DT
}
