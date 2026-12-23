//! Canonical material resolution: everything in `Fx`, deterministic per seed.

use thrum_gen_core::expr::eval_str;
use thrum_gen_core::species::{ColorRange, PatternKind};
use thrum_gen_core::{
    fx, parse_hex_color, AnchorStatus, DevelopmentState, Fx, MaterialDescriptor, OntogenError, PatternInstance, ResolvedRegionRule, Result, Rgb, RngStream,
    SpeciesDefinition, StreamDomain,
};

const MARKING_PROGRAMS: [&str; 16] = [
    "dorsal_stripe",
    "saddle",
    "mask",
    "blaze",
    "socks",
    "tail_rings",
    "rosettes",
    "brindle",
    "points",
    "belly",
    "cap",
    "bib",
    "tail_tip",
    "ear_tips",
    "flank_spots",
    "gloves",
];

/// Programs that make up the main look of a coat; an individual carries at most one of them.
const MAJOR_MARKINGS: [&str; 4] = ["dorsal_stripe", "saddle", "rosettes", "brindle"];

fn stream(species: &SpeciesDefinition, seed: u64, purpose: &str) -> RngStream {
    StreamDomain::new(seed, &species.id, species.revision, "material").purpose(purpose).stream()
}

/// Weighted index choice; consumes exactly one draw.
fn pick(weights: &[Fx], rng: &mut RngStream) -> usize {
    let w: Vec<i64> = weights.iter().map(|w| w.raw().max(0) as i64).collect();
    let total: i64 = w.iter().sum();
    let u = rng.unit().raw() as i64;
    if total <= 0 {
        return 0;
    }
    let target = u * total / 65536;
    let mut acc = 0;
    for (i, x) in w.iter().enumerate() {
        acc += x;
        if target < acc {
            return i;
        }
    }
    w.len().saturating_sub(1)
}

fn draw_color(species: &SpeciesDefinition, seed: u64, name: &str, range: &ColorRange) -> Result<Rgb> {
    let from = parse_hex_color(&range.from)?;
    let to = parse_hex_color(&range.to)?;
    let u = stream(species, seed, &format!("palette.{name}")).unit();
    Ok([Fx::lerp(from[0], to[0], u), Fx::lerp(from[1], to[1], u), Fx::lerp(from[2], to[2], u)])
}

/// The eye colour: interpolated in hue, saturation and value (hue along the shorter arc), so a
/// wide eye range gives clearly different hues, not the greys a channel-wise blend passes through.
fn draw_eye_color(species: &SpeciesDefinition, seed: u64, range: &ColorRange) -> Result<Rgb> {
    let from = parse_hex_color(&range.from)?;
    let to = parse_hex_color(&range.to)?;
    let u = stream(species, seed, "palette.eye").unit();
    let (a, b) = (hsv_of(from), hsv_of(to));
    let mut dh = b[0] - a[0];
    if dh > 0.5 {
        dh -= 1.0;
    } else if dh < -0.5 {
        dh += 1.0;
    }
    let t = u.to_f32();
    let h = (a[0] + dh * t).rem_euclid(1.0);
    let c = rgb_of([h, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]);
    Ok([Fx::from_f32(c[0]), Fx::from_f32(c[1]), Fx::from_f32(c[2])])
}

fn hsv_of(c: Rgb) -> [f32; 3] {
    let c = [c[0].to_f32(), c[1].to_f32(), c[2].to_f32()];
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    let d = mx - mn;
    let h = if d < 1e-9 {
        0.0
    } else if mx == c[0] {
        ((c[1] - c[2]) / d).rem_euclid(6.0)
    } else if mx == c[1] {
        (c[2] - c[0]) / d + 2.0
    } else {
        (c[0] - c[1]) / d + 4.0
    };
    [h / 6.0, if mx > 1e-9 { d / mx } else { 0.0 }, mx]
}

fn rgb_of(h: [f32; 3]) -> [f32; 3] {
    let hh = h[0].rem_euclid(1.0) * 6.0;
    let f = |n: f32| {
        let k = (n + hh).rem_euclid(6.0);
        h[2] - h[2] * h[1] * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [f(5.0), f(3.0), f(1.0)]
}

/// Palette ids the individual's archetype restricts it to, if its species declares archetypes with
/// palettes. The archetype is the one whose shape family `values` are nearest (squared distance
/// over the shape axes, missing axes `0.5`, first on ties) the individual's `shape.<axis>` traits,
/// read through `env` as `shape.<axis>` or `trait.shape.<axis>` (`0.5` when absent).
fn archetype_palettes(species: &SpeciesDefinition, env: &dyn Fn(&str) -> Option<Fx>) -> Option<Vec<String>> {
    let sl = species.shape_language.as_ref()?;
    let mut best: Option<(Fx, &str)> = None;
    for fam in &sl.families {
        let mut d = Fx::ZERO;
        for axis in &sl.axes {
            let want = env(&format!("shape.{axis}")).or_else(|| env(&format!("trait.shape.{axis}"))).unwrap_or(Fx::HALF);
            let have = fam.values.get(axis).copied().unwrap_or(Fx::HALF);
            let diff = want - have;
            d += diff * diff;
        }
        if best.is_none_or(|b| d < b.0) {
            best = Some((d, fam.id.as_str()));
        }
    }
    let id = best?.1;
    species.archetypes.iter().find(|a| a.id == id).filter(|a| !a.palettes.is_empty()).map(|a| a.palettes.clone())
}

fn eval_unit(src: &Option<String>, env: &dyn Fn(&str) -> Option<Fx>) -> Result<Fx> {
    match src {
        Some(s) => Ok(eval_str(s, env)?.clamp01()),
        None => Ok(Fx::ZERO),
    }
}

/// Resolve the species' material rules into a [`MaterialDescriptor`] for one creature.
///
/// Every random draw has its own stream, so adding a palette field or a pattern never
/// shifts an unrelated draw.
pub fn resolve_material(species: &SpeciesDefinition, seed: u64, env: &dyn Fn(&str) -> Option<Fx>, state: &DevelopmentState) -> Result<MaterialDescriptor> {
    resolve_inner(species, seed, env, state, true)
}

/// Like [`resolve_material`] but keeps every marking whose presence draw succeeded, skipping the
/// exclusion and dominance filters. Exposed for tests of draw isolation.
#[doc(hidden)]
pub fn resolve_material_unfiltered(
    species: &SpeciesDefinition,
    seed: u64,
    env: &dyn Fn(&str) -> Option<Fx>,
    state: &DevelopmentState,
) -> Result<MaterialDescriptor> {
    resolve_inner(species, seed, env, state, false)
}

fn resolve_inner(
    species: &SpeciesDefinition,
    seed: u64,
    env: &dyn Fn(&str) -> Option<Fx>,
    state: &DevelopmentState,
    filter: bool,
) -> Result<MaterialDescriptor> {
    let rules = &species.material;
    if rules.palettes.is_empty() {
        return Err(OntogenError::new("material.no_palette", "the species declares no palettes")
            .subject(species.id.clone())
            .hint("add at least one entry to `material.palettes`"));
    }

    let mut weights: Vec<Fx> = rules.palettes.iter().map(|p| p.weight).collect();
    if let Some(allowed) = archetype_palettes(species, env) {
        let restricted: Vec<Fx> = rules.palettes.iter().zip(&weights).map(|(p, w)| if allowed.contains(&p.id) { *w } else { Fx::ZERO }).collect();
        if restricted.iter().any(|w| *w > Fx::ZERO) {
            weights = restricted;
        }
    }
    // The draw is always consumed, so pinning a palette moves no other draw. The art value
    // `look.palette` (read as `art.look.palette`) pins the individual to the palette at that 1-based
    // position of `material.palettes`; `0` or absent leaves the draw alone.
    let drawn = pick(&weights, &mut stream(species, seed, "palette"));
    let pinned = env("art.look.palette").map(|v| v.to_f32().round() as i64).filter(|k| *k >= 1 && (*k as usize) <= rules.palettes.len());
    let palette = &rules.palettes[pinned.map_or(drawn, |k| k as usize - 1)];
    let mut base = draw_color(species, seed, "base", &palette.base)?;
    let belly = draw_color(species, seed, "belly", &palette.belly)?;
    let mut accent = draw_color(species, seed, "accent", &palette.accent)?;
    let feature = draw_color(species, seed, "feature", &palette.feature)?;
    let eye = draw_eye_color(species, seed, &palette.eye)?;

    let pattern = if rules.patterns.is_empty() {
        PatternInstance { kind: PatternKind::None, ..Default::default() }
    } else {
        let weights: Vec<Fx> = rules.patterns.iter().map(|p| p.weight).collect();
        let def = &rules.patterns[pick(&weights, &mut stream(species, seed, "pattern"))];
        let scale = stream(species, seed, "pattern.scale").range(def.scale[0], def.scale[1]);
        let mut contrast = stream(species, seed, "pattern.contrast").range(def.contrast[0], def.contrast[1]);
        if let Some(m) = env("trait.marking_intensity") {
            contrast = (contrast * (fx(0.5) + m)).clamp01();
        }
        let pseed = stream(species, seed, "pattern.seed").next_u64();
        PatternInstance { kind: def.kind, scale, contrast, seed: pseed, regions: def.regions.clone() }
    };

    // Sun pigment darkens the coat colour and the markings; region rules that name them follow.
    if let Some(p) = env("adapt.pigment") {
        if p > Fx::ZERO {
            let factor = Fx::ONE - fx(0.45) * p.clamp01();
            for c in base.iter_mut().chain(accent.iter_mut()) {
                *c = *c * factor;
            }
        }
    }

    let mut region_rules = Vec::with_capacity(rules.regions.len());
    for r in &rules.regions {
        let color = match r.color.as_str() {
            "base" => base,
            "belly" => belly,
            "accent" => accent,
            "feature" => feature,
            "eye" => eye,
            lit => parse_hex_color(lit)?,
        };
        region_rules.push(ResolvedRegionRule { select: r.select.clone(), color, from_t: r.from_t, strength: r.strength, roughness: r.roughness });
    }

    // Marking programs. Each has its own stream (`marking.<program>`): the first draw decides
    // presence, the second is the per-individual variation stored as `from_t`, the third picks
    // a colour when the definition leaves the choice open. All three are drawn whether or not
    // the program is present, so the stream layout never depends on the outcome. Exclusion and the
    // dominance limit are a deterministic filter applied after all draws (`filter`).
    let mut excluded: Vec<&str> = Vec::new();
    // One dominant marking idea plus at most two minor accents.
    let (mut majors, mut minors) = (0, 0);
    for def in &rules.markings {
        if !MARKING_PROGRAMS.contains(&def.program.as_str()) {
            return Err(OntogenError::new("material.marking_program", format!("unknown marking program `{}`", def.program))
                .subject(def.program.clone())
                .hint("use one of: dorsal_stripe, saddle, mask, blaze, socks, tail_rings, rosettes, brindle, points, belly, cap, bib, tail_tip, ear_tips, flank_spots, gloves"));
        }
        let mut st = stream(species, seed, &format!("marking.{}", def.program));
        let presence = st.unit();
        let variation = st.unit();
        let pick_light = st.unit() < Fx::HALF;
        let chance = eval_str(&def.chance, env)?.clamp01();
        let strength = eval_str(&def.strength, env)?.clamp01();
        if presence >= chance {
            continue;
        }
        if filter {
            let major = MAJOR_MARKINGS.contains(&def.program.as_str());
            if excluded.contains(&def.program.as_str()) || (major && majors >= 1) || (!major && minors >= 2) {
                continue;
            }
            if major {
                majors += 1;
            } else {
                minors += 1;
            }
            excluded.extend(def.excludes.iter().map(String::as_str));
        }
        let color = match def.color.as_str() {
            "" => match def.program.as_str() {
                "blaze" | "belly" => belly,
                "socks" if pick_light => belly,
                _ => accent,
            },
            "base" => base,
            "belly" => belly,
            "accent" => accent,
            "feature" => feature,
            "eye" => eye,
            lit => parse_hex_color(lit)?,
        };
        region_rules.push(ResolvedRegionRule { select: format!("marking:{}", def.program), color, from_t: variation, strength, roughness: None });
    }

    let coat = eval_unit(&rules.coat, env)?;
    let greying = eval_unit(&rules.greying, env)?;
    let sheen = eval_unit(&rules.sheen, env)?;

    let marks = state.anchors.iter().filter(|a| a.status != AnchorStatus::Orphaned).cloned().collect();

    Ok(MaterialDescriptor {
        surface: rules.surface,
        palette: palette.id.clone(),
        base,
        belly,
        accent,
        feature,
        eye,
        pattern,
        region_rules,
        countershade: rules.countershade,
        roughness: rules.roughness,
        metallic: Fx::ZERO,
        coat,
        greying,
        sheen,
        marks,
    })
}
