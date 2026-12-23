//! Event application: the eager path (`apply_event`) and the effects shared with `replay`.

use crate::step::{activate_feature, step, unmet_requirement};
use crate::util::{fracture_effective, growth_curve, record, stage_sensitivity};
use crate::validate::{feature_not_rare, requirements_unmet, unknown_feature, unknown_injury, validate_event};
use thrum_gen_core::{
    fx, AnchorCoord, AnchorStatus, DevelopmentState, EventEnvelope, EventKind, FeatureAnchor, Fx, Genome, Injury, InjuryKind, OntogenError, Result,
    SpeciesDefinition,
};

/// What `apply_event` did with an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The event changed the state.
    Applied,
    /// The event was valid and recorded, but nothing responded to it (no matching response rule,
    /// or the feature was already active).
    AppliedNoEffect,
    /// An event with this id was applied before; the state was not touched.
    AlreadyApplied,
}

/// Initial state of a newborn creature: tick 0 in the first life stage with neutral nutrition.
pub fn initial_state(species: &SpeciesDefinition, _genome: &Genome) -> Result<DevelopmentState> {
    let first = species.life_stages.first().ok_or_else(|| OntogenError::new("species.invalid", "species has no life stages").subject(species.id.clone()))?;
    Ok(DevelopmentState { stage: first.id.clone(), nutrition: Fx::ONE, ..DevelopmentState::default() })
}

/// Run ticks until the state reaches `target`, attributing them to `cause`.
pub(crate) fn advance_to(species: &SpeciesDefinition, genome: &Genome, state: &mut DevelopmentState, target: u64, cause: &str) -> Result<()> {
    while state.tick < target {
        step(species, genome, state, cause)?;
    }
    Ok(())
}

pub(crate) fn mark_applied(state: &mut DevelopmentState, event: &EventEnvelope) {
    state.applied.push(event.id.clone());
    state.last_order = (event.tick, event.seq, event.id.clone());
}

fn add_exposure(species: &SpeciesDefinition, state: &mut DevelopmentState, event: &EventEnvelope, key: &str, intensity: Fx, duration: u32) -> ApplyOutcome {
    let load = intensity * Fx::from_int(i32::try_from(duration).unwrap_or(i32::MAX));
    let mut matched = false;
    for rule in &species.responses {
        if rule.event == event.type_name() && rule.key == key {
            let current = state.exposure.get(&rule.id).copied().unwrap_or(Fx::ZERO);
            state.exposure.insert(rule.id.clone(), (current + load).min(Fx::from_int(200)));
            state.exposure_source.insert(rule.id.clone(), event.id.clone());
            matched = true;
        }
    }
    if matched {
        ApplyOutcome::Applied
    } else {
        ApplyOutcome::AppliedNoEffect
    }
}

fn apply_injury(state: &mut DevelopmentState, event: &EventEnvelope, target: &str, kind: InjuryKind, severity: Fx, at: Option<AnchorCoord>) {
    let tick = state.tick;
    state.injuries.push(Injury { id: event.id.clone(), target: target.to_string(), injury: kind, severity, healed: Fx::ZERO, tick });
    match kind {
        InjuryKind::Scar => state.anchors.push(FeatureAnchor {
            id: event.id.clone(),
            kind: "scar".to_string(),
            node: target.to_string(),
            coord: at.unwrap_or_default(),
            size: fx(0.02) + fx(0.06) * severity,
            strength: severity,
            color: String::new(),
            created_tick: tick,
            status: AnchorStatus::Active,
        }),
        InjuryKind::Fracture => record(state, &event.id, &format!("injury.{target}"), severity, tick),
        InjuryKind::Truncate => {
            let old = state.truncated.get(target).copied().unwrap_or(Fx::ONE);
            let cut = Fx::ONE - fx(0.9) * severity;
            let new = fx(0.1).max(old.min(cut));
            state.truncated.insert(target.to_string(), new);
            let f = new / old;
            for a in state.anchors.iter_mut().filter(|a| a.node == target && a.status != AnchorStatus::Orphaned) {
                if a.coord.t > f {
                    a.status = AnchorStatus::Migrated;
                    a.coord.t = Fx::ONE;
                } else {
                    a.coord.t = a.coord.t / f;
                }
            }
            state.anchors.push(FeatureAnchor {
                id: event.id.clone(),
                kind: "truncation".to_string(),
                node: target.to_string(),
                coord: AnchorCoord { t: Fx::ONE, angle: Fx::ZERO, depth: Fx::ZERO },
                size: fx(0.02),
                strength: severity,
                color: String::new(),
                created_tick: tick,
                status: AnchorStatus::Active,
            });
        }
        InjuryKind::Loss => {
            if !state.removed.iter().any(|r| r == target) {
                state.removed.push(target.to_string());
            }
            for a in state.anchors.iter_mut().filter(|a| a.node == target) {
                a.status = AnchorStatus::Orphaned;
            }
        }
    }
}

fn apply_recovery(state: &mut DevelopmentState, event: &EventEnvelope, injury_id: &str, amount: Fx) -> Result<()> {
    let tick = state.tick;
    let idx = state.injuries.iter().position(|i| i.id == injury_id).ok_or_else(|| unknown_injury(event, injury_id))?;
    let (kind, target, severity, healed, before, after) = {
        let inj = &mut state.injuries[idx];
        let before = fracture_effective(inj);
        inj.healed = (inj.healed + amount).min(Fx::ONE);
        (inj.injury, inj.target.clone(), inj.severity, inj.healed, before, fracture_effective(inj))
    };
    match kind {
        InjuryKind::Scar => {
            for a in state.anchors.iter_mut().filter(|a| a.id == injury_id) {
                a.strength = severity * (Fx::ONE - fx(0.6) * healed);
            }
        }
        InjuryKind::Fracture => record(state, &event.id, &format!("injury.{target}"), after - before, tick),
        InjuryKind::Truncate | InjuryKind::Loss => {}
    }
    Ok(())
}

/// Apply the effect of one non-time event. The state must already be at `event.tick`.
/// `TimeAdvance` has no immediate effect here: callers run its ticks themselves.
pub(crate) fn apply_effect(species: &SpeciesDefinition, genome: &Genome, state: &mut DevelopmentState, event: &EventEnvelope) -> Result<ApplyOutcome> {
    let tick = state.tick;
    match &event.kind {
        EventKind::TimeAdvance { .. } => Ok(ApplyOutcome::Applied),
        EventKind::Growth { amount } => {
            let (old_m, old_g) = (state.maturation, state.growth);
            state.maturation = (old_m + *amount).clamp01();
            state.growth = growth_curve(species.growth.curve, state.maturation);
            record(state, &event.id, "maturation", state.maturation - old_m, tick);
            record(state, &event.id, "growth", state.growth - old_g, tick);
            Ok(ApplyOutcome::Applied)
        }
        EventKind::Nutrition { quality, duration } => {
            let old = state.nutrition;
            state.nutrition = *quality;
            state.nutrition_hold = *duration;
            record(state, &event.id, "nutrition", *quality - old, tick);
            Ok(ApplyOutcome::Applied)
        }
        EventKind::Environment { factor: key, intensity, duration } | EventKind::Activity { activity: key, intensity, duration } => {
            Ok(add_exposure(species, state, event, key, *intensity, *duration))
        }
        EventKind::Injury { target, injury, severity, at } => {
            apply_injury(state, event, target, *injury, *severity, *at);
            Ok(ApplyOutcome::Applied)
        }
        EventKind::Recovery { injury_id, amount } => {
            apply_recovery(state, event, injury_id, *amount)?;
            Ok(ApplyOutcome::Applied)
        }
        EventKind::Conditioning { behavior, strength } => {
            let old = state.conditioning.get(behavior).copied().unwrap_or(Fx::ZERO);
            let new = (old + *strength * fx(0.25) * stage_sensitivity(species, state)).clamp(-Fx::ONE, Fx::ONE);
            state.conditioning.insert(behavior.clone(), new);
            record(state, &event.id, &format!("cond.{behavior}"), new - old, tick);
            Ok(ApplyOutcome::Applied)
        }
        EventKind::Social { kind, valence, intensity } => {
            let old = state.social.get(kind).copied().unwrap_or(Fx::ZERO);
            let new = (old + *valence * *intensity * fx(0.3) * stage_sensitivity(species, state)).clamp(-Fx::ONE, Fx::ONE);
            state.social.insert(kind.clone(), new);
            record(state, &event.id, &format!("social.{kind}"), new - old, tick);
            Ok(ApplyOutcome::Applied)
        }
        EventKind::Learning { skill, amount } => {
            let old = state.skills.get(skill).copied().unwrap_or(Fx::ZERO);
            let new = (old + *amount * fx(0.25) * stage_sensitivity(species, state)).clamp01();
            state.skills.insert(skill.clone(), new);
            record(state, &event.id, &format!("skill.{skill}"), new - old, tick);
            Ok(ApplyOutcome::Applied)
        }
        EventKind::Cosmetic { target, cosmetic, color, at, size } => {
            state.anchors.push(FeatureAnchor {
                id: event.id.clone(),
                kind: cosmetic.clone(),
                node: target.clone(),
                coord: (*at).unwrap_or_default(),
                size: *size,
                strength: Fx::ONE,
                color: color.clone(),
                created_tick: tick,
                status: AnchorStatus::Active,
            });
            Ok(ApplyOutcome::Applied)
        }
        EventKind::RareActivation { feature } => {
            let def = species.features.iter().find(|f| f.id == *feature).ok_or_else(|| unknown_feature(event, feature))?;
            if !def.rare {
                return Err(feature_not_rare(event, feature));
            }
            if state.features.contains_key(feature) {
                return Ok(ApplyOutcome::AppliedNoEffect);
            }
            if let Some(reason) = unmet_requirement(species, genome, state, def)? {
                return Err(requirements_unmet(event, feature, &reason));
            }
            activate_feature(state, feature, &event.id);
            Ok(ApplyOutcome::Applied)
        }
    }
}

fn apply_checked(species: &SpeciesDefinition, genome: &Genome, state: &mut DevelopmentState, event: &EventEnvelope) -> Result<ApplyOutcome> {
    advance_to(species, genome, state, event.tick, &event.id)?;
    let outcome = match &event.kind {
        EventKind::TimeAdvance { ticks } => {
            let target = state.tick.saturating_add(*ticks);
            advance_to(species, genome, state, target, &event.id)?;
            ApplyOutcome::Applied
        }
        _ => apply_effect(species, genome, state, event)?,
    };
    mark_applied(state, event);
    Ok(outcome)
}

/// Apply one event now, running time up to `event.tick` first (attributed to the event).
///
/// An event whose id was applied before returns `AlreadyApplied` without touching the state. An
/// invalid event returns its error and leaves the state unchanged: the event is applied to a copy
/// that replaces the caller's state only on success, so even a failure inside the tick loop cannot
/// leave a partial result. Events must not start before the state's current tick: insert earlier
/// events into the log and `replay` it.
pub fn apply_event(species: &SpeciesDefinition, genome: &Genome, state: &mut DevelopmentState, event: &EventEnvelope) -> Result<ApplyOutcome> {
    if state.applied.contains(&event.id) {
        return Ok(ApplyOutcome::AlreadyApplied);
    }
    validate_event(species, state, event)?;
    let mut work = state.clone();
    let outcome = apply_checked(species, genome, &mut work, event)?;
    *state = work;
    Ok(outcome)
}
