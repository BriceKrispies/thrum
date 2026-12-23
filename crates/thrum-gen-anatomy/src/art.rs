//! Art direction and shape language as the compiler reads them.
//!
//! Art direction (`ontogen.art/1`) is applied here, after the phenotype: it
//! restyles proportions and junctions but never changes which nodes exist.
//! Shape-language axes come from the genome as `shape.<axis>` (`0..1`).

use std::collections::BTreeMap;
use thrum_gen_core::{ArtDirection, Fx};

/// Neutral value of every art-direction field the anatomy, surface, materials and
/// animation read. A field missing from an art direction takes this value; with
/// every field neutral the art direction changes nothing.
pub const ART_DEFAULTS: &[(&str, f32)] = &[
    ("proportion.head", 1.0),
    ("proportion.eye", 1.0),
    ("proportion.foot", 1.0),
    ("proportion.ear", 1.0),
    ("proportion.limb_girth", 1.0),
    ("proportion.neck_girth", 1.0),
    ("proportion.tail_girth", 1.0),
    ("proportion.juvenile_boost", 0.0),
    ("form.softness", 1.0),
    ("form.mass_definition", 0.5),
    ("form.edge", 0.5),
    ("detail.density", 0.5),
    ("detail.normal_strength", 0.5),
    ("detail.fur_clump", 0.5),
    ("detail.pattern_irregularity", 0.3),
    ("color.saturation_min", 0.0),
    ("color.saturation_max", 1.0),
    ("color.value_min", 0.0),
    ("color.value_max", 1.0),
    ("color.belly_lift", 0.0),
    ("color.accent_contrast", 0.5),
    ("color.harmony", 0.0),
    ("face.eye_spacing", 0.5),
    ("face.eye_forward", 0.5),
    ("face.pupil", 0.5),
    ("face.highlight", 0.5),
    ("face.brow_strength", 0.5),
    ("silhouette.gesture", 0.0),
    ("silhouette.taper_emphasis", 0.0),
];

/// Resolved art direction: defaults overlaid with the given values.
#[derive(Clone, Debug)]
pub(crate) struct Art {
    values: BTreeMap<String, f32>,
}

impl Art {
    pub fn resolve(art: &ArtDirection) -> Art {
        let mut values: BTreeMap<String, f32> = ART_DEFAULTS.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        for (k, v) in art.flattened() {
            values.insert(k, v.to_f32());
        }
        Art { values }
    }

    pub fn get(&self, key: &str) -> f32 {
        self.values.get(key).copied().unwrap_or(0.0)
    }

    pub fn flattened(&self) -> BTreeMap<String, f32> {
        self.values.clone()
    }

    /// `1 + juvenile_boost * (1 - growth)`: how much stronger the head and eye
    /// exaggeration is on a young creature.
    fn juvenile(&self, growth: f32) -> f32 {
        1.0 + self.get("proportion.juvenile_boost") * (1.0 - growth.clamp(0.0, 1.0))
    }

    /// Head size multiplier at this growth.
    pub fn head(&self, growth: f32) -> f32 {
        (1.0 + (self.get("proportion.head") - 1.0) * self.juvenile(growth)).max(0.2)
    }

    /// Eye size multiplier at this growth.
    pub fn eye(&self, growth: f32) -> f32 {
        (1.0 + (self.get("proportion.eye") - 1.0) * self.juvenile(growth)).max(0.2)
    }

    pub fn prop(&self, field: &str) -> f32 {
        self.get(&format!("proportion.{field}")).max(0.1)
    }

    /// Blend multiplier for soft tissue junctions.
    pub fn soft_blend(&self) -> f32 {
        self.get("form.softness").max(0.05)
    }

    /// Blend multiplier for hard tissue (bone, keratin): sharper as `edge` rises.
    pub fn hard_blend(&self) -> f32 {
        (1.3 - 0.8 * self.get("form.edge").clamp(0.0, 1.0)).max(0.1)
    }

    /// Size multiplier of muscle masses (relief).
    pub fn muscle_size(&self) -> f32 {
        0.9 + 0.2 * self.get("form.mass_definition").clamp(0.0, 1.0)
    }

    /// Blend multiplier of muscle masses: well-defined muscles keep tighter junctions.
    pub fn muscle_blend(&self) -> f32 {
        1.25 - 0.5 * self.get("form.mass_definition").clamp(0.0, 1.0)
    }
}

/// Shape-language axes of one individual (docs/organism.md, section 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shape {
    pub round: f32,
    pub taper: f32,
    pub angular: f32,
    pub heft: f32,
    pub flow: f32,
}

impl Shape {
    pub fn from_env(env: &dyn Fn(&str) -> Option<Fx>, art: &Art) -> Shape {
        let axis = |n: &str| env(&format!("shape.{n}")).map(Fx::to_f32).unwrap_or(0.5).clamp(0.0, 1.0);
        let emphasis = art.get("silhouette.taper_emphasis");
        let taper = (0.5 + (axis("taper") - 0.5) * (1.0 + emphasis)).clamp(0.0, 1.0);
        Shape { round: axis("round"), taper, angular: axis("angular"), heft: axis("heft"), flow: axis("flow") }
    }

    /// `0` soft and rounded … `1` keen and pointed; `0.5` when every axis is neutral.
    pub fn sharp(&self) -> f32 {
        (0.5 + 0.5 * (self.taper - 0.5) + 0.6 * (self.angular - 0.5) - 0.6 * (self.round - 0.5)).clamp(0.0, 1.0)
    }

    /// Base squareness of trunk and limb sections.
    pub fn square(&self) -> f32 {
        (0.06 + 0.32 * self.angular + 0.12 * self.heft - 0.16 * self.round).clamp(0.0, 0.6)
    }

    /// Girth multiplier of limbs and feet from heft.
    pub fn girth(&self) -> f32 {
        0.9 + 0.2 * self.heft
    }

    /// Deviations of the five axes from neutral: `(round, taper, angular, heft, flow) - 0.5`.
    fn dev(&self) -> (f32, f32, f32, f32, f32) {
        (self.round - 0.5, self.taper - 0.5, self.angular - 0.5, self.heft - 0.5, self.flow - 0.5)
    }

    // Proportion multipliers through which the shape language drives the whole silhouette
    // (docs/geometry.md, "Shape language"): round is short, deep and plump; taper is long,
    // fine and tucked; heft is heavy-necked, short-legged and blunt; flow is long-necked,
    // long-backed and long-legged.

    pub fn body_length(&self) -> f32 {
        let (r, t, _, h, f) = self.dev();
        1.0 + 0.35 * f + 0.15 * t - 0.25 * h - 0.15 * r
    }
    pub fn leg_length(&self) -> f32 {
        let (r, t, _, h, f) = self.dev();
        1.0 + 0.35 * f + 0.15 * t - 0.4 * h - 0.1 * r
    }
    pub fn neck_length(&self) -> f32 {
        let (r, t, _, h, f) = self.dev();
        1.0 + 0.6 * f + 0.2 * t - 0.35 * h - 0.2 * r
    }
    pub fn neck_girth(&self) -> f32 {
        let (r, t, _, h, _) = self.dev();
        1.0 + 0.4 * h + 0.15 * r - 0.15 * t
    }
    pub fn trunk_girth(&self) -> f32 {
        let (r, t, _, h, f) = self.dev();
        1.0 + 0.3 * h + 0.2 * r - 0.15 * t - 0.1 * f
    }
    pub fn ear_length(&self) -> f32 {
        let (r, t, a, h, _) = self.dev();
        1.0 + 0.6 * t + 0.3 * a - 0.35 * r - 0.15 * h
    }
    pub fn ear_width(&self) -> f32 {
        let (r, t, _, _, _) = self.dev();
        1.0 + 0.35 * r - 0.2 * t
    }
    pub fn tail_length(&self) -> f32 {
        let (r, t, _, h, f) = self.dev();
        1.0 + 0.6 * f + 0.35 * t - 0.4 * h - 0.25 * r
    }
    pub fn tail_girth(&self) -> f32 {
        let (r, t, _, h, _) = self.dev();
        1.0 + 0.4 * h + 0.3 * r - 0.2 * t
    }
    pub fn muzzle_length(&self) -> f32 {
        let (r, t, _, h, _) = self.dev();
        1.0 + 0.45 * t - 0.45 * r - 0.1 * h
    }
    pub fn muzzle_width(&self) -> f32 {
        let (r, t, _, h, _) = self.dev();
        1.0 + 0.25 * r + 0.25 * h - 0.2 * t
    }
    pub fn horn_length(&self) -> f32 {
        let (r, t, _, h, f) = self.dev();
        1.0 - 0.3 * h - 0.2 * r + 0.2 * t + 0.2 * f
    }
    pub fn horn_girth(&self) -> f32 {
        let (r, t, _, h, _) = self.dev();
        1.0 + 0.5 * h + 0.3 * r - 0.3 * t
    }
    pub fn foot_breadth(&self) -> f32 {
        let (r, t, _, h, _) = self.dev();
        1.0 + 0.3 * r + 0.3 * h - 0.3 * t
    }
    /// Share of a chain's total bend carried by piece `i` of `n`: an even arc when smooth,
    /// concentrated in the middle (a kink) when angular. The shares average 1.
    pub fn bend_share(&self, i: usize, n: usize) -> f32 {
        if n < 2 {
            return 1.0;
        }
        let w = |k: usize| {
            let t = k as f32 / (n - 1) as f32;
            let peak = (1.0 - (2.0 * t - 1.0).abs()).powi(2) * 2.5 + 0.1;
            1.0 + (peak - 1.0) * self.angular
        };
        let total: f32 = (0..n).map(w).sum();
        w(i) * n as f32 / total.max(1e-6)
    }
}

/// Wrap the caller's environment: `art.<group>.<field>` resolves from the art
/// direction, `shape.<axis>` and `trait.shape.<axis>` fall back to each other and
/// then to `0.5`; everything else goes to `env`.
pub(crate) fn wrap_env<'a>(env: &'a dyn Fn(&str) -> Option<Fx>, art: &'a Art) -> impl Fn(&str) -> Option<Fx> + 'a {
    move |name: &str| {
        if let Some(key) = name.strip_prefix("art.") {
            return art.values.get(key).map(|v| Fx::from_f32(*v));
        }
        if let Some(axis) = name.strip_prefix("shape.") {
            return env(name).or_else(|| env(&format!("trait.shape.{axis}"))).or(Some(Fx::HALF));
        }
        if let Some(axis) = name.strip_prefix("trait.shape.") {
            return env(name).or_else(|| env(&format!("shape.{axis}"))).or(Some(Fx::HALF));
        }
        env(name)
    }
}
