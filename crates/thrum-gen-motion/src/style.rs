//! Style (`ontogen.style/1`, docs/motion-ir.md section 8): the keys, their neutral values and
//! ranges, and structural checks.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::Diagnostic;

pub const STYLE_SCHEMA: &str = "ontogen.style/1";

/// Reusable movement characteristics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Style {
    pub id: String,
    pub values: BTreeMap<String, f32>,
    pub notes: String,
}

impl Default for Style {
    fn default() -> Self {
        Style { id: "default".into(), values: BTreeMap::new(), notes: String::new() }
    }
}

/// The range a style value must lie in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StyleRange {
    /// A non-negative scale.
    Scale,
    /// A strictly positive scale (tempo).
    Positive,
    /// `-1..=1`.
    Signed,
    /// `0..=1`.
    Unit,
}

impl StyleRange {
    pub fn contains(self, v: f32) -> bool {
        v.is_finite()
            && match self {
                StyleRange::Scale => v >= 0.0,
                StyleRange::Positive => v > 0.0,
                StyleRange::Signed => (-1.0..=1.0).contains(&v),
                StyleRange::Unit => (0.0..=1.0).contains(&v),
            }
    }
}

/// One row of the style key table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StyleKey {
    pub key: &'static str,
    pub neutral: f32,
    pub range: StyleRange,
}

/// Every fixed style key with its neutral value and range. `tempo.<beat id>` keys are valid for
/// any existing beat and behave like `tempo`.
pub const STYLE_KEYS: &[StyleKey] = &[
    StyleKey { key: "amplitude", neutral: 1.0, range: StyleRange::Scale },
    StyleKey { key: "amplitude.secondary", neutral: 1.0, range: StyleRange::Scale },
    StyleKey { key: "tempo", neutral: 1.0, range: StyleRange::Positive },
    StyleKey { key: "snap", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "anticipation", neutral: 1.0, range: StyleRange::Scale },
    StyleKey { key: "overshoot", neutral: 1.0, range: StyleRange::Scale },
    StyleKey { key: "settle", neutral: 1.0, range: StyleRange::Scale },
    StyleKey { key: "overlap", neutral: 1.0, range: StyleRange::Scale },
    StyleKey { key: "weight", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "energy", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "posture", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "head_carriage", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "tail_carriage", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "ear_set", neutral: 0.0, range: StyleRange::Signed },
    StyleKey { key: "hesitation", neutral: 0.0, range: StyleRange::Unit },
    StyleKey { key: "asymmetry", neutral: 0.3, range: StyleRange::Unit },
    StyleKey { key: "gaze.steady", neutral: 0.5, range: StyleRange::Unit },
    StyleKey { key: "blink.rate", neutral: 1.0, range: StyleRange::Scale },
    StyleKey { key: "stride", neutral: 1.0, range: StyleRange::Scale },
    StyleKey { key: "step_lift", neutral: 1.0, range: StyleRange::Scale },
];

/// The table row of `key`; `tempo.<beat id>` maps to a tempo row whatever the beat.
pub fn style_key(key: &str) -> Option<StyleKey> {
    if let Some(beat) = key.strip_prefix("tempo.") {
        return (!beat.is_empty()).then_some(StyleKey { key: "tempo", neutral: 1.0, range: StyleRange::Positive });
    }
    STYLE_KEYS.iter().copied().find(|k| k.key == key)
}

/// The neutral value of `key` (1 for unknown keys, so an unknown tempo multiplies by 1).
pub fn neutral(key: &str) -> f32 {
    style_key(key).map_or(1.0, |k| k.neutral)
}

impl Style {
    /// The value of `key`, or its neutral value when absent.
    pub fn value(&self, key: &str) -> f32 {
        self.values.get(key).copied().unwrap_or_else(|| neutral(key))
    }
}

/// Check one style key name: unknown keys, and `tempo.<id>` naming no beat, are
/// `motion.unknown_style_key`.
pub fn check_key(key: &str, beats: &[&str], where_: &str, out: &mut Vec<Diagnostic>) {
    let known = match key.strip_prefix("tempo.") {
        Some(beat) => beats.contains(&beat),
        None => style_key(key).is_some(),
    };
    if !known {
        out.push(
            Diagnostic::error("motion.unknown_style_key", format!("unknown style key `{key}` in {where_}"))
                .subject(key)
                .hint("style keys are listed in docs/motion-ir.md section 8; `tempo.<beat id>` must name a beat"),
        );
    }
}

/// Check a style's keys against the table (`motion.unknown_style_key`) and its values against
/// their ranges (`motion.style`).
pub fn validate_style(style: &Style, beats: &[&str]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (key, &v) in &style.values {
        check_key(key, beats, &format!("style `{}`", style.id), &mut out);
        if let Some(row) = style_key(key) {
            if !row.range.contains(v) {
                out.push(Diagnostic::error("motion.style", format!("style value `{key}` = {v} is out of range")).subject(key.as_str()));
            }
        }
    }
    out
}

/// One row of the style vocabulary: the key, its neutral value, its range, what it does and
/// whether it changes where locomotion places footfalls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StyleKeyInfo {
    pub key: &'static str,
    pub neutral: f32,
    /// Inclusive lower bound (`tempo` must also be above 0).
    pub min: f32,
    /// Inclusive upper bound; `f32::INFINITY` for open scales.
    pub max: f32,
    pub doc: &'static str,
    pub moves_footfalls: bool,
}

const INF: f32 = f32::INFINITY;

const STYLE_KEY_INFO: &[StyleKeyInfo] = &[
    StyleKeyInfo {
        key: "amplitude",
        neutral: 1.0,
        min: 0.0,
        max: INF,
        doc: "scales primary channels about the pose source's reference, or neutral",
        moves_footfalls: false,
    },
    StyleKeyInfo { key: "amplitude.secondary", neutral: 1.0, min: 0.0, max: INF, doc: "the same for secondary and tertiary layers", moves_footfalls: false },
    StyleKeyInfo {
        key: "tempo",
        neutral: 1.0,
        min: 0.0,
        max: INF,
        doc: "divides fixed beat durations; `tempo.<beat id>` multiplies it for one beat",
        moves_footfalls: true,
    },
    StyleKeyInfo {
        key: "snap",
        neutral: 0.0,
        min: -1.0,
        max: 1.0,
        doc: "reshapes smooth, in, out and in_out eases toward slow (-) or sharp (+) arrivals",
        moves_footfalls: false,
    },
    StyleKeyInfo { key: "anticipation", neutral: 1.0, min: 0.0, max: INF, doc: "scales anticipation poses and gesture anticipation", moves_footfalls: false },
    StyleKeyInfo { key: "overshoot", neutral: 1.0, min: 0.0, max: INF, doc: "scales overshoot poses and back eases", moves_footfalls: false },
    StyleKeyInfo { key: "settle", neutral: 1.0, min: 0.0, max: INF, doc: "slows followers and spaces settle and hold poses", moves_footfalls: false },
    StyleKeyInfo { key: "overlap", neutral: 1.0, min: 0.0, max: INF, doc: "scales pose offsets and follower gain", moves_footfalls: false },
    StyleKeyInfo {
        key: "weight",
        neutral: 0.0,
        min: -1.0,
        max: 1.0,
        doc: "light (-1) to heavy (1): compressions, rises, bounce, stance",
        moves_footfalls: true,
    },
    StyleKeyInfo { key: "energy", neutral: 0.0, min: -1.0, max: 1.0, doc: "cycle rates, idle activity, bounce", moves_footfalls: false },
    StyleKeyInfo { key: "posture", neutral: 0.0, min: -1.0, max: 1.0, doc: "low and closed (-1) to tall and open (1)", moves_footfalls: false },
    StyleKeyInfo { key: "head_carriage", neutral: 0.0, min: -1.0, max: 1.0, doc: "additive head attitude", moves_footfalls: false },
    StyleKeyInfo { key: "tail_carriage", neutral: 0.0, min: -1.0, max: 1.0, doc: "additive tail attitude", moves_footfalls: false },
    StyleKeyInfo { key: "ear_set", neutral: 0.0, min: -1.0, max: 1.0, doc: "additive ear attitude", moves_footfalls: false },
    StyleKeyInfo { key: "hesitation", neutral: 0.0, min: 0.0, max: 1.0, doc: "moving holds before committed moves", moves_footfalls: false },
    StyleKeyInfo { key: "asymmetry", neutral: 0.3, min: 0.0, max: 1.0, doc: "left/right offset in stance, timing and cycles", moves_footfalls: false },
    StyleKeyInfo { key: "gaze.steady", neutral: 0.5, min: 0.0, max: 1.0, doc: "darting (0) to fixed (1) gaze", moves_footfalls: false },
    StyleKeyInfo { key: "blink.rate", neutral: 1.0, min: 0.0, max: INF, doc: "scales blink frequency", moves_footfalls: false },
    StyleKeyInfo { key: "stride", neutral: 1.0, min: 0.0, max: INF, doc: "scales stride length in locomotion", moves_footfalls: true },
    StyleKeyInfo { key: "step_lift", neutral: 1.0, min: 0.0, max: INF, doc: "scales swing height", moves_footfalls: false },
];

/// The style vocabulary, one row per fixed key, in the order of docs/motion-ir.md section 8.
pub fn style_keys() -> &'static [StyleKeyInfo] {
    STYLE_KEY_INFO
}
