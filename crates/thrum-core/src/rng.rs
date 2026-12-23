//! Deterministic random numbers. Thrum never uses OS entropy inside the simulation.
use serde::{Deserialize, Serialize};

/// PCG32 generator. Serializable so snapshots carry the exact stream position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rng {
    state: u64,
    inc: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut r = Rng { state: 0, inc: (seed << 1) | 1 };
        r.next_u32();
        r.state = r.state.wrapping_add(seed ^ 0x9E37_79B9_7F4A_7C15);
        r.next_u32();
        r
    }
    /// Independent stream derived from a seed and a label.
    pub fn fork(seed: u64, label: &str) -> Self {
        Rng::new(seed ^ crate::hash::fnv1a(label.as_bytes()))
    }
    pub fn next_u32(&mut self) -> u32 {
        let old = self.state;
        self.state = old.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(self.inc);
        let xorshifted = (((old >> 18) ^ old) >> 27) as u32;
        let rot = (old >> 59) as u32;
        xorshifted.rotate_right(rot)
    }
    /// Uniform in [0, 1).
    pub fn f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
    /// Roughly normal (sum of uniforms), mean 0, standard deviation about 1.
    pub fn normalish(&mut self) -> f32 {
        (self.f32() + self.f32() + self.f32() + self.f32() - 2.0) * 1.732
    }
    pub fn state_bits(&self) -> u64 {
        self.state
    }
}

fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

fn lattice(seed: u32, i: i32) -> f32 {
    (hash_u32(seed ^ (i as u32).wrapping_mul(0x9E37_79B9)) >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
}

/// Smooth 1D value noise in [-1, 1]; aperiodic, deterministic for (seed, t).
pub fn noise1(seed: u32, t: f32) -> f32 {
    let i = t.floor();
    let f = t - i;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let a = lattice(seed, i as i32);
    let b = lattice(seed, i as i32 + 1);
    a + (b - a) * u
}

/// Two octaves of [`noise1`], still roughly in [-1, 1].
pub fn fbm1(seed: u32, t: f32) -> f32 {
    noise1(seed, t) * 0.65 + noise1(seed.wrapping_add(101), t * 2.13) * 0.35
}

/// Smooth 3D value noise in [-1, 1].
pub fn noise3(seed: u32, p: glam::Vec3) -> f32 {
    let i = p.floor();
    let f = p - i;
    let u = f * f * (glam::Vec3::splat(3.0) - 2.0 * f);
    let h = |dx: i32, dy: i32, dz: i32| -> f32 {
        let x = (i.x as i32 + dx) as u32;
        let y = (i.y as i32 + dy) as u32;
        let z = (i.z as i32 + dz) as u32;
        let k = hash_u32(seed ^ x.wrapping_mul(0x8da6_b343) ^ y.wrapping_mul(0xd816_3841) ^ z.wrapping_mul(0xcb1a_b31f));
        (k >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    };
    let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x00 = l(h(0, 0, 0), h(1, 0, 0), u.x);
    let x10 = l(h(0, 1, 0), h(1, 1, 0), u.x);
    let x01 = l(h(0, 0, 1), h(1, 0, 1), u.x);
    let x11 = l(h(0, 1, 1), h(1, 1, 1), u.x);
    l(l(x00, x10, u.y), l(x01, x11, u.y), u.z)
}
