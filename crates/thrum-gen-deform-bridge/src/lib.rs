//! Runs the vendored deformation library (`thrum-gen-deform`) on a creature converted to Thrum's
//! types by `thrum-gen-bridge`, for Thrum poses.
//!
//! The library works in the generator's pose representation: local transforms in the rig's bone
//! order, relative to each parent. Thrum's bone order is the rig's order (`Bridged::bone_ids`),
//! so a Thrum pose converts one bone at a time and no index mapping is needed.

use glam::{Mat3, Mat4, Vec3};
use serde::Serialize;
use std::collections::BTreeMap;
use thiserror::Error;
use thrum_core::skeleton::Pose;
use thrum_gen::Generated;
use thrum_gen_bridge::Bridged;
use thrum_gen_core::{MeshData, OntogenError, Pose as GenPose, RigData, Transform};
use thrum_gen_deform::{helper_pose, DeformSpec, ElementSpec};
use thrum_gen_rig::{articulate, deform_positions, skin_matrices, ControlState};

/// Why a deformer could not be built, or a pose could not be evaluated.
#[derive(Debug, Error)]
pub enum DeformError {
    #[error("the bridged creature does not match the generated one: {0}")]
    Mismatch(String),
    #[error("the pose has {got} bone transforms, the creature has {want} bones")]
    PoseLength { got: usize, want: usize },
    #[error(transparent)]
    Library(#[from] OntogenError),
}

/// Positions and normals of a deformed surface, one entry per vertex in mesh order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Deformed {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

/// What the vendored library set up for one creature.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DeformStats {
    /// Elements of the recommended spec (every kind).
    pub elements: usize,
    /// Elements that shape regions: blend, relax, volume, preserve, skin.
    pub regions: usize,
    /// Corrective elements (rig-driven correctives).
    pub correctives: usize,
    /// Twist helper bones the spec added to the rig.
    pub helper_bones: usize,
    /// Corrective morph targets the fit produced.
    pub fitted_targets: usize,
    /// Samples the fit evaluated, over all correctives.
    pub fit_samples: usize,
    /// Binding issues and notes the library reported at build.
    pub issues: usize,
    /// The fit error, when the correctives could not be fitted. Deformation still runs without them.
    pub fit_error: Option<String>,
}

/// Build-time data for one generated creature: the library deformer under the recommended spec,
/// and the edited rig and mesh that the linear-blend comparison uses.
pub struct Deformer {
    reference: thrum_gen_deform::Deformer,
    /// Bone count of the generated rig (Thrum bone count); helpers are appended after it.
    bone_count: usize,
    /// Bind locals of the generated rig, used for bones a short pose does not provide.
    bind: Vec<Transform>,
    /// The rig after the spec's edits, helper bones included.
    rig: RigData,
    /// The mesh after the spec's weight edits.
    mesh: MeshData,
    stats: DeformStats,
}

impl Deformer {
    /// Resolve the recommended deform spec for the creature and build the library deformer.
    ///
    /// The articulation is derived here from the generated graph, rig and mesh, as the runtime
    /// does. Fails if the bridged creature does not correspond to the generated one, or if the
    /// library rejects the spec.
    pub fn new(generated: &Generated, bridged: &Bridged) -> Result<Self, DeformError> {
        let rig = &generated.rig;
        let mesh = &generated.mesh;
        let n = rig.bones.len();
        if n == 0 {
            return Err(DeformError::Mismatch("the rig has no bones".into()));
        }
        if bridged.bone_ids.len() != n || bridged.skeleton.bones.len() != n {
            return Err(DeformError::Mismatch(format!(
                "{} bone ids and {} skeleton bones for {} rig bones",
                bridged.bone_ids.len(),
                bridged.skeleton.bones.len(),
                n
            )));
        }
        if let Some((i, (id, bone))) = bridged.bone_ids.iter().zip(&rig.bones).enumerate().find(|(_, (id, bone))| *id != &bone.id) {
            return Err(DeformError::Mismatch(format!("bone {i} is `{id}` in the bridge and `{}` in the rig", bone.id)));
        }
        if bridged.mesh.vertices.len() != mesh.positions.len() {
            return Err(DeformError::Mismatch(format!("{} bridged vertices for {} generated vertices", bridged.mesh.vertices.len(), mesh.positions.len())));
        }

        let articulation = articulate(&generated.graph, rig, Some(mesh))?;
        let spec = DeformSpec::recommended(&articulation, mesh, rig);
        let reference = thrum_gen_deform::Deformer::new(mesh, rig, &articulation, &spec)?;

        let (fitted_targets, fit_error) = match reference.corrective_targets() {
            Ok(targets) => (targets.len(), None),
            Err(e) => (0, Some(e.message)),
        };
        let fit_samples: usize = reference.fit_reports().map(|r| r.iter().map(|f| f.samples.len()).sum()).unwrap_or(0);
        let elements = &reference.spec().elements;
        let correctives = elements.iter().filter(|e| matches!(e.spec, ElementSpec::Corrective(_))).count();
        let helpers = elements.iter().filter(|e| matches!(e.spec, ElementSpec::Helper(_))).count();
        let stats = DeformStats {
            elements: elements.len(),
            regions: elements.len() - correctives - helpers,
            correctives,
            helper_bones: reference.rig().bones.len().saturating_sub(n),
            fitted_targets,
            fit_samples,
            issues: reference.issues().len(),
            fit_error,
        };

        let edited_rig = reference.rig().clone();
        let edited_mesh = reference.mesh().clone();
        Ok(Deformer { reference, bone_count: n, bind: rig.bones.iter().map(|b| b.bind_local).collect(), rig: edited_rig, mesh: edited_mesh, stats })
    }

    /// Deformed model-space positions and normals for a Thrum pose (local transforms in Thrum bone
    /// order), one per vertex in mesh order. Uses the library's reference surface.
    pub fn deform(&self, pose: &Pose, out: &mut Deformed) -> Result<(), DeformError> {
        if pose.local.len() != self.bone_count {
            return Err(DeformError::PoseLength { got: pose.local.len(), want: self.bone_count });
        }
        let surface = self.reference.deform(&self.generator_pose(pose), &ControlState::new());
        out.positions.clear();
        out.positions.extend_from_slice(&surface.positions);
        out.normals.clear();
        out.normals.extend_from_slice(&surface.normals);
        Ok(())
    }

    /// Plain linear-blend skinning of the same mesh, for comparison. A pose shorter than the rig
    /// takes bind transforms for the missing bones; extra transforms are ignored.
    pub fn skin_linear(&self, pose: &Pose, out: &mut Deformed) {
        let full = helper_pose(&self.rig, &self.generator_pose(pose));
        let skin = skin_matrices(&self.rig, &full);
        out.positions.clear();
        out.positions.extend(deform_positions(&self.mesh, &skin));
        out.normals.clear();
        let mats: Vec<Mat4> = skin.iter().map(Mat4::from_cols_array).collect();
        for (i, bind_normal) in self.mesh.normals.iter().enumerate() {
            let mut blended = Mat3::ZERO;
            match (self.mesh.joints.get(i), self.mesh.weights.get(i)) {
                (Some(joints), Some(weights)) => {
                    for k in 0..4 {
                        if let Some(m) = mats.get(joints[k] as usize) {
                            blended += Mat3::from_mat4(*m) * weights[k];
                        }
                    }
                }
                _ => blended = Mat3::IDENTITY,
            }
            let n = normal_matrix(blended) * Vec3::from_array(*bind_normal);
            out.normals.push(n.try_normalize().unwrap_or(Vec3::Y).to_array());
        }
    }

    /// What the library set up for this creature at build.
    pub fn stats(&self) -> DeformStats {
        self.stats.clone()
    }

    /// Thrum pose to the generator's pose: each bone's local transform, missing bones at bind.
    fn generator_pose(&self, pose: &Pose) -> GenPose {
        let locals = (0..self.bone_count)
            .map(|i| match pose.local.get(i) {
                Some(x) => Transform { translation: x.t.to_array(), rotation: x.r.to_array(), scale: [1.0; 3] },
                None => self.bind[i],
            })
            .collect();
        GenPose { locals, morphs: BTreeMap::new() }
    }
}

/// The library's normal matrix: inverse transpose, or the matrix itself when it is singular.
fn normal_matrix(m: Mat3) -> Mat3 {
    let det = m.determinant();
    if det.abs() > 1e-12 && det.is_finite() {
        m.inverse().transpose()
    } else {
        m
    }
}
