//! `thrum-gen-animation`: morphology-aware procedural animation.
//!
//! Callers state an intention (`walk`, `look` at a point, `express` an emotion)
//! and the controller produces a skeletal pose for whatever body the anatomy
//! graph describes. Stride, cadence, body height and foot paths come from the
//! actual leg lengths, and legs are solved with inverse kinematics against
//! planted foot targets. There are no authored clips. See `docs/animation.md`.
//!
//! On top of any animation a request can layer an emotion (face controls plus body
//! language), personality biases every pose and gait, [`react`] turns a stimulus into a
//! response, and [`motion_report`] measures the quality of a motion.

mod channels;
mod emotion;
mod gait;
mod ik;
mod keys;
mod life;
mod liveness;
mod model;
mod params;
mod pose;
mod react;
mod report;
mod spring;

pub use emotion::EMOTIONS;
pub use liveness::{liveness_report, BlinkStats, EyeHeadLead, GazeDrift, LivenessReport, SaccadeStats, Spread, StateRanges};
pub use params::{default_params, AnimParams};
pub use react::{react, Reaction, Stimulus};
pub use report::{emotion_report, motion_report, EmotionReport, FootReport, MotionReport};

use channels::{
    express_channels, gait_channels, glance, idle_channels, rest_static, sit_static, smooth01, stance_channels, Channels, EXPRESS_LOOP, IDLE_LOOP, LOOK_LOOP,
    REST_BLEND, REST_BREATH, SIT_BLEND, SIT_BREATH,
};
use gait::{leg_phase, make_gait, Gait, Kind};
use glam::{Quat, Vec3};
use life::{Clock, Life};
use model::Model;
use params::P;
use serde::Serialize;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, AnimationClip, AnimationRequest, OntogenError, Pose, Result, RigData, Transform};

const QUADRUPED_ANIMATIONS: [&str; 10] = ["idle", "stance", "walk", "trot", "run", "turn", "sit", "rest", "look", "express"];
const BIPED_ANIMATIONS: [&str; 9] = ["idle", "stance", "walk", "run", "turn", "sit", "rest", "look", "express"];
/// A body with no weight-bearing limbs (a gastropod resting on its sole), or with more limb
/// structures than any gait handles, has no gait: it idles, rests, looks and expresses;
/// locomotion is refused rather than faked.
const STILL_ANIMATIONS: [&str; 4] = ["idle", "rest", "look", "express"];
const EXPRESSIONS: [&str; 4] = ["alert", "happy", "shy", "shake"];

/// Animations a gait plan supports: `quadruped` (two weight-bearing limb structures), `biped`
/// (one), `none` (no weight-bearing limbs) and `multiped` (three or more). The last two have no
/// gait: they idle, rest, look and express, and locomotion is refused rather than faked. Anything
/// else has none; `trot` is a quadruped gait.
pub fn supported_animations(locomotion: &str) -> Vec<&'static str> {
    match locomotion {
        "quadruped" => QUADRUPED_ANIMATIONS.to_vec(),
        "biped" => BIPED_ANIMATIONS.to_vec(),
        "none" | "multiped" => STILL_ANIMATIONS.to_vec(),
        _ => Vec::new(),
    }
}

/// The gait plan of a compiled body, from its structures alone: the number of weight-bearing
/// limb structures (kind `limb`, role `locomotion.*`; a pair and a single unpaired limb each
/// count once, so a creature that lost a leg keeps its plan), by the shared rule of
/// `thrum_gen_core::body_plan`. Two is `quadruped`, one `biped`, none `none`, three or more
/// `multiped`.
pub fn locomotion_of(graph: &AnatomyGraph) -> &'static str {
    thrum_gen_core::body_plan::locomotion_plan(thrum_gen_core::body_plan::weight_bearing_structures_of(graph))
}

/// Gait timing and per-foot phases of a locomotion animation.
///
/// A foot is in stance while `frac(t / cycle_seconds - phase) < duty` and swings
/// for the rest of the cycle; `phase` is the cycle fraction at which it touches down.
#[derive(Debug, Clone, Serialize)]
pub struct GaitInfo {
    /// Distance the body travels per gait cycle, in metres.
    pub stride_length: f32,
    pub cycle_seconds: f32,
    /// Natural speed, `stride_length / cycle_seconds`.
    pub speed: f32,
    /// Fraction of the cycle each foot spends on the ground.
    pub duty: f32,
    /// Extra lateral offset of each foot from its bind position, metres (left foot positive).
    pub stance_width: f32,
    /// Gain on the vertical bob that body mass and energy contribute (1 is neutral).
    pub bounce_gain: f32,
    /// Stance fraction of each leg, in `foot_phases` order: the duty, shortened for a leg that
    /// could not reach the full stride at the key heights.
    pub leg_duty: Vec<f32>,
    /// How far the body is lowered below the key heights so the legs reach (m); zero when the
    /// hips keep their bind height.
    pub body_drop: f32,
    /// `(leg node id, touch-down phase)` for every supporting leg.
    pub foot_phases: Vec<(String, f32)>,
}

fn unknown_animation(name: &str, family: &str) -> OntogenError {
    let valid = supported_animations(family);
    let why = match family {
        "multiped" => ": no gait is implemented for three or more weight-bearing limb structures",
        "none" => ": a body without weight-bearing limbs has no gait",
        _ => "",
    };
    OntogenError::new("animation.unknown", format!("animation `{name}` is not available for the `{family}` body plan{why}"))
        .subject(name.to_string())
        .hint(format!("valid animations: bind, {}", valid.join(", ")))
}

fn check_name(graph: &AnatomyGraph, name: &str, allow_bind: bool) -> Result<()> {
    let plan = locomotion_of(graph);
    if (allow_bind && name == "bind") || supported_animations(plan).contains(&name) {
        Ok(())
    } else {
        Err(unknown_animation(name, plan))
    }
}

fn unknown_expression(name: &str) -> OntogenError {
    OntogenError::new("animation.unknown_expression", format!("expression `{name}` is not defined"))
        .subject(name.to_string())
        .hint(format!("valid expressions: {}", EXPRESSIONS.join(", ")))
}

enum Gaze {
    Target(Vec3),
    Scan { yaw: f32, pitch_up: f32 },
}

/// Gait family and turn command of a locomotion animation.
fn gait_of(request: &AnimationRequest) -> Option<(Kind, f32)> {
    match request.animation.as_str() {
        "walk" => Some((Kind::Walk, request.turn)),
        "trot" => Some((Kind::Trot, request.turn)),
        "run" => Some((Kind::Run, request.turn)),
        "turn" => Some((Kind::Walk, if request.turn.is_finite() && request.turn.abs() > 1e-4 { request.turn } else { 1.0 })),
        _ => None,
    }
}

/// `calm_extra` adds to the damping of voluntary idle motion (an emotion's stillness); `gait` is
/// the request's gait for a locomotion animation.
fn channels_for(m: &Model, p: &P, request: &AnimationRequest, t: f32, calm_extra: f32, gait: Option<&Gait>) -> Result<Channels> {
    if let Some(g) = gait {
        return Ok(gait_channels(m, p, t, g));
    }
    let more = |calm: f32| calm + (1.0 - calm) * calm_extra;
    Ok(match request.animation.as_str() {
        "bind" => Channels::new(m, false),
        "idle" | "look" => idle_channels(m, p, t, more(0.0), SIT_BREATH),
        "stance" => stance_channels(m, p),
        "sit" => {
            let w = smooth01(t / SIT_BLEND);
            let mut ch = idle_channels(m, p, t, more(w), SIT_BREATH);
            ch.add_scaled(&sit_static(m), w);
            ch
        }
        "rest" => {
            let w = smooth01(t / REST_BLEND);
            let mut ch = idle_channels(m, p, t, more(w), REST_BREATH);
            ch.add_scaled(&rest_static(m), w);
            ch
        }
        "express" => {
            let expr = request.expression.as_deref().unwrap_or("happy");
            if !EXPRESSIONS.contains(&expr) {
                return Err(unknown_expression(expr));
            }
            express_channels(m, p, t, expr)
        }
        other => return Err(unknown_animation(other, "")),
    })
}

/// Loop the emotion's own cycles repeat in: the gait cycle of a locomotion animation,
/// otherwise the animation's duration.
fn loop_len(m: &Model, p: &P, request: &AnimationRequest, gait: Option<&Gait>) -> f32 {
    match gait {
        Some(g) => g.cycle,
        None => duration_of(m, p, &request.animation),
    }
}

/// How much lower-body language applies: none in the bind pose, fading as the creature sits or lies.
fn ground_weight(animation: &str, t: f32) -> f32 {
    match animation {
        "bind" => 0.0,
        "sit" => 1.0 - smooth01(t / SIT_BLEND),
        "rest" => 1.0 - smooth01(t / REST_BLEND),
        _ => 1.0,
    }
}

fn eval_model(m: &Model, graph: &AnatomyGraph, p: &P, request: &AnimationRequest, clock: Clock) -> Result<Pose> {
    eval_full(m, graph, p, request, clock).map(|(pose, _)| pose)
}

/// Direction of the `look` scan at `t`, as (yaw, pitch up).
fn scan_at(t: f32) -> (f32, f32) {
    let a = std::f32::consts::TAU * t / LOOK_LOOP;
    (40.0 * model::DEG * a.sin(), 15.0 * model::DEG * (2.0 * a + 0.5).sin())
}

/// The pose and the number of bones that had to be pulled back inside their joint limits.
/// `clock` lays out the life layer's events: live, or wrapped on a baked loop.
pub(crate) fn eval_full(m: &Model, graph: &AnatomyGraph, p: &P, request: &AnimationRequest, clock: Clock) -> Result<(Pose, u32)> {
    check_name(graph, &request.animation, true)?;
    for id in request.overrides.keys() {
        if m.rig.bone_index(id).is_none() {
            return Err(OntogenError::new("animation.unknown_bone", format!("override names bone `{id}`, which the rig does not have"))
                .subject(id.clone())
                .hint("use bone ids from the rig, e.g. `tail/0` or `head/skull`"));
        }
    }
    let t = if request.time.is_finite() { request.time } else { 0.0 };
    let emo = match &request.emotion {
        Some(e) => emotion::activate(p, e)?,
        None => None,
    };
    let gait = gait_of(request).map(|(kind, turn)| make_gait(m, p, kind, request.speed, turn));
    let mut ch = channels_for(m, p, request, t, emo.as_ref().map_or(0.0, |e| e.calm()), gait.as_ref())?;
    let life_on = p.life && life::runs_on(&request.animation);
    let mut morphs = BTreeMap::new();
    let mut emo_face = None;
    if let Some(e) = &emo {
        let (mo, face) = emotion::apply(m, &mut ch, e, t, loop_len(m, p, request, gait.as_ref()), ground_weight(&request.animation, t), life_on);
        morphs = mo;
        emo_face = Some(face);
    }

    let gaze = match (&request.look_at, request.animation.as_str()) {
        (Some(pt), _) if pt.iter().all(|v| v.is_finite()) => Some(Gaze::Target(Vec3::from_array(*pt))),
        (None, "look") => {
            let (yaw, pitch_up) = scan_at(t);
            Some(Gaze::Scan { yaw, pitch_up })
        }
        _ => None,
    };

    // The life layer: attention, internal state and the face it produces.
    let life = if life_on {
        let natural = match (&gait, request.speed) {
            (Some(_), Some(_)) => gait_of(request).map_or(0.0, |(kind, turn)| make_gait(m, p, kind, None, turn).speed),
            (Some(g), None) => g.speed,
            _ => 0.0,
        };
        Life::new(m, p, request, gait.as_ref(), natural, emo.as_ref(), clock)
    } else {
        None
    };
    let frame = life.as_ref().map(|l| {
        let forced = match &gaze {
            Some(Gaze::Target(pt)) => Some(*pt),
            Some(Gaze::Scan { .. }) => m.skull.map(|sk| {
                // The eyes lead the scanning head a little.
                let (yaw, pitch_up) = scan_at(t + 0.15);
                let dir = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(-pitch_up) * (m.bind_wq[sk] * Vec3::Y);
                l.eyes.centre + dir * l.reach()
            }),
            None => None,
        };
        (l.frame(t, forced), forced.is_none())
    });
    let emo_w = emo.as_ref().map_or(0.0, |e| e.i.min(1.0));
    if let Some((f, free)) = &frame {
        if *free {
            glance(m, &mut ch, f.head.x, f.head.y);
        }
        life::write_face(m, &mut ch, f, emo_face.as_ref(), emo_w, &mut morphs);
    }

    let mut look = None;
    if let (Some(gaze), Some(skull)) = (&gaze, m.skull) {
        for _ in 0..3 {
            let b = pose::build(m, &ch, look);
            let pos = b.wpos[skull];
            let fwd = (b.wrot[skull] * Vec3::Y).normalize();
            let dir = match gaze {
                Gaze::Target(pt) => *pt - pos,
                Gaze::Scan { yaw, pitch_up } => Quat::from_rotation_y(*yaw) * Quat::from_rotation_x(-*pitch_up) * (m.bind_wq[skull] * Vec3::Y),
            };
            let Some(d) = dir.try_normalize() else {
                break;
            };
            let resid = Quat::from_rotation_arc(fwd, d);
            let cur = match look {
                Some((axis, angle)) => Quat::from_axis_angle(axis, angle),
                None => Quat::IDENTITY,
            };
            let mut total = (resid * cur).normalize();
            if total.w < 0.0 {
                total = -total;
            }
            let (axis, angle) = total.to_axis_angle();
            look = Some((axis, angle.min(2.6)));
        }
    }

    if let Some((f, _)) = &frame {
        life::aim_eyes(m, &mut ch, look, f, emo_face.as_ref(), emo_w);
    } else if let (Some(e), Some(Gaze::Target(target))) = (&emo, &gaze) {
        if !m.controls.eyes.is_empty() {
            let built = pose::build(m, &ch, look);
            emotion::aim_eyes(m, &built, &mut ch, e, *target);
        }
    }
    let built = pose::build(m, &ch, look);
    let clamps = built.clamps;
    let mut locals = built.locals;

    for (id, deg) in &request.overrides {
        if let Some(i) = m.rig.bone_index(id) {
            let r = Quat::from_rotation_x(deg[0].to_radians()) * Quat::from_rotation_y(deg[1].to_radians()) * Quat::from_rotation_z(deg[2].to_radians());
            let mut q = (Quat::from_array(locals[i].rotation) * r).normalize();
            if q.dot(m.bind_q[i]) < 0.0 {
                q = -q;
            }
            locals[i].rotation = q.to_array();
        }
    }

    for (i, tr) in locals.iter_mut().enumerate() {
        let bind = m.rig.bones[i].bind_local;
        let finite = tr.translation.iter().chain(tr.rotation.iter()).all(|v| v.is_finite());
        if !finite {
            *tr = bind;
        }
        let q = Quat::from_array(tr.rotation);
        tr.rotation = if q.length_squared() > 1e-12 { q.normalize().to_array() } else { Quat::IDENTITY.to_array() };
        if !tr.scale.iter().all(|v| v.is_finite()) {
            tr.scale = [1.0; 3];
        }
    }
    if let Some(root) = locals.first_mut() {
        *root = Transform::IDENTITY;
    }
    Ok((Pose { locals, morphs }, clamps))
}

/// The life layer's internal state for `request` at `t`, `None` when the layer is off or the
/// body has neither skull nor eyes.
pub(crate) fn life_state(m: &Model, p: &P, request: &AnimationRequest, t: f32) -> Option<life::State> {
    if !(p.life && life::runs_on(&request.animation)) {
        return None;
    }
    let emo = request.emotion.as_ref().and_then(|e| emotion::activate(p, e).ok().flatten());
    let gait = gait_of(request).map(|(kind, turn)| make_gait(m, p, kind, request.speed, turn));
    let natural = match (&gait, request.speed) {
        (Some(_), Some(_)) => gait_of(request).map_or(0.0, |(kind, turn)| make_gait(m, p, kind, None, turn).speed),
        (Some(g), None) => g.speed,
        _ => 0.0,
    };
    Life::new(m, p, request, gait.as_ref(), natural, emo.as_ref(), Clock::Live).map(|l| l.state_at(t))
}

/// Pose of the creature for a semantic request.
///
/// `bind` returns the bind pose (plus `look_at` and `overrides`); the other
/// names come from [`supported_animations`]. Errors: `animation.unknown`,
/// `animation.unknown_expression`, `animation.unknown_emotion`, `animation.unknown_bone`,
/// `animation.rig_mismatch`.
pub fn evaluate(rig: &RigData, graph: &AnatomyGraph, params: &AnimParams, request: &AnimationRequest) -> Result<Pose> {
    let m = Model::new(rig, graph)?;
    eval_model(&m, graph, &P::parse(params), request, Clock::Live)
}

fn duration_of(m: &Model, p: &P, animation: &str) -> f32 {
    match animation {
        "walk" | "turn" => make_gait(m, p, Kind::Walk, None, 0.0).cycle,
        "trot" => make_gait(m, p, Kind::Trot, None, 0.0).cycle,
        "run" => make_gait(m, p, Kind::Run, None, 0.0).cycle,
        "idle" | "stance" => IDLE_LOOP,
        "look" => LOOK_LOOP,
        "express" => EXPRESS_LOOP,
        "sit" => SIT_BLEND + SIT_BREATH,
        _ => REST_BLEND + REST_BREATH,
    }
}

/// Loop length of a looping animation, or blend-in time plus one breath for `sit` and `rest`.
pub fn clip_duration(rig: &RigData, graph: &AnatomyGraph, params: &AnimParams, animation: &str) -> Result<f32> {
    check_name(graph, animation, false)?;
    let m = Model::new(rig, graph)?;
    Ok(duration_of(&m, &P::parse(params), animation))
}

/// Sample an animation into a clip at `fps` frames per second.
///
/// There are `round(duration * fps) + 1` frames. Looping clips are exactly
/// periodic, so their last frame equals their first.
pub fn bake_clip(rig: &RigData, graph: &AnatomyGraph, params: &AnimParams, animation: &str, fps: f32) -> Result<AnimationClip> {
    if !(fps.is_finite() && (1.0..=240.0).contains(&fps)) {
        return Err(OntogenError::new("animation.invalid_fps", format!("fps {fps} is outside 1..=240")).hint("choose a frame rate between 1 and 240"));
    }
    check_name(graph, animation, false)?;
    let m = Model::new(rig, graph)?;
    let p = P::parse(params);
    let duration = duration_of(&m, &p, animation);
    let steps = (duration * fps).round().max(1.0) as usize;
    let looping = !matches!(animation, "sit" | "rest");
    // A looping clip wraps the life layer's schedule on the loop, so the clip closes exactly.
    let clock = if looping { Clock::Loop(duration) } else { Clock::Live };
    let mut frames = Vec::with_capacity(steps + 1);
    for f in 0..=steps {
        let time = if f == steps { duration } else { (f as f32 / fps).min(duration) };
        let request = AnimationRequest { animation: animation.to_string(), time, ..AnimationRequest::default() };
        frames.push(eval_model(&m, graph, &p, &request, clock)?);
    }
    Ok(AnimationClip { name: animation.to_string(), fps, looping, frames })
}

/// Stride, cadence, speed, duty and per-foot phases of `walk`, `trot`, `run` or `turn`.
pub fn gait_info(rig: &RigData, graph: &AnatomyGraph, params: &AnimParams, animation: &str) -> Result<GaitInfo> {
    check_name(graph, animation, false)?;
    if !matches!(animation, "walk" | "trot" | "run" | "turn") {
        return Err(OntogenError::new("animation.no_gait", format!("animation `{animation}` has no gait"))
            .subject(animation.to_string())
            .hint("ask for `walk`, `trot`, `run` or `turn`"));
    }
    let m = Model::new(rig, graph)?;
    let kind = match animation {
        "trot" => Kind::Trot,
        "run" => Kind::Run,
        _ => Kind::Walk,
    };
    let g = make_gait(&m, &P::parse(params), kind, None, 0.0);
    Ok(GaitInfo {
        stride_length: g.stride,
        cycle_seconds: g.cycle,
        speed: g.speed,
        duty: g.duty,
        stance_width: g.width,
        bounce_gain: g.bounce_f,
        leg_duty: (0..m.legs.len()).map(|li| gait::leg_duty(&g, li, 0.0)).collect(),
        body_drop: g.base_drop,
        foot_phases: m.legs.iter().map(|l| (l.id.clone(), leg_phase(&m, l, kind))).collect(),
    })
}

/// The creature's characteristic standing pose, not the bind pose: an S-shaped line of action
/// through tail, spine, neck and head from personality (and `stance.seed` for its natural
/// asymmetry), with the feet planted by IK. The same pose `evaluate` returns for `stance`.
pub fn stance(rig: &RigData, graph: &AnatomyGraph, params: &AnimParams) -> Result<Pose> {
    let request = AnimationRequest { animation: "stance".to_string(), ..AnimationRequest::default() };
    evaluate(rig, graph, params, &request)
}
