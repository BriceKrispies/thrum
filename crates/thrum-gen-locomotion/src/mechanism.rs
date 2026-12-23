//! Mechanisms and modes (docs/locomotion.md section 2): the registry, mode discovery and the
//! entry point that resolves a source's mode to a mechanism.

use crate::legged::Legged;
use crate::types::{ModeInfo, MotionPlan, StartState};
use crate::undulate::Undulate;
use thrum_gen_core::{OntogenError, Result, RigData};
use thrum_gen_motion::{LocomotionSource, Scene, Style, Timeline};
use thrum_gen_rig::Articulation;

/// Everything a plan is a pure function of.
pub struct PlanRequest<'a> {
    pub articulation: &'a Articulation,
    pub rig: &'a RigData,
    pub scene: &'a Scene,
    /// The resolved beats, against which the source's time references (pins, holds, a keyed
    /// heading, moving targets) are read.
    pub timeline: &'a Timeline,
    pub source: &'a LocomotionSource,
    pub style: &'a Style,
    /// Where the creature is, and how it is moving, at `t0`.
    pub start: StartState,
    /// Seconds.
    pub t0: f32,
    /// The explicit span end; `None` when the span is derived.
    pub t1: Option<f32>,
}

/// A way of moving. It states which bodies it applies to by what the articulation contains.
pub trait Mechanism {
    fn name(&self) -> &'static str;
    /// Empty when the body cannot use it.
    fn modes(&self, art: &Articulation) -> Vec<ModeInfo>;
    fn plan(&self, request: &PlanRequest, mode: &str) -> Result<MotionPlan>;
}

/// Registered mechanisms, in fixed order. `flap` is not registered.
pub fn mechanisms() -> Vec<Box<dyn Mechanism>> {
    vec![Box::new(Legged), Box::new(Undulate)]
}

/// What this body can do, and why.
pub fn modes(articulation: &Articulation) -> Vec<ModeInfo> {
    mechanisms().iter().flat_map(|m| m.modes(articulation)).collect()
}

fn no_mode(request: &PlanRequest, mode: &str) -> OntogenError {
    let available: Vec<String> = modes(request.articulation).into_iter().map(|m| m.mode).collect();
    let hint = if available.is_empty() {
        "this body has no locomotion mode: no registered mechanism applies to it".to_string()
    } else {
        format!("this body can use: auto, {}", available.join(", "))
    };
    OntogenError::new("locomotion.no_mode", format!("no registered mechanism provides mode `{mode}` for this body"))
        .subject(request.source.id.clone())
        .subject(mode.to_string())
        .hint(hint)
}

/// Plan a locomotion source. `mode = "auto"` takes the first mechanism that applies.
pub fn plan(request: &PlanRequest) -> Result<MotionPlan> {
    if !request.t0.is_finite() || request.t1.is_some_and(|t| !t.is_finite() || t < request.t0) {
        return Err(OntogenError::new("locomotion.path", "the plan's span is not finite or ends before it starts")
            .subject(request.source.id.clone())
            .hint("t0 must be finite and t1, when set, no earlier than t0"));
    }
    let p = request.start.root.position;
    if !p.iter().all(|v| v.is_finite()) || !request.start.root.heading_deg.is_finite() {
        return Err(OntogenError::new("locomotion.path", "the start placement is not finite")
            .subject(request.source.id.clone())
            .hint("the start state's root position and heading must be finite"));
    }
    let mode = request.source.mode.as_str();
    for m in mechanisms() {
        let available = m.modes(request.articulation);
        if available.is_empty() {
            continue;
        }
        if mode == "auto" || available.iter().any(|i| i.mode == mode) {
            return m.plan(request, mode);
        }
    }
    Err(no_mode(request, mode))
}
