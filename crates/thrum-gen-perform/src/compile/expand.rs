//! Keyed sources to compiled tracks (docs/motion-evaluation.md section 3.1 and section 5):
//! pose sources with bases, roles, amplitude, offsets, frame snapping and per-channel
//! interpolation; key sources with per-key amplitude and snap.

use crate::binding::Binder;
use crate::compile::time::{
    CInterp, CKey, CTrack, KeyInfo, StyleAt, StyleField, AMPLITUDE, AMPLITUDE_SECONDARY, ANTICIPATION, NO_INFO, OVERLAP, OVERSHOOT, SETTLE, SNAP,
};
use crate::compile::Origins;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{Diagnostic, Result};
use thrum_gen_motion::{Extrapolate, KeySource, MotionLevel, PoseGoal, PoseRole, PoseSource, Timeline};
use thrum_gen_rig::{match_channels, Articulation, ChannelTable, ControlKind, Unit};

/// Margin a shifted key keeps from its neighbours, seconds.
const OFFSET_MARGIN: f32 = 1.0 / 240.0;

/// What keyed sources need from the compile.
pub(crate) struct KeyedInput<'a> {
    pub art: &'a Articulation,
    pub table: &'a ChannelTable,
    pub timeline: &'a Timeline,
    pub style: &'a StyleField,
    pub layer_exempt: u32,
    pub level: MotionLevel,
    /// Frame rate keys snap to (`Timing.snap`).
    pub snap_fps: Option<f32>,
    /// The start of the source's span.
    pub source_from: f32,
}

/// The tracks of one keyed source: per channel (by name), and its pose goals.
#[derive(Default)]
pub(crate) struct KeyedTracks {
    pub tracks: Vec<(String, CTrack)>,
    pub goals: Vec<RawGoal>,
    /// Each pose key (indexed by `CKey::info` before the compile offsets it).
    pub infos: Vec<KeyInfo>,
    /// Channels whose first key is not at the source's first pose key.
    pub late: Vec<String>,
}

/// The goals of a pose source on one subject, before their targets are resolved.
/// A goal at one key of a pose source, with its origin.
pub(crate) type KeyGoal = Option<(PoseGoal, u32)>;

pub(crate) struct RawGoal {
    pub subject: String,
    /// Every key of the source in time order: time, interpolation, and the goal with its origin.
    pub keys: Vec<(f32, CInterp, KeyGoal)>,
}

/// True when style amplitude may act on the channel (section 5, scope).
pub(crate) fn amplitude_applies(art: &Articulation, channel: &str) -> bool {
    if channel.starts_with("root:") {
        return false;
    }
    let Some((c, k)) = art.channel(channel) else {
        return false;
    };
    if c.kind == ControlKind::Effector && (k.name == "ik" || k.name == "follow" || (k.name.starts_with("pos.") && art.support(&c.id).is_some())) {
        return false;
    }
    matches!(k.unit, Unit::Range | Unit::Deg | Unit::Len)
}

fn amplitude_key(level: MotionLevel) -> usize {
    if level == MotionLevel::Primary {
        AMPLITUDE
    } else {
        AMPLITUDE_SECONDARY
    }
}

/// Of the patterns keying a map, the one that applies to `channel`: the most non-wildcard
/// characters, ties to the lexicographically smaller pattern.
pub(crate) fn best_pattern<'p, I: IntoIterator<Item = &'p String>>(art: &Articulation, patterns: I, channel: &str) -> Option<&'p String> {
    patterns.into_iter().filter(|p| match_channels(art, p).iter().any(|c| c == channel)).min_by(|a, b| {
        let pa = a.chars().filter(|&c| c != '*').count();
        let pb = b.chars().filter(|&c| c != '*').count();
        pb.cmp(&pa).then_with(|| a.cmp(b))
    })
}

fn snap_time(t: f32, fps: Option<f32>) -> f32 {
    match fps {
        Some(f) if f > 0.0 => (t * f).round() / f,
        _ => t,
    }
}

/// Insert keys in time order, dropping an earlier key that lands on the same frame.
fn push_keys(channel: &str, keys: Vec<CKey>, snapped: bool, source: &str, warnings: &mut Vec<Diagnostic>) -> CTrack {
    let mut out: Vec<CKey> = Vec::with_capacity(keys.len());
    for k in keys {
        if snapped {
            if let Some(last) = out.last() {
                if last.t == k.t {
                    warnings.push(
                        Diagnostic::warning("motion.frame_collision", format!("two keys of `{source}` on `{channel}` snap to {} s", k.t))
                            .subject(source)
                            .subject(channel),
                    );
                    out.pop();
                }
            }
        }
        out.push(k);
    }
    CTrack { keys: out, extrapolate: Extrapolate::Hold }
}

/// Compile a pose source.
pub(crate) fn pose_source(
    src: &PoseSource,
    input: &KeyedInput,
    origins: &mut Origins,
    origin_of_key: &dyn Fn(usize) -> (String, &'static str, Option<String>),
    binder: &mut Binder,
    warnings: &mut Vec<Diagnostic>,
) -> Result<KeyedTracks> {
    let art = input.art;
    let n = src.keys.len();
    let mut times = Vec::with_capacity(n);
    for k in &src.keys {
        times.push(input.timeline.seconds(&k.at)?);
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| times[a].total_cmp(&times[b]).then(a.cmp(&b)));

    // Bound channels of each key.
    let mut raw: Vec<BTreeMap<String, f32>> = Vec::with_capacity(n);
    for k in &src.keys {
        let element = format!("{}/{}", src.id, k.id);
        let mut m = BTreeMap::new();
        for (c, v) in &k.pose {
            if let Some(ch) = binder.channel(&element, c) {
                binder.range(&element, &ch, *v);
                m.insert(ch, *v);
            }
        }
        raw.push(m);
    }
    // 1. Bases, in dependency order.
    let index: BTreeMap<&str, usize> = src.keys.iter().enumerate().map(|(i, k)| (k.id.as_str(), i)).collect();
    let mut resolved: Vec<Option<BTreeMap<String, f32>>> = vec![None; n];
    let neutral = |c: &str| input.table.index(c).and_then(|i| input.table.neutral.get(i as usize).copied()).unwrap_or(0.0);
    for _ in 0..=n {
        let mut progressed = false;
        for k in 0..n {
            if resolved[k].is_some() {
                continue;
            }
            let base = src.keys[k].base.as_deref().and_then(|b| index.get(b)).copied().filter(|&b| b != k);
            let r = match base {
                Some(b) => match &resolved[b] {
                    Some(base) => {
                        let mut out = BTreeMap::new();
                        let names: BTreeSet<&String> = base.keys().chain(raw[k].keys()).collect();
                        for c in names {
                            let bv = base.get(c).copied().unwrap_or_else(|| neutral(c));
                            let d = raw[k].get(c).copied().unwrap_or(0.0);
                            out.insert(c.clone(), bv + d);
                        }
                        out
                    }
                    None => continue,
                },
                None => raw[k].clone(),
            };
            resolved[k] = Some(r);
            progressed = true;
        }
        if !progressed {
            break;
        }
    }
    let resolved: Vec<BTreeMap<String, f32>> = resolved.into_iter().map(Option::unwrap_or_default).collect();
    let reference_key = src.reference.as_deref().and_then(|r| index.get(r).copied()).unwrap_or(order.first().copied().unwrap_or(0));
    let reference = resolved.get(reference_key).cloned().unwrap_or_default();

    let styles: Vec<StyleAt> = times.iter().map(|&t| input.style.at(t)).collect();
    let exempts: Vec<u32> = src.keys.iter().map(|k| input.layer_exempt | crate::compile::time::exempt_mask(&k.style_exempt)).collect();

    // 2. Roles.
    let mut values = resolved.clone();
    let mut adjusted = times.clone();
    for (p, &k) in order.iter().enumerate() {
        let role = src.keys[k].role;
        match role {
            PoseRole::Anticipation | PoseRole::Overshoot => {
                let (key, factor) = if role == PoseRole::Anticipation { (ANTICIPATION, 0) } else { (OVERSHOOT, 1) };
                let f = styles[k].get(key, exempts[k]);
                if f == 1.0 {
                    continue;
                }
                let other = if factor == 0 {
                    order[p + 1..].iter().copied().find(|&j| src.keys[j].role == PoseRole::Key)
                } else {
                    order[..p].iter().rev().copied().find(|&j| src.keys[j].role == PoseRole::Key)
                };
                if let Some(j) = other {
                    for (c, v) in values[k].iter_mut() {
                        if let Some(o) = resolved[j].get(c) {
                            *v = o * (1.0 - f) + *v * f;
                        }
                    }
                }
            }
            PoseRole::Settle | PoseRole::Hold => {
                let s = styles[k].get(SETTLE, exempts[k]);
                if s == 1.0 || p == 0 {
                    continue;
                }
                let prev = order[p - 1];
                let mut t = adjusted[prev] + (times[k] - times[prev]) * s;
                t = t.max(adjusted[prev] + OFFSET_MARGIN);
                if let Some(&next) = order.get(p + 1) {
                    t = t.min(times[next] - OFFSET_MARGIN);
                }
                adjusted[k] = t.clamp(0.0, input.timeline.total);
            }
            _ => {}
        }
    }
    // 3. Amplitude about the reference pose.
    let amp = amplitude_key(input.level);
    for k in 0..n {
        let a = styles[k].get(amp, exempts[k]);
        if a == 1.0 {
            continue;
        }
        for (c, v) in values[k].iter_mut() {
            if amplitude_applies(art, c) {
                let r = reference.get(c).copied().unwrap_or_else(|| neutral(c));
                *v = r * (1.0 - a) + *v * a;
            }
        }
    }
    // 4. Times with offsets, 5. interpolation; one track per channel.
    let channels: BTreeSet<String> = values.iter().flat_map(|m| m.keys().cloned()).collect();
    let key_origins: Vec<u32> = (0..n)
        .map(|k| {
            let (e, kind, phase) = origin_of_key(k);
            origins.intern(&e, kind, phase)
        })
        .collect();
    // The key each role relates to: an anticipation to the following key pose, an overshoot to
    // the preceding key pose, a settle or hold to the key before it.
    let infos: Vec<KeyInfo> = (0..n)
        .map(|k| {
            let p = order.iter().position(|&x| x == k).unwrap_or(0);
            let related = match src.keys[k].role {
                PoseRole::Anticipation => order[p + 1..].iter().copied().find(|&j| src.keys[j].role == PoseRole::Key),
                PoseRole::Overshoot => order[..p].iter().rev().copied().find(|&j| src.keys[j].role == PoseRole::Key),
                PoseRole::Settle | PoseRole::Hold => p.checked_sub(1).map(|q| order[q]),
                _ => None,
            };
            KeyInfo { id: src.keys[k].id.clone(), role: src.keys[k].role, related: related.map(|j| src.keys[j].id.clone()) }
        })
        .collect();
    let mut out = KeyedTracks { infos, ..KeyedTracks::default() };
    let first_pose = order.first().map(|&k| adjusted[k]).unwrap_or(0.0);
    for c in &channels {
        let on: Vec<usize> = order.iter().copied().filter(|&k| values[k].contains_key(c)).collect();
        let mut keys: Vec<CKey> = Vec::with_capacity(on.len());
        let mut prev_final: Option<f32> = None;
        for (j, &k) in on.iter().enumerate() {
            let key = &src.keys[k];
            let base_t = adjusted[k];
            let mut t = base_t;
            if let Some(p) = best_pattern(art, key.offsets.keys(), c) {
                let off = key.offsets[p];
                if off != 0.0 {
                    let overlap = styles[k].get(OVERLAP, exempts[k]);
                    let shift = if overlap == 1.0 { off } else { overlap * off };
                    let wanted = base_t + shift;
                    let mut lo = f32::NEG_INFINITY;
                    if j > 0 {
                        lo = adjusted[on[j - 1]].max(prev_final.unwrap_or(f32::NEG_INFINITY)) + OFFSET_MARGIN;
                    }
                    let hi = on.get(j + 1).map_or(f32::INFINITY, |&nk| adjusted[nk] - OFFSET_MARGIN);
                    let limited = wanted.max(lo).min(hi).clamp(0.0, input.timeline.total);
                    if limited != wanted {
                        warnings.push(
                            Diagnostic::warning(
                                "motion.offset_clamped",
                                format!("offset of `{c}` at pose `{}` of `{}` limited by {} s", key.id, src.id, (wanted - limited).abs()),
                            )
                            .subject(src.id.as_str())
                            .subject(key.id.as_str())
                            .subject(c.as_str()),
                        );
                    }
                    t = limited;
                }
            }
            prev_final = Some(t);
            if input.snap_fps.is_some() {
                t = snap_time(t, input.snap_fps);
            }
            let interp = best_pattern(art, key.channel_interp.keys(), c).map(|p| &key.channel_interp[p]).unwrap_or(&key.interp);
            let snap = if c.starts_with("root:") { 0.0 } else { styles[k].get(SNAP, exempts[k]) };
            keys.push(CKey { t, v: values[k][c], interp: CInterp::of(interp, snap), origin: crate::types::OriginId(key_origins[k]), info: k as u32 });
        }
        keys.sort_by(|a, b| a.t.total_cmp(&b.t));
        // Before its first key a channel contributes neutral, blending into the first key from
        // the source's start or the pose key before it (absolute root channels excepted).
        if !c.starts_with("root:") {
            if let Some(first) = keys.first().cloned() {
                if first.t > first_pose + 1e-6 {
                    out.late.push(c.clone());
                }
                let before = order.iter().map(|&k| adjusted[k]).filter(|&t| t < first.t - 1e-6).fold(f32::NEG_INFINITY, f32::max);
                let t0 = before.max(input.source_from);
                if first.t > t0 + 1e-6 {
                    keys.insert(0, CKey { t: t0, v: neutral(c), interp: first.interp.clone(), origin: first.origin, info: NO_INFO });
                }
            }
        }
        out.tracks.push((c.clone(), push_keys(c, keys, input.snap_fps.is_some(), &src.id, warnings)));
    }
    // Goals, one track per subject.
    let subjects: BTreeSet<&String> = src.keys.iter().flat_map(|k| k.goals.iter().map(|g| &g.control_or_landmark)).collect();
    for s in subjects {
        let mut keys = Vec::with_capacity(n);
        for &k in &order {
            let key = &src.keys[k];
            let goal = key.goals.iter().find(|g| &g.control_or_landmark == s).map(|g| (g.clone(), key_origins[k]));
            keys.push((adjusted[k], CInterp::of(&key.interp, 0.0), goal));
        }
        out.goals.push(RawGoal { subject: s.clone(), keys });
    }
    Ok(out)
}

/// Compile a key source: one track per matched channel, amplitude and snap per key.
pub(crate) fn key_source(src: &KeySource, input: &KeyedInput, origin: u32, binder: &mut Binder, warnings: &mut Vec<Diagnostic>) -> Result<KeyedTracks> {
    let art = input.art;
    let amp = amplitude_key(input.level);
    let mut out = KeyedTracks::default();
    for (pattern, track) in &src.tracks {
        let element = src.id.clone();
        let channels = binder.pattern(&element, pattern);
        if channels.is_empty() {
            continue;
        }
        let times = track.key_times(input.timeline)?;
        for c in channels {
            let neutral = input.table.index(&c).and_then(|i| input.table.neutral.get(i as usize).copied()).unwrap_or(0.0);
            let mut keys = Vec::with_capacity(track.keys.len());
            for (k, &t) in track.keys.iter().zip(&times) {
                binder.range(&element, &c, k.value);
                let st = input.style.at(t);
                let a = st.get(amp, input.layer_exempt);
                let v = if a != 1.0 && amplitude_applies(art, &c) { neutral * (1.0 - a) + k.value * a } else { k.value };
                let snap = if c.starts_with("root:") { 0.0 } else { st.get(SNAP, input.layer_exempt) };
                let t = if input.snap_fps.is_some() { snap_time(t, input.snap_fps) } else { t };
                keys.push(CKey { t, v, interp: CInterp::of(&k.interp, snap), origin: crate::types::OriginId(origin), info: NO_INFO });
            }
            // Before its first key the channel contributes neutral, blending in from the source's
            // start (not for cycling tracks or absolute root channels).
            if track.extrapolate != thrum_gen_motion::Extrapolate::Cycle && !c.starts_with("root:") {
                if let Some(first) = keys.first().cloned() {
                    if first.t > input.source_from + 1e-6 {
                        keys.insert(0, CKey { t: input.source_from, v: neutral, interp: first.interp.clone(), origin: first.origin, info: NO_INFO });
                    }
                }
            }
            let mut tr = push_keys(&c, keys, input.snap_fps.is_some(), &src.id, warnings);
            tr.extrapolate = track.extrapolate;
            out.tracks.push((c, tr));
        }
    }
    Ok(out)
}
