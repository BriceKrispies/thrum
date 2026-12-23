//! Measures of an observed body (docs/motion-evaluation.md section 6.6): the support polygon and
//! the centre of mass's margin inside it, contact loads, slip and drift, clearance and reach. Pure
//! functions over [`Observed`]; analysis and synthesis use the same definitions.

use crate::observe::{Observed, SupportObserved};
use crate::types::ContactPhase;
use serde::{Deserialize, Serialize};
use thrum_gen_motion::Scene;

fn cross(o: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// The convex hull of ground points `(x, z)`, counter-clockwise (fewer than three points are
/// returned as given, deduplicated).
pub fn support_polygon(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut p: Vec<[f32; 2]> = points.iter().copied().filter(|q| q[0].is_finite() && q[1].is_finite()).collect();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    p.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-9);
    if p.len() < 3 {
        return p;
    }
    let mut lower: Vec<[f32; 2]> = Vec::new();
    for &q in &p {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], q) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<[f32; 2]> = Vec::new();
    for &q in p.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], q) <= 0.0 {
            upper.pop();
        }
        upper.push(q);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn segment_closest(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dz * dz;
    if l2 <= 0.0 {
        return a;
    }
    let s = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dz) / l2).clamp(0.0, 1.0);
    [a[0] + dx * s, a[1] + dz * s]
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// The point of a polygon (or segment, or point) nearest to `p`; `p` itself when inside.
pub fn closest_in(p: [f32; 2], polygon: &[[f32; 2]]) -> [f32; 2] {
    match polygon.len() {
        0 => p,
        1 => polygon[0],
        2 => segment_closest(p, polygon[0], polygon[1]),
        n => {
            if (0..n).all(|i| cross(polygon[i], polygon[(i + 1) % n], p) >= -1e-9) {
                return p;
            }
            (0..n).map(|i| segment_closest(p, polygon[i], polygon[(i + 1) % n])).min_by(|a, b| dist(p, *a).total_cmp(&dist(p, *b))).unwrap_or(p)
        }
    }
}

/// Signed distance of `com` from the polygon's boundary: positive inside, negative outside,
/// metres. A segment or a point has no inside: the margin is minus the distance to it.
pub fn com_margin(com: [f32; 2], polygon: &[[f32; 2]]) -> f32 {
    let n = polygon.len();
    if n < 3 {
        return -dist(com, closest_in(com, polygon));
    }
    let inside = (0..n).all(|i| cross(polygon[i], polygon[(i + 1) % n], com) >= -1e-9);
    let edge = (0..n).map(|i| dist(com, segment_closest(com, polygon[i], polygon[(i + 1) % n]))).fold(f32::INFINITY, f32::min);
    if inside {
        edge
    } else {
        -edge
    }
}

/// Fixed number of passes of the active-set solve.
const LOAD_PASSES: usize = 8;

/// The share of the weight on each contact: the minimum-norm non-negative weights summing to 1
/// whose weighted mean of the contacts is the centre of mass's ground point (projected into the
/// support polygon first when it lies outside). Barycentric for three contacts; a fixed-pass
/// active set otherwise. Deterministic.
pub fn contact_loads(com: [f32; 2], contacts: &[[f32; 2]]) -> Vec<f32> {
    let n = contacts.len();
    match n {
        0 => return Vec::new(),
        1 => return vec![1.0],
        _ => {}
    }
    let target = closest_in(com, &support_polygon(contacts));
    let mut active = vec![true; n];
    let mut w = vec![0.0f32; n];
    for _ in 0..LOAD_PASSES {
        let idx: Vec<usize> = (0..n).filter(|&i| active[i]).collect();
        let sol = min_norm(&idx.iter().map(|&i| contacts[i]).collect::<Vec<_>>(), target);
        w.iter_mut().for_each(|x| *x = 0.0);
        for (k, &i) in idx.iter().enumerate() {
            w[i] = sol[k];
        }
        // Drop the most negative weight and solve again.
        match idx.iter().copied().filter(|&i| w[i] < -1e-7).min_by(|&a, &b| w[a].total_cmp(&w[b])) {
            Some(i) if idx.len() > 1 => active[i] = false,
            _ => break,
        }
    }
    w.iter_mut().for_each(|x| *x = x.max(0.0));
    let total: f32 = w.iter().sum();
    if total > 0.0 {
        w.iter_mut().for_each(|x| *x /= total);
    } else {
        // The target is at a contact or on a segment the solve could not split: nearest contact.
        let i = (0..n).min_by(|&a, &b| dist(contacts[a], target).total_cmp(&dist(contacts[b], target))).unwrap_or(0);
        w[i] = 1.0;
    }
    w
}

/// Minimum-norm `w` with `sum w = 1` and `sum w p = target` (unconstrained in sign): `w = A^T
/// (A A^T)^-1 b`, `A` rows the x and z coordinates and ones. Points on one line fall back to the
/// segment split.
fn min_norm(p: &[[f32; 2]], target: [f32; 2]) -> Vec<f32> {
    let n = p.len();
    if n == 1 {
        return vec![1.0];
    }
    let a: Vec<[f64; 3]> = p.iter().map(|q| [q[0] as f64, q[1] as f64, 1.0]).collect();
    let mut m = [[0.0f64; 3]; 3];
    for row in &a {
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += row[i] * row[j];
            }
        }
    }
    let b = [target[0] as f64, target[1] as f64, 1.0];
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-14 {
        // Collinear: split along the two extreme points.
        let (i, j) = extreme_pair(p);
        let s = segment_param(target, p[i], p[j]);
        let mut w = vec![0.0; n];
        w[i] = 1.0 - s;
        w[j] += s;
        return w;
    }
    let inv = invert3(&m, det);
    let y = [0, 1, 2].map(|i| inv[i][0] * b[0] + inv[i][1] * b[1] + inv[i][2] * b[2]);
    a.iter().map(|row| (row[0] * y[0] + row[1] * y[1] + row[2] * y[2]) as f32).collect()
}

fn extreme_pair(p: &[[f32; 2]]) -> (usize, usize) {
    let mut best = (0, 0, -1.0f32);
    for i in 0..p.len() {
        for j in i + 1..p.len() {
            let d = dist(p[i], p[j]);
            if d > best.2 {
                best = (i, j, d);
            }
        }
    }
    (best.0, best.1)
}

fn segment_param(t: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dz * dz;
    if l2 <= 0.0 {
        0.0
    } else {
        (((t[0] - a[0]) * dx + (t[1] - a[1]) * dz) / l2).clamp(0.0, 1.0)
    }
}

fn invert3(m: &[[f64; 3]; 3], det: f64) -> [[f64; 3]; 3] {
    let c = |r0: usize, c0: usize, r1: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    [
        [c(1, 1, 2, 2) / det, -c(0, 1, 2, 2) / det, c(0, 1, 1, 2) / det],
        [-c(1, 0, 2, 2) / det, c(0, 0, 2, 2) / det, -c(0, 0, 1, 2) / det],
        [c(1, 0, 2, 1) / det, -c(0, 0, 2, 1) / det, c(0, 0, 1, 1) / det],
    ]
}

/// Horizontal speed and drift of one contact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactMotion {
    /// Horizontal speed between the two observations, m/s.
    pub slip: f32,
    /// Horizontal distance from the anchor (the plant point or where the stance began), metres.
    pub drift: f32,
}

/// Slip from two positions `dt` apart and drift from an anchor.
pub fn contact_motion(prev: [f32; 3], now: [f32; 3], anchor: Option<[f32; 3]>, dt: f32) -> ContactMotion {
    let h = |a: [f32; 3], b: [f32; 3]| (a[0] - b[0]).hypot(a[2] - b[2]);
    ContactMotion { slip: if dt > 0.0 { h(now, prev) / dt } else { 0.0 }, drift: anchor.map_or(0.0, |a| h(now, a)) }
}

/// Height of a contact point above the ground under it, metres (negative: penetration).
pub fn clearance(contact: [f32; 3], scene: &Scene) -> f32 {
    contact[1] - scene.height(contact[0], contact[2])
}

/// How far a limb is stretched: attachment-to-contact distance over the limb's full reach, with
/// the shortest and longest ratios it can take.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReachRatio {
    pub ratio: f32,
    pub min: f32,
    pub max: f32,
}

pub fn reach_ratio(s: &SupportObserved) -> ReachRatio {
    let len = s.reach_max.max(1e-6);
    let d = ((s.contact[0] - s.attach[0]).powi(2) + (s.contact[1] - s.attach[1]).powi(2) + (s.contact[2] - s.attach[2]).powi(2)).sqrt();
    ReachRatio { ratio: d / len, min: s.reach_min / len, max: 1.0 }
}

/// Balance of an observed body over its load-bearing contacts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Balance {
    /// The supports that bear weight, in observed order.
    pub supports: Vec<String>,
    pub polygon: Vec<[f32; 2]>,
    /// The centre of mass's ground point.
    pub com: [f32; 2],
    /// Positive inside the polygon, metres.
    pub margin: f32,
    /// Share of the weight per bearing support (sums to 1).
    pub loads: Vec<f32>,
}

/// The balance over planted, weight-bearing supports, plus `rests` (other ground contacts that
/// bear weight, `(x, z)`); `None` without a centre of mass or any bearing contact.
pub fn balance(observed: &Observed, rests: &[[f32; 2]]) -> Option<Balance> {
    let com = observed.com?;
    let bearing: Vec<&SupportObserved> = observed.supports.iter().filter(|s| s.state == ContactPhase::Planted && !s.resting).collect();
    let mut points: Vec<[f32; 2]> = bearing.iter().map(|s| [s.contact[0], s.contact[2]]).collect();
    points.extend_from_slice(rests);
    if points.is_empty() {
        return None;
    }
    let polygon = support_polygon(&points);
    let c = [com[0], com[2]];
    let mut loads = contact_loads(c, &points);
    loads.truncate(bearing.len());
    Some(Balance { supports: bearing.iter().map(|s| s.effector.clone()).collect(), margin: com_margin(c, &polygon), polygon, com: c, loads })
}

/// Per support: slip and drift between two observations `dt` apart (drift from the plant target
/// when planted), clearance and reach.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportMeasure {
    pub effector: String,
    pub motion: ContactMotion,
    pub clearance: f32,
    pub reach: ReachRatio,
}

pub fn supports(prev: &Observed, now: &Observed, dt: f32, scene: &Scene) -> Vec<SupportMeasure> {
    now.supports
        .iter()
        .map(|s| {
            let before = prev.supports.iter().find(|p| p.effector == s.effector).map_or(s.contact, |p| p.contact);
            SupportMeasure {
                effector: s.effector.clone(),
                motion: contact_motion(before, s.contact, s.target, dt),
                clearance: clearance(s.contact, scene),
                reach: reach_ratio(s),
            }
        })
        .collect()
}
