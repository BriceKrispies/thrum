//! Body over the supports (docs/locomotion.md section 6): crouch, terrain pitch and roll, bob,
//! sway, twist, lean, head stabilisation, tail drive and manipulator swing, generated after the
//! footfalls are frozen. Each track that moves the body is capped by bisection on its amplitude
//! so every planted support stays within reach of its actual attachment.

use crate::footfall::{reference_attachment, Hold};
use crate::pattern::GaitSpec;
use crate::types::{linear_track, root_to_world, sample_plan_track, PlanIssue, RootSample, G, SAMPLE_DT};
use glam::{Quat, Vec3};
use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};
use thrum_gen_core::RigData;
use thrum_gen_motion::{Style, Track};
use thrum_gen_rig::{Articulation, ControlKind};

/// Body channels the reach cap acts on, in this order.
pub const BODY_CHANNELS: [&str; 6] = ["body:move.x", "body:move.y", "body:move.z", "body:pitch", "body:yaw", "body:roll"];
const BISECTION_STEPS: usize = 16;
/// Half-width of the smoothing of local lowering, seconds.
const H_HALF: f32 = 0.15;

/// The bind origin of the body bone, model space.
pub(crate) fn body_origin(art: &Articulation, rig: &RigData) -> Vec3 {
    rig.bones.iter().find(|b| b.id == art.body.bone).map(|b| Vec3::new(b.bind_world[12], b.bind_world[13], b.bind_world[14])).unwrap_or(Vec3::new(
        0.0,
        art.body.height,
        0.0,
    ))
}

/// The world position of a support's attachment carried by the body: `body` holds the channel
/// values `[move.x, move.y, move.z, pitch, yaw, roll]` (len and degrees), applied about the body
/// bone's origin in the root frame of `root` (whose `position[1]` is `H`).
pub fn actual_attachment(art: &Articulation, rig: &RigData, support: &str, root: &RootSample, body: [f32; 6]) -> Option<[f32; 3]> {
    let sup = art.support(support)?;
    let o = body_origin(art, rig);
    Some(attach_world(o, art.reference_length, Vec3::from_array(sup.attach), root, body).to_array())
}

fn body_rotation(body: [f32; 6]) -> Quat {
    Quat::from_rotation_z(body[5].to_radians()) * Quat::from_rotation_x(body[3].to_radians()) * Quat::from_rotation_y(body[4].to_radians())
}

fn attach_world(o: Vec3, l: f32, attach: Vec3, root: &RootSample, body: [f32; 6]) -> Vec3 {
    let local = o + Vec3::new(body[0], body[1], body[2]) * l + body_rotation(body) * (attach - o);
    let p = root_to_world(root.position[0], root.position[2], root.heading, local.x, local.z);
    Vec3::new(p[0], root.position[1] + local.y, p[1])
}

/// Inputs of the body generator.
pub(crate) struct BodyInput<'a> {
    pub art: &'a Articulation,
    pub rig: &'a RigData,
    pub spec: &'a GaitSpec,
    pub root: &'a [RootSample],
    /// Longitudinal acceleration at each sample, m/s^2.
    pub accel: &'a [f32],
    /// Clocks of every support at each sample.
    pub theta: &'a [Vec<f32>],
    pub holds: &'a [Hold],
    pub gait: &'a BTreeMap<String, f32>,
    pub style: &'a Style,
    /// `(start, duration, amount)` of the hesitation.
    pub hesitation: (f32, f32, f32),
    pub cruise: f32,
    /// Effector tracks of the supports (for the manipulator swing).
    pub support_tracks: &'a BTreeMap<String, Track>,
    /// The body base lowering at each sample (the stance drop and local extra drops), metres.
    pub base: &'a [f32],
    /// Scales the gait motion at each sample (the blend-in of the stance drop), `0..1`.
    pub gate: &'a [f32],
    /// The most local extra lowering the cap may add before it reduces a track, metres.
    pub extra_max: f32,
}

struct Group {
    name: &'static str,
    /// Per body channel, a value per sample.
    body: [Vec<f32>; 6],
    /// A form used instead when this one has to be reduced (the downward-only bob).
    fallback: Option<[Vec<f32>; 6]>,
}

fn hann(values: &[f32], half_seconds: f32) -> Vec<f32> {
    let n = values.len() as i64;
    let half = (half_seconds / SAMPLE_DT).round().max(1.0) as i64;
    let w: Vec<f32> = (-half..=half).map(|j| 1.0 + (PI * j as f32 / half as f32).cos()).collect();
    let total: f32 = w.iter().sum();
    (0..n)
        .map(|k| {
            let mut acc = 0.0;
            for (wi, j) in (-half..=half).enumerate() {
                acc += w[wi] * values[(k + j).clamp(0, n - 1) as usize];
            }
            acc / total
        })
        .collect()
}

/// One planted support at one sample: what the reach cap checks.
struct ReachSample {
    k: usize,
    attach: Vec3,
    foot: Vec3,
    limit: f32,
}

#[allow(clippy::needless_range_loop)]
/// The body tracks, the issues, and the bounce kept at cruise (peak-to-peak, len).
pub(crate) fn generate(input: &BodyInput) -> (BTreeMap<String, Track>, Vec<PlanIssue>, f32) {
    let art = input.art;
    let spec = input.spec;
    let l = art.reference_length.max(1e-6);
    let n = input.root.len();
    let times: Vec<f32> = input.root.iter().map(|r| r.t).collect();
    let param = |k: &str, d: f32| input.gait.get(k).copied().filter(|v| v.is_finite()).unwrap_or(d);
    let style = |k: &str| input.style.value(k);
    let topo = &spec.topo;
    let ns = topo.supports.len();
    // Gait motion follows the speed and, while a stance drop blends in, the drop: a body not yet
    // lowered has no room to move.
    let activity: Vec<f32> = input
        .root
        .iter()
        .enumerate()
        .map(|(k, r)| {
            let a = if input.cruise > 1e-6 { (r.speed / (0.5 * input.cruise)).clamp(0.0, 1.0) } else { 0.0 };
            a * input.gate.get(k).copied().unwrap_or(1.0)
        })
        .collect();
    let zeros = || vec![0.0f32; n];
    let mut groups: Vec<Group> = Vec::new();

    // Crouch.
    let crouch = param("crouch", 0.0);
    let mut g = Group { name: "crouch", body: Default::default(), fallback: None };
    g.body.iter_mut().for_each(|c| *c = zeros());
    g.body[1] = vec![-0.1 * crouch; n];
    groups.push(g);

    // Terrain pitch and roll from the ground under each support.
    let ground_under = |i: usize, t: f32| -> f32 {
        let own: Vec<&Hold> = input.holds.iter().filter(|h| h.support == i).collect();
        if own.is_empty() {
            return input.root.first().map_or(0.0, |r| r.position[1]);
        }
        if let Some(h) = own.iter().find(|h| t >= h.td && t <= h.lo) {
            return h.position[1];
        }
        let prev = own.iter().rev().find(|h| h.lo < t);
        let next = own.iter().find(|h| h.td > t);
        match (prev, next) {
            (Some(a), Some(b)) => {
                let f = ((t - a.lo) / (b.td - a.lo).max(1e-6)).clamp(0.0, 1.0);
                a.position[1] + (b.position[1] - a.position[1]) * f
            }
            (Some(a), None) => a.position[1],
            (None, Some(b)) => b.position[1],
            (None, None) => 0.0,
        }
    };
    let follow = param("terrain_follow", 1.0);
    let mut g = Group { name: "terrain_follow", body: Default::default(), fallback: None };
    g.body.iter_mut().for_each(|c| *c = zeros());
    let front = topo.supports.iter().map(|s| s.girdle).max().unwrap_or(0);
    let mean = |sel: &dyn Fn(usize) -> bool, f: &dyn Fn(usize) -> f32| -> Option<f32> {
        let v: Vec<f32> = (0..ns).filter(|&i| sel(i)).map(f).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f32>() / v.len() as f32)
    };
    let dz = mean(&|i| topo.supports[i].girdle == front, &|i| topo.supports[i].attach[2]).unwrap_or(0.0)
        - mean(&|i| topo.supports[i].girdle == 0, &|i| topo.supports[i].attach[2]).unwrap_or(0.0);
    let dx = mean(&|i| topo.supports[i].side > 0.0, &|i| topo.supports[i].attach[0]).unwrap_or(0.0)
        - mean(&|i| topo.supports[i].side < 0.0, &|i| topo.supports[i].attach[0]).unwrap_or(0.0);
    let mut pitch = zeros();
    let mut roll = zeros();
    for (k, &t) in times.iter().enumerate() {
        if front > 0 && dz.abs() > 1e-4 {
            let hf = mean(&|i| topo.supports[i].girdle == front, &|i| ground_under(i, t)).unwrap_or(0.0);
            let hr = mean(&|i| topo.supports[i].girdle == 0, &|i| ground_under(i, t)).unwrap_or(0.0);
            pitch[k] = -(hf - hr).atan2(dz).to_degrees();
        }
        if dx.abs() > 1e-4 {
            let hl = mean(&|i| topo.supports[i].side > 0.0, &|i| ground_under(i, t)).unwrap_or(0.0);
            let hr = mean(&|i| topo.supports[i].side < 0.0, &|i| ground_under(i, t)).unwrap_or(0.0);
            roll[k] = (hl - hr).atan2(dx).to_degrees();
        }
    }
    g.body[3] = hann(&pitch, 0.15).into_iter().map(|v| v * follow).collect();
    g.body[5] = hann(&roll, 0.15).into_iter().map(|v| v * follow).collect();
    groups.push(g);

    // Bob: lowest at each girdle's mid-stance, highest toward push-off.
    let bounce = param("bounce", 1.0);
    let heft_gain = (1.0 - 0.18 * spec.heft).max(0.1);
    let style_gain = (1.0 + 0.5 * style("energy")) * (1.0 - 0.3 * style("weight"));
    let mut g = Group { name: "bounce", body: Default::default(), fallback: None };
    g.body.iter_mut().for_each(|c| *c = zeros());
    // The rear girdle's reference support sets the bob, as in the existing controller: averaging
    // girdles would cancel it in a walk, whose girdles are a quarter cycle apart.
    let girdle_leads: Vec<usize> = vec![topo.reference];
    let mut bob = zeros();
    let mut bob_down = zeros();
    for k in 0..n {
        let r = &input.root[k];
        let fr = spec.froude(r.speed);
        let p = spec.pattern(fr);
        let duty = spec.duty(fr);
        let m = if (p.pair - 0.5).abs() < 0.25 { 2.0 } else { 1.0 };
        let amp = 0.03 * p.bounce * heft_gain * style_gain * bounce;
        let mut acc = 0.0;
        for &i in &girdle_leads {
            let th = input.theta.get(k).and_then(|v| v.get(i)).copied().unwrap_or(0.0);
            acc += -(TAU * m * (th - 0.5 * duty)).cos();
        }
        if !girdle_leads.is_empty() {
            acc /= girdle_leads.len() as f32;
        }
        bob[k] = amp * acc * activity[k];
        // The same bob below the dropped height only: `-amp (1 + cos)`, lowest at mid-stance and
        // back at the dropped height at push-off, so it never raises an attachment.
        bob_down[k] = amp * (acc - 1.0) * activity[k];
    }
    g.body[1] = bob.clone();
    let mut down: [Vec<f32>; 6] = Default::default();
    down.iter_mut().for_each(|c| *c = zeros());
    down[1] = bob_down;
    g.fallback = Some(down);
    groups.push(g);
    let cruise_pattern = spec.pattern(spec.froude(input.cruise));
    let bounce_amp = 0.03 * cruise_pattern.bounce * heft_gain * style_gain * bounce;
    let mut bounce_kept = 2.0 * bounce_amp;

    // Sway toward the loaded side.
    let sway = param("sway", 1.0);
    let mut g = Group { name: "sway", body: Default::default(), fallback: None };
    g.body.iter_mut().for_each(|c| *c = zeros());
    let mut load = zeros();
    for (k, &t) in times.iter().enumerate() {
        let side_mean = |sign: f32| -> f32 {
            let idx: Vec<usize> = (0..ns).filter(|&i| topo.supports[i].side * sign > 0.0).collect();
            if idx.is_empty() {
                return 0.0;
            }
            idx.iter().map(|&i| input.holds.iter().filter(|h| h.support == i).map(|h| h.weight(t)).fold(0.0f32, f32::max)).sum::<f32>() / idx.len() as f32
        };
        load[k] = side_mean(1.0) - side_mean(-1.0);
    }
    let load = hann(&load, 0.1);
    g.body[0] = (0..n).map(|k| 0.04 * load[k] * sway * activity[k]).collect();
    g.body[5] = (0..n).map(|k| -2.5 * load[k] * sway * activity[k]).collect();
    groups.push(g);

    // Twist: the pelvis leads the stepping rear support; the chest counter-rotates.
    let twist = param("twist", 1.0);
    let rref = topo.reference;
    let ref_wave: Vec<f32> = (0..n).map(|k| (TAU * input.theta.get(k).and_then(|v| v.get(rref)).copied().unwrap_or(0.0)).sin()).collect();
    let mut g = Group { name: "twist", body: Default::default(), fallback: None };
    g.body.iter_mut().for_each(|c| *c = zeros());
    g.body[4] = (0..n).map(|k| 4.0 * ref_wave[k] * twist * activity[k]).collect();
    groups.push(g);

    // Lean into acceleration; the forward lean of a run; the weight shift of a hesitation.
    let lean = param("lean", 1.0);
    let (h0, hd, hamt) = input.hesitation;
    let mut g = Group { name: "lean", body: Default::default(), fallback: None };
    g.body.iter_mut().for_each(|c| *c = zeros());
    let acc_s = hann(input.accel, 0.15);
    g.body[3] = (0..n)
        .map(|k| {
            let run = spec.pattern(spec.froude(input.root[k].speed)).run;
            (8.0 * (2.0 * acc_s[k] / G).clamp(-1.0, 1.0) + 4.0 * run * activity[k]) * lean
        })
        .collect();
    g.body[2] = times.iter().map(|&t| if hd > 0.0 && t >= h0 && t <= h0 + hd { -0.04 * hamt * (PI * (t - h0) / hd).sin() } else { 0.0 }).collect();
    groups.push(g);

    // The reach cap, group by group.
    let o = body_origin(art, input.rig);
    let mut samples: Vec<ReachSample> = Vec::new();
    for h in input.holds {
        let sup = &topo.supports[h.support];
        let attach = Vec3::from_array(sup.attach);
        let foot = Vec3::from_array(h.position);
        for (k, r) in input.root.iter().enumerate() {
            if r.t < h.td - 1e-6 || r.t > h.lo + 1e-6 {
                continue;
            }
            let base = input.base.get(k).copied().unwrap_or(0.0);
            let d_ref = (reference_attachment(r.position[0], r.position[1] - base, r.position[2], r.heading, sup.attach) - foot).length();
            samples.push(ReachSample { k, attach, foot, limit: (sup.reach_use * sup.reach_max).max(d_ref + 1e-5) });
        }
    }
    let mut accepted: [Vec<f32>; 6] = Default::default();
    accepted.iter_mut().for_each(|c| *c = zeros());
    // The base lowering is part of the body before any capped track.
    for k in 0..n {
        accepted[1][k] = -input.base.get(k).copied().unwrap_or(0.0) / l;
    }
    let mut issues = Vec::new();
    // The order of trade-offs: local lowering first, then the downward-only bob, then the other
    // body motions; terrain following is reduced last.
    if let Some(i) = groups.iter().position(|g| g.name == "terrain_follow") {
        let g = groups.remove(i);
        groups.push(g);
    }
    let mut by_k: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (si, s) in samples.iter().enumerate() {
        by_k[s.k].push(si);
    }
    let mut extra_total = vec![0.0f32; n];
    let fits_at = |acc: &[Vec<f32>; 6], g: &Group, k: usize, extra: f32| -> bool {
        by_k[k].iter().all(|&si| {
            let s = &samples[si];
            let mut body = [0, 1, 2, 3, 4, 5].map(|c| acc[c][k] + g.body[c][k]);
            body[1] -= extra / l;
            (attach_world(o, l, s.attach, &input.root[k], body) - s.foot).length() <= s.limit
        })
    };
    let fits = |acc: &[Vec<f32>; 6], g: &Group, f: f32| -> bool {
        samples.iter().all(|s| {
            let body = [0, 1, 2, 3, 4, 5].map(|c| acc[c][s.k] + f * g.body[c][s.k]);
            (attach_world(o, l, s.attach, &input.root[s.k], body) - s.foot).length() <= s.limit
        })
    };
    for g in groups.iter_mut() {
        // Local lowering first: where the track does not fit, lower the body (smoothly, at most
        // `extra_max` in all) rather than reduce the track.
        if g.name != "crouch" && input.extra_max > 0.0 && !fits(&accepted, g, 1.0) {
            let mut e = vec![0.0f32; n];
            for k in 0..n {
                if fits_at(&accepted, g, k, 0.0) {
                    continue;
                }
                let room = (input.extra_max - extra_total[k]).max(0.0);
                if room <= 0.0 {
                    continue;
                }
                e[k] = if fits_at(&accepted, g, k, room) {
                    let (mut a, mut b) = (0.0f32, room);
                    for _ in 0..12 {
                        let m = 0.5 * (a + b);
                        if fits_at(&accepted, g, k, m) {
                            b = m;
                        } else {
                            a = m;
                        }
                    }
                    b
                } else {
                    room
                };
            }
            if e.iter().any(|v| *v > 0.0) {
                // Widen by the smoothing radius, then smooth: the result is never below the need.
                let r = (H_HALF / SAMPLE_DT).round() as usize;
                let wide: Vec<f32> = (0..n).map(|k| e[k.saturating_sub(r)..(k + r + 1).min(n)].iter().cloned().fold(0.0f32, f32::max)).collect();
                let smooth_e = hann(&wide, H_HALF);
                for k in 0..n {
                    let add = smooth_e[k].min((input.extra_max - extra_total[k]).max(0.0));
                    extra_total[k] += add;
                    accepted[1][k] -= add / l;
                }
            }
        }
        // A bob that would have to be reduced is made downward-only from the dropped height.
        let mut downward = false;
        if let Some(fb) = g.fallback.take() {
            if !fits(&accepted, g, 1.0) {
                g.body = fb;
                downward = true;
            }
        }
        let factor = if fits(&accepted, g, 1.0) {
            if downward {
                issues.push(
                    PlanIssue::new("plan.body_reach", format!("the `{}` track was made downward-only to keep the supports within reach", g.name))
                        .subject(g.name)
                        .value(1.0),
                );
            }
            1.0
        } else {
            let (mut lo, mut hi) = (0.0f32, 1.0f32);
            for _ in 0..BISECTION_STEPS {
                let mid = 0.5 * (lo + hi);
                if fits(&accepted, g, mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            issues.push(
                PlanIssue::new("plan.body_reach", format!("the `{}` track was reduced to {:.3} to keep the supports within reach", g.name, lo))
                    .subject(g.name)
                    .value(lo),
            );
            lo
        };
        if g.name == "bounce" {
            bounce_kept = 2.0 * bounce_amp * factor;
        }
        for c in 0..6 {
            for k in 0..n {
                accepted[c][k] += factor * g.body[c][k];
            }
        }
    }

    let mut tracks = BTreeMap::new();
    for (c, name) in BODY_CHANNELS.iter().enumerate() {
        if accepted[c].iter().any(|v| *v != 0.0) {
            tracks.insert(name.to_string(), linear_track(&times, &accepted[c]));
        }
    }
    let twist_factor = issues.iter().find(|i| i.subjects.first().is_some_and(|s| s == "twist")).and_then(|i| i.value).unwrap_or(1.0);

    // Trunk counter-rotation (and a travelling wave on three or more girdles).
    if let Some(trunk) = art.trunk() {
        let ctl = art.control(trunk);
        if ctl.is_some_and(|c| c.component("sway").is_some()) {
            let vals: Vec<f32> = (0..n).map(|k| -0.15 * ref_wave[k] * twist * twist_factor * activity[k]).collect();
            tracks.insert(format!("{trunk}:sway"), linear_track(&times, &vals));
        }
        if spec.girdles >= 3 {
            let amp: Vec<f32> = (0..n).map(|k| 0.15 * twist * activity[k]).collect();
            let phase: Vec<f32> = (0..n).map(|k| input.theta.get(k).and_then(|v| v.get(rref)).copied().unwrap_or(0.0)).collect();
            tracks.insert(format!("{trunk}:wave.amp"), linear_track(&times, &amp));
            tracks.insert(format!("{trunk}:wave.phase"), linear_track(&times, &phase));
        }
    }

    // Head stabilisation: counter-rotate the body's pitch and bob.
    let hs = param("head_stabilise", 1.0);
    let bob_final: Vec<f32> = (0..n).map(|k| accepted[1][k] + 0.1 * crouch + input.base.get(k).copied().unwrap_or(0.0) / l).collect();
    if let Some(head) = art.head() {
        if head.kind == ControlKind::Orient && head.component("pitch").is_some() {
            let vals: Vec<f32> = (0..n).map(|k| -accepted[3][k] * hs).collect();
            tracks.insert(format!("{}:pitch", head.id), linear_track(&times, &vals));
        }
    }
    let trunk_id = art.trunk().map(str::to_string);
    if let Some(neck) = art.group("spine").iter().find(|id| Some(id.as_str()) != trunk_id.as_deref()) {
        if art.control(neck).is_some_and(|c| c.component("lift").is_some()) {
            let vals: Vec<f32> = (0..n).map(|k| (-3.0 * bob_final[k] * hs).clamp(-1.0, 1.0)).collect();
            tracks.insert(format!("{neck}:lift"), linear_track(&times, &vals));
        }
    }

    // Tail: driven against the pelvis yaw with a lag; carried up while moving.
    let tail_gain = param("tail", 1.0);
    let lag = (0.1 / SAMPLE_DT).round() as usize;
    for tail in art.group("tail") {
        let Some(c) = art.control(tail) else {
            continue;
        };
        if c.component("sway").is_some() {
            let vals: Vec<f32> = (0..n).map(|k| (-accepted[4][k.saturating_sub(lag)] / 20.0 * tail_gain).clamp(-1.0, 1.0)).collect();
            tracks.insert(format!("{tail}:sway"), linear_track(&times, &vals));
        }
        if c.component("lift").is_some() {
            let vals: Vec<f32> = (0..n).map(|k| 0.15 * activity[k] * tail_gain).collect();
            tracks.insert(format!("{tail}:lift"), linear_track(&times, &vals));
        }
    }

    // Manipulators swing opposite to the same-side support.
    let arm_swing = param("arm_swing", 1.0);
    for m in art.group("manipulators") {
        let Some(c) = art.control(m) else {
            continue;
        };
        let partner = topo.supports.iter().filter(|s| (s.side > 0.0) == (c.side == thrum_gen_core::Side::Left) && s.side != 0.0).min_by_key(|s| s.girdle);
        let Some(partner) = partner else {
            continue;
        };
        let Some(src) = input.support_tracks.get(&format!("{}:pos.z", partner.effector)) else {
            continue;
        };
        let vals: Vec<f32> = times.iter().map(|&t| -0.5 * sample_plan_track(src, t) * arm_swing).collect();
        tracks.insert(format!("{m}:pos.z"), linear_track(&times, &vals));
    }
    let _ = l;
    (tracks, issues, bounce_kept)
}
