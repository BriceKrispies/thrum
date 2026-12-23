//! `thrum-gen-mind-demo`: the demonstration creature mind of docs/performer.md section 15.
//!
//! It is small and fully deterministic, and it exists to exercise the boundary: it reads
//! [`Percept`] values (events and scene facts only) and writes [`Intention`] values. Its only
//! workspace dependency is `thrum-gen-intent`, so it cannot name a capability, a channel, a clip, a
//! beat, a bone or a duration.
//!
//! Three drives, each `0..1`: curiosity, fear and fatigue. Personality enters only as the mind's
//! own parameters (how curious it is, how easily it is frightened, how quickly it calms down).

use serde::{Deserialize, Serialize};
use thrum_gen_intent::{Intention, IntentionTarget, Percept, PerformerEvent, Preempt};

/// The mind's own parameters, each `0..1`, and the scene target it attends to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindConfig {
    pub boldness: f32,
    pub curiosity: f32,
    pub calm: f32,
    /// The name of the scene object the mind watches.
    pub object: String,
}

impl MindConfig {
    /// Every axis at 0.5, watching `object`.
    pub fn new(object: impl Into<String>) -> MindConfig {
        MindConfig { boldness: 0.5, curiosity: 0.5, calm: 0.5, object: object.into() }
    }
}

/// What the mind is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Watch,
    Investigate,
    Alarmed,
    Settled,
}

/// The mind's state, readable for tracing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MindState {
    pub curiosity: f32,
    pub fear: f32,
    pub fatigue: f32,
    pub mode: Mode,
    /// The object has been seen.
    pub seen: bool,
    /// Intentions emitted so far (ids are `m1`, `m2`, ... in emission order).
    pub emitted: u32,
    /// Ids of the chain emitted last.
    pub links: Vec<String>,
    /// The id of the `rest` that ends an alarm, while one is pending.
    pub rest: Option<String>,
}

/// The scripted scene of the demonstration (docs/performer.md section 15), for a runtime that
/// feeds the mind: the object appears at step 0 and, in `Moves`, moves toward the creature at
/// step 60 (6 s at 10 Hz). In `Still` it never moves, so the investigation runs to its end and
/// the chain investigate, look, rest plays uninterrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneScript {
    Moves,
    Still,
}

impl SceneScript {
    /// The step at which the object moves, if it does.
    pub const MOVE_STEP: u64 = 60;

    /// The kinds of the scene facts about the object at mind step `step`.
    pub fn fact_kinds(self, step: u64) -> Vec<&'static str> {
        match (self, step) {
            (_, 0) => vec!["appeared"],
            (SceneScript::Moves, Self::MOVE_STEP) => vec!["moved"],
            _ => Vec::new(),
        }
    }
}

/// The demonstration mind.
#[derive(Clone, Debug, PartialEq)]
pub struct Mind {
    config: MindConfig,
    state: MindState,
}

fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.5
    }
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

impl Mind {
    /// A mind in `Watch` with curiosity at the curiosity axis, fear at `0.4 (1 - boldness)` and no
    /// fatigue. Axes outside `0..1` are clamped; non-finite ones count as 0.5.
    pub fn new(config: MindConfig) -> Mind {
        let config = MindConfig { boldness: unit(config.boldness), curiosity: unit(config.curiosity), calm: unit(config.calm), ..config };
        let state = MindState {
            curiosity: config.curiosity,
            fear: 0.4 * (1.0 - config.boldness),
            fatigue: 0.0,
            mode: Mode::Watch,
            seen: false,
            emitted: 0,
            links: Vec::new(),
            rest: None,
        };
        Mind { config, state }
    }

    pub fn config(&self) -> &MindConfig {
        &self.config
    }

    pub fn state(&self) -> &MindState {
        &self.state
    }

    fn next_id(&mut self) -> String {
        self.state.emitted += 1;
        format!("m{}", self.state.emitted)
    }

    fn object(&self) -> IntentionTarget {
        IntentionTarget::scene(self.config.object.clone())
    }

    /// One step of the mind: facts, decay, then the mode rules, in that order. Returns the
    /// intentions emitted at this step (a chain is one value).
    pub fn step(&mut self, percept: &Percept, dt: f32) -> Vec<Intention> {
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let (b, cu, calm) = (self.config.boldness, self.config.curiosity, self.config.calm);

        // 1. Facts.
        let mut moved = false;
        for f in percept.facts.iter().filter(|f| f.target == self.config.object) {
            match f.kind.as_str() {
                "appeared" => {
                    self.state.curiosity += 0.5 + 0.4 * (cu - 0.5);
                    self.state.seen = true;
                }
                "seen" => self.state.seen = true,
                "moved" => {
                    self.state.fear += 0.6 + 0.6 * (0.5 - b);
                    self.state.curiosity *= 0.5;
                    self.state.seen = true;
                    moved = true;
                }
                _ => {}
            }
        }

        // 2. Decay.
        self.state.fear -= 0.1 * dt * (0.5 + calm);
        if percept.moving {
            self.state.fatigue += 0.04 * dt;
        } else {
            self.state.fatigue -= 0.01 * dt;
        }
        self.state.curiosity = clamp01(self.state.curiosity);
        self.state.fear = clamp01(self.state.fear);
        self.state.fatigue = clamp01(self.state.fatigue);

        // 3. Mode: what the body reported first, then the alarm, then curiosity.
        let mut looked = false;
        for e in &percept.events {
            match e {
                PerformerEvent::Finished { intention } if self.state.mode == Mode::Investigate && self.state.links.get(1).is_some_and(|l| l == intention) => {
                    looked = true;
                }
                PerformerEvent::Finished { intention } if self.state.mode == Mode::Alarmed && self.state.rest.as_deref() == Some(intention) => {
                    self.state.mode = Mode::Settled;
                    self.state.rest = None;
                }
                PerformerEvent::Unserved { intention, .. } if self.state.links.iter().any(|l| l == intention) => {
                    self.state.mode = Mode::Watch;
                    self.state.links.clear();
                    self.state.rest = None;
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        let (c, f) = (self.state.curiosity, self.state.fear);
        if moved && f >= 0.3 && matches!(self.state.mode, Mode::Watch | Mode::Investigate) {
            self.state.mode = Mode::Alarmed;
            let ids: Vec<String> = (0..4).map(|_| self.next_id()).collect();
            let rest = Intention::new(ids[3].clone(), "rest").with_manner("urgency", 0.0);
            let look = Intention::new(ids[2].clone(), "look").with_target(self.object()).with_manner("caution", f).with_then(rest);
            let retreat =
                Intention::new(ids[1].clone(), "retreat").with_target(self.object()).with_manner("urgency", f).with_preempt(Preempt::Hard).with_then(look);
            let startle =
                Intention::new(ids[0].clone(), "startle").with_target(self.object()).with_manner("urgency", 1.0).with_preempt(Preempt::Hard).with_then(retreat);
            self.state.rest = Some(ids[3].clone());
            self.state.links = ids;
            out.push(startle);
        } else if self.state.mode == Mode::Watch && self.state.seen && c - f >= 0.2 {
            self.state.mode = Mode::Investigate;
            let ids: Vec<String> = (0..2).map(|_| self.next_id()).collect();
            let caution = clamp01(f + 0.5 * (1.0 - b));
            let look = Intention::new(ids[1].clone(), "look").with_target(self.object()).with_manner("caution", caution);
            let investigate = Intention::new(ids[0].clone(), "investigate")
                .with_target(self.object())
                .with_manner("caution", caution)
                .with_manner("urgency", 0.2)
                .with_manner("enthusiasm", c)
                .with_then(look);
            self.state.links = ids;
            out.push(investigate);
        } else if looked && self.state.mode == Mode::Investigate {
            // The investigation ran to its end (walk, then look): rest.
            self.state.mode = Mode::Settled;
            let id = self.next_id();
            self.state.rest = Some(id.clone());
            self.state.links = vec![id.clone()];
            out.push(Intention::new(id, "rest").with_manner("urgency", 0.0));
        }
        out
    }
}
