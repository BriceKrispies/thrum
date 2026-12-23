//! `thrum-gen-development`: event-sourced developmental simulation.
//!
//! A creature's history is an ordered log of `EventEnvelope`s. This crate turns a log into a
//! `DevelopmentState` (eagerly, one event at a time, with [`apply_event`], or lazily over a whole
//! log with [`replay`]), expresses the phenotype for a state, and explains or compares states
//! through the causal ledger.
//!
//! Besides the phenotype, a state yields derived personality axes ([`express_personality`]) and the
//! developmental milestones reached so far ([`milestones`]).
//!
//! All simulation arithmetic is `Fx` fixed point.

mod apply;
mod env;
mod explain;
mod log;
mod step;
mod util;
mod validate;

pub use apply::{apply_event, initial_state, ApplyOutcome};
pub use env::{express_personality, express_phenotype, expression_env, milestones};
pub use explain::{diff_states, explain, ExplainInput, Explanation, StateDiff, ValueChange};
pub use log::{insert_event, replay, truncate_log, InsertOutcome};
pub use validate::validate_event;
