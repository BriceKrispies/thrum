//! What an animal wears: a colour for each part of it, and a marking over them.
use crate::{Beast, Body};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_core::rng::noise3;
use thrum_core::Vec3;

/// The parts an animal's colours are told apart by, in the order of their numbers in the files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Main,
    Light,
    /// Mane, stockings, the dark of the coat.
    Dark,
    Hoof,
    /// Horns, plates and crests.
    Horn,
    Nose,
    Eye,
    White,
    Mouth,
}

impl Role {
    pub const ALL: [Role; 9] = [Role::Main, Role::Light, Role::Dark, Role::Hoof, Role::Horn, Role::Nose, Role::Eye, Role::White, Role::Mouth];

    pub(crate) fn numbered(n: usize) -> Role {
        Role::ALL[n.min(Role::ALL.len() - 1)]
    }
    pub fn name(self) -> &'static str {
        ["main", "light", "dark", "hoof", "horn", "nose", "eye", "white", "mouth"][self as usize]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Marking {
    #[default]
    None,
    Stripes,
    Spots,
    /// Dark along the back.
    Saddle,
    Socks,
    Mask,
    /// Large plain patches.
    Patches,
}

/// Colours are linear. A role without one keeps the artist's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Coat {
    pub colors: BTreeMap<String, [f32; 3]>,
    pub marking: Marking,
    pub mark: [f32; 3],
    /// Which of the many ways the marking could have fallen.
    pub seed: u32,
}

/// How far a point is from the nearest of a scattering of points, one to a cell, in cells.
fn scattered(p: Vec3, seed: u32) -> f32 {
    let base = p.floor();
    let mut near = 9.0f32;
    for i in 0..27 {
        let c = base + Vec3::new((i % 3) as f32 - 1.0, (i / 3 % 3) as f32 - 1.0, (i / 9) as f32 - 1.0);
        let jog = |k: u32| noise3(seed.wrapping_add(k * 31), c * 0.73 + 0.31) * 0.42;
        near = near.min((c + 0.5 + Vec3::new(jog(1), jog(2), jog(3)) - p).length());
    }
    near
}

impl Beast {
    /// Paint a body made of this animal.
    pub fn paint(&self, body: &mut Body, coat: &Coat) {
        let (lo, hi) = self.mesh.bounds();
        let (long, tall) = ((hi.z - lo.z).max(0.01), self.about.height);
        for (i, (p, role)) in self.facets().enumerate() {
            let own = |r: Role| coat.colors.get(r.name()).or_else(|| self.about.colors.get(r.name())).copied().unwrap_or([0.3; 3]);
            let mut color = Vec3::from(own(role));
            // Where it is: along the body from tail to nose, up it, and on which bone.
            let (u, h) = ((p.z - lo.z) / long, p.y / tall);
            let limb = body.limbs[i];
            let n = |scale: f32| noise3(coat.seed, p / tall * scale + 7.7);
            let coated = matches!(role, Role::Main | Role::Dark | Role::Light);
            let marked = coated
                && match coat.marking {
                    Marking::None => false,
                    Marking::Stripes => {
                        role != Role::Light && ((u * long / tall * 6.5 + 0.5 * n(3.0) + (p.x / tall).abs() * 1.2) % 1.0) < 0.36 - 0.22 * (0.35 - h).max(0.0)
                    }
                    Marking::Spots => role != Role::Light && !limb.head && scattered(p / tall * 7.5, coat.seed) < 0.36,
                    Marking::Saddle => role != Role::Light && !limb.head && !limb.leg && h + 0.05 * n(5.0) > limb.back,
                    Marking::Socks => limb.leg && h + 0.03 * n(6.0) < 0.2,
                    Marking::Mask => limb.head,
                    Marking::Patches => n(2.6) + 0.3 * n(6.0) > 0.12,
                };
            if marked {
                color = coat.mark.into();
            }
            if coated {
                // No two facets quite alike, as if each had been painted by itself.
                color *= 1.0 + 0.09 * noise3(91, p * 57.3);
            }
            for v in &mut body.mesh.vertices[i * 3..i * 3 + 3] {
                v.color = [color.x, color.y, color.z, if matches!(role, Role::Eye | Role::Nose) { 0.35 } else { 0.85 }];
            }
        }
    }
}
