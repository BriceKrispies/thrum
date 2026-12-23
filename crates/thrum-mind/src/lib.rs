//! The deterministic, LLM-free mind of a creature.
//!
//! Causal pipeline: Stimulus -> Perception -> Internal State -> Intent -> (motor, elsewhere)
//! -> Feedback. Every meaningful change is recorded as a [`TraceEvent`].
pub mod directive;
mod drive;
mod dynamics;
mod motor;
mod policy;
mod sense;
mod state;

pub use policy::{default_behavior, validate_policy, INPUTS};
pub use state::{ActiveDrive, Experience, MemoryEntry, MindState, Percept, PerceptClass, EXPERIENCE_CAP};

use dynamics::StepIn;
use motor::{BuildIn, Overrides};
use policy::{ParamKey, Policy};
use std::collections::BTreeMap;
use thrum_core::def::{BehaviorDef, CreatureDef, IntentKind, PerceptionDef, Personality};
use thrum_core::directive::Action;
use thrum_core::directive::Drive;
use thrum_core::hash::StateHasher;
use thrum_core::intent::{BodyFeedback, MotorIntent, OtherCreature, SenseEvent};
use thrum_core::rng::Rng;
use thrum_core::trace::{Stage, TraceEvent};
use thrum_core::world::{Environment, WorldObject};
use thrum_core::CoreError;

/// Everything the mind is told on one tick.
pub struct MindCtx<'a> {
    pub tick: u64,
    pub dt: f32,
    pub creature_id: &'a str,
    pub body: &'a BodyFeedback,
    pub objects: &'a [WorldObject],
    pub others: &'a [OtherCreature],
    /// Momentary events delivered this tick.
    pub events: &'a [SenseEvent],
    pub env: &'a Environment,
}

/// A creature's mind: a compiled behaviour policy plus its [`MindState`].
/// Seconds a requested jump may wait for the body before it is dropped.
const LEAP_PATIENCE: f32 = 1.5;

pub struct Mind {
    policy: Policy,
    pers: Personality,
    per: PerceptionDef,
    state: MindState,
    // Scratch from the last tick, for `explain`; never part of the state.
    inputs: Vec<f32>,
    slots: Vec<f32>,
    utilities: Vec<f32>,
    last_tick: u64,
}

fn initial_intent(b: &BehaviorDef) -> String {
    b.intents.iter().find(|i| i.kind == IntentKind::Idle).or_else(|| b.intents.first()).map(|i| i.id.clone()).unwrap_or_default()
}

impl Mind {
    pub fn new(def: &CreatureDef) -> Result<Mind, CoreError> {
        let policy = Policy::compile(&def.behavior)?;
        let active = initial_intent(&def.behavior);
        let rng = Rng::fork(def.seed, "mind");
        Ok(Mind {
            policy,
            pers: def.personality,
            per: def.perception,
            state: MindState::new(rng, active),
            inputs: Vec::new(),
            slots: Vec::new(),
            utilities: Vec::new(),
            last_tick: 0,
        })
    }

    /// Hot-swap the behaviour policy. On error the previous policy keeps running and
    /// state is untouched.
    pub fn set_policy(&mut self, behavior: &BehaviorDef) -> Result<(), CoreError> {
        let policy = Policy::compile(behavior)?;
        self.policy = policy;
        if !behavior.intents.iter().any(|i| i.id == self.state.active) {
            self.state.active = initial_intent(behavior);
            self.state.intent_time = 0.0;
        }
        self.inputs.clear();
        self.slots.clear();
        self.utilities.clear();
        Ok(())
    }

    pub fn set_personality(&mut self, p: Personality) {
        self.pers = p;
    }

    pub fn set_perception(&mut self, p: PerceptionDef) {
        self.per = p;
    }

    pub fn state(&self) -> &MindState {
        &self.state
    }

    pub fn restore(&mut self, state: MindState) {
        self.state = state;
        self.inputs.clear();
        self.slots.clear();
        self.utilities.clear();
    }

    /// Hash every float of the state by bit pattern.
    #[allow(clippy::should_implement_trait)]
    pub fn hash(&self, h: &mut StateHasher) {
        self.state.hash_into(h);
    }

    fn active_kind(&self) -> IntentKind {
        self.policy.behavior.intents.iter().find(|i| i.id == self.state.active).map(|i| i.kind).unwrap_or(IntentKind::Idle)
    }

    fn fill_inputs(&self, ctx: &MindCtx, focus: Option<&Percept>, buf: &mut Vec<f32>) {
        let b = |v: bool| if v { 1.0 } else { 0.0 };
        let st = &self.state;
        let p = &self.pers;
        buf.clear();
        buf.extend_from_slice(&[p.curiosity, p.caution, p.sociability, p.energy, p.confidence, p.excitability]);
        buf.extend_from_slice(&[st.arousal, st.fear, st.fatigue, st.mood, st.curiosity, st.attention]);
        match focus {
            Some(f) => buf.extend_from_slice(&[
                1.0,
                f.distance,
                f.threat,
                f.interest,
                f.novelty,
                f.familiarity,
                f.closing_speed,
                f.radius,
                b(f.visible),
                b(f.class == PerceptClass::Creature),
                b(f.class == PerceptClass::Sound),
            ]),
            None => buf.extend_from_slice(&[0.0, 99.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        }
        let body = ctx.body;
        let speed = if body.top_speed > 1e-6 { (body.speed / body.top_speed).clamp(0.0, 1.0) } else { 0.0 };
        buf.extend_from_slice(&[speed, b(body.blocked), b(body.arrived), st.intent_time, ctx.env.light, ctx.env.noise, st.playfulness, b(body.flipping)]);
        debug_assert_eq!(buf.len(), INPUTS.len());
    }

    pub fn tick(&mut self, ctx: &MindCtx, events_out: &mut Vec<TraceEvent>) -> MotorIntent {
        let dt = if ctx.dt.is_finite() && ctx.dt > 1e-5 { ctx.dt } else { 1.0 / 60.0 };
        let fixed = MindCtx { dt, ..*ctx };
        let ctx = &fixed;
        let out = events_out;
        self.last_tick = ctx.tick;

        // Feedback edges.
        let body = ctx.body;
        if body.arrived && !self.state.prev_arrived {
            out.push(TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Feedback, "feedback.arrived", "reached the move target").cause(&self.state.active));
        }
        if body.blocked && !self.state.prev_blocked {
            out.push(TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Feedback, "feedback.blocked", "movement obstructed").cause(&self.state.active));
        }
        if body.flipping && !self.state.prev_flipping {
            out.push(
                TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Feedback, "feedback.backflip_started", "wound up for a backflip").cause(&self.state.active),
            );
        }
        if !body.flipping && self.state.prev_flipping {
            // The urge is spent, and it was fun.
            self.state.playfulness = 0.0;
            self.state.mood = (self.state.mood + 0.15).min(1.0);
            self.state.note(ctx.tick, "backflip", "self");
            out.push(TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Feedback, "feedback.backflip_landed", "landed a backflip").cause(&self.state.active));
        }
        self.state.prev_flipping = body.flipping;
        if body.leaping && !self.state.prev_leaping {
            // The body has begun the jump: the request is served.
            self.state.leap_wait = None;
            out.push(TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Feedback, "feedback.leap_started", "gathered for a jump").cause(&self.state.active));
        }
        if !body.leaping && self.state.prev_leaping {
            out.push(TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Feedback, "feedback.leap_landed", "landed a jump").cause(&self.state.active));
        }
        self.state.prev_leaping = body.leaping;
        // A jump that the body could not begin in time (frightened, flipping) is dropped.
        if let Some(w) = self.state.leap_wait.as_mut() {
            *w += dt;
            if *w > LEAP_PATIENCE {
                self.state.leap_wait = None;
                out.push(
                    TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Feedback, "feedback.leap_dropped", "the jump never began").cause(&self.state.active),
                );
            }
        }
        self.state.prev_arrived = body.arrived;
        self.state.prev_blocked = body.blocked;

        // Perception, memory, appraisal, attention.
        let imp = sense::sense(&mut self.state, ctx, &self.per, out);
        sense::update_memory(&mut self.state, ctx, &self.per, &self.pers);
        sense::appraise(&mut self.state, &self.per, &self.pers);
        sense::choose_focus(&mut self.state, ctx, out);
        let focus: Option<Percept> = self.state.focus.as_ref().and_then(|id| self.state.percepts.get(id)).cloned();

        // Internal state.
        let step = StepIn {
            tick: ctx.tick,
            dt,
            creature: ctx.creature_id,
            pers: &self.pers,
            focus: focus.as_ref(),
            imp,
            active: self.active_kind(),
            exertion: body.exertion,
        };
        dynamics::update_state(&mut self.state, &step, out);

        // Reflexes and drives: a startle or fear above the lead drive's priority pauses it,
        // and the drive timers and end conditions run here.
        let startle = (imp.startle * self.pers.excitability * (1.2 - self.pers.confidence) * 1.6).clamp(0.0, 1.0);
        let fear = self.state.fear;
        let reactive = self.active_kind();
        drive::advance(&mut self.state, ctx, fear, startle, reactive, out);

        // Intent selection through the graph.
        let mut inputs = std::mem::take(&mut self.inputs);
        self.fill_inputs(ctx, focus.as_ref(), &mut inputs);
        self.policy.graph.eval(&inputs, &mut self.slots);
        let hyst = self.policy.behavior.hysteresis;
        let active_ix = self.policy.behavior.intents.iter().position(|i| i.id == self.state.active);
        self.utilities.clear();
        let mut adjusted: Vec<f32> = Vec::with_capacity(self.policy.utilities.len());
        for (i, h) in self.policy.utilities.iter().enumerate() {
            let u = self.policy.graph.read(*h, &inputs, &self.slots);
            self.utilities.push(u);
            let bonus = drive::bias(&self.state, self.policy.behavior.intents[i].kind);
            adjusted.push(if Some(i) == active_ix { u + hyst + bonus } else { u + bonus });
        }
        let mut best = 0usize;
        for (i, u) in adjusted.iter().enumerate() {
            if *u > adjusted[best] {
                best = i;
            }
        }
        let switch = match active_ix {
            None => true,
            Some(a) => {
                best != a && (self.state.intent_time >= self.policy.behavior.min_commit || adjusted[best] > adjusted[a] + self.policy.behavior.urgent_margin)
            }
        };
        if switch {
            let to = &self.policy.behavior.intents[best];
            let from = self.state.active.clone();
            let cause = focus.as_ref().map(|f| f.id.clone()).unwrap_or_else(|| "internal".to_string());
            let utils: BTreeMap<&str, f32> = self.policy.behavior.intents.iter().zip(&self.utilities).map(|(i, u)| (i.id.as_str(), *u)).collect();
            out.push(TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Intent, "intent.change", format!("{from} -> {}", to.id)).cause(cause).data(
                serde_json::json!({
                    "from": from,
                    "to": to.id,
                    "utilities": utils,
                    "focus": focus.as_ref().map(|f| f.id.clone()),
                    "fear": self.state.fear,
                    "arousal": self.state.arousal,
                }),
            ));
            self.state.active = to.id.clone();
            self.state.intent_time = 0.0;
            if to.kind == IntentKind::Wander {
                self.state.wander_origin = Some(body.pos);
                self.state.wander_target = None;
                self.state.wander_time = 0.0;
            }
        } else {
            self.state.intent_time += dt;
        }

        // Motor intent.
        let ix = self.policy.behavior.intents.iter().position(|i| i.id == self.state.active).unwrap_or(best);
        let def = &self.policy.behavior.intents[ix];
        let mut ov = Overrides::default();
        for (key, h) in &self.policy.params[ix] {
            let v = self.policy.graph.read(*h, &inputs, &self.slots);
            let slot = match key {
                ParamKey::Speed => &mut ov.speed,
                ParamKey::Standoff => &mut ov.standoff,
                ParamKey::Crouch => &mut ov.crouch,
                ParamKey::Lean => &mut ov.lean,
                ParamKey::HeadHeight => &mut ov.head_height,
                ParamKey::Ears => &mut ov.ears,
                ParamKey::Tail => &mut ov.tail,
                ParamKey::TailWag => &mut ov.tail_wag,
                ParamKey::Attention => &mut ov.attention,
                ParamKey::Distance => &mut ov.distance,
                ParamKey::Radius => &mut ov.radius,
            };
            *slot = Some(v);
        }
        // A drive in force replaces the kind, target and pace the policy chose.
        let dm = drive::motor(&self.state, ctx);
        let (kind, intent_id) = match &dm {
            Some(d) => (d.kind, d.intent_id.clone()),
            None => (def.kind, def.id.clone()),
        };
        if let Some(d) = &dm {
            ov.speed = Some(d.speed);
            ov.standoff = Some(d.standoff);
            ov.radius = d.radius.or(ov.radius);
        }
        let build = BuildIn { ctx, pers: &self.pers, focus: focus.as_ref(), kind, intent_id: &intent_id, ov, startle };
        let mut intent = motor::build(&mut self.state, &build, out);
        if let Some(d) = &dm {
            drive::apply(&mut intent, d);
        }
        // A requested jump goes to the body until it begins; a frightened creature does not jump.
        intent.leap = self.state.leap_wait.is_some() && self.state.fear < 0.6;
        self.inputs = inputs;
        intent
    }

    /// Install a drive (`Some`, replacing one with the same id) or clear all drives (`None`).
    /// The drive is validated; on error nothing changes. Trace events go to `out`.
    pub fn direct(&mut self, creature: &str, drive: Option<Drive>, tick: u64, out: &mut Vec<thrum_core::trace::TraceEvent>) -> Result<(), String> {
        drive::install(&mut self.state, creature, drive, tick, out)
    }

    /// Ask for a one-shot action. Drives stay in force.
    pub fn act(&mut self, creature: &str, action: Action, tick: u64, out: &mut Vec<thrum_core::trace::TraceEvent>) {
        match action {
            Action::Leap => {
                self.state.leap_wait = Some(0.0);
                out.push(TraceEvent::new(tick, creature, Stage::Intent, "act.leap", "asked to jump").cause("directive"));
            }
        }
    }

    /// Full inspection snapshot: percepts with appraisals, named graph inputs, every node
    /// value, utility per intent and the active intent.
    pub fn explain(&self) -> serde_json::Value {
        let inputs: BTreeMap<&str, f32> = INPUTS.iter().copied().zip(self.inputs.iter().copied()).collect();
        let utilities: BTreeMap<&str, f32> = self.policy.behavior.intents.iter().map(|i| i.id.as_str()).zip(self.utilities.iter().copied()).collect();
        let nodes = if self.slots.is_empty() { BTreeMap::new() } else { self.policy.graph.dump(&self.slots) };
        let st = &self.state;
        serde_json::json!({
            "tick": self.last_tick,
            "active_intent": st.active,
            "intent_time": st.intent_time,
            "focus": st.focus,
            "state": {
                "arousal": st.arousal, "fear": st.fear, "fatigue": st.fatigue,
                "mood": st.mood, "curiosity": st.curiosity, "attention": st.attention,
                "playfulness": st.playfulness,
            },
            "percepts": st.percepts.values().collect::<Vec<_>>(),
            "inputs": inputs,
            "nodes": nodes,
            "utilities": utilities,
            "memory": st.memory,
            "experiences": st.experiences,
            "drives": st.drives,
            "drive_preempted": st.drive_preempted,
        })
    }
}
