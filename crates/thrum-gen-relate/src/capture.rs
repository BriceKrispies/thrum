//! Capturing a physical state (docs/motion-relationships.md section 2): the base control
//! snapshot with rates, the root, each support's contact state and the measurement of the pose it
//! shows. The input is the document form of a start state, so a state can come from a performance
//! at a time (`thrum_gen_perform::start_state_doc_at`) or from a realised posture
//! ([`state_of_realised`]).

use crate::context::RelateContext;
use crate::measure::{measure_state, Measured, RootFrame, StateView};
use crate::realise::RealisedPosture;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_graph::SupportState;
use thrum_gen_motion::{Placement, StartStateDoc, SupportStartDoc, SupportStateDoc};
use thrum_gen_perform::{observe_pose, Observed};
use thrum_gen_rig::{expand_attitudes_dense, solve_pose_planned, ControlState, SolveOptions, SolveScratch};

/// Where a state came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StateOrigin {
    /// Built by hand or sampled from a file: no history.
    Pose {},
    /// The realisation of a posture.
    Posture { posture: String },
}

/// Everything decided from a snapshot of the body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhysicalState {
    /// The base layer: channels and rates after expansion, root, supports with their contact
    /// states (planted, resting, swinging with progress, free).
    pub start: StartStateDoc,
    /// What the pose shows: support states, rests touching, loads, balance.
    pub measured: Measured,
    pub origin: StateOrigin,
}

/// Observe a control state (channels as `ChannelTable` ids) under a root; `expand` runs the
/// attitude expansion first (a state taken from a performance is already expanded).
pub fn observe_channels(ctx: &RelateContext, channels: &BTreeMap<String, f32>, root: &RootFrame, expand: bool) -> Observed {
    let state = ControlState { values: channels.clone() };
    let (mut dense, _) = ctx.plan.table.dense(&state);
    if expand {
        expand_attitudes_dense(&ctx.plan, &mut dense);
    }
    let solved = solve_pose_planned(&ctx.plan, ctx.rig, &dense, &SolveOptions::default(), &mut SolveScratch::new());
    observe_pose(ctx.art, ctx.rig, &solved.pose, &root.transform(), 0.0)
}

/// The channels a control state comes to after attitude expansion, every one that is not neutral.
pub fn expanded_channels(ctx: &RelateContext, control: &BTreeMap<String, f32>) -> BTreeMap<String, f32> {
    let (mut dense, _) = ctx.plan.table.dense(&ControlState { values: control.clone() });
    expand_attitudes_dense(&ctx.plan, &mut dense);
    ctx.plan.table.sparse(&dense).values
}

/// Capture the state a start-state document describes.
pub fn capture(ctx: &RelateContext, start: StartStateDoc, origin: StateOrigin) -> PhysicalState {
    let root = RootFrame { origin: start.root.position, heading_deg: start.root.heading_deg };
    let obs = observe_channels(ctx, &start.channels, &root, false);
    let view = StateView { observed: &obs, root, control: Some(&start.channels), previous: None };
    let measured = measure_state(ctx, &view, None);
    PhysicalState { start, measured, origin }
}

/// The start-state document of a realised posture: expanded channels, no rates, every support in
/// the state the posture holds it in.
pub fn state_of_realised(ctx: &RelateContext, r: &RealisedPosture) -> StartStateDoc {
    let channels = expanded_channels(ctx, &r.control);
    let obs = observe_channels(ctx, &channels, &r.root, false);
    let supports = r
        .supports
        .iter()
        .map(|s| {
            let position = match s.state {
                SupportState::Free => obs.supports.iter().find(|o| o.effector == s.support).map_or(s.position, |o| o.contact),
                _ => s.position,
            };
            SupportStartDoc {
                support: s.support.clone(),
                state: match s.state {
                    SupportState::Planted => SupportStateDoc::Planted { position },
                    SupportState::Resting => SupportStateDoc::Resting { position },
                    SupportState::Free => SupportStateDoc::Free { position },
                },
            }
        })
        .collect();
    StartStateDoc {
        channels,
        rates: BTreeMap::new(),
        root: Placement { position: r.root.origin, heading_deg: r.root.heading_deg },
        root_velocity: [0.0; 3],
        yaw_rate_deg: 0.0,
        supports,
        gait: None,
        clocks: BTreeMap::new(),
    }
}
