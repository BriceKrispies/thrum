//! Deterministic critique of a creature (docs/design-ir.md, section 10).
//!
//! ```text
//! mesh + part table --thrum_gen_mesh::analysis--> MeshAnalysis --+
//! silhouette + semantic renders --visual--> ViewMeasure -------+--validators--> Finding --> CritiqueReport
//! skinned pose set --deform--> PoseResult ---------------------+
//! external observations (JSON) --CritiqueReport::observe-------> separate list
//! ```
//!
//! Everything but the renders is a pure function of its inputs, so the same creature gives the
//! same report, and an issue's id (hash of validator id and subject) is the same on every run and
//! independent of the order findings are produced in. Until synthesis builds a design of its own,
//! the subjects are part ids from the mesh part table and the design is stood up from that table
//! ([`design::design_from_parts`]); a real `CreatureDesign` can be passed to [`prepare`], and the
//! relation-based checks (attachments from `AttachedTo` / `EmergesFrom`, expected overlaps) run
//! only then.
//!
//! * [`visual`]: render-based measurements (silhouette, holes, per-part visibility).
//! * [`validators`]: measurements to findings, with the table of validators, bands and sources.
//! * [`deform`]: the pose set, skinning and the deformation validators.
//! * [`design`]: the part table and the design a critique runs against.

pub mod deform;
pub mod design;
pub mod validators;
pub mod visual;

use deform::{deformation_findings, PoseResult, PoseSummary};
use design::{default_profile, design_from_parts, table_from_design, PartTable, Who};
use thrum_gen_core::{MeshData, OntogenError, Result};
use thrum_gen_design::{CreatureDesign, CritiqueReport, Finding, LoadedProfile, Observation};
use thrum_gen_mesh::analysis::{analyse, AnalysisOptions, MeshAnalysis};
use validators::{attachment_pairs, attachment_pairs_to_options, geometry_findings, silhouette_findings, AttachPair, Inputs};
use visual::ViewMeasure;

/// The measurements and context every validator reads, built from a mesh alone (no GPU).
pub struct Prepared {
    pub table: PartTable,
    pub profile: LoadedProfile,
    pub pairs: Vec<AttachPair>,
    pub analysis: MeshAnalysis,
    /// A design was passed in: relation-based checks run.
    pub from_design: bool,
}

/// Measure `mesh` and stand up the design its findings are about. With `design` the relations of
/// that design name the attachments; without, the part table does.
pub fn prepare(mesh: &MeshData, who: &Who, design: Option<&CreatureDesign>) -> Result<Prepared> {
    let profile = default_profile()?;
    let part_ids: Vec<String> = if mesh.part_ids.is_empty() { vec!["body".to_string()] } else { mesh.part_ids.clone() };
    let table = match design {
        Some(d) => table_from_design(&part_ids, d),
        None => design_from_parts(&part_ids, who, &profile)?,
    };
    let pairs = attachment_pairs(&part_ids, design);
    let analysis = analyse(mesh, &AnalysisOptions { attachments: attachment_pairs_to_options(&pairs), ..AnalysisOptions::default() });
    Ok(Prepared { table, profile, pairs, analysis, from_design: design.is_some() })
}

impl Prepared {
    pub fn inputs(&self) -> Inputs<'_> {
        Inputs { analysis: &self.analysis, table: &self.table, profile: &self.profile, from_design: self.from_design }
    }
}

/// Run every validator over the measurements: geometry (B, C, D, G), the views (A) and the poses
/// (F). Category E, surface, belongs to another stage. Returns the report, whose findings are
/// sorted by issue id, and the per-pose summaries.
pub fn assemble(prepared: &Prepared, views: &[ViewMeasure], poses: &[PoseResult]) -> Result<(CritiqueReport, Vec<PoseSummary>)> {
    let inp = prepared.inputs();
    let mut findings: Vec<Finding> = geometry_findings(&inp, &prepared.pairs);
    findings.extend(silhouette_findings(&inp, views));
    let (deformation, summaries) = deformation_findings(&inp, &prepared.pairs, poses);
    findings.extend(deformation);
    let hash = prepared.table.design.hash()?;
    Ok((CritiqueReport::new(hash, findings), summaries))
}

/// Validate and merge observations given as JSON (one observation or an array) into `report`.
/// Nothing is merged unless every observation is acceptable.
pub fn observe_json(report: &mut CritiqueReport, design: &CreatureDesign, value: serde_json::Value) -> Result<()> {
    let invalid = |errors: Vec<String>| {
        OntogenError::new("command.invalid_param", format!("the observations are not acceptable: {}", errors.join("; ")))
            .subject("observations")
            .hint("each observation follows ontogen.observation/1 and is about a part, relation or the design the critique ran against")
    };
    let parsed = Observation::parse(value).map_err(|e| invalid(e.iter().map(ToString::to_string).collect()))?;
    report.observe(design, parsed).map_err(|e| invalid(e.iter().map(ToString::to_string).collect()))
}
