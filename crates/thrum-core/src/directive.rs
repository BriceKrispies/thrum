//! Directives: a plain-language goal, resolved once into a [`Drive`]. A drive is plain
//! data. The mind pursues it, persists it in its state, and reads it back on replay, so
//! nothing here depends on the words that produced it.
//!
//! JSON forms: `goal` is internally tagged by `type` (`{"type":"travel","toward":"ball"}`,
//! `{"type":"stay"}`); `speed` and `until` are externally tagged (`{"fixed":0.5}`,
//! `{"ramp":{"from":0.3,"to":1.0,"seconds":4.0}}`, `"max"`, `"forever"`, `{"seconds":5.0}`,
//! `"arrived"`, `{"tired":0.8}`).
use crate::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A one-shot action: done once, on top of whatever drive is in force (a jump in the middle
/// of a sprint does not end the sprint).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Jump: from a standstill, a hop up; while running, a leap that carries the run's speed.
    Leap,
}

/// The manner keys a drive may set, each in [0, 1].
pub const MANNER_KEYS: [&str; 5] = ["urgency", "energy", "stealth", "caution", "playfulness"];

/// What a drive asks the creature to do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DriveGoal {
    /// Move along a heading (radians, 0 faces +Z), to a point, or towards a named object or
    /// creature. With none of them set, keep going in the direction the creature faces.
    Travel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<Vec3>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heading: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        toward: Option<String>,
    },
    /// Wander and sniff around the spot where the drive started, within `radius` metres.
    Explore { radius: f32 },
    /// Walk up to a named object or creature (`here` is the world origin).
    Approach { target: String },
    /// Back away from a named object or creature.
    Avoid { target: String },
    /// Play with a named object or creature: approach it with a playful manner.
    Play { target: String },
    /// Stand still, attending to the world.
    Stay,
    /// Settle and recover.
    Rest,
}

/// How fast the creature moves while the drive is in force. Values are fractions of the
/// creature's top speed in [0, 1]; the motor decides what a fraction means in metres per second.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SpeedProfile {
    /// Hold one speed.
    Fixed(f32),
    /// Move linearly from `from` to `to` over `seconds`, then hold `to`.
    Ramp { from: f32, to: f32, seconds: f32 },
    /// Full speed (1.0).
    Max,
}

/// When a drive ends on its own.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Until {
    /// Never, until cleared.
    Forever,
    /// After this many seconds in force (time spent preempted does not count).
    Seconds(f32),
    /// When the goal is reached (for goals with a point).
    Arrived,
    /// When fatigue reaches this level in [0, 1].
    Tired(f32),
}

fn until_forever() -> Until {
    Until::Forever
}

fn default_priority() -> f32 {
    0.5
}

/// A persistent goal the mind pursues while still reacting to the world.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drive {
    /// Unique within a creature; a drive with the same id replaces the earlier one.
    pub id: String,
    pub goal: DriveGoal,
    pub speed: SpeedProfile,
    /// Manner of movement, keys from [`MANNER_KEYS`], values in [0, 1]. Absent keys take the motor's defaults.
    #[serde(default)]
    pub manner: BTreeMap<String, f32>,
    #[serde(default = "until_forever")]
    pub until: Until,
    /// How strongly the drive competes with other intents, in [0, 1]. Reactive behaviour
    /// stronger than this preempts the drive.
    #[serde(default = "default_priority")]
    pub priority: f32,
}

impl Drive {
    /// Structural validation: finite values in range, non-empty ids and targets, known manner keys.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("drive id is empty".into());
        }
        let unit = |name: &str, v: f32| -> Result<(), String> {
            if v.is_finite() && (0.0..=1.0).contains(&v) {
                Ok(())
            } else {
                Err(format!("{name} must be within [0, 1], got {v}"))
            }
        };
        match self.speed {
            SpeedProfile::Fixed(v) => unit("speed", v)?,
            SpeedProfile::Ramp { from, to, seconds } => {
                unit("speed.ramp.from", from)?;
                unit("speed.ramp.to", to)?;
                if !(seconds.is_finite() && seconds > 0.0 && seconds <= 3600.0) {
                    return Err(format!("speed.ramp.seconds must be within (0, 3600], got {seconds}"));
                }
            }
            SpeedProfile::Max => {}
        }
        match self.until {
            Until::Forever | Until::Arrived => {}
            Until::Seconds(s) => {
                if !(s.is_finite() && s > 0.0 && s <= 3600.0) {
                    return Err(format!("until.seconds must be within (0, 3600], got {s}"));
                }
            }
            Until::Tired(f) => unit("until.tired", f)?,
        }
        unit("priority", self.priority)?;
        for (key, v) in &self.manner {
            if !MANNER_KEYS.contains(&key.as_str()) {
                return Err(format!("unknown manner `{key}`; known: {MANNER_KEYS:?}"));
            }
            unit(&format!("manner.{key}"), *v)?;
        }
        let target = |t: &str| -> Result<(), String> {
            if t.trim().is_empty() {
                Err("drive target is empty".into())
            } else {
                Ok(())
            }
        };
        match &self.goal {
            DriveGoal::Travel { to, heading, toward } => {
                if let Some(p) = to {
                    if !p.is_finite() {
                        return Err("travel.to is not finite".into());
                    }
                }
                if let Some(h) = heading {
                    if !h.is_finite() {
                        return Err("travel.heading is not finite".into());
                    }
                }
                if let Some(t) = toward {
                    target(t)?;
                }
            }
            DriveGoal::Explore { radius } => {
                if !(radius.is_finite() && *radius > 0.0 && *radius <= 50.0) {
                    return Err(format!("explore.radius must be within (0, 50] m, got {radius}"));
                }
            }
            DriveGoal::Approach { target: t } | DriveGoal::Avoid { target: t } | DriveGoal::Play { target: t } => target(t)?,
            DriveGoal::Stay | DriveGoal::Rest => {}
        }
        Ok(())
    }

    /// The manner value for `key`, or `default` when the drive does not set it.
    pub fn manner_or(&self, key: &str, default: f32) -> f32 {
        self.manner.get(key).copied().unwrap_or(default)
    }
}
