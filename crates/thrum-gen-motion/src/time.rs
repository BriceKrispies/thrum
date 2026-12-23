//! Time (docs/motion-ir.md section 4): beats, durations, time references, warps and the ease
//! functions.
//!
//! Every authored time is a [`TimeRef`] into a beat. A [`Timeline`] holds the beats resolved to
//! seconds; derived durations are filled in by a caller-supplied lookup, because only planning
//! knows when a locomotion, steps or leap source ends.

use crate::style::Style;
use crate::util::{is_false, is_linear_ease, is_start, is_zero};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};

/// Steps of the bisection that inverts a warp.
pub const WARP_INVERSE_STEPS: u32 = 24;
/// Steps of the bisection that solves the `back` and `anticipate` coefficient.
pub const BACK_STEPS: u32 = 24;
/// Steps of the bisection that solves a cubic-bezier timing function.
pub const BEZIER_STEPS: u32 = 8;
/// Slack allowed when checking that a resolved time lies inside the performance.
const RANGE_EPS: f32 = 1e-5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    pub beats: Vec<Beat>,
    pub looping: bool,
    /// The frame rate the performance is staged at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f32>,
    /// Keys land on whole frames (requires `fps`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub snap: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beat {
    pub id: String,
    pub label: String,
    pub duration: Duration,
    /// What this beat is for.
    pub purpose: String,
    /// Reached by the end of the beat.
    #[serde(default)]
    pub emotion: Option<EmotionKey>,
    /// Monotone eases only.
    #[serde(default, skip_serializing_if = "is_linear_ease")]
    pub warp: Ease,
    /// Per-beat style overrides (section 4.4).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub style: BTreeMap<String, f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmotionKey {
    pub name: String,
    pub intensity: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Duration {
    /// Seconds, > 0, divided by the style tempo.
    Fixed { seconds: f32 },
    /// Lasts until `pad` seconds after the planned end of `source` (section 4.2).
    Derived { source: String, pad: f32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    #[default]
    Start,
    End,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeRef {
    pub beat: String,
    /// `0..=1` across the beat.
    pub at: f32,
    /// Seconds; with `anchor = end`, seconds before the end of the beat.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset_s: f32,
    #[serde(default, skip_serializing_if = "is_start")]
    pub anchor: Anchor,
}

impl TimeRef {
    /// `at` across `beat`, start-anchored, no offset.
    pub fn new(beat: &str, at: f32) -> TimeRef {
        TimeRef { beat: beat.to_string(), at, offset_s: 0.0, anchor: Anchor::Start }
    }
    /// `seconds_before` the end of `beat`.
    pub fn before_end(beat: &str, seconds_before: f32) -> TimeRef {
        TimeRef { beat: beat.to_string(), at: 1.0, offset_s: seconds_before, anchor: Anchor::End }
    }
    /// The same reference moved by `seconds` (later when positive).
    pub fn shifted(&self, seconds: f32) -> TimeRef {
        let mut r = self.clone();
        match r.anchor {
            Anchor::Start => r.offset_s += seconds,
            Anchor::End => r.offset_s -= seconds,
        }
        r
    }
    /// A structural ordering key within the beat timeline, usable without resolving durations:
    /// (beat index, position in the beat, offset). End-anchored references sort at the end of
    /// their beat, earlier by their offset.
    pub fn order_key(&self, beat_index: usize) -> (usize, f32, f32) {
        match self.anchor {
            Anchor::Start => (beat_index, self.at, self.offset_s),
            Anchor::End => (beat_index, 1.0, -self.offset_s),
        }
    }
}

/// Compare two order keys with a total order on the floats.
pub fn cmp_order_keys(a: (usize, f32, f32), b: (usize, f32, f32)) -> std::cmp::Ordering {
    a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.total_cmp(&b.2))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    pub from: TimeRef,
    pub to: TimeRef,
}

impl Span {
    pub fn new(from: TimeRef, to: TimeRef) -> Span {
        Span { from, to }
    }
}

/// Shaped `0..1` progress (docs/motion-evaluation.md section 3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ease {
    Linear {},
    /// Slow in and slow out: `u^2 (3 - 2u)`.
    Smooth {},
    /// `u^p`.
    In {
        power: f32,
    },
    /// `1 - (1 - u)^p`.
    Out {
        power: f32,
    },
    /// `in` on the first half and its point mirror on the second.
    InOut {
        power: f32,
    },
    /// Passes the target by `overshoot` of the move, then returns.
    Back {
        overshoot: f32,
    },
    /// Moves away by `depth` of the move first.
    Anticipate {
        depth: f32,
    },
    /// The CSS cubic-bezier timing function.
    Bezier {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    },
    /// Stays on the first value until `until`, then `smooth`.
    Hold {
        until: f32,
    },
}

impl Default for Ease {
    fn default() -> Self {
        Ease::Linear {}
    }
}

fn smooth(u: f32) -> f32 {
    u * u * (3.0 - 2.0 * u)
}

/// `B(x) = x^2 ((c + 1) x - c)`, the curve under `back` and `anticipate`.
fn back_curve(c: f32, x: f32) -> f32 {
    x * x * ((c + 1.0) * x - c)
}

/// The coefficient `c` whose `B` dips to `-extreme` on `0..1` (so `back` peaks at
/// `1 + extreme`), by fixed bisection. The dip of `B` is `4c^3 / (27 (c + 1)^2)`.
pub fn back_coefficient(extreme: f32) -> f32 {
    if extreme.is_nan() || extreme <= 0.0 || !extreme.is_finite() {
        return 0.0;
    }
    let dip = |c: f32| 4.0 * c * c * c / (27.0 * (c + 1.0) * (c + 1.0));
    let mut lo = 0.0f32;
    let mut hi = (27.0 * extreme).max(1.0);
    for _ in 0..BACK_STEPS {
        let mid = 0.5 * (lo + hi);
        if dip(mid) < extreme {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, u: f32) -> f32 {
    let cubic = |p1: f32, p2: f32, s: f32| {
        let m = 1.0 - s;
        3.0 * m * m * s * p1 + 3.0 * m * s * s * p2 + s * s * s
    };
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    for _ in 0..BEZIER_STEPS {
        let mid = 0.5 * (lo + hi);
        if cubic(x1, x2, mid) < u {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    cubic(y1, y2, 0.5 * (lo + hi))
}

impl Ease {
    /// Progress at `u`, clamped to `0..=1`. Every ease maps 0 to exactly 0 and 1 to exactly 1.
    pub fn apply(&self, u: f32) -> f32 {
        if u.is_nan() || u <= 0.0 {
            return 0.0;
        }
        if u >= 1.0 {
            return 1.0;
        }
        match *self {
            Ease::Linear {} => u,
            Ease::Smooth {} => smooth(u),
            Ease::In { power } => u.powf(power),
            Ease::Out { power } => 1.0 - (1.0 - u).powf(power),
            Ease::InOut { power } => {
                if u < 0.5 {
                    0.5 * (2.0 * u).powf(power)
                } else {
                    1.0 - 0.5 * (2.0 * (1.0 - u)).powf(power)
                }
            }
            Ease::Back { overshoot } => 1.0 - back_curve(back_coefficient(overshoot), 1.0 - u),
            Ease::Anticipate { depth } => back_curve(back_coefficient(depth), u),
            Ease::Bezier { x1, y1, x2, y2 } => bezier(x1, y1, x2, y2, u),
            Ease::Hold { until } => {
                if u < until || until >= 1.0 {
                    0.0
                } else {
                    smooth((u - until) / (1.0 - until))
                }
            }
        }
    }

    /// True for the eases allowed as beat warps: strictly increasing on `0..1` (section 4.3).
    pub fn is_monotone_warp(&self) -> bool {
        let unit = |v: f32| (0.0..=1.0).contains(&v);
        let power = |p: f32| p.is_finite() && p > 0.0;
        match *self {
            Ease::Linear {} | Ease::Smooth {} => true,
            Ease::In { power: p } | Ease::Out { power: p } | Ease::InOut { power: p } => power(p),
            Ease::Bezier { x1, y1, x2, y2 } => unit(x1) && unit(y1) && unit(x2) && unit(y2),
            Ease::Back { .. } | Ease::Anticipate { .. } | Ease::Hold { .. } => false,
        }
    }

    /// The `u` whose progress is `y`, for a monotone warp: exact for `linear`, otherwise by
    /// fixed 24-step bisection.
    pub fn invert(&self, y: f32) -> f32 {
        if y.is_nan() || y <= 0.0 {
            return 0.0;
        }
        if y >= 1.0 {
            return 1.0;
        }
        if let Ease::Linear {} = self {
            return y;
        }
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        for _ in 0..WARP_INVERSE_STEPS {
            let mid = 0.5 * (lo + hi);
            if self.apply(mid) < y {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    }
}

/// One beat placed on the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedBeat {
    pub id: String,
    pub start: f32,
    pub duration: f32,
    pub warp: Ease,
}

/// Beats resolved to seconds.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Timeline {
    pub beats: Vec<ResolvedBeat>,
    pub total: f32,
}

pub(crate) fn time_error(message: impl Into<String>) -> OntogenError {
    OntogenError::new("motion.time_ref", message)
}

impl Timeline {
    /// Resolve the beats left to right. A fixed duration is `seconds / (tempo * tempo.<beat>)`;
    /// a derived duration asks `derived(source, timeline so far)` for the planned end of its
    /// source in seconds and lasts until `pad` after it.
    pub fn resolve(timing: &Timing, style: &Style, derived: &mut dyn FnMut(&str, &Timeline) -> Result<f32>) -> Result<Timeline> {
        if timing.beats.is_empty() {
            return Err(OntogenError::new("motion.beat", "a performance needs at least one beat"));
        }
        let tempo = style.value("tempo");
        let mut line = Timeline::default();
        for beat in &timing.beats {
            let start = line.total;
            let duration = match &beat.duration {
                Duration::Fixed { seconds } => {
                    let scale = tempo * style.value(&format!("tempo.{}", beat.id));
                    let d = seconds / scale;
                    if !(d.is_finite() && d > 0.0) {
                        return Err(OntogenError::new("motion.beat", format!("beat `{}` has no positive duration", beat.id)).subject(beat.id.as_str()));
                    }
                    d
                }
                Duration::Derived { source, pad } => {
                    let end = derived(source, &line)?;
                    let d = end + pad - start;
                    if !(d.is_finite() && d > 0.0) {
                        return Err(OntogenError::new("motion.derived_duration", format!("beat `{}` resolves to {d} s from `{source}`", beat.id))
                            .subject(beat.id.as_str())
                            .subject(source.as_str()));
                    }
                    d
                }
            };
            line.beats.push(ResolvedBeat { id: beat.id.clone(), start, duration, warp: beat.warp.clone() });
            line.total = start + duration;
        }
        Ok(line)
    }

    /// Resolve a timing whose beats are all fixed; a derived beat is `motion.derived_duration`.
    pub fn fixed(timing: &Timing, style: &Style) -> Result<Timeline> {
        Timeline::resolve(timing, style, &mut |source, _| {
            Err(OntogenError::new("motion.derived_duration", format!("the duration derived from `{source}` needs a plan")).subject(source))
        })
    }

    pub fn beat(&self, id: &str) -> Option<&ResolvedBeat> {
        self.beats.iter().find(|b| b.id == id)
    }

    pub fn beat_index(&self, id: &str) -> Option<usize> {
        self.beats.iter().position(|b| b.id == id)
    }

    /// Seconds of `r` without the range check.
    pub fn seconds_unchecked(&self, r: &TimeRef) -> Result<f32> {
        let b = self.beat(&r.beat).ok_or_else(|| time_error(format!("no beat `{}`", r.beat)).subject(r.beat.as_str()))?;
        if !(0.0..=1.0).contains(&r.at) {
            return Err(time_error(format!("`at` {} is outside 0..=1", r.at)).subject(r.beat.as_str()));
        }
        if !r.offset_s.is_finite() {
            return Err(time_error("`offset_s` is not finite").subject(r.beat.as_str()));
        }
        match r.anchor {
            Anchor::Start => Ok(b.start + b.warp.apply(r.at) * b.duration + r.offset_s),
            Anchor::End => {
                if r.at != 1.0 {
                    return Err(time_error(format!("an end-anchored time needs `at` 1, not {}", r.at)).subject(r.beat.as_str()));
                }
                Ok(b.start + b.duration - r.offset_s)
            }
        }
    }

    /// Seconds of `r`; it must lie within `[0, total]` (`motion.time_ref`).
    pub fn seconds(&self, r: &TimeRef) -> Result<f32> {
        let t = self.seconds_unchecked(r)?;
        if t < -RANGE_EPS || t > self.total + RANGE_EPS {
            return Err(time_error(format!("time {t} s in beat `{}` is outside the performance (0..{} s)", r.beat, self.total)).subject(r.beat.as_str()));
        }
        Ok(t.clamp(0.0, self.total))
    }

    /// Seconds of both ends of a span; the end may not precede the start.
    pub fn span(&self, s: &Span) -> Result<(f32, f32)> {
        let a = self.seconds(&s.from)?;
        let b = self.seconds(&s.to)?;
        if b < a {
            return Err(time_error(format!("span ends at {b} s before it starts at {a} s")).subject(s.from.beat.as_str()));
        }
        Ok((a, b))
    }

    /// A reference to absolute `seconds` in the containing beat, start-anchored with no
    /// offset (the command convenience of section 4.1).
    pub fn to_time_ref(&self, seconds: f32) -> Result<TimeRef> {
        if !(seconds.is_finite() && (-RANGE_EPS..=self.total + RANGE_EPS).contains(&seconds)) {
            return Err(time_error(format!("{seconds} s is outside the performance")));
        }
        let b = self.beats.iter().find(|b| seconds < b.start + b.duration).or(self.beats.last()).ok_or_else(|| time_error("the timeline has no beats"))?;
        let local = ((seconds - b.start) / b.duration).clamp(0.0, 1.0);
        Ok(TimeRef::new(&b.id, b.warp.invert(local)))
    }
}
