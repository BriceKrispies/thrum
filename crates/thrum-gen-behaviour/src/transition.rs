//! Transitions (docs/performer.md section 7.1): the quintic weight, the duration in ticks, the
//! start state taken from the running instance at the transition start, and its quantisation
//! for planning.

use crate::instance::{yaw_of, Instance, Place, EPS};
use std::collections::BTreeMap;
use thrum_gen_locomotion::{GaitState, StartState, SupportStart, SupportStartState};
use thrum_gen_motion::{Placement, Scene};
use thrum_gen_perform::{start_state_at, CompiledPerformance, ContactPhase, Frame, SIM_DT};
use thrum_gen_rig::Articulation;

/// `w(s) = 6 s^5 - 15 s^4 + 10 s^3`, zero slope and curvature at both ends.
pub fn quintic(s: f32) -> f32 {
    let s = s.clamp(0.0, 1.0);
    s * s * s * (s * (s * 6.0 - 15.0) + 10.0)
}

/// Ticks of a transition: `blend_in / tempo`, halved for a hard pre-emption, rounded up to whole
/// steps, at least one.
pub fn transition_ticks(blend_in: f32, tempo: f32, hard: bool) -> u32 {
    let tempo = if tempo.is_finite() && tempo > 0.0 { tempo } else { 1.0 };
    let mut d = blend_in.max(0.0) / tempo;
    if hard {
        d *= 0.5;
    }
    ((d / SIM_DT - 1e-3).ceil().max(1.0)) as u32
}

/// `h_a + w * wrap(h_b - h_a)` in radians: the shortest arc.
pub fn blend_heading(a: f32, b: f32, w: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let d = (b - a + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
    a + w * d
}

fn grid(v: f32, step: f32) -> f32 {
    if step > 0.0 && v.is_finite() {
        (v / step).round() * step
    } else {
        v
    }
}

/// The gait clocks and the swings of an instance's legged plan at its local time `t`,
/// reconstructed from the plan's footfalls: in a stance the clock runs from the footfall index
/// to `index + duty`, in the swing after it to the next index (the integrator's thresholds).
/// Positions are placed in the world.
pub(crate) fn gait_at(inst: &Instance, t: f32) -> Option<(GaitState, BTreeMap<String, SupportStartState>)> {
    let plan =
        inst.cp.plans().find(|p| p.mechanism == "legged" && p.root.first().is_some_and(|r| r.t <= t + EPS) && p.root.last().is_some_and(|r| t < r.t - EPS))?;
    let duty = plan.gait.duty.clamp(0.05, 0.95);
    let mut supports: Vec<String> = plan.footfalls.iter().map(|f| f.support.clone()).collect();
    supports.sort();
    supports.dedup();
    let mut clocks = Vec::new();
    let mut swings = BTreeMap::new();
    for s in supports {
        let mut ff: Vec<&thrum_gen_locomotion::Footfall> = plan.footfalls_of(&s).collect();
        ff.sort_by_key(|f| f.index);
        let mut theta = None;
        for (k, f) in ff.iter().enumerate() {
            if t >= f.touch_down - EPS && t < f.lift_off {
                let span = (f.lift_off - f.touch_down).max(1e-4);
                theta = Some(f.index as f32 + duty * ((t - f.touch_down) / span).clamp(0.0, 1.0));
                break;
            }
            if let Some(next) = ff.get(k + 1) {
                if t >= f.lift_off && t < next.touch_down {
                    let span = (next.touch_down - f.lift_off).max(1e-4);
                    let progress = ((t - f.lift_off) / span).clamp(0.0, 1.0);
                    theta = Some(f.index as f32 + duty + (1.0 - duty) * progress);
                    swings.insert(
                        s.clone(),
                        SupportStartState::Swinging {
                            from: inst.place.point(f.position),
                            to: inst.place.point(next.position),
                            progress,
                            lift: 0.0,
                            duration: 0.0,
                        },
                    );
                    break;
                }
            }
        }
        if let Some(th) = theta {
            clocks.push((s, th));
        }
    }
    Some((GaitState { mode: plan.mode.clone(), clocks }, swings))
}

/// A start state of an instance's compiled (unplaced) timeline moved into the world by its
/// placement.
fn placed_start(inst: &Instance, s: StartState) -> StartState {
    let pl = inst.place;
    let v = pl.dir([s.velocity[0], 0.0, s.velocity[1]]);
    let support = |st: SupportStartState| match st {
        SupportStartState::Planted { position } => SupportStartState::Planted { position: pl.point(position) },
        SupportStartState::Swinging { from, to, progress, lift, duration } => {
            SupportStartState::Swinging { from: pl.point(from), to: pl.point(to), progress, lift, duration }
        }
        SupportStartState::Free { position } => SupportStartState::Free { position: pl.point(position) },
        SupportStartState::Resting { position } => SupportStartState::Resting { position: pl.point(position) },
    };
    StartState {
        root: Placement { position: pl.point(s.root.position), heading_deg: s.root.heading_deg + pl.yaw.to_degrees() },
        velocity: [v[0], v[2]],
        yaw_rate: s.yaw_rate,
        supports: s.supports.into_iter().map(|x| SupportStart { support: x.support, state: support(x.state) }).collect(),
        gait: s.gait,
    }
}

/// The start state of the body now (docs/performer.md section 7.1).
///
/// From the instance driving the body, `start_state_at` at its local time (placed in the world):
/// velocity, yaw rate, the swings in flight and the gait clocks. `start_state_at` gives clocks
/// only where a plan ends; mid-plan they (and swings it cannot see) are reconstructed from the
/// plan's footfalls by [`gait_at`]. The supports' contact state comes from the latest real frame,
/// so plants held by injection stay where they are: a planted support starts planted at its
/// real target, a swinging one carries its swing (so it completes into the next plan's first
/// plant), and a free support resting on the ground counts as planted. Without an instance the
/// velocity is the difference of the last two frames.
pub(crate) fn capture_start(
    frame: &Frame,
    prev: Option<&Frame>,
    body: Option<&Instance>,
    cp: &CompiledPerformance,
    art: &Articulation,
    scene: &Scene,
) -> StartState {
    let p = frame.root.translation;
    let yaw = yaw_of(frame.root.rotation);
    let compiled = body.map(|b| placed_start(b, start_state_at(&b.cp, b.local.clamp(0.0, b.times.total))));
    let reconstructed = body.and_then(|b| gait_at(b, b.local));
    let (velocity, yaw_rate) = match (&compiled, prev) {
        (Some(c), _) => (c.velocity, c.yaw_rate),
        (None, Some(q)) => {
            let o = q.root.translation;
            let dy = blend_heading(yaw_of(q.root.rotation), yaw, 1.0) - yaw_of(q.root.rotation);
            ([(p[0] - o[0]) / SIM_DT, (p[2] - o[2]) / SIM_DT], dy / SIM_DT)
        }
        (None, None) => ([0.0, 0.0], 0.0),
    };
    let swing_of = |name: &str| -> Option<SupportStartState> {
        let from_compiled = compiled.as_ref().and_then(|c| c.support(name)).filter(|s| matches!(s, SupportStartState::Swinging { .. }));
        from_compiled.cloned().or_else(|| reconstructed.as_ref().and_then(|g| g.1.get(name)).cloned())
    };
    let mut supports = Vec::new();
    for s in &art.supports {
        let Some(id) = cp.effector_id(&s.effector) else { continue };
        let Some(c) = frame.contacts.iter().find(|c| c.effector == id) else { continue };
        let state = match c.state {
            ContactPhase::Planted => SupportStartState::Planted { position: c.target.unwrap_or(c.position) },
            ContactPhase::Swing => swing_of(&s.effector).unwrap_or(SupportStartState::Free { position: c.position }),
            ContactPhase::Free if c.clearance.abs() < 0.02 => {
                let q = c.position;
                SupportStartState::Planted { position: [q[0], scene.height(q[0], q[2]), q[2]] }
            }
            ContactPhase::Free => SupportStartState::Free { position: c.position },
        };
        supports.push(SupportStart { support: s.effector.clone(), state });
    }
    let gait = compiled.and_then(|c| c.gait).or_else(|| reconstructed.map(|g| g.0));
    StartState { root: Placement { position: [p[0], scene.height(p[0], p[2]), p[2]], heading_deg: yaw.to_degrees() }, velocity, yaw_rate, supports, gait }
}

/// The start state a plan is made from (docs/performer.md section 8.3): root position to 0.01
/// reference lengths, heading to 1 degree, velocity to 0.01 lengths per second, yaw rate to 1
/// degree per second, support positions to 0.001 lengths in the root frame, swing progress to
/// 1/16 and gait clocks to 1/64 cycle.
pub(crate) fn quantise_start(s: &StartState, scene: &Scene, reference_length: f32) -> StartState {
    let l = if reference_length.is_finite() && reference_length > 0.0 { reference_length } else { 1.0 };
    let x = grid(s.root.position[0], 0.01 * l);
    let z = grid(s.root.position[2], 0.01 * l);
    let heading = grid(s.root.heading_deg, 1.0);
    let real = Place { yaw: s.root.heading_deg.to_radians(), t: [s.root.position[0], s.root.position[2]] };
    let quant = Place { yaw: heading.to_radians(), t: [x, z] };
    let fine = 0.001 * l;
    let q3 = |p: [f32; 3]| -> [f32; 3] {
        let local = real.inverse().point(p);
        quant.point([grid(local[0], fine), grid(local[1], fine), grid(local[2], fine)])
    };
    let supports = s
        .supports
        .iter()
        .map(|sup| SupportStart {
            support: sup.support.clone(),
            state: match &sup.state {
                SupportStartState::Planted { position } => SupportStartState::Planted { position: q3(*position) },
                SupportStartState::Swinging { from, to, progress, lift, duration } => SupportStartState::Swinging {
                    from: q3(*from),
                    to: q3(*to),
                    progress: grid(*progress, 1.0 / 16.0).clamp(0.0, 1.0),
                    lift: *lift,
                    duration: *duration,
                },
                SupportStartState::Free { position } => SupportStartState::Free { position: q3(*position) },
                SupportStartState::Resting { position } => SupportStartState::Resting { position: q3(*position) },
            },
        })
        .collect();
    StartState {
        root: Placement { position: [x, scene.height(x, z), z], heading_deg: heading },
        velocity: [grid(s.velocity[0], 0.01 * l), grid(s.velocity[1], 0.01 * l)],
        yaw_rate: grid(s.yaw_rate, 1f32.to_radians()),
        supports,
        gait: s.gait.as_ref().map(|g| GaitState { mode: g.mode.clone(), clocks: g.clocks.iter().map(|(k, v)| (k.clone(), grid(*v, 1.0 / 64.0))).collect() }),
    }
}
