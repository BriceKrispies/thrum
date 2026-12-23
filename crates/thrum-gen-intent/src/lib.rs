//! `thrum-gen-intent`: the only vocabulary shared by a creature mind and the performer
//! (docs/performer.md sections 2 and 4).
//!
//! A mind sends [`Intention`] values and reads [`Percept`] values. Nothing here names a
//! capability, a channel, a clip, a beat, a bone or a duration, so a mind written against this
//! crate cannot ask for any of them.
//!
//! Serialisation: data-carrying enums are internally tagged with `kind` in snake_case, structs
//! deny unknown fields, enums without data are plain strings, and optional fields at their
//! default are omitted from output.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{OntogenError, Result};

/// The intention kinds the documents define. Other kinds are allowed; a repertoire decides
/// whether it serves them.
pub const DEFINED_KINDS: &[&str] = &["idle", "investigate", "approach", "greet", "retreat", "express", "startle", "rest", "play", "navigate", "look"];

/// What a creature wants now, and loosely how. It carries no timing and no animation names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intention {
    /// Stable and unique per mind; used for tracing and for amends.
    pub id: String,
    /// An open string, validated against the repertoire.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<IntentionTarget>,
    /// How it is wanted; each value `0..1`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub manner: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "Preempt::is_soft")]
    pub preempt: Preempt,
    /// Performed when this intention finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<Box<Intention>>,
}

impl Intention {
    /// An intention of `kind` with no target, no manner, soft pre-emption and no `then`.
    pub fn new(id: impl Into<String>, kind: impl Into<String>) -> Intention {
        Intention { id: id.into(), kind: kind.into(), target: None, manner: BTreeMap::new(), preempt: Preempt::Soft, then: None }
    }

    pub fn with_target(mut self, target: IntentionTarget) -> Intention {
        self.target = Some(target);
        self
    }

    pub fn with_manner(mut self, key: impl Into<String>, value: f32) -> Intention {
        self.manner.insert(key.into(), value);
        self
    }

    pub fn with_preempt(mut self, preempt: Preempt) -> Intention {
        self.preempt = preempt;
        self
    }

    pub fn with_then(mut self, then: Intention) -> Intention {
        self.then = Some(Box::new(then));
        self
    }

    /// The manner value of `key`, or `default` when absent.
    pub fn manner_or(&self, key: &str, default: f32) -> f32 {
        self.manner.get(key).copied().unwrap_or(default)
    }

    /// This intention and every link of its `then` chain, in order.
    pub fn chain(&self) -> Vec<&Intention> {
        let mut out = vec![self];
        let mut at = self;
        while let Some(next) = at.then.as_deref() {
            out.push(next);
            at = next;
        }
        out
    }

    /// Structural validation of the whole chain: ids non-empty and distinct within the chain,
    /// kinds of the form `[a-z][a-z0-9_.-]*`, manner keys non-empty with finite values in `0..1`,
    /// targets finite and named.
    pub fn validate(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        for link in self.chain() {
            if link.id.trim().is_empty() {
                return Err(OntogenError::new("intent.id", "an intention has an empty id").hint("give every intention a stable id"));
            }
            if !ids.insert(link.id.as_str()) {
                return Err(OntogenError::new("intent.id", format!("id `{}` appears twice in one `then` chain", link.id))
                    .subject(link.id.as_str())
                    .hint("give every link of a chain its own id"));
            }
            if !is_kind(&link.kind) {
                return Err(OntogenError::new("intent.kind", format!("`{}` is not an intention kind", link.kind))
                    .subject(link.id.as_str())
                    .hint("kinds are lower-case words such as `investigate` or `look`"));
            }
            for (key, v) in &link.manner {
                if key.trim().is_empty() {
                    return Err(OntogenError::new("intent.manner", "a manner key is empty").subject(link.id.as_str()));
                }
                if !(v.is_finite() && (0.0..=1.0).contains(v)) {
                    return Err(OntogenError::new("intent.manner", format!("manner `{key}` = {v} is outside 0..1"))
                        .subject(link.id.as_str())
                        .subject(key.as_str())
                        .hint("manner values are fractions from 0 to 1"));
                }
            }
            if let Some(t) = &link.target {
                t.validate().map_err(|e| e.subject(link.id.as_str()))?;
            }
        }
        Ok(())
    }
}

/// True for `[a-z][a-z0-9_.-]*`.
pub fn is_kind(s: &str) -> bool {
    let mut b = s.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_lowercase()) && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c))
}

/// What an intention is about: a named scene target or a world point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IntentionTarget {
    /// `{"kind":"scene","name":"crate"}`
    Scene { name: String },
    /// `{"kind":"point","position":[x,y,z]}`
    Point { position: [f32; 3] },
}

impl IntentionTarget {
    pub fn scene(name: impl Into<String>) -> IntentionTarget {
        IntentionTarget::Scene { name: name.into() }
    }

    pub fn point(position: [f32; 3]) -> IntentionTarget {
        IntentionTarget::Point { position }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            IntentionTarget::Scene { name } if name.trim().is_empty() => {
                Err(OntogenError::new("intent.target", "a scene target names nothing").hint("name a target of the scene"))
            }
            IntentionTarget::Point { position } if position.iter().any(|v| !v.is_finite()) => {
                Err(OntogenError::new("intent.target", "a point target is not finite"))
            }
            _ => Ok(()),
        }
    }
}

/// How an intention treats the running instance of its slot (docs/performer.md section 2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preempt {
    /// Queue until the current intention and its `then` chain have finished.
    None,
    /// Leave the running instance at its next interrupt point.
    #[default]
    Soft,
    /// Leave within `max_latency`, except inside a protected span.
    Hard,
}

impl Preempt {
    pub fn is_soft(&self) -> bool {
        *self == Preempt::Soft
    }
}

/// The body's posture state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Posture {
    Standing,
    Sitting,
    Lying,
}

/// The exit rule applied when an instance was interrupted, as reported to a mind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExitMode {
    Play {},
    /// `factor` in `0.1..1`.
    Shorten {
        factor: f32,
    },
    Skip {},
}

/// Why a capability could not serve, or what was degraded in an adopted plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reason {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    pub code: String,
    pub detail: String,
}

impl Reason {
    pub fn new(capability: Option<&str>, code: &str, detail: impl Into<String>) -> Reason {
        Reason { capability: capability.map(str::to_string), code: code.to_string(), detail: detail.into() }
    }
}

/// What happened to an intention. A mind learns the body's progress only through these.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PerformerEvent {
    Started {
        intention: String,
    },
    /// The capability's goal condition holds.
    Reached {
        intention: String,
    },
    /// The instance, its exit included, has ended.
    Finished {
        intention: String,
    },
    /// `exit` is the rule that was applied.
    Interrupted {
        intention: String,
        by: String,
        exit: ExitMode,
    },
    Unserved {
        intention: String,
        reasons: Vec<Reason>,
    },
    /// Warnings of an adopted plan.
    Degraded {
        intention: String,
        issues: Vec<Reason>,
    },
}

impl PerformerEvent {
    /// The id of the intention the event is about.
    pub fn intention(&self) -> &str {
        match self {
            PerformerEvent::Started { intention }
            | PerformerEvent::Reached { intention }
            | PerformerEvent::Finished { intention }
            | PerformerEvent::Interrupted { intention, .. }
            | PerformerEvent::Unserved { intention, .. }
            | PerformerEvent::Degraded { intention, .. } => intention,
        }
    }
}

/// The runtime's report of the scene: `kind` is `seen` for a continuing fact, or an open string
/// such as `appeared` or `moved` for a change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneFact {
    pub target: String,
    pub kind: String,
    /// Metres from the creature.
    pub distance: f32,
    /// Degrees, signed, relative to the creature's heading.
    pub bearing_deg: f32,
}

impl SceneFact {
    pub fn validate(&self) -> Result<()> {
        if self.target.trim().is_empty() || self.kind.trim().is_empty() {
            return Err(OntogenError::new("intent.fact", "a scene fact names no target or no kind"));
        }
        if !(self.distance.is_finite() && self.distance >= 0.0 && self.bearing_deg.is_finite()) {
            return Err(
                OntogenError::new("intent.fact", format!("fact about `{}` has a non-finite or negative distance", self.target)).subject(self.target.as_str())
            );
        }
        Ok(())
    }
}

/// Everything a mind is told: where the body is, what state it is in, which of its intentions
/// the body is performing, what happened since the last percept and what the scene holds. There
/// is no progress and no phase.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Percept {
    /// The performer's clock.
    pub tick: u64,
    /// Root, world.
    pub position: [f32; 3],
    /// Degrees.
    pub heading: f32,
    pub posture: Posture,
    pub moving: bool,
    /// The body slot's intention id; `None` under the default intention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Since the previous percept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<PerformerEvent>,
    /// Supplied by the runtime.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<SceneFact>,
}

impl Percept {
    /// A percept of a still, standing body at the origin with nothing happening.
    pub fn at_rest(tick: u64) -> Percept {
        Percept { tick, position: [0.0; 3], heading: 0.0, posture: Posture::Standing, moving: false, current: None, events: Vec::new(), facts: Vec::new() }
    }

    pub fn validate(&self) -> Result<()> {
        if self.position.iter().any(|v| !v.is_finite()) || !self.heading.is_finite() {
            return Err(OntogenError::new("intent.percept", "the percept's position or heading is not finite"));
        }
        for f in &self.facts {
            f.validate()?;
        }
        Ok(())
    }
}
