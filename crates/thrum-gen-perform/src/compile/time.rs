//! Compiled time: the style field with per-beat overrides cross-faded across boundaries
//! (docs/motion-ir.md section 4.4) and compiled tracks with resolved key times
//! (docs/motion-evaluation.md section 3).

use crate::types::OriginId;
use thrum_gen_motion::{Ease, Extrapolate, Performance, Tangent, Timeline, STYLE_KEYS};

/// Number of fixed style keys.
pub(crate) const NK: usize = 20;

pub(crate) const AMPLITUDE: usize = 0;
pub(crate) const AMPLITUDE_SECONDARY: usize = 1;
pub(crate) const SNAP: usize = 3;
pub(crate) const ANTICIPATION: usize = 4;
pub(crate) const OVERSHOOT: usize = 5;
pub(crate) const SETTLE: usize = 6;
pub(crate) const OVERLAP: usize = 7;
pub(crate) const WEIGHT: usize = 8;
pub(crate) const ENERGY: usize = 9;
pub(crate) const POSTURE: usize = 10;
pub(crate) const HEAD_CARRIAGE: usize = 11;
pub(crate) const TAIL_CARRIAGE: usize = 12;
pub(crate) const EAR_SET: usize = 13;
pub(crate) const HESITATION: usize = 14;
pub(crate) const ASYMMETRY: usize = 15;
pub(crate) const GAZE_STEADY: usize = 16;
pub(crate) const BLINK_RATE: usize = 17;

/// Index of a fixed style key (`tempo.<beat>` keys have none).
pub(crate) fn key_index(name: &str) -> Option<usize> {
    STYLE_KEYS.iter().take(NK).position(|k| k.key == name)
}

/// A set of style keys that take their neutral values.
pub(crate) fn exempt_mask(keys: &[String]) -> u32 {
    keys.iter().filter_map(|k| key_index(k)).fold(0u32, |m, i| m | (1 << i))
}

/// Style values at one time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StyleAt {
    pub values: [f32; NK],
    pub neutral: [f32; NK],
}

impl StyleAt {
    /// The value of key `k`, or its neutral when `exempt` holds it.
    pub fn get(&self, k: usize, exempt: u32) -> f32 {
        if exempt & (1 << k) != 0 {
            self.neutral[k]
        } else {
            self.values[k]
        }
    }
}

/// The performance style over time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StyleField {
    /// Start and duration of every beat.
    beats: Vec<(f32, f32)>,
    /// Style values inside each beat.
    values: Vec<[f32; NK]>,
    neutral: [f32; NK],
}

impl StyleField {
    /// The style of `perf` on `timeline`; with `on = false`, the neutral style.
    pub fn new(perf: &Performance, timeline: &Timeline, on: bool) -> StyleField {
        let mut neutral = [0.0f32; NK];
        for (i, k) in STYLE_KEYS.iter().take(NK).enumerate() {
            neutral[i] = k.neutral;
        }
        let mut global = neutral;
        if on {
            for (i, k) in STYLE_KEYS.iter().take(NK).enumerate() {
                global[i] = perf.style.value(k.key);
            }
        }
        let mut beats = Vec::new();
        let mut values = Vec::new();
        for (b, rb) in perf.timing.beats.iter().zip(&timeline.beats) {
            let mut v = global;
            if on {
                for (key, value) in &b.style {
                    if let Some(i) = key_index(key) {
                        v[i] = *value;
                    }
                }
            }
            beats.push((rb.start, rb.duration));
            values.push(v);
        }
        StyleField { beats, values, neutral }
    }

    /// The style at `t`: the containing beat's values, cross-faded linearly over
    /// `[b - h_A, b + h_B]` around each boundary `b`.
    pub fn at(&self, t: f32) -> StyleAt {
        let n = self.beats.len();
        if n == 0 {
            return StyleAt { values: self.neutral, neutral: self.neutral };
        }
        let i = self.beats.iter().rposition(|(s, _)| *s <= t).unwrap_or(0);
        let mut out = self.values[i];
        // Boundary at the end of beat i.
        if i + 1 < n {
            let (s, d) = self.beats[i];
            let b = s + d;
            let ha = (0.5 * d).min(0.1);
            let hb = (0.5 * self.beats[i + 1].1).min(0.1);
            if t >= b - ha && ha + hb > 0.0 {
                let u = ((t - (b - ha)) / (ha + hb)).clamp(0.0, 1.0);
                for (k, o) in out.iter_mut().enumerate() {
                    *o = self.values[i][k] * (1.0 - u) + self.values[i + 1][k] * u;
                }
                return StyleAt { values: out, neutral: self.neutral };
            }
        }
        // Boundary at the start of beat i.
        if i > 0 {
            let (s, d) = self.beats[i];
            let hb = (0.5 * d).min(0.1);
            let ha = (0.5 * self.beats[i - 1].1).min(0.1);
            if t <= s + hb && ha + hb > 0.0 {
                let u = ((t - (s - ha)) / (ha + hb)).clamp(0.0, 1.0);
                for (k, o) in out.iter_mut().enumerate() {
                    *o = self.values[i - 1][k] * (1.0 - u) + self.values[i][k] * u;
                }
            }
        }
        StyleAt { values: out, neutral: self.neutral }
    }

    /// The value of key `k` when it is the same in every beat that `[a, b]` (widened by the
    /// cross-fade half-width) touches.
    pub fn constant_over(&self, k: usize, a: f32, b: f32, exempt: u32) -> Option<f32> {
        if exempt & (1 << k) != 0 {
            return Some(self.neutral[k]);
        }
        let mut found: Option<f32> = None;
        for (i, (s, d)) in self.beats.iter().enumerate() {
            if s + d < a - 0.1 || *s > b + 0.1 {
                continue;
            }
            let v = self.values[i][k];
            match found {
                None => found = Some(v),
                Some(f) if f != v => return None,
                _ => {}
            }
        }
        Some(found.unwrap_or(self.neutral[k]))
    }
}

/// Interpolation of a compiled key toward the next.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CInterp {
    Step,
    Linear,
    /// `snap` is the exponent `2^(-s)` on the ease input (1 = no snap).
    Ease {
        ease: Ease,
        snap: f32,
    },
    Spline {
        tension: f32,
    },
    Hermite {
        out: Tangent,
        in_: Tangent,
    },
}

impl CInterp {
    pub fn of(i: &thrum_gen_motion::Interp, snap: f32) -> CInterp {
        use thrum_gen_motion::Interp;
        match i {
            Interp::Step {} => CInterp::Step,
            Interp::Linear {} => CInterp::Linear,
            Interp::Ease { ease } => {
                let snappable = matches!(ease, Ease::Smooth {} | Ease::In { .. } | Ease::Out { .. } | Ease::InOut { .. });
                let exp = if snappable && snap != 0.0 { 2f32.powf(-snap) } else { 1.0 };
                CInterp::Ease { ease: ease.clone(), snap: exp }
            }
            Interp::Spline { tension } => CInterp::Spline { tension: *tension },
            Interp::Hermite { out, in_ } => CInterp::Hermite { out: out.clone(), in_: in_.clone() },
        }
    }

    fn ease(ease: &Ease, snap: f32, u: f32) -> f32 {
        if snap != 1.0 && u > 0.0 && u < 1.0 {
            ease.apply(u.powf(snap))
        } else {
            ease.apply(u)
        }
    }

    /// The `0..1` progress of a segment at `u`, for goal tracks and other interpolations that
    /// are not channel values: step holds, linear and eases shape; splines and Hermite
    /// segments progress linearly.
    pub fn progress(&self, u: f32) -> f32 {
        match self {
            CInterp::Step => 0.0,
            CInterp::Ease { ease, snap } => CInterp::ease(ease, *snap, u),
            _ => u.clamp(0.0, 1.0),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CKey {
    pub t: f32,
    pub v: f32,
    pub interp: CInterp,
    pub origin: OriginId,
    /// Index into the compiled performance's pose-key table, or [`NO_INFO`].
    pub info: u32,
}

/// A key that is no pose key.
pub(crate) const NO_INFO: u32 = u32::MAX;

/// A pose key: its id, role and the id of the key its role relates to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeyInfo {
    pub id: String,
    pub role: thrum_gen_motion::PoseRole,
    pub related: Option<String>,
}

/// A track with resolved key times, sampled by the formulas of docs/motion-evaluation.md
/// section 3 (the same as `thrum_gen_motion::Track::sample`, plus the style snap on eases).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CTrack {
    pub keys: Vec<CKey>,
    pub extrapolate: Extrapolate,
}

fn hermite(va: f32, vb: f32, ma: f32, mb: f32, dt: f32, u: f32) -> f32 {
    let u2 = u * u;
    let u3 = u2 * u;
    let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
    let h10 = u3 - 2.0 * u2 + u;
    let h01 = -2.0 * u3 + 3.0 * u2;
    let h11 = u3 - u2;
    h00 * va + h10 * dt * ma + h01 * vb + h11 * dt * mb
}

impl CTrack {
    pub fn sample(&self, t: f32) -> f32 {
        let n = self.keys.len();
        if n == 0 {
            return 0.0;
        }
        if n == 1 {
            return self.keys[0].v;
        }
        let (t0, tn) = (self.keys[0].t, self.keys[n - 1].t);
        if t < t0 || t > tn {
            match self.extrapolate {
                Extrapolate::Hold => return if t < t0 { self.keys[0].v } else { self.keys[n - 1].v },
                Extrapolate::Cycle => {
                    let period = tn - t0;
                    if period <= 0.0 {
                        return if t < t0 { self.keys[0].v } else { self.keys[n - 1].v };
                    }
                    return self.interior(t0 + (t - t0).rem_euclid(period));
                }
                Extrapolate::Linear => {
                    return if t < t0 { self.keys[0].v + self.secant(0) * (t - t0) } else { self.keys[n - 1].v + self.secant(n - 2) * (t - tn) };
                }
            }
        }
        self.interior(t)
    }

    fn secant(&self, i: usize) -> f32 {
        let (a, b) = (&self.keys[i], &self.keys[i + 1]);
        let dt = b.t - a.t;
        if matches!(a.interp, CInterp::Step) || dt <= 0.0 {
            0.0
        } else {
            (b.v - a.v) / dt
        }
    }

    fn catmull(&self, k: usize) -> f32 {
        let n = self.keys.len();
        if k == 0 || k + 1 >= n {
            return 0.0;
        }
        let dt = self.keys[k + 1].t - self.keys[k - 1].t;
        if dt <= 0.0 {
            return 0.0;
        }
        (self.keys[k + 1].v - self.keys[k - 1].v) / dt
    }

    fn tangent(&self, tangent: &Tangent, k: usize) -> f32 {
        match tangent {
            Tangent::Auto {} => self.catmull(k),
            Tangent::Flat {} => 0.0,
            Tangent::Slope { value } => *value,
        }
    }

    /// The keys on either side of `t` (`None` beyond the ends).
    pub fn bracket(&self, t: f32) -> (Option<usize>, Option<usize>) {
        let after = self.keys.partition_point(|k| k.t <= t);
        let before = after.checked_sub(1);
        (before, (after < self.keys.len()).then_some(after))
    }

    fn interior(&self, t: f32) -> f32 {
        let n = self.keys.len();
        let after = self.keys.partition_point(|k| k.t <= t);
        if after == 0 {
            return self.keys[0].v;
        }
        let i = after - 1;
        if self.keys[i].t == t || i + 1 >= n {
            return self.keys[i].v;
        }
        let (a, b) = (&self.keys[i], &self.keys[i + 1]);
        let dt = b.t - a.t;
        if dt <= 0.0 {
            return b.v;
        }
        let u = (t - a.t) / dt;
        let (va, vb) = (a.v, b.v);
        match &a.interp {
            CInterp::Step => va,
            CInterp::Linear => va * (1.0 - u) + vb * u,
            CInterp::Ease { ease, snap } => {
                let s = CInterp::ease(ease, *snap, u);
                va * (1.0 - s) + vb * s
            }
            CInterp::Spline { tension } => {
                if va == vb {
                    va
                } else {
                    let ma = (1.0 - tension) * self.catmull(i);
                    let mb = (1.0 - tension) * self.catmull(i + 1);
                    hermite(va, vb, ma, mb, dt, u)
                }
            }
            CInterp::Hermite { out, in_ } => {
                let ma = self.tangent(out, i);
                let mb = self.tangent(in_, i + 1);
                hermite(va, vb, ma, mb, dt, u)
            }
        }
    }
}

/// A track of an authored `Track` with its key times resolved.
pub(crate) fn compile_track(track: &thrum_gen_motion::Track, times: &[f32], origin: OriginId) -> CTrack {
    CTrack {
        keys: track.keys.iter().zip(times).map(|(k, &t)| CKey { t, v: k.value, interp: CInterp::of(&k.interp, 0.0), origin, info: NO_INFO }).collect(),
        extrapolate: track.extrapolate,
    }
}
