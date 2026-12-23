//! `thrum-gen-relate`: the performance graph on a body (docs/performance-graph.md).
//!
//! [`RelateContext`] is the body a graph is read against, with every selector resolved once.
//! [`measure_state`] reads a physical state from an observed frame, [`classify`] says which
//! postures it is inside, [`realise`] finds the control state and the support places that make a
//! posture true on a body, and [`posture_performance`] turns the result into a performance every
//! `motion.*` command can show.

mod bridge;
mod capture;
mod classify;
mod context;
mod inertial;
mod measure;
mod perform;
mod realise;
mod reason;
mod resolve;

pub use bridge::{baseline, capture_realised, synthesize, synthesize_styled, Bridge, Check, PhaseTiming, SynthesisReport};
pub use capture::{capture, expanded_channels, observe_channels, state_of_realised, PhysicalState, StateOrigin};
pub use classify::{classify, classify_plain, match_posture, pose_distance, ClassifyMemory, PostureMatch};
pub use context::{support_indices, RelateContext, ResolvedPosture, RestGeometry};
pub use inertial::{inertialize, ChannelOffset, Inertial, InertialContext, RootOffset};
pub use measure::{
    body_attitude, bone_matrix, measure_state, rest_centre, Measured, Previous, RestReading, RootFrame, StateView, SupportReading, PLANT_LOAD,
    SUPPORT_TOUCH_LEN, UNPLANT_LOAD,
};
pub use perform::{posture_performance, HOLD_SECONDS};
pub use realise::{realise, realise_attempt, Attempt, RealiseResiduals, RealisedBody, RealisedPosture, RealisedRest, RealisedSupport, ITERATIONS};
pub use reason::{Reason, ReasonKind, Remedy};
pub use resolve::{
    canonical_posture_state, check_graph, continuity_test, generic_relationship, resolve, BridgePlan, Considered, GraphBinding, MechanismKind, Outcome,
    PlanOrigin, PostureBinding, RelationshipBinding, RequestInfo, Resolution, ResolveCache, ResolveOptions, Resolved, Target, Work, RELATE_VERSION,
};
