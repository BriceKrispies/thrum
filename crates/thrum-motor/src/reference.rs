//! Reference gait cycles from real dog motion capture (WG-4959).
//!
//! Hand-written rules time a fast gait and shape the body's motion through it badly: measured
//! against a real dog at the same Froude number, they gave half the stride period and a tenth of
//! the trunk's pitch and bounce. The cycles in `data/reference_gaits.json` are averaged from the
//! steady strides of a dog's motion capture (see `data/README.md` for the source and its CC BY-NC
//! 4.0 licence), normalised by leg length and phase, so any quadruped can take them on by
//! dynamic similarity: at the same Froude number, times scale with `sqrt(L)` and lengths with `L`.
//!
//! Each cycle gives the stride period, each foot's duty factor and touch-down phase, and curves
//! through the stride (hip-height bounce, trunk pitch, spine flexion, head and tail), all about
//! their means. Between the cycles' Froude numbers the values are blended; outside, the nearest
//! cycle holds.
use serde::Deserialize;
use std::f32::consts::TAU;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Deserialize)]
struct Slots {
    #[serde(rename = "LF")]
    lf: f32,
    #[serde(rename = "RF")]
    rf: f32,
    #[serde(rename = "LH")]
    lh: f32,
    #[serde(rename = "RH")]
    rh: f32,
}

impl Slots {
    /// The value of a foot slot in the gait module's order (LF, RF, LH, RH).
    fn get(&self, slot: usize) -> f32 {
        match slot {
            0 => self.lf,
            1 => self.rf,
            2 => self.lh,
            _ => self.rh,
        }
    }
}

/// One averaged stride cycle.
#[derive(Clone, Debug, Deserialize)]
pub struct Cycle {
    pub name: String,
    pub froude: f32,
    pub period_s: f32,
    duty: Slots,
    touchdown: Slots,
    pub hip_height_l: f32,
    bounce_l: Vec<f32>,
    pitch: Vec<f32>,
    flex: Vec<f32>,
    head: Vec<f32>,
    tail: Vec<f32>,
}

/// A curve through the stride.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    /// Hip height about its mean, in leg lengths.
    Bounce,
    /// Trunk pitch about its mean (rad, positive raises the nose).
    Pitch,
    /// Spine flexion about its mean: the chest against the pelvis, relative to the trunk (rad,
    /// positive raises the chest end).
    Flex,
    /// Head pitch relative to the trunk, about its mean (rad).
    Head,
    /// Tail pitch relative to the trunk, about its mean (rad).
    Tail,
}

impl Cycle {
    fn curve(&self, c: Curve) -> &[f32] {
        match c {
            Curve::Bounce => &self.bounce_l,
            Curve::Pitch => &self.pitch,
            Curve::Flex => &self.flex,
            Curve::Head => &self.head,
            Curve::Tail => &self.tail,
        }
    }

    /// The curve at `phase` cycles after the right hind touch-down, interpolated on the circle.
    fn at(&self, c: Curve, phase: f32) -> f32 {
        let v = self.curve(c);
        if v.is_empty() {
            return 0.0;
        }
        let x = phase.rem_euclid(1.0) * v.len() as f32;
        let i = x.floor() as usize % v.len();
        let t = x - x.floor();
        v[i] * (1.0 - t) + v[(i + 1) % v.len()] * t
    }

    fn mean_duty(&self) -> f32 {
        (self.duty.lf + self.duty.rf + self.duty.lh + self.duty.rh) / 4.0
    }
}

/// The reference cycles, in order of rising Froude number.
#[derive(Clone, Debug, Deserialize)]
pub struct Reference {
    /// Leg length (m) of the recorded animal: its hind thigh and shank.
    pub leg_m: f32,
    cycles: Vec<Cycle>,
}

/// The shipped reference, parsed once.
pub fn reference() -> &'static Reference {
    static R: OnceLock<Reference> = OnceLock::new();
    R.get_or_init(|| {
        let mut r: Reference = serde_json::from_str(include_str!("../data/reference_gaits.json")).expect("the shipped reference gaits parse");
        r.cycles.sort_by(|a, b| a.froude.total_cmp(&b.froude));
        r
    })
}

impl Reference {
    /// The two cycles around `fr` and the weight of the second.
    fn around(&self, fr: f32) -> (&Cycle, &Cycle, f32) {
        let c = &self.cycles;
        if fr <= c[0].froude {
            return (&c[0], &c[0], 0.0);
        }
        for w in c.windows(2) {
            if fr <= w[1].froude {
                let t = (fr - w[0].froude) / (w[1].froude - w[0].froude).max(1e-6);
                return (&w[0], &w[1], t);
            }
        }
        let last = &c[c.len() - 1];
        (last, last, 0.0)
    }

    /// Stride period (s) at Froude number `fr` for a leg of `leg_len` metres.
    pub fn period(&self, fr: f32, leg_len: f32) -> f32 {
        let (a, b, t) = self.around(fr);
        (a.period_s + (b.period_s - a.period_s) * t) * (leg_len.max(1e-3) / self.leg_m).sqrt()
    }

    /// Mean duty factor at `fr`.
    pub fn duty(&self, fr: f32) -> f32 {
        let (a, b, t) = self.around(fr);
        a.mean_duty() + (b.mean_duty() - a.mean_duty()) * t
    }

    /// Touch-down phase of a foot slot (LF, RF, LH, RH) at `fr`, relative to the left hind's, so
    /// it reads like the gait module's tables.
    pub fn touchdown(&self, fr: f32, slot: usize) -> f32 {
        let (a, b, t) = self.around(fr);
        let rel = |c: &Cycle| (c.touchdown.get(slot) - c.touchdown.lh).rem_euclid(1.0);
        let (xa, xb) = (TAU * rel(a), TAU * rel(b));
        let (re, im) = ((1.0 - t) * xa.cos() + t * xb.cos(), (1.0 - t) * xa.sin() + t * xb.sin());
        (im.atan2(re) / TAU).rem_euclid(1.0)
    }

    /// Phase of the right hind touch-down relative to the left hind's: the curves' origin in the
    /// gait module's clock.
    pub fn right_hind(&self, fr: f32) -> f32 {
        self.touchdown(fr, 3)
    }

    /// A curve at `fr`, `phase` cycles after the right hind touch-down.
    pub fn curve(&self, c: Curve, fr: f32, phase: f32) -> f32 {
        let (a, b, t) = self.around(fr);
        a.at(c, phase) * (1.0 - t) + b.at(c, phase) * t
    }

    /// The time derivative of a curve (per second) at `fr`, for a stride of `period` seconds.
    pub fn rate(&self, c: Curve, fr: f32, phase: f32, period: f32) -> f32 {
        let h = 1.0 / 128.0;
        (self.curve(c, fr, phase + h) - self.curve(c, fr, phase - h)) / (2.0 * h * period.max(1e-3))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_reference_is_a_rotary_gallop_at_a_dogs_cadence() {
        let r = reference();
        // A dog's stride rate hardly changes through the gallop.
        let (slow, fast) = (r.period(1.0, r.leg_m), r.period(5.0, r.leg_m));
        assert!((0.35..0.5).contains(&slow) && (0.35..0.5).contains(&fast), "periods {slow} {fast}");
        // Smaller legs stride faster by sqrt(L).
        assert!((r.period(3.0, 0.25 * r.leg_m) - 0.5 * r.period(3.0, r.leg_m)).abs() < 1e-4);
        // The faster cycle spends less of the stride on each foot.
        assert!(r.duty(5.0) < r.duty(1.0));
        // Footfalls: right hind, left hind, left fore, right fore.
        let td: Vec<f32> = (0..4).map(|s| (r.touchdown(4.0, s) - r.right_hind(4.0)).rem_euclid(1.0)).collect();
        assert!(td[3] == 0.0 || td[3] > 0.99 || td[3] < 0.01);
        assert!(td[2] < td[0] && td[0] < td[1], "LH {} LF {} RF {}", td[2], td[0], td[1]);
        // The trunk pitches and the body bounces through the stride.
        let ptp = |c: Curve| {
            let v: Vec<f32> = (0..64).map(|k| r.curve(c, 4.0, k as f32 / 64.0)).collect();
            v.iter().cloned().fold(f32::MIN, f32::max) - v.iter().cloned().fold(f32::MAX, f32::min)
        };
        assert!(ptp(Curve::Pitch) > 0.15 && ptp(Curve::Bounce) > 0.1);
    }
}
