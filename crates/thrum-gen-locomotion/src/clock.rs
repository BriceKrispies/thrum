//! Phase clocks (docs/locomotion.md sections 3.4 and 3.5): one integrator per support driven by
//! the step frequency, the bounded slew of swing offsets toward the pattern, minimum stance and
//! swing durations, holds and timed pins, the start configuration and the settle of a stop.

use crate::pattern::{direction_factor, GaitSpec};
use crate::root::{Phase, RootTrack, FINE_DT, MAX_PLAN_SECONDS};
use crate::types::{wrap_half, wrap_pi, PlanIssue, MIN_PHASE};

/// How a support starts.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StartSup {
    Planted,
    /// In the air; it touches down no sooner than `remaining` seconds after `t0`.
    Airborne {
        remaining: f32,
    },
}

/// A pin's timing on footfall `index` of support `support`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PinTiming {
    pub support: usize,
    pub index: u32,
    pub time: Option<f32>,
    pub hold: Option<f32>,
}

/// One stance interval. `lo` is infinite for a final stance (it lasts to the plan's end).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stance {
    pub index: u32,
    pub td: f32,
    pub lo: f32,
    /// The time whose root frame places the foothold, when it is not the stance mid time (a final
    /// stance decided at the start of the settle).
    pub place_at: Option<f32>,
    /// The touch-down was set by a pin.
    pub pinned_time: bool,
}

pub(crate) struct ClockInput<'a> {
    pub spec: &'a GaitSpec,
    pub root: &'a RootTrack,
    pub t0: f32,
    /// `Some(square)` for a stop, `None` to continue.
    pub stop: Option<bool>,
    pub start: Vec<StartSup>,
    /// Continuing clocks (same mode), one per support.
    pub clocks: Option<Vec<f32>>,
    pub pins: Vec<PinTiming>,
    /// Nominal `(x, z)` of support `i` placed by the root frame at time `t`.
    pub nominal: &'a dyn Fn(usize, f32) -> [f32; 2],
    /// Rest place `(x, z)` of support `i` under the final root.
    pub rest_final: &'a dyn Fn(usize) -> [f32; 2],
    /// Supports that start resting: on the ground but not bearing, so they do not count as
    /// support until they have stepped.
    pub resting: Vec<bool>,
    /// Pinned `(x, z)` of footfall `index` of support `i`, when pinned.
    pub pinned_place: &'a dyn Fn(usize, u32) -> Option<[f32; 2]>,
}

pub(crate) struct ClockOutput {
    pub stances: Vec<Vec<Stance>>,
    /// The end of the plan.
    pub end: f32,
    /// Times of the clock steps and the clocks at each.
    pub times: Vec<f32>,
    pub theta: Vec<Vec<f32>>,
    pub end_clocks: Vec<f32>,
    /// For supports in a swing at the end: the lift-off time and the expected swing duration.
    pub end_swing: Vec<Option<(f32, f32)>>,
    pub issues: Vec<PlanIssue>,
}

#[derive(Clone, Copy, Debug)]
enum State {
    Stance { since: f32, lift_thr: f32, hold: Option<f32>, index: u32 },
    Swing { since: f32, td_thr: f32, min_until: f32, next: u32 },
}

/// The step input at clock step `k`: time, phase, speed and the angle of travel to heading.
struct StepIn {
    t: f32,
    phase: Phase,
    v: f32,
    rel: f32,
    /// Heading rate, rad/s (absolute).
    yaw: f32,
}

fn step_in(root: &RootTrack, k: usize, rest_t: f32) -> StepIn {
    if k < root.t.len() {
        let rel = wrap_pi(root.travel[k] - root.heading[k]).abs();
        let yaw = match (root.t.get(k + 1), root.heading.get(k + 1)) {
            (Some(&t1), Some(&h1)) if t1 > root.t[k] => ((h1 - root.heading[k]) / (t1 - root.t[k])).abs(),
            _ => 0.0,
        };
        StepIn { t: root.t[k], phase: root.phase[k], v: root.speed[k], rel, yaw }
    } else {
        let extra = (k + 1 - root.t.len()) as f32;
        StepIn { t: rest_t + extra * FINE_DT, phase: Phase::Rest, v: 0.0, rel: 0.0, yaw: 0.0 }
    }
}

/// Speed below which the root counts as not translating (turning in place, pivoting, settling).
pub(crate) const STILL_SPEED: f32 = 1e-3;

/// The fewest supports that must stay planted (L10). Turning in place or settling: all but one
/// for up to four supports, half (a tripod) for more. Otherwise half, at least two, and one for
/// a single girdle.
pub(crate) fn min_planted(n: usize, girdles: usize, still: bool) -> usize {
    if n == 0 {
        return 0;
    }
    if still {
        if n <= 4 {
            n - 1
        } else {
            n.div_ceil(2)
        }
    } else if girdles <= 1 {
        1
    } else {
        n.div_ceil(2).max(2).min(n)
    }
}

/// The step frequency at a step: from the speed, from the heading rate times the supports'
/// radius about the root (so faster turns take more steps), and the floor `f_min`.
fn frequency(spec: &GaitSpec, phase: Phase, v: f32, rel: f32, yaw: f32, settling: bool) -> f32 {
    match phase {
        Phase::Hold => 0.0,
        Phase::Motion => {
            let fr = spec.froude(v);
            let stride = spec.stride(fr) * direction_factor(rel);
            let fv = if v > 1e-6 && stride > 1e-6 { (v / stride).clamp(0.25, 5.0) } else { 0.0 };
            let ft = if yaw > 1e-6 && stride > 1e-6 { (yaw * spec.turn_radius / stride).min(5.0) } else { 0.0 };
            fv.max(ft).max(spec.f_min(fr))
        }
        Phase::Rest => {
            if settling {
                spec.f_min(0.0)
            } else {
                0.0
            }
        }
    }
}

/// The time within `[ta, tb]` at which a value moving linearly from `xa` to `xb` reaches `thr`.
fn crossing(ta: f32, tb: f32, xa: f32, xb: f32, thr: f32) -> f32 {
    if xa >= thr || xb <= xa {
        return ta;
    }
    (ta + (tb - ta) * (thr - xa) / (xb - xa)).clamp(ta, tb)
}

#[allow(clippy::needless_range_loop)]
pub(crate) fn run(input: &ClockInput) -> ClockOutput {
    let spec = input.spec;
    let n = spec.topo.supports.len();
    let r = spec.topo.reference;
    let root = input.root;
    let t0 = input.t0;
    let mut issues = Vec::new();
    let fr0 = spec.froude(root.speed.first().copied().unwrap_or(0.0));
    let pin = |i: usize, index: u32| input.pins.iter().find(|p| p.support == i && p.index == index);

    // Initial clocks and states (section 3.5).
    let mut theta = vec![0.0f32; n];
    let mut state: Vec<State> = Vec::with_capacity(n);
    let old = t0 - 1.0;
    let f_start = frequency(spec, Phase::Motion, root.speed.first().copied().unwrap_or(0.0), 0.0, 0.0, true);
    match &input.clocks {
        Some(clocks) => {
            for i in 0..n {
                theta[i] = clocks.get(i).copied().unwrap_or(0.0);
                let duty = spec.duty(fr0);
                state.push(match input.start[i] {
                    StartSup::Planted => {
                        let base = theta[i].floor();
                        let lift_thr = if theta[i] - base < duty { base + duty } else { theta[i] };
                        State::Stance { since: old, lift_thr, hold: pin(i, 0).and_then(|p| p.hold), index: 0 }
                    }
                    StartSup::Airborne { remaining } => State::Swing { since: old, td_thr: theta[i].floor() + 1.0, min_until: t0 + remaining, next: 0 },
                });
            }
        }
        None => {
            let order = spec.order(fr0);
            let duty_ref = spec.duty(fr0);
            let theta_ref = duty_ref - 0.1;
            // Supports with equal pattern phases form one group and get bit-equal clocks, so
            // simultaneous supports (a diagonal pair, a tripod) have identical event times.
            let phase_of = |i: usize| if i == r { 0.0 } else { spec.phase(i, fr0) };
            let mut groups: Vec<f32> = Vec::new();
            for &j in &order {
                let ph = phase_of(j);
                if !groups.iter().any(|g| (g - ph).abs() < 1e-6) {
                    groups.push(ph);
                }
            }
            for i in 0..n {
                let ph_i = phase_of(i);
                let group = groups.iter().position(|g| (g - ph_i).abs() < 1e-6).unwrap_or(0);
                let k = group as f32;
                let duty = spec.duty(fr0);
                let _ = duty_ref;
                let st = match input.start[i] {
                    StartSup::Planted => {
                        let ph = (theta_ref - groups[group]).rem_euclid(1.0);
                        let min_left = 0.1 + 0.01 * k;
                        let (th, left) = if ph < duty { (ph, (duty - ph).max(min_left)) } else { (duty - min_left, min_left) };
                        theta[i] = th;
                        State::Stance { since: old, lift_thr: th + left, hold: pin(i, 0).and_then(|p| p.hold), index: 0 }
                    }
                    StartSup::Airborne { remaining } => {
                        theta[i] = 1.0 - (remaining * f_start).clamp(0.0, 0.99);
                        State::Swing { since: old, td_thr: 1.0, min_until: t0 + remaining, next: 0 }
                    }
                };
                state.push(st);
            }
        }
    }

    let mut stances: Vec<Vec<Stance>> = vec![Vec::new(); n];
    for i in 0..n {
        if let State::Stance { .. } = state[i] {
            stances[i].push(Stance { index: 0, td: t0, lo: f32::INFINITY, place_at: None, pinned_time: false });
        }
    }

    let rest_t = root.end_time();
    let continuing = input.stop.is_none();
    let square = input.stop.unwrap_or(false);
    let mut needs_square = vec![false; n];
    let mut resting: Vec<bool> = (0..n).map(|i| input.resting.get(i).copied().unwrap_or(false)).collect();
    let mut settle_started = false;
    let mut last_event = t0;
    let mut times = Vec::with_capacity(root.t.len() + 64);
    let mut thetas: Vec<Vec<f32>> = Vec::with_capacity(root.t.len() + 64);
    let max_k = root.t.len() + (MAX_PLAN_SECONDS / FINE_DT) as usize;
    let mut k = 0usize;
    let end;

    loop {
        let a = step_in(root, k, rest_t);
        times.push(a.t);
        thetas.push(theta.clone());

        // Start of the settle: decide which supports take a squaring step.
        if a.phase == Phase::Rest && !settle_started && !continuing {
            settle_started = true;
            for i in 0..n {
                if let State::Stance { since, lift_thr, index, .. } = state[i] {
                    let f = spec.f_min(0.0);
                    let lo_clock = if theta[i] >= lift_thr { a.t.max(since + MIN_PHASE) } else { a.t + (lift_thr - theta[i]) / f };
                    let mid = 0.5 * (stances[i].last().map_or(t0, |s| s.td) + lo_clock);
                    let place = (input.pinned_place)(i, index).unwrap_or_else(|| (input.nominal)(i, mid));
                    let rest = (input.rest_final)(i);
                    let d = (place[0] - rest[0]).hypot(place[1] - rest[1]);
                    if square && d > 0.05 * spec.l {
                        needs_square[i] = true;
                    } else if let Some(s) = stances[i].last_mut() {
                        s.place_at = Some(mid);
                    }
                }
            }
        }
        let settling = settle_started && (0..n).any(|i| needs_square[i] || matches!(state[i], State::Swing { .. }));
        if continuing && k + 1 >= root.t.len() {
            end = a.t;
            break;
        }
        if settle_started && !settling {
            // The last touch-down still gets its minimum stance before the plan ends (L8).
            end = (last_event + MIN_PHASE).max(rest_t);
            break;
        }
        if k >= max_k {
            end = a.t;
            issues.push(PlanIssue::new("plan.span_short", "the settle did not complete within the longest plan").at(a.t));
            break;
        }
        let b = step_in(root, k + 1, rest_t);
        let dt = (b.t - a.t).max(0.0);
        let f = frequency(spec, a.phase, a.v, a.rel, a.yaw, settling);
        let still = a.phase != Phase::Hold && a.v < STILL_SPEED;
        let guarded = still || a.phase == Phase::Rest || spec.duty(spec.froude(a.v)) >= 0.5;
        let min_on = min_planted(n, spec.girdles, still || a.phase == Phase::Rest);
        let fr = spec.froude(a.v);

        // Advance the clocks: swing offsets slew toward the pattern at a bounded rate.
        let prev = theta.clone();
        for i in 0..n {
            let mut rate = f;
            if i != r && f > 0.0 {
                if let State::Swing { .. } = state[i] {
                    // Turning in place uses the walk's sequence whatever the mode.
                    let target = -if still { spec.phase_walk(i) } else { spec.phase(i, fr) };
                    let e = wrap_half(target - (prev[i] - prev[r]));
                    let s = if dt > 0.0 { e / dt } else { 0.0 };
                    rate += s.clamp(-0.5 * f, 0.5 * f);
                }
            }
            theta[i] = prev[i] + rate * dt;
        }

        // Events.
        let t1 = b.t;
        // Touch-downs first, then lift-offs: a lift-off that a touch-down in this step made
        // possible happens no earlier than that touch-down.
        let planted_start = (0..n).filter(|&j| matches!(state[j], State::Stance { .. }) && !resting[j]).count();
        let mut td_latest: Option<f32> = None;
        for pass in 0..2 {
            for i in 0..n {
                match state[i] {
                    State::Stance { since, mut lift_thr, mut hold, index } if pass == 1 => {
                        if let Some(h) = hold {
                            if t1 < h {
                                continue;
                            }
                            // The hold ends: the next lift is the first its clock allows after it.
                            let duty = lift_thr - lift_thr.floor();
                            lift_thr = (theta[i] - duty).ceil() + duty;
                            hold = None;
                            state[i] = State::Stance { since, lift_thr, hold, index };
                            let _ = h;
                        }
                        if a.phase == Phase::Rest && !needs_square[i] {
                            continue;
                        }
                        // Keep support (L10): a lift that would leave too few supports planted waits.
                        if guarded {
                            let planted = (0..n).filter(|&j| matches!(state[j], State::Stance { .. }) && !resting[j]).count();
                            if planted <= min_on {
                                continue;
                            }
                        }
                        let next_pin = pin(i, index + 1).and_then(|p| p.time);
                        let mut te = None;
                        if theta[i] >= lift_thr {
                            let tc = crossing(a.t, t1, prev[i], theta[i], lift_thr);
                            let e = tc.max(since + MIN_PHASE).max(t0);
                            if e <= t1 + 1e-7 {
                                te = Some(e.min(t1));
                            }
                        }
                        if te.is_none() {
                            if let Some(tp) = next_pin {
                                let want = (tp - MIN_PHASE).max(since + MIN_PHASE).max(t0);
                                if want <= t1 + 1e-7 {
                                    te = Some(want.min(t1));
                                }
                            }
                        }
                        if guarded && planted_start <= min_on {
                            if let (Some(e), Some(td)) = (te, td_latest) {
                                te = Some(e.max(td).min(t1));
                            }
                        }
                        if let Some(e) = te {
                            if let Some(s) = stances[i].last_mut() {
                                s.lo = e;
                            }
                            last_event = last_event.max(e);
                            resting[i] = false;
                            state[i] = State::Swing { since: e, td_thr: lift_thr.floor() + 1.0, min_until: e + MIN_PHASE, next: index + 1 };
                        }
                    }
                    State::Swing { since, td_thr, min_until, next } if pass == 0 => {
                        let forced = pin(i, next).and_then(|p| p.time);
                        let te = match forced {
                            Some(tp) => (t1 >= tp).then_some(tp.max(since)),
                            None => {
                                if theta[i] >= td_thr {
                                    let tc = crossing(a.t, t1, prev[i], theta[i], td_thr);
                                    let e = tc.max(min_until);
                                    (e <= t1 + 1e-7).then_some(e.min(t1))
                                } else {
                                    None
                                }
                            }
                        };
                        if let Some(e) = te {
                            let duty = spec.duty(fr);
                            let hold = pin(i, next).and_then(|p| p.hold);
                            stances[i].push(Stance { index: next, td: e, lo: f32::INFINITY, place_at: None, pinned_time: forced.is_some() });
                            last_event = last_event.max(e);
                            td_latest = Some(td_latest.map_or(e, |t| t.max(e)));
                            if a.phase == Phase::Rest {
                                needs_square[i] = false;
                            }
                            state[i] = State::Stance { since: e, lift_thr: td_thr + duty, hold, index: next };
                        }
                    }
                    _ => {}
                }
            }
        }
        k += 1;
    }

    let end_clocks = theta.clone();
    let end_swing = (0..n)
        .map(|i| match state[i] {
            State::Swing { since, .. } => {
                let f = frequency(spec, Phase::Motion, root.speed.last().copied().unwrap_or(0.0), 0.0, 0.0, true).max(1e-3);
                let duty = spec.duty(spec.froude(root.speed.last().copied().unwrap_or(0.0)));
                Some((since, ((1.0 - duty) / f).max(MIN_PHASE)))
            }
            State::Stance { .. } => None,
        })
        .collect();
    for list in stances.iter_mut() {
        for s in list.iter_mut() {
            if !s.lo.is_finite() || s.lo > end {
                s.lo = f32::INFINITY;
            }
        }
    }
    ClockOutput { stances, end, times, theta: thetas, end_clocks, end_swing, issues }
}

impl ClockOutput {
    /// The clocks at time `t`, linear between steps.
    pub fn theta_at(&self, t: f32) -> Vec<f32> {
        let n = self.times.len();
        if n == 0 {
            return Vec::new();
        }
        if t <= self.times[0] {
            return self.theta[0].clone();
        }
        if t >= self.times[n - 1] {
            return self.theta[n - 1].clone();
        }
        let k = self.times.partition_point(|&x| x <= t).saturating_sub(1).min(n - 2);
        let span = self.times[k + 1] - self.times[k];
        let f = if span > 0.0 { (t - self.times[k]) / span } else { 0.0 };
        self.theta[k].iter().zip(&self.theta[k + 1]).map(|(a, b)| a + (b - a) * f).collect()
    }
}
