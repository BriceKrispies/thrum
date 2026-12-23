//! Sampling, correlation, constraints and inheritance.

use crate::validate::{validate_genome, validate_species};
use std::collections::BTreeMap;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::species::{Distribution, ShapeFamily, ShapeLanguage, TraitDef};
use thrum_gen_core::{diagnostics_to_result, Fx, Genome, OntogenError, Result, RngStream, SpeciesDefinition, StreamDomain};

/// Subsystem of the fresh draw for each trait.
const SAMPLE: &str = "genetics";
/// Subsystem of the mixing draw used by inheritance.
const MIX: &str = "genetics.inherit";
/// Subsystem of the shape language draws (families, blend, jitter).
const SHAPE: &str = "genetics.shape";

/// Deterministic stream for one trait within one subsystem.
fn trait_stream(species: &SpeciesDefinition, seed: u64, subsystem: &str, trait_id: &str) -> RngStream {
    StreamDomain::new(seed, &species.id, species.revision, subsystem).trait_id(trait_id).stream()
}

/// Normalized position `n` in `[0, 1]` of one fresh draw for a trait.
fn draw_position(species: &SpeciesDefinition, seed: u64, trait_id: &str, def: &TraitDef) -> Fx {
    let mut s = trait_stream(species, seed, SAMPLE, trait_id);
    match def.distribution {
        Distribution::Uniform => s.unit(),
        Distribution::Bell => s.bell(),
        Distribution::SkewLow => {
            let u = s.unit();
            u * u
        }
        Distribution::SkewHigh => {
            let v = Fx::ONE - s.unit();
            Fx::ONE - v * v
        }
    }
}

/// The value at normalized position `n` within the trait's range.
fn scale(def: &TraitDef, n: Fx) -> Fx {
    def.min + (def.max - def.min) * n
}

/// Read a value that validation guarantees is present.
fn value_of(values: &BTreeMap<String, Fx>, id: &str) -> Result<Fx> {
    values.get(id).copied().ok_or_else(|| OntogenError::new("genome.missing_trait", format!("no value for trait `{id}`")).subject(id))
}

/// Resolves `trait.<id>` to the current value of that trait; anything else is unknown.
fn trait_env(values: &BTreeMap<String, Fx>) -> impl Fn(&str) -> Option<Fx> + '_ {
    move |name: &str| name.strip_prefix("trait.").and_then(|id| values.get(id).copied())
}

/// Evaluate an optional bound expression.
fn eval_bound(src: Option<&str>, values: &BTreeMap<String, Fx>) -> Result<Option<Fx>> {
    src.map(|e| eval_str(e, &trait_env(values))).transpose()
}

/// Step 5: clamp each constrained trait, in declaration order.
///
/// The trait is first clamped into the constraint bounds. If both bounds are present
/// and inverted, the lower bound wins. The result is then clamped into the trait's own range.
fn apply_constraints(species: &SpeciesDefinition, values: &mut BTreeMap<String, Fx>) -> Result<()> {
    for c in &species.trait_constraints {
        let lo = eval_bound(c.min.as_deref(), values)?;
        let hi = eval_bound(c.max.as_deref(), values)?;
        let def = species
            .traits
            .get(&c.trait_id)
            .ok_or_else(|| OntogenError::new("species.constraint_trait", format!("constraint on unknown trait `{}`", c.trait_id)).subject(&c.trait_id))?;
        let cur = value_of(values, &c.trait_id)?;
        let bounded = match (lo, hi) {
            (Some(l), Some(h)) if l > h => l,
            (Some(l), Some(h)) => cur.clamp(l, h),
            (Some(l), None) => cur.max(l),
            (None, Some(h)) => cur.min(h),
            (None, None) => cur,
        };
        values.insert(c.trait_id.clone(), bounded.clamp(def.min, def.max));
    }
    Ok(())
}

/// Deterministic stream for one purpose of the shape language.
fn shape_stream(species: &SpeciesDefinition, seed: u64, purpose: &str) -> RngStream {
    StreamDomain::new(seed, &species.id, species.revision, SHAPE).purpose(purpose).stream()
}

/// Index of the family chosen by the unit draw `u`, proportionally to the family weights.
fn pick_family(families: &[ShapeFamily], u: Fx) -> usize {
    let total = families.iter().fold(Fx::ZERO, |sum, f| sum + f.weight);
    let target = u * total;
    let mut acc = Fx::ZERO;
    for (i, f) in families.iter().enumerate() {
        acc += f.weight;
        if target < acc {
            return i;
        }
    }
    families.len().saturating_sub(1)
}

/// A family chosen from the parents' families by the stream of the given purpose.
fn parent_family<'a>(species: &SpeciesDefinition, seed: u64, purpose: &str, pool: &[&'a String]) -> Result<&'a str> {
    let at = shape_stream(species, seed, purpose).index(pool.len());
    pool.get(at).map(|id| id.as_str()).ok_or_else(|| OntogenError::new("genome.shape_family", "parents carry no shape families"))
}

fn family_named<'a>(lang: &'a ShapeLanguage, id: &str) -> Result<&'a ShapeFamily> {
    lang.families.iter().find(|f| f.id == id).ok_or_else(|| {
        OntogenError::new("genome.shape_family", format!("unknown shape family `{id}`"))
            .subject(id)
            .hint("shape families must be ids declared in the species `shape_language`")
    })
}

/// The `shape.<axis>` traits of an individual: the primary family blended toward the secondary by
/// `blend`, plus bounded per-axis jitter from the stream `jitter_purpose`.
fn shape_traits(
    species: &SpeciesDefinition,
    lang: &ShapeLanguage,
    seed: u64,
    families: [&str; 2],
    blend: Fx,
    jitter_purpose: &str,
) -> Result<BTreeMap<String, Fx>> {
    let primary = family_named(lang, families[0])?;
    let secondary = family_named(lang, families[1])?;
    let mut out = BTreeMap::new();
    for axis in &lang.axes {
        let pv = primary.values.get(axis).copied().unwrap_or(Fx::HALF);
        let sv = secondary.values.get(axis).copied().unwrap_or(Fx::HALF);
        let u = StreamDomain::new(seed, &species.id, species.revision, SHAPE).purpose(jitter_purpose).trait_id(axis).stream().unit();
        let value = Fx::lerp(pv, sv, blend) + lang.jitter * (u - Fx::HALF) * Fx::from_int(2);
        out.insert(format!("shape.{axis}"), value.clamp01());
    }
    Ok(out)
}

/// Sample the genome of `species` for `seed`.
///
/// A species with a shape language also gets a primary and a secondary family (weighted), a blend
/// weight in `0..0.5` for the secondary, and the traits `shape.<axis>`.
///
/// Fails with `species.invalid` when [`validate_species`] reports an error.
pub fn generate_genome(species: &SpeciesDefinition, seed: u64) -> Result<Genome> {
    let msg = format!("species `{}` is invalid", species.id);
    diagnostics_to_result("species.invalid", &msg, validate_species(species))?;

    // Steps 2 and 3: one normalized position per trait, then correlations in declaration order.
    let mut norm = BTreeMap::new();
    for (id, def) in &species.traits {
        norm.insert(id.clone(), draw_position(species, seed, id, def));
    }
    for c in &species.correlations {
        let from = value_of(&norm, &c.from)?;
        let target = if c.strength >= Fx::ZERO { from } else { Fx::ONE - from };
        let to = value_of(&norm, &c.to)?;
        norm.insert(c.to.clone(), Fx::lerp(to, target, c.strength.abs()));
    }

    // Step 4: map each position onto its trait's range, then step 5.
    let mut values = BTreeMap::new();
    for (id, def) in &species.traits {
        values.insert(id.clone(), scale(def, value_of(&norm, id)?));
    }
    apply_constraints(species, &mut values)?;

    let mut shape_families = Vec::new();
    if let Some(lang) = &species.shape_language {
        let primary = pick_family(&lang.families, shape_stream(species, seed, "primary").unit());
        let secondary = pick_family(&lang.families, shape_stream(species, seed, "secondary").unit());
        let blend = shape_stream(species, seed, "blend").unit() * Fx::HALF;
        let ids = [lang.families[primary].id.as_str(), lang.families[secondary].id.as_str()];
        values.extend(shape_traits(species, lang, seed, ids, blend, "jitter")?);
        shape_families = ids.iter().map(|id| (*id).to_string()).collect();
    }
    Ok(Genome { traits: values, shape_families })
}

/// Child genome from two parents, deterministic for `seed`.
///
/// Each trait starts at `lerp(a, b, u)` for a fresh draw `u`. It is then pulled toward
/// the value a fresh sample would give, by `heritability`. Correlations do not apply,
/// and constraints run last.
///
/// Each child shape family is drawn from the families of the two parents, the blend is drawn
/// again and the jitter follows the same rule as for a fresh sample.
///
/// Fails with `species.invalid` if the species is invalid, and with `genome.invalid`
/// if a parent fails [`validate_genome`].
pub fn inherit(species: &SpeciesDefinition, a: &Genome, b: &Genome, seed: u64) -> Result<Genome> {
    let msg = format!("species `{}` is invalid", species.id);
    diagnostics_to_result("species.invalid", &msg, validate_species(species))?;
    diagnostics_to_result("genome.invalid", "parent `a` failed validation", validate_genome(species, a))?;
    diagnostics_to_result("genome.invalid", "parent `b` failed validation", validate_genome(species, b))?;

    let mut values = BTreeMap::new();
    for (id, def) in &species.traits {
        let mut mix = trait_stream(species, seed, MIX, id);
        let mid = Fx::lerp(value_of(&a.traits, id)?, value_of(&b.traits, id)?, mix.unit());
        let fresh = scale(def, draw_position(species, seed, id, def));
        values.insert(id.clone(), Fx::lerp(fresh, mid, def.heritability));
    }
    apply_constraints(species, &mut values)?;

    let mut shape_families = Vec::new();
    if let Some(lang) = &species.shape_language {
        let pool: Vec<&String> = a.shape_families.iter().chain(b.shape_families.iter()).collect();
        let ids = [parent_family(species, seed, "inherit.primary", &pool)?, parent_family(species, seed, "inherit.secondary", &pool)?];
        let blend = shape_stream(species, seed, "inherit.blend").unit() * Fx::HALF;
        values.extend(shape_traits(species, lang, seed, ids, blend, "inherit.jitter")?);
        shape_families = ids.iter().map(|id| (*id).to_string()).collect();
    }
    Ok(Genome { traits: values, shape_families })
}
