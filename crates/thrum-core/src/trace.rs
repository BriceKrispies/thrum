//! Structured records of the causal pipeline:
//! Stimulus -> Perception -> Internal State -> Intent -> Motor Control -> Movement -> Feedback.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Stimulus,
    Perception,
    State,
    Intent,
    Motor,
    Movement,
    Feedback,
    System,
}

/// One meaningful state change or decision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceEvent {
    pub tick: u64,
    /// Creature id, or empty for world-level events.
    pub creature: String,
    pub stage: Stage,
    /// Stable machine-readable kind, e.g. `intent.change`.
    pub kind: String,
    /// One-line human-readable summary.
    pub summary: String,
    /// What caused it: the `kind` (or object id) of the upstream event, if known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cause: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub data: serde_json::Value,
}

impl TraceEvent {
    pub fn new(tick: u64, creature: &str, stage: Stage, kind: &str, summary: impl Into<String>) -> Self {
        Self {
            tick,
            creature: creature.to_string(),
            stage,
            kind: kind.to_string(),
            summary: summary.into(),
            cause: String::new(),
            data: serde_json::Value::Null,
        }
    }
    pub fn cause(mut self, cause: impl Into<String>) -> Self {
        self.cause = cause.into();
        self
    }
    pub fn data(mut self, data: serde_json::Value) -> Self {
        self.data = data;
        self
    }
}
