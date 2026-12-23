//! `thrum-gen-deform`: how the surface follows the skeleton (`docs/deformation.md`).
//!
//! The spec stores decisions by meaning: which regions blend, relax or keep their shape, how skin
//! weights are adjusted, which twist helpers and correctives exist and what drives them. The
//! [`Deformer`] resolves those decisions against a creature, evaluates the reference surface
//! ([`Deformer::deform`]) and the runtime surface ([`Deformer::deform_runtime`]: linear blend
//! plus corrective morphs), fits correctives, measures surfaces and reports findings. The crate
//! does no GPU work; the only file access is [`write_document`].

mod budget;
mod deformer;
mod driver;
mod findings;
mod fit;
mod linalg;
mod measure;
mod metrics;
mod poseset;
mod recommend;
mod reference;
mod revise;
mod rigedit;
mod sculpt;
mod select;
mod spec;
mod suggest;
mod topo;
mod validate;

pub use budget::{BudgetReport, DroppedTarget, MergedGroup};
pub use deformer::{DeformedSurface, Deformer};
pub use driver::evaluate_driver;
pub use findings::{findings, findings_with, merge_findings, CoveredSpan, DeformFinding, DriverJoint, RegionRef, ValidatedPose};
pub use fit::{CachedFit, DegenerateNote, FitCache, FitReport, SampleFit};
pub use metrics::{AttachMetrics, DeformMetrics, MeasureContext, MetricOptions, PairMetrics, PartDriver, PartMetrics, Place, RegionMetrics, VertexScalars};
pub use poseset::{format_value, pose_set, quick_pose_set, state_name, NamedPose, PoseClass};
pub use revise::{
    apply_op, apply_revision, parse_document, preview_revision, preview_revision_scoped, resolve, spec_hash, write_document, AddElement, AddSculpt, DeformOp,
    DeformRevision, MetricChange, MoveElement, Patch, PoseScope, RemoveElement, RemoveSculpt, RevisionPreview, Rollback, SetBudget, SetDriver, SetElement,
    SetFitSamples, SetRecipe, SetSculpt, SetSelector,
};
pub use rigedit::{apply_rig_edits, helper_pose};
pub use select::selection_mask;
pub use spec::*;
pub use validate::{valid_id, validate, validate_document};
