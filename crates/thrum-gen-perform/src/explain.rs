//! Explain (docs/motion-evaluation.md section 8): what produced a channel's value, or what
//! moves a landmark, at a time.

use crate::compile::time::{AMPLITUDE, AMPLITUDE_SECONDARY, OVERLAP, SNAP};
use crate::compiled::CompiledPerformance;
use crate::eval::layers::{control_frame, Trace};
use crate::eval::EvalCtx;
use crate::types::{Explanation, GoalSubject};
use glam::Vec3;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_rig::LandmarkDef;

fn goal_kind(k: crate::types::GoalKind) -> String {
    serde_json::to_value(k).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// The contributions to a channel at `t`, bottom to top. `neutral` plus the contributions'
/// values is the channel's value.
pub fn explain(cp: &CompiledPerformance, channel: &str, t: f32) -> Result<Explanation> {
    let c =
        cp.table.index(channel).ok_or_else(|| OntogenError::new("motion.unknown_channel", format!("the body has no channel `{channel}`")).subject(channel))?;
    let mut trace = Trace { channel: c, entries: Vec::new() };
    let ctx = EvalCtx::full(cp.fold_rank);
    let cf = control_frame(cp, t, Some(&mut trace), &ctx);
    let mut contributions = trace.entries;
    // Style factors applied inside source values.
    let style = cp.style.at(t);
    for layer in &cp.layers {
        if !layer.sources.iter().any(|s| s.channels.contains(&c)) {
            continue;
        }
        let k = if layer.level == thrum_gen_motion::MotionLevel::Primary { AMPLITUDE } else { AMPLITUDE_SECONDARY };
        let a = style.get(k, layer.exempt);
        if a != 1.0 && cp.amplitude_on[c as usize] {
            contributions.push(info(&layer.id, "style", format!("amplitude {a} applied to the layer's values")));
        }
        let s = style.get(SNAP, layer.exempt);
        if s != 0.0 {
            contributions.push(info(&layer.id, "style", format!("snap {s} applied to eases")));
        }
        let o = style.get(OVERLAP, layer.exempt);
        if o != 1.0 {
            contributions.push(info(&layer.id, "style", format!("overlap {o} applied to pose offsets")));
        }
    }
    // Overrides of the bones the channel drives.
    let bones: Vec<String> = cp.art.channel(channel).map(|(ctl, _)| ctl.bones.clone()).unwrap_or_default();
    let control = channel.rsplit_once(':').map_or(channel, |(c, _)| c);
    for g in &cf.goals {
        let hits = match &g.subject {
            GoalSubject::Effector { id } => cp.effectors.get(id.index()).is_some_and(|e| e == control),
            GoalSubject::Control { id } => cp.art.controls.get(id.index()).is_some_and(|ctl| ctl.bones.iter().any(|b| bones.contains(b))),
            GoalSubject::Bones { bones: bs } => bs.iter().any(|b| bones.iter().any(|n| n == cp.bone_name(*b))),
            GoalSubject::Landmark { .. } => control == "body",
        };
        if hits {
            let mut e = info("", "constraint", format!("{} goal overrides the bones this channel drives", goal_kind(g.kind)));
            e.origin = Some(cp.origin(g.origin).clone());
            e.weight = g.weight;
            contributions.push(e);
        }
    }
    for f in &cf.followers {
        if f.weight != 0.0 && bones.iter().any(|b| b == cp.bone_name(f.bone)) {
            let mut e = info("", "follower", format!("follower deflects bone `{}`", cp.bone_name(f.bone)));
            e.origin = Some(cp.origin(f.dynamic).clone());
            e.weight = f.weight;
            contributions.push(e);
        }
    }
    Ok(Explanation { channel: channel.to_string(), time: t, value: cf.values[c as usize], neutral: cp.table.neutral[c as usize], contributions })
}

fn info(layer: &str, kind: &str, note: String) -> crate::types::Contribution {
    crate::types::Contribution { layer: layer.to_string(), source: String::new(), origin: None, kind: kind.to_string(), value: 0.0, weight: 1.0, note }
}

/// The controls that move a landmark and the goals active on it at `t`. `value` is the
/// landmark's model-space displacement from bind, metres.
pub fn explain_landmark(cp: &CompiledPerformance, landmark: &str, t: f32) -> Result<Explanation> {
    let def = cp
        .art
        .landmarks
        .get(landmark)
        .ok_or_else(|| OntogenError::new("motion.unknown_landmark", format!("the body has no landmark `{landmark}`")).subject(landmark))?;
    let frame = crate::sample(cp, t);
    let cf = crate::sample_channels(cp, t);
    let mut bones: Vec<String> = Vec::new();
    let mut start = match def {
        LandmarkDef::Bone(b) => cp.bone_index.get(&b.bone).map(|&i| i as usize),
        LandmarkDef::Com(_) => None,
    };
    while let Some(b) = start {
        bones.push(cp.rig.bones[b].id.clone());
        start = cp.rig.bones[b].parent.map(|p| p as usize);
    }
    let mut contributions = Vec::new();
    for ctl in &cp.art.controls {
        if !(ctl.bones.iter().any(|b| bones.contains(b)) || matches!(def, LandmarkDef::Com(_)) || ctl.id == "root") {
            continue;
        }
        for k in &ctl.components {
            let name = format!("{}:{}", ctl.id, k.name);
            if let Some(i) = cp.table.index(&name) {
                let v = cf.values[i as usize];
                if v != k.neutral {
                    let mut e = info("", "control", format!("`{name}` = {v}"));
                    e.source = name;
                    e.value = v - k.neutral;
                    contributions.push(e);
                }
            }
        }
    }
    for d in cp.followers.dynamics.iter() {
        if !d.bones.iter().any(|b| bones.iter().any(|n| n == cp.bone_name(*b))) {
            continue;
        }
        let lags = crate::dynamics::follower_lag(cp, &d.id, (t - 0.5).max(0.0), (t + 0.5).min(cp.duration));
        let (lag, corr) = lags
            .iter()
            .filter(|(b, _, _)| bones.iter().any(|n| n == cp.bone_name(*b)))
            .map(|(_, l, c)| (*l, *c))
            .fold((0.0f32, 0.0f32), |a, x| if x.0.abs() > a.0.abs() { x } else { a });
        let weight = cf.followers.iter().find(|f| f.dynamic == d.origin).map_or(0.0, |f| f.weight);
        let mut e = info("", "follower", format!("follower `{}` lags its kinematic target by {lag} s (correlation {corr})", d.id));
        e.source = d.id.clone();
        e.origin = Some(cp.origin(d.origin).clone());
        e.weight = weight;
        contributions.push(e);
    }
    for g in &cf.goals {
        let hits = match &g.subject {
            GoalSubject::Effector { id } => cp.effectors.get(id.index()).is_some_and(|e| e == landmark || format!("{e}.tip") == landmark),
            GoalSubject::Landmark { id } => cp.landmark_name(*id) == landmark,
            _ => false,
        };
        if hits {
            let mut e = info("", &goal_kind(g.kind), format!("goal toward {:?}", g.target));
            e.origin = Some(cp.origin(g.origin).clone());
            e.weight = g.weight;
            contributions.push(e);
        }
    }
    let bind = thrum_gen_rig::bind_pose(&cp.rig);
    let p0 = thrum_gen_rig::landmark_position(&cp.art, &cp.rig, &bind, landmark).map_or(Vec3::ZERO, Vec3::from_array);
    let p1 = thrum_gen_rig::landmark_position(&cp.art, &cp.rig, &frame.pose, landmark).map_or(Vec3::ZERO, Vec3::from_array);
    Ok(Explanation { channel: landmark.to_string(), time: t, value: (p1 - p0).length(), neutral: 0.0, contributions })
}
