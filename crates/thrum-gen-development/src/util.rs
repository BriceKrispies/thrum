//! Small helpers shared by the tick integrator and the event effects.

use thrum_gen_core::species::CurveKind;
use thrum_gen_core::{fx, Contribution, DevelopmentState, Fx, Injury, SpeciesDefinition};

/// Add `delta` to the ledger entry of `(event_id, variable)`, creating it at the end when new.
pub(crate) fn record(state: &mut DevelopmentState, event_id: &str, variable: &str, delta: Fx, tick: u64) {
    if delta == Fx::ZERO {
        return;
    }
    if let Some(c) = state.ledger.iter_mut().find(|c| c.event_id == event_id && c.variable == variable) {
        c.delta += delta;
        c.tick = c.tick.max(tick);
    } else {
        state.ledger.push(Contribution { event_id: event_id.to_string(), variable: variable.to_string(), delta, tick });
    }
}

pub(crate) fn stage_index(species: &SpeciesDefinition, id: &str) -> Option<usize> {
    species.life_stages.iter().position(|s| s.id == id)
}

/// Index of the last life stage with `from_tick <= tick`.
pub(crate) fn stage_at(species: &SpeciesDefinition, tick: u64) -> Option<usize> {
    species.life_stages.iter().rposition(|s| s.from_tick <= tick)
}

/// Sensitivity multiplier of the state's current life stage (1 when unknown).
pub(crate) fn stage_sensitivity(species: &SpeciesDefinition, state: &DevelopmentState) -> Fx {
    species.life_stages.iter().find(|s| s.id == state.stage).map(|s| s.sensitivity).unwrap_or(Fx::ONE)
}

/// Shape maturation `m` (0..1) through the species growth curve.
pub(crate) fn growth_curve(curve: CurveKind, m: Fx) -> Fx {
    match curve {
        CurveKind::Linear => m,
        CurveKind::Smooth => Fx::smoothstep(Fx::ZERO, Fx::ONE, m),
        CurveKind::EaseOut => Fx::ONE - (Fx::ONE - m) * (Fx::ONE - m),
    }
}

/// Current weight of a fracture: its severity, reduced by the healed share of its curable 70%.
pub(crate) fn fracture_effective(injury: &Injury) -> Fx {
    injury.severity * (Fx::ONE - fx(0.7) * injury.healed)
}
