//! Q16.16 fixed-point number used for every simulation-critical quantity.
//!
//! `Fx` arithmetic is integer arithmetic, so it is bit-identical on every
//! platform. It serializes as a JSON number equal to `raw / 65536`; that value
//! is exactly representable in an `f64`, and parsing it back recovers the same
//! raw integer, so the JSON form is both human-readable and lossless.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// Q16.16 signed fixed-point value. Range is about ±32768 with 1/65536 steps.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Fx(pub i32);

const SCALE: i64 = 1 << 16;

fn sat(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

impl Fx {
    pub const ZERO: Fx = Fx(0);
    pub const ONE: Fx = Fx(1 << 16);
    pub const HALF: Fx = Fx(1 << 15);
    pub const MAX: Fx = Fx(i32::MAX);
    pub const MIN: Fx = Fx(i32::MIN);

    pub const fn from_raw(raw: i32) -> Fx {
        Fx(raw)
    }
    pub const fn raw(self) -> i32 {
        self.0
    }
    pub const fn from_int(v: i32) -> Fx {
        Fx(v << 16)
    }
    /// Quantize a float (round to nearest step, saturating). Non-finite input becomes zero.
    pub fn from_f64(v: f64) -> Fx {
        if !v.is_finite() {
            return Fx::ZERO;
        }
        Fx(sat((v * SCALE as f64).round() as i64))
    }
    pub fn from_f32(v: f32) -> Fx {
        Fx::from_f64(v as f64)
    }
    /// `num / den` rounded toward zero. `den == 0` saturates.
    pub fn from_ratio(num: i64, den: i64) -> Fx {
        if den == 0 {
            return if num >= 0 { Fx::MAX } else { Fx::MIN };
        }
        Fx(sat(num.saturating_mul(SCALE) / den))
    }
    pub fn to_f64(self) -> f64 {
        self.0 as f64 / SCALE as f64
    }
    pub fn to_f32(self) -> f32 {
        self.to_f64() as f32
    }
    pub fn abs(self) -> Fx {
        Fx(self.0.saturating_abs())
    }
    pub fn min(self, o: Fx) -> Fx {
        if self <= o {
            self
        } else {
            o
        }
    }
    pub fn max(self, o: Fx) -> Fx {
        if self >= o {
            self
        } else {
            o
        }
    }
    pub fn clamp(self, lo: Fx, hi: Fx) -> Fx {
        if hi < lo {
            return lo;
        }
        self.max(lo).min(hi)
    }
    pub fn clamp01(self) -> Fx {
        self.clamp(Fx::ZERO, Fx::ONE)
    }
    /// `a + (b - a) * t`
    pub fn lerp(a: Fx, b: Fx, t: Fx) -> Fx {
        a + (b - a) * t
    }
    /// Hermite smoothstep of `x` between `e0` and `e1`.
    pub fn smoothstep(e0: Fx, e1: Fx, x: Fx) -> Fx {
        if e1 == e0 {
            return if x >= e1 { Fx::ONE } else { Fx::ZERO };
        }
        let t = ((x - e0) / (e1 - e0)).clamp01();
        t * t * (Fx::from_int(3) - Fx::from_int(2) * t)
    }
    /// Integer square root; negative input gives zero.
    pub fn sqrt(self) -> Fx {
        if self.0 <= 0 {
            return Fx::ZERO;
        }
        let v = (self.0 as u64) << 16;
        let mut x = v;
        let mut y = x.div_ceil(2);
        while y < x {
            x = y;
            y = (x + v / x) / 2;
        }
        Fx(sat(x as i64))
    }
}

impl Add for Fx {
    type Output = Fx;
    fn add(self, o: Fx) -> Fx {
        Fx(self.0.saturating_add(o.0))
    }
}
impl Sub for Fx {
    type Output = Fx;
    fn sub(self, o: Fx) -> Fx {
        Fx(self.0.saturating_sub(o.0))
    }
}
impl Mul for Fx {
    type Output = Fx;
    fn mul(self, o: Fx) -> Fx {
        Fx(sat((self.0 as i64 * o.0 as i64) >> 16))
    }
}
impl Div for Fx {
    type Output = Fx;
    fn div(self, o: Fx) -> Fx {
        if o.0 == 0 {
            return if self.0 >= 0 { Fx::MAX } else { Fx::MIN };
        }
        Fx(sat(((self.0 as i64) << 16) / o.0 as i64))
    }
}
impl Neg for Fx {
    type Output = Fx;
    fn neg(self) -> Fx {
        Fx(self.0.saturating_neg())
    }
}
impl AddAssign for Fx {
    fn add_assign(&mut self, o: Fx) {
        *self = *self + o;
    }
}
impl SubAssign for Fx {
    fn sub_assign(&mut self, o: Fx) {
        *self = *self - o;
    }
}

impl fmt::Debug for Fx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fx({})", self.to_f64())
    }
}
impl fmt::Display for Fx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_f64())
    }
}

impl Serialize for Fx {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // Whole values are written as integers so the canonical text is stable.
        if self.0 % (1 << 16) == 0 {
            s.serialize_i64((self.0 >> 16) as i64)
        } else {
            s.serialize_f64(self.to_f64())
        }
    }
}
impl<'de> Deserialize<'de> for Fx {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Fx, D::Error> {
        let v = f64::deserialize(d)?;
        if !v.is_finite() || !(-32768.0..32768.0).contains(&v) {
            return Err(serde::de::Error::custom(format!("fixed-point value {v} is outside the representable range -32768 <= v < 32768")));
        }
        Ok(Fx::from_f64(v))
    }
}

/// Shorthand constructor used throughout the workspace: `fx(0.25)`.
pub fn fx(v: f64) -> Fx {
    Fx::from_f64(v)
}
