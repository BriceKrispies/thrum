//! The `legged` mechanism: patterns on girdles, phase clocks, the root trajectory, footfalls on
//! the ground, swing tracks and body tracks, in the strict order of docs/locomotion.md section 5.

use crate::body::{self, BodyInput};
use crate::clock::{self, ClockInput, ClockOutput, PinTiming, StartSup};
use crate::footfall::{check_reach, place, reference_attachment, terrain_height, Hold};
use crate::mechanism::{Mechanism, PlanRequest};
use crate::pattern::{GaitSpec, ASYMMETRY_NEUTRAL, ASYMMETRY_PLACE, LEGGED_MODES, STANCE_WIDTH_LEN};
use crate::root::{self, resolve_path, ResolvedPath, RootSpec, RootTrack};
use crate::swing::{effector_tracks, swing_between, Piece, SwingEnd, ToeShape, SWING_PITCH, TOE_AMP};
use crate::types::{
    heading_of, root_to_world, sample_times, Footfall, GaitState, GaitSummary, ModeInfo, MotionPlan, PlanIssue, RootSample, StartState, SupportStart,
    SupportStartState, MIN_PHASE,
};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::{Ease, EndState, Placement};
use thrum_gen_rig::Articulation;

pub struct Legged;

/// The drop blends in over this much of the plan's start, seconds.
pub const BLEND_IN: f32 = 0.3;
/// A local extra drop ramps in and out over this much around its stance, seconds.
pub const DIP_RAMP: f32 = 0.1;
/// The least swing lift over the ground under the chord, in `L` (unless `gait.lift` is 0).
pub const LIFT_FLOOR: f32 = 0.08;

impl Mechanism for Legged {
    fn name(&self) -> &'static str {
        "legged"
    }

    fn modes(&self, art: &Articulation) -> Vec<ModeInfo> {
        if art.supports.len() < 2 {
            return Vec::new();
        }
        let reason = format!("{} supports on {} girdle(s)", art.supports.len(), art.girdles.len().max(1));
        LEGGED_MODES.iter().map(|m| ModeInfo { mechanism: "legged".into(), mode: m.to_string(), reason: reason.clone() }).collect()
    }

    fn plan(&self, request: &PlanRequest, mode: &str) -> Result<MotionPlan> {
        plan_legged(request, mode)
    }
}

/// How each support starts, with its first point.
struct StartInfo {
    sup: StartSup,
    /// The planted position, or the point in the air a first swing starts from.
    point: [f32; 3],
    /// Share of the default swing height a first swing keeps.
    lift_share: f32,
    /// A planted start that bears weight (false for a resting start).
    bearing: bool,
}

struct Context<'a> {
    req: &'a PlanRequest<'a>,
    spec: GaitSpec,
    l: f32,
    offsets: Vec<[f32; 2]>,
    path: ResolvedPath,
    starts: Vec<StartInfo>,
    pins: Vec<PinTiming>,
    pin_places: Vec<(usize, u32, [f32; 2])>,
    issues: Vec<PlanIssue>,
    hold: f32,
    accel: f32,
    decel: f32,
    drop: crate::drop::Drop,
    stride_fit: f32,
    /// The squaring steps of a stop are dropped (to fit an explicit span).
    no_square: bool,
}

fn root_spec<'a>(c: &'a Context, cruise: f32, accel: f32, decel: f32) -> RootSpec<'a> {
    let r = c.req;
    RootSpec {
        source: r.source,
        scene: r.scene,
        timeline: r.timeline,
        art: r.articulation,
        rig: r.rig,
        start_pos: r.start.root.position,
        start_heading: r.start.root.heading_deg.to_radians(),
        start_velocity: r.start.velocity,
        t0: r.t0,
        t1: r.t1,
        l: c.l,
        hold: c.hold,
        cruise,
        accel,
        decel,
        turn_in_place: true,
    }
}

fn run_clocks(c: &Context, track: &RootTrack) -> ClockOutput {
    let r = c.req;
    let final_pose = track.pose_at(track.end_time());
    let nominal = |i: usize, t: f32| {
        let (x, z, h) = track.pose_at(t);
        root_to_world(x, z, h, c.offsets[i][0], c.offsets[i][1])
    };
    let rest_final = |i: usize| root_to_world(final_pose.0, final_pose.1, final_pose.2, c.offsets[i][0], c.offsets[i][1]);
    let pinned_place = |i: usize, index: u32| c.pin_places.iter().find(|p| p.0 == i && p.1 == index).map(|p| p.2);
    let clocks = r
        .start
        .gait
        .as_ref()
        .filter(|g| g.mode == plan_mode(&c.spec))
        .map(|g| c.spec.topo.supports.iter().map(|s| g.clocks.iter().find(|(id, _)| *id == s.effector).map_or(0.0, |(_, v)| *v)).collect());
    let stop = match r.source.end {
        EndState::Stop { square } => Some(square && !c.no_square),
        EndState::Continue {} => None,
    };
    clock::run(&ClockInput {
        spec: &c.spec,
        root: track,
        t0: r.t0,
        stop,
        start: c.starts.iter().map(|s| s.sup).collect(),
        clocks,
        pins: c.pins.clone(),
        nominal: &nominal,
        rest_final: &rest_final,
        pinned_place: &pinned_place,
        resting: c.starts.iter().map(|s| !s.bearing).collect(),
    })
}

/// The minimum number of planted supports at time `t` (L10), or 0 where none applies.
fn support_minimum(track: &RootTrack, spec: &GaitSpec, t: f32) -> usize {
    let n = spec.topo.supports.len();
    let v = track.speed_at(t);
    let resting = t >= track.end_time();
    let still = v < crate::clock::STILL_SPEED;
    let guarded = still || resting || spec.duty(spec.froude(v)) >= 0.5;
    if guarded {
        crate::clock::min_planted(n, spec.girdles, still || resting)
    } else {
        0
    }
}

/// Events closer than this are simultaneous when counting planted supports, seconds.
const EVENT_TOLERANCE: f32 = 1e-4;
/// A gap shorter than this may be closed with a swing up to this much under the minimum, seconds.
const SHORT_GAP: f32 = 1.0 / 120.0;

/// Enforce L10 on the final stances. For each interval where fewer supports than the minimum
/// are planted (events within 1e-4 s count as simultaneous), in order of preference: lengthen
/// the stance of a support that is in the air during the gap to the touch-down that ends it,
/// keeping its next swing at least 0.08 s; for a gap shorter than 1/120 s, move the touch-downs
/// that end it back to its start if their swings stay at least 0.08 s; otherwise lengthen the
/// stance letting the next swing be as short as `0.08 - 1/120` s. Repeated until it holds.
/// Returns the stances it changed and a `plan.support_gap` issue for every gap it could not
/// close. Depends only on footfall timing and the root's speed.
fn keep_support(holds: &mut [Hold], track: &RootTrack, spec: &GaitSpec, t0: f32, end: f32) -> (Vec<usize>, Vec<PlanIssue>) {
    let n = spec.topo.supports.len();
    let lo_of = |h: &Hold| if h.lo.is_finite() { h.lo } else { end };
    let mut changed: Vec<usize> = Vec::new();
    let timeline = |holds: &[Hold]| -> Vec<f32> {
        let mut events: Vec<f32> = holds.iter().flat_map(|h| [h.td, lo_of(h)]).filter(|t| *t >= t0 && *t <= end).collect();
        events.push(t0);
        events.push(end);
        events.sort_by(f32::total_cmp);
        events.dedup_by(|a, b| (*a - *b).abs() < EVENT_TOLERANCE);
        events
    };
    // Only bearing contacts count (a resting foot is on the ground but carries no weight).
    let planted_at = |holds: &[Hold], i: usize, t: f32| holds.iter().any(|h| h.support == i && h.bearing && h.td <= t && t <= lo_of(h));
    let count = |holds: &[Hold], t: f32| (0..n).filter(|&i| planted_at(holds, i, t)).count();
    let gaps_of = |holds: &[Hold]| -> Vec<(f32, f32)> {
        timeline(holds)
            .windows(2)
            .filter(|w| {
                let tm = 0.5 * (w[0] + w[1]);
                count(holds, tm) < support_minimum(track, spec, tm)
            })
            .map(|w| (w[0], w[1]))
            .collect()
    };
    // Lengthen the last stance before the gap of a support in the air during it.
    let lengthen = |holds: &mut [Hold], ga: f32, gb: f32, min_swing: f32| -> Option<usize> {
        let tm = 0.5 * (ga + gb);
        let mut order: Vec<usize> =
            (0..holds.len()).filter(|&j| holds[j].lo.is_finite() && holds[j].lo <= tm && !planted_at(holds, holds[j].support, tm)).collect();
        order.sort_by(|&a, &b| holds[b].lo.total_cmp(&holds[a].lo).then(a.cmp(&b)));
        for j in order {
            if holds.iter().any(|h| h.support == holds[j].support && h.td > holds[j].td && h.td <= tm) {
                continue;
            }
            let own_next = holds.iter().filter(|h| h.support == holds[j].support && h.td > holds[j].td).map(|h| h.td).fold(f32::INFINITY, f32::min);
            let new_lo = gb.min(own_next - min_swing);
            if new_lo > tm {
                holds[j].lo = if new_lo >= end && !own_next.is_finite() { f32::INFINITY } else { new_lo };
                return Some(j);
            }
        }
        None
    };
    for _ in 0..(8 * holds.len().max(1)) {
        let gaps = gaps_of(holds);
        let mut fixed = false;
        for &(ga, gb) in &gaps {
            if let Some(j) = lengthen(holds, ga, gb, crate::types::MIN_PHASE) {
                if !changed.contains(&j) {
                    changed.push(j);
                }
                fixed = true;
                break;
            }
            if gb - ga < SHORT_GAP {
                // Move the touch-downs that end the gap back to its start.
                let enders: Vec<usize> = (0..holds.len()).filter(|&j| (holds[j].td - gb).abs() < EVENT_TOLERANCE && !holds[j].initial).collect();
                let ok = !enders.is_empty()
                    && enders.iter().all(|&j| {
                        let prev_lo = holds.iter().filter(|h| h.support == holds[j].support && h.td < holds[j].td).map(lo_of).fold(f32::MIN, f32::max);
                        prev_lo <= ga - crate::types::MIN_PHASE && !holds[j].pinned_time
                    });
                if ok {
                    for &j in &enders {
                        holds[j].td = ga;
                        if !changed.contains(&j) {
                            changed.push(j);
                        }
                    }
                    fixed = true;
                    break;
                }
                if let Some(j) = lengthen(holds, ga, gb, crate::types::MIN_PHASE - SHORT_GAP) {
                    if !changed.contains(&j) {
                        changed.push(j);
                    }
                    fixed = true;
                    break;
                }
            }
        }
        if !fixed {
            break;
        }
    }
    // Report what remains, one issue per run of consecutive short intervals.
    let mut issues = Vec::new();
    let mut run: Option<(f32, f32, usize, usize, Vec<usize>)> = None;
    let flush = |run: &mut Option<(f32, f32, usize, usize, Vec<usize>)>, issues: &mut Vec<PlanIssue>| {
        if let Some((a, b, c, m, air)) = run.take() {
            let mut issue = PlanIssue::new("plan.support_gap", format!("{c} supports planted from {a:.4} s to {b:.4} s, fewer than the {m} required"))
                .at(a)
                .value(c as f32);
            for i in air {
                issue = issue.subject(spec.topo.supports[i].effector.clone());
            }
            issues.push(issue);
        }
    };
    for w in timeline(holds).windows(2) {
        let tm = 0.5 * (w[0] + w[1]);
        let (c, m) = (count(holds, tm), support_minimum(track, spec, tm));
        if c < m {
            let air: Vec<usize> = (0..n).filter(|&i| !planted_at(holds, i, tm)).collect();
            run = Some(match run {
                Some((a, _, c0, m0, mut air0)) => {
                    for i in air {
                        if !air0.contains(&i) {
                            air0.push(i);
                        }
                    }
                    (a, w[1], c0.min(c), m0.max(m), air0)
                }
                None => (w[0], w[1], c, m, air),
            });
        } else {
            flush(&mut run, &mut issues);
        }
    }
    flush(&mut run, &mut issues);
    (changed, issues)
}

fn plan_mode(spec: &GaitSpec) -> String {
    if spec.auto {
        "auto".to_string()
    } else {
        spec.mode.clone()
    }
}

pub(crate) fn plan_legged(req: &PlanRequest, mode: &str) -> Result<MotionPlan> {
    let art = req.articulation;
    let src = req.source;
    let mut spec = GaitSpec::new(art, mode, &src.gait, req.style).ok_or_else(|| {
        OntogenError::new("locomotion.no_mode", format!("the legged mechanism has no mode `{mode}`"))
            .subject(src.id.clone())
            .hint("legged modes are auto, walk, trot, run, pace and bound")
    })?;
    let l = art.reference_length.max(1e-3);
    let param = |k: &str, d: f32| src.gait.get(k).copied().filter(|v| v.is_finite()).unwrap_or(d);
    let asym = req.style.value("asymmetry") - ASYMMETRY_NEUTRAL;
    let width = STANCE_WIDTH_LEN * param("stance_width", 0.0) * l;
    let offsets: Vec<[f32; 2]> = spec
        .topo
        .supports
        .iter()
        .map(|s| {
            let mut x = s.rest[0] + s.side * (width + 0.03 * l * spec.heft);
            let mut z = s.rest[2];
            if s.side > 0.0 {
                x += ASYMMETRY_PLACE * asym * l;
                z += ASYMMETRY_PLACE * asym * l;
            }
            if !x.is_finite() {
                x = s.rest[0];
            }
            if !z.is_finite() {
                z = s.rest[2];
            }
            [x, z]
        })
        .collect();

    let tempo = req.style.value("tempo").max(1e-3);
    let fr0 = 0.0;
    let cycle0 = spec.cycle_natural(fr0);
    let natural = spec.natural_speed();
    let commanded = if src.speed.cruise > 0.0 { src.speed.cruise } else { natural } * tempo;
    let mut cruise = commanded;

    // The stance drop and the stride fit (section 5): the reference body is lowered for working
    // room, and the stride shortened in one step when a stance sweep would not fit.
    let drop = crate::drop::stance_drop(&mut spec, param("drop_max", crate::drop::DEFAULT_DROP_MAX));
    let fr_cruise = spec.froude(cruise);
    let stride_fit = crate::drop::fit_stride(&mut spec, drop.drop, fr_cruise);
    let mut fit_issues = Vec::new();
    if stride_fit < 1.0 {
        // The cadence rises to keep the speed; beyond its limit the speed is reduced.
        for _ in 0..3 {
            let max_v = 5.0 * spec.stride(spec.froude(cruise));
            if cruise > max_v {
                cruise = max_v;
            }
        }
        if cruise < commanded - 1e-6 {
            fit_issues.push(
                PlanIssue::new("plan.speed_limited", format!("the fitted stride (x{stride_fit:.3}) limits the speed to {cruise:.3} m/s"))
                    .subject(src.id.clone())
                    .value(cruise),
            );
        }
    }
    let accel_of = |v: f32| if src.speed.accel > 0.0 { src.speed.accel * tempo } else { v / cycle0 };
    let decel_of = |v: f32| if src.speed.decel > 0.0 { src.speed.decel * tempo } else { v / cycle0 };
    let hold = 0.5 * req.style.value("hesitation").clamp(0.0, 1.0) * cycle0;

    // Start states of the supports.
    let start = &req.start;
    let (sx, sz, sh) = (start.root.position[0], start.root.position[2], start.root.heading_deg.to_radians());
    let swing0 = ((1.0 - spec.duty(fr0)) * cycle0).max(MIN_PHASE);
    let starts: Vec<StartInfo> = spec
        .topo
        .supports
        .iter()
        .enumerate()
        .map(|(i, s)| match start.support(&s.effector) {
            Some(SupportStartState::Planted { position }) => StartInfo { sup: StartSup::Planted, point: *position, lift_share: 1.0, bearing: true },
            Some(SupportStartState::Resting { position }) => StartInfo { sup: StartSup::Planted, point: *position, lift_share: 1.0, bearing: false },
            Some(SupportStartState::Swinging { from, to, progress, lift, duration }) => {
                let q = progress.clamp(0.0, 1.0);
                let swing_d = if *duration > 0.0 { *duration } else { swing0 };
                let lift = if *lift > 0.0 { *lift } else { 0.25 * l };
                let arc = swing_between(
                    SwingEnd { position: *from, normal: [0.0, 1.0, 0.0], time: 0.0 },
                    SwingEnd { position: *to, normal: [0.0, 1.0, 0.0], time: 1.0 },
                    lift,
                    &Ease::Smooth {},
                    req.scene,
                    l,
                );
                StartInfo {
                    sup: StartSup::Airborne { remaining: ((1.0 - q) * swing_d).max(MIN_PHASE) },
                    point: arc.position(q),
                    lift_share: 1.0 - q,
                    bearing: true,
                }
            }
            Some(SupportStartState::Free { position }) => {
                StartInfo { sup: StartSup::Airborne { remaining: MIN_PHASE }, point: *position, lift_share: 1.0, bearing: true }
            }
            None => {
                let p = root_to_world(sx, sz, sh, offsets[i][0], offsets[i][1]);
                StartInfo { sup: StartSup::Planted, point: [p[0], req.scene.height(p[0], p[1]), p[1]], lift_share: 1.0, bearing: true }
            }
        })
        .collect();

    // Pins.
    let mut issues = fit_issues;
    let mut pins = Vec::new();
    let mut pin_places = Vec::new();
    for p in &src.pins {
        let Some(i) = spec.topo.index(&p.support) else {
            issues.push(PlanIssue::new("plan.pin_unreachable", format!("pin on `{}`, which is not a support", p.support)).subject(p.support.clone()));
            continue;
        };
        let resolve = |r: &Option<thrum_gen_motion::TimeRef>| -> Option<f32> { r.as_ref().and_then(|r| req.timeline.seconds(r).ok()) };
        pins.push(PinTiming { support: i, index: p.index, time: resolve(&p.time), hold: resolve(&p.hold_until) });
        if let Some(xz) = p.position.filter(|v| v.iter().all(|c| c.is_finite())) {
            pin_places.push((i, p.index, xz));
        }
    }

    let mut ctx = Context {
        req,
        spec,
        l,
        offsets,
        path: resolve_path(&RootSpec {
            source: src,
            scene: req.scene,
            timeline: req.timeline,
            art,
            rig: req.rig,
            start_pos: start.root.position,
            start_heading: sh,
            start_velocity: start.velocity,
            t0: req.t0,
            t1: req.t1,
            l,
            hold,
            cruise,
            accel: accel_of(cruise),
            decel: decel_of(cruise),
            turn_in_place: true,
        })?,
        starts,
        pins,
        pin_places,
        issues: Vec::new(),
        hold,
        accel: 0.0,
        decel: 0.0,
        drop,
        stride_fit,
        no_square: false,
    };
    ctx.issues = issues;

    let simulate = |ctx: &Context, v: f32| -> Result<(RootTrack, ClockOutput)> {
        let track = root::simulate(&root_spec(ctx, v, accel_of(v), decel_of(v)), &ctx.path)?;
        let clocks = run_clocks(ctx, &track);
        Ok((track, clocks))
    };

    // An explicit span with a stop: derive the cruise speed so the plan fits.
    let mut cruise_used = cruise;
    let stop = matches!(src.end, EndState::Stop { .. });
    let (track, clocks) = match req.t1 {
        Some(t1) if stop && !ctx.path.pivot => {
            let span = t1 - req.t0;
            let dur = |ctx: &Context, v: f32| -> Result<f32> { Ok(simulate(ctx, v)?.1.end - req.t0) };
            let (mut lo, mut hi) = (0.02 * natural.max(1e-3), 40.0 * natural.max(1e-3));
            if dur(&ctx, hi)? > span {
                cruise_used = hi;
                let (track, clocks) = simulate(&ctx, hi)?;
                let (k, _) = track.locate(t1);
                ctx.issues.push(
                    PlanIssue::new("plan.span_short", format!("the span ends before the path does; {:.3} m covered", track.arc[k]))
                        .subject(src.id.clone())
                        .at(t1)
                        .value(track.arc[k]),
                );
                (track, clocks)
            } else {
                if dur(&ctx, lo)? > span {
                    for _ in 0..22 {
                        let mid = (lo * hi).sqrt();
                        if dur(&ctx, mid)? > span {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                } else {
                    hi = lo;
                }
                cruise_used = hi;
                simulate(&ctx, hi)?
            }
        }
        _ => simulate(&ctx, cruise)?,
    };
    // An explicit span is never overrun silently: drop the squaring steps first, then report.
    let mut clocks = clocks;
    if let Some(t1) = req.t1 {
        if stop && clocks.end > t1 + 1e-4 {
            if matches!(src.end, EndState::Stop { square: true }) {
                ctx.no_square = true;
                clocks = run_clocks(&ctx, &track);
            }
            if clocks.end > t1 + 1e-4 && !ctx.issues.iter().any(|i| i.code == "plan.span_short") {
                let over = clocks.end - t1;
                ctx.issues
                    .push(PlanIssue::new("plan.span_short", format!("the plan overruns its span by {over:.3} s")).subject(src.id.clone()).at(t1).value(over));
            }
        }
    }
    let fr_c = ctx.spec.froude(cruise_used);
    let cadence = cruise_used / ctx.spec.stride(fr_c).max(1e-6);
    if !(0.25..=5.0).contains(&cadence) && !ctx.path.pivot {
        ctx.issues.push(
            PlanIssue::new("plan.speed_limited", format!("cruise {cruise_used:.3} m/s needs a cadence of {cadence:.3} Hz; the stride was changed"))
                .subject(src.id.clone())
                .value(cruise_used),
        );
    }
    ctx.accel = accel_of(cruise_used);
    ctx.decel = decel_of(cruise_used);
    assemble(ctx, track, clocks, cruise_used, param("lift", 1.0), param("toe", 1.0))
}

fn assemble(mut ctx: Context, track: RootTrack, clocks: ClockOutput, cruise: f32, lift_param: f32, toe_param: f32) -> Result<MotionPlan> {
    let req = ctx.req;
    let art = req.articulation;
    let scene = req.scene;
    let l = ctx.l;
    let t0 = req.t0;
    let end = clocks.end.max(t0);
    let duration = end - t0;
    let spec = &ctx.spec;
    let n = spec.topo.supports.len();
    let mut issues = std::mem::take(&mut ctx.issues);
    for s in spec.topo.supports.iter().filter(|s| s.rest_ratio > crate::footfall::REACH_USE) {
        issues.push(
            PlanIssue::new(
                "plan.rest_extended",
                format!("`{}` is at {:.3} of its reach at rest; its reach bound is {:.3}", s.effector, s.rest_ratio, s.reach_use),
            )
            .subject(s.effector.clone())
            .value(s.rest_ratio),
        );
    }
    issues.extend(track.issues.iter().cloned());
    issues.extend(clocks.issues.iter().cloned());

    // Footholds: nominal place under the reference body, ground, adjustment, pins.
    let mut holds: Vec<Hold> = Vec::new();
    for i in 0..n {
        for s in &clocks.stances[i] {
            let lo_eff = if s.lo.is_finite() { s.lo } else { end };
            let pin_xz = ctx.pin_places.iter().find(|p| p.0 == i && p.1 == s.index).map(|p| p.2);
            let initial = s.index == 0 && s.td <= t0 + 1e-6 && matches!(ctx.starts[i].sup, StartSup::Planted);
            let (position, normal, pinned, adjusted) = if let Some(xz) = pin_xz {
                ([xz[0], scene.height(xz[0], xz[1]), xz[1]], scene.normal(xz[0], xz[1]), true, None)
            } else if initial {
                let p = ctx.starts[i].point;
                (p, scene.normal(p[0], p[2]), false, None)
            } else {
                let at = s.place_at.unwrap_or(0.5 * (s.td + lo_eff));
                let (x, z, h) = track.pose_at(at);
                let xz = root_to_world(x, z, h, ctx.offsets[i][0], ctx.offsets[i][1]);
                let placed = place(scene, xz, l);
                if placed.steep_failed {
                    issues.push(
                        PlanIssue::new("plan.steep", format!("no acceptable foothold near footfall {} of `{}`", s.index, spec.topo.supports[i].effector))
                            .subject(spec.topo.supports[i].effector.clone())
                            .at(s.td),
                    );
                }
                (placed.position, placed.normal, false, placed.adjusted)
            };
            holds.push(Hold {
                support: i,
                index: s.index,
                td: s.td,
                lo: s.lo,
                position,
                normal,
                pinned,
                adjusted,
                initial,
                pinned_time: s.pinned_time,
                held: ctx.pins.iter().any(|p| p.support == i && p.index == s.index && p.hold.is_some()),
                bearing: !initial || ctx.starts[i].bearing,
            });
        }
    }

    // H(t) from the footholds and stance intervals.
    let times = sample_times(t0, duration);
    let h = terrain_height(&times, &holds, req.start.root.position[1]);
    let h_at = |t: f32| -> f32 {
        if times.len() < 2 {
            return h[0];
        }
        let k = (((t - t0) / crate::types::SAMPLE_DT).floor().max(0.0) as usize).min(times.len() - 2);
        let span = (times[k + 1] - times[k]).max(1e-9);
        let f = ((t - times[k]) / span).clamp(0.0, 1.0);
        h[k] + (h[k + 1] - h[k]) * f
    };

    // Reach check against the reference body, lowered by the drop; a stance that still does not
    // fit gets a local extra drop of at most half the cap.
    let drop_m = ctx.drop.drop;
    let mut dips: Vec<(f32, f32, f32)> = Vec::new();
    for hold in holds.iter_mut() {
        let sup = &spec.topo.supports[hold.support];
        let attach = sup.attach;
        let attach_at = |t: f32, extra: f32| {
            let (x, z, hd) = track.pose_at(t);
            reference_attachment(x, h_at(t) - drop_m - extra, z, hd, attach)
        };
        let extra_max = 0.5 * ctx.drop.max;
        if let Some(e) = check_reach(hold, &sup.effector, sup.reach_max, sup.reach_use, end, &attach_at, extra_max, &mut issues) {
            dips.push((hold.td, if hold.lo.is_finite() { hold.lo } else { end }, e));
        }
    }
    // L10 on the final footfalls: the reach check may have shortened stances after the clocks
    // kept support, so verify the timeline and delay any lift-off that leaves too few planted.
    let (lengthened, gap_issues) = keep_support(&mut holds, &track, spec, t0, end);
    issues.extend(gap_issues);
    // A lengthened stance may now end out of reach: lower the body for it (its ends may not be
    // trimmed again, which would reopen the gap) or report it.
    for &j in &lengthened {
        let hold = &mut holds[j];
        let sup = &spec.topo.supports[hold.support];
        let attach = sup.attach;
        let attach_at = |t: f32, extra: f32| {
            let (x, z, hd) = track.pose_at(t);
            reference_attachment(x, h_at(t) - drop_m - extra, z, hd, attach)
        };
        let (held, pinned_time) = (hold.held, hold.pinned_time);
        hold.held = true;
        hold.pinned_time = true;
        let extra_max = 0.5 * ctx.drop.max;
        let dip = check_reach(hold, &sup.effector, sup.reach_max, sup.reach_use, end, &attach_at, extra_max, &mut issues);
        hold.held = held;
        hold.pinned_time = pinned_time;
        if let Some(e) = dip {
            dips.push((hold.td, if hold.lo.is_finite() { hold.lo } else { end }, e));
        }
    }

    // The body base: the drop blended in over the first 0.3 s (unless the start is already in a
    // gait) and out over the settle of a stop, plus the local extra drops.
    let rest_t = track.end_time();
    let stopping = matches!(req.source.end, EndState::Stop { .. });
    let moving_start = req.start.gait.is_some();
    // The residual drop of a stop: enough lowering at the end that every support planted during
    // the settle stays within its reach bound under the final root.
    let mut drop_end = drop_m;
    if stopping && end > rest_t + 1e-6 {
        drop_end = 0.0;
        let (ex, ez, eh) = track.pose_at(end);
        let he = h_at(end);
        for hold in holds.iter().filter(|h| !h.lo.is_finite() || h.lo > rest_t) {
            let sup = &spec.topo.supports[hold.support];
            let a = reference_attachment(ex, he, ez, eh, sup.attach);
            let v = a.y - hold.position[1];
            let horiz = (a.x - hold.position[0]).hypot(a.z - hold.position[2]);
            let lim = sup.reach_use * sup.reach_max;
            let need = if lim > horiz { v - (lim * lim - horiz * horiz).sqrt() } else { v };
            drop_end = drop_end.max(need);
        }
        drop_end = drop_end.clamp(0.0, drop_m + 0.5 * ctx.drop.max);
        if drop_m <= 0.0 && drop_end <= 1e-6 {
            drop_end = 0.0;
        }
    }
    let base_at = |t: f32| -> f32 {
        let bi = if moving_start { 1.0 } else { crate::types::smooth((t - t0) / BLEND_IN) };
        let settle = stopping && end > rest_t + 1e-6 && t > rest_t;
        let bo = if settle { 1.0 - crate::types::smooth((t - rest_t) / (end - rest_t)) } else { 1.0 };
        let dip = dips
            .iter()
            .map(|&(a, b, e)| {
                let w = if t >= a && t <= b {
                    1.0
                } else if t < a {
                    crate::types::smooth(1.0 - (a - t) / DIP_RAMP)
                } else {
                    crate::types::smooth(1.0 - (t - b) / DIP_RAMP)
                };
                e * w
            })
            .fold(0.0f32, f32::max);
        if settle {
            drop_end + (drop_m * bi - drop_end) * bo + dip
        } else if stopping && end > rest_t + 1e-6 && t >= end {
            drop_end + dip
        } else {
            drop_m * bi + dip
        }
    };

    // Root samples.
    let root: Vec<RootSample> = times
        .iter()
        .enumerate()
        .map(|(k, &t)| {
            let (x, z, hd) = track.pose_at(t);
            let (j, f) = track.locate(t);
            let arc = if j + 1 < track.arc.len() { track.arc[j] + (track.arc[j + 1] - track.arc[j]) * f } else { track.arc[j] };
            let prev = if k > 0 { track.pose_at(times[k - 1]).2 } else { hd };
            let dt = if k > 0 { t - times[k - 1] } else { 0.0 };
            let yaw_rate = if dt > 1e-6 { (hd - prev) / dt } else { req.start.yaw_rate };
            RootSample { t, position: [x, h[k], z], heading: hd, speed: track.speed_at(t), yaw_rate, arc }
        })
        .collect();

    // Footfalls, in support order then index.
    let mut footfalls: Vec<Footfall> = Vec::new();
    for hold in &holds {
        footfalls.push(Footfall {
            support: spec.topo.supports[hold.support].effector.clone(),
            index: hold.index,
            touch_down: hold.td,
            lift_off: if hold.lo.is_finite() { hold.lo } else { end },
            position: hold.position,
            normal: hold.normal,
            pinned: hold.pinned,
            adjusted: hold.adjusted.clone(),
            bearing: hold.bearing,
        });
    }

    // Swing and effector tracks.
    let run_mix = spec.pattern(spec.froude(cruise)).run;
    let toe = ToeShape { heel: (TOE_AMP + 0.1 * run_mix) * toe_param, swing: SWING_PITCH * toe_param };
    // The swing lift has a floor of 0.08 L over the ground under the chord unless `gait.lift` is 0.
    let lift = if lift_param == 0.0 { 0.0 } else { (0.25 * l * lift_param * req.style.value("step_lift")).max(LIFT_FLOOR * l) };
    let end_pose = track.pose_at(end);
    let mut tracks: BTreeMap<String, thrum_gen_motion::Track> = BTreeMap::new();
    let mut end_supports = Vec::new();
    for i in 0..n {
        let sup = &spec.topo.supports[i];
        let own: Vec<&Hold> = holds.iter().filter(|h| h.support == i).collect();
        let mut pieces = Vec::new();
        if let StartSup::Airborne { .. } = ctx.starts[i].sup {
            if let Some(first) = own.first() {
                let arc = swing_between(
                    SwingEnd { position: ctx.starts[i].point, normal: [0.0, 1.0, 0.0], time: t0 },
                    SwingEnd { position: first.position, normal: first.normal, time: first.td },
                    lift * ctx.starts[i].lift_share,
                    &Ease::Smooth {},
                    scene,
                    l,
                );
                pieces.push(Piece::Swing { arc, pitch: true });
            }
        }
        for (j, hd) in own.iter().enumerate() {
            pieces.push(Piece::Stance { td: hd.td, lo: hd.lo, position: hd.position, normal: hd.normal, heel: hd.lo.is_finite() });
            if let Some(next) = own.get(j + 1) {
                let arc = swing_between(
                    SwingEnd { position: hd.position, normal: hd.normal, time: hd.lo },
                    SwingEnd { position: next.position, normal: next.normal, time: next.td },
                    lift,
                    &Ease::Smooth {},
                    scene,
                    l,
                );
                if let Some(id) = &arc.blocked {
                    issues.push(
                        PlanIssue::new("plan.path_blocked", format!("a swing of `{}` crosses the non-walkable surface `{id}`", sup.effector))
                            .subject(sup.effector.clone())
                            .subject(id.clone())
                            .at(hd.lo),
                    );
                }
                pieces.push(Piece::Swing { arc, pitch: true });
            }
        }
        // End state of this support; a swing in progress at the end heads for the rest place.
        let last = own.last();
        match (last, clocks.end_swing[i]) {
            (Some(hd), Some((since, swing))) if hd.lo.is_finite() => {
                let p = root_to_world(end_pose.0, end_pose.1, end_pose.2, ctx.offsets[i][0], ctx.offsets[i][1]);
                let to = [p[0], scene.height(p[0], p[1]), p[1]];
                let arc = swing_between(
                    SwingEnd { position: hd.position, normal: hd.normal, time: since },
                    SwingEnd { position: to, normal: scene.normal(p[0], p[1]), time: since + swing },
                    lift,
                    &Ease::Smooth {},
                    scene,
                    l,
                );
                pieces.push(Piece::Swing { arc, pitch: true });
                end_supports.push(SupportStart {
                    support: sup.effector.clone(),
                    state: SupportStartState::Swinging { from: hd.position, to, progress: ((end - since) / swing).clamp(0.0, 1.0), lift, duration: swing },
                });
            }
            (Some(hd), _) => end_supports.push(SupportStart { support: sup.effector.clone(), state: SupportStartState::Planted { position: hd.position } }),
            (None, _) => end_supports.push(SupportStart { support: sup.effector.clone(), state: SupportStartState::Free { position: ctx.starts[i].point } }),
        }
        tracks.extend(effector_tracks(art, &sup.effector, &pieces, &root, toe, None));
    }

    // Body tracks from the frozen footfalls.
    let theta: Vec<Vec<f32>> = times.iter().map(|&t| clocks.theta_at(t)).collect();
    let accel: Vec<f32> = times
        .iter()
        .map(|&t| {
            let (j, f) = track.locate(t);
            if j + 1 < track.accel.len() {
                track.accel[j] + (track.accel[j + 1] - track.accel[j]) * f
            } else {
                track.accel[j]
            }
        })
        .collect();
    let support_tracks = tracks.clone();
    let base: Vec<f32> = times.iter().map(|&t| base_at(t)).collect();
    let gate: Vec<f32> = times.iter().map(|&t| if drop_m > 0.0 && !moving_start { crate::types::smooth((t - t0) / BLEND_IN) } else { 1.0 }).collect();
    let (body_tracks, body_issues, bounce_kept) = body::generate(&BodyInput {
        art,
        rig: req.rig,
        spec,
        root: &root,
        accel: &accel,
        theta: &theta,
        holds: &holds,
        gait: &req.source.gait,
        style: req.style,
        hesitation: (t0, ctx.hold, req.style.value("hesitation").clamp(0.0, 1.0)),
        cruise,
        support_tracks: &support_tracks,
        base: &base,
        gate: &gate,
        extra_max: 0.5 * ctx.drop.max,
    });
    tracks.extend(body_tracks);
    issues.extend(body_issues);

    // Root tracks.
    let ts: Vec<f32> = root.iter().map(|r| r.t).collect();
    let col = |f: &dyn Fn(&RootSample) -> f32| root.iter().map(f).collect::<Vec<f32>>();
    tracks.insert("root:x".into(), crate::types::linear_track(&ts, &col(&|r| r.position[0])));
    tracks.insert("root:y".into(), crate::types::linear_track(&ts, &col(&|r| r.position[1])));
    tracks.insert("root:z".into(), crate::types::linear_track(&ts, &col(&|r| r.position[2])));
    tracks.insert("root:heading".into(), crate::types::linear_track(&ts, &col(&|r| r.heading.to_degrees())));

    let last = root.last().cloned().unwrap_or(RootSample {
        t: t0,
        position: req.start.root.position,
        heading: req.start.root.heading_deg.to_radians(),
        speed: 0.0,
        yaw_rate: 0.0,
        arc: 0.0,
    });
    let continuing = matches!(req.source.end, EndState::Continue {});
    let (ek, _) = track.locate(end);
    let travel = track.travel.get(ek).copied().unwrap_or(last.heading);
    let end_state = StartState {
        root: Placement { position: last.position, heading_deg: last.heading.to_degrees() },
        velocity: [last.speed * travel.sin(), last.speed * travel.cos()],
        yaw_rate: last.yaw_rate,
        supports: end_supports,
        gait: continuing.then(|| GaitState {
            mode: plan_mode(spec),
            clocks: spec.topo.supports.iter().zip(&clocks.end_clocks).map(|(s, v)| (s.effector.clone(), *v)).collect(),
        }),
    };
    let fr_c = spec.froude(cruise);
    let stride = spec.stride(fr_c);
    let gait = GaitSummary {
        pattern: spec.pattern_name(fr_c),
        stride,
        cycle: (stride / cruise.max(1e-6)).clamp(0.2, 4.0),
        duty: spec.duty(fr_c),
        speed: cruise,
        phases: (0..n).map(|i| (spec.topo.supports[i].effector.clone(), spec.phase(i, fr_c))).collect(),
        drop: ctx.drop.drop,
        drop_fraction: if ctx.drop.mean_height > 1e-6 { ctx.drop.drop / ctx.drop.mean_height } else { 0.0 },
        stride_fit: ctx.stride_fit,
        bounce: bounce_kept,
        drop_end,
    };
    let _ = heading_of;
    Ok(MotionPlan {
        source: req.source.id.clone(),
        mechanism: "legged".into(),
        mode: plan_mode(spec),
        gait,
        duration,
        distance: last.arc,
        end: last.clone(),
        root,
        footfalls,
        tracks,
        issues,
        end_state,
        slides: Vec::new(),
    })
}
