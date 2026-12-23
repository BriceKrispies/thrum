//! Domain-separated deterministic random streams.
//!
//! There is no global generator. Every consumer derives its own stream from a
//! [`StreamDomain`] naming *what* the numbers are for. Two streams with
//! different domains are statistically independent, so adding, removing or
//! reordering one consumer never changes the numbers another consumer sees.
//!
//! Algorithm `ontogen-rng/1`: the stream key is SHA-256 over the algorithm tag
//! and the length-prefixed domain fields; the 32 key bytes seed xoshiro256**.
//! Any change to this derivation or to the generator requires a new tag.

use crate::canonical::sha256_raw;
use crate::fixed::Fx;

/// Identifier of the random algorithm; part of every creature's reconstruction identity.
pub const RNG_ALGORITHM: &str = "ontogen-rng/1";

/// Everything that names a random stream. Unused fields stay empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamDomain {
    pub genesis_seed: u64,
    pub species_id: String,
    pub species_revision: u32,
    /// Generation subsystem, e.g. `genetics`, `material`, `mesh.detail`.
    pub subsystem: String,
    /// Stable anatomical path, e.g. `leg.front.left`.
    pub anatomical_path: String,
    pub trait_id: String,
    pub event_id: String,
    /// Generator algorithm version, normally [`crate::GENERATOR_VERSION`].
    pub generator_version: String,
    /// Free-form extra discriminator for sub-draws inside one consumer.
    pub purpose: String,
}

impl StreamDomain {
    pub fn new(genesis_seed: u64, species_id: &str, species_revision: u32, subsystem: &str) -> Self {
        StreamDomain {
            genesis_seed,
            species_id: species_id.to_string(),
            species_revision,
            subsystem: subsystem.to_string(),
            generator_version: crate::GENERATOR_VERSION.to_string(),
            ..Default::default()
        }
    }
    pub fn path(mut self, p: &str) -> Self {
        self.anatomical_path = p.to_string();
        self
    }
    pub fn trait_id(mut self, t: &str) -> Self {
        self.trait_id = t.to_string();
        self
    }
    pub fn event(mut self, e: &str) -> Self {
        self.event_id = e.to_string();
        self
    }
    pub fn purpose(mut self, p: &str) -> Self {
        self.purpose = p.to_string();
        self
    }
    pub fn stream(&self) -> RngStream {
        RngStream::derive(self)
    }

    fn key(&self) -> [u8; 32] {
        fn put(buf: &mut Vec<u8>, field: &[u8]) {
            buf.extend_from_slice(&(field.len() as u64).to_le_bytes());
            buf.extend_from_slice(field);
        }
        let mut buf = Vec::with_capacity(160);
        put(&mut buf, RNG_ALGORITHM.as_bytes());
        put(&mut buf, &self.genesis_seed.to_le_bytes());
        put(&mut buf, self.species_id.as_bytes());
        put(&mut buf, &self.species_revision.to_le_bytes());
        put(&mut buf, self.subsystem.as_bytes());
        put(&mut buf, self.anatomical_path.as_bytes());
        put(&mut buf, self.trait_id.as_bytes());
        put(&mut buf, self.event_id.as_bytes());
        put(&mut buf, self.generator_version.as_bytes());
        put(&mut buf, self.purpose.as_bytes());
        sha256_raw(&buf)
    }
}

/// xoshiro256** generator seeded from a [`StreamDomain`].
#[derive(Clone, Debug)]
pub struct RngStream {
    s: [u64; 4],
}

impl RngStream {
    pub fn derive(domain: &StreamDomain) -> Self {
        let key = domain.key();
        let mut s = [0u64; 4];
        for (i, word) in s.iter_mut().enumerate() {
            let mut b = [0u8; 8];
            b.copy_from_slice(&key[i * 8..i * 8 + 8]);
            *word = u64::from_le_bytes(b);
        }
        if s == [0; 4] {
            s[0] = 0x9E37_79B9_7F4A_7C15;
        }
        RngStream { s }
    }

    pub fn next_u64(&mut self) -> u64 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    /// Uniform fixed-point value in `[0, 1)`.
    pub fn unit(&mut self) -> Fx {
        Fx::from_raw((self.next_u64() >> 48) as i32)
    }
    /// Uniform fixed-point value in `[lo, hi)`.
    pub fn range(&mut self, lo: Fx, hi: Fx) -> Fx {
        lo + (hi - lo) * self.unit()
    }
    /// Bell-shaped value in `[0, 1)` centred on 0.5 (mean of four uniforms).
    pub fn bell(&mut self) -> Fx {
        let sum: i64 = (0..4).map(|_| self.unit().raw() as i64).sum();
        Fx::from_raw((sum / 4) as i32)
    }
    /// True with probability `p` (clamped to `[0, 1]`).
    pub fn chance(&mut self, p: Fx) -> bool {
        self.unit() < p.clamp01()
    }
    /// Uniform index in `0..n` (`n > 0`).
    pub fn index(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (((self.next_u64() >> 32) * n as u64) >> 32) as usize
    }
    /// Uniform `f32` in `[0, 1)` for derived geometry and textures.
    pub fn unit_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d() -> StreamDomain {
        StreamDomain::new(42, "quadruped.lurra", 1, "genetics")
    }

    #[test]
    fn same_domain_reproduces_and_every_field_separates() {
        let a: Vec<u64> = {
            let mut s = d().stream();
            (0..8).map(|_| s.next_u64()).collect()
        };
        let b: Vec<u64> = {
            let mut s = d().stream();
            (0..8).map(|_| s.next_u64()).collect()
        };
        assert_eq!(a, b);
        let variants = [
            StreamDomain { genesis_seed: 43, ..d() },
            StreamDomain { species_id: "quadruped.lurrb".into(), ..d() },
            StreamDomain { species_revision: 2, ..d() },
            StreamDomain { subsystem: "material".into(), ..d() },
            d().path("leg.front.left"),
            d().trait_id("leg_length"),
            d().event("ev-1"),
            StreamDomain { generator_version: "other".into(), ..d() },
            d().purpose("x"),
        ];
        for v in variants {
            assert_ne!(v.stream().next_u64(), a[0], "{v:?}");
        }
    }
}
