//! The evaluation facade (section 11).

use crate::budget::BudgetReport;
use crate::driver::{compile, Compiled};
use crate::fit::{FitCache, FitOutcome, FitReport};
use crate::linalg::v3;
use crate::measure::BindAnalysis;
use crate::metrics::MeasureRest;
use crate::reference::{Plan, Skinned};
use crate::rigedit::edit_rig;
use crate::sculpt::{sculpt_target, SculptTarget};
use crate::select::{resolve_selector, SelectEnv};
use crate::spec::{DeformSpec, ElementSpec, Recipe};
use crate::topo::Topology;
use crate::validate::validate;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use thrum_gen_core::{Diagnostic, MeshData, MorphTarget, OntogenError, Pose, Result, RigData, Severity};
use thrum_gen_rig::{Articulation, ControlState};

/// Positions and normals of a deformed surface, per vertex of the mesh.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct DeformedSurface {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

/// The resolved spec, the edited rig and mesh, rest data, driver tables and the fit cache.
pub struct Deformer {
    pub(crate) mesh: MeshData,
    pub(crate) base_rig: RigData,
    pub(crate) rig: RigData,
    pub(crate) art: Articulation,
    pub(crate) spec: DeformSpec,
    pub(crate) topo: Topology,
    pub(crate) masks: Vec<Option<Vec<f32>>>,
    pub(crate) reference_length: f32,
    pub(crate) diagonal: f32,
    pub(crate) issues: Vec<Diagnostic>,
    pub(crate) plan: Plan,
    pub(crate) drivers: Vec<Option<Compiled>>,
    pub(crate) sculpts: Vec<SculptTarget>,
    pub(crate) geometry_hash: String,
    pub(crate) fit: OnceCell<std::result::Result<FitOutcome, OntogenError>>,
    pub(crate) mesh_full: OnceCell<MeshData>,
    pub(crate) measure_rest: OnceCell<MeasureRest>,
    pub(crate) bind_analysis: RefCell<Option<BindAnalysis>>,
    /// The mesh fields `analyse` reads, reused for every pose.
    pub(crate) scratch: RefCell<Option<MeshData>>,
    pub(crate) fit_cache_in: FitCache,
}

impl Deformer {
    /// Resolve selectors, apply the rig edits and cache rest data. Fails on an invalid spec
    /// (section 12), on a mesh morph using the reserved `corr.` prefix and on a helper on a bone
    /// with no child; binding issues are kept in [`Deformer::issues`].
    pub fn new(mesh: &MeshData, rig: &RigData, art: &Articulation, spec: &DeformSpec) -> Result<Deformer> {
        let mut diags = validate(spec);
        if let Some(m) = mesh.morphs.iter().find(|m| m.name.starts_with("corr.")) {
            diags.push(
                Diagnostic::error("deform.morph_name", format!("the mesh already has a morph `{}` with the reserved prefix `corr.`", m.name))
                    .subject(m.name.clone()),
            );
        }
        if let Some(sig) = &spec.binding.signature {
            if *sig != art.signature {
                diags.push(
                    Diagnostic::warning("deform.signature", format!("the spec was authored against signature `{sig}`, not `{}`", art.signature))
                        .subject(sig.clone()),
                );
            }
        }
        if let Some(first) = diags.iter().find(|d| d.severity == Severity::Error) {
            let code = first.code.clone();
            let subjects: Vec<String> = diags.iter().filter(|d| d.severity == Severity::Error).flat_map(|d| d.subjects.clone()).collect();
            return Err(OntogenError::new(&code, format!("deform spec `{}` is invalid", spec.id))
                .subjects(subjects)
                .hint("fix the listed diagnostics")
                .with_diagnostics(diags));
        }
        let topo = Topology::new(&mesh.positions, &mesh.indices);
        let reference_length = art.reference_length.max(1e-6);
        let (lo, hi) = mesh.bounds();
        let diagonal = (v3(hi) - v3(lo)).length().max(1e-9);
        let mut issues: Vec<Diagnostic> = diags;
        let mut masks: Vec<Option<Vec<f32>>> = Vec::with_capacity(spec.elements.len());
        {
            let env = SelectEnv { mesh, rig, art: Some(art), topo: &topo, reference_length };
            for e in &spec.elements {
                let r = resolve_selector(&env, &e.select, &e.id);
                let any = r.any();
                issues.extend(r.issues);
                masks.push(any.then_some(r.mask));
            }
        }
        let mut edited = mesh.clone();
        let (rig_edited, rig_issues) = edit_rig(rig, &mut edited, spec, &masks, &topo);
        if let Some(e) = rig_issues.iter().find(|d| d.severity == Severity::Error) {
            return Err(OntogenError::new(&e.code, e.message.clone()).subjects(e.subjects.clone()).with_diagnostics(rig_issues));
        }
        issues.extend(rig_issues);
        let specs: Vec<(usize, &ElementSpec, &[f32])> =
            spec.elements.iter().enumerate().filter_map(|(i, e)| masks[i].as_deref().map(|m| (i, &e.spec, m))).collect();
        let plan = Plan::build(&edited, &rig_edited, art, &topo, &specs);
        for p in plan.preserve.iter().filter(|p| p.degenerate) {
            let id = &spec.elements[p.slot].id;
            issues.push(
                Diagnostic::info("deform.degenerate", format!("preserve region `{id}` is too small or flat to fit; the element does nothing"))
                    .subject(id.clone()),
            );
        }
        let mut drivers = Vec::with_capacity(spec.elements.len());
        let mut sculpts = Vec::new();
        {
            let env = SelectEnv { mesh: &edited, rig: &rig_edited, art: Some(art), topo: &topo, reference_length };
            for (i, e) in spec.elements.iter().enumerate() {
                let ElementSpec::Corrective(c) = &e.spec else {
                    drivers.push(None);
                    continue;
                };
                drivers.push(compile(&c.driver, &rig_edited, art, &e.id, &mut issues));
                if let (Recipe::Sculpt(s), Some(mask)) = (&c.recipe, masks[i].as_deref()) {
                    sculpts.push(sculpt_target(&env, i, &s.ops, mask, &mut issues, &e.id));
                }
            }
        }
        Ok(Deformer {
            geometry_hash: mesh.geometry_hash().0,
            mesh: edited,
            base_rig: rig.clone(),
            rig: rig_edited,
            art: art.clone(),
            spec: spec.clone(),
            topo,
            masks,
            reference_length,
            diagonal,
            issues,
            plan,
            drivers,
            sculpts,
            fit: OnceCell::new(),
            mesh_full: OnceCell::new(),
            measure_rest: OnceCell::new(),
            bind_analysis: RefCell::new(None),
            scratch: RefCell::new(None),
            fit_cache_in: FitCache::default(),
        })
    }

    /// Reuse fits from an earlier cache: a corrective whose key is in it is not refitted.
    pub fn with_fit_cache(mut self, cache: FitCache) -> Deformer {
        self.fit_cache_in = cache;
        self.fit = OnceCell::new();
        self.mesh_full = OnceCell::new();
        self
    }

    /// The rig with helper bones (what is exported).
    pub fn rig(&self) -> &RigData {
        &self.rig
    }

    /// The mesh with edited weights and, once the fit succeeds, the corrective morph targets.
    pub fn mesh(&self) -> &MeshData {
        self.mesh_full.get_or_init(|| {
            let mut m = self.mesh.clone();
            if let Ok(targets) = self.corrective_targets() {
                m.morphs.extend(targets);
            }
            m
        })
    }

    /// Binding issues and notes found at build.
    pub fn issues(&self) -> &[Diagnostic] {
        &self.issues
    }

    pub fn spec(&self) -> &DeformSpec {
        &self.spec
    }

    pub fn articulation(&self) -> &Articulation {
        &self.art
    }

    pub fn reference_length(&self) -> f32 {
        self.reference_length
    }

    /// The resolved per-vertex mask of an element, `None` when it selects nothing or is unknown.
    pub fn mask(&self, element: &str) -> Option<&[f32]> {
        let i = self.spec.elements.iter().position(|e| e.id == element)?;
        self.masks[i].as_deref()
    }

    /// The reference surface (stages 1 to 6).
    pub fn deform(&self, pose: &Pose, channels: &ControlState) -> DeformedSurface {
        if self.spec.elements.is_empty() && self.is_bind(pose) {
            return DeformedSurface { positions: self.mesh.positions.clone(), normals: self.mesh.normals.clone() };
        }
        let sk = self.skinned(pose);
        let p = self.reference_full(&sk, channels);
        let n = self.surface_normals(&sk, &p);
        surface(&p, &n)
    }

    pub(crate) fn reference_full(&self, sk: &Skinned, channels: &ControlState) -> Vec<Vec3> {
        let mut p = self.reference_positions(sk, channels);
        self.stage_sculpt(sk, channels, &mut p);
        p
    }

    /// The runtime surface: linear blend over the edited mesh and rig plus the active corrective
    /// morphs applied before skinning.
    pub fn deform_runtime(&self, pose: &Pose, channels: &ControlState) -> DeformedSurface {
        let sk = self.skinned(pose);
        let (p, n) = match self.fit_outcome() {
            Ok(fit) => self.runtime_with(&sk, channels, &fit.targets),
            Err(_) => (sk.p1.clone(), self.lbs_normals(&sk)),
        };
        surface(&p, &n)
    }

    /// The corrective morph targets (`corr.<id>`), fitted once and cached.
    pub fn corrective_targets(&self) -> Result<Vec<MorphTarget>> {
        Ok(self.fit_outcome()?.targets.iter().map(|t| t.morph()).collect())
    }

    pub fn fit_reports(&self) -> Result<Vec<FitReport>> {
        Ok(self.fit_outcome()?.reports.clone())
    }

    pub fn budget_report(&self) -> Result<BudgetReport> {
        Ok(self.fit_outcome()?.budget.clone())
    }

    /// The fit cache after fitting, to pass to a later [`Deformer::with_fit_cache`].
    pub fn fit_cache(&self) -> Result<FitCache> {
        Ok(self.fit_outcome()?.cache.clone())
    }

    /// `{"corr.<id>": w}` for the targets with positive driver weight, at most `max_active`
    /// (largest first, ties by name), in name order.
    pub fn corrective_weights(&self, pose: &Pose, channels: &ControlState) -> BTreeMap<String, f32> {
        let Ok(fit) = self.fit_outcome() else {
            return BTreeMap::new();
        };
        let sk_locals = crate::rigedit::helper_pose(&self.rig, pose).locals;
        self.active(&sk_locals, channels, &fit.targets).into_iter().map(|(k, w)| (fit.targets[k].name.clone(), w)).collect()
    }

    pub(crate) fn fit_outcome(&self) -> Result<&FitOutcome> {
        self.fit.get_or_init(|| self.run_fit()).as_ref().map_err(Clone::clone)
    }
}

pub(crate) fn surface(p: &[Vec3], n: &[Vec3]) -> DeformedSurface {
    DeformedSurface { positions: p.iter().map(|v| v.to_array()).collect(), normals: n.iter().map(|v| v.to_array()).collect() }
}
