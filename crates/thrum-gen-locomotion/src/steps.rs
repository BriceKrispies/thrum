//! Authored steps (docs/motion-ir.md section 6.6, docs/motion-evaluation.md section 4.3): each
//! step releases a support, swings it with the shared arc (or drags it along the ground) and
//! sets it down at its target. Supports that do not step stay as the start state has them: a
//! planted or resting foot stays on the ground, a free foot stays in the air, and a foot in the
//! middle of a swing finishes it from where it is. The root does not move.
//!
//! [`plan_steps`] takes the IR's `steps` source; [`plan_foot_steps`] takes [`FootStep`]s, which add
//! per-step start triggers, drag and the contact a step ends in.

use crate::swing::{effector_tracks, swing_between, Piece, ResumedSwing, SwingEnd, ToeShape, SWING_PITCH, TOE_AMP};
use crate::types::{
    root_to_world, sample_times, world_to_root, Footfall, GaitSummary, MotionPlan, PlanIssue, RootSample, Slide, StartState, SupportStart, SupportStartState,
    MIN_PHASE,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result, RigData};
use thrum_gen_motion::{Ease, Placement, Scene, StepTarget, StepTrigger, StepsSource, Style, Timeline};
use thrum_gen_rig::Articulation;

/// The swing duration assumed for a `swinging` start that does not state one, seconds.
pub const DEFAULT_SWING: f32 = 0.3;
/// Ground samples along a dragged step.
const DRAG_SAMPLES: usize = 64;

/// The inputs of [`plan_steps`]: the same start state, articulation, scene and style as a
/// locomotion request.
pub struct StepsRequest<'a> {
    pub articulation: &'a Articulation,
    pub rig: &'a RigData,
    pub scene: &'a Scene,
    pub timeline: &'a Timeline,
    pub source: &'a StepsSource,
    pub style: &'a Style,
    /// The world state at `t0`.
    pub start: StartState,
    /// The time the start state refers to; no step may lift before it.
    pub t0: f32,
    /// The root over time when other layers move it; `None` keeps it at the start placement.
    pub root: Option<&'a [RootSample]>,
}

/// The contact a step ends in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepEnd {
    /// Planted and bearing weight.
    #[default]
    Planted,
    /// On the ground and held without slip, but not bearing weight.
    Resting,
}

/// When a step lifts off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepStart {
    /// At an absolute time, seconds.
    At { seconds: f32 },
    /// `offset` seconds after the plan's start.
    AfterStart { offset: f32 },
    /// `offset` seconds after another step's lift-off.
    AfterLift { step: String, offset: f32 },
    /// `offset` seconds after another step's touch-down.
    AfterTouchDown { step: String, offset: f32 },
}

fn smooth_ease() -> Ease {
    Ease::Smooth {}
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// One authored step with the controls choreography needs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootStep {
    pub id: String,
    /// A support effector id.
    pub support: String,
    /// When it lifts off.
    pub start: StepStart,
    /// Seconds from lift-off to touch-down, > 0.
    pub duration: f32,
    pub to: StepTarget,
    /// Swing height in `L`; 0 = the default swing height. Ignored by a drag.
    #[serde(default)]
    pub lift: f32,
    /// Horizontal progress of the swing (or of the drag).
    #[serde(default = "smooth_ease")]
    pub ease: Ease,
    /// The landing contact is released at this time, seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_until: Option<f32>,
    /// The foot slides along the ground to its target with no lift: a contact that moves.
    #[serde(default, skip_serializing_if = "is_false")]
    pub drag: bool,
    /// The contact it ends in.
    #[serde(default)]
    pub end: StepEnd,
}

/// The inputs of [`plan_foot_steps`].
pub struct FootStepsRequest<'a> {
    pub articulation: &'a Articulation,
    pub rig: &'a RigData,
    pub scene: &'a Scene,
    /// The source id the plan reports.
    pub id: &'a str,
    pub steps: &'a [FootStep],
    pub style: &'a Style,
    /// The world state at `t0`.
    pub start: StartState,
    pub t0: f32,
    /// The root over time when other layers move it; `None` keeps it at the start placement.
    pub root: Option<&'a [RootSample]>,
}

/// The root `(x, y, z, heading)` at `t`.
pub(crate) fn root_at(start: &StartState, samples: Option<&[RootSample]>, t: f32) -> (f32, f32, f32, f32) {
    let fixed = (start.root.position[0], start.root.position[1], start.root.position[2], start.root.heading_deg.to_radians());
    let Some(s) = samples.filter(|s| !s.is_empty()) else {
        return fixed;
    };
    if t <= s[0].t {
        return (s[0].position[0], s[0].position[1], s[0].position[2], s[0].heading);
    }
    let n = s.len();
    if t >= s[n - 1].t {
        return (s[n - 1].position[0], s[n - 1].position[1], s[n - 1].position[2], s[n - 1].heading);
    }
    let k = s.partition_point(|r| r.t <= t).saturating_sub(1).min(n - 2);
    let span = (s[k + 1].t - s[k].t).max(1e-9);
    let f = (t - s[k].t) / span;
    let l = |a: f32, b: f32| a + (b - a) * f;
    (
        l(s[k].position[0], s[k + 1].position[0]),
        l(s[k].position[1], s[k + 1].position[1]),
        l(s[k].position[2], s[k + 1].position[2]),
        l(s[k].heading, s[k + 1].heading),
    )
}

/// The rest place of support `effector` under the start root, on the ground.
fn rest_place(art: &Articulation, scene: &Scene, start: &StartState, effector: &str) -> [f32; 3] {
    let rest = art.support(effector).map_or([0.0; 3], |s| s.rest);
    let p = root_to_world(start.root.position[0], start.root.position[2], start.root.heading_deg.to_radians(), rest[0], rest[2]);
    [p[0], scene.height(p[0], p[1]), p[1]]
}

/// Where support `effector` is on the ground at the start, for planners that start every support
/// planted (a leap's push-off): its planted or resting point, the landing of a swing, the point
/// below a free foot, or its rest place.
pub(crate) fn start_point(art: &Articulation, scene: &Scene, start: &StartState, effector: &str) -> [f32; 3] {
    match start.support(effector) {
        Some(SupportStartState::Planted { position }) | Some(SupportStartState::Resting { position }) => *position,
        Some(SupportStartState::Free { position }) => [position[0], scene.height(position[0], position[2]), position[2]],
        Some(SupportStartState::Swinging { to, .. }) => *to,
        None => rest_place(art, scene, start, effector),
    }
}

/// Root samples every 1/60 s over `[t0, end]` of a root that does not travel by itself.
pub(crate) fn still_root(start: &StartState, samples: Option<&[RootSample]>, t0: f32, end: f32) -> Vec<RootSample> {
    let times = sample_times(t0, (end - t0).max(0.0));
    let mut out: Vec<RootSample> = Vec::with_capacity(times.len());
    for &t in &times {
        let (x, y, z, h) = root_at(start, samples, t);
        let (speed, yaw_rate) = match out.last() {
            Some(p) if t - p.t > 1e-6 => ((x - p.position[0]).hypot(z - p.position[2]) / (t - p.t), (h - p.heading) / (t - p.t)),
            _ => (0.0, 0.0),
        };
        out.push(RootSample { t, position: [x, y, z], heading: h, speed, yaw_rate, arc: 0.0 });
    }
    out
}

fn step_error(id: &str, message: String) -> OntogenError {
    OntogenError::new("motion.step", message)
        .subject(id.to_string())
        .hint("steps need a support effector, a positive duration, resolvable start triggers and no overlap per support")
}

/// The IR's `steps` source as [`FootStep`]s: absolute lift-off times, planted endings, no drag.
pub fn foot_steps(source: &StepsSource, timeline: &Timeline) -> Result<Vec<FootStep>> {
    source
        .steps
        .iter()
        .map(|s| {
            Ok(FootStep {
                id: s.id.clone(),
                support: s.support.clone(),
                start: match &s.start {
                    None => StepStart::At { seconds: timeline.seconds(&s.at)? },
                    Some(StepTrigger::AfterStart { offset }) => StepStart::AfterStart { offset: *offset },
                    Some(StepTrigger::AfterLift { step, offset }) => StepStart::AfterLift { step: step.clone(), offset: *offset },
                    Some(StepTrigger::AfterTouchDown { step, offset }) => StepStart::AfterTouchDown { step: step.clone(), offset: *offset },
                },
                duration: s.duration,
                to: s.to.clone(),
                lift: s.lift,
                ease: s.ease.clone(),
                hold_until: match &s.hold_until {
                    Some(r) => Some(timeline.seconds(r)?),
                    None => None,
                },
                drag: s.drag,
                end: match s.end {
                    thrum_gen_motion::StepEnd::Planted => StepEnd::Planted,
                    thrum_gen_motion::StepEnd::Resting => StepEnd::Resting,
                },
            })
        })
        .collect()
}

/// Plan a `steps` source (see [`plan_foot_steps`]).
pub fn plan_steps(req: &StepsRequest) -> Result<MotionPlan> {
    let steps = foot_steps(req.source, req.timeline)?;
    plan_foot_steps(&FootStepsRequest {
        articulation: req.articulation,
        rig: req.rig,
        scene: req.scene,
        id: &req.source.id,
        steps: &steps,
        style: req.style,
        start: req.start.clone(),
        t0: req.t0,
        root: req.root,
    })
}

/// Lift-off times of every step, resolving the start triggers in dependency order.
fn resolve_lifts(steps: &[FootStep], t0: f32) -> Result<Vec<f32>> {
    let n = steps.len();
    let index = |id: &str| steps.iter().position(|s| s.id == id);
    let mut lift: Vec<Option<f32>> = vec![None; n];
    for _ in 0..=n {
        let mut progress = false;
        for i in 0..n {
            if lift[i].is_some() {
                continue;
            }
            let value = match &steps[i].start {
                StepStart::At { seconds } => Some(*seconds),
                StepStart::AfterStart { offset } => Some(t0 + offset),
                StepStart::AfterLift { step, offset } => {
                    let j = index(step).ok_or_else(|| step_error(&steps[i].id, format!("step `{}` starts after unknown step `{step}`", steps[i].id)))?;
                    lift[j].map(|l| l + offset)
                }
                StepStart::AfterTouchDown { step, offset } => {
                    let j = index(step).ok_or_else(|| step_error(&steps[i].id, format!("step `{}` starts after unknown step `{step}`", steps[i].id)))?;
                    lift[j].map(|l| l + steps[j].duration + offset)
                }
            };
            if let Some(v) = value {
                if !v.is_finite() {
                    return Err(step_error(&steps[i].id, format!("step `{}` starts at a time that is not finite", steps[i].id)));
                }
                lift[i] = Some(v);
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    lift.iter().enumerate().map(|(i, l)| l.ok_or_else(|| step_error(&steps[i].id, format!("the start of step `{}` depends on itself", steps[i].id)))).collect()
}

/// How a support begins.
enum Begin {
    /// On the ground: planted (bearing) or resting.
    Ground {
        point: [f32; 3],
        bearing: bool,
    },
    Free {
        point: [f32; 3],
    },
    /// In a swing: the interrupted arc, the time on it now, and when it lands by default.
    Swinging {
        arc: crate::swing::SwingArc,
        at: f32,
        to: [f32; 3],
        land: f32,
    },
}

/// The contact a support is in between events.
#[derive(Clone, Copy, PartialEq)]
enum Contact {
    Ground { bearing: bool },
    Air,
}

/// Plan authored foot steps. Each step releases its support at its lift-off and sets it down at
/// its target projected onto the ground after `duration`, by the shared swing arc or, for a
/// drag, along the ground. Footfalls are only real contacts: a planted or resting start until its
/// first lift-off, and every landing until the next lift-off, its hold or the end. A support in
/// the middle of a swing at `t0` finishes it from where it is (or is redirected to its first
/// step's target when that step starts before the swing would land); a free support stays in the
/// air until a step places it.
pub fn plan_foot_steps(req: &FootStepsRequest) -> Result<MotionPlan> {
    let art = req.articulation;
    let scene = req.scene;
    let l = art.reference_length.max(1e-3);
    let t0 = req.t0;
    let step_lift = req.style.value("step_lift");
    for s in req.steps {
        if art.support(&s.support).is_none() {
            return Err(step_error(&s.id, format!("step `{}` names `{}`, which is not a support", s.id, s.support)));
        }
        if !(s.duration.is_finite() && s.duration > 0.0) {
            return Err(step_error(&s.id, format!("step `{}` has no positive duration", s.id)));
        }
    }
    let lifts = resolve_lifts(req.steps, t0)?;
    for (s, &lift) in req.steps.iter().zip(&lifts) {
        if lift < t0 - 1e-5 {
            return Err(step_error(&s.id, format!("step `{}` lifts at {lift} s, before the plan starts at {t0} s", s.id)));
        }
    }
    let lift_height = |s: &FootStep| if s.lift > 0.0 { s.lift * l } else { 0.25 * l * step_lift };

    // How each support begins.
    let begin_of = |effector: &str| -> Begin {
        match req.start.support(effector) {
            Some(SupportStartState::Planted { position }) => Begin::Ground { point: *position, bearing: true },
            Some(SupportStartState::Resting { position }) => Begin::Ground { point: *position, bearing: false },
            Some(SupportStartState::Free { position }) => Begin::Free { point: *position },
            Some(SupportStartState::Swinging { from, to, progress, lift, duration }) => {
                let d = if *duration > 0.0 { *duration } else { DEFAULT_SWING };
                let h = if *lift > 0.0 { *lift } else { 0.25 * l * step_lift };
                let arc = swing_between(
                    SwingEnd { position: *from, normal: [0.0, 1.0, 0.0], time: 0.0 },
                    SwingEnd { position: *to, normal: [0.0, 1.0, 0.0], time: d },
                    h,
                    &Ease::Smooth {},
                    scene,
                    l,
                );
                let q = progress.clamp(0.0, 1.0);
                Begin::Swinging { arc, at: q * d, to: *to, land: t0 + ((1.0 - q) * d).max(MIN_PHASE) }
            }
            None => Begin::Ground { point: rest_place(art, scene, &req.start, effector), bearing: true },
        }
    };

    // Steps per support in lift-off order; overlaps are refused.
    let mut order: Vec<usize> = (0..req.steps.len()).collect();
    order.sort_by(|&a, &b| lifts[a].total_cmp(&lifts[b]).then(a.cmp(&b)));
    let target_of = |s: &FootStep, from: [f32; 3], lift_t: f32, land_t: f32, effector: &str| -> [f32; 3] {
        let xz = match &s.to {
            StepTarget::Ground { x, z } => [*x, *z],
            StepTarget::Relative { dx, dz } => {
                let (_, _, _, rh) = root_at(&req.start, req.root, lift_t);
                let (sn, c) = rh.sin_cos();
                [from[0] + (dx * c + dz * sn) * l, from[2] + (-dx * sn + dz * c) * l]
            }
            StepTarget::Rest {} => {
                let rest = art.support(effector).map_or([0.0; 3], |s| s.rest);
                let (lx, _, lz, lh) = root_at(&req.start, req.root, land_t);
                root_to_world(lx, lz, lh, rest[0], rest[2])
            }
        };
        [xz[0], scene.height(xz[0], xz[1]), xz[1]]
    };

    // The plan's end: the last landing or hold.
    let mut end = t0;
    for sup in &art.supports {
        if let Begin::Swinging { land, .. } = begin_of(&sup.effector) {
            end = end.max(land);
        }
    }
    for (i, s) in req.steps.iter().enumerate() {
        let land = lifts[i] + s.duration;
        end = end.max(land).max(s.hold_until.unwrap_or(land));
    }

    let root = still_root(&req.start, req.root, t0, end);
    let toe = ToeShape { heel: TOE_AMP, swing: SWING_PITCH };
    let mut footfalls = Vec::new();
    let mut tracks = BTreeMap::new();
    let mut issues = Vec::new();
    let mut end_supports = Vec::new();
    let mut slides = Vec::new();
    for sup in &art.supports {
        let effector = sup.effector.as_str();
        let mut own: Vec<usize> = order.iter().copied().filter(|&i| req.steps[i].support == effector).collect();
        let mut pieces: Vec<Piece> = Vec::new();
        let mut index = 0u32;
        let (mut point, mut contact, mut since, mut hold): ([f32; 3], Contact, f32, Option<f32>);
        let mut moved = false;
        match begin_of(effector) {
            Begin::Ground { point: p, bearing } => {
                point = p;
                contact = Contact::Ground { bearing };
                since = t0;
                hold = None;
            }
            Begin::Free { point: p } => {
                point = p;
                contact = Contact::Air;
                since = t0;
                hold = None;
                moved = true;
            }
            Begin::Swinging { arc, at, to, land } => {
                // Finish the swing from where the foot is; a first step that starts before it would
                // land redirects it to that step's target.
                let redirect = own.first().copied().filter(|&i| lifts[i] < land - 1e-6);
                let (target, end_kind, hold_next) = match redirect {
                    Some(i) => {
                        own.remove(0);
                        let s = &req.steps[i];
                        (target_of(s, to, t0, land, effector), s.end, s.hold_until)
                    }
                    None => (to, StepEnd::Planted, None),
                };
                let swing = ResumedSwing::new(&arc, at, t0, target, land, scene, l);
                pieces.push(Piece::Resumed { swing, normal: scene.normal(target[0], target[2]) });
                point = target;
                contact = Contact::Ground { bearing: end_kind == StepEnd::Planted };
                since = land;
                hold = hold_next;
                moved = true;
            }
        }
        let mut normal = scene.normal(point[0], point[2]);
        for (k, &i) in own.iter().enumerate() {
            let s = &req.steps[i];
            let lift_t = lifts[i];
            let land_t = lift_t + s.duration;
            if lift_t < since - 1e-6 {
                let prev = if k > 0 { req.steps[own[k - 1]].id.clone() } else { "the swing in progress".to_string() };
                return Err(step_error(&s.id, format!("step `{}` of `{effector}` lifts at {lift_t} s, before {prev} lands at {since} s", s.id)));
            }
            // Close the current state.
            match contact {
                Contact::Ground { bearing } => {
                    footfalls.push(Footfall {
                        support: effector.to_string(),
                        index,
                        touch_down: since,
                        lift_off: hold.map_or(lift_t, |h| h.clamp(since, lift_t)),
                        position: point,
                        normal,
                        pinned: false,
                        adjusted: None,
                        bearing,
                    });
                    index += 1;
                    pieces.push(Piece::Stance { td: since, lo: lift_t, position: point, normal, heel: bearing && !s.drag });
                }
                Contact::Air => pieces.push(Piece::Air { t0: since, t1: lift_t, position: point }),
            }
            let b = target_of(s, point, lift_t, land_t, effector);
            let nb = scene.normal(b[0], b[2]);
            if s.drag {
                let heights = (0..=DRAG_SAMPLES)
                    .map(|j| {
                        let f = j as f32 / DRAG_SAMPLES as f32;
                        scene.height(point[0] + (b[0] - point[0]) * f, point[2] + (b[2] - point[2]) * f)
                    })
                    .collect();
                pieces.push(Piece::Drag { t0: lift_t, t1: land_t, from: point, to: b, ease: s.ease.clone(), heights });
                slides.push(Slide { support: effector.to_string(), from: lift_t, to: land_t, start: point, end: b });
            } else {
                let arc = swing_between(
                    SwingEnd { position: point, normal, time: lift_t },
                    SwingEnd { position: b, normal: nb, time: land_t },
                    lift_height(s),
                    &s.ease,
                    scene,
                    l,
                );
                if let Some(id) = &arc.blocked {
                    issues.push(
                        PlanIssue::new("plan.path_blocked", format!("step `{}` crosses the non-walkable surface `{id}`", s.id))
                            .subject(s.id.clone())
                            .at(lift_t),
                    );
                }
                pieces.push(Piece::Swing { arc, pitch: true });
            }
            point = b;
            normal = nb;
            since = land_t;
            contact = Contact::Ground { bearing: s.end == StepEnd::Planted };
            hold = s.hold_until;
            moved = true;
        }
        // The final state: a contact held until its hold or the end, or a foot still in the air.
        let state = match contact {
            Contact::Ground { bearing } => {
                let lo = hold.unwrap_or(end).min(end).max(since);
                if hold.is_some() || lo < end - 1e-6 {
                    // The contact is released (at its hold time, or before the end) and nothing places the foot again: it
                    // stays free, carried with the root at the offset it had when it let go.
                    if lo > since + 1e-6 {
                        footfalls.push(Footfall {
                            support: effector.to_string(),
                            index,
                            touch_down: since,
                            lift_off: lo,
                            position: point,
                            normal,
                            pinned: false,
                            adjusted: None,
                            bearing,
                        });
                        pieces.push(Piece::Stance { td: since, lo, position: point, normal, heel: false });
                    }
                    let (rx, ry, rz, rh) = root_at(&req.start, req.root, lo);
                    let xz = world_to_root(rx, rz, rh, point[0], point[2]);
                    let rest = art.support(effector).map_or([0.0; 3], |s| s.rest);
                    let offset = [xz[0] - rest[0], point[1] - ry - rest[1], xz[1] - rest[2]];
                    pieces.push(Piece::Carried { t0: lo, t1: end.max(lo), offset, fold: None });
                    SupportStartState::Free { position: point }
                } else {
                    footfalls.push(Footfall {
                        support: effector.to_string(),
                        index,
                        touch_down: since,
                        lift_off: lo,
                        position: point,
                        normal,
                        pinned: false,
                        adjusted: None,
                        bearing,
                    });
                    pieces.push(Piece::Stance { td: since, lo: f32::INFINITY, position: point, normal, heel: false });
                    if bearing && lo >= end - 1e-6 {
                        SupportStartState::Planted { position: point }
                    } else {
                        SupportStartState::Resting { position: point }
                    }
                }
            }
            Contact::Air => {
                pieces.push(Piece::Air { t0: since, t1: end.max(since), position: point });
                SupportStartState::Free { position: point }
            }
        };
        if moved {
            tracks.extend(effector_tracks(art, effector, &pieces, &root, toe, None));
        }
        end_supports.push(SupportStart { support: effector.to_string(), state });
    }
    let last = root.last().cloned().unwrap_or(RootSample {
        t: t0,
        position: req.start.root.position,
        heading: req.start.root.heading_deg.to_radians(),
        speed: 0.0,
        yaw_rate: 0.0,
        arc: 0.0,
    });
    Ok(MotionPlan {
        source: req.id.to_string(),
        mechanism: "steps".into(),
        mode: "steps".into(),
        gait: GaitSummary::default(),
        duration: end - t0,
        root,
        footfalls,
        tracks,
        issues,
        distance: 0.0,
        end: last.clone(),
        end_state: StartState {
            root: Placement { position: last.position, heading_deg: last.heading.to_degrees() },
            velocity: [0.0; 2],
            yaw_rate: 0.0,
            supports: end_supports,
            gait: None,
        },
        slides,
    })
}
