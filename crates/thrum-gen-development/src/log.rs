//! Event logs: lazy replay, ordered insertion and truncation.

use crate::apply::{advance_to, apply_effect, initial_state, mark_applied};
use crate::validate::{check_tick_bound, validate_event};
use std::collections::BTreeMap;
use thrum_gen_core::{DevelopmentState, EventEnvelope, EventKind, Genome, OntogenError, Result, SpeciesDefinition};

fn id_conflict(id: &str) -> OntogenError {
    OntogenError::new("event.id_conflict", format!("two different events share the id `{id}`"))
        .subject(id.to_string())
        .hint("event ids must be unique within a log; identical duplicates are ignored")
}

/// Run ticks toward `target`: first the pending time advance (up to its own target), then whatever
/// remains up to `target` attributed to `cause`.
fn catch_up(
    species: &SpeciesDefinition,
    genome: &Genome,
    state: &mut DevelopmentState,
    target: u64,
    pending: &mut Option<(u64, String)>,
    cause: &str,
) -> Result<()> {
    if let Some((pending_tick, pending_id)) = pending.clone() {
        advance_to(species, genome, state, pending_tick.min(target), &pending_id)?;
        if state.tick >= pending_tick {
            *pending = None;
        }
    }
    advance_to(species, genome, state, target, cause)
}

/// Rebuild the state of a log. Time is lazy: a `time_advance` only sets a pending target that is
/// reached before the next later event (or at the end), so events may start inside an earlier
/// advance. `until_tick` skips later events and caps every time advance.
///
/// For an append-only log the result equals applying the events one by one with `apply_event`.
pub fn replay(species: &SpeciesDefinition, genome: &Genome, events: &[EventEnvelope], until_tick: Option<u64>) -> Result<DevelopmentState> {
    let mut unique: BTreeMap<&str, &EventEnvelope> = BTreeMap::new();
    for event in events {
        match unique.get(event.id.as_str()) {
            Some(prev) if **prev != *event => return Err(id_conflict(&event.id)),
            Some(_) => {}
            None => {
                unique.insert(event.id.as_str(), event);
            }
        }
    }
    let mut ordered: Vec<&EventEnvelope> = unique.into_values().collect();
    ordered.sort_by(|a, b| a.order_key().cmp(&b.order_key()));

    let mut state = initial_state(species, genome)?;
    let mut pending: Option<(u64, String)> = None;
    for event in ordered {
        if until_tick.is_some_and(|u| event.tick > u) {
            continue;
        }
        let mut advance_target = None;
        if let EventKind::TimeAdvance { ticks } = &event.kind {
            let mut target = event.tick.saturating_add(*ticks);
            if let Some(u) = until_tick {
                target = target.min(u);
                if target <= event.tick {
                    continue;
                }
            }
            advance_target = Some(target);
        }
        // No input may make the tick loop run unbounded: measure from where time will stand once
        // any pending advance has run.
        let reach = pending.as_ref().map_or(state.tick, |(t, _)| state.tick.max(*t));
        check_tick_bound(event, reach)?;
        catch_up(species, genome, &mut state, event.tick, &mut pending, &event.id)?;
        validate_event(species, &state, event)?;
        match advance_target {
            Some(target) => {
                if pending.as_ref().is_none_or(|(t, _)| target > *t) {
                    pending = Some((target, event.id.clone()));
                }
            }
            None => {
                apply_effect(species, genome, &mut state, event)?;
            }
        }
        mark_applied(&mut state, event);
    }
    if let Some((target, id)) = pending {
        advance_to(species, genome, &mut state, target, &id)?;
    }
    Ok(state)
}

/// Where `insert_event` put an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertOutcome {
    /// Added at the end of the log.
    Appended,
    /// Added before later events, at `index`.
    Inserted { index: usize },
    /// An identical event with this id was already in the log.
    Duplicate,
}

/// Insert `event` keeping the log sorted by `(tick, seq, id)`.
pub fn insert_event(log: &mut Vec<EventEnvelope>, event: EventEnvelope) -> Result<InsertOutcome> {
    if let Some(existing) = log.iter().find(|e| e.id == event.id) {
        return if *existing == event { Ok(InsertOutcome::Duplicate) } else { Err(id_conflict(&event.id)) };
    }
    let index = log.partition_point(|e| e.order_key() <= event.order_key());
    if index == log.len() {
        log.push(event);
        Ok(InsertOutcome::Appended)
    } else {
        log.insert(index, event);
        Ok(InsertOutcome::Inserted { index })
    }
}

/// The part of a log up to `until_tick`: later events are dropped and a `time_advance` that would
/// pass `until_tick` is shortened to stop there (and dropped when nothing is left of it).
pub fn truncate_log(events: &[EventEnvelope], until_tick: u64) -> Vec<EventEnvelope> {
    let mut out = Vec::new();
    for event in events.iter().filter(|e| e.tick <= until_tick) {
        match &event.kind {
            EventKind::TimeAdvance { ticks } if event.tick.saturating_add(*ticks) > until_tick => {
                let kept = until_tick - event.tick;
                if kept > 0 {
                    let mut shortened = event.clone();
                    shortened.kind = EventKind::TimeAdvance { ticks: kept };
                    out.push(shortened);
                }
            }
            _ => out.push(event.clone()),
        }
    }
    out
}
