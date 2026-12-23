//! Internal state: a few continuous variables that the situation produces and the face reads.
//!
//! The state is a set-point plus transients. The set-point comes from the situation that holds
//! for the whole request: body effort (gait and speed), the creature's condition (fatigue from
//! nutrition, youth, old age) and its personality, plus an optional named emotion as a bias. The
//! transients come from what the creature attends to: fixating something salient and novel
//! raises arousal and curiosity, and moves comfort up for a bold creature and down for a timid
//! one; each impulse decays exponentially. Both are pure functions of the request and of time.

use super::Clock;
use crate::params::P;

/// The internal state. `comfort` is valence, `-1..1`; the others are `0..1`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct State {
    pub arousal: f32,
    pub comfort: f32,
    pub fatigue: f32,
    pub curiosity: f32,
}

/// The state a creature at rest, in good condition and of average temperament settles to; the
/// face mappings are offsets from it, so such a creature's face is its bind face.
pub(crate) const REFERENCE: State = State { arousal: 0.35, comfort: 0.2, fatigue: 0.0, curiosity: 0.5 };

/// Decay times (s) of attention transients.
const TAU_AROUSAL: f32 = 2.5;
const TAU_COMFORT: f32 = 3.0;
const TAU_CURIOSITY: f32 = 4.0;
/// Time (s) over which walking effort tires a creature in live evaluation.
const TAU_TIRING: f32 = 120.0;

impl State {
    pub fn clamped(self) -> State {
        State {
            arousal: self.arousal.clamp(0.0, 1.0),
            comfort: self.comfort.clamp(-1.0, 1.0),
            fatigue: self.fatigue.clamp(0.0, 1.0),
            curiosity: self.curiosity.clamp(0.0, 1.0),
        }
    }
}

/// What holds for the whole request.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Situation {
    /// Body effort `0..1`: about 0.3 for a walk, 0.85 for a run, near zero standing.
    pub effort: f32,
}

/// The bias a named emotion at intensity `i` puts on the state.
pub(crate) fn emotion_bias(name: &str, i: f32) -> State {
    let (a, v, f, c) = match name {
        "curiosity" => (0.15, 0.0, 0.0, 0.45),
        "happiness" => (0.15, 0.6, 0.0, 0.0),
        "fear" => (0.5, -0.7, 0.0, -0.25),
        "anger" => (0.45, -0.6, 0.0, -0.1),
        "fatigue" => (-0.3, -0.1, 0.5, -0.2),
        "affection" => (-0.15, 0.6, 0.0, 0.0),
        "alertness" => (0.45, 0.0, 0.0, 0.15),
        _ => (0.0, 0.0, 0.0, 0.0),
    };
    State { arousal: a * i, comfort: v * i, fatigue: f * i, curiosity: c * i }
}

/// The set-point: the state the situation settles to with nothing in particular attended.
///
/// * arousal: personality energy and boldness set the base, effort raises it, fatigue and old
///   age lower it, youth raises it;
/// * comfort: calm and sociability raise it, fatigue and effort beyond a trot lower it;
/// * fatigue: the creature's condition (`state.fatigue`, from nutrition) and old age, plus the
///   cost of effort for a low-energy creature;
/// * curiosity: the personality trait, lowered by fatigue and by hard effort (a running creature
///   watches its path).
pub(crate) fn set_point(p: &P, s: &Situation, bias: State) -> State {
    let e = s.effort;
    let youth = 1.0 - p.growth;
    let fatigue = 0.8 * p.fatigue + 0.35 * p.elder + 0.25 * (e - 0.3).max(0.0) * (1.5 - p.energy);
    let arousal = 0.35 + 0.25 * (p.energy - 0.5) + 0.1 * (0.5 - p.calm) + 0.4 * (e - 0.08).max(0.0) - 0.3 * fatigue - 0.1 * p.elder + 0.12 * youth;
    let comfort = 0.2 + 0.3 * (p.calm - 0.5) + 0.2 * (p.sociability - 0.5) - 0.5 * fatigue - 0.3 * (e - 0.5).max(0.0);
    let curiosity = 0.5 + 0.7 * (p.curiosity - 0.5) - 0.3 * fatigue - 0.3 * (e - 0.4).max(0.0) + 0.1 * youth;
    State { arousal: arousal + bias.arousal, comfort: comfort + bias.comfort, fatigue: fatigue + bias.fatigue, curiosity: curiosity + bias.curiosity }.clamped()
}

/// An attention impulse: at `time` the creature began fixating something of salience times
/// novelty `drive`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Impulse {
    pub time: f32,
    pub drive: f32,
}

/// How strongly an impulse of drive 1 moves each variable. Timid creatures are roused more by
/// novelty and find it less comfortable; bold ones are roused less and enjoy it.
fn gains(p: &P) -> (f32, f32, f32) {
    let arousal = 0.12 * (1.0 + 0.6 * (0.5 - p.boldness));
    let comfort = 0.15 * (p.boldness - 0.4);
    let curiosity = 0.1 * (0.6 + 0.8 * p.curiosity);
    (arousal, comfort, curiosity)
}

/// Sum of decayed impulses at `t`. In a loop the sum is the exactly periodic solution: every
/// impulse repeats each period, so its tail is the geometric series over earlier periods.
fn decayed(impulses: &[Impulse], t: f32, tau: f32, clock: Clock) -> f32 {
    match clock {
        Clock::Loop(period) => {
            let wrap = 1.0 / (1.0 - (-period / tau).exp());
            impulses
                .iter()
                .map(|k| {
                    let dt = (t - k.time).rem_euclid(period);
                    k.drive * (-dt / tau).exp() * wrap
                })
                .sum()
        }
        Clock::Live => impulses.iter().filter(|k| k.time <= t).map(|k| k.drive * (-(t - k.time) / tau).exp()).sum(),
    }
}

/// The state at time `t`: the set-point, the slow tiring of live effort, and the attention
/// transients.
pub(crate) fn at(p: &P, s: &Situation, base: State, impulses: &[Impulse], t: f32, clock: Clock) -> State {
    let (ga, gv, gc) = gains(p);
    let tiring = match clock {
        Clock::Live => 0.2 * (s.effort - 0.2).max(0.0) * (1.2 - p.energy) * (1.0 - (-t.max(0.0) / TAU_TIRING).exp()),
        Clock::Loop(_) => 0.0,
    };
    State {
        arousal: base.arousal + ga * decayed(impulses, t, TAU_AROUSAL, clock) - 0.3 * tiring,
        comfort: base.comfort + gv * decayed(impulses, t, TAU_COMFORT, clock),
        fatigue: base.fatigue + tiring,
        curiosity: base.curiosity + gc * decayed(impulses, t, TAU_CURIOSITY, clock),
    }
    .clamped()
}
