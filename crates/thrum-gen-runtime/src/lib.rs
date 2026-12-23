//! `thrum-gen-runtime`: orchestration of the creature pipeline.
//!
//! * [`creature`] — canonical operations on a `CreatureDocument` (no GPU, no mesh).
//! * [`synth`] — derived-artifact synthesis with content-addressed caching.
//! * [`depgraph`] — the dependency graph that decides what a change invalidates.
//! * [`reload`] — hot reloading with staged regeneration and last-known-good retention.
//! * [`session`] — species lookup, in-memory creatures, the lazily created renderer, view state.
//! * [`commands`] — the single command layer used by the CLI, the service and the studio.
//! * [`demo`] — the end-to-end demonstration scenario, expressed purely as commands.
//! * [`design`] — the Creature Design IR as synthesis drives it: profiles, the recorded revision
//!   log, the designed compile, realized part measurements (docs/design-ir.md).
//! * [`eval`], [`qc`], [`silhouette`] — the visual evaluation harness, quality control and the CPU
//!   silhouette analysis they share (docs/verification.md).

pub mod annotate;
pub mod cache;
pub mod commands;
pub mod creature;
pub mod critique;
pub mod demo;
pub mod depgraph;
pub mod design;
pub mod diagnostics;
pub mod eval;
pub mod evaluation;
pub mod headform;
pub mod image;
pub mod qc;
pub mod reference;
pub mod reload;
pub mod session;
pub mod silhouette;
pub mod synth;

pub use commands::{execute, registry, run, serve, CommandRequest, CommandResponse};
pub use session::{RenderOptions, SceneItem, Session, ViewState};
