//! Summaries of what a creature did over a run, and comparisons between two runs of
//! the same scenario (for example before and after a personality change).
use crate::world::{Sample, DT};
use serde::Serialize;
use std::collections::BTreeMap;
use thrum_core::Vec3;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BehaviorSummary {
    pub ticks: u64,
    /// Every intent change: (tick, intent id).
    pub timeline: Vec<(u64, String)>,
    /// Seconds spent in each intent.
    pub time_in: BTreeMap<String, f32>,
    pub max_fear: f32,
    pub mean_fear: f32,
    pub max_arousal: f32,
    pub distance_travelled: f32,
    pub net_displacement: f32,
    pub max_speed: f32,
    /// Closest and final distance to whatever was attended.
    pub min_focus_distance: Option<f32>,
    pub final_focus_distance: Option<f32>,
    pub final_pos: Vec3,
}

pub fn summarize(samples: &[Sample]) -> BehaviorSummary {
    let mut timeline: Vec<(u64, String)> = Vec::new();
    let mut time_in: BTreeMap<String, f32> = BTreeMap::new();
    let (mut max_fear, mut sum_fear, mut max_arousal, mut dist, mut max_speed) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut min_focus: Option<f32> = None;
    let mut final_focus = None;
    for (i, s) in samples.iter().enumerate() {
        if timeline.last().map(|(_, id)| id != &s.intent).unwrap_or(true) {
            timeline.push((s.tick, s.intent.clone()));
        }
        *time_in.entry(s.intent.clone()).or_default() += DT;
        max_fear = max_fear.max(s.fear);
        sum_fear += s.fear;
        max_arousal = max_arousal.max(s.arousal);
        max_speed = max_speed.max(s.speed);
        if i > 0 {
            dist += (s.pos - samples[i - 1].pos).length();
        }
        if let Some(d) = s.focus_distance {
            min_focus = Some(min_focus.map_or(d, |m| m.min(d)));
            final_focus = Some(d);
        }
    }
    let (first, last) = (samples.first().map(|s| s.pos).unwrap_or(Vec3::ZERO), samples.last().map(|s| s.pos).unwrap_or(Vec3::ZERO));
    BehaviorSummary {
        ticks: samples.len() as u64,
        timeline,
        time_in,
        max_fear,
        mean_fear: if samples.is_empty() { 0.0 } else { sum_fear / samples.len() as f32 },
        max_arousal,
        distance_travelled: dist,
        net_displacement: (last - first).length(),
        max_speed,
        min_focus_distance: min_focus,
        final_focus_distance: final_focus,
        final_pos: last,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BehaviorDiff {
    /// True when the two runs are behaviourally distinguishable.
    pub different: bool,
    /// First tick at which the active intents differ.
    pub first_divergence_tick: Option<u64>,
    /// Fraction of ticks spent in different intents.
    pub intent_disagreement: f32,
    /// Seconds in each intent: (a, b).
    pub time_in: BTreeMap<String, (f32, f32)>,
    pub max_fear: (f32, f32),
    pub min_focus_distance: (Option<f32>, Option<f32>),
    pub distance_travelled: (f32, f32),
    pub final_separation: f32,
    pub summary: String,
}

pub fn compare(a: &[Sample], b: &[Sample]) -> BehaviorDiff {
    let (sa, sb) = (summarize(a), summarize(b));
    let n = a.len().min(b.len());
    let mut first = None;
    let mut differ = 0usize;
    for i in 0..n {
        if a[i].intent != b[i].intent {
            differ += 1;
            if first.is_none() {
                first = Some(a[i].tick);
            }
        }
    }
    let disagreement = if n == 0 { 0.0 } else { differ as f32 / n as f32 };
    let mut time_in: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    for (k, v) in &sa.time_in {
        time_in.entry(k.clone()).or_default().0 = *v;
    }
    for (k, v) in &sb.time_in {
        time_in.entry(k.clone()).or_default().1 = *v;
    }
    let final_separation = (sa.final_pos - sb.final_pos).length();
    let different = disagreement > 0.02 || final_separation > 0.05 || (sa.max_fear - sb.max_fear).abs() > 0.08;
    let fmt = |d: Option<f32>| d.map(|d| format!("{d:.2} m")).unwrap_or_else(|| "n/a".into());
    let summary = format!(
        "intents differ on {:.0}% of ticks{}; max fear {:.2} vs {:.2}; closest approach {} vs {}; travelled {:.2} m vs {:.2} m; end positions {:.2} m apart",
        disagreement * 100.0,
        first.map(|t| format!(" (first at tick {t})")).unwrap_or_default(),
        sa.max_fear,
        sb.max_fear,
        fmt(sa.min_focus_distance),
        fmt(sb.min_focus_distance),
        sa.distance_travelled,
        sb.distance_travelled,
        final_separation
    );
    BehaviorDiff {
        different,
        first_divergence_tick: first,
        intent_disagreement: disagreement,
        time_in,
        max_fear: (sa.max_fear, sb.max_fear),
        min_focus_distance: (sa.min_focus_distance, sb.min_focus_distance),
        distance_travelled: (sa.distance_travelled, sb.distance_travelled),
        final_separation,
        summary,
    }
}
