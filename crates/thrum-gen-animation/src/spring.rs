//! Damped-spring secondary motion.
//!
//! A chain of second-order lags: each stage follows the previous one (the first follows a
//! drive signal) with its own natural frequency and damping. The chain is integrated at a
//! fixed step from rest over two periods of the (periodic) drive; the second period is the
//! answer, and the last 10% of it is blended so that it joins the first exactly. The result
//! is a deterministic, exactly periodic function of time.

use crate::channels::smooth01;

/// Nominal integration step, seconds. The step actually used divides the period evenly.
const STEP: f32 = 1.0 / 120.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Stage {
    /// Natural angular frequency, rad/s.
    pub omega: f32,
    /// Damping ratio.
    pub zeta: f32,
}

/// State of each stage at time `t`. `drive` must be periodic in `period`.
pub(crate) fn chain(drive: &dyn Fn(f32) -> f32, stages: &[Stage], period: f32, t: f32) -> Vec<f32> {
    let k = stages.len();
    if k == 0 {
        return Vec::new();
    }
    let period = if period.is_finite() && period > 0.05 { period } else { 0.05 };
    let n = ((period / STEP).ceil() as usize).clamp(8, 4000);
    let dt = period / n as f32;
    let mut x = vec![0.0f32; k];
    let mut v = vec![0.0f32; k];
    // States at steps n..=2n.
    let mut second: Vec<Vec<f32>> = Vec::with_capacity(n + 1);
    for step in 0..2 * n {
        let input = drive(step as f32 * dt);
        for s in 0..k {
            let target = if s == 0 { input } else { x[s - 1] };
            let st = stages[s];
            let a = st.omega * st.omega * (target - x[s]) - 2.0 * st.zeta * st.omega * v[s];
            v[s] += a * dt;
            x[s] += v[s] * dt;
        }
        if step + 1 >= n {
            second.push(x.clone());
        }
    }
    let first = second[0].clone();
    let last = second[n].clone();
    let corrected = |i: usize, s: usize| -> f32 {
        let w = smooth01((i as f32 / n as f32 - 0.9) / 0.1);
        second[i][s] - (last[s] - first[s]) * w
    };
    let tm = (t / period - (t / period).floor()) * period;
    let pos = tm / dt;
    let i0 = (pos.floor() as usize).min(n - 1);
    let f = pos - i0 as f32;
    (0..k).map(|s| corrected(i0, s) * (1.0 - f) + corrected(i0 + 1, s) * f).collect()
}
