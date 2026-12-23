//! Style at run time (docs/performer.md section 5): the personality and condition formulas, the
//! manner adjustments, the combination with a template's authored style, and the quantisation
//! of the keys that change plans.

use crate::types::{Condition, Personality};
use std::collections::BTreeMap;
use thrum_gen_motion::{style_key, Style};

/// Every key the formulas produce, with its range.
pub const RUNTIME_KEYS: &[(&str, f32, f32)] = &[
    ("amplitude", 0.4, 1.6),
    ("amplitude.secondary", 0.5, 1.6),
    ("tempo", 0.5, 1.6),
    ("snap", -1.0, 1.0),
    ("anticipation", 0.5, 1.5),
    ("overshoot", 0.5, 1.5),
    ("settle", 0.5, 1.5),
    ("overlap", 0.5, 1.5),
    ("weight", -1.0, 1.0),
    ("energy", -1.0, 1.0),
    ("posture", -1.0, 1.0),
    ("head_carriage", -1.0, 1.0),
    ("tail_carriage", -1.0, 1.0),
    ("ear_set", -1.0, 1.0),
    ("hesitation", 0.0, 1.0),
    ("asymmetry", 0.0, 1.0),
    ("gaze.steady", 0.0, 1.0),
    ("blink.rate", 0.4, 1.6),
    ("stride", 0.6, 1.4),
    ("step_lift", 0.6, 1.4),
];

/// The keys that change plans: they enter the compile cache key, quantised to
/// [`PLAN_LEVELS`] levels.
pub const PLAN_KEYS: &[&str] = &["stride", "step_lift", "tempo", "weight", "hesitation", "asymmetry"];

/// Levels of a plan key's range: fine enough that the personality terms (stride ±15 %, tempo
/// ±25 %) survive quantisation.
pub const PLAN_LEVELS: u32 = 17;

/// The manner keys the style rules read.
pub const STYLE_MANNER_KEYS: &[&str] = &["urgency", "caution", "enthusiasm"];

/// The range of a run-time style key; `None` for keys outside the table.
pub fn key_range(key: &str) -> Option<(f32, f32)> {
    RUNTIME_KEYS.iter().find(|(k, _, _)| *k == key).map(|(_, lo, hi)| (*lo, *hi))
}

fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// The formulas of the table before clamping.
fn raw(axes: &Personality, cond: &Condition) -> BTreeMap<&'static str, f32> {
    let d = |x: f32| unit(x) - 0.5;
    let (db, dc, de, dk) = (d(axes.boldness), d(axes.curiosity), d(axes.energy), d(axes.calm));
    let f = unit(cond.fatigue);
    let emo = |k: &str| unit(cond.emotion.get(k).copied().unwrap_or(0.0));
    let (fear, joy, alert) = (emo("fear"), emo("happiness"), emo("alertness"));
    let boldness = unit(axes.boldness);
    BTreeMap::from([
        ("amplitude", 1.0 + 0.6 * db + 0.4 * de - 0.3 * f),
        ("amplitude.secondary", 1.0 + 0.6 * de + 0.3 * dc),
        ("tempo", 1.0 + 0.3 * de + 0.2 * db - 0.4 * f + 0.2 * (alert + fear)),
        ("snap", 0.6 * de - 0.8 * dk + 0.4 * fear),
        ("anticipation", 1.0 - 0.6 * db),
        ("overshoot", 1.0 + 0.5 * de + 0.3 * joy),
        ("settle", 1.0 + 0.6 * dk),
        ("overlap", 1.0 + 0.4 * de - 0.2 * dk),
        ("weight", f - 0.2 * de),
        ("energy", 2.0 * de - f),
        ("posture", 1.6 * db - 0.8 * f - 0.6 * fear + 0.3 * joy),
        ("head_carriage", 1.2 * dc + 0.6 * db - 0.4 * f),
        ("tail_carriage", 0.8 * db + 0.6 * joy - 0.8 * fear),
        ("ear_set", dc + 0.5 * alert - 0.4 * fear),
        ("hesitation", 0.8 * (0.5 - boldness) + 0.5 * fear),
        ("asymmetry", 0.3 + 0.4 * f),
        ("gaze.steady", 0.5 + 0.8 * dk - 0.4 * fear),
        ("blink.rate", 1.0 - 0.6 * dk + 0.3 * fear),
        ("stride", 1.0 + 0.2 * db + 0.1 * de - 0.2 * f),
        ("step_lift", 1.0 + 0.4 * de - 0.3 * f),
    ])
}

fn mul(v: &mut BTreeMap<&'static str, f32>, k: &str, f: f32) {
    if let Some(x) = v.get_mut(k) {
        *x *= f;
    }
}

fn add(v: &mut BTreeMap<&'static str, f32>, k: &str, a: f32) {
    if let Some(x) = v.get_mut(k) {
        *x += a;
    }
}

/// The manner adjustments of the table, in order: urgency, caution, enthusiasm.
fn adjust(values: &mut BTreeMap<&'static str, f32>, manner: &BTreeMap<String, f32>) {
    let m = |k: &str| manner.get(k).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
    let u = m("urgency");
    mul(values, "tempo", 1.0 + 0.5 * u);
    add(values, "snap", 0.4 * u);
    mul(values, "settle", 1.0 - 0.3 * u);
    let c = m("caution");
    add(values, "hesitation", 0.6 * c);
    mul(values, "amplitude", 1.0 - 0.2 * c);
    add(values, "posture", -0.3 * c);
    add(values, "gaze.steady", 0.2 * c);
    let h = m("enthusiasm");
    mul(values, "amplitude", 1.0 + 0.3 * h);
    add(values, "energy", 0.5 * h);
    add(values, "tail_carriage", 0.4 * h);
    mul(values, "tempo", 1.0 + 0.2 * h);
}

fn clamp_all(values: BTreeMap<&'static str, f32>, id: &str) -> Style {
    let mut out = BTreeMap::new();
    for (k, v) in values {
        let (lo, hi) = key_range(k).unwrap_or((f32::MIN, f32::MAX));
        out.insert(k.to_string(), v.clamp(lo, hi));
    }
    Style { id: id.to_string(), values: out, notes: String::new() }
}

/// The style of a creature with `axes` in condition `cond`, every key clamped to its range.
/// With every axis at 0.5 and a zero condition every key is at its neutral value.
pub fn style_from_personality(axes: &Personality, cond: &Condition) -> Style {
    clamp_all(raw(axes, cond), "personality")
}

/// [`style_from_personality`] with an intention's manner applied before clamping.
pub fn performer_style(axes: &Personality, cond: &Condition, manner: &BTreeMap<String, f32>) -> Style {
    let mut v = raw(axes, cond);
    adjust(&mut v, manner);
    clamp_all(v, "performer")
}

/// The run-time style combined with a template's authored style: multiplicative keys (neutral
/// one) multiply, additive keys (neutral zero) add, `asymmetry` and `gaze.steady` add their
/// difference from neutral; each result is clamped to its range. Authored keys outside the
/// run-time table (such as `tempo.<beat>`) are kept as authored.
pub fn combine_authored(authored: &Style, runtime: &Style) -> Style {
    let mut out = authored.values.clone();
    for (k, r) in &runtime.values {
        let neutral = style_key(k).map_or(1.0, |s| s.neutral);
        let a = authored.value(k);
        let v = match k.as_str() {
            "asymmetry" | "gaze.steady" => a + (r - neutral),
            _ if neutral == 0.0 => a + r,
            _ => a * r,
        };
        let (lo, hi) = key_range(k).unwrap_or((f32::MIN, f32::MAX));
        out.insert(k.clone(), v.clamp(lo, hi));
    }
    Style { id: authored.id.clone(), values: out, notes: authored.notes.clone() }
}

/// `v` on `levels` evenly spaced values of `lo..=hi`.
pub fn quantise_levels(v: f32, lo: f32, hi: f32, levels: u32) -> f32 {
    if hi.is_nan() || lo.is_nan() || hi <= lo || levels < 2 || !v.is_finite() {
        return v.clamp(lo.min(hi), hi.max(lo));
    }
    let n = (levels - 1) as f32;
    let k = ((v.clamp(lo, hi) - lo) / (hi - lo) * n).round();
    (lo + k / n * (hi - lo)).clamp(lo, hi)
}

/// Quantise a style for compiling: the plan keys to [`PLAN_LEVELS`] levels of their range, every other key of
/// the table to 101 levels (the compile carries every key, so all of them reach the cache key).
pub fn quantise_style(style: &Style) -> Style {
    let mut out = style.clone();
    for (k, v) in out.values.iter_mut() {
        if let Some((lo, hi)) = key_range(k) {
            let levels = if PLAN_KEYS.contains(&k.as_str()) { PLAN_LEVELS } else { 101 };
            *v = quantise_levels(*v, lo, hi, levels);
        }
    }
    out
}
