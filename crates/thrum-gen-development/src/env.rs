//! Expression environment and phenotype expression.

use crate::util::{fracture_effective, stage_index};
use std::collections::BTreeMap;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::{DevelopmentState, Fx, Genome, InjuryKind, OntogenError, Phenotype, Result, SpeciesDefinition};

/// Progress through the current life stage, `0..1`: 0 at the stage's first tick, approaching 1 at
/// its last. The last stage runs toward `elder_tick + elder_span`.
fn stage_progress(species: &SpeciesDefinition, state: &DevelopmentState) -> Fx {
    let Some(i) = stage_index(species, &state.stage) else { return Fx::ZERO };
    let start = species.life_stages[i].from_tick;
    let end = match species.life_stages.get(i + 1) {
        Some(next) => next.from_tick,
        None => species.growth.elder_tick.saturating_add(species.growth.elder_span),
    };
    if end <= start {
        return Fx::ONE;
    }
    let past = i64::try_from(state.tick.saturating_sub(start)).unwrap_or(i64::MAX);
    let span = i64::try_from(end - start).unwrap_or(i64::MAX);
    Fx::from_ratio(past, span).clamp01()
}

fn lookup(genome: &Genome, state: &DevelopmentState, species: &SpeciesDefinition, phenotype: &Phenotype, name: &str) -> Option<Fx> {
    if let Some(r) = name.strip_prefix("trait.") {
        return genome.traits.get(r).copied();
    }
    if let Some(r) = name.strip_prefix("shape.") {
        return genome.traits.get(&format!("shape.{r}")).copied();
    }
    if let Some(r) = name.strip_prefix("p.") {
        return phenotype.get(r).copied();
    }
    if let Some(r) = name.strip_prefix("social.") {
        return Some(state.social.get(r).copied().unwrap_or(Fx::ZERO));
    }
    if let Some(r) = name.strip_prefix("skill.") {
        return Some(state.skills.get(r).copied().unwrap_or(Fx::ZERO));
    }
    if let Some(r) = name.strip_prefix("adapt.") {
        if r == "nourishment" {
            return Some(state.nourishment);
        }
        return Some(state.adaptations.get(r).copied().unwrap_or(Fx::ZERO));
    }
    if let Some(r) = name.strip_prefix("temp.") {
        return Some(state.exposure.get(r).copied().unwrap_or(Fx::ZERO));
    }
    if let Some(r) = name.strip_prefix("cond.") {
        return Some(state.conditioning.get(r).copied().unwrap_or(Fx::ZERO));
    }
    if let Some(r) = name.strip_prefix("feature.") {
        return Some(if state.features.contains_key(r) { Fx::ONE } else { Fx::ZERO });
    }
    if let Some(r) = name.strip_prefix("stage.") {
        return Some(if state.stage == r { Fx::ONE } else { Fx::ZERO });
    }
    if let Some(r) = name.strip_prefix("injury.") {
        let mut sum = Fx::ZERO;
        for i in &state.injuries {
            if i.injury == InjuryKind::Fracture && i.target == r {
                sum += fracture_effective(i);
            }
        }
        return Some(sum.clamp01());
    }
    match name {
        "growth" => Some(state.growth),
        "elder" => Some(state.elder),
        "nutrition" => Some(state.nutrition),
        "stage_t" => Some(stage_progress(species, state)),
        "age" => {
            let tick = i64::try_from(state.tick).unwrap_or(i64::MAX);
            let maturity = i64::try_from(species.growth.maturity_tick).unwrap_or(i64::MAX);
            Some(Fx::from_ratio(tick, maturity))
        }
        _ => None,
    }
}

/// Variable resolver for species expressions over the given genome, state and (partial) phenotype.
///
/// `trait.X` is the genome value, `p.X` an already expressed phenotype parameter, `adapt.X`,
/// `temp.X`, `cond.X`, `social.X`, `skill.X`, `feature.X`, `stage.X` and `injury.<node>` read the
/// development state (absent entries are 0), and `growth`, `elder`, `nutrition`, `age` and `stage_t`
/// are scalars. `shape.X` is the genome trait `shape.X` (also readable as `trait.shape.X`). Anything
/// else is unresolved; in particular `art.*` is not resolved here, the runtime wraps this
/// environment to supply it.
pub fn expression_env<'a>(
    genome: &'a Genome,
    state: &'a DevelopmentState,
    species: &'a SpeciesDefinition,
    phenotype: &'a Phenotype,
) -> impl Fn(&str) -> Option<Fx> + 'a {
    move |name: &str| lookup(genome, state, species, phenotype, name)
}

/// Evaluate `species.phenotype` in order; each value is clamped into its declared range and may be
/// read by later parameters as `p.<id>`.
pub fn express_phenotype(species: &SpeciesDefinition, genome: &Genome, state: &DevelopmentState) -> Result<Phenotype> {
    let mut out = Phenotype::new();
    for param in &species.phenotype {
        let value = {
            let env = expression_env(genome, state, species, &out);
            eval_str(&param.expr, &env).map_err(|e| {
                let hint = format!("parameter `{}` has expression `{}`", param.id, param.expr);
                OntogenError { hint: Some(hint), ..e }.subject(param.id.clone())
            })?
        };
        out.insert(param.id.clone(), value.clamp(param.min, param.max));
    }
    Ok(out)
}

/// Personality axes: each `species.personality` expression evaluated over the environment of the
/// genome, state and expressed `phenotype`, clamped to `0..1`.
pub fn express_personality(species: &SpeciesDefinition, genome: &Genome, state: &DevelopmentState, phenotype: &Phenotype) -> Result<BTreeMap<String, Fx>> {
    let env = expression_env(genome, state, species, phenotype);
    let mut out = BTreeMap::new();
    for (axis, expr) in &species.personality {
        let value = eval_str(expr, &env).map_err(|e| {
            let hint = format!("personality axis `{axis}` has expression `{expr}`");
            OntogenError { hint: Some(hint), ..e }.subject(format!("personality.{axis}"))
        })?;
        out.insert(axis.clone(), value.clamp01());
    }
    Ok(out)
}

/// Milestone features that are active, as `(feature id, activation tick)` in activation order.
///
/// Activation order is the tick, then the order of the causal ledger (where each activation is
/// recorded as it happens), then the order of the species' feature list.
pub fn milestones(species: &SpeciesDefinition, state: &DevelopmentState) -> Vec<(String, u64)> {
    let mut found: Vec<(u64, usize, usize, String)> = Vec::new();
    for (decl, def) in species.features.iter().enumerate().filter(|(_, f)| f.milestone) {
        let Some(active) = state.features.get(&def.id) else { continue };
        let variable = format!("feature.{}", def.id);
        let ledger_at = state.ledger.iter().position(|c| c.variable == variable).unwrap_or(usize::MAX);
        found.push((active.tick, ledger_at, decl, def.id.clone()));
    }
    found.sort();
    found.into_iter().map(|(tick, _, _, id)| (id, tick)).collect()
}
