//! The physical body of a generated creature (docs/physics.md, section 4).
//!
//! The body description is built eagerly, from the bridged skeleton and skinned mesh and the
//! generator's per-vertex tissue. The strength and settle checks are simulated on first request
//! ([`Body::report`]) and cached with the body, so every creature that shares the body shares the
//! run.
use std::sync::OnceLock;
use thrum_core::skeleton::Skeleton;
use thrum_gen_core::{AnatomyGraph, Diagnostic, MeshData, RigData};
use thrum_physics::{PhysicalBodyDesc, PhysicsReport, SkinClass, TissueInput};

/// A physical body, its skeleton (for the controller) and its lazily computed check report.
#[derive(Debug)]
pub(crate) struct Body {
    pub desc: PhysicalBodyDesc,
    skeleton: Skeleton,
    report: OnceLock<Result<PhysicsReport, String>>,
}

impl Body {
    /// The strength and settle checks, simulated on the first call.
    pub fn report(&self) -> &Result<PhysicsReport, String> {
        self.report.get_or_init(|| thrum_physics::inspect(&self.desc, &self.skeleton))
    }
}

/// Build the body description of a generated creature. Errors name the stage that failed.
pub(crate) fn build(graph: &AnatomyGraph, mesh: &MeshData, rig: &RigData) -> Result<Body, String> {
    let bridged = thrum_gen_bridge::bridge(graph, mesh, rig).map_err(|e| format!("cannot bridge the body for physics: {e}"))?;
    let tissue = if mesh.tissue.len() == bridged.mesh.vertices.len() {
        TissueInput::from_generated(&mesh.tissue, &mesh.zones, &mesh.zone_names, SkinClass::Fur)
    } else {
        TissueInput::flesh()
    };
    let desc = PhysicalBodyDesc::build(&bridged.skeleton, &bridged.mesh, &tissue)?;
    Ok(Body { desc, skeleton: bridged.skeleton, report: OnceLock::new() })
}

/// The diagnostic for a body that could not be built or checked.
pub(crate) fn failure(message: String) -> Diagnostic {
    Diagnostic::warning("physics.build", message)
}
