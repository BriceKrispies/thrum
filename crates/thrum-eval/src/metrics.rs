//! Motion metrics computed from the per-tick motor diagnostics.
use serde::{Deserialize, Serialize};
use thrum_core::def::IntentKind;
use thrum_core::intent::MotorIntent;
use thrum_motor::motor::MotorDiag;
use thrum_sim::DT;

/// A tick whose largest joint acceleration exceeds this (rad/s^2) counts as a sudden
/// change of pose velocity.
pub const DISCONTINUITY_ACCEL: f32 = 2500.0;

/// Idle repetition is only reported once this many idle ticks (12 s) were collected.
const MIN_IDLE_TICKS: usize = 720;
/// Autocorrelation lags: 0.5 s to 6 s in steps of 0.1 s, in ticks.
const LAG_MIN: usize = 30;
const LAG_MAX: usize = 360;
const LAG_STEP: usize = 6;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MotionMetrics {
    pub ticks: u64,
    // contact quality
    pub foot_slide_max: f32,
    pub foot_slide_mean: f32,
    pub penetration_max: f32,
    pub unreached_fraction: f32,
    // joints
    pub limit_excess_max: f32,
    pub limit_excess_mean: f32,
    pub joint_speed_max: f32,
    pub joint_speed_p99: f32,
    pub joint_accel_max: f32,
    pub joint_accel_p99: f32,
    pub discontinuities: u32,
    // balance and body
    pub balance_margin_min: f32,
    pub unbalanced_fraction: f32,
    pub body_accel_max: f32,
    pub body_accel_mean: f32,
    pub body_jerk_max: f32,
    pub com_path_length: f32,
    pub net_displacement: f32,
    pub wasted_motion: f32,
    // idle quality
    pub idle_ticks: u64,
    pub idle_com_speed_rms: f32,
    pub idle_repetition: f32,
    pub blinks_per_minute: f32,
    pub steps: u32,
    pub ear_flicks: u32,
    pub gaze_error_mean: Option<f32>,
    pub speed_max: f32,
    pub speed_mean: f32,
    // locomotion against what was asked and against the motion-capture reference (WG-4964)
    /// Mean of |speed - wanted| / wanted over the ticks that want to move faster than 0.3 m/s.
    #[serde(default)]
    pub speed_error_mean: f32,
    /// Mean of |measured stride period / the gait's period - 1| over strides in reference gaits.
    #[serde(default)]
    pub stride_period_error: f32,
    /// Coefficient of variation of the measured stride periods in reference gaits.
    #[serde(default)]
    pub stride_period_cv: f32,
    /// Mean of |measured / reference - 1| for the hips' rise and fall and for the trunk's pitch
    /// range, per stride, in reference gaits.
    #[serde(default)]
    pub bounce_error: f32,
    #[serde(default)]
    pub pitch_error: f32,
    /// Share of planted-foot ticks whose sole hangs above the ground by more than 5% of the leg.
    #[serde(default)]
    pub hanging_fraction: f32,
    /// Ticks in which the body itself touched the ground.
    #[serde(default)]
    pub body_contact_ticks: u32,
    /// Animated ticks whose motion the planted feet could not produce: the share of checked
    /// ticks short by more than a quarter of the weight (or of the weight times a leg length in
    /// torque), and the mean shortfall in body weights (WG-4964).
    #[serde(default)]
    pub plausibility_violation_fraction: f32,
    #[serde(default)]
    pub plausibility_short_mean: f32,
}

const NAMES: [&str; 38] = [
    "ticks",
    "foot_slide_max",
    "foot_slide_mean",
    "penetration_max",
    "unreached_fraction",
    "limit_excess_max",
    "limit_excess_mean",
    "joint_speed_max",
    "joint_speed_p99",
    "joint_accel_max",
    "joint_accel_p99",
    "discontinuities",
    "balance_margin_min",
    "unbalanced_fraction",
    "body_accel_max",
    "body_accel_mean",
    "body_jerk_max",
    "com_path_length",
    "net_displacement",
    "wasted_motion",
    "idle_ticks",
    "idle_com_speed_rms",
    "idle_repetition",
    "blinks_per_minute",
    "steps",
    "ear_flicks",
    "gaze_error_mean",
    "speed_max",
    "speed_mean",
    "speed_error_mean",
    "stride_period_error",
    "stride_period_cv",
    "bounce_error",
    "pitch_error",
    "hanging_fraction",
    "body_contact_ticks",
    "plausibility_violation_fraction",
    "plausibility_short_mean",
];

impl MotionMetrics {
    /// Every metric name accepted by [`MotionMetrics::get`].
    pub fn names() -> &'static [&'static str] {
        &NAMES
    }

    /// A metric by name. `None` for an unknown name or a metric that was not measured
    /// (`gaze_error_mean` without a gaze target).
    pub fn get(&self, name: &str) -> Option<f32> {
        Some(match name {
            "ticks" => self.ticks as f32,
            "foot_slide_max" => self.foot_slide_max,
            "foot_slide_mean" => self.foot_slide_mean,
            "penetration_max" => self.penetration_max,
            "unreached_fraction" => self.unreached_fraction,
            "limit_excess_max" => self.limit_excess_max,
            "limit_excess_mean" => self.limit_excess_mean,
            "joint_speed_max" => self.joint_speed_max,
            "joint_speed_p99" => self.joint_speed_p99,
            "joint_accel_max" => self.joint_accel_max,
            "joint_accel_p99" => self.joint_accel_p99,
            "discontinuities" => self.discontinuities as f32,
            "balance_margin_min" => self.balance_margin_min,
            "unbalanced_fraction" => self.unbalanced_fraction,
            "body_accel_max" => self.body_accel_max,
            "body_accel_mean" => self.body_accel_mean,
            "body_jerk_max" => self.body_jerk_max,
            "com_path_length" => self.com_path_length,
            "net_displacement" => self.net_displacement,
            "wasted_motion" => self.wasted_motion,
            "idle_ticks" => self.idle_ticks as f32,
            "idle_com_speed_rms" => self.idle_com_speed_rms,
            "idle_repetition" => self.idle_repetition,
            "blinks_per_minute" => self.blinks_per_minute,
            "steps" => self.steps as f32,
            "ear_flicks" => self.ear_flicks as f32,
            "gaze_error_mean" => return self.gaze_error_mean,
            "speed_max" => self.speed_max,
            "speed_mean" => self.speed_mean,
            "speed_error_mean" => self.speed_error_mean,
            "stride_period_error" => self.stride_period_error,
            "stride_period_cv" => self.stride_period_cv,
            "bounce_error" => self.bounce_error,
            "pitch_error" => self.pitch_error,
            "hanging_fraction" => self.hanging_fraction,
            "body_contact_ticks" => self.body_contact_ticks as f32,
            "plausibility_violation_fraction" => self.plausibility_violation_fraction,
            "plausibility_short_mean" => self.plausibility_short_mean,
            _ => return None,
        })
    }
}

/// Collects one creature's diagnostics, one [`push`](MetricsAccumulator::push) per tick.
#[derive(Clone, Debug, Default)]
pub struct MetricsAccumulator {
    ticks: u64,
    slide_max: f32,
    slide_sum: f64,
    slide_n: u64,
    pen_max: f32,
    contacts: u64,
    unreached: u64,
    limit_max: f32,
    limit_sum: f64,
    joint_speeds: Vec<f32>,
    joint_accels: Vec<f32>,
    discontinuities: u32,
    margin_min: Option<f32>,
    unbalanced: u64,
    body_accel_max: f32,
    body_accel_sum: f64,
    prev_body_accel: Option<f32>,
    jerk_max: f32,
    path: f32,
    first_com: Option<[f32; 2]>,
    last_com: [f32; 2],
    prev_com: Option<[f32; 3]>,
    idle_ticks: u64,
    idle_speed_sq: f64,
    idle_speed_n: u64,
    sway_x: Vec<f32>,
    sway_h: Vec<f32>,
    blinks: u32,
    steps: u32,
    ear_flicks: u32,
    gaze_sum: f64,
    gaze_n: u64,
    speed_max: f32,
    speed_sum: f64,
    speed_err_sum: f64,
    speed_err_n: u64,
    /// Per leg: whether it was planted last tick and the tick of its last touch-down.
    planted_prev: Vec<bool>,
    last_touch: Vec<Option<u64>>,
    /// Measured and expected stride periods, in reference gaits.
    periods: Vec<(f32, f32)>,
    /// The stride being measured (between touch-downs of the first leg): hip height and pitch
    /// extremes, and the reference's expected ranges summed over its ticks.
    stride: Option<StrideAcc>,
    bounce_err: Vec<f32>,
    pitch_err: Vec<f32>,
    planted_ticks: u64,
    hanging_ticks: u64,
    body_contact: u32,
    checked: u64,
    implausible: u64,
    short_sum: f64,
}

#[derive(Clone, Debug)]
struct StrideAcc {
    hip_lo: f32,
    hip_hi: f32,
    pitch_lo: f32,
    pitch_hi: f32,
    ref_bounce: f32,
    ref_pitch: f32,
    n: u32,
    all_reference: bool,
}

impl StrideAcc {
    fn new() -> Self {
        StrideAcc { hip_lo: f32::MAX, hip_hi: f32::MIN, pitch_lo: f32::MAX, pitch_hi: f32::MIN, ref_bounce: 0.0, ref_pitch: 0.0, n: 0, all_reference: true }
    }
}

fn finite(x: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

impl MetricsAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, diag: &MotorDiag, intent: &MotorIntent) {
        self.ticks += 1;

        // contacts
        if diag.contacts.is_empty() {
            self.slide_max = self.slide_max.max(finite(diag.foot_slide));
        }
        let mut pen = finite(diag.penetration);
        for c in &diag.contacts {
            self.contacts += 1;
            if !c.reached {
                self.unreached += 1;
            }
            pen = pen.max(finite(c.penetration));
            if c.planted {
                let s = finite(c.slide);
                self.slide_max = self.slide_max.max(s);
                self.slide_sum += s as f64;
                self.slide_n += 1;
            }
        }
        self.pen_max = self.pen_max.max(pen);

        // joints
        let le = finite(diag.limit_excess);
        self.limit_max = self.limit_max.max(le);
        self.limit_sum += le as f64;
        let js = finite(diag.max_joint_speed);
        let ja = finite(diag.max_joint_accel);
        self.joint_speeds.push(js);
        self.joint_accels.push(ja);
        if ja > DISCONTINUITY_ACCEL {
            self.discontinuities += 1;
        }

        // balance and body
        let m = finite(diag.balance_margin);
        self.margin_min = Some(self.margin_min.map_or(m, |v| v.min(m)));
        if m < 0.0 {
            self.unbalanced += 1;
        }
        let ba = finite(diag.body_accel);
        self.body_accel_max = self.body_accel_max.max(ba);
        self.body_accel_sum += ba as f64;
        if let Some(p) = self.prev_body_accel {
            self.jerk_max = self.jerk_max.max((ba - p).abs() / DT);
        }
        self.prev_body_accel = Some(ba);

        let com = [finite(diag.com.x), finite(diag.com.y), finite(diag.com.z)];
        let flat = [com[0], com[2]];
        if self.first_com.is_none() {
            self.first_com = Some(flat);
        }
        if let Some(p) = self.prev_com {
            let (dx, dz) = (com[0] - p[0], com[2] - p[2]);
            self.path += (dx * dx + dz * dz).sqrt();
        }
        self.last_com = flat;

        // idle quality
        let kind_idle = matches!(intent.kind, IntentKind::Idle | IntentKind::Observe | IntentKind::Rest);
        if kind_idle && diag.speed_frac < 0.05 {
            self.idle_ticks += 1;
            if let Some(p) = self.prev_com {
                let d = ((com[0] - p[0]).powi(2) + (com[1] - p[1]).powi(2) + (com[2] - p[2]).powi(2)).sqrt() / DT;
                self.idle_speed_sq += (d * d) as f64;
                self.idle_speed_n += 1;
            }
            self.sway_x.push(com[0]);
            self.sway_h.push(finite(diag.body_height));
        }
        self.prev_com = Some(com);

        for e in &diag.events {
            if e.starts_with("blink") {
                self.blinks += 1;
            } else if e.starts_with("step:") || e.starts_with("settle_step:") {
                self.steps += 1;
            } else if e.starts_with("ear_flick") {
                self.ear_flicks += 1;
            }
        }
        if intent.focus.is_some() && intent.attention > 0.6 {
            if let Some(g) = diag.gaze_error {
                self.gaze_sum += finite(g) as f64;
                self.gaze_n += 1;
            }
        }
        let sp = finite(diag.speed);
        self.speed_max = self.speed_max.max(sp);
        self.speed_sum += sp as f64;
        self.push_gait(diag);
    }

    /// The locomotion measures: speed against the wanted speed, and in reference gaits the
    /// stride period, the hips' rise and fall and the trunk's pitch against the reference.
    fn push_gait(&mut self, diag: &MotorDiag) {
        let want = finite(diag.want_speed);
        if want > 0.3 {
            self.speed_err_sum += ((finite(diag.speed) - want).abs() / want) as f64;
            self.speed_err_n += 1;
        }
        if diag.body_contact {
            self.body_contact += 1;
        }
        if let Some(pl) = &diag.plausibility {
            let w_l = diag.leg_length.max(1e-3);
            let torque_bw = pl.short_torque / (pl.need_force.length().max(1.0) * w_l);
            self.checked += 1;
            self.short_sum += finite(pl.short_force_bw) as f64;
            if pl.short_force_bw > 0.25 || torque_bw > 0.25 {
                self.implausible += 1;
            }
        }
        let leg = diag.leg_length.max(1e-3);
        let n = diag.contacts.len();
        if self.planted_prev.len() != n {
            self.planted_prev = vec![false; n];
            self.last_touch = vec![None; n];
        }
        let in_ref = diag.reference > 0.5;
        if let Some(st) = self.stride.as_mut() {
            st.hip_lo = st.hip_lo.min(diag.hip_height);
            st.hip_hi = st.hip_hi.max(diag.hip_height);
            st.pitch_lo = st.pitch_lo.min(diag.trunk_pitch);
            st.pitch_hi = st.pitch_hi.max(diag.trunk_pitch);
            st.ref_bounce += diag.ref_bounce;
            st.ref_pitch += diag.ref_pitch;
            st.n += 1;
            st.all_reference &= in_ref;
        }
        for (i, c) in diag.contacts.iter().enumerate() {
            if c.planted {
                self.planted_ticks += 1;
                if c.clearance > 0.05 * leg {
                    self.hanging_ticks += 1;
                }
            }
            let touch = c.planted && !self.planted_prev[i];
            if touch {
                if let Some(t0) = self.last_touch[i] {
                    let measured = (self.ticks - t0) as f32 * DT;
                    if in_ref && diag.period > 0.0 && measured < 3.0 * diag.period {
                        self.periods.push((measured, diag.period));
                    }
                }
                self.last_touch[i] = Some(self.ticks);
                if i == 0 {
                    if let Some(st) = self.stride.take() {
                        if st.all_reference && st.n > 3 {
                            let (rb, rp) = (st.ref_bounce / st.n as f32, st.ref_pitch / st.n as f32);
                            if rb > 1e-4 {
                                self.bounce_err.push(((st.hip_hi - st.hip_lo) / rb - 1.0).abs());
                            }
                            if rp > 1e-4 {
                                self.pitch_err.push(((st.pitch_hi - st.pitch_lo) / rp - 1.0).abs());
                            }
                        }
                    }
                    self.stride = Some(StrideAcc::new());
                }
            }
            self.planted_prev[i] = c.planted;
        }
    }

    pub fn finish(&self) -> MotionMetrics {
        let mean = |sum: f64, count: u64| if count == 0 { 0.0 } else { (sum / count as f64) as f32 };
        let mut speeds = self.joint_speeds.clone();
        let mut accels = self.joint_accels.clone();
        let net = {
            let f = self.first_com.unwrap_or([0.0, 0.0]);
            ((self.last_com[0] - f[0]).powi(2) + (self.last_com[1] - f[1]).powi(2)).sqrt()
        };
        let wasted = if self.path < 0.05 { 0.0 } else { (self.path / net.max(0.05) - 1.0).max(0.0) };
        let repetition = if self.sway_x.len() >= MIN_IDLE_TICKS { idle_repetition(&self.sway_x).max(idle_repetition(&self.sway_h)) } else { 0.0 };
        let minutes = self.ticks as f64 * DT as f64 / 60.0;
        MotionMetrics {
            ticks: self.ticks,
            foot_slide_max: self.slide_max,
            foot_slide_mean: mean(self.slide_sum, self.slide_n),
            penetration_max: self.pen_max,
            unreached_fraction: if self.contacts == 0 { 0.0 } else { self.unreached as f32 / self.contacts as f32 },
            limit_excess_max: self.limit_max,
            limit_excess_mean: mean(self.limit_sum, self.ticks),
            joint_speed_max: speeds.iter().copied().fold(0.0, f32::max),
            joint_speed_p99: percentile(&mut speeds, 0.99),
            joint_accel_max: accels.iter().copied().fold(0.0, f32::max),
            joint_accel_p99: percentile(&mut accels, 0.99),
            discontinuities: self.discontinuities,
            balance_margin_min: self.margin_min.unwrap_or(0.0),
            unbalanced_fraction: if self.ticks == 0 { 0.0 } else { self.unbalanced as f32 / self.ticks as f32 },
            body_accel_max: self.body_accel_max,
            body_accel_mean: mean(self.body_accel_sum, self.ticks),
            body_jerk_max: self.jerk_max,
            com_path_length: self.path,
            net_displacement: net,
            wasted_motion: wasted,
            idle_ticks: self.idle_ticks,
            idle_com_speed_rms: if self.idle_speed_n == 0 { 0.0 } else { (self.idle_speed_sq / self.idle_speed_n as f64).sqrt() as f32 },
            idle_repetition: repetition,
            blinks_per_minute: if minutes > 0.0 { (self.blinks as f64 / minutes) as f32 } else { 0.0 },
            steps: self.steps,
            ear_flicks: self.ear_flicks,
            gaze_error_mean: if self.gaze_n == 0 { None } else { Some((self.gaze_sum / self.gaze_n as f64) as f32) },
            speed_max: self.speed_max,
            speed_mean: mean(self.speed_sum, self.ticks),
            speed_error_mean: mean(self.speed_err_sum, self.speed_err_n),
            stride_period_error: if self.periods.is_empty() {
                0.0
            } else {
                self.periods.iter().map(|(m, e)| (m / e - 1.0).abs()).sum::<f32>() / self.periods.len() as f32
            },
            stride_period_cv: {
                let v: Vec<f32> = self.periods.iter().map(|(m, e)| m / e).collect();
                if v.len() < 2 {
                    0.0
                } else {
                    let mu = v.iter().sum::<f32>() / v.len() as f32;
                    (v.iter().map(|x| (x - mu).powi(2)).sum::<f32>() / v.len() as f32).sqrt() / mu.max(1e-6)
                }
            },
            bounce_error: if self.bounce_err.is_empty() { 0.0 } else { self.bounce_err.iter().sum::<f32>() / self.bounce_err.len() as f32 },
            pitch_error: if self.pitch_err.is_empty() { 0.0 } else { self.pitch_err.iter().sum::<f32>() / self.pitch_err.len() as f32 },
            hanging_fraction: if self.planted_ticks == 0 { 0.0 } else { self.hanging_ticks as f32 / self.planted_ticks as f32 },
            body_contact_ticks: self.body_contact,
            plausibility_violation_fraction: if self.checked == 0 { 0.0 } else { self.implausible as f32 / self.checked as f32 },
            plausibility_short_mean: mean(self.short_sum, self.checked),
        }
    }
}

/// The value below which a fraction `q` of the samples fall (sorted, nearest rank).
fn percentile(v: &mut [f32], q: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let rank = ((q * v.len() as f32).ceil() as usize).clamp(1, v.len());
    v[rank - 1]
}

/// Peak Pearson autocorrelation of the linearly detrended signal over the lag range.
fn idle_repetition(signal: &[f32]) -> f32 {
    let n = signal.len();
    if n < MIN_IDLE_TICKS {
        return 0.0;
    }
    // Remove a least-squares line.
    let nf = n as f64;
    let (mut sx, mut sy, mut sxx, mut sxy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (i, &y) in signal.iter().enumerate() {
        let x = i as f64;
        sx += x;
        sy += y as f64;
        sxx += x * x;
        sxy += x * y as f64;
    }
    let denom = nf * sxx - sx * sx;
    let slope = if denom.abs() < 1e-12 { 0.0 } else { (nf * sxy - sx * sy) / denom };
    let icpt = (sy - slope * sx) / nf;
    let d: Vec<f64> = signal.iter().enumerate().map(|(i, &y)| y as f64 - (icpt + slope * i as f64)).collect();

    let mut best = 0.0f64;
    let mut lag = LAG_MIN;
    while lag <= LAG_MAX && lag + 2 < n {
        let m = n - lag;
        let (a, b) = (&d[..m], &d[lag..]);
        let ma = a.iter().sum::<f64>() / m as f64;
        let mb = b.iter().sum::<f64>() / m as f64;
        let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
        for (&p, &q) in a.iter().zip(b.iter()) {
            let (x, y) = (p - ma, q - mb);
            cov += x * y;
            va += x * x;
            vb += y * y;
        }
        if va > 1e-18 && vb > 1e-18 {
            best = best.max(cov / (va * vb).sqrt());
        }
        lag += LAG_STEP;
    }
    best.clamp(0.0, 1.0) as f32
}
