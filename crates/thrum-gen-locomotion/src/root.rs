//! The root trajectory (docs/locomotion.md section 4): the path through resolved waypoints with
//! its corners rounded by `smooth`, the speed profile along arc length under the acceleration,
//! deceleration and curvature limits, and the heading under each `Facing`, simulated on a fine
//! time grid together with the holds, turns on the spot and pivots.

use crate::types::{heading_of, wrap_pi, PlanIssue, G};
use thrum_gen_core::RigData;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::{EndState, Facing, LocomotionSource, Scene, Shape, TargetRef, Timeline, Track};
use thrum_gen_rig::{bind_pose, landmark_position, Articulation};

/// Step of the fine simulation grid, seconds.
pub(crate) const FINE_DT: f32 = 1.0 / 240.0;
/// Sub-steps per path segment in the arc-length table.
const SUB: usize = 64;
/// Heading error below which a turn on the spot is complete, radians.
const TURN_DONE: f32 = 1e-4;
/// Longest simulated span, seconds; a plan never runs longer.
pub(crate) const MAX_PLAN_SECONDS: f32 = 600.0;
/// The start heading may differ from the first tangent by this much before a turn on the spot.
const TURN_ON_SPOT_DEG: f32 = 25.0;

/// `omega_max(v) = 1.5 sqrt(g / L) + v / (1.2 L)`.
pub(crate) fn omega_max(v: f32, l: f32) -> f32 {
    1.5 * (G / l).sqrt() + v.max(0.0) / (1.2 * l)
}

/// A non-walkable surface's footprint contains `(x, z)`.
pub(crate) fn blocked_at(scene: &Scene, x: f32, z: f32) -> Option<&str> {
    scene.surfaces.iter().filter(|s| !s.walkable).find(|s| s.shape.top_at(x, z).is_some()).map(|s| s.id.as_str())
}

/// Resolve a target reference to a world point at `t`. Scene targets follow their track;
/// landmarks are read on the bind pose under the start root frame.
pub(crate) fn resolve_target(
    target: &TargetRef,
    scene: &Scene,
    timeline: &Timeline,
    t: f32,
    art: &Articulation,
    rig: &RigData,
    root: ([f32; 3], f32),
) -> Result<[f32; 3]> {
    let finite = |p: [f32; 3]| -> Result<[f32; 3]> {
        if p.iter().all(|v| v.is_finite()) {
            Ok(p)
        } else {
            Err(OntogenError::new("locomotion.path", "a waypoint is not finite").hint("every waypoint coordinate must be a finite number"))
        }
    };
    let landmark = |id: &str| -> Result<[f32; 3]> {
        landmark_position(art, rig, &bind_pose(rig), id).ok_or_else(|| {
            OntogenError::new("locomotion.path", format!("no landmark `{id}` on this creature"))
                .subject(id.to_string())
                .hint("name a landmark of the articulation (docs/articulation.md section 6)")
        })
    };
    let carry = |p: [f32; 3]| -> [f32; 3] {
        let (s, c) = root.1.sin_cos();
        [root.0[0] + p[0] * c + p[2] * s, root.0[1] + p[1], root.0[2] - p[0] * s + p[2] * c]
    };
    match target {
        TargetRef::Point { point } => finite(*point),
        TargetRef::Scene { id } => {
            let tg = scene.target(id).ok_or_else(|| {
                OntogenError::new("locomotion.path", format!("the scene has no target `{id}`"))
                    .subject(id.clone())
                    .hint("add the target to the scene or name an existing one")
            })?;
            finite(tg.position_at(timeline, t).map_err(|e| OntogenError::new("locomotion.path", e.message.clone()).subject(id.clone()))?)
        }
        TargetRef::Landmark { id } => finite(carry(landmark(id)?)),
        TargetRef::Relative { anchor, offset_len } => {
            let p = landmark(anchor)?;
            let l = art.reference_length;
            finite(carry([p[0] + offset_len[0] * l, p[1] + offset_len[1] * l, p[2] + offset_len[2] * l]))
        }
    }
}

/// The length of the body along its axis: the bones of the root anatomy node.
pub(crate) fn body_length(art: &Articulation, rig: &RigData) -> f32 {
    let node = art.body.bone.split('/').next().unwrap_or("");
    let len: f32 = rig.bones.iter().filter(|b| b.node == node).map(|b| b.length).sum();
    if len > 0.0 {
        len
    } else {
        2.0 * art.reference_length
    }
}

// ------------------------------------------------------------------ path geometry

/// A cardinal-spline path through its points: tangents `smooth * (P[i+1] - P[i-1]) / 2`, so
/// `smooth = 0` is the polyline and `1` Catmull-Rom; parameterised by arc length.
#[derive(Clone, Debug)]
pub(crate) struct PathGeom {
    pts: Vec<[f32; 2]>,
    tan: Vec<[f32; 2]>,
    /// `(s, segment, u)`, increasing `s`.
    table: Vec<(f32, usize, f32)>,
    pub length: f32,
    /// Arc length and turning angle of every corner (a polyline vertex).
    pub corners: Vec<(f32, f32)>,
    /// Analytic curvature at each table entry, the largest of the entry and the midpoint after it.
    kappa: Vec<f32>,
}

impl PathGeom {
    pub fn new(points: &[[f32; 2]], smooth: f32) -> PathGeom {
        let mut pts: Vec<[f32; 2]> = Vec::new();
        for p in points {
            if pts.last().is_none_or(|q: &[f32; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) > 1e-6) {
                pts.push(*p);
            }
        }
        let smooth = if smooth.is_finite() { smooth.clamp(0.0, 1.0) } else { 0.0 };
        let n = pts.len();
        let tan: Vec<[f32; 2]> = (0..n)
            .map(|i| {
                if n < 2 {
                    return [0.0, 0.0];
                }
                let (a, b, h) = if i == 0 {
                    (pts[0], pts[1], 1.0)
                } else if i == n - 1 {
                    (pts[n - 2], pts[n - 1], 1.0)
                } else {
                    (pts[i - 1], pts[i + 1], 0.5)
                };
                [smooth * h * (b[0] - a[0]), smooth * h * (b[1] - a[1])]
            })
            .collect();
        let mut g = PathGeom { pts, tan, table: Vec::new(), length: 0.0, corners: Vec::new(), kappa: Vec::new() };
        let mut s = 0.0f32;
        if n >= 2 {
            for seg in 0..n - 1 {
                let mut prev = g.eval(seg, 0.0);
                g.table.push((s, seg, 0.0));
                for j in 1..=SUB {
                    let u = j as f32 / SUB as f32;
                    let p = g.eval(seg, u);
                    s += (p[0] - prev[0]).hypot(p[1] - prev[1]);
                    g.table.push((s, seg, u));
                    prev = p;
                }
                if smooth <= 1e-6 && seg + 1 < n - 1 {
                    let (a, b, c) = (g.pts[seg], g.pts[seg + 1], g.pts[seg + 2]);
                    let h1 = heading_of(b[0] - a[0], b[1] - a[1]);
                    let h2 = heading_of(c[0] - b[0], c[1] - b[1]);
                    let turn = wrap_pi(h2 - h1);
                    if turn.abs() > 1e-4 {
                        g.corners.push((s, turn));
                    }
                }
            }
        }
        g.length = s;
        g.kappa = (0..g.table.len())
            .map(|j| {
                let (_, seg, u) = g.table[j];
                let mut k = g.analytic_curvature(seg, u);
                if let Some(&(_, seg1, u1)) = g.table.get(j + 1) {
                    if seg1 == seg {
                        k = k.max(g.analytic_curvature(seg, 0.5 * (u + u1)));
                    }
                }
                k
            })
            .collect();
        g
    }

    fn deriv2(&self, seg: usize, u: f32) -> [f32; 2] {
        let (a, b) = (self.pts[seg], self.pts[seg + 1]);
        let (ma, mb) = (self.tan[seg], self.tan[seg + 1]);
        let e00 = 12.0 * u - 6.0;
        let e10 = 6.0 * u - 4.0;
        let e01 = -12.0 * u + 6.0;
        let e11 = 6.0 * u - 2.0;
        [0, 1].map(|k| e00 * a[k] + e10 * ma[k] + e01 * b[k] + e11 * mb[k])
    }

    /// `|P' x P''| / |P'|^3` of segment `seg` at `u`; 0 where the curve has no direction.
    fn analytic_curvature(&self, seg: usize, u: f32) -> f32 {
        let d1 = self.deriv(seg, u);
        let d2 = self.deriv2(seg, u);
        let speed = d1[0].hypot(d1[1]);
        if speed < 1e-6 {
            return 0.0;
        }
        (d1[0] * d2[1] - d1[1] * d2[0]).abs() / (speed * speed * speed)
    }

    /// The largest curvature over arc lengths `[s0, s1]`: a sharp turn shorter than the interval
    /// is not averaged away.
    pub fn max_curvature(&self, s0: f32, s1: f32) -> f32 {
        if self.table.is_empty() {
            return 0.0;
        }
        let mut j = self.table.partition_point(|e| e.0 < s0).saturating_sub(1);
        let mut k = 0.0f32;
        while j < self.table.len() {
            k = k.max(self.kappa[j]);
            if self.table[j].0 > s1 {
                break;
            }
            j += 1;
        }
        k
    }

    fn eval(&self, seg: usize, u: f32) -> [f32; 2] {
        let (a, b) = (self.pts[seg], self.pts[seg + 1]);
        let (ma, mb) = (self.tan[seg], self.tan[seg + 1]);
        let u2 = u * u;
        let u3 = u2 * u;
        let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
        let h10 = u3 - 2.0 * u2 + u;
        let h01 = -2.0 * u3 + 3.0 * u2;
        let h11 = u3 - u2;
        [0, 1].map(|k| h00 * a[k] + h10 * ma[k] + h01 * b[k] + h11 * mb[k])
    }

    fn deriv(&self, seg: usize, u: f32) -> [f32; 2] {
        let (a, b) = (self.pts[seg], self.pts[seg + 1]);
        let (ma, mb) = (self.tan[seg], self.tan[seg + 1]);
        let u2 = u * u;
        let d00 = 6.0 * u2 - 6.0 * u;
        let d10 = 3.0 * u2 - 4.0 * u + 1.0;
        let d01 = -6.0 * u2 + 6.0 * u;
        let d11 = 3.0 * u2 - 2.0 * u;
        [0, 1].map(|k| d00 * a[k] + d10 * ma[k] + d01 * b[k] + d11 * mb[k])
    }

    fn locate(&self, s: f32) -> (usize, f32) {
        if self.table.is_empty() {
            return (0, 0.0);
        }
        let s = s.clamp(0.0, self.length);
        let j = self.table.partition_point(|e| e.0 <= s).saturating_sub(1);
        let (s0, seg, u0) = self.table[j];
        match self.table.get(j + 1) {
            Some(&(s1, seg1, u1)) if seg1 == seg && s1 > s0 => (seg, u0 + (u1 - u0) * (s - s0) / (s1 - s0)),
            _ => (seg, u0),
        }
    }

    /// The point at arc length `s`.
    pub fn at(&self, s: f32) -> [f32; 2] {
        match self.pts.len() {
            0 => [0.0, 0.0],
            1 => self.pts[0],
            _ => {
                let (seg, u) = self.locate(s);
                self.eval(seg, u)
            }
        }
    }

    /// The unit tangent at arc length `s` (the direction of travel just after `s`).
    pub fn tangent(&self, s: f32) -> [f32; 2] {
        if self.pts.len() < 2 {
            return [0.0, 1.0];
        }
        let (seg, u) = self.locate(s);
        let (seg, u) = if u >= 1.0 && seg + 2 < self.pts.len() { (seg + 1, 0.0) } else { (seg, u) };
        let d = self.deriv(seg, u);
        let len = d[0].hypot(d[1]);
        if len > 1e-9 {
            return [d[0] / len, d[1] / len];
        }
        let (a, b) = (self.pts[seg], self.pts[seg + 1]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-12);
        [(b[0] - a[0]) / len, (b[1] - a[1]) / len]
    }
}

// ------------------------------------------------------------------ speed profile

/// The speed along arc length after the forward (acceleration) and backward (deceleration)
/// passes, with the time of every node.
#[derive(Clone, Debug)]
pub(crate) struct Profile {
    pub s: Vec<f32>,
    pub v: Vec<f32>,
    pub t: Vec<f32>,
    pub limited: Vec<f32>,
}

impl Profile {
    /// Arc length, speed and acceleration `tau` seconds after the start of travel.
    pub fn at_time(&self, tau: f32) -> (f32, f32, f32) {
        let n = self.s.len();
        if n < 2 || tau <= 0.0 {
            return (0.0, self.v.first().copied().unwrap_or(0.0), 0.0);
        }
        if tau >= self.t[n - 1] {
            return (self.s[n - 1], self.v[n - 1], 0.0);
        }
        let j = self.t.partition_point(|&x| x <= tau).saturating_sub(1).min(n - 2);
        let ds = self.s[j + 1] - self.s[j];
        let (v0, v1) = (self.v[j], self.v[j + 1]);
        let a = if ds > 0.0 { (v1 * v1 - v0 * v0) / (2.0 * ds) } else { 0.0 };
        let dt = tau - self.t[j];
        let s = (self.s[j] + v0 * dt + 0.5 * a * dt * dt).clamp(self.s[j], self.s[j + 1]);
        (s, (v0 + a * dt).max(0.0), a)
    }

    pub fn total_time(&self) -> f32 {
        self.t.last().copied().unwrap_or(0.0)
    }
}

pub(crate) struct ProfileSpec {
    pub cruise: f32,
    pub accel: f32,
    pub decel: f32,
    pub v_start: f32,
    pub stop: bool,
    pub l: f32,
    pub turn_rate: Option<f32>,
}

pub(crate) fn profile(path: &PathGeom, spec: &ProfileSpec) -> Profile {
    let len = path.length;
    let step = (0.05 * spec.l).clamp(0.002, 0.05);
    let n = ((len / step).ceil() as usize).clamp(1, 40_000);
    let mut s: Vec<f32> = (0..=n).map(|k| len * k as f32 / n as f32).collect();
    for &(c, _) in &path.corners {
        s.push(c);
    }
    s.sort_by(f32::total_cmp);
    s.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
    let h = step;
    let inv = 1.0 / (1.2 * spec.l);
    let lim: Vec<f32> = s
        .iter()
        .map(|&si| {
            if path.corners.iter().any(|&(c, _)| (c - si).abs() < 1e-7) {
                return 0.0;
            }
            let k = path.max_curvature(si - h, si + h);
            let curve = match spec.turn_rate {
                Some(w) => {
                    if k > 1e-9 {
                        w / k
                    } else {
                        f32::INFINITY
                    }
                }
                None => {
                    if k > inv {
                        1.5 * (G / spec.l).sqrt() / (k - inv)
                    } else {
                        f32::INFINITY
                    }
                }
            };
            curve.min(spec.cruise)
        })
        .collect();
    let m = s.len();
    let mut v = lim.clone();
    // A start faster than the limits decays at the deceleration limit, so speed stays continuous.
    let v0 = spec.v_start.max(0.0);
    v[0] = v0;
    for i in 1..m {
        let ds = s[i] - s[i - 1];
        let decay = (v0 * v0 - 2.0 * spec.decel * s[i]).max(0.0).sqrt();
        v[i] = v[i].max(decay.min(v0)).min((v[i - 1] * v[i - 1] + 2.0 * spec.accel * ds).sqrt());
    }
    if spec.stop {
        v[m - 1] = 0.0;
    }
    for i in (0..m - 1).rev() {
        let ds = s[i + 1] - s[i];
        v[i] = v[i].min((v[i + 1] * v[i + 1] + 2.0 * spec.decel * ds).sqrt());
    }
    let mut t = vec![0.0f32; m];
    for i in 1..m {
        let ds = s[i] - s[i - 1];
        let vs = v[i] + v[i - 1];
        t[i] = t[i - 1]
            + if ds <= 0.0 {
                0.0
            } else if vs > 1e-9 {
                2.0 * ds / vs
            } else {
                ds / 1e-4
            };
    }
    Profile { s, v, t, limited: lim }
}

// ------------------------------------------------------------------ simulation

/// What the root is doing at a fine sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Before the first motion (the hesitation delay): clocks do not run.
    Hold,
    /// Translating, turning or pivoting: clocks run with the floor `f_min`.
    Motion,
    /// At rest after the motion (the settle interval of a `stop`).
    Rest,
}

/// The root on the fine grid.
#[derive(Clone, Debug, Default)]
pub(crate) struct RootTrack {
    pub t: Vec<f32>,
    pub x: Vec<f32>,
    pub z: Vec<f32>,
    pub heading: Vec<f32>,
    pub speed: Vec<f32>,
    pub accel: Vec<f32>,
    pub arc: Vec<f32>,
    /// Heading of the direction of travel (meaningful while `speed > 0`).
    pub travel: Vec<f32>,
    pub phase: Vec<Phase>,
    /// The cruise speed used.
    pub cruise: f32,
    pub issues: Vec<PlanIssue>,
}

impl RootTrack {
    pub fn end_time(&self) -> f32 {
        self.t.last().copied().unwrap_or(0.0)
    }

    /// Index and fraction of time `tau` (clamped to the track).
    pub fn locate(&self, tau: f32) -> (usize, f32) {
        let n = self.t.len();
        if n < 2 || tau <= self.t[0] {
            return (0, 0.0);
        }
        if tau >= self.t[n - 1] {
            return (n - 1, 0.0);
        }
        let k = (((tau - self.t[0]) / FINE_DT).floor() as usize).min(n - 2);
        // The last step may be shorter than FINE_DT; search locally.
        let mut k = k;
        while k + 1 < n - 1 && self.t[k + 1] <= tau {
            k += 1;
        }
        while k > 0 && self.t[k] > tau {
            k -= 1;
        }
        let span = self.t[k + 1] - self.t[k];
        (k, if span > 0.0 { (tau - self.t[k]) / span } else { 0.0 })
    }

    /// Root `(x, z, heading)` at `tau`, linear between fine samples, holding the ends.
    pub fn pose_at(&self, tau: f32) -> (f32, f32, f32) {
        let (k, f) = self.locate(tau);
        if f == 0.0 || k + 1 >= self.t.len() {
            return (self.x[k], self.z[k], self.heading[k]);
        }
        let l = |a: &Vec<f32>| a[k] + (a[k + 1] - a[k]) * f;
        (l(&self.x), l(&self.z), l(&self.heading))
    }

    pub fn speed_at(&self, tau: f32) -> f32 {
        let (k, f) = self.locate(tau);
        if k + 1 >= self.t.len() {
            return self.speed[k];
        }
        self.speed[k] + (self.speed[k + 1] - self.speed[k]) * f
    }
}

/// Everything the root simulation needs from a request.
pub(crate) struct RootSpec<'a> {
    pub source: &'a LocomotionSource,
    pub scene: &'a Scene,
    pub timeline: &'a Timeline,
    pub art: &'a Articulation,
    pub rig: &'a RigData,
    pub start_pos: [f32; 3],
    pub start_heading: f32,
    pub start_velocity: [f32; 2],
    pub t0: f32,
    pub t1: Option<f32>,
    pub l: f32,
    pub hold: f32,
    pub cruise: f32,
    pub accel: f32,
    pub decel: f32,
    /// Turns on the spot are allowed (false for undulation).
    pub turn_in_place: bool,
}

/// The resolved path: points from the start position, whether it is a pivot, and the final
/// facing of the last point.
pub(crate) struct ResolvedPath {
    pub geom: PathGeom,
    pub pivot: bool,
    pub final_facing: Option<f32>,
}

pub(crate) fn resolve_path(spec: &RootSpec) -> Result<ResolvedPath> {
    let pts = &spec.source.path.points;
    if pts.is_empty() {
        return Err(OntogenError::new("locomotion.path", format!("locomotion `{}` has no waypoint", spec.source.id))
            .subject(spec.source.id.clone())
            .hint("a path needs at least one waypoint; one point is a pivot"));
    }
    let root = (spec.start_pos, spec.start_heading);
    let mut world: Vec<[f32; 2]> = Vec::with_capacity(pts.len());
    for p in pts {
        let q = resolve_target(&p.at, spec.scene, spec.timeline, spec.t0, spec.art, spec.rig, root)?;
        world.push([q[0], q[2]]);
    }
    let first = world[0];
    let pivot = world.iter().all(|p| (p[0] - first[0]).hypot(p[1] - first[1]) <= 1e-6);
    let final_facing = pts.last().and_then(|p| p.facing_deg).filter(|v| v.is_finite()).map(f32::to_radians);
    if pivot {
        let here = [spec.start_pos[0], spec.start_pos[2]];
        return Ok(ResolvedPath { geom: PathGeom::new(&[here], 0.0), pivot: true, final_facing });
    }
    let mut points = vec![[spec.start_pos[0], spec.start_pos[2]]];
    points.extend(world.iter().copied());
    // A named target at the end is approached to its radius plus half the body length.
    if let Some(TargetRef::Scene { id }) = pts.last().map(|p| &p.at) {
        if let Some(tg) = spec.scene.target(id) {
            let reach = tg.radius.max(0.0) + 0.5 * body_length(spec.art, spec.rig);
            let n = points.len();
            let (a, b) = (points[n - 2], points[n - 1]);
            let d = (b[0] - a[0]).hypot(b[1] - a[1]);
            if d > reach + 1e-6 {
                let k = (d - reach) / d;
                points[n - 1] = [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
            } else {
                points.pop();
            }
        }
    }
    let geom = PathGeom::new(&points, spec.source.path.smooth);
    let pivot = geom.length <= 1e-6;
    Ok(ResolvedPath { geom, pivot, final_facing })
}

/// The facing's target heading at `t` with the root at `(x, z)`; `None` for a keyed heading.
enum FacingRule {
    Tangent,
    Fixed(f32),
    Target([f32; 2], Option<(Vec<f32>, Vec<[f32; 2]>)>),
    Track(Track, Vec<f32>),
}

impl FacingRule {
    fn new(spec: &RootSpec) -> Result<FacingRule> {
        Ok(match &spec.source.facing {
            Facing::Tangent {} => FacingRule::Tangent,
            Facing::Fixed { deg } => FacingRule::Fixed(deg.to_radians()),
            Facing::Target { target } => {
                let root = (spec.start_pos, spec.start_heading);
                let p = resolve_target(target, spec.scene, spec.timeline, spec.t0, spec.art, spec.rig, root)?;
                let moving = match target {
                    TargetRef::Scene { id } => spec.scene.target(id).and_then(|tg| tg.track.as_ref()).map(|keys| {
                        let times = keys.iter().map(|k| spec.timeline.seconds(&k.at).unwrap_or(spec.t0)).collect();
                        let pos = keys.iter().map(|k| [k.position[0], k.position[2]]).collect();
                        (times, pos)
                    }),
                    _ => None,
                };
                FacingRule::Target([p[0], p[2]], moving)
            }
            Facing::Track { track } => {
                let times = track.key_times(spec.timeline)?;
                FacingRule::Track(track.clone(), times)
            }
        })
    }

    fn target_point(&self, t: f32) -> Option<[f32; 2]> {
        let FacingRule::Target(p, moving) = self else {
            return None;
        };
        let Some((times, pos)) = moving else {
            return Some(*p);
        };
        if times.is_empty() {
            return Some(*p);
        }
        if t <= times[0] {
            return Some(pos[0]);
        }
        let n = times.len();
        if t >= times[n - 1] {
            return Some(pos[n - 1]);
        }
        let i = times.partition_point(|&x| x <= t) - 1;
        let dt = times[i + 1] - times[i];
        let f = if dt > 0.0 { (t - times[i]) / dt } else { 1.0 };
        Some([pos[i][0] + (pos[i + 1][0] - pos[i][0]) * f, pos[i][1] + (pos[i + 1][1] - pos[i][1]) * f])
    }

    fn track_heading(&self, t: f32) -> Option<f32> {
        match self {
            FacingRule::Track(track, times) => Some(track.sample(times, t).to_radians()),
            _ => None,
        }
    }

    fn track_end(&self) -> Option<f32> {
        match self {
            FacingRule::Track(_, times) => times.last().copied(),
            _ => None,
        }
    }
}

/// Unwrap `target` to the turn nearest to `current`.
fn near(current: f32, target: f32) -> f32 {
    current + wrap_pi(target - current)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Hold,
    TurnStart,
    Travel,
    CornerWait(usize, f32),
    FinalTurn,
    Pivot,
}

/// Simulate the root on the fine grid. With `Stop` the track ends when the root has come to
/// rest; with `Continue` at the end of the path or at `t1`.
pub(crate) fn simulate(spec: &RootSpec, path: &ResolvedPath) -> Result<RootTrack> {
    let l = spec.l;
    let rule = FacingRule::new(spec)?;
    let stop = matches!(spec.source.end, EndState::Stop { .. });
    let turn_rate = spec.source.turn_rate.filter(|w| w.is_finite() && *w > 0.0).map(f32::to_radians);
    let omega = |v: f32| turn_rate.unwrap_or_else(|| omega_max(v, l));
    let geom = &path.geom;
    let tan0 = geom.tangent(0.0);
    let v_start = {
        let v = spec.start_velocity;
        if v[0].hypot(v[1]) > 1e-6 {
            (v[0] * tan0[0] + v[1] * tan0[1]).max(0.0)
        } else {
            spec.source.speed.start.max(0.0)
        }
    };
    let prof = profile(
        geom,
        &ProfileSpec { cruise: spec.cruise, accel: spec.accel, decel: spec.decel, v_start: if spec.cruise > 0.0 { v_start } else { 0.0 }, stop, l, turn_rate },
    );
    let mut out = RootTrack { cruise: spec.cruise, ..Default::default() };
    // Issues: tight turns and a blocked root line.
    if !path.pivot {
        let mut tight = false;
        for (i, &si) in prof.s.iter().enumerate() {
            let low = prof.limited[i] < 0.25 * spec.cruise && !geom.corners.iter().any(|&(c, _)| (c - si).abs() < 1e-6);
            if low && !tight {
                out.issues.push(
                    PlanIssue::new("plan.turn_tight", format!("curvature holds the speed below a quarter of cruise from arc {si:.3} m"))
                        .subject(spec.source.id.clone())
                        .value(si),
                );
            }
            tight = low;
        }
        let mut k = 0usize;
        while k <= 200 {
            let si = geom.length * k as f32 / 200.0;
            let p = geom.at(si);
            if let Some(id) = blocked_at(spec.scene, p[0], p[1]) {
                out.issues.push(
                    PlanIssue::new("plan.path_blocked", format!("the root line crosses the non-walkable surface `{id}` at arc {si:.3} m"))
                        .subject(spec.source.id.clone())
                        .subject(id.to_string())
                        .value(si),
                );
                break;
            }
            k += 1;
        }
    }

    let tangent_facing = matches!(rule, FacingRule::Tangent);
    let mut heading = spec.start_heading;
    let mut t = spec.t0;
    let mut s = 0.0f32;
    let mut v = 0.0f32;
    let mut a = 0.0f32;
    let mut tau = 0.0f32; // travel time along the profile
    let mut corner = 0usize;
    let mut mode = Mode::Hold;
    let limit_t = spec.t0 + MAX_PLAN_SECONDS;
    let hold_until = spec.t0 + spec.hold.max(0.0);
    let start_turn =
        tangent_facing && spec.turn_in_place && !path.pivot && wrap_pi(heading_of(tan0[0], tan0[1]) - heading).abs() > TURN_ON_SPOT_DEG.to_radians();
    // Without a hesitation the motion begins at once, at the start speed.
    if spec.hold <= 0.0 {
        mode = if path.pivot {
            Mode::Pivot
        } else if start_turn {
            Mode::TurnStart
        } else {
            v = prof.v.first().copied().unwrap_or(0.0);
            Mode::Travel
        };
    }

    let facing_target = |t: f32, x: f32, z: f32, s: f32, current: f32| -> f32 {
        match &rule {
            FacingRule::Tangent => {
                let d = geom.tangent(s);
                near(current, heading_of(d[0], d[1]))
            }
            FacingRule::Fixed(h) => near(current, *h),
            FacingRule::Target(..) => match rule.target_point(t) {
                Some(p) if (p[0] - x).hypot(p[1] - z) > 1e-6 => near(current, heading_of(p[0] - x, p[1] - z)),
                _ => current,
            },
            FacingRule::Track(..) => rule.track_heading(t).unwrap_or(current),
        }
    };
    let final_target = |t: f32, x: f32, z: f32, current: f32| -> Option<f32> {
        match &rule {
            FacingRule::Tangent => path.final_facing.filter(|_| spec.turn_in_place).map(|h| near(current, h)),
            FacingRule::Fixed(_) | FacingRule::Target(..) => Some(facing_target(t, x, z, geom.length, current)),
            FacingRule::Track(..) => None,
        }
    };

    let push = |out: &mut RootTrack, t: f32, s: f32, heading: f32, v: f32, a: f32, phase: Phase| {
        let p = geom.at(s);
        let d = geom.tangent(s);
        out.t.push(t);
        out.x.push(p[0]);
        out.z.push(p[1]);
        out.heading.push(heading);
        out.speed.push(v);
        out.accel.push(a);
        out.arc.push(s);
        out.travel.push(heading_of(d[0], d[1]));
        out.phase.push(phase);
    };

    loop {
        let phase = match mode {
            Mode::Hold => Phase::Hold,
            _ => Phase::Motion,
        };
        push(&mut out, t, s, heading, v, a, phase);
        if let Some(t1) = spec.t1.filter(|_| !stop) {
            if t >= t1 - 1e-6 {
                break;
            }
        }
        if t >= limit_t {
            break;
        }
        // Advance one step.
        let mut dt = FINE_DT;
        if let Some(t1) = spec.t1.filter(|_| !stop) {
            dt = dt.min(t1 - t).max(0.0);
        }
        let p = geom.at(s);
        let mut finished = false;
        match mode {
            Mode::Hold => {
                if t + dt >= hold_until - 1e-6 {
                    mode = if path.pivot {
                        Mode::Pivot
                    } else if start_turn {
                        Mode::TurnStart
                    } else {
                        Mode::Travel
                    };
                }
                if let Some(h) = rule.track_heading(t + dt) {
                    heading = h;
                }
            }
            Mode::TurnStart | Mode::CornerWait(..) => {
                let target = match mode {
                    Mode::CornerWait(_, h) => near(heading, h),
                    _ => near(heading, heading_of(tan0[0], tan0[1])),
                };
                let w = omega(0.0) * dt;
                heading += (target - heading).clamp(-w, w);
                v = 0.0;
                a = 0.0;
                if (target - heading).abs() < TURN_DONE {
                    heading = target;
                    mode = Mode::Travel;
                }
            }
            Mode::Travel => {
                let mut ntau = tau + dt;
                // A corner of a polyline is a stop at which tangent facing turns on the spot.
                let next_corner = geom.corners.get(corner).copied();
                let mut at_corner = None;
                if let Some((sc, _)) = next_corner {
                    let tc = corner_time(&prof, sc);
                    if ntau >= tc {
                        if tangent_facing && spec.turn_in_place {
                            ntau = tc;
                            let d = geom.tangent(sc + 1e-4);
                            at_corner = Some(heading_of(d[0], d[1]));
                        }
                        corner += 1;
                    }
                }
                tau = ntau;
                let (ns, nv, na) = prof.at_time(tau);
                s = ns;
                v = nv;
                a = na;
                let q = geom.at(s);
                let target = facing_target(t + dt, q[0], q[1], s, heading);
                if matches!(rule, FacingRule::Track(..)) {
                    heading = target;
                } else {
                    let w = omega(v) * dt;
                    heading += (target - heading).clamp(-w, w);
                }
                if let Some(h) = at_corner {
                    v = 0.0;
                    a = 0.0;
                    mode = Mode::CornerWait(corner, h);
                } else if tau >= prof.total_time() {
                    s = geom.length;
                    if !stop {
                        finished = true;
                    } else {
                        v = 0.0;
                        a = 0.0;
                        mode = Mode::FinalTurn;
                    }
                }
            }
            Mode::FinalTurn | Mode::Pivot => {
                v = 0.0;
                a = 0.0;
                let done_track = rule.track_end().is_none_or(|end| t + dt >= end);
                if let Some(h) = rule.track_heading(t + dt) {
                    heading = h;
                    if done_track {
                        finished = true;
                    }
                } else {
                    match final_target(t + dt, p[0], p[1], heading) {
                        Some(target) => {
                            let w = omega(0.0) * dt;
                            heading += (target - heading).clamp(-w, w);
                            if (target - heading).abs() < TURN_DONE {
                                heading = target;
                                finished = true;
                            }
                        }
                        None => finished = true,
                    }
                }
                if !stop && mode == Mode::FinalTurn {
                    finished = true;
                }
            }
        }
        t += dt;
        if finished {
            push(&mut out, t, s, heading, v, a, if stop { Phase::Rest } else { Phase::Motion });
            if !stop {
                if let Some(t1) = spec.t1 {
                    // Continue with an explicit span: rest at the end of the path until t1.
                    while t < t1 - 1e-6 {
                        let dt = FINE_DT.min(t1 - t);
                        t += dt;
                        push(&mut out, t, s, heading, 0.0, 0.0, Phase::Motion);
                    }
                }
            }
            break;
        }
        if dt <= 0.0 {
            break;
        }
    }
    // Yaw rate is recorded by the caller from the heading samples.
    Ok(out)
}

/// The travel time at which the profile reaches arc `sc`.
fn corner_time(prof: &Profile, sc: f32) -> f32 {
    let j = prof.s.partition_point(|&x| x < sc - 1e-7);
    prof.t.get(j).copied().unwrap_or_else(|| prof.total_time())
}

/// The outline of a box or disc for exits: the shortest move of `(x, z)` out of the footprint,
/// with `margin` beyond its edge.
pub(crate) fn exit_shape(shape: &Shape, x: f32, z: f32, margin: f32) -> [f32; 2] {
    match shape {
        Shape::Box { center, size, yaw_deg } => {
            let (s, c) = yaw_deg.to_radians().sin_cos();
            let (dx, dz) = (x - center[0], z - center[2]);
            let lx = dx * c - dz * s;
            let lz = dx * s + dz * c;
            let (hx, hz) = (size[0] * 0.5, size[2] * 0.5);
            let ex = hx - lx.abs();
            let ez = hz - lz.abs();
            let (nlx, nlz) =
                if ex <= ez { ((hx + margin) * if lx >= 0.0 { 1.0 } else { -1.0 }, lz) } else { (lx, (hz + margin) * if lz >= 0.0 { 1.0 } else { -1.0 }) };
            // Back to the world: the inverse of the rotation above.
            [center[0] + nlx * c + nlz * s, center[2] - nlx * s + nlz * c]
        }
        Shape::Disc { center, radius, .. } => {
            let (dx, dz) = (x - center[0], z - center[2]);
            let d = dx.hypot(dz);
            let (ux, uz) = if d > 1e-9 { (dx / d, dz / d) } else { (1.0, 0.0) };
            [center[0] + ux * (radius + margin), center[2] + uz * (radius + margin)]
        }
    }
}
