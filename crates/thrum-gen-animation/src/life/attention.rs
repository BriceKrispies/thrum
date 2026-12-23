//! Attention and gaze: what the creature looks at, when its gaze moves, how the eyes and head
//! share a gaze shift, and when it blinks.
//!
//! Gaze is a sequence of fixations separated by saccades. A fixation holds a point in the model
//! frame (the frame the body walks in), so the eyes counter-rotate against the head's bob and
//! turn. Targets are chosen by a seeded process from the points of interest in the request and
//! from where the creature is heading, with occasional glances; the process is laid out in
//! independent blocks of time so that the gaze at time `t` is a pure function of `t`.

use super::{rng::Rng, Clock};
use glam::{Quat, Vec2, Vec3};
use std::f32::consts::PI;
use thrum_gen_core::PointOfInterest;

const DEG: f32 = PI / 180.0;
/// Length (s) of one independently generated block of live attention.
pub(crate) const BLOCK: f32 = 20.0;
/// Largest head turn (yaw, pitch) a gaze shift asks of the neck, radians.
const HEAD_YAW_CAP: f32 = 45.0 * DEG;
const HEAD_PITCH_CAP: f32 = 25.0 * DEG;
/// Share of the gaze angle beyond the eyes' comfortable range that the head takes over.
const HEAD_SHARE: f32 = 0.8;
/// Largest ear swivel toward the attended direction, radians.
const EAR_CAP: f32 = 25.0 * DEG;
/// Shortest gap (s) between blinks, and between a block edge and a blink.
const BLINK_GAP: f32 = 0.6;
const BLINK_EDGE: f32 = 0.4;
/// Loops shorter than this (s) are too short to hold a blink without blinking every loop.
const BLINK_MIN_LOOP: f32 = 3.0;

/// Saccade duration (s) for an amplitude in degrees: the main sequence, about 2.2 ms per
/// degree plus 21 ms.
pub(crate) fn saccade_duration(amp_deg: f32) -> f32 {
    0.021 + 0.0022 * amp_deg.abs()
}

/// Duration (s) of a head movement of `deg` degrees: slower than the eyes.
fn head_duration(deg: f32) -> f32 {
    0.2 + 0.005 * deg.abs()
}

/// Minimum-jerk ease `0..1`: zero velocity and acceleration at both ends, peak speed midway.
pub(crate) fn min_jerk(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * u * (10.0 + u * (-15.0 + 6.0 * u))
}

fn yaw_of(v: Vec3) -> f32 {
    v.x.atan2(v.z)
}

fn elev_of(v: Vec3) -> f32 {
    v.y.clamp(-1.0, 1.0).asin()
}

fn wrap_pi(a: f32) -> f32 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

/// Rotation of a scheduled head turn, `(yaw, pitch up)`.
pub(crate) fn head_rotation(h: Vec2) -> Quat {
    Quat::from_rotation_y(h.x) * Quat::from_rotation_x(-h.y)
}

/// Rotate unit `from` toward unit `to` by at most `max` radians.
fn toward(from: Vec3, to: Vec3, max: f32) -> Vec3 {
    let a = from.angle_between(to);
    if a < 1e-6 {
        return from;
    }
    let f = (max / a).min(1.0);
    Quat::from_rotation_arc(from, to).slerp(Quat::IDENTITY, 1.0 - f) * from
}

/// What a fixation is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    /// The look-ahead point on the path.
    Path,
    /// The ground ahead.
    Ground,
    /// Off to one side.
    Side,
    /// Nothing in particular.
    Wander,
    /// The request's point of interest with this index.
    Poi(usize),
    /// A target forced by the request (`look_at`, or the `look` scan).
    Forced,
}

impl Kind {
    /// Targets of steering, which a lateral-eyed creature watches with its frontal binocular
    /// field rather than by turning one eye onto them.
    fn steering(self) -> bool {
        matches!(self, Kind::Path | Kind::Ground)
    }
}

/// The eyes as built: where they sit and where they rest, in the bind model frame.
pub(crate) struct Eyes {
    /// Bind position and resting gaze direction of each eye control, in `controls.eyes` order.
    pub pos: Vec<Vec3>,
    pub rest: Vec<Vec3>,
    /// Smallest joint limit over the eye's pitch and yaw, radians.
    pub range: f32,
    /// Midpoint of the eyes (or the end of the skull without eyes).
    pub centre: Vec3,
    /// Forward axis that gaze shifts are measured from when both eyes can reach a target.
    pub axis: Vec3,
    /// Both eyes can turn onto a common target ahead (frontal eyes); false for lateral eyes,
    /// whose reach cones do not overlap.
    pub binocular: bool,
    /// Half-angle (rad) of the cone around `axis` that both eyes reach.
    pub overlap: f32,
}

impl Eyes {
    /// Comfortable gaze angle (rad) the eyes take on their own before the head joins in.
    fn free(&self) -> f32 {
        if self.pos.is_empty() {
            5.0 * DEG
        } else if self.binocular {
            self.overlap.max(0.25 * self.range)
        } else {
            0.35 * self.range
        }
    }

    /// The eye whose resting axis, carried by head turn `h`, is closest to direction `d`.
    fn nearest(&self, d: Vec3, h: Vec2) -> Option<usize> {
        let r = head_rotation(h);
        (0..self.rest.len()).min_by(|&a, &b| {
            let aa = (r * self.rest[a]).angle_between(d);
            let bb = (r * self.rest[b]).angle_between(d);
            aa.total_cmp(&bb)
        })
    }

    /// Head turn a fixation asks for: the head takes `HEAD_SHARE` of the gaze angle beyond what
    /// the eyes reach comfortably, measured from the forward axis for frontal eyes and from the
    /// nearest eye's axis for lateral eyes. Lateral-eyed creatures do not turn their head for
    /// steering targets.
    fn head_for(&self, target: Vec3, kind: Kind) -> Vec2 {
        let Some(d) = (target - self.centre).try_normalize() else {
            return Vec2::ZERO;
        };
        let axis = if self.pos.is_empty() || self.binocular {
            self.axis
        } else if kind.steering() {
            return Vec2::ZERO;
        } else {
            match self.nearest(d, Vec2::ZERO) {
                Some(e) => self.rest[e],
                None => self.axis,
            }
        };
        let theta = axis.angle_between(d);
        let free = self.free();
        let cap = |h: Vec2| Vec2::new(h.x.clamp(-HEAD_YAW_CAP, HEAD_YAW_CAP), h.y.clamp(-HEAD_PITCH_CAP, HEAD_PITCH_CAP));
        let mut h = if theta <= free {
            Vec2::ZERO
        } else {
            let f = HEAD_SHARE * (theta - free) / theta;
            cap(Vec2::new(wrap_pi(yaw_of(d) - yaw_of(axis)) * f, (elev_of(d) - elev_of(axis)) * f))
        };
        // The eyes that fixate the target must reach it: what is beyond 90% of their range is
        // handed to the head as well (within its caps). The head's movement carries it, so the
        // eyes wait at their limit while the head turns.
        for _ in 0..8 {
            let mut more = Vec2::ZERO;
            let mut n = 0.0;
            for e in 0..self.pos.len() {
                let (_, attends) = self.point(e, target, kind, h);
                let Some(de) = (target - self.pos[e]).try_normalize() else {
                    continue;
                };
                if !attends {
                    continue;
                }
                let r = head_rotation(h) * self.rest[e];
                let a = r.angle_between(de);
                let lim = 0.9 * self.range;
                if a > lim {
                    let f = (a - lim) / a;
                    more += Vec2::new(wrap_pi(yaw_of(de) - yaw_of(r)), elev_of(de) - elev_of(r)) * f;
                    n += 1.0;
                }
            }
            if n == 0.0 || more.length() < 0.2 * DEG {
                break;
            }
            let next = cap(h + more / n);
            if (next - h).length() < 0.1 * DEG {
                break;
            }
            h = next;
        }
        h
    }

    /// Where eye `e` aims during a fixation on `target` of `kind` with head turn `h`, and whether
    /// it fixates the target itself. Frontal eyes both fixate. Lateral eyes: the eye nearest the
    /// target fixates it (monocular fixation) and the other holds a point along its own resting
    /// axis turned partway toward the target; for steering targets neither turns onto the
    /// target and both turn partway toward it, so the path ahead is watched with the frontal
    /// field and the eyes stay clear of their joint limits.
    pub fn point(&self, e: usize, target: Vec3, kind: Kind, h: Vec2) -> (Vec3, bool) {
        let dist = (target - self.centre).length().max(0.05);
        let Some(d) = (target - self.pos[e]).try_normalize() else {
            return (target, true);
        };
        let attends = self.binocular || (!kind.steering() && self.nearest(d, h) == Some(e));
        if attends {
            return (target, true);
        }
        let rest = head_rotation(h) * self.rest[e];
        (self.pos[e] + toward(rest, d, 0.4 * self.range) * dist, false)
    }
}

/// One fixation of a block.
#[derive(Clone, Debug)]
pub(crate) struct Fixation {
    pub start: f32,
    pub target: Vec3,
    pub kind: Kind,
    /// Head turn (yaw, pitch up) held during this fixation.
    pub head: Vec2,
    /// Ear swivel toward the target (rad, positive toward the creature's left).
    pub ears: f32,
    /// Delay (s) of the head behind the eyes' saccade.
    pub lag: f32,
    /// Salience times novelty of the target when the fixation began (zero for glances).
    pub drive: f32,
}

/// Everything the attention process needs that holds for the whole request.
pub(crate) struct Setup<'a> {
    pub eyes: &'a Eyes,
    pub pois: &'a [PointOfInterest],
    /// Heading: body speed (m/s) and yaw rate (rad/s); not moving when the speed is zero.
    pub speed: f32,
    pub omega: f32,
    /// Look-ahead distance (m).
    pub reach: f32,
    /// Mean fixation (s), glance weight and glance amplitude scale, from the set-point state.
    pub fixation: f32,
    pub glance: f32,
    pub amplitude: f32,
    /// Habituation time (s): the novelty of a point of interest is `exp(-time / habituation)`,
    /// `time` the (slowly forgotten) time already spent fixating it.
    pub habituation: f32,
}

impl Setup<'_> {
    fn moving(&self) -> bool {
        self.speed > 1e-3
    }

    /// The point `dist` metres along the path, at eye height. A turning body follows an arc.
    fn path_point(&self, dist: f32) -> Vec3 {
        let c = self.eyes.centre;
        if !self.moving() || self.omega.abs() < 1e-5 {
            return c + Vec3::new(0.0, 0.0, dist);
        }
        let k = self.omega / self.speed;
        let phi = k * dist;
        c + Vec3::new((1.0 - phi.cos()) / k, 0.0, phi.sin() / k)
    }

    /// A point in direction (yaw, elevation) from the eyes, `dist` away, relative to the heading.
    fn bearing(&self, yaw: f32, elev: f32, dist: f32) -> Vec3 {
        let heading = yaw_of(self.path_point(self.reach) - self.eyes.centre);
        let y = heading + yaw;
        self.eyes.centre + Vec3::new(y.sin() * elev.cos(), elev.sin(), y.cos() * elev.cos()) * dist
    }

    /// Choose the next target given the previous kind; returns the target, its kind, its
    /// duration factor and its drive.
    fn choose(&self, rng: &mut Rng, prev: Kind, novelty: &[f32]) -> (Vec3, Kind, f32, f32) {
        let returning = !matches!(prev, Kind::Path);
        let w_path = if self.moving() || self.pois.is_empty() {
            if returning {
                2.5
            } else {
                1.0
            }
        } else {
            0.6
        };
        let mut weights = vec![
            (Kind::Path, w_path),
            (Kind::Ground, self.glance * if self.moving() { 1.0 } else { 0.25 }),
            (Kind::Side, self.glance * 0.7),
            (Kind::Wander, self.glance * 0.6),
        ];
        for (j, poi) in self.pois.iter().enumerate() {
            weights.push((Kind::Poi(j), 3.5 * poi.salience * novelty[j]));
        }
        let total: f32 = weights.iter().map(|w| w.1).sum();
        let mut pick = rng.unit() * total;
        let mut kind = Kind::Path;
        for (k, w) in &weights {
            if pick < *w {
                kind = *k;
                break;
            }
            pick -= w;
        }
        let r = self.reach;
        let amp = self.amplitude;
        match kind {
            Kind::Path => {
                // Re-fixations of the path wander by a degree or two: small corrective saccades.
                let d = self.path_point(r) - self.eyes.centre;
                (self.bearing(rng.range(-2.0, 2.0) * DEG, elev_of(d) + rng.range(-1.0, 1.0) * DEG, d.length()), kind, 1.0, 0.0)
            }
            Kind::Ground => {
                let along = self.path_point(r * rng.range(0.35, 0.8));
                let side = Vec3::new(rng.range(-0.15, 0.15) * r, 0.0, 0.0);
                (Vec3::new(along.x + side.x, 0.0, along.z), kind, 0.6, 0.0)
            }
            Kind::Side => {
                let sign = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
                let yaw = (sign * rng.range(25.0, 70.0) * amp).clamp(-80.0, 80.0) * DEG;
                (self.bearing(yaw, rng.range(-8.0, 5.0) * DEG, r * rng.range(0.6, 1.0)), kind, 0.5, 0.0)
            }
            Kind::Wander => {
                let yaw = rng.range(-35.0, 35.0) * amp * DEG;
                (self.bearing(yaw, rng.range(-12.0, 8.0) * DEG, r * rng.range(0.4, 1.2)), kind, 0.65, 0.0)
            }
            Kind::Poi(j) => {
                let poi = &self.pois[j];
                (Vec3::from_array(poi.position), kind, 1.2 + 0.8 * poi.salience, poi.salience * novelty[j])
            }
            Kind::Forced => unreachable!(),
        }
    }

    fn ears_for(&self, target: Vec3) -> f32 {
        let d = target - self.eyes.centre;
        (0.5 * wrap_pi(yaw_of(d))).clamp(-EAR_CAP, EAR_CAP)
    }

    /// Generate the fixations of the block `[start, end)`. Nothing here depends on another
    /// block: the first fixation is long enough for any saccade and head movement into it, so
    /// a block can be generated on its own and joined to its neighbour when evaluated.
    pub fn block(&self, mut rng: Rng, start: f32, end: f32) -> Vec<Fixation> {
        let n = self.pois.len();
        let mut acc = vec![0.0f32; n];
        let mut out: Vec<Fixation> = Vec::new();
        let mut t = start;
        let mut prev = Kind::Path;
        let head_bound = Vec2::new(HEAD_YAW_CAP, HEAD_PITCH_CAP).length();
        loop {
            let novelty: Vec<f32> = acc.iter().map(|a| (-a / self.habituation).exp()).collect();
            let (target, kind, factor, drive) = self.choose(&mut rng, prev, &novelty);
            let head = self.eyes.head_for(target, kind);
            let lag = rng.range(0.03, 0.08);
            let (amp, dh) = match out.last() {
                Some(p) => {
                    let a = (p.target - self.eyes.centre).angle_between(target - self.eyes.centre).to_degrees();
                    (a, (head - p.head).length().to_degrees())
                }
                None => (180.0, (head.length() + head_bound).to_degrees()),
            };
            let need = (saccade_duration(amp) + 0.08).max(lag + head_duration(dh) + 0.02);
            let dur = rng.lognormal(self.fixation * factor, 0.45).max(need).max(0.18);
            if !out.is_empty() && t + need > end {
                break;
            }
            out.push(Fixation { start: t, target, kind, head, ears: self.ears_for(target), lag, drive });
            if let Kind::Poi(j) = kind {
                acc[j] += dur;
            }
            for a in acc.iter_mut() {
                *a *= (-dur / 8.0).exp();
            }
            prev = kind;
            t += dur;
            if t >= end {
                break;
            }
        }
        out
    }
}

/// The fixations around time `t`, joined across a block edge: `(previous, current)`.
pub(crate) struct Window<'a> {
    pub prev: &'a Fixation,
    pub cur: &'a Fixation,
    /// When `cur` began.
    pub start: f32,
}

/// Locate the fixation in effect at `t` in a block and its predecessor. `before` is the last
/// fixation of the previous block (live) or of the same block (loop); `None` at the very start.
pub(crate) fn window<'a>(list: &'a [Fixation], before: Option<&'a Fixation>, t: f32) -> Window<'a> {
    let k = list.iter().rposition(|f| f.start <= t).unwrap_or(0);
    let cur = &list[k];
    let prev = if k > 0 { &list[k - 1] } else { before.unwrap_or(cur) };
    Window { prev, cur, start: cur.start }
}

/// Head turn at `t` within fixation `cur` after `prev`: the head starts `lag` after the eyes and
/// moves with a minimum-jerk profile; it has always settled before the next fixation begins.
pub(crate) fn head_at(w: &Window, t: f32) -> Vec2 {
    let dh = (w.cur.head - w.prev.head).length().to_degrees();
    let u = (t - w.start - w.cur.lag) / head_duration(dh);
    w.prev.head + (w.cur.head - w.prev.head) * min_jerk(u)
}

/// Ear swivel at `t`: the ears turn toward a new target quickly, just after the eyes.
pub(crate) fn ears_at(w: &Window, t: f32) -> f32 {
    let u = (t - w.start - 0.02) / 0.15;
    w.prev.ears + (w.cur.ears - w.prev.ears) * min_jerk(u)
}

/// Saccade progress at `t` (`0..1`, 1 once fixating) and the shift's amplitude in degrees.
pub(crate) fn saccade_at(w: &Window, eyes: &Eyes, t: f32) -> (f32, f32) {
    let amp = (w.prev.target - eyes.centre).angle_between(w.cur.target - eyes.centre).to_degrees();
    if amp < 1e-4 {
        return (1.0, 0.0);
    }
    (min_jerk((t - w.start) / saccade_duration(amp)), amp)
}

/// Blend two aim points of one eye seen from `from`: direction by slerp, distance linearly.
pub(crate) fn blend_point(from: Vec3, a: Vec3, b: Vec3, s: f32) -> Vec3 {
    let (da, db) = (a - from, b - from);
    let (la, lb) = (da.length(), db.length());
    match (da.try_normalize(), db.try_normalize()) {
        (Some(ua), Some(ub)) => {
            let q = Quat::from_rotation_arc(ua, ub);
            let dir = Quat::IDENTITY.slerp(q, s) * ua;
            from + dir * (la + (lb - la) * s)
        }
        _ => a + (b - a) * s,
    }
}

/// One blink: start time and duration (s).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Blink {
    pub start: f32,
    pub dur: f32,
}

/// Lid closure `0..1` of a blink `dt` seconds after it began: a fast close (30% of the blink),
/// a brief hold, and a slower opening.
pub(crate) fn blink_shape(dt: f32, dur: f32) -> f32 {
    if dt < 0.0 || dt > dur {
        return 0.0;
    }
    let (close, hold) = (0.3 * dur, 0.08 * dur);
    if dt < close {
        0.5 - 0.5 * (PI * dt / close).cos()
    } else if dt < close + hold {
        1.0
    } else {
        let u = (dt - close - hold) / (dur - close - hold);
        0.5 + 0.5 * (PI * u).cos()
    }
}

/// Blinks of the block `[start, end)`: a renewal process with log-normal intervals (mean
/// `1 / rate`, coefficient of variation about 0.6, never shorter than `BLINK_GAP`), plus blinks
/// that accompany large gaze shifts; a blink suppresses the next for `BLINK_GAP`. Blinks keep
/// `BLINK_EDGE` clear of the block edges so neighbouring blocks never crowd each other.
pub(crate) fn blinks(mut rng: Rng, start: f32, end: f32, rate: f32, dur: f32, shifts: &[(f32, f32)], clock: Clock) -> Vec<Blink> {
    if let Clock::Loop(p) = clock {
        if p < BLINK_MIN_LOOP {
            return Vec::new();
        }
    }
    let mean = 1.0 / rate.max(1e-3);
    let mut renewal = Vec::new();
    let mut t = start + BLINK_EDGE + rng.unit() * mean;
    while t < end - BLINK_EDGE - dur {
        renewal.push(t);
        t += rng.lognormal(mean, 0.55).max(BLINK_GAP);
    }
    // Gaze-evoked blinks start with the saccade; their likelihood grows with the amplitude.
    let mut evoked = Vec::new();
    for &(at, amp) in shifts {
        let p = if amp >= 15.0 { (0.15 + (amp - 15.0) / 60.0).min(0.6) } else { 0.0 };
        if rng.unit() < p && at >= start + BLINK_EDGE && at < end - BLINK_EDGE - dur {
            evoked.push(at);
        }
    }
    let mut all: Vec<Blink> = Vec::new();
    for &e in &evoked {
        if all.iter().all(|b| (b.start - e).abs() >= BLINK_GAP) {
            all.push(Blink { start: e, dur });
        }
    }
    for &r in &renewal {
        if all.iter().all(|b| (b.start - r).abs() >= BLINK_GAP) {
            all.push(Blink { start: r, dur });
        }
    }
    all.sort_by(|a, b| a.start.total_cmp(&b.start));
    all
}

/// Closure at `t` from a list of blinks.
pub(crate) fn closure(list: &[Blink], t: f32) -> f32 {
    list.iter().map(|b| blink_shape(t - b.start, b.dur)).fold(0.0, f32::max)
}
