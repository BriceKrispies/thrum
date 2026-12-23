//! Tracks, keys and interpolation (docs/motion-ir.md section 6.2), with the one implementation
//! of track sampling (docs/motion-evaluation.md section 3).
//!
//! Sampling works on resolved key times: [`Track::key_times`] resolves them against a
//! [`Timeline`], and [`Track::sample`] is a pure function of the keys, those times and `t`.

use crate::time::{Ease, TimeRef, Timeline};
use serde::{Deserialize, Serialize};
use thrum_gen_core::{OntogenError, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Extrapolate {
    /// The end value.
    #[default]
    Hold,
    /// Repeat the keyed span.
    Cycle,
    /// Continue the end segment's slope.
    Linear,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub keys: Vec<Key>,
    #[serde(default)]
    pub extrapolate: Extrapolate,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub at: TimeRef,
    pub value: f32,
    /// How the curve leaves this key toward the next.
    pub interp: Interp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Interp {
    /// Hold this value until the next key.
    Step {},
    Linear {},
    /// Shaped progress between the two key values.
    Ease {
        ease: Ease,
    },
    /// Catmull-Rom through the neighbours; tension 0 smooth .. 1 tight.
    Spline {
        tension: f32,
    },
    /// Explicit slopes leaving this key (`out`) and arriving at the next (`in`).
    Hermite {
        out: Tangent,
        #[serde(rename = "in")]
        in_: Tangent,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Tangent {
    /// The Catmull-Rom slope from the neighbouring keys.
    Auto {},
    /// Zero slope.
    Flat {},
    /// Channel units per second.
    Slope { value: f32 },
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

impl Track {
    /// A track holding `value` everywhere: one key at the start of `beat`.
    pub fn constant(beat: &str, value: f32) -> Track {
        Track { keys: vec![Key { at: TimeRef::new(beat, 0.0), value, interp: Interp::Step {} }], extrapolate: Extrapolate::Hold }
    }

    /// The keys' resolved times. They must not decrease (`motion.track`).
    pub fn key_times(&self, timeline: &Timeline) -> Result<Vec<f32>> {
        let mut times = Vec::with_capacity(self.keys.len());
        for k in &self.keys {
            let t = timeline.seconds(&k.at)?;
            if times.last().is_some_and(|&p: &f32| t < p) {
                return Err(OntogenError::new("motion.track", format!("a key at {t} s precedes the key before it")).subject(k.at.beat.as_str()));
            }
            times.push(t);
        }
        Ok(times)
    }

    /// Sample at `t` given the keys' resolved times (same length as `keys`, non-decreasing).
    /// Exact at every key; an empty track samples as 0.
    pub fn sample(&self, times: &[f32], t: f32) -> f32 {
        let n = self.keys.len().min(times.len());
        if n == 0 {
            return 0.0;
        }
        if n == 1 {
            return self.keys[0].value;
        }
        let (t0, tn) = (times[0], times[n - 1]);
        if t < t0 || t > tn {
            match self.extrapolate {
                Extrapolate::Hold => return if t < t0 { self.keys[0].value } else { self.keys[n - 1].value },
                Extrapolate::Cycle => {
                    let period = tn - t0;
                    if period <= 0.0 {
                        return if t < t0 { self.keys[0].value } else { self.keys[n - 1].value };
                    }
                    let local = t0 + (t - t0).rem_euclid(period);
                    return self.interior(times, n, local);
                }
                Extrapolate::Linear => {
                    return if t < t0 {
                        self.keys[0].value + self.secant(times, 0) * (t - t0)
                    } else {
                        self.keys[n - 1].value + self.secant(times, n - 2) * (t - tn)
                    };
                }
            }
        }
        self.interior(times, n, t)
    }

    /// Sample at `t` after resolving the key times against `timeline`.
    pub fn sample_on(&self, timeline: &Timeline, t: f32) -> Result<f32> {
        let times = self.key_times(timeline)?;
        Ok(self.sample(&times, t))
    }

    /// The slope of segment `i` used for linear extrapolation: the chord, or 0 after a step.
    fn secant(&self, times: &[f32], i: usize) -> f32 {
        let (a, b) = (&self.keys[i], &self.keys[i + 1]);
        let dt = times[i + 1] - times[i];
        if matches!(a.interp, Interp::Step {}) || dt <= 0.0 {
            0.0
        } else {
            (b.value - a.value) / dt
        }
    }

    /// The Catmull-Rom slope at key `k`; a missing neighbour at either end of the track makes the
    /// end slope zero.
    fn catmull_slope(&self, times: &[f32], n: usize, k: usize) -> f32 {
        if k == 0 || k + 1 >= n {
            return 0.0;
        }
        let dt = times[k + 1] - times[k - 1];
        if dt <= 0.0 {
            return 0.0;
        }
        (self.keys[k + 1].value - self.keys[k - 1].value) / dt
    }

    fn tangent(&self, tangent: &Tangent, times: &[f32], n: usize, k: usize) -> f32 {
        match tangent {
            Tangent::Auto {} => self.catmull_slope(times, n, k),
            Tangent::Flat {} => 0.0,
            Tangent::Slope { value } => *value,
        }
    }

    fn interior(&self, times: &[f32], n: usize, t: f32) -> f32 {
        let after = times[..n].partition_point(|&x| x <= t);
        if after == 0 {
            return self.keys[0].value;
        }
        let i = after - 1;
        if times[i] == t || i + 1 >= n {
            return self.keys[i].value;
        }
        let (a, b) = (&self.keys[i], &self.keys[i + 1]);
        let (ta, tb) = (times[i], times[i + 1]);
        let dt = tb - ta;
        if dt <= 0.0 {
            return b.value;
        }
        let u = (t - ta) / dt;
        let (va, vb) = (a.value, b.value);
        match &a.interp {
            Interp::Step {} => va,
            Interp::Linear {} => va * (1.0 - u) + vb * u,
            Interp::Ease { ease } => {
                let s = ease.apply(u);
                va * (1.0 - s) + vb * s
            }
            Interp::Spline { tension } => {
                if va == vb {
                    va
                } else {
                    let ma = (1.0 - tension) * self.catmull_slope(times, n, i);
                    let mb = (1.0 - tension) * self.catmull_slope(times, n, i + 1);
                    hermite(va, vb, ma, mb, dt, u)
                }
            }
            Interp::Hermite { out, in_ } => {
                let ma = self.tangent(out, times, n, i);
                let mb = self.tangent(in_, times, n, i + 1);
                hermite(va, vb, ma, mb, dt, u)
            }
        }
    }
}
