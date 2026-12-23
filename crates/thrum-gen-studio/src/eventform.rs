//! The event-creation form: one set of fields per event type, turned into the JSON the command
//! layer's `event.apply` accepts.

use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use thrum_gen_core::CreatureDocument;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EventType {
    #[default]
    TimeAdvance,
    Growth,
    Nutrition,
    Environment,
    Activity,
    Injury,
    Recovery,
    Conditioning,
    Cosmetic,
    RareActivation,
}

impl EventType {
    pub const ALL: [EventType; 10] = [
        EventType::TimeAdvance,
        EventType::Growth,
        EventType::Nutrition,
        EventType::Environment,
        EventType::Activity,
        EventType::Injury,
        EventType::Recovery,
        EventType::Conditioning,
        EventType::Cosmetic,
        EventType::RareActivation,
    ];

    /// The `type` string of the event envelope.
    pub fn name(self) -> &'static str {
        match self {
            EventType::TimeAdvance => "time_advance",
            EventType::Growth => "growth",
            EventType::Nutrition => "nutrition",
            EventType::Environment => "environment",
            EventType::Activity => "activity",
            EventType::Injury => "injury",
            EventType::Recovery => "recovery",
            EventType::Conditioning => "conditioning",
            EventType::Cosmetic => "cosmetic",
            EventType::RareActivation => "rare_activation",
        }
    }
}

pub const INJURY_KINDS: [&str; 4] = ["scar", "truncate", "loss", "fracture"];
pub const COSMETIC_KINDS: [&str; 4] = ["marking", "dye", "tag", "band"];

/// All fields of every event type; only those of `kind` are used.
#[derive(Clone, Debug, PartialEq)]
pub struct EventForm {
    pub kind: EventType,
    pub ticks: u64,
    pub amount: f64,
    pub quality: f64,
    pub duration: u32,
    pub factor: String,
    pub activity: String,
    pub intensity: f64,
    pub target: String,
    pub injury: String,
    pub severity: f64,
    pub injury_id: String,
    pub behavior: String,
    pub strength: f64,
    pub cosmetic: String,
    pub color: String,
    pub size: f64,
    pub feature: String,
    pub use_position: bool,
    pub at_t: f64,
    pub at_angle: f64,
    pub at_depth: f64,
}

impl Default for EventForm {
    fn default() -> Self {
        EventForm {
            kind: EventType::TimeAdvance,
            ticks: 50,
            amount: 0.1,
            quality: 1.0,
            duration: 50,
            factor: "cold".into(),
            activity: "swimming".into(),
            intensity: 0.5,
            target: "torso".into(),
            injury: "scar".into(),
            severity: 0.5,
            injury_id: String::new(),
            behavior: "bold".into(),
            strength: 0.5,
            cosmetic: "marking".into(),
            color: "#3060d0".into(),
            size: 0.03,
            feature: String::new(),
            use_position: false,
            at_t: 0.5,
            at_angle: 0.25,
            at_depth: 1.0,
        }
    }
}

impl EventForm {
    fn position(&self) -> Option<Value> {
        self.use_position.then(|| json!({ "t": self.at_t, "angle": self.at_angle, "depth": self.at_depth }))
    }

    /// The event as the `{ "type": ..., "params": { ... } }` object that `event.apply` takes.
    pub fn to_json(&self) -> Value {
        let mut params = Map::new();
        match self.kind {
            EventType::TimeAdvance => {
                params.insert("ticks".into(), json!(self.ticks));
            }
            EventType::Growth => {
                params.insert("amount".into(), json!(self.amount));
            }
            EventType::Nutrition => {
                params.insert("quality".into(), json!(self.quality));
                params.insert("duration".into(), json!(self.duration));
            }
            EventType::Environment => {
                params.insert("factor".into(), json!(self.factor));
                params.insert("intensity".into(), json!(self.intensity));
                params.insert("duration".into(), json!(self.duration));
            }
            EventType::Activity => {
                params.insert("activity".into(), json!(self.activity));
                params.insert("intensity".into(), json!(self.intensity));
                params.insert("duration".into(), json!(self.duration));
            }
            EventType::Injury => {
                params.insert("target".into(), json!(self.target));
                params.insert("injury".into(), json!(self.injury));
                params.insert("severity".into(), json!(self.severity));
                if let Some(at) = self.position() {
                    params.insert("at".into(), at);
                }
            }
            EventType::Recovery => {
                params.insert("injury_id".into(), json!(self.injury_id));
                params.insert("amount".into(), json!(self.amount));
            }
            EventType::Conditioning => {
                params.insert("behavior".into(), json!(self.behavior));
                params.insert("strength".into(), json!(self.strength));
            }
            EventType::Cosmetic => {
                params.insert("target".into(), json!(self.target));
                params.insert("cosmetic".into(), json!(self.cosmetic));
                params.insert("color".into(), json!(self.color));
                if let Some(at) = self.position() {
                    params.insert("at".into(), at);
                }
                params.insert("size".into(), json!(self.size));
            }
            EventType::RareActivation => {
                params.insert("feature".into(), json!(self.feature));
            }
        }
        json!({ "type": self.kind.name(), "params": params })
    }
}

/// Values the form offers for its selectors, taken from the creature's species and state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormOptions {
    pub nodes: Vec<String>,
    pub features: Vec<String>,
    pub rare_features: Vec<String>,
    pub factors: Vec<String>,
    pub activities: Vec<String>,
    pub behaviors: Vec<String>,
    pub injuries: Vec<String>,
}

fn keys_of(doc: &CreatureDocument, event: &str) -> Vec<String> {
    let Ok(species) = doc.inline_species() else { return Vec::new() };
    let set: BTreeSet<&str> = species.responses.iter().filter(|r| r.event == event).map(|r| r.key.as_str()).collect();
    set.into_iter().map(str::to_string).collect()
}

impl FormOptions {
    /// `nodes` are the anatomical node ids (from `anatomy.nodes`).
    pub fn from_doc(doc: &CreatureDocument, nodes: Vec<String>) -> FormOptions {
        let species = doc.inline_species().ok();
        FormOptions {
            nodes,
            features: species.map(|s| s.features.iter().map(|f| f.id.clone()).collect()).unwrap_or_default(),
            rare_features: species.map(|s| s.features.iter().filter(|f| f.rare).map(|f| f.id.clone()).collect()).unwrap_or_default(),
            factors: keys_of(doc, "environment"),
            activities: keys_of(doc, "activity"),
            behaviors: keys_of(doc, "conditioning"),
            injuries: doc.development.injuries.iter().map(|i| i.id.clone()).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thrum_gen_runtime::creature::parse_event_inputs;

    #[test]
    fn every_event_type_produces_json_the_runtime_accepts() {
        for kind in EventType::ALL {
            let form = EventForm { kind, injury_id: "ev-0001".into(), feature: "horns".into(), ..EventForm::default() };
            let value = form.to_json();
            assert_eq!(value["type"], json!(kind.name()));
            let inputs = parse_event_inputs(value.clone()).unwrap_or_else(|e| panic!("{}: {e}", kind.name()));
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].kind.type_name(), kind.name(), "{value}");
        }
    }
}
