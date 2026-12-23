//! The adapter from a stimulus reaction to an intention (docs/performer.md section 16). This crate
//! does not depend on `thrum-gen-animation`; the caller passes the fields of its `Reaction` and
//! `Stimulus` as plain values.

use thrum_gen_intent::{Intention, IntentionTarget, Preempt};

/// The fields of `thrum_gen_animation::Reaction` and of its stimulus that the rules read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReactionView<'a> {
    /// The reaction's emotion name.
    pub emotion: &'a str,
    /// The reaction's emotion intensity, `0..1`.
    pub emotion_intensity: f32,
    /// The reaction's animation hint.
    pub animation: &'a str,
    /// The reaction's approach, `-1..1`.
    pub approach: f32,
    /// The stimulus kind (`loud_noise`, `threat`, `play`, `owner`, ...).
    pub stimulus: &'a str,
    /// The stimulus intensity, `0..1`.
    pub intensity: f32,
}

/// The intention for a reaction: rules in order, the first match wins, and
/// `emotion.<name> = intensity` is added to the manner in every row. `recovery_seconds` is a
/// duration and is not carried.
pub fn intention_from_reaction(r: &ReactionView, target: Option<IntentionTarget>, id: String) -> Intention {
    let x = if r.intensity.is_finite() { r.intensity.clamp(0.0, 1.0) } else { 0.0 };
    let a = if r.approach.is_finite() { r.approach } else { 0.0 };
    let fearful = r.emotion == "fear" && r.emotion_intensity >= 0.7;
    let (kind, preempt, manner): (&str, Preempt, Vec<(&str, f32)>) = if a <= -0.15 && fearful && matches!(r.stimulus, "loud_noise" | "threat") {
        ("startle", Preempt::Hard, vec![("urgency", x)])
    } else if a <= -0.15 {
        ("retreat", Preempt::Soft, vec![("urgency", (-a).clamp(0.0, 1.0)), ("caution", x)])
    } else if r.emotion == "fatigue" || r.animation == "rest" || r.animation == "sit" {
        ("rest", Preempt::Soft, vec![("urgency", 0.0)])
    } else if r.stimulus == "play" {
        ("play", Preempt::Soft, vec![("enthusiasm", x)])
    } else if r.stimulus == "owner" && a >= 0.15 {
        ("greet", Preempt::Soft, vec![("enthusiasm", x)])
    } else if r.emotion == "curiosity" && a >= 0.15 {
        ("investigate", Preempt::Soft, vec![("enthusiasm", x), ("caution", (1.0 - a).clamp(0.0, 1.0))])
    } else if a >= 0.15 {
        ("approach", Preempt::Soft, vec![("urgency", a.clamp(0.0, 1.0)), ("enthusiasm", x)])
    } else if r.animation == "look" {
        ("look", Preempt::Soft, vec![("urgency", x)])
    } else if r.emotion != "neutral" {
        ("express", Preempt::Soft, Vec::new())
    } else {
        ("idle", Preempt::Soft, Vec::new())
    };
    let mut i = Intention::new(id, kind).with_preempt(preempt);
    i.target = target;
    for (k, v) in manner {
        i.manner.insert(k.to_string(), v);
    }
    i.manner.insert(format!("emotion.{}", r.emotion), x);
    i
}
