//! One tick of development.

use crate::env::expression_env;
use crate::util::{growth_curve, record, stage_at, stage_index, stage_sensitivity};
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::species::FeatureDef;
use thrum_gen_core::{fx, DevelopmentState, FeatureActivation, Fx, Genome, OntogenError, Phenotype, Result, SpeciesDefinition};

/// `1/1024`: exposure below this is dropped.
const EXPOSURE_FLOOR: Fx = Fx::from_raw(64);

/// Why `feature` cannot activate in the current state, or `None` when its requirements hold.
pub(crate) fn unmet_requirement(species: &SpeciesDefinition, genome: &Genome, state: &DevelopmentState, feature: &FeatureDef) -> Result<Option<String>> {
    if let Some(min_stage) = &feature.min_stage {
        let need = stage_index(species, min_stage).ok_or_else(|| {
            OntogenError::new("species.invalid", format!("feature `{}` names unknown min_stage `{min_stage}`", feature.id)).subject(feature.id.clone())
        })?;
        let current = stage_index(species, &state.stage);
        if current.is_none_or(|c| c < need) {
            return Ok(Some(format!("min_stage `{min_stage}` is not reached (current stage `{}`)", state.stage)));
        }
    }
    if let Some(condition) = &feature.condition {
        let empty = Phenotype::new();
        let env = expression_env(genome, state, species, &empty);
        if eval_str(condition, &env)? <= Fx::ZERO {
            return Ok(Some(format!("condition `{condition}` is not above 0")));
        }
    }
    Ok(None)
}

/// Activate `feature` in the state, attributed to `cause`.
pub(crate) fn activate_feature(state: &mut DevelopmentState, feature: &str, cause: &str) {
    let tick = state.tick;
    state.features.insert(feature.to_string(), FeatureActivation { tick, event_id: cause.to_string() });
    record(state, cause, &format!("feature.{feature}"), Fx::ONE, tick);
}

/// Advance the state by one tick. `cause` is the id of the event the tick is attributed to.
pub(crate) fn step(species: &SpeciesDefinition, genome: &Genome, state: &mut DevelopmentState, cause: &str) -> Result<()> {
    let g = &species.growth;
    state.tick += 1;
    let tick = state.tick;
    if let Some(i) = stage_at(species, tick) {
        if state.stage != species.life_stages[i].id {
            state.stage = species.life_stages[i].id.clone();
        }
    }

    // Nutrition.
    if state.nutrition_hold > 0 {
        state.nutrition_hold -= 1;
    } else if state.nutrition < Fx::ONE {
        state.nutrition = (state.nutrition + g.nutrition_recovery).min(Fx::ONE);
    } else if state.nutrition > Fx::ONE {
        state.nutrition = (state.nutrition - g.nutrition_recovery).max(Fx::ONE);
    }
    let level = (state.nutrition - Fx::ONE).clamp(-Fx::ONE, Fx::ONE);
    state.nourishment += (level - state.nourishment) * fx(0.004);

    // Maturation and shaped growth.
    let maturity = g.maturity_tick.max(1);
    let raw = 65536u64.div_ceil(maturity).max(1);
    let base_rate = Fx::from_raw(i32::try_from(raw).unwrap_or(i32::MAX));
    let factor = fx(0.25).max(Fx::ONE + g.nutrition_weight * (state.nutrition - Fx::ONE));
    let rate = (base_rate * factor).max(Fx::from_raw(1));
    state.maturation = (state.maturation + rate).min(Fx::ONE);
    let new_growth = growth_curve(g.curve, state.maturation);
    let growth_delta = new_growth - state.growth;
    state.growth = new_growth;
    record(state, cause, "growth", growth_delta, tick);

    // Elder progress.
    state.elder = if tick <= g.elder_tick {
        Fx::ZERO
    } else if g.elder_span == 0 {
        Fx::ONE
    } else {
        let past = i64::try_from(tick - g.elder_tick).unwrap_or(i64::MAX);
        let span = i64::try_from(g.elder_span).unwrap_or(i64::MAX);
        Fx::from_ratio(past, span).clamp01()
    };

    // Response rules.
    let stage_s = stage_sensitivity(species, state);
    for rule in &species.responses {
        let e = state.exposure.get(&rule.id).copied().unwrap_or(Fx::ZERO);
        let a = state.adaptations.get(&rule.target).copied().unwrap_or(Fx::ZERO);
        let drive = (e - rule.threshold).clamp(Fx::ZERO, Fx::ONE);
        let variable = format!("adapt.{}", rule.target);
        if drive > Fx::ZERO && rule.saturation > Fx::ZERO {
            let sens = match &rule.sensitivity {
                Some(expr) => {
                    let traits = |name: &str| name.strip_prefix("trait.").and_then(|t| genome.traits.get(t).copied());
                    eval_str(expr, &traits).map_err(|err| err.subject(rule.id.clone()))?
                }
                None => Fx::ONE,
            };
            let delta = (rule.rate * drive * sens * stage_s * (rule.saturation - a) / rule.saturation).clamp(Fx::ZERO, rule.inertia);
            let next = (a + delta).min(rule.saturation);
            if next != a {
                state.adaptations.insert(rule.target.clone(), next);
                let source = state.exposure_source.get(&rule.id).cloned().unwrap_or_else(|| cause.to_string());
                record(state, &source, &variable, next - a, tick);
            }
        } else if rule.regression > Fx::ZERO && a > Fx::ZERO {
            let next = (a - rule.regression).max(Fx::ZERO);
            state.adaptations.insert(rule.target.clone(), next);
            record(state, cause, &variable, next - a, tick);
        }
        if state.exposure.contains_key(&rule.id) {
            let decayed = e - e * rule.decay;
            if decayed < EXPOSURE_FLOOR {
                state.exposure.remove(&rule.id);
                state.exposure_source.remove(&rule.id);
            } else {
                state.exposure.insert(rule.id.clone(), decayed);
            }
        }
    }

    // Automatic features.
    for feature in &species.features {
        if feature.rare || state.features.contains_key(&feature.id) {
            continue;
        }
        if unmet_requirement(species, genome, state, feature)?.is_none() {
            activate_feature(state, &feature.id, cause);
        }
    }
    Ok(())
}
