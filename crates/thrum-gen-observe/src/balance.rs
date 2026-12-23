//! Balance and flight: the centre of mass against the weighted support region, flight
//! intervals and the ballistic check of the centre of mass in flight.
//!
//! Contact weights come from the effective weights of the `plant` constraints on each support
//! and, where nothing is declared, from measured ground contact (clearance within
//! `rest_clearance`): a foot standing on the ground supports the body whether or not a plant
//! declares it, and only a body with no support weight at all is in flight.

use crate::constants::*;
use crate::sample::{SampleSet, TrailFrame, Which};
use crate::util::{convex_hull, outside_distance, runs};
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};
use thrum_gen_core::Result;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlightCheck {
    pub from_s: f32,
    pub to_s: f32,
    /// Expected vertical acceleration, m/s^2 (`-GRAVITY / hang^2`).
    pub expected: f32,
    pub hang: f32,
    /// RMS relative deviation of the measured vertical acceleration from `expected`.
    pub deviation: f32,
    /// Time of the largest deviation.
    pub worst_t: f32,
    pub samples: usize,
    /// The leap source whose flight this is.
    pub leap: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BalanceReport {
    pub t: Vec<f32>,
    pub supports: Vec<String>,
    /// Contact weight per sample and support.
    pub weights: Vec<Vec<f32>>,
    /// World centre of mass.
    pub com: Vec<[f32; 3]>,
    /// Distance of the ground projection outside the support region, metres (0 inside; 0 in
    /// flight).
    pub outside_m: Vec<f32>,
    /// Intervals with no support weight.
    pub flights: Vec<[f32; 2]>,
    pub flight_checks: Vec<FlightCheck>,
}

/// Per grid sample and support, the contact weight.
pub fn support_weights(set: &SampleSet, which: Which, th: &Thresholds) -> Result<(Vec<String>, Vec<Vec<f32>>)> {
    let art = set.compiled().articulation();
    let decl = set.declarations();
    let scene = &set.performance().scene;
    let l = set.reference_length();
    let rest = th.get(REST_CLEARANCE) * l;
    let supports: Vec<String> = art.supports.iter().map(|s| s.effector.clone()).collect();
    let t = set.times_of(which);
    let mut w = vec![vec![0.0f32; supports.len()]; t.len()];
    let data = set.data(which);
    for (k, eff) in supports.iter().enumerate() {
        let p = set.positions(which, eff, &TrailFrame::World {})?;
        let id = set.compiled().effector_id(eff);
        for (i, &ti) in t.iter().enumerate() {
            let stance = id.is_some_and(|id| data[i].frame.contacts.iter().any(|k| k.effector == id && k.state == thrum_gen_perform::ContactPhase::Planted));
            let planted: f32 = decl.constraints.iter().filter(|c| c.kind == "plant" && c.effectors.contains(eff)).map(|c| c.effective(ti)).sum();
            let ground = if p[i].y - scene.height(p[i].x, p[i].z) <= rest { 1.0 } else { 0.0 };
            w[i][k] = planted.clamp(0.0, 1.0).max(ground).max(if stance { 1.0 } else { 0.0 });
        }
    }
    Ok((supports, w))
}

/// Balance over the set's grid.
pub fn balance(set: &SampleSet, th: &Thresholds) -> Result<BalanceReport> {
    let t = set.times_of(Which::Grid);
    let (supports, weights) = support_weights(set, Which::Grid, th)?;
    let com = set.positions(Which::Grid, "com", &TrailFrame::World {})?;
    let pts: Vec<Vec<Vec3>> = supports.iter().map(|s| set.positions(Which::Grid, s, &TrailFrame::World {})).collect::<Result<_>>()?;
    let mut outside = vec![0.0f32; t.len()];
    // During a travelling source the centre of mass may lead the supports along the travel by
    // up to `v * BALANCE_LOOKAHEAD_S`: the distance is taken from the nearest point of that lead.
    let windows: Vec<(f32, f32)> = set.compiled().plans().filter_map(|p| Some((p.root.first()?.t, p.root.last()?.t))).collect();
    let root = set.positions(Which::Grid, "root", &TrailFrame::World {})?;
    let rv = crate::util::diff1(&root, set.step);
    let look = th.get(BALANCE_LOOKAHEAD_S);
    let mut flying = vec![false; t.len()];
    for i in 0..t.len() {
        let total: f32 = weights[i].iter().sum();
        if total <= 0.0 {
            flying[i] = true;
            continue;
        }
        let m: Vec3 = (0..supports.len()).map(|k| pts[k][i] * weights[i][k]).fold(Vec3::ZERO, |a, b| a + b) / total;
        let pulled: Vec<Vec2> = (0..supports.len())
            .filter(|&k| weights[i][k] > 0.0)
            .map(|k| {
                let w = weights[i][k];
                let q = m * (1.0 - w) + pts[k][i] * w;
                Vec2::new(q.x, q.z)
            })
            .collect();
        let hull = convex_hull(&pulled);
        let c = Vec2::new(com[i].x, com[i].z);
        let travelling = windows.iter().any(|(a, b)| t[i] >= a - 1e-6 && t[i] <= b + 1e-6);
        outside[i] = if travelling {
            let lead = Vec2::new(rv[i].x, rv[i].z) * look;
            (0..=8).map(|k| outside_distance(c - lead * (k as f32 / 8.0), &hull)).fold(f32::INFINITY, f32::min)
        } else {
            outside_distance(c, &hull)
        };
    }
    let min_run = th.samples(MIN_RUN);
    let flights: Vec<(usize, usize)> = runs(&flying).into_iter().filter(|(a, b)| b - a + 1 >= min_run).collect();
    let g = th.get(GRAVITY);
    let fmin = th.get(FLIGHT_MIN_DURATION);
    let h = set.step;
    let mut flight_checks = Vec::new();
    for &(a, b) in &flights {
        if t[b] - t[a] < fmin - 1e-6 {
            continue;
        }
        let leap = set.declarations().leaps.iter().find(|lp| t[a] >= lp.takeoff - 0.1 && t[b] <= lp.landing + 0.1);
        let hang = leap.map_or(1.0f32, |lp| lp.hang.max(1e-3));
        let expected = -g / (hang * hang);
        let lo = a + 2;
        let hi = b.saturating_sub(2);
        if hi <= lo {
            continue;
        }
        let mut sum = 0.0f32;
        let mut count = 0usize;
        let mut worst = (0.0f32, t[lo]);
        for i in lo..=hi {
            if i == 0 || i + 1 >= com.len() {
                continue;
            }
            let ay = (com[i + 1].y - 2.0 * com[i].y + com[i - 1].y) / (h * h);
            let d = ay - expected;
            sum += d * d;
            count += 1;
            if d.abs() > worst.0 {
                worst = (d.abs(), t[i]);
            }
        }
        if count == 0 {
            continue;
        }
        let deviation = (sum / count as f32).sqrt() / expected.abs().max(1e-6);
        flight_checks.push(FlightCheck {
            from_s: t[a],
            to_s: t[b],
            expected,
            hang,
            deviation,
            worst_t: worst.1,
            samples: count,
            leap: leap.map(|lp| lp.id.clone()),
        });
    }
    let flights_s: Vec<[f32; 2]> = flights.iter().map(|&(a, b)| [t[a], t[b]]).collect();
    Ok(BalanceReport { t, supports, weights, com: com.iter().map(|c| c.to_array()).collect(), outside_m: outside, flights: flights_s, flight_checks })
}
