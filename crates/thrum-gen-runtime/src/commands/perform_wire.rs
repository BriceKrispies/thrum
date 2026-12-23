//! The one place a creature mind and the performer meet (docs/performer.md sections 11 and 15).
//!
//! The mind is `thrum_gen_mind_demo::Mind`: it reads `thrum_gen_intent::Percept` values and writes
//! `thrum_gen_intent::Intention` values. Everything that crosses between it and the performer is
//! built here, from those types only: the percept comes from `Performer::percept`, the scene facts
//! are computed from positions the runtime knows, and the mind's drives become the performer's
//! `Condition` before each plan.

use std::collections::BTreeMap;
use thrum_gen_behaviour::{bearing_to, distance_to, Condition, Intended, Performer, Personality};
use thrum_gen_core::Result;
use thrum_gen_intent::{Intention, Percept, SceneFact};
use thrum_gen_mind_demo::{Mind, MindConfig, SceneScript};

/// The demonstration scene's one object: where it is, and whether and where it moves. The mind's
/// facts about it come from `thrum_gen_mind_demo::SceneScript`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ObjectScript {
    pub name: String,
    pub start: [f32; 3],
    /// Where the object is after the move (`Moves` only).
    pub moved_to: [f32; 3],
    pub radius: f32,
    pub script: SceneScript,
}

impl ObjectScript {
    /// Seconds of the move; infinite for an object that stays still.
    pub fn moves_at_s(&self) -> f32 {
        match self.script {
            SceneScript::Moves => SceneScript::MOVE_STEP as f32 * 0.1,
            SceneScript::Still => f32::INFINITY,
        }
    }

    /// The object's position at `t` seconds.
    pub fn position_at(&self, t: f32) -> [f32; 3] {
        if t >= self.moves_at_s() {
            self.moved_to
        } else {
            self.start
        }
    }

    pub fn with_script(&self, script: SceneScript) -> ObjectScript {
        ObjectScript { script, ..self.clone() }
    }

    /// The facts the object reports at mind step `step`.
    pub fn facts(&self, performer: &Performer, step: u64, at: [f32; 3]) -> Vec<SceneFact> {
        self.script.fact_kinds(step).into_iter().map(|k| fact(performer, &self.name, k, at)).collect()
    }
}
/// A scene fact about `target` at `at`, seen from the performer's current state.
pub(crate) fn fact(performer: &Performer, target: &str, kind: &str, at: [f32; 3]) -> SceneFact {
    let s = performer.state();
    SceneFact { target: target.to_string(), kind: kind.to_string(), distance: distance_to(s.position, at), bearing_deg: bearing_to(s.position, s.heading, at) }
}

/// What one mind step did.
pub(crate) struct WireStep {
    pub percept: Percept,
    /// Each intention the mind emitted, with what the performer made of it.
    pub sent: Vec<(Intention, Intended)>,
}

/// A mind wired to a performer.
pub(crate) struct MindWire {
    mind: Mind,
}

impl MindWire {
    /// A mind whose own parameters are the creature's personality axes, watching `object`.
    pub fn new(axes: &Personality, object: &str) -> MindWire {
        MindWire { mind: Mind::new(MindConfig { boldness: axes.boldness, curiosity: axes.curiosity, calm: axes.calm, object: object.to_string() }) }
    }

    /// One mind step of `dt` seconds: the performer's percept with `facts`, the mind's step, the
    /// drives as the performer's condition, then each emitted intention to the performer.
    pub fn step(&mut self, performer: &mut Performer, facts: Vec<SceneFact>, dt: f32) -> Result<WireStep> {
        let percept = performer.percept(facts);
        let emitted = self.mind.step(&percept, dt);
        let drives = self.mind.state();
        performer.set_condition(Condition { fatigue: drives.fatigue, emotion: BTreeMap::from([("fear".to_string(), drives.fear)]) });
        let mut sent = Vec::new();
        for i in emitted {
            let outcome = performer.intend(i.clone())?;
            sent.push((i, outcome));
        }
        Ok(WireStep { percept, sent })
    }

    /// The mind's state, for tracing.
    pub fn drives(&self) -> serde_json::Value {
        serde_json::to_value(self.mind.state()).unwrap_or(serde_json::Value::Null)
    }
}
