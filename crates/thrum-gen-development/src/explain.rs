//! Causal explanation of a phenotype parameter and comparison of two states.

use crate::env::{express_phenotype, expression_env, milestones};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::expr::Expr;
use thrum_gen_core::{Contribution, DevelopmentState, FeatureAnchor, Fx, Genome, Injury, OntogenError, Phenotype, Result, SpeciesDefinition};

/// One input variable of a phenotype expression and its current value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExplainInput {
    pub variable: String,
    pub value: Fx,
}

/// Why a phenotype parameter has its current value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Explanation {
    pub param: String,
    /// Current (clamped) value.
    pub value: Fx,
    pub expr: String,
    /// Every variable the expression reads, transitively through `p.*`, sorted by name.
    pub inputs: Vec<ExplainInput>,
    /// Ledger entries for those variables, in ledger order.
    pub contributions: Vec<Contribution>,
    /// Distinct event ids of the contributions, in ledger order.
    pub events: Vec<String>,
    /// Milestones the expression depends on (`feature.<id>` inputs) and their activation ticks,
    /// in activation order.
    pub milestones: Vec<(String, u64)>,
}

fn collect_inputs(species: &SpeciesDefinition, expr: &str, seen: &mut BTreeSet<String>) -> Result<()> {
    for variable in Expr::parse(expr)?.variables() {
        if !seen.insert(variable.clone()) {
            continue;
        }
        if let Some(id) = variable.strip_prefix("p.") {
            if let Some(param) = species.phenotype.iter().find(|p| p.id == id) {
                collect_inputs(species, &param.expr, seen)?;
            }
        }
    }
    Ok(())
}

/// Explain the current value of phenotype parameter `param`.
pub fn explain(species: &SpeciesDefinition, genome: &Genome, state: &DevelopmentState, param: &str) -> Result<Explanation> {
    let def = species.phenotype.iter().find(|p| p.id == param).ok_or_else(|| {
        OntogenError::new("phenotype.unknown_param", format!("species has no phenotype parameter `{param}`"))
            .subject(param.to_string())
            .hint("use an id from the species `phenotype` list")
    })?;
    let phenotype = express_phenotype(species, genome, state)?;
    let value = phenotype.get(param).copied().unwrap_or(Fx::ZERO);

    let mut names = BTreeSet::new();
    collect_inputs(species, &def.expr, &mut names)?;
    let env = expression_env(genome, state, species, &phenotype);
    let inputs: Vec<ExplainInput> = names.iter().map(|name| ExplainInput { variable: name.clone(), value: env(name).unwrap_or(Fx::ZERO) }).collect();

    let contributions: Vec<Contribution> = state.ledger.iter().filter(|c| names.contains(&c.variable)).cloned().collect();
    let mut events: Vec<String> = Vec::new();
    for c in &contributions {
        if !events.contains(&c.event_id) {
            events.push(c.event_id.clone());
        }
    }
    let milestones = milestones(species, state).into_iter().filter(|(id, _)| names.contains(&format!("feature.{id}"))).collect();
    Ok(Explanation { param: param.to_string(), value, expr: def.expr.clone(), inputs, contributions, events, milestones })
}

/// A named value that differs between two states.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValueChange {
    pub id: String,
    pub from: Fx,
    pub to: Fx,
    /// `to - from`.
    pub delta: Fx,
}

/// Difference between state `a` and state `b`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StateDiff {
    pub a_stage: String,
    pub b_stage: String,
    pub a_tick: u64,
    pub b_tick: u64,
    /// Phenotype parameters whose values differ (`from` is `a`, `to` is `b`).
    pub phenotype: Vec<ValueChange>,
    pub adaptations: Vec<ValueChange>,
    pub conditioning: Vec<ValueChange>,
    /// Social balance per kind that differs.
    pub social: Vec<ValueChange>,
    /// Skills that differ.
    pub skills: Vec<ValueChange>,
    pub features_only_a: Vec<String>,
    pub features_only_b: Vec<String>,
    /// Milestones reached in `a` but not (at that tick) in `b`, as `(feature id, tick)`.
    pub milestones_only_a: Vec<(String, u64)>,
    /// Milestones reached in `b` but not (at that tick) in `a`.
    pub milestones_only_b: Vec<(String, u64)>,
    pub injuries_only_a: Vec<Injury>,
    pub injuries_only_b: Vec<Injury>,
    pub anchors_only_a: Vec<FeatureAnchor>,
    pub anchors_only_b: Vec<FeatureAnchor>,
    /// Ledger contributions present in `b` but not in `a`, or with a different delta.
    pub contributions: Vec<Contribution>,
}

fn diff_values(a: &BTreeMap<String, Fx>, b: &BTreeMap<String, Fx>) -> Vec<ValueChange> {
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter()
        .filter_map(|id| {
            let from = a.get(id).copied().unwrap_or(Fx::ZERO);
            let to = b.get(id).copied().unwrap_or(Fx::ZERO);
            (from != to).then(|| ValueChange { id: id.clone(), from, to, delta: to - from })
        })
        .collect()
}

fn only_in<T: Clone + PartialEq>(from: &[T], other: &[T]) -> Vec<T> {
    from.iter().filter(|x| !other.contains(x)).cloned().collect()
}

/// Compare two states of the same creature.
pub fn diff_states(species: &SpeciesDefinition, genome: &Genome, a: &DevelopmentState, b: &DevelopmentState) -> Result<StateDiff> {
    let pa: Phenotype = express_phenotype(species, genome, a)?;
    let pb: Phenotype = express_phenotype(species, genome, b)?;
    let features_a: Vec<String> = a.features.keys().cloned().collect();
    let features_b: Vec<String> = b.features.keys().cloned().collect();
    let milestones_a = milestones(species, a);
    let milestones_b = milestones(species, b);
    let contributions = b
        .ledger
        .iter()
        .filter(|cb| !a.ledger.iter().any(|ca| ca.event_id == cb.event_id && ca.variable == cb.variable && ca.delta == cb.delta))
        .cloned()
        .collect();
    Ok(StateDiff {
        a_stage: a.stage.clone(),
        b_stage: b.stage.clone(),
        a_tick: a.tick,
        b_tick: b.tick,
        phenotype: diff_values(&pa, &pb),
        adaptations: diff_values(&a.adaptations, &b.adaptations),
        conditioning: diff_values(&a.conditioning, &b.conditioning),
        social: diff_values(&a.social, &b.social),
        skills: diff_values(&a.skills, &b.skills),
        features_only_a: only_in(&features_a, &features_b),
        features_only_b: only_in(&features_b, &features_a),
        milestones_only_a: only_in(&milestones_a, &milestones_b),
        milestones_only_b: only_in(&milestones_b, &milestones_a),
        injuries_only_a: only_in(&a.injuries, &b.injuries),
        injuries_only_b: only_in(&b.injuries, &a.injuries),
        anchors_only_a: only_in(&a.anchors, &b.anchors),
        anchors_only_b: only_in(&b.anchors, &a.anchors),
        contributions,
    })
}
