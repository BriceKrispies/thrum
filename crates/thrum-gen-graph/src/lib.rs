//! `thrum-gen-graph`: the performance graph as data (docs/performance-graph.md, schema
//! `ontogen.graph/1`).
//!
//! The document and its types, typed selectors with their resolution against an articulation,
//! structural validation, compatibility derived from claim ownership, relationship lookup by
//! specificity, and revisions on `thrum_gen_core::revlog`. Nothing here needs a body: realising a
//! posture, classifying a measurement, binding to templates and synthesising a bridge are in
//! `thrum-gen-relate`.

pub mod compat;
pub mod condition;
pub mod diff;
pub mod lookup;
pub mod model;
pub mod node;
pub mod ops;
pub mod posture;
pub mod relationship;
pub mod revise;
pub mod selector;
mod util;
pub mod validate;

pub use compat::{
    compatibility, is_asymmetric, merge_claims, posture_claims, timeline_of, BeatSpan, ClaimSpan, ClaimTimeline, CompatClass, Compatibility, Conflict,
    LayerKey, Need, ResolvedBeats, TimedClaim,
};
pub use condition::{GraphCondition, ReachMoment};
pub use diff::{diff, ElementChange, ElementRef, GraphDiff};
pub use lookup::{candidates, is_explicit, recovery, selector_score, specificity, Candidate, CandidateClass, FromState, StateOrigin, ToTarget};
pub use model::{CompatRule, CompatVerdict, Defaults, PerformanceGraph, StyleCondition, StyleSheet, SynthesisMode, GRAPH_SCHEMA};
pub use node::*;
pub use ops::{apply_primitive, expand, phase_path, split_phase_path, GraphOp, RepertoireRef, RepertoireSource};
pub use posture::*;
pub use relationship::*;
pub use revise::{
    adopt, apply, branch, canonical_document, diff_revisions, document_hash, load_document, parse_document, preview, resolve, resolve_active, resolve_at,
    rollback, validate_document, write_document, Applied, Context, GraphDocument, GraphDraft, GraphLog, GraphRevision, Preview, LOG_PREFIX,
};
pub use selector::{girdle_index, Domain, DomainKind, GirdleRef, PlanSet, ResolveEnv, Resolved, Selector, Unmatched, Want};
pub use util::is_graph_slug;
pub use validate::{graph_style_key, resolve_phase_ops, validate, validate_with_templates, Finding, ResolvedPhases, REL_STYLE_KEYS};
