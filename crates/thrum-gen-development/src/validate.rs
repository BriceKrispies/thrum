//! Event validation: schema, ordering, parameter ranges, targets and requirements.

use crate::util::{stage_at, stage_index};
use thrum_gen_core::species::TransitionKind;
use thrum_gen_core::species::{StructureDef, Symmetry};
use thrum_gen_core::{
    fx, parse_hex_color, AnchorCoord, DevelopmentState, EventEnvelope, EventKind, Fx, InjuryKind, OntogenError, Result, SpeciesDefinition, EVENT_SCHEMA,
};

pub(crate) fn invalid_params(event: &EventEnvelope, message: String, hint: String) -> OntogenError {
    OntogenError::new("event.invalid_params", message).subject(event.id.clone()).hint(hint)
}

pub(crate) fn unknown_feature(event: &EventEnvelope, feature: &str) -> OntogenError {
    OntogenError::new("event.unknown_feature", format!("species has no feature `{feature}`"))
        .subjects([event.id.as_str(), feature])
        .hint("use a feature id from the species `features` list")
}

pub(crate) fn feature_not_rare(event: &EventEnvelope, feature: &str) -> OntogenError {
    OntogenError::new("event.feature_not_rare", format!("feature `{feature}` is not rare"))
        .subjects([event.id.as_str(), feature])
        .hint("only features declared `rare` are activated by `rare_activation`; others activate on their own")
}

pub(crate) fn requirements_unmet(event: &EventEnvelope, feature: &str, reason: &str) -> OntogenError {
    OntogenError::new("event.feature_requirements_unmet", format!("feature `{feature}` cannot be activated: {reason}"))
        .subjects([event.id.as_str(), feature])
        .hint(format!("retry once the requirement holds: {reason}"))
}

pub(crate) fn unknown_injury(event: &EventEnvelope, injury_id: &str) -> OntogenError {
    OntogenError::new("event.unknown_injury", format!("no applied injury has id `{injury_id}`"))
        .subjects([event.id.as_str(), injury_id])
        .hint("`injury_id` must be the id of an earlier injury event in the log")
}

fn check_range(event: &EventEnvelope, name: &str, v: Fx, lo: f64, hi: f64) -> Result<()> {
    if v < fx(lo) || v > fx(hi) {
        return Err(invalid_params(event, format!("`{name}` is {v}, outside {lo}..={hi}"), format!("use a `{name}` between {lo} and {hi}")));
    }
    Ok(())
}

fn check_duration(event: &EventEnvelope, duration: u32) -> Result<()> {
    if !(1..=10_000).contains(&duration) {
        return Err(invalid_params(event, format!("`duration` is {duration}, outside 1..=10000"), "use a duration between 1 and 10000 ticks".to_string()));
    }
    Ok(())
}

fn check_key(event: &EventEnvelope, name: &str, key: &str) -> Result<()> {
    if key.is_empty() {
        return Err(invalid_params(event, format!("`{name}` is empty"), format!("name the {name}")));
    }
    Ok(())
}

fn check_coord(event: &EventEnvelope, at: &Option<AnchorCoord>) -> Result<()> {
    if let Some(c) = at {
        check_range(event, "at.t", c.t, 0.0, 1.0)?;
        check_range(event, "at.angle", c.angle, 0.0, 1.0)?;
        check_range(event, "at.depth", c.depth, 0.0, 1.0)?;
    }
    Ok(())
}

/// Structure id of a node id: a trailing `.left` / `.right` removed.
fn structure_of(node: &str) -> &str {
    node.strip_suffix(".left").or_else(|| node.strip_suffix(".right")).unwrap_or(node)
}

/// Node ids a structure produces: `<id>.left` / `<id>.right` for a pair, otherwise `<id>`.
fn node_ids(structure: &StructureDef) -> Vec<String> {
    match structure.symmetry {
        Symmetry::Pair => vec![format!("{}.left", structure.id), format!("{}.right", structure.id)],
        Symmetry::None => vec![structure.id.clone()],
    }
}

/// A target must be the exact id of an anatomy node, because anatomy matches removed, truncated and
/// injured nodes by exact node id.
fn check_target(species: &SpeciesDefinition, event: &EventEnvelope, node: &str) -> Result<()> {
    let structures = &species.body_plan.structures;
    if structures.iter().any(|s| node_ids(s).iter().any(|n| n == node)) {
        return Ok(());
    }
    let structure = structures.iter().find(|s| s.id == node).or_else(|| structures.iter().find(|s| s.id == structure_of(node)));
    match structure {
        Some(s) => Err(OntogenError::new("event.unknown_target", format!("`{node}` is not a node of structure `{}`", s.id))
            .subjects([event.id.as_str(), node])
            .hint(format!("valid node ids for `{}`: {}", s.id, node_ids(s).join(", ")))),
        None => Err(OntogenError::new("event.unknown_target", format!("the body plan has no structure for node `{node}`"))
            .subjects([event.id.as_str(), node])
            .hint("use a structure id of the species body plan, with `.left` / `.right` for paired structures")),
    }
}

/// Largest distance an event may start beyond the current tick of the state it is applied to.
pub(crate) const MAX_TICK_AHEAD: u64 = 100_000;

/// Reject an event that starts more than [`MAX_TICK_AHEAD`] ticks after `base`.
pub(crate) fn check_tick_bound(event: &EventEnvelope, base: u64) -> Result<()> {
    if event.tick > base.saturating_add(MAX_TICK_AHEAD) {
        return Err(invalid_params(
            event,
            format!("event tick {} is more than {MAX_TICK_AHEAD} ticks beyond the current tick {base}", event.tick),
            format!("start the event at most {MAX_TICK_AHEAD} ticks after tick {base}; add `time_advance` events to get there"),
        ));
    }
    Ok(())
}

/// Check an event against the species and the state it would be applied to.
///
/// Time-dependent feature requirements are judged for the stage at `event.tick`; the feature
/// `condition` depends on the genome and is checked when the event is applied.
pub fn validate_event(species: &SpeciesDefinition, state: &DevelopmentState, event: &EventEnvelope) -> Result<()> {
    if event.schema != EVENT_SCHEMA {
        return Err(OntogenError::new("event.schema", format!("event schema is `{}`, expected `{EVENT_SCHEMA}`", event.schema))
            .subject(event.id.clone())
            .hint(format!("set `schema` to `{EVENT_SCHEMA}`")));
    }
    if event.id.is_empty() {
        return Err(OntogenError::new("event.id_empty", "event id is empty").hint("give every event a unique id"));
    }
    let key = (event.tick, event.seq, event.id.clone());
    if !state.applied.contains(&event.id) && (event.tick < state.tick || key <= state.last_order) {
        return Err(OntogenError::new(
            "event.out_of_order",
            format!(
                "event `{}` is at tick {} but the state is already at tick {} (last applied order {:?})",
                event.id, event.tick, state.tick, state.last_order
            ),
        )
        .subject(event.id.clone())
        .hint(format!("the state is at tick {}; earlier events must be inserted into the log with `insert_event` and the log replayed", state.tick)));
    }
    check_tick_bound(event, state.tick)?;
    match &event.kind {
        EventKind::TimeAdvance { ticks } => {
            if !(1..=100_000).contains(ticks) {
                return Err(invalid_params(
                    event,
                    format!("`ticks` is {ticks}, outside 1..=100000"),
                    "advance between 1 and 100000 ticks per event".to_string(),
                ));
            }
        }
        EventKind::Growth { amount } => check_range(event, "amount", *amount, -0.2, 0.2)?,
        EventKind::Nutrition { quality, duration } => {
            check_range(event, "quality", *quality, 0.0, 2.0)?;
            check_duration(event, *duration)?;
        }
        EventKind::Environment { factor, intensity, duration } => {
            check_key(event, "factor", factor)?;
            check_range(event, "intensity", *intensity, 0.0, 1.0)?;
            check_duration(event, *duration)?;
        }
        EventKind::Activity { activity, intensity, duration } => {
            check_key(event, "activity", activity)?;
            check_range(event, "intensity", *intensity, 0.0, 1.0)?;
            check_duration(event, *duration)?;
        }
        EventKind::Injury { target, injury, severity, at } => {
            if *severity <= Fx::ZERO || *severity > Fx::ONE {
                return Err(invalid_params(event, format!("`severity` is {severity}, outside (0, 1]"), "use a severity above 0 and at most 1".to_string()));
            }
            check_coord(event, at)?;
            check_target(species, event, target)?;
            let wanted = match injury {
                InjuryKind::Truncate => Some(TransitionKind::Truncate),
                InjuryKind::Loss => Some(TransitionKind::Loss),
                _ => None,
            };
            if let Some(kind) = wanted {
                let structure = structure_of(target);
                let allowed = species.topology_transitions.iter().any(|t| t.kind == kind && t.structure == structure);
                if !allowed {
                    return Err(OntogenError::new("event.transition_not_allowed", format!("`{structure}` cannot undergo a {injury:?} injury"))
                        .subjects([event.id.as_str(), target.as_str()])
                        .hint("the species `topology_transitions` list the only structures that may be truncated or lost"));
                }
            }
        }
        EventKind::Recovery { injury_id, amount } => {
            if *amount <= Fx::ZERO || *amount > Fx::ONE {
                return Err(invalid_params(event, format!("`amount` is {amount}, outside (0, 1]"), "use an amount above 0 and at most 1".to_string()));
            }
            if !state.injuries.iter().any(|i| i.id == *injury_id) {
                return Err(unknown_injury(event, injury_id));
            }
        }
        EventKind::Conditioning { behavior, strength } => {
            check_key(event, "behavior", behavior)?;
            check_range(event, "strength", *strength, -1.0, 1.0)?;
        }
        EventKind::Social { kind, valence, intensity } => {
            check_key(event, "kind", kind)?;
            check_range(event, "valence", *valence, -1.0, 1.0)?;
            check_range(event, "intensity", *intensity, 0.0, 1.0)?;
        }
        EventKind::Learning { skill, amount } => {
            check_key(event, "skill", skill)?;
            check_range(event, "amount", *amount, 0.0, 1.0)?;
        }
        EventKind::Cosmetic { target, color, at, size, .. } => {
            if *size <= Fx::ZERO || *size > Fx::HALF {
                return Err(invalid_params(event, format!("`size` is {size}, outside (0, 0.5]"), "use a radius above 0 and at most 0.5 metres".to_string()));
            }
            if parse_hex_color(color).is_err() {
                return Err(invalid_params(event, format!("`color` `{color}` is not `#rrggbb`"), "write the colour as #rrggbb".to_string()));
            }
            check_coord(event, at)?;
            check_target(species, event, target)?;
        }
        EventKind::RareActivation { feature } => {
            let def = species.features.iter().find(|f| f.id == *feature).ok_or_else(|| unknown_feature(event, feature))?;
            if !def.rare {
                return Err(feature_not_rare(event, feature));
            }
            if !state.features.contains_key(feature) {
                if let Some(min_stage) = &def.min_stage {
                    let need = stage_index(species, min_stage).ok_or_else(|| {
                        OntogenError::new("species.invalid", format!("feature `{feature}` names unknown min_stage `{min_stage}`")).subject(feature.clone())
                    })?;
                    let at = stage_at(species, event.tick);
                    if at.is_none_or(|a| a < need) {
                        return Err(requirements_unmet(event, feature, &format!("life stage `{min_stage}` or later is required at tick {}", event.tick)));
                    }
                }
            }
        }
    }
    Ok(())
}
