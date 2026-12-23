//! Thrum's motor intent as the vendored performer's intentions.
//!
//! The repertoire of a generated creature serves these intention kinds: `idle`, `investigate`
//! (walk to a target and inspect it), `look`, `startle`, `retreat`, `rest`. Thrum's motor kinds map
//! onto them as follows. `Approach` and `Wander` walk with `investigate`, `Flee` backs away with
//! `retreat` at high urgency, and `Observe` stands with `idle` while the attention slot looks.
//!
//! Manner keys are the ones the vendored style reads: `caution` (from fear), `urgency` (from
//! arousal, raised to 0.8 for a flee) and `enthusiasm` (from mood).

use glam::Vec3;
use thrum_core::def::IntentKind;
use thrum_core::intent::MotorIntent;
use thrum_gen_behaviour::{Intention, IntentionTarget};

/// Fields with no counterpart in the vendored performer, listed once in the notes of a performer.
pub(crate) const UNMAPPED: &str =
    "no counterpart in the vendored performer, ignored: speed, face_focus, focus_id, crouch, lean, head_height, ears, tail, tail_wag, attention";

/// The intentions one motor intent asks for this tick.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Requests {
    /// Drives the body slot.
    pub body: Intention,
    /// Drives the attention slot (a gaze at the focus), when there is a focus.
    pub look: Option<Intention>,
    /// Drives the reflex slot, on ticks with a startle impulse.
    pub startle: Option<Intention>,
}

fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn finite(p: Option<Vec3>) -> Option<Vec3> {
    p.filter(|v| v.is_finite())
}

fn target(p: Vec3) -> IntentionTarget {
    IntentionTarget::point(p.to_array())
}

/// The body intention of a kind and its target, or `idle` when the kind has no target to walk to.
fn body_of(kind: IntentKind, focus: Option<Vec3>, travel: Option<Vec3>) -> (&'static str, Option<Vec3>) {
    match kind {
        // The performance stack has no backflip; it stands in place for one.
        IntentKind::Idle | IntentKind::Observe | IntentKind::Backflip => ("idle", None),
        IntentKind::Approach => match travel.or(focus) {
            Some(p) => ("investigate", Some(p)),
            None => ("idle", None),
        },
        IntentKind::Wander => match travel {
            Some(p) => ("investigate", Some(p)),
            None => ("idle", None),
        },
        IntentKind::Investigate => match focus.or(travel) {
            Some(p) => ("investigate", Some(p)),
            None => ("idle", None),
        },
        IntentKind::Retreat | IntentKind::Flee => match focus {
            Some(p) => ("retreat", Some(p)),
            None => ("idle", None),
        },
        IntentKind::Rest => ("rest", None),
        // A drive's travel to a point is the same walk as wandering to one.
        IntentKind::Travel => match travel {
            Some(p) => ("investigate", Some(p)),
            None => ("idle", None),
        },
    }
}

/// The intentions for `intent` at performer tick `tick` (the tick number makes startle ids unique).
pub(crate) fn requests(intent: &MotorIntent, tick: u64) -> Requests {
    let focus = finite(intent.focus);
    let travel = finite(intent.move_target);
    let caution = unit(intent.fear);
    let urgency = match intent.kind {
        IntentKind::Flee => unit(intent.arousal).max(0.8),
        _ => unit(intent.arousal),
    };
    let enthusiasm = unit((intent.mood + 1.0) * 0.5);

    let (kind, at) = body_of(intent.kind, focus, travel);
    let mut body = Intention::new(format!("body.{}", intent.intent_id), kind)
        .with_manner("caution", caution)
        .with_manner("urgency", urgency)
        .with_manner("enthusiasm", enthusiasm);
    if let Some(p) = at {
        body = body.with_target(target(p));
    }

    let look = focus.map(|p| Intention::new(format!("look.{}", intent.intent_id), "look").with_target(target(p)).with_manner("caution", caution));

    let startle = (intent.startle.is_finite() && intent.startle > 0.0)
        .then(|| Intention::new(format!("startle.{tick}"), "startle").with_manner("urgency", unit(intent.startle)));

    Requests { body, look, startle }
}
