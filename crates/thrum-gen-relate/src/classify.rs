//! Classification (docs/performance-graph.md section 2.1): how far a measured state is from each
//! posture's region, with hysteresis and a total order.

use crate::context::RelateContext;
use crate::measure::Measured;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_graph::{Posture, SupportState};

/// Hysteresis margins (section 2.1).
const M_HEIGHT: f32 = 0.03;
const M_FORE_AFT: f32 = 0.03;
const M_ANGLE: f32 = 3.0;
const M_REACH: f32 = 0.03;
const M_SPEED: f32 = 0.1;
const M_YAW: f32 = 5.0;
const M_TOL: f32 = 0.02;
/// Bands are inclusive within this much, so a realised state on a band edge is inside it.
const BAND_EPS: f32 = 0.004;

/// What the previous call decided: which postures were inside, which supports were planted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClassifyMemory {
    pub inside: BTreeMap<String, bool>,
    pub planted: BTreeMap<String, bool>,
}

impl ClassifyMemory {
    pub fn new() -> ClassifyMemory {
        ClassifyMemory::default()
    }
    pub fn planted(&self, support: &str) -> bool {
        self.planted.get(support).copied().unwrap_or(false)
    }
    pub fn was_inside(&self, posture: &str) -> Option<bool> {
        self.inside.get(posture).copied()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostureMatch {
    pub posture: String,
    pub inside: bool,
    pub distance: f32,
    pub pose_distance: f32,
    /// Which bands are missed, with by how much.
    pub misses: Vec<String>,
}

fn outside(v: f32, band: [f32; 2], slack: f32) -> f32 {
    ((band[0] - slack - v).max(v - (band[1] + slack)) - BAND_EPS).max(0.0)
}

fn quantise(x: f32) -> i64 {
    (x * 1e4).round() as i64
}

/// The max-normalised distance between the measured control state and a posture's pose over the
/// channels the posture names.
pub fn pose_distance(ctx: &RelateContext, measured: &Measured, posture: &Posture) -> f32 {
    let mut worst = 0.0f32;
    for (k, want) in &posture.pose {
        let Some((_, comp)) = ctx.art.channel(k) else { continue };
        let have = measured.control.get(k).copied().unwrap_or(comp.neutral);
        let span = comp.max - comp.min;
        let span = if span.is_finite() && span > 1e-6 && span < 1e6 { span } else { 1.0 };
        worst = worst.max(((have - want) / span).abs());
    }
    worst
}

/// Distance and verdict of one posture. `slack_sign` is the hysteresis: `1` widens every band edge
/// by its margin (a posture that was inside is left only past the margin), `0` is the plain band
/// (a posture that was outside is entered at the band itself).
pub fn match_posture(ctx: &RelateContext, measured: &Measured, posture: &Posture, slack_sign: f32) -> PostureMatch {
    let resolved = ctx.resolved_posture(&posture.id).cloned().unwrap_or_else(|| ctx.resolve_other(posture));
    let mut distance = 0.0f32;
    let mut inside = true;
    let mut misses: Vec<String> = Vec::new();
    let mut miss = |what: String, d: f32, weight: f32, hard: bool, distance: &mut f32, inside: &mut bool| {
        *distance += d * weight;
        if hard {
            *inside = false;
            misses.push(what);
        }
    };

    // Body.
    let b = &posture.body;
    let sl = |m: f32| slack_sign * m;
    let d = outside(measured.body_height, b.height, sl(M_HEIGHT));
    miss(format!("body height {:.2} outside [{}, {}]", measured.body_height, b.height[0], b.height[1]), d / 1.0, 1.0, d > 0.0, &mut distance, &mut inside);
    let d = outside(measured.fore_aft_len, b.fore_aft_len, sl(M_FORE_AFT));
    miss(
        format!("fore-aft {:.2} L outside [{}, {}]", measured.fore_aft_len, b.fore_aft_len[0], b.fore_aft_len[1]),
        d / 0.25,
        1.0,
        d > 0.0,
        &mut distance,
        &mut inside,
    );
    let d = outside(measured.pitch_deg, b.pitch_deg, sl(M_ANGLE));
    miss(format!("pitch {:.1} deg outside [{}, {}]", measured.pitch_deg, b.pitch_deg[0], b.pitch_deg[1]), d / 30.0, 1.0, d > 0.0, &mut distance, &mut inside);
    let d = outside(measured.roll_deg, b.roll_deg, sl(M_ANGLE));
    miss(format!("roll {:.1} deg outside [{}, {}]", measured.roll_deg, b.roll_deg[0], b.roll_deg[1]), d / 30.0, 1.0, d > 0.0, &mut distance, &mut inside);

    // Motion.
    let m = &posture.motion;
    let d = outside(measured.speed, m.speed, sl(M_SPEED));
    miss(format!("speed {:.2} L/s outside [{}, {}]", measured.speed, m.speed[0], m.speed[1]), d / 0.5, 1.0, d > 0.0, &mut distance, &mut inside);
    let d = outside(measured.yaw_rate_deg, m.yaw_rate_deg, sl(M_YAW));
    miss(
        format!("yaw rate {:.0} deg/s outside [{}, {}]", measured.yaw_rate_deg, m.yaw_rate_deg[0], m.yaw_rate_deg[1]),
        d / 90.0,
        1.0,
        d > 0.0,
        &mut distance,
        &mut inside,
    );

    // Supports counted in their states.
    for (bi, band) in posture.supports.iter().enumerate() {
        let n = resolved.support_bands[bi].iter().filter(|&&s| measured.supports.get(s).is_some_and(|r| r.state == band.state)).count() as f32;
        let (lo, hi) = (band.count[0] as f32, band.count[1] as f32);
        let d = (lo - n).max(n - hi).max(0.0);
        miss(
            format!("{} of `{}` are {:?}, wanted {}..{}", n as u32, band.select, band.state, band.count[0], band.count[1]),
            d,
            0.25,
            d > 0.0,
            &mut distance,
            &mut inside,
        );
    }

    // Required rests.
    for r in posture.rests.iter().filter(|r| r.required) {
        let Some(reading) = measured.rest(&r.id) else {
            miss(format!("rest {} is not on this body", r.id), 1.0, 0.25, true, &mut distance, &mut inside);
            continue;
        };
        let tol = r.tolerance_len + slack_sign * M_TOL.min(0.5 * r.tolerance_len);
        let bad = reading.clearance_len > tol || reading.clearance_len < -tol;
        miss(format!("rest {} clearance {:.3} L, tolerance {:.3}", r.id, reading.clearance_len, r.tolerance_len), 1.0, 0.25, bad, &mut distance, &mut inside);
    }

    // Reach.
    for (bi, band) in posture.reach.iter().enumerate() {
        let mut worst = 0.0f32;
        for &s in &resolved.reach[bi] {
            if let Some(r) = measured.supports.get(s) {
                worst = worst.max(outside(r.reach_ratio, band.ratio, sl(M_REACH)));
            }
        }
        miss(
            format!("reach of `{}` is {:.2} outside [{}, {}]", band.select, worst, band.ratio[0], band.ratio[1]),
            worst / 0.5,
            0.25,
            worst > 0.0,
            &mut distance,
            &mut inside,
        );
    }

    // Placement of touching supports.
    for (bi, band) in posture.placement.iter().enumerate() {
        for &s in &resolved.placement[bi] {
            let Some(r) = measured.supports.get(s) else { continue };
            if !matches!(r.state, SupportState::Planted | SupportState::Resting) {
                continue;
            }
            let d = outside(r.fore_aft_len, band.fore_aft_len, sl(M_TOL)).max(outside(r.lateral_len, band.lateral_len, sl(M_TOL)));
            miss(format!("{} is {:.2} L outside its placement band", r.support, d), d / 0.25, 0.25, d > 0.0, &mut distance, &mut inside);
        }
    }

    PostureMatch { posture: posture.id.clone(), inside, distance, pose_distance: pose_distance(ctx, measured, posture), misses }
}

/// Classify a measurement against every posture of the graph, best first, and update the memory.
pub fn classify(ctx: &RelateContext, measured: &Measured, memory: &mut ClassifyMemory) -> Vec<PostureMatch> {
    let mut out: Vec<PostureMatch> = ctx
        .graph
        .postures
        .iter()
        .map(|p| {
            let slack = match memory.was_inside(&p.id) {
                Some(true) => 1.0,
                Some(false) => 0.0,
                None => 0.0,
            };
            match_posture(ctx, measured, p, slack)
        })
        .collect();
    out.sort_by(|a, b| {
        b.inside
            .cmp(&a.inside)
            .then(quantise(a.distance).cmp(&quantise(b.distance)))
            .then(quantise(a.pose_distance).cmp(&quantise(b.pose_distance)))
            .then(a.posture.cmp(&b.posture))
    });
    for m in &out {
        memory.inside.insert(m.posture.clone(), m.inside);
    }
    for s in &measured.supports {
        memory.planted.insert(s.support.clone(), s.state == SupportState::Planted);
    }
    out
}

/// The same without memory: the plain measurement.
pub fn classify_plain(ctx: &RelateContext, measured: &Measured) -> Vec<PostureMatch> {
    classify(ctx, measured, &mut ClassifyMemory::new())
}
