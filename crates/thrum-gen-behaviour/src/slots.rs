//! Slot composition before the single solve (docs/performer.md sections 7.1 and 7.3): the body
//! slot's control state (blended with an outgoing instance during a transition), attention
//! overriding its mask, expression and reflex adding their deviation inside their masks, the
//! union of weighted goals, injected world plants and live targets.

use crate::instance::{yaw_of, Instance};
use crate::transition::blend_heading;
use crate::types::Detail;
use glam::Quat;
use std::collections::BTreeMap;
use thrum_gen_core::Transform;
use thrum_gen_motion::Slot;
use thrum_gen_perform::{ActiveGoal, CompiledPerformance, ControlFrame, GoalKind, GoalParams, GoalSubject, SolvePhase};

/// Plant tolerance of an injected plant, metres.
pub const INJECTED_TOLERANCE: f32 = 0.004;

/// A world plant held for a support that was planted when a transition (or a jump of the
/// clock) began, until the instance driving the body first lifts that support.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Injected {
    pub effector: String,
    pub position: [f32; 3],
    /// The driving instance has planted the support itself since the plant was injected.
    pub seen_planted: bool,
    /// Consecutive ticks the driving instance has left the support unplanted (after planting
    /// it) without swinging it.
    pub unplanted: u32,
}

/// Ticks a support must stay unplanted by the driving instance (without a swing) before its
/// injected plant is released: a stance weight that dips for a moment (a drop blending in)
/// is not a lift.
pub(crate) const RELEASE_TICKS: u32 = 6;

/// A non-body slot's contribution.
pub(crate) struct Overlay {
    pub slot: Slot,
    pub cf: ControlFrame,
    pub mask: Vec<bool>,
    pub weight: f32,
}

/// Live target positions written into the goals of an instance's frame: a `look_at` or `reach`
/// goal whose constraint aims at a slot bound to a scene target with a live position takes that
/// position, raised like the bound target (on top of it). A look keeps its parameters (head share, eyes, part weights); its parts aim at the
/// live position, since the performer keeps no history of a live target to delay by the leads.
pub(crate) fn apply_live(inst: &Instance, cf: &mut ControlFrame, live: &BTreeMap<String, [f32; 3]>) {
    if inst.live.is_empty() {
        return;
    }
    for g in cf.goals.iter_mut() {
        if !matches!(g.kind, GoalKind::LookAt | GoalKind::Reach) {
            continue;
        }
        let element = &inst.cp.origin(g.origin).element;
        let Some((name, slot)) = inst.live.get(element) else { continue };
        let Some(p) = live.get(name) else { continue };
        let rise = inst.rise.get(slot).copied().unwrap_or(0.0);
        let p = &[p[0], p[1] + rise, p[2]];
        g.target = *p;
        if let GoalParams::LookAt { neck, head, gaze, .. } = &mut g.params {
            for part in [neck, head, gaze].into_iter().flatten() {
                part.target = *p;
            }
        }
    }
}

/// A goal of another compiled performance of this creature, moved to the body's `cp` with its
/// weight scaled. `None` when it does not bind there.
fn moved(g: &ActiveGoal, cp: &CompiledPerformance, scale: f32) -> Option<ActiveGoal> {
    let mut m = g.rebind(cp)?;
    m.weight *= scale;
    Some(m)
}

/// The goals a non-body slot contributes: looks, aims and bone levels. A body level (world yaw,
/// pitch and roll of the body) stays with the body slot.
fn overlay_goal(g: &ActiveGoal) -> bool {
    match g.kind {
        GoalKind::LookAt | GoalKind::Aim => true,
        GoalKind::Level => matches!(&g.params, GoalParams::Level { rotation: Some(_), .. }),
        _ => false,
    }
}

fn is_plant_on(g: &ActiveGoal, eff: u32) -> bool {
    matches!(g.kind, GoalKind::Plant | GoalKind::Stance) && g.subject == GoalSubject::Effector { id: thrum_gen_perform::EffectorId(eff) }
}

/// The root between two placements: position linearly, heading by the shortest arc.
pub(crate) fn blend_root(a: &Transform, b: &Transform, w: f32) -> Transform {
    let mut t = [0.0; 3];
    for (k, v) in t.iter_mut().enumerate() {
        *v = a.translation[k] + (b.translation[k] - a.translation[k]) * w;
    }
    let h = blend_heading(yaw_of(a.rotation), yaw_of(b.rotation), w);
    Transform { translation: t, rotation: Quat::from_rotation_y(h).to_array(), scale: b.scale }
}

/// The composed control frame the body's compiled performance `cp` solves, and the goals it is
/// solved with (`solve_with` without the frame's compiled goals).
pub(crate) fn compose(
    cp: &CompiledPerformance,
    body: ControlFrame,
    outgoing: Option<(ControlFrame, f32, bool)>,
    overlays: Vec<Overlay>,
    injected: &[Injected],
    detail: Detail,
) -> (ControlFrame, Vec<ActiveGoal>) {
    let mut cf = body;
    if let Some((a, w, true)) = &outgoing {
        // A re-plan of the same walk: the root trajectories blend, nothing else.
        cf.root = blend_root(&a.root, &cf.root, *w);
    } else if let Some((a, w, false)) = outgoing {
        let n = cf.values.len().min(a.values.len());
        for i in 0..n {
            cf.values[i] = a.values[i] + (cf.values[i] - a.values[i]) * w;
        }
        cf.root = blend_root(&a.root, &cf.root, w);
        let mut goals: Vec<ActiveGoal> = a.goals.iter().filter_map(|g| moved(g, cp, 1.0 - w)).collect();
        goals.extend(cf.goals.into_iter().map(|mut g| {
            g.weight *= w;
            g
        }));
        cf.goals = goals;
    }
    if detail == Detail::Full {
        for o in overlays {
            if o.weight <= 0.0 {
                continue;
            }
            let n = cf.values.len().min(o.cf.values.len()).min(o.mask.len());
            for i in 0..n {
                if !o.mask[i] {
                    continue;
                }
                match o.slot {
                    Slot::Attention => cf.values[i] += (o.cf.values[i] - cf.values[i]) * o.weight,
                    _ => {
                        let neutral = cp.channel_neutral(thrum_gen_perform::ChannelId(i as u32));
                        cf.values[i] += (o.cf.values[i] - neutral) * o.weight;
                    }
                }
            }
            cf.goals.extend(o.cf.goals.iter().filter(|g| overlay_goal(g)).filter_map(|g| moved(g, cp, o.weight)));
        }
    }
    if !injected.is_empty() {
        let effs: Vec<(u32, [f32; 3])> = injected.iter().filter_map(|j| cp.effector_id(&j.effector).map(|e| (e.0, j.position))).collect();
        cf.goals.retain(|g| !effs.iter().any(|(e, _)| is_plant_on(g, *e)));
        for (e, p) in effs {
            cf.goals.push(ActiveGoal {
                origin: ActiveGoal::FOREIGN,
                phase: SolvePhase::Limbs,
                kind: GoalKind::Plant,
                subject: GoalSubject::Effector { id: thrum_gen_perform::EffectorId(e) },
                target: p,
                weight: 1.0,
                priority: 0,
                tolerance: INJECTED_TOLERANCE,
                params: GoalParams::None {},
            });
        }
    }
    if detail == Detail::Reduced {
        cf.goals.retain(|g| g.phase != SolvePhase::Aims);
    }
    // The performer's follower bank replaces the compiled table's follower samples.
    cf.followers.clear();
    cf.goals.retain(|g| g.weight > 0.0);
    let goals = std::mem::take(&mut cf.goals);
    (cf, goals)
}

/// The planting state of every effector in an instance's own goals: `(planted, swinging)`.
pub(crate) fn planting(goals: &[ActiveGoal], eff: u32) -> (bool, bool) {
    let w: f32 = goals.iter().filter(|g| is_plant_on(g, eff)).map(|g| g.weight).sum();
    let swing = goals.iter().any(|g| g.kind == GoalKind::Swing && g.subject == GoalSubject::Effector { id: thrum_gen_perform::EffectorId(eff) });
    (w >= thrum_gen_perform::STANCE_WEIGHT_MIN, swing)
}
