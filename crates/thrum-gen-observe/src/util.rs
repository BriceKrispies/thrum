//! Numeric helpers shared by the analyses: finite differences on a uniform grid, runs with
//! hysteresis, medians and percentiles, planar hulls, correlation and content ids.

use glam::{Vec2, Vec3};
use serde::Serialize;
use thrum_gen_core::content_hash;

/// Central first differences, one-sided at the ends.
pub(crate) fn diff1(p: &[Vec3], h: f32) -> Vec<Vec3> {
    let n = p.len();
    if n < 2 || h <= 0.0 {
        return vec![Vec3::ZERO; n];
    }
    (0..n)
        .map(|i| {
            if i == 0 {
                (p[1] - p[0]) / h
            } else if i == n - 1 {
                (p[n - 1] - p[n - 2]) / h
            } else {
                (p[i + 1] - p[i - 1]) / (2.0 * h)
            }
        })
        .collect()
}

/// Second differences, copied from the neighbour at the ends.
pub(crate) fn diff2(p: &[Vec3], h: f32) -> Vec<Vec3> {
    let n = p.len();
    if n < 3 || h <= 0.0 {
        return vec![Vec3::ZERO; n];
    }
    let mut a: Vec<Vec3> = (0..n).map(|i| if i == 0 || i == n - 1 { Vec3::ZERO } else { (p[i + 1] - 2.0 * p[i] + p[i - 1]) / (h * h) }).collect();
    a[0] = a[1];
    a[n - 1] = a[n - 2];
    a
}

/// Central differences of scalars, one-sided at the ends.
pub(crate) fn diff1_scalar(v: &[f32], h: f32) -> Vec<f32> {
    let p: Vec<Vec3> = v.iter().map(|x| Vec3::new(*x, 0.0, 0.0)).collect();
    diff1(&p, h).iter().map(|d| d.x).collect()
}

/// Second differences of scalars.
pub(crate) fn diff2_scalar(v: &[f32], h: f32) -> Vec<f32> {
    let p: Vec<Vec3> = v.iter().map(|x| Vec3::new(*x, 0.0, 0.0)).collect();
    diff2(&p, h).iter().map(|d| d.x).collect()
}

/// Maximal runs where `speed` is "on" under hysteresis: it turns on above `enter` and off
/// below `leave`. Inclusive sample index ranges.
pub(crate) fn hysteresis_runs(speed: &[f32], enter: f32, leave: f32) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, &s) in speed.iter().enumerate() {
        match start {
            None if s > enter => start = Some(i),
            Some(a) if s < leave => {
                out.push((a, i - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(a) = start {
        out.push((a, speed.len() - 1));
    }
    out
}

/// Maximal runs of samples where `on` holds. Inclusive index ranges.
pub(crate) fn runs(on: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, &b) in on.iter().enumerate() {
        match (start, b) {
            (None, true) => start = Some(i),
            (Some(a), false) => {
                out.push((a, i - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(a) = start {
        out.push((a, on.len() - 1));
    }
    out
}

/// The median of a list (0 for an empty list).
pub(crate) fn median(v: &[f32]) -> f32 {
    let mut s: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return 0.0;
    }
    s.sort_by(f32::total_cmp);
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2]
    } else {
        0.5 * (s[n / 2 - 1] + s[n / 2])
    }
}

/// Percentile by linear interpolation between order statistics, `p` in `0..=1`.
pub(crate) fn percentile(v: &[f32], p: f32) -> f32 {
    let mut s: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return 0.0;
    }
    s.sort_by(f32::total_cmp);
    let x = p.clamp(0.0, 1.0) * (s.len() - 1) as f32;
    let i = x.floor() as usize;
    let j = (i + 1).min(s.len() - 1);
    s[i] + (s[j] - s[i]) * (x - i as f32)
}

/// Pearson correlation of two equal-length series; 0 when either has no variance.
pub(crate) fn pearson(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n < 2 {
        return 0.0;
    }
    let ma = a[..n].iter().sum::<f32>() / n as f32;
    let mb = b[..n].iter().sum::<f32>() / n as f32;
    let (mut sab, mut saa, mut sbb) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let x = (a[i] - ma) as f64;
        let y = (b[i] - mb) as f64;
        sab += x * y;
        saa += x * x;
        sbb += y * y;
    }
    if saa <= 1e-18 || sbb <= 1e-18 {
        return 0.0;
    }
    (sab / (saa.sqrt() * sbb.sqrt())) as f32
}

/// The lag in `0..=max_lag` samples that maximises the correlation of `driver` with `follower`
/// shifted earlier by the lag, and that correlation.
pub(crate) fn best_lag(driver: &[f32], follower: &[f32], max_lag: usize) -> (usize, f32) {
    let n = driver.len().min(follower.len());
    let mut best = (0usize, f32::NEG_INFINITY);
    for k in 0..=max_lag.min(n.saturating_sub(2)) {
        let r = pearson(&driver[..n - k], &follower[k..n]);
        if r > best.1 + 1e-6 {
            best = (k, r);
        }
    }
    if best.1 == f32::NEG_INFINITY {
        (0, 0.0)
    } else {
        best
    }
}

/// Convex hull of planar points, counter-clockwise, without collinear points.
pub(crate) fn convex_hull(points: &[Vec2]) -> Vec<Vec2> {
    let mut p: Vec<Vec2> = points.iter().copied().filter(|q| q.is_finite()).collect();
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    p.dedup_by(|a, b| (*a - *b).length() < 1e-9);
    if p.len() < 3 {
        return p;
    }
    let cross = |o: Vec2, a: Vec2, b: Vec2| (a - o).perp_dot(b - o);
    let mut lower: Vec<Vec2> = Vec::new();
    for &q in &p {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], q) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<Vec2> = Vec::new();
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

fn segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let l2 = ab.length_squared();
    if l2 <= 1e-18 {
        return (p - a).length();
    }
    let u = ((p - a).dot(ab) / l2).clamp(0.0, 1.0);
    (p - (a + ab * u)).length()
}

/// Distance of `p` outside a counter-clockwise convex polygon (0 inside). A polygon of one or
/// two points is a point or a segment. An empty polygon gives infinity.
pub(crate) fn outside_distance(p: Vec2, hull: &[Vec2]) -> f32 {
    match hull.len() {
        0 => f32::INFINITY,
        1 => (p - hull[0]).length(),
        2 => segment_distance(p, hull[0], hull[1]),
        n => {
            let inside = (0..n).all(|i| (hull[(i + 1) % n] - hull[i]).perp_dot(p - hull[i]) >= -1e-9);
            if inside {
                0.0
            } else {
                (0..n).map(|i| segment_distance(p, hull[i], hull[(i + 1) % n])).fold(f32::INFINITY, f32::min)
            }
        }
    }
}

/// The first `digits` hex digits of the canonical content hash of `v`.
pub(crate) fn short_hash<T: Serialize>(v: &T, digits: usize) -> String {
    match content_hash(v) {
        Ok(h) => h.short(digits).to_string(),
        Err(_) => "0".repeat(digits),
    }
}

/// Grid time `from + i * step`, computed in `f64` and rounded to `f32` once.
pub(crate) fn grid_time(from: f32, step: f32, i: usize) -> f32 {
    (from as f64 + i as f64 * step as f64) as f32
}

/// True when `a..=b` lies inside `c..=d` (with a small slack).
pub(crate) fn inside(a: f32, b: f32, c: f32, d: f32) -> bool {
    a >= c - 1e-4 && b <= d + 1e-4
}

/// Length of the overlap of two intervals.
pub(crate) fn overlap(a: f32, b: f32, c: f32, d: f32) -> f32 {
    (b.min(d) - a.max(c)).max(0.0)
}

/// Round half away from zero to 3 decimals, for names.
pub(crate) fn fmt3(v: f32) -> String {
    format!("{:.3}", v)
}
