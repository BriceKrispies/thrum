//! The gesture library (docs/motion-evaluation.md section 4.2): each gesture expands into the
//! keys of a pose source (relative to its `at`, scaled by its duration, with anticipation,
//! action and recovery phases) and, for `look` toward a target, a `look_at` constraint.
//!
//! Values are deviations from neutral in body-normalised units; channels the body lacks are
//! left out. The expansion is what `realise_gesture` writes into a document.

use crate::compile::time::{StyleAt, HESITATION, WEIGHT};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::{Constraint, ConstraintSpec, Ease, GestureSource, Interp, Lead, PoseKey, PoseRole, PoseSource, Span, TargetRef, TimeRef, Timeline};
use thrum_gen_rig::{Articulation, ChannelTable, ControlKind};

/// What a gesture expanded to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expansion {
    pub source: String,
    pub gesture: String,
    /// The pose source the gesture realises to (keys `<gesture id>.<phase>`), when it writes
    /// any channel.
    pub poses: Option<PoseSource>,
    /// The phase of each key of `poses`.
    pub phases: Vec<String>,
    /// Constraints the gesture adds (`look` toward a target).
    pub constraints: Vec<Constraint>,
    /// The leap a `hop` expands to (`<gesture id>.leap`).
    pub leap: Option<thrum_gen_motion::LeapSource>,
    /// When the gesture did not fit before the end of the performance: its nominal length and
    /// the time it was compressed into, seconds.
    #[serde(default)]
    pub compressed: Option<[f32; 2]>,
}

/// Where the creature is and what it can reach, at the gesture's start.
pub(crate) struct GestureInput<'a> {
    pub art: &'a Articulation,
    pub table: &'a ChannelTable,
    pub timeline: &'a Timeline,
    pub style: StyleAt,
    /// World position of the target, when the gesture has one.
    pub target: Option<Vec3>,
    /// Root position and heading (degrees) at the gesture's start.
    pub root: (Vec3, f32),
    /// Model-space position of the head at bind.
    pub head: Vec3,
}

struct GKey {
    phase: &'static str,
    role: PoseRole,
    at: f32,
    values: Vec<(String, f32)>,
    interp: Interp,
}

fn smooth() -> Interp {
    Interp::Ease { ease: Ease::Smooth {} }
}

fn key(phase: &'static str, role: PoseRole, at: f32, values: Vec<(String, f32)>) -> GKey {
    GKey { phase, role, at, values, interp: smooth() }
}

struct Parts {
    head: Option<String>,
    head_orient: bool,
    necks: Vec<String>,
    trunk: Option<String>,
    ears: Vec<(String, bool, thrum_gen_core::Side)>,
    tails: Vec<String>,
}

fn parts(art: &Articulation) -> Parts {
    let trunk = art.trunk().map(str::to_string);
    let head = art.head().map(|c| c.id.clone());
    let head_orient = art.head().is_some_and(|c| c.kind == ControlKind::Orient);
    let necks = art.group("spine").iter().filter(|id| Some(id.as_str()) != trunk.as_deref()).cloned().collect();
    let ears = art.group("ears").iter().filter_map(|id| art.control(id).map(|c| (id.clone(), c.kind == ControlKind::Orient, c.side))).collect();
    Parts { head, head_orient, necks, trunk, ears, tails: art.group("tail").to_vec() }
}

impl Parts {
    /// Head pitch, yaw or roll in degrees (a chain head takes a range fraction of 50 degrees).
    fn head(&self, comp: &str, deg: f32, out: &mut Vec<(String, f32)>) {
        if let Some(h) = &self.head {
            if self.head_orient {
                out.push((format!("{h}:{comp}"), deg));
            } else {
                let c = match comp {
                    "pitch" => "lift",
                    "yaw" => "turn",
                    _ => "twist",
                };
                out.push((format!("{h}:{c}"), deg / 50.0));
            }
        }
    }
    fn necks(&self, comp: &str, v: f32, out: &mut Vec<(String, f32)>) {
        for n in &self.necks {
            out.push((format!("{n}:{comp}"), v));
        }
    }
    fn tails(&self, comp: &str, v: f32, out: &mut Vec<(String, f32)>) {
        for t in &self.tails {
            out.push((format!("{t}:{comp}"), v));
        }
    }
    /// Ear lift, turn or curl; `side` 0 both, positive left, negative right.
    fn ears(&self, comp: &str, v: f32, side: f32, out: &mut Vec<(String, f32)>) {
        for (id, orient, s) in &self.ears {
            let take = side == 0.0
                || (side > 0.0 && *s == thrum_gen_core::Side::Left)
                || (side < 0.0 && *s == thrum_gen_core::Side::Right)
                || *s == thrum_gen_core::Side::Center;
            if !take {
                continue;
            }
            if *orient {
                let (c, scale) = match comp {
                    "turn" => ("yaw", 40.0),
                    "lift" => ("pitch", 40.0),
                    _ => continue,
                };
                out.push((format!("{id}:{c}"), v * scale));
            } else {
                out.push((format!("{id}:{comp}"), v));
            }
        }
    }
}

fn param(g: &GestureSource, name: &str, default: f32) -> f32 {
    g.params.get(name).copied().unwrap_or(default)
}

/// Direction of the target from the head in the root frame: yaw (positive to the left) and
/// pitch (positive up), degrees.
fn direction(input: &GestureInput, g: &GestureSource) -> (f32, f32) {
    match input.target {
        Some(target) => {
            let (pos, heading) = input.root;
            let rot = Quat::from_rotation_y(heading.to_radians());
            let head_world = pos + rot * input.head;
            let local = rot.inverse() * (target - head_world);
            let yaw = local.x.atan2(local.z).to_degrees().clamp(-120.0, 120.0);
            let pitch = local.y.atan2(local.x.hypot(local.z)).to_degrees().clamp(-60.0, 60.0);
            (yaw, pitch)
        }
        None => (param(g, "yaw", 30.0), param(g, "pitch", 0.0)),
    }
}

/// Expand a gesture. `hop` is a travelling gesture and is refused by the caller first.
pub(crate) fn expand_gesture(g: &GestureSource, input: &GestureInput) -> Result<Expansion> {
    let a = param(g, "amount", 1.0);
    let p = parts(input.art);
    let mut constraints = Vec::new();
    let mut keys: Vec<GKey> = Vec::new();
    let mut hop: Option<thrum_gen_motion::LeapSource> = None;
    let zero = Vec::new;
    let d = g.duration;
    match g.gesture.as_str() {
        "look" => {
            if let Some(target) = &g.target {
                let to = clamp_ref(input.timeline, &g.at, g.at.shifted(d), d);
                constraints.push(Constraint {
                    id: format!("{}.look", g.id),
                    spec: ConstraintSpec::LookAt { target: target.clone(), head_share: 0.6, eyes: true, lead: Lead::default() },
                    span: Span { from: g.at.clone(), to },
                    blend_in: 0.25 * d,
                    blend_out: 0.25 * d,
                    weight: a.clamp(0.0, 1.0),
                    priority: 0,
                    tolerance: 4.0,
                });
            } else {
                let (yaw, pitch) = (param(g, "yaw", 0.0), param(g, "pitch", 0.0));
                let mut v = Vec::new();
                p.head("yaw", 0.6 * yaw * a, &mut v);
                p.head("pitch", 0.6 * pitch * a, &mut v);
                p.necks("sway", 0.4 * yaw * a / 80.0, &mut v);
                p.necks("lift", 0.4 * pitch * a / 80.0, &mut v);
                keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
                keys.push(key("action", PoseRole::Key, 0.3, v.clone()));
                keys.push(key("action", PoseRole::Hold, 0.8, v));
                keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
            }
        }
        "glance" => {
            let (yaw, pitch) = direction(input, g);
            let hold = param(g, "hold", 0.25);
            let head_yaw = 0.3 * a * yaw;
            let mut v = Vec::new();
            v.push(("gaze:yaw".to_string(), (yaw - head_yaw).clamp(-40.0, 40.0)));
            v.push(("gaze:pitch".to_string(), pitch.clamp(-30.0, 30.0)));
            p.head("yaw", head_yaw, &mut v);
            let t1 = 0.2;
            let t2 = (t1 + hold / d).min(0.8);
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("action", PoseRole::Key, t1, v.clone()));
            keys.push(key("action", PoseRole::Hold, t2, v));
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "double_take" => {
            let (yaw, _) = direction(input, g);
            let delay = param(g, "delay", 0.3) / d;
            let mut partial = Vec::new();
            p.head("yaw", 0.4 * yaw * a * 0.6, &mut partial);
            let mut full = Vec::new();
            p.head("yaw", 0.6 * yaw * a, &mut full);
            p.necks("sway", 0.4 * yaw * a / 80.0, &mut full);
            let mut flinch = full.clone();
            flinch.push(("attitude:tuck".to_string(), 0.15 * a));
            let t3 = (0.25 + delay).min(0.6);
            let t4 = (t3 + 0.12).min(0.75);
            let t5 = (t4 + 0.15).min(0.9);
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("action", PoseRole::Key, 0.12, partial));
            keys.push(key("action", PoseRole::Key, 0.25, zero()));
            keys.push(key("action", PoseRole::Hold, t3, zero()));
            let mut k = key("action", PoseRole::Key, t4, flinch);
            k.interp = Interp::Ease { ease: Ease::Back { overshoot: 0.1 } };
            keys.push(k);
            keys.push(key("action", PoseRole::Hold, t5, full));
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "blink" => {
            let v = vec![("face:blink.left".to_string(), 1.0), ("face:blink.right".to_string(), 1.0)];
            let mut k0 = key("anticipation", PoseRole::Key, 0.0, zero());
            k0.interp = Interp::Ease { ease: Ease::In { power: 2.0 } };
            let mut k1 = key("action", PoseRole::Key, 0.4, v);
            k1.interp = Interp::Ease { ease: Ease::Out { power: 2.0 } };
            keys.push(k0);
            keys.push(k1);
            keys.push(key("recovery", PoseRole::Key, 1.0, zero()));
        }
        "head_tilt" => {
            let side = param(g, "side", 1.0);
            let mut v = Vec::new();
            p.head("roll", 20.0 * a * side.signum(), &mut v);
            p.ears("lift", 0.3 * a, -side.signum(), &mut v);
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("action", PoseRole::Key, 0.3, v.clone()));
            keys.push(key("action", PoseRole::Hold, 0.7, v));
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "nod" | "shake" => {
            let nod = g.gesture == "nod";
            let count = param(g, "count", 2.0).round().max(1.0) as usize;
            let (comp, deg, neck_comp, neck) = if nod { ("pitch", 15.0, "lift", 0.15) } else { ("yaw", 20.0, "sway", 0.15) };
            let pose = |f: f32| {
                let mut v = Vec::new();
                p.head(comp, deg * a * f, &mut v);
                p.necks(neck_comp, neck * a * f, &mut v);
                v
            };
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("anticipation", PoseRole::Anticipation, 0.06, pose(0.2)));
            for i in 0..count {
                let decay = 0.7f32.powi(i as i32);
                let (first, second) = if nod { (-decay, 0.3 * decay) } else { (decay, -decay) };
                keys.push(key("action", PoseRole::Key, 0.1 + 0.8 * (i as f32 + 0.25) / count as f32, pose(first)));
                keys.push(key("action", PoseRole::Key, 0.1 + 0.8 * (i as f32 + 0.75) / count as f32, pose(second)));
            }
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "sniff" => {
            let count = param(g, "count", 3.0).round().max(1.0) as usize;
            let yaw = if g.target.is_some() { 0.5 * direction(input, g).0 } else { 0.0 };
            let noses: Vec<String> = input
                .art
                .control("face")
                .map(|c| {
                    c.components
                        .iter()
                        .filter(|k| k.name.starts_with("shape.") && (k.name.contains("nose") || k.name.contains("sniff")))
                        .map(|k| format!("face:{}", k.name))
                        .collect()
                })
                .unwrap_or_default();
            let reach = |pulse: f32| {
                let mut v = Vec::new();
                p.necks("lift", -0.3 * a, &mut v);
                p.head("pitch", -10.0 * a - 3.0 * a * pulse, &mut v);
                p.head("yaw", yaw, &mut v);
                for n in &noses {
                    v.push((n.clone(), 0.6 * a * pulse));
                }
                v
            };
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("action", PoseRole::Key, 0.2, reach(0.0)));
            for i in 0..count {
                let c = 0.2 + 0.6 * (i as f32 + 0.5) / count as f32;
                let e = 0.2 + 0.6 * (i as f32 + 1.0) / count as f32;
                keys.push(key("action", PoseRole::Key, c, reach(1.0)));
                keys.push(key("action", PoseRole::Key, e.min(0.8), reach(0.0)));
            }
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "flinch" => {
            let away = match input.target {
                Some(_) => direction(input, g).0 + 180.0,
                None => param(g, "away_deg", 180.0),
            }
            .to_radians();
            let lids: Vec<String> = ["lid.upper.left", "lid.upper.right"].iter().map(|n| format!("face:{n}")).collect();
            let body = |f: f32, lid: f32, blink: f32| {
                let mut v = vec![
                    ("attitude:tuck".to_string(), 0.5 * a * f),
                    ("body:move.x".to_string(), 0.08 * a * f * away.sin()),
                    ("body:move.z".to_string(), 0.08 * a * f * away.cos()),
                ];
                p.ears("lift", -0.5 * a * f, 0.0, &mut v);
                for l in &lids {
                    v.push((l.clone(), lid));
                }
                v.push(("face:blink.left".to_string(), blink));
                v.push(("face:blink.right".to_string(), blink));
                v
            };
            let mut k0 = key("anticipation", PoseRole::Key, 0.0, zero());
            k0.interp = Interp::Ease { ease: Ease::Back { overshoot: 0.2 } };
            keys.push(k0);
            keys.push(key("action", PoseRole::Key, 0.15, body(1.0, -0.5 * a, 0.0)));
            keys.push(key("action", PoseRole::Key, 0.3, body(1.0, 0.0, a.min(1.0))));
            keys.push(key("action", PoseRole::Hold, 0.6, body(1.0, 0.0, 0.0)));
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "crouch" => {
            let hold = param(g, "hold", 0.3 * d) / d;
            let v = vec![("attitude:crouch".to_string(), 0.4 * a)];
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("action", PoseRole::Key, 0.3, v.clone()));
            keys.push(key("action", PoseRole::Hold, (0.3 + hold).min(0.85), v));
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "ear_flick" | "ear_perk" | "ears_back" => {
            let side = param(g, "side", 0.0);
            let mut v1 = Vec::new();
            let mut v2 = Vec::new();
            match g.gesture.as_str() {
                "ear_flick" => {
                    p.ears("turn", 0.4 * a, side, &mut v1);
                    p.ears("turn", -0.1 * a, side, &mut v2);
                    keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
                    keys.push(key("action", PoseRole::Key, 0.2, v1));
                    keys.push(key("action", PoseRole::Key, 0.45, v2));
                }
                "ear_perk" => {
                    p.ears("lift", 0.6 * a, side, &mut v1);
                    p.ears("turn", 0.0, side, &mut v1);
                    keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
                    keys.push(key("action", PoseRole::Key, 0.3, v1.clone()));
                    keys.push(key("action", PoseRole::Hold, 0.8, v1));
                }
                _ => {
                    p.ears("lift", -0.6 * a, side, &mut v1);
                    p.ears("curl", -0.3 * a, side, &mut v1);
                    keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
                    keys.push(key("action", PoseRole::Key, 0.3, v1.clone()));
                    keys.push(key("action", PoseRole::Hold, 0.8, v1));
                }
            }
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "tail_tuck" | "tail_raise" => {
            let (lift, curl) = if g.gesture == "tail_tuck" { (-0.7, 0.4) } else { (0.7, -0.2) };
            let mut v = Vec::new();
            p.tails("lift", lift * a, &mut v);
            p.tails("curl", curl * a, &mut v);
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("action", PoseRole::Key, 0.3, v.clone()));
            keys.push(key("action", PoseRole::Hold, 0.8, v));
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "shake_off" => {
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            for i in 0..4 {
                let f = if i % 2 == 0 { 1.0 } else { -1.0 } * 0.8f32.powi(i);
                let mut v = Vec::new();
                p.head("roll", 25.0 * a * f, &mut v);
                p.necks("twist", 0.4 * a * f, &mut v);
                if let Some(t) = &p.trunk {
                    v.push((format!("{t}:twist"), 0.3 * a * f));
                }
                p.tails("twist", 0.5 * a * f, &mut v);
                keys.push(key("action", PoseRole::Key, 0.1 + 0.7 * (i as f32 + 0.5) / 4.0, v));
            }
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "head_dip" => {
            let mut v = Vec::new();
            p.head("pitch", -20.0 * a, &mut v);
            p.head("yaw", 15.0 * a, &mut v);
            p.ears("lift", -0.3 * a, 0.0, &mut v);
            v.push(("gaze:pitch".to_string(), 10.0 * a));
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("action", PoseRole::Key, 0.35, v.clone()));
            keys.push(key("action", PoseRole::Hold, 0.75, v));
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        "hop" => {
            let leap = crate::compile::travel::hop_leap(g);
            // Flight time on level ground, for placing the recovery after the landing.
            let h = leap.apex * input.art.reference_length.max(1e-3);
            let flight = 2.0 * leap.hang * (2.0 * h / 9.81).sqrt();
            let land = 0.3 + flight / d;
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("anticipation", PoseRole::Anticipation, 0.2, vec![("attitude:crouch".to_string(), 0.35 * a)]));
            keys.push(key("action", PoseRole::Key, 0.3, zero()));
            keys.push(key("recovery", PoseRole::Key, land + 0.05 / d, vec![("attitude:crouch".to_string(), 0.25 * a)]));
            keys.push(key("recovery", PoseRole::Settle, land + 0.35 / d, zero()));
            hop = Some(leap);
        }
        "weight_settle" => {
            let dd = 0.05 * a * (1.0 + 0.5 * input.style.values[WEIGHT]);
            let v = |f: f32| vec![("body:move.y".to_string(), dd * f)];
            keys.push(key("anticipation", PoseRole::Key, 0.0, zero()));
            keys.push(key("action", PoseRole::Key, 0.25, v(-1.0)));
            keys.push(key("action", PoseRole::Key, 0.5, v(0.4)));
            keys.push(key("recovery", PoseRole::Key, 0.75, v(-0.15)));
            keys.push(key("recovery", PoseRole::Settle, 1.0, zero()));
        }
        other => {
            return Err(OntogenError::new("motion.source_unavailable", format!("gesture `{other}` of `{}` has no expansion", g.id))
                .subject(g.id.as_str())
                .subject(other));
        }
    }

    // Hesitation: committed moves start later, compressing the rest of the gesture.
    let h = input.style.values[HESITATION];
    if h > 0.0 && hop.is_none() {
        for k in keys.iter_mut().filter(|k| k.at > 0.0 && k.at < 1.0) {
            k.at += 0.2 * h * (1.0 - k.at);
        }
    }

    // Channels the body has, with every key holding every channel.
    let mut channels: Vec<String> = Vec::new();
    for k in &keys {
        for (c, _) in &k.values {
            if input.table.index(c).is_some() && !channels.contains(c) {
                channels.push(c.clone());
            }
        }
    }
    if channels.is_empty() {
        return Ok(Expansion { source: g.id.clone(), gesture: g.gesture.clone(), poses: None, phases: Vec::new(), constraints, leap: hop, compressed: None });
    }
    let at_s = input.timeline.seconds(&g.at)?;
    let room = (input.timeline.total - at_s).max(0.0);
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for k in &keys {
        *counts.entry(k.phase).or_default() += 1;
    }
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    let mut pose_keys = Vec::new();
    let mut phases = Vec::new();
    let shifts = key_shifts(&keys.iter().map(|k| k.at * d).collect::<Vec<f32>>(), room);
    let nominal = keys.iter().map(|k| k.at * d).fold(0.0f32, f32::max);
    let compressed = (nominal > room).then_some([nominal, room]);
    for (k, &shift) in keys.iter().zip(&shifts) {
        let n = seen.entry(k.phase).or_default();
        *n += 1;
        let id = if counts[k.phase] == 1 { format!("{}.{}", g.id, k.phase) } else { format!("{}.{}.{}", g.id, k.phase, n) };
        let mut pose = BTreeMap::new();
        for c in &channels {
            let dev = k.values.iter().rev().find(|(n, _)| n == c).map_or(0.0, |(_, v)| *v);
            let neutral = input.table.index(c).and_then(|i| input.table.neutral.get(i as usize).copied()).unwrap_or(0.0);
            pose.insert(c.clone(), neutral + dev);
        }
        pose_keys.push(PoseKey {
            id,
            at: g.at.shifted(shift),
            role: k.role,
            pose,
            interp: k.interp.clone(),
            channel_interp: BTreeMap::new(),
            offsets: BTreeMap::new(),
            base: None,
            goals: Vec::new(),
            style_exempt: Vec::new(),
            note: format!("{} {} of gesture `{}`", g.gesture, k.phase, g.id),
        });
        phases.push(k.phase.to_string());
    }
    if g.gesture == "nod" || g.gesture == "shake" {
        for pk in pose_keys.iter_mut().skip(1) {
            for n in &p.necks {
                pk.offsets.insert(format!("{n}:*"), 0.04);
            }
        }
    }
    if g.gesture == "shake_off" {
        for pk in pose_keys.iter_mut().skip(1) {
            for n in &p.necks {
                pk.offsets.insert(format!("{n}:*"), 0.03);
            }
            if let Some(t) = &p.trunk {
                pk.offsets.insert(format!("{t}:*"), 0.06);
            }
            for t in &p.tails {
                pk.offsets.insert(format!("{t}:*"), 0.1);
            }
        }
    }
    let poses = PoseSource { id: g.id.clone(), span: None, blend_in: 0.0, blend_out: 0.0, reference: None, keys: pose_keys };
    Ok(Expansion { source: g.id.clone(), gesture: g.gesture.clone(), poses: Some(poses), phases, constraints, leap: hop, compressed })
}

/// Minimum spacing of compressed gesture keys, seconds.
const MIN_KEY_SPACING: f32 = 1e-3;

/// Key offsets from the gesture's start, kept inside `room` seconds: as given when they fit,
/// otherwise compressed proportionally into `room` with at least [`MIN_KEY_SPACING`] between
/// keys where `room` allows it, else equally spaced. Never beyond `room`, order kept.
pub(crate) fn key_shifts(nominal: &[f32], room: f32) -> Vec<f32> {
    let n = nominal.len();
    let room = room.max(0.0);
    let end = nominal.iter().copied().fold(0.0f32, f32::max);
    let mut out: Vec<f32> = if end > room && end > 0.0 { nominal.iter().map(|t| t / end * room).collect() } else { nominal.to_vec() };
    if n < 2 {
        return out.into_iter().map(|t| t.clamp(0.0, room)).collect();
    }
    let need = MIN_KEY_SPACING * (n - 1) as f32;
    if need > room {
        return (0..n).map(|i| room * i as f32 / (n - 1) as f32).collect();
    }
    for i in 1..n {
        out[i] = out[i].max(out[i - 1] + MIN_KEY_SPACING);
    }
    for i in (0..n).rev() {
        let cap = room - MIN_KEY_SPACING * (n - 1 - i) as f32;
        out[i] = out[i].min(cap);
        if i + 1 < n {
            out[i] = out[i].min(out[i + 1] - MIN_KEY_SPACING);
        }
    }
    out.into_iter().map(|t| t.clamp(0.0, room)).collect()
}

/// The end of a gesture, kept inside the performance.
fn clamp_ref(timeline: &Timeline, at: &TimeRef, to: TimeRef, d: f32) -> TimeRef {
    match (timeline.seconds(at), timeline.seconds_unchecked(&to)) {
        (Ok(a), Ok(b)) if b > timeline.total => at.shifted((timeline.total - a).max(0.0)),
        (Ok(_), Ok(_)) => to,
        _ => at.shifted(d),
    }
}

/// The world position of a target reference at compile, for gestures: scene targets at `t`,
/// points as given, landmarks at their bind place under the root.
pub(crate) fn target_position(
    target: &TargetRef,
    scene: &thrum_gen_motion::Scene,
    timeline: &Timeline,
    t: f32,
    art: &Articulation,
    rig: &thrum_gen_core::RigData,
    root: (Vec3, f32),
) -> Option<Vec3> {
    let bind = |name: &str| {
        let pose = thrum_gen_rig::bind_pose(rig);
        thrum_gen_rig::landmark_position(art, rig, &pose, name).map(Vec3::from_array)
    };
    let rot = Quat::from_rotation_y(root.1.to_radians());
    match target {
        TargetRef::Scene { id } => scene.target(id).and_then(|tg| tg.position_at(timeline, t).ok()).map(Vec3::from_array),
        TargetRef::Point { point } => Some(Vec3::from_array(*point)),
        TargetRef::Landmark { id } => bind(id).map(|p| root.0 + rot * p),
        TargetRef::Relative { anchor, offset_len } => bind(anchor).map(|p| root.0 + rot * (p + Vec3::from_array(*offset_len) * art.reference_length)),
    }
}
