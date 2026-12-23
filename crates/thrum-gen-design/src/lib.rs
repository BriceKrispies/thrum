//! `thrum-gen-design`: the Creature Design IR (`ontogen.design/1`) and the authoring layer around
//! it. The contract is `docs/design-ir.md`.
//!
//! ```text
//! anatomy compile -> derive (default design) -> revise (recorded revisions)
//!                 -> resolve (overrides by binding) -> anatomy re-compile -> realize
//!                 -> grammar::measure_shape / check_profile + critique
//! ```
//!
//! * [`id`]: part paths, relation, revision and issue ids, impressions, module ids, part patterns.
//! * [`ir`]: the design types; [`validate`]: their invariants.
//! * [`module`]: construction-module schemas the design is checked against.
//! * [`profile`]: art-direction profiles (`ontogen.artprofile/1`).
//! * [`grammar`]: shape-target resolution, shape proxies and profile checks.
//! * [`derive`]: the default design from plain-data inputs.
//! * [`revise`]: revisions, the transactional apply, the identity guard and diffs.
//! * [`resolve`]: overrides for the second anatomy compile, level masks.
//! * [`critique`]: findings, observations and reports.
//!
//! Everything is deterministic: ordered maps, no clocks, no randomness.

pub mod critique;
pub mod derive;
pub mod ear_outline;
pub mod face;
pub mod grammar;
pub mod head_form;
pub mod id;
pub mod identity;
pub mod ir;
pub mod junction;
pub mod module;
pub mod profile;
pub mod resolve;
pub mod revise;
pub mod validate;

#[cfg(test)]
pub(crate) mod fixture;

pub use critique::{Category, CritiqueReport, Evidence, Finding, FindingSource, Observation, ObservationError, Scope, Verification, OBSERVATION_SCHEMA};
pub use derive::{
    derive, impressions, ArchetypeInput, DeriveError, DeriveInput, DevelopmentInput, IdentityInput, ModuleDeclaration, ParamDeclaration, PartDeclaration,
};
pub use grammar::{check_profile, measure_shape, resolve_shape, RealizedForm, RealizedPart, RealizedSection, ShapeMeasures};
pub use id::{IdError, Impression, IssueId, ModuleId, PartId, PartPattern, RelationId, RevisionId, Subject};
pub use ir::*;
pub use module::{ModuleContext, ModuleRegistry, ModuleSchema, ParamSpec, PartSchema, RegistryError};
pub use profile::{ArtProfile, LoadedProfile, ProfileError, ProfileSet, ARTPROFILE_SCHEMA};
pub use resolve::{resolve_overrides, DesignOverrides, LevelMask, Override, ResolveError};
pub use revise::{
    apply, apply_transaction, diff, Author, AuthorKind, DesignContext, DesignDiff, DesignRevision, ProposedRevision, Rejection, RevisionError, RevisionLog,
    RevisionOp,
};
pub use validate::ValidationError;
