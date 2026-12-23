//! Reactions: a stimulus and the creature's personality and state decide the emotion,
//! the animation to play, the direction of movement and how long recovery takes.
//!
//! The mapping is a pure function of its inputs. The table is in `docs/animation.md`.

use crate::params::{AnimParams, P};
use serde::Serialize;
use thrum_gen_core::Emotion;

/// Something that happened to the creature.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stimulus {
    /// `stranger`, `owner`, `food`, `loud_noise`, `threat`, `play`, `touch` or `rest`.
    pub kind: String,
    /// `0..1`.
    pub intensity: f32,
}

/// The creature's response to a [`Stimulus`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reaction {
    pub emotion: Emotion,
    /// An animation name valid for every body plan: `idle`, `walk`, `run`, `sit`, `rest`, `look`.
    pub animation: String,
    /// `-1` retreat to `1` approach.
    pub approach: f32,
    /// Seconds until the creature is back to its baseline.
    pub recovery_seconds: f32,
}

fn out(name: &str, intensity: f32, animation: &str, approach: f32, recovery: f32) -> Reaction {
    Reaction {
        emotion: Emotion { name: name.to_string(), intensity: intensity.clamp(0.0, 1.0) },
        animation: animation.to_string(),
        approach: approach.clamp(-1.0, 1.0),
        recovery_seconds: recovery.max(0.0),
    }
}

/// Map a stimulus to a reaction. Unknown stimulus kinds produce a neutral idle with no
/// movement and no recovery time.
///
/// Personality comes from `personality.*`, state from `state.fatigue` (`0..1`) and
/// `social.bonding` (`-1..1`); missing values count as 0.5, 0 and 0.
pub fn react(params: &AnimParams, stimulus: &Stimulus) -> Reaction {
    let p = P::parse(params);
    let x = if stimulus.intensity.is_finite() { stimulus.intensity.clamp(0.0, 1.0) } else { 0.0 };
    let (b, s, e, cu, k, af) = (p.boldness, p.sociability, p.energy, p.curiosity, p.calm, p.affection);
    let fatigue = p.fatigue;
    let bond = 0.5 + 0.5 * p.bonding;
    // Courage: how well the creature holds its ground against something frightening.
    let c = 0.6 * b + 0.4 * k;
    // Openness: how willing it is to engage with something unknown.
    let o = 0.45 * b + 0.35 * cu + 0.2 * s;

    match stimulus.kind.as_str() {
        "loud_noise" => {
            if c < 0.5 {
                let i = x * (1.2 - c);
                let animation = if i > 0.7 && fatigue < 0.7 && e >= 0.3 { "run" } else { "walk" };
                out("fear", i, animation, -(0.4 + 0.6 * x) * (1.0 - c), (3.0 + 10.0 * (1.0 - c)) * (0.4 + 0.6 * x) * (1.0 + 0.5 * fatigue))
            } else {
                out("alertness", x * (0.4 + 0.6 * c), "look", 0.2 * (2.0 * c - 1.0), (0.8 + 2.0 * (1.0 - c)) * (0.4 + 0.6 * x))
            }
        }
        "stranger" => {
            if o >= 0.5 {
                let animation = if o > 0.65 { "walk" } else { "look" };
                out("curiosity", x * (0.4 + 0.6 * o), animation, (o - 0.5) * 2.0 * (0.3 + 0.7 * x), 1.0 + 3.0 * (1.0 - o))
            } else {
                let i = x * (0.3 + 1.4 * (0.5 - o));
                let animation = if i > 0.8 && fatigue < 0.7 { "run" } else { "walk" };
                out("fear", i, animation, -(0.5 - o) * 2.0 * (0.3 + 0.7 * x), (3.0 + 18.0 * (0.5 - o)) * (0.4 + 0.6 * x) * (1.0 + 0.5 * fatigue))
            }
        }
        "owner" => {
            if p.bonding < -0.5 {
                out("fear", x * 0.5 * -p.bonding, "walk", -0.5 * x, 4.0 * (1.0 + 0.5 * fatigue))
            } else {
                let i = x * (0.3 + 0.7 * (0.5 * s + 0.5 * af)) * (0.4 + 1.2 * bond);
                let approach = bond * (0.5 + 0.5 * s) * (0.4 + 0.6 * x) * (1.0 - 0.5 * fatigue);
                let animation = if approach > 0.3 { "walk" } else { "idle" };
                out("affection", i, animation, approach, 1.0 + 2.0 * (1.0 - e))
            }
        }
        "food" => {
            if b < 0.3 {
                out("curiosity", x * (0.4 + 0.4 * cu), "walk", 0.3 * x, 2.0)
            } else {
                out("happiness", x * (0.4 + 0.6 * e), "walk", x * (0.5 + 0.5 * e), 1.0 + 2.0 * (1.0 - e))
            }
        }
        "threat" => {
            if c >= 0.6 && x > 0.5 {
                out("anger", x * (0.3 + 0.7 * c), "idle", 0.2 + 0.5 * (c - 0.6) * 2.0, (2.0 + 4.0 * (1.0 - k)) * (0.5 + 0.5 * x))
            } else {
                let i = x * (1.3 - c);
                let animation = if i > 0.7 && fatigue < 0.7 { "run" } else { "walk" };
                out("fear", i, animation, -(0.5 + 0.5 * x) * (1.0 - 0.5 * c), (3.0 + 10.0 * (1.0 - c)) * (0.4 + 0.6 * x) * (1.0 + 0.5 * fatigue))
            }
        }
        "play" => {
            let i = x * (0.3 + 0.7 * (0.5 * e + 0.5 * s)) * (1.0 - 0.6 * fatigue);
            let animation = if fatigue > 0.8 {
                "idle"
            } else if e > 0.65 {
                "run"
            } else {
                "walk"
            };
            out("happiness", i, animation, x * (0.3 + 0.7 * s) * (1.0 - 0.5 * fatigue), 1.0 + 2.0 * (1.0 - e))
        }
        "touch" => {
            if b < 0.3 && af < 0.4 {
                out("alertness", x * 0.6, "idle", -0.3 * x, 1.0 + 2.0 * (1.0 - b))
            } else {
                out("affection", x * (0.3 + 0.7 * af), "idle", (af - 0.3) * x, 1.0 + 2.0 * (1.0 - e))
            }
        }
        "rest" => {
            let i = x * (0.4 + 0.5 * fatigue + 0.3 * (1.0 - e));
            let animation = if fatigue > 0.5 || x > 0.6 { "rest" } else { "sit" };
            out("fatigue", i, animation, 0.0, 2.0 + 4.0 * k)
        }
        _ => out("neutral", 0.0, "idle", 0.0, 0.0),
    }
}
