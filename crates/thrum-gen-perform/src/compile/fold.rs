//! The world-event walk (docs/motion-evaluation.md section 2.1).
//!
//! World events are the elements that move the creature in the world: travelling sources
//! (`locomotion`, `steps`, `leap`, and the leap of a `hop` gesture) and the starts of
//! authored constraints that capture a state (`plant` at `current`, `keep`, `level`). They are
//! visited once, in the order (start time, layer index, priority, id), and each reads the state
//! the earlier events left: a plan starts from the [`WorldState`] at its start, and its root,
//! footfalls, tracks and end state are applied before the next event is read.

use crate::compile::time::{CInterp, CKey, CTrack};
use crate::compile::travel::{plan_travel, PlanInput, Travel};
use crate::compiled::{Airborne, CKind, CSource, CompiledPerformance, CompiledPlan, HeightSeg, RootWriter, SourceBody, Stance};
use crate::eval::constraints::{keep_space, world_to_space, Kin};
use crate::eval::layers::control_frame;
use crate::eval::solve::{effector_model, solve_ctx};
use crate::eval::EvalCtx;
use crate::types::{ContactPhase, EffectorId, Origin, OriginId};
use crate::util::{fk, Rigid, Window};
use glam::Vec3;
use thrum_gen_core::{Diagnostic, Result};
use thrum_gen_locomotion::{RootSample, StartState, SupportStart, SupportStartState};
use thrum_gen_motion::{Exception, ExceptionKind, Extrapolate, Placement, PlantAt, Source};

pub use thrum_gen_locomotion::GaitState;

/// Contact tolerance of a planned stance, metres.
pub const STANCE_TOLERANCE: f32 = 0.004;

#[derive(Clone, Debug, PartialEq)]
pub enum SupportState {
    Planted { point: [f32; 3] },
    Resting { point: [f32; 3] },
    Swinging { from: [f32; 3], to: [f32; 3], until: f32 },
    Free,
}

/// The state the walk carries from event to event.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldState {
    pub time: f32,
    pub root: Placement,
    pub root_velocity: [f32; 3],
    pub yaw_rate: f32,
    pub supports: Vec<(EffectorId, SupportState)>,
    pub gait: Option<GaitState>,
}

impl WorldState {
    /// The request start state of a plan (docs/locomotion.md section 1); `effectors` names the
    /// effector ids.
    pub fn start_state(&self, effectors: &[String]) -> StartState {
        let supports = self
            .supports
            .iter()
            .filter_map(|(e, s)| {
                let support = effectors.get(e.index())?.clone();
                let state = match s {
                    SupportState::Planted { point } => SupportStartState::Planted { position: *point },
                    SupportState::Resting { point } => SupportStartState::Resting { position: *point },
                    SupportState::Swinging { from, to, .. } => SupportStartState::Swinging { from: *from, to: *to, progress: 0.5, lift: 0.0, duration: 0.0 },
                    SupportState::Free => return None,
                };
                Some(SupportStart { support, state })
            })
            .collect();
        StartState {
            root: self.root.clone(),
            velocity: [self.root_velocity[0], self.root_velocity[2]],
            yaw_rate: self.yaw_rate,
            supports,
            gait: self.gait.clone(),
        }
    }
}

/// The travelling source kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TravelKind {
    Locomotion,
    Steps,
    Leap,
}

/// One world event.
#[derive(Clone, Debug, PartialEq)]
pub enum WorldEvent {
    /// The start of an authored constraint that captures the state (index into the compiled
    /// constraints).
    ConstraintStart { constraint: usize },
    /// A travelling source (index into the walk's travel list), planned from the state at its
    /// start.
    Travel { travel: usize },
}

/// The ordering key of a world event.
#[derive(Clone, Debug, PartialEq)]
pub struct EventKey {
    pub start: f32,
    pub layer: usize,
    pub priority: i32,
    pub id: String,
}

impl EventKey {
    pub fn order(&self, o: &EventKey) -> std::cmp::Ordering {
        self.start.total_cmp(&o.start).then(self.layer.cmp(&o.layer)).then(self.priority.cmp(&o.priority)).then(self.id.cmp(&o.id))
    }
}

/// What the walk needs besides the compiled performance.
pub(crate) struct WalkInput<'a> {
    pub travels: &'a [Travel],
    pub masks: &'a [Option<Vec<bool>>],
    pub style: &'a thrum_gen_motion::Style,
    pub first: StartState,
}

fn intern(cp: &mut CompiledPerformance, element: &str, kind: &str) -> u32 {
    if let Some(i) = cp.origins.iter().position(|o| o.element == element && o.kind == kind && o.phase.is_none()) {
        return i as u32;
    }
    cp.origins.push(Origin { element: element.to_string(), kind: kind.to_string(), phase: None });
    cp.origins.len() as u32 - 1
}

/// The world state at `t` as far as the walk has built the performance.
pub(crate) fn world_state(cp: &CompiledPerformance, t: f32) -> WorldState {
    let root = cp.root_at(t);
    let r = Rigid::of(&root);
    let heading = cp.roots[2].value(t);
    let supports = cp
        .supports
        .iter()
        .map(|&e| {
            let stance = cp.stances.iter().filter(|s| s.eff == e && s.from <= t && t <= s.to).map(|s| (s.point, s.bearing)).next_back();
            let plant = cp.constraints.iter().find_map(|c| match &c.kind {
                CKind::Plant { limb, point: Some(p), .. } if limb.eff == e && c.effective(t) >= 0.5 => Some(*p),
                _ => None,
            });
            let state = match stance.or(plant.map(|p| (p, true))) {
                Some((p, true)) => SupportState::Planted { point: p.to_array() },
                Some((p, false)) => SupportState::Resting { point: p.to_array() },
                None => {
                    let rest = cp.art.support(&cp.effectors[e as usize]).map_or(Vec3::ZERO, |s| Vec3::from_array(s.rest));
                    let w = r.point(rest);
                    SupportState::Planted { point: [w.x, cp.scene.height(w.x, w.z), w.z] }
                }
            };
            (EffectorId(e), state)
        })
        .collect();
    WorldState { time: t, root: Placement { position: root.translation, heading_deg: heading }, root_velocity: [0.0; 3], yaw_rate: 0.0, supports, gait: None }
}

/// Walk the world events in order: plan and apply each travelling source, capture each
/// constraint's state from the evaluation of everything before it; then the release offsets
/// of plants with a blend-out.
pub(crate) fn walk(cp: &mut CompiledPerformance, events: &[(EventKey, WorldEvent)], input: &WalkInput) -> Result<()> {
    for (key, ev) in events {
        match ev {
            WorldEvent::ConstraintStart { constraint } => capture(cp, *constraint, key.start),
            WorldEvent::Travel { travel } => travel_event(cp, &input.travels[*travel], key.start, input)?,
        }
    }
    // Release offsets, in order of release time.
    let mut order: Vec<usize> = cp
        .constraints
        .iter()
        .enumerate()
        .filter(|(_, c)| matches!(c.kind, CKind::Plant { point: Some(_), .. }) && c.window.blend_out > 0.0)
        .map(|(i, _)| i)
        .collect();
    order.sort_by(|&a, &b| cp.constraints[a].window.release().total_cmp(&cp.constraints[b].window.release()).then(a.cmp(&b)));
    for i in order {
        let tr = cp.constraints[i].window.release();
        let ctx = EvalCtx { max_rank: u32::MAX, exclude: Some(i), followers: false, contacts: false, extrapolate: false, collide: false };
        let cf = control_frame(cp, tr, None, &ctx);
        let frame = solve_ctx(cp, &cf, &[], &ctx);
        let eff = match &cp.constraints[i].kind {
            CKind::Plant { limb, .. } => limb.eff,
            _ => continue,
        };
        let u = effector_model(cp, &frame.pose, eff as usize).map(|p| Rigid::of(&frame.root).point(p));
        if let CKind::Plant { release, .. } = &mut cp.constraints[i].kind {
            *release = u;
        }
    }
    Ok(())
}

/// Capture the state a constraint holds from its start.
fn capture(cp: &mut CompiledPerformance, i: usize, t: f32) {
    let rank = cp.constraints[i].rank;
    let ctx = EvalCtx { max_rank: rank.saturating_sub(1), exclude: None, followers: false, contacts: false, extrapolate: false, collide: false };
    let cf = control_frame(cp, t, None, &ctx);
    let frame = solve_ctx(cp, &cf, &[], &ctx);
    let r = Rigid::of(&frame.root);
    let mut value_plant = None;
    let mut value_keep = None;
    let mut value_level = (None, None);
    let mut value_rest = None;
    match &cp.constraints[i].kind {
        CKind::Plant { limb, at: PlantAt::Current {}, point: None, .. } => {
            value_plant = effector_model(cp, &frame.pose, limb.eff as usize).map(|p| r.point(p));
        }
        CKind::Rest { bone, local, point: None, .. } => {
            let mats = thrum_gen_rig::world_matrices(&cp.rig, &frame.pose);
            let m = glam::Mat4::from_cols_array(&mats[*bone]);
            value_rest = Some(r.point(m.transform_point3(*local)));
        }
        CKind::Keep { landmark, space, point: None, .. } => {
            let name = cp.landmarks.get(*landmark as usize).cloned().unwrap_or_default();
            let mut kin = Kin::with_pose(cp, &frame.channels, t, frame.pose.clone());
            if let Some(p) = kin.landmark(&name) {
                let world = r.point(p);
                value_keep = Some(world_to_space(&keep_space(space, cp), world, &r, &mut kin));
            }
        }
        CKind::Level { bones, body, rot0: None, angles0: None, .. } => {
            if *body {
                let get = |n: &str| cp.table.index(n).map_or(0.0, |c| frame.channels[c as usize]);
                let heading = cp.roots[2].value(t);
                value_level.1 = Some([heading + get("body:yaw"), get("body:pitch"), get("body:roll")]);
            } else if let Some(&b) = bones.last() {
                let (_, rots) = fk(&cp.rig, &frame.pose);
                value_level.0 = Some((r.rot * rots[b]).normalize());
            }
        }
        _ => {}
    }
    match &mut cp.constraints[i].kind {
        CKind::Plant { point, .. } if value_plant.is_some() => *point = value_plant,
        CKind::Keep { point, .. } if value_keep.is_some() => *point = value_keep,
        CKind::Rest { point, .. } if value_rest.is_some() => *point = value_rest,
        CKind::Level { rot0, angles0, .. } => {
            if value_level.0.is_some() {
                *rot0 = value_level.0;
            }
            if value_level.1.is_some() {
                *angles0 = value_level.1;
            }
        }
        _ => {}
    }
}

/// Plan a travelling source from the state at its start and apply the plan.
fn travel_event(cp: &mut CompiledPerformance, t: &Travel, t0: f32, input: &WalkInput) -> Result<()> {
    // A plan that ends where this one starts hands over its end state (velocity, clocks).
    let contiguous = cp.plans.iter().rev().find(|p| (p.to - t0).abs() <= 1e-3).map(|p| p.plan.end_state.clone());
    let start = match contiguous {
        Some(s) => s,
        None if cp.plans.is_empty() && t0 <= 1e-6 => input.first.clone(),
        None => world_state(cp, t0).start_state(&cp.effectors),
    };
    let t1 = match &t.source {
        Source::Locomotion(l) => match &l.span {
            Some(s) => Some(cp.timeline.span(s)?.1),
            None => None,
        },
        _ => None,
    };
    let root_samples: Option<Vec<RootSample>> = match &t.source {
        Source::Steps(s) => {
            let mut end = t0;
            for st in &s.steps {
                end = end.max(cp.timeline.seconds_unchecked(&st.at)? + st.duration);
                if let Some(h) = &st.hold_until {
                    end = end.max(cp.timeline.seconds_unchecked(h)?);
                }
            }
            let n = ((end - t0) * 60.0).ceil().max(1.0) as usize;
            Some(
                (0..=n)
                    .map(|k| {
                        let tk = t0 + (end - t0) * k as f32 / n as f32;
                        let r = cp.root_at(tk);
                        let heading = cp.roots[2].value(tk).to_radians();
                        RootSample { t: tk, position: r.translation, heading, speed: 0.0, yaw_rate: 0.0, arc: 0.0 }
                    })
                    .collect(),
            )
        }
        _ => None,
    };
    let planned = {
        let pi = PlanInput { art: &cp.art, rig: &cp.rig, scene: &cp.scene, style: input.style, timeline: &cp.timeline };
        plan_travel(&pi, t, start, t0, t1, root_samples.as_deref())?
    };
    apply(cp, t, planned, input)
}

fn linear(times: &[f32], values: &[f32], origin: u32) -> CTrack {
    CTrack {
        keys: times
            .iter()
            .zip(values)
            .map(|(&t, &v)| CKey { t, v, interp: CInterp::Linear, origin: OriginId(origin), info: crate::compile::time::NO_INFO })
            .collect(),
        extrapolate: Extrapolate::Hold,
    }
}

/// Apply a plan: root writers and the root height, generated tracks, stances with their
/// footfall origins, airborne spans, issues, the `hang_time` exception and the plan itself.
fn apply(cp: &mut CompiledPerformance, t: &Travel, planned: crate::compile::travel::Planned, input: &WalkInput) -> Result<()> {
    let crate::compile::travel::Planned { plan, planned_end, hang, leap } = planned;
    let id = t.id().to_string();
    let kind = t.kind_name();
    let origin = intern(cp, &id, kind);
    let total = cp.duration;
    let from = plan.root.first().map_or(0.0, |r| r.t);
    let to = from + plan.duration;
    // Root: the plan owns the absolute root channels from its start until a later owner starts,
    // and its `H(t)` is the root frame's height while it runs.
    if t.kind != TravelKind::Steps && !plan.root.is_empty() {
        let times: Vec<f32> = plan.root.iter().map(|r| r.t).collect();
        let before = {
            let r = cp.root_at(from);
            r.translation[1] - cp.roots[3].value(from)
        };
        let cols = [
            plan.root.iter().map(|r| r.position[0]).collect::<Vec<f32>>(),
            plan.root.iter().map(|r| r.position[2]).collect(),
            plan.root.iter().map(|r| r.heading.to_degrees()).collect(),
        ];
        let window = Window::new(from, total.max(from), 0.0, 0.0);
        for (k, col) in cols.iter().enumerate() {
            let track = linear(&times, col, origin);
            cp.roots[k].writers.push(RootWriter { layer: t.layer, order: t.order, source: id.clone(), origin, window, track });
            cp.roots[k].build(total);
        }
        let heights: Vec<f32> = plan.root.iter().map(|r| r.position[1]).collect();
        let d0 = before - heights[0];
        cp.heights.push(HeightSeg { from, to, times, heights, d0 });
    }
    // Generated channel tracks, in absolute seconds.
    let mut channels = Vec::new();
    let mut tracks = Vec::new();
    for (name, track) in &plan.tracks {
        if name.starts_with("root:") {
            continue;
        }
        let Some(c) = cp.table.index(name) else { continue };
        if input.masks.get(t.layer).and_then(|m| m.as_ref()).is_some_and(|m| !m[c as usize]) {
            continue;
        }
        let keys = track
            .keys
            .iter()
            .map(|k| CKey { t: k.at.offset_s, v: k.value, interp: CInterp::of(&k.interp, 0.0), origin: OriginId(origin), info: crate::compile::time::NO_INFO })
            .collect();
        channels.push(c);
        tracks.push(CTrack { keys, extrapolate: Extrapolate::Hold });
    }
    let (bi, bo) = match &t.source {
        Source::Locomotion(l) => (l.blend_in, l.blend_out),
        _ => (0.0, 0.0),
    };
    if !channels.is_empty() {
        cp.layers[t.layer].sources.push(CSource {
            id: id.clone(),
            kind,
            origin,
            window: Window::new(from, to, bi, bo),
            channels,
            body: SourceBody::Tracks(tracks),
            generated: true,
        });
    }
    // Stances: every footfall plants its support; a final stance holds until a later event
    // takes the support.
    let mut warnings = Vec::new();
    for f in &plan.footfalls {
        let Some(eff) = cp.effectors.iter().position(|e| *e == f.support).map(|i| i as u32) else { continue };
        for s in cp.stances.iter_mut().filter(|s| s.eff == eff && s.from < f.touch_down && s.to > f.touch_down) {
            if !s.extended {
                warnings.push(
                    Diagnostic::warning("plan.event_conflict", format!("`{id}` takes `{}` while an earlier event plants it", f.support))
                        .subject(id.as_str())
                        .subject(f.support.as_str()),
                );
            }
            s.to = f.touch_down;
        }
        let o = intern(cp, &format!("{id}#{}.{}", f.support, f.index), kind);
        let extended = f.lift_off >= to - 1e-4;
        let end = if extended { total.max(to) } else { f.lift_off };
        cp.stances.push(Stance { eff, from: f.touch_down, to: end, point: Vec3::from_array(f.position), origin: o, extended, bearing: f.bearing });
    }
    let phase = if t.kind == TravelKind::Leap { ContactPhase::Free } else { ContactPhase::Swing };
    let supports: Vec<String> = cp.art.supports.iter().map(|s| s.effector.clone()).collect();
    for sup in &supports {
        let Some(eff) = cp.effectors.iter().position(|e| e == sup).map(|i| i as u32) else { continue };
        let mut own: Vec<&thrum_gen_locomotion::Footfall> = plan.footfalls_of(sup).collect();
        own.sort_by_key(|f| f.index);
        for s in plan.slides.iter().filter(|s| &s.support == sup) {
            cp.slides.push(crate::compiled::SlideSpan { eff, from: s.from, to: s.to });
        }
        for w in own.windows(2) {
            let sliding = plan.slides.iter().any(|s| &s.support == sup && s.from < w[1].touch_down && s.to > w[0].lift_off);
            if w[1].touch_down > w[0].lift_off && !sliding {
                cp.airborne.push(Airborne { eff, from: w[0].lift_off, to: w[1].touch_down, phase });
            }
        }
    }
    for issue in &plan.issues {
        let mut d = Diagnostic::warning(&issue.code, issue.message.clone()).subject(id.as_str());
        for s in &issue.subjects {
            d = d.subject(s.as_str());
        }
        warnings.push(d);
    }
    if let Some((a, b)) = hang {
        let span = thrum_gen_motion::Span { from: cp.timeline.to_time_ref(a.clamp(0.0, total))?, to: cp.timeline.to_time_ref(b.clamp(0.0, total))? };
        let h = match &t.source {
            Source::Leap(l) => l.hang,
            _ => 1.0,
        };
        cp.exceptions.push(Exception {
            id: format!("{id}.hang"),
            span,
            kind: ExceptionKind::HangTime,
            subjects: Vec::new(),
            reason: format!("leap `{id}` floats with hang {h}"),
        });
    }
    cp.warnings.extend(warnings);
    // An authored plant on a support during the plan wins over the plan's stances on it.
    for c in &cp.constraints {
        let CKind::Plant { limb, .. } = &c.kind else { continue };
        let effector = &cp.effectors[limb.eff as usize];
        if c.window.from < to && c.window.to > from && plan.footfalls.iter().any(|f| &f.support == effector) {
            cp.warnings.push(
                Diagnostic::warning(
                    "plan.event_conflict",
                    format!("the authored plant `{}` holds `{effector}` during `{id}`; the plant wins over the plan's footfalls there", c.id),
                )
                .subject(c.id.as_str())
                .subject(id.as_str())
                .subject(effector.as_str()),
            );
        }
    }
    cp.plans.push(CompiledPlan { plan, layer: t.layer, kind: t.kind, from, to, planned_end, leap });
    Ok(())
}
