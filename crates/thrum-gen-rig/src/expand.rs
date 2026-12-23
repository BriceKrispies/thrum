//! Attitude expansion, drivers and mirroring in control-state space (`docs/articulation.md`
//! sections 2.1, 2.2 and 4.3).

use crate::articulate::{Articulation, ControlDriver, Unit};
use crate::axes::JointAxes;
use crate::control::{range_map, range_unmap, ControlState};
use crate::v3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thrum_gen_core::{OntogenError, Result};

/// Add `delta` to a channel the body has; a channel it lacks is skipped.
fn add(art: &Articulation, state: &mut ControlState, channel: &str, delta: f32) {
    if delta == 0.0 || !delta.is_finite() {
        return;
    }
    if let Some((_, k)) = art.channel(channel) {
        let v = state.values.get(channel).copied().unwrap_or(k.neutral);
        state.values.insert(channel.to_string(), v + delta);
    }
}

/// Excursion of an attitude component from its neutral in `state`.
fn attitude(art: &Articulation, state: &ControlState, name: &str) -> f32 {
    let channel = format!("attitude:{name}");
    match art.channel(&channel) {
        Some((_, k)) => state.values.get(&channel).map_or(0.0, |v| v - k.neutral),
        None => 0.0,
    }
}

/// Highest `body:move.y` (len) at which every support still reaches its rest point.
fn raise_limit(art: &Articulation) -> Option<f32> {
    let l = art.reference_length.max(1e-6);
    art.supports
        .iter()
        .map(|s| {
            let w = v3(s.attach) - v3(s.rest);
            let h2 = w.x * w.x + w.z * w.z;
            let r2 = s.reach_max * s.reach_max;
            if r2 > h2 {
                ((r2 - h2).sqrt() - w.y) / l
            } else {
                -w.y / l
            }
        })
        .reduce(f32::min)
}

/// Lowest `body:move.y` (len) at which no support is compressed past its minimum reach.
fn drop_limit(art: &Articulation) -> Option<f32> {
    let l = art.reference_length.max(1e-6);
    art.supports
        .iter()
        .filter_map(|s| {
            let w = v3(s.attach) - v3(s.rest);
            let h2 = w.x * w.x + w.z * w.z;
            let r2 = s.reach_min * s.reach_min;
            (r2 > h2).then(|| -(w.y - (r2 - h2).sqrt()).max(0.0) / l)
        })
        .reduce(f32::max)
}

/// The attitude expansion (section 4.3): returns a state in which every `attitude:*` component is
/// neutral and its contributions have been added onto the lower channels. Calling it on an
/// already expanded state changes nothing.
pub fn expand_attitudes(art: &Articulation, state: &ControlState) -> ControlState {
    let mut out = state.clone();
    out.values.retain(|k, _| !k.starts_with("attitude:") && !k.starts_with("look:"));
    let l = art.reference_length.max(1e-6);
    let tuck = attitude(art, state, "tuck");
    let posture = attitude(art, state, "posture");
    let crouch = attitude(art, state, "crouch") + 0.2 * tuck;
    let lean = attitude(art, state, "lean");
    let shift = attitude(art, state, "shift");
    let stance = attitude(art, state, "stance_width");
    let arch = attitude(art, state, "arch");
    let trunk = art.trunk().map(str::to_string);
    let head = art.head().map(|c| c.id.clone());
    let necks: Vec<String> = art.group("spine").iter().filter(|id| Some(id.as_str()) != trunk.as_deref()).cloned().collect();

    // tuck first: it writes to crouch.
    if tuck != 0.0 {
        for id in art.group("tail") {
            add(art, &mut out, &format!("{id}:lift"), -tuck);
        }
        for id in art.group("ears") {
            add(art, &mut out, &format!("{id}:lift"), -0.6 * tuck);
        }
        if let Some(h) = &head {
            add(art, &mut out, &format!("{h}:pitch"), -10.0 * tuck);
        }
    }
    if posture != 0.0 {
        if let Some(t) = &trunk {
            add(art, &mut out, &format!("{t}:bend"), 0.25 * posture);
        }
        for n in &necks {
            add(art, &mut out, &format!("{n}:lift"), 0.5 * posture);
        }
        if let Some(h) = &head {
            add(art, &mut out, &format!("{h}:pitch"), 8.0 * posture);
        }
        let cur = out.value(art, "body:move.y");
        let mut target = cur + 0.04 * posture;
        if let Some(limit) = raise_limit(art) {
            if target > cur {
                target = target.min(cur.max(limit));
            }
        }
        add(art, &mut out, "body:move.y", target - cur);
    }
    if crouch != 0.0 {
        let cur = out.value(art, "body:move.y");
        let mut target = cur - 0.45 * crouch * art.body.height / l;
        if let Some(limit) = drop_limit(art) {
            if target < cur {
                target = target.max(cur.min(limit));
            }
        }
        add(art, &mut out, "body:move.y", target - cur);
    }
    if lean != 0.0 {
        add(art, &mut out, "body:move.z", 0.12 * lean);
        add(art, &mut out, "body:pitch", 6.0 * lean);
    }
    if shift != 0.0 {
        let n = art.supports.len();
        let half = if n == 0 { 0.0 } else { art.supports.iter().map(|s| s.rest[0].abs()).sum::<f32>() / n as f32 };
        add(art, &mut out, "body:move.x", shift * half / l);
        add(art, &mut out, "body:roll", -3.0 * shift);
    }
    if stance != 0.0 {
        for s in &art.supports {
            if s.rest[0].abs() > 1e-6 {
                add(art, &mut out, &format!("{}:pos.x", s.effector), 0.15 * stance * s.rest[0].signum());
            }
        }
    }
    if arch != 0.0 {
        if let Some(chain) = trunk.as_deref().and_then(|t| art.chain(t)) {
            let n = chain.joints.len();
            let raw: Vec<f32> = (0..n).map(|j| (std::f32::consts::PI * (j as f32 + 0.5) / n as f32).sin()).collect();
            let m = raw.iter().copied().fold(0.0f32, f32::max).max(1e-6);
            for (j, bone) in chain.joints.iter().enumerate() {
                for (channel, ak) in arch_channels(art, bone) {
                    let Some((_, k)) = art.channel(&channel) else {
                        continue;
                    };
                    // Rounding the back lowers each joint's tip: against the lift direction.
                    let d = -(arch * raw[j] / m) * ak;
                    let cur = out.value(art, &channel);
                    let next = range_map(range_unmap(cur, k.min, k.max) + d, k.min, k.max);
                    add(art, &mut out, &channel, next - cur);
                }
            }
        }
    }
    let look = |name: &str| {
        let channel = format!("look:{name}");
        match art.channel(&channel) {
            Some((_, k)) => state.values.get(&channel).map_or(0.0, |v| v - k.neutral),
            None => 0.0,
        }
    };
    for (v, chain_comp, head_comp) in [(look("pitch"), "bend", "pitch"), (look("yaw"), "sway", "yaw")] {
        if v == 0.0 {
            continue;
        }
        for n in &necks {
            add(art, &mut out, &format!("{n}:{chain_comp}"), v);
        }
        if let Some(h) = &head {
            let channel = format!("{h}:{head_comp}");
            if let Some((_, k)) = art.channel(&channel) {
                add(art, &mut out, &channel, v * if v >= 0.0 { k.max } else { -k.min });
            }
        }
    }
    out
}

/// The `joint:` rotation channels of a trunk joint along its lift direction, with the share of
/// the direction on each (section 4.4).
pub(crate) fn arch_channels(art: &Articulation, bone: &str) -> Vec<(String, f32)> {
    let a = art.axes.get(bone).copied().unwrap_or(JointAxes::RAW).lift;
    let ctl = format!("joint:{bone}");
    let pairs = if art.channel(&format!("{ctl}:swing.x")).is_some() {
        vec![(format!("{ctl}:swing.x"), a[0]), (format!("{ctl}:swing.z"), a[1])]
    } else {
        vec![(format!("{ctl}:rx"), a[0])]
    };
    pairs.into_iter().filter(|(_, k)| *k != 0.0).collect()
}

/// What one driver added to its target.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverEffect {
    pub id: String,
    pub target: String,
    pub contribution: f32,
}

/// Apply every driver in list order (section 2.2): `target += factor * (source - neutral) /
/// source_scale + offset`. Returns the new state and each driver's contribution.
pub fn apply_drivers(art: &Articulation, state: &ControlState) -> (ControlState, Vec<DriverEffect>) {
    let mut out = state.clone();
    let mut effects = Vec::new();
    for d in &art.drivers {
        let (Some((_, src)), Some(_)) = (art.channel(&d.source), art.channel(&d.target)) else {
            continue;
        };
        let scale = match src.unit {
            Unit::Deg | Unit::Range => {
                let s = (src.max - src.neutral).max(src.neutral - src.min);
                if s.is_finite() && s > 0.0 {
                    s
                } else {
                    1.0
                }
            }
            _ => 1.0,
        };
        let v = state.value(art, &d.source);
        let contribution = d.factor * (v - src.neutral) / scale + d.offset;
        add(art, &mut out, &d.target, contribution);
        effects.push(DriverEffect { id: d.id.clone(), target: d.target.clone(), contribution });
    }
    (out, effects)
}

/// A driver whose source is the target of another driver is an error, so the result does not
/// depend on the order of the list.
pub fn validate_drivers(drivers: &[ControlDriver]) -> Result<()> {
    let targets: BTreeSet<&str> = drivers.iter().map(|d| d.target.as_str()).collect();
    for d in drivers {
        if targets.contains(d.source.as_str()) {
            return Err(OntogenError::new("articulation.driver_chain", format!("driver `{}` follows `{}`, which another driver writes", d.id, d.source))
                .subjects([d.id.clone(), d.source.clone()])
                .hint("drive both channels from the original source instead of chaining drivers"));
        }
    }
    Ok(())
}

/// `left` and `right` exchanged in a dotted component name (`blink.left`, `left.yaw`).
fn swap_side(name: &str) -> String {
    name.split('.')
        .map(|t| match t {
            "left" => "right",
            "right" => "left",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// The mirrored state (section 2.1): each channel takes the value of its partner channel times
/// the partner component's `mirror_sign`. Controls without a partner mirror onto themselves;
/// left/right components are exchanged. Channels the body lacks are kept as they are.
pub fn mirror_state(art: &Articulation, state: &ControlState) -> ControlState {
    let mut out = ControlState::new();
    for (channel, v) in &state.values {
        let Some((c, k)) = art.channel(channel) else {
            out.values.insert(channel.clone(), *v);
            continue;
        };
        let partner = c.mirror.as_deref().unwrap_or(&c.id);
        let name = swap_side(&k.name);
        let mut target = format!("{partner}:{name}");
        if art.channel(&target).is_none() {
            target = format!("{}:{name}", c.id);
            if art.channel(&target).is_none() {
                target = channel.clone();
            }
        }
        out.values.insert(target, v * k.mirror_sign);
    }
    out
}
