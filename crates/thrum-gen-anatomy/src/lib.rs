//! `thrum-gen-anatomy`: the body-plan grammar compiler.
//!
//! [`compile_anatomy`] turns a species' declarative body plan plus the current
//! phenotype, development state and art direction into an [`AnatomyGraph`], the
//! single coordinate system the mesh, rig, materials and animation are derived
//! from. The grammar, parameters, anchors, masses, landmarks and invariants are
//! specified in `docs/geometry.md`; the organism model in `docs/organism.md`.
//!
//! [`compile_designed`] compiles the same creature with its Creature Design IR
//! (docs/design-ir.md): the first pass compiles as [`compile_anatomy`] does and
//! derives the default design from the construction library's declarations
//! ([`library`]); a second pass, when the caller passes overrides resolved from a
//! revised design or a level mask, compiles with them applied where each binding
//! has its construction meaning. [`validate_relations`] and [`validate_modules`]
//! check a design against a realized graph.
//!
//! All geometry is computed with a fixed sequence of `f32` operations, so a
//! given input always produces the same graph on the same build and target.

mod anchors;
mod art;
mod build;
mod design;
mod form;
mod geom;
mod grammar;
pub mod library;
mod metrics;
mod overrides;
mod piece;
mod relations;
mod repair;
mod spec;
mod validate;

pub use anchors::{migrate_anchors, resolve_anchor, topology_hash, ResolvedAnchor};
pub use art::ART_DEFAULTS;
pub use design::{amplified, feature_gain, FAMILY_PREFIX, GESTURE_GAIN, JUVENILE_PREFIX, MIN_VISIBLE_CREST, MIN_VISIBLE_HORN, MOTIF_GAIN, MOTIF_REST};
pub use library::{face_measures, module_ids, registry, validate_modules};
pub use metrics::{body_metrics, tissue_density, BodyMetrics, CONTACT_PRESSURE_LIMIT, LIMB_STRESS_LIMIT, NECK_STRESS_LIMIT};
pub use relations::validate_relations;

use crate::art::{wrap_env, Art, Shape};
use crate::library::vertebrate_limb::is_support;
use crate::library::{Levels, ModulePlan};
use crate::overrides::Applied;
use crate::piece::Ctx;
use crate::spec::Params;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::expr::{eval_str, Expr};
use thrum_gen_core::{
    has_errors, AnatomyGraph, ArtDirection, DevelopmentState, Diagnostic, Fx, OntogenError, Phenotype, Result, Severity, SpeciesDefinition, StructureKind,
};
use thrum_gen_design::{
    ArchetypeInput, CreatureDesign, DeriveInput, DesignOverrides, DevelopmentInput, IdentityInput, LevelMask, LoadedProfile, SurfaceDesign,
};

fn invalid(diags: Vec<Diagnostic>) -> OntogenError {
    let mut subjects: Vec<String> = Vec::new();
    for d in diags.iter().filter(|d| d.severity == Severity::Error) {
        for s in &d.subjects {
            if !subjects.contains(s) {
                subjects.push(s.clone());
            }
        }
    }
    let codes: Vec<&str> = diags.iter().filter(|d| d.severity == Severity::Error).map(|d| d.code.as_str()).collect();
    OntogenError::new("anatomy.invalid", format!("the body plan violates anatomical rules: {}", codes.join(", ")))
        .subjects(subjects)
        .hint("see the attached diagnostics and docs/geometry.md")
        .with_diagnostics(diags)
}

/// Evaluate the species integrity constraints; each one below zero is an
/// `anatomy.proportion` error naming its structures.
fn integrity(species: &SpeciesDefinition, phenotype: &Phenotype, env: &dyn Fn(&str) -> Option<Fx>) -> Result<Vec<Diagnostic>> {
    let mut out = Vec::new();
    for c in &species.integrity {
        let value = eval_str(&c.expr, env).map_err(|e| e.subject(c.id.clone()))?;
        if value < Fx::ZERO {
            let inputs: Vec<String> = Expr::parse(&c.expr)?
                .variables()
                .into_iter()
                .filter_map(|v| {
                    let key = v.strip_prefix("p.")?;
                    phenotype.get(key).map(|x| format!("{v} = {x}"))
                })
                .collect();
            let mut d = Diagnostic::error("anatomy.proportion", format!("integrity `{}` failed ({value} < 0): {} [{}]", c.id, c.message, inputs.join(", ")));
            for s in &c.structures {
                d = d.subject(s.clone());
            }
            out.push(d.hint(format!("`{}` must evaluate to at least 0", c.expr)));
        }
    }
    Ok(out)
}

/// Contact-breadth factor of each supporting limb structure from its load share:
/// a limb carrying more than an equal share stands on a broader foot.
fn load_factors(species: &SpeciesDefinition, graph: &AnatomyGraph) -> BTreeMap<String, f32> {
    let m = body_metrics(graph);
    let n = m.load_share.len().max(1) as f32;
    let mut sums: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    for node in graph.nodes.iter().filter(|x| x.kind == StructureKind::Limb && is_support(&x.role)) {
        if let Some(s) = m.load_share.get(&node.id) {
            let e = sums.entry(node.structure.clone()).or_insert((0.0, 0.0));
            e.0 += s;
            e.1 += 1.0;
        }
    }
    let mut out = BTreeMap::new();
    for s in &species.body_plan.structures {
        if let Some((sum, count)) = sums.get(&s.id) {
            let share = sum / count.max(1.0);
            // Breadth grows with the fourth root of the share, so contact area grows with its square root.
            out.insert(s.id.clone(), (share * n).max(0.0).sqrt().sqrt().clamp(0.85, 1.2));
        }
    }
    out
}

/// Compile the species body plan for the given phenotype, development state and art direction.
///
/// `env` resolves every expression variable (`p.*`, `trait.*`, `adapt.*`,
/// `cond.*`, `growth`, …); `art.<group>.<field>` and `shape.<axis>` are resolved
/// here as well. Fails with `anatomy.invalid` (diagnostics attached) when a
/// grammar rule or an anatomical invariant is violated and no bounded repair
/// fixes it; expression errors are returned as they are, with the structure
/// added to the subjects.
///
/// This is the compile without design overrides and with every form level.
pub fn compile_anatomy(
    species: &SpeciesDefinition,
    phenotype: &Phenotype,
    env: &dyn Fn(&str) -> Option<Fx>,
    state: &DevelopmentState,
    art: &ArtDirection,
) -> Result<AnatomyGraph> {
    Ok(compile_pass(species, phenotype, env, state, art, &Applied::none())?.graph)
}

/// What a design-aware compile needs besides the creature: who it is (the design's identity),
/// its personality, the art-direction profile, its surface design (material regions and
/// markings, from the material stage), the overrides resolved from its revised design and the
/// form levels to realize.
pub struct DesignInputs<'a> {
    pub profile: &'a LoadedProfile,
    pub identity: &'a IdentityInput,
    /// Personality axes `0..1`.
    pub personality: &'a BTreeMap<String, f32>,
    pub surface: &'a SurfaceDesign,
    /// `thrum_gen_design::resolve_overrides(default, revised)`; empty for the default design.
    pub overrides: &'a DesignOverrides,
    pub mask: LevelMask,
}

/// Compile with the Creature Design IR (docs/design-ir.md, section 1).
///
/// The first pass is [`compile_anatomy`]'s; the construction library's declarations of that
/// graph derive the creature's default design. When `inputs` carries overrides (resolved by the
/// caller from the revised design against this default design) or a level mask other than
/// `all`, a second pass compiles with them applied: structure bindings after the archetype solve,
/// solve targets and youth in it, form bindings on the chain's form controls, part bindings in
/// the modules that build those parts, relation data where the relation has a construction, and
/// module swaps as the design they stand for. Surface, motion and mesh corrections are not
/// anatomy and pass through to the caller in the overrides.
///
/// Returns the realized graph and the default design. Fails like [`compile_anatomy`], with
/// `design.derive` when the declarations contradict each other, and with
/// `design.override_unbound` / `design.module_swap` when an override has no construction.
pub fn compile_designed(
    species: &SpeciesDefinition,
    phenotype: &Phenotype,
    env: &dyn Fn(&str) -> Option<Fx>,
    state: &DevelopmentState,
    art: &ArtDirection,
    inputs: &DesignInputs,
) -> Result<(AnatomyGraph, CreatureDesign)> {
    let first = compile_pass(species, phenotype, env, state, art, &Applied::none())?;
    let design = derive_design(species, state, &first, inputs)?;
    if inputs.overrides.is_empty() && inputs.mask == LevelMask::ALL {
        return Ok((first.graph, design));
    }
    let applied = Applied::new(&design, inputs.overrides, &library::registry(), inputs.mask)?;
    let second = compile_pass(species, phenotype, env, state, art, &applied)?;
    Ok((second.graph, design))
}

/// The default design of a first-pass compile.
fn derive_design(species: &SpeciesDefinition, state: &DevelopmentState, pass: &Pass, inputs: &DesignInputs) -> Result<CreatureDesign> {
    let graph = &pass.graph;
    let solved = graph.design.as_ref();
    let archetype = solved.and_then(|d| species.archetypes.iter().find(|a| a.id == d.archetype));
    let archetype = match archetype {
        Some(a) => ArchetypeInput::from_core(a, solved),
        None => ArchetypeInput {
            id: String::new(),
            targets: BTreeMap::new(),
            forms: BTreeMap::new(),
            gesture: [[0.0; 2]; 4],
            motif: String::new(),
            designs: BTreeMap::new(),
            palettes: Vec::new(),
        },
    };
    let forms = archetype.forms.clone();
    let (declarations, behavior) = library::declare_all(species, graph, &pass.params, &forms, pass.growth, &pass.plan);
    let mut development = DevelopmentInput::from(state);
    // The compile's own growth (the expression environment's), which every module read.
    development.growth = pass.growth;
    let input = DeriveInput {
        identity: inputs.identity.clone(),
        personality: inputs.personality.clone(),
        archetype,
        development,
        declarations,
        surface: inputs.surface.clone(),
        behavior,
        profile: inputs.profile.clone(),
    };
    thrum_gen_design::derive(&input).map_err(|e| OntogenError::new("design.derive", e.to_string()))
}

/// One compile pass: the graph, the final structure parameters, the module plan, the form level
/// of every mass and part, and the growth the pass read.
pub(crate) struct Pass {
    pub graph: AnatomyGraph,
    pub params: Vec<Option<Params>>,
    pub plan: ModulePlan,
    pub growth: f32,
}

fn compile_pass(
    species: &SpeciesDefinition,
    phenotype: &Phenotype,
    env: &dyn Fn(&str) -> Option<Fx>,
    state: &DevelopmentState,
    art: &ArtDirection,
    applied: &Applied,
) -> Result<Pass> {
    let mut diags = grammar::check_species(species, state);
    if has_errors(&diags) {
        return Err(invalid(diags));
    }
    let art = Art::resolve(art);
    let wenv = wrap_env(env, &art);
    let env: &dyn Fn(&str) -> Option<Fx> = &wenv;
    let shape = Shape::from_env(env, &art);
    let growth = env("growth").map(Fx::to_f32).unwrap_or(1.0).clamp(0.0, 1.0);

    let active = grammar::active_structures(species, state);
    let structures = &species.body_plan.structures;
    let mut children: BTreeMap<String, BTreeSet<StructureKind>> = BTreeMap::new();
    for (s, on) in structures.iter().zip(&active) {
        if let (true, Some(parent)) = (*on, &s.parent) {
            children.entry(parent.clone()).or_default().insert(s.kind);
        }
    }
    let mut params = Vec::with_capacity(active.len());
    for (s, on) in structures.iter().zip(&active) {
        if *on {
            let (p, d) = spec::evaluate(s, env)?;
            diags.extend(d);
            params.push(Some(p));
        } else {
            params.push(None);
        }
    }
    diags.extend(integrity(species, phenotype, env)?);
    if has_errors(&diags) {
        return Err(invalid(diags));
    }

    // The archetype's design, solved into the parameters before anything is repaired; then the
    // revised structure parameters on the solved ones.
    let plan = design::solve(species, &mut params, state, env, &art, shape, growth, &children, applied)?;
    library::apply_structure(species, &mut params, applied)?;
    let modules = plan.as_ref().map_or_else(|| ModulePlan::new(species, &params, &BTreeMap::new()), |p| p.modules.clone());
    let gesture = plan.as_ref().map(|p| &p.gesture);
    let designs = plan.as_ref().map(|p| &p.designs);
    let no_load = BTreeMap::new();
    let motif = plan.as_ref().map_or("", |p| p.motif.as_str());
    let no_face = library::face::FaceSpec::none();
    let face = plan.as_ref().map_or(&no_face, |p| &p.face);
    let first = Ctx {
        art: &art,
        shape,
        growth,
        load: &no_load,
        children: &children,
        gesture,
        designs,
        frame: Default::default(),
        motif,
        plan: &modules,
        applied,
        face,
    };
    let (draft, _) = build::build_graph(species, &params, state, &first)?;
    let load = load_factors(species, &draft);
    let ctx =
        Ctx { art: &art, shape, growth, load: &load, children: &children, gesture, designs, frame: Default::default(), motif, plan: &modules, applied, face };
    let (mut graph, info, mut repairs) = repair::build_repaired(species, &mut params, state, &ctx)?;
    repairs.extend(info.inset);
    let levels: Levels = info.levels;
    if let Some(plan) = &plan {
        graph.design = Some(thrum_gen_core::Design {
            archetype: plan.archetype.clone(),
            gesture: info.gesture.unwrap_or_default(),
            ratios: BTreeMap::new(),
            motif: plan.motif.clone(),
            designs: plan.designs.clone(),
        });
    }

    let m = body_metrics(&graph);
    graph.repairs = repairs;
    graph.mass_kg = m.mass_kg;
    graph.center_of_mass = m.center_of_mass;
    graph.art = art.flattened();
    // The face vocabulary: every resolved value, the set ones also as `face.*` art keys for the
    // mesh and material stages, and the contract landmarks.
    if plan.is_some() {
        graph.face = face.resolved();
        graph.art.extend(face.art());
        library::face::add_landmarks(&mut graph);
    }
    if let Some(d) = graph.design.as_mut() {
        d.ratios = BTreeMap::new();
    }
    let ratios = design::measure(&graph);
    if let Some(d) = graph.design.as_mut() {
        d.ratios = ratios;
    }

    // The designed body form comes last: the skeleton, repairs and grounding are final.
    let full = applied.mask == LevelMask::ALL;
    graph.form = if full { form::build(species, &params, &graph, &modules, applied) } else { None };
    // Fur lobes lie on the finished designed surface (tertiary: only with every level).
    if full {
        library::fur::lay(species, &params, &mut graph, applied);
    }
    // Last, against the final bounds: nothing the surface grid cannot resolve.
    let notes = validate::floor_thin(&mut graph);
    graph.repairs.extend(notes);

    diags.extend(validate::check_graph(species, &graph));
    // The trunk was built from the plan the torso's pitch chose; the compiled skeleton must say
    // the same, because every later stage reads the plan from it (`thrum_gen_core::body_plan`).
    let built_upright = modules.trunk == library::quadruped_trunk::TrunkPlan::Upright;
    if built_upright != thrum_gen_core::body_plan::stands_upright(&graph) {
        let e = thrum_gen_core::body_plan::trunk_elevation(&graph).unwrap_or(0.0);
        let msg = if built_upright {
            format!("the trunk was built upright but its pelvis bone rises only {e:.1} degrees (at least {} needed)", thrum_gen_core::body_plan::UPRIGHT_DEG)
        } else {
            format!(
                "the trunk was built horizontal but its pelvis bone rises {e:.1} degrees, which reads as upright (at least {}); only one weight-bearing limb structure can carry an upright trunk",
                thrum_gen_core::body_plan::UPRIGHT_DEG
            )
        };
        let root = species.body_plan.structures.iter().find(|s| s.kind == StructureKind::Torso).map_or("torso", |s| s.id.as_str());
        diags.push(Diagnostic::error("anatomy.trunk_plan", msg).subject(root).hint("change the torso's `pitch` or the line of action"));
    }
    if has_errors(&diags) {
        return Err(invalid(diags));
    }
    // A level mask realizes only the contributions at or below its level: masses and parts
    // above it are left out and the form chains are laid out without the secondary modulations.
    if !full {
        library::apply_mask(&mut graph, &levels, applied.mask);
        graph.form = form::build(species, &params, &graph, &modules, applied);
    }
    Ok(Pass { graph, params, plan: modules, growth })
}

/// Re-check the geometric and functional invariants of an existing graph (for
/// example after loading it): parent order, dimensions, support, symmetry,
/// attachment, bindings, intersection, balance and load. `compile_anatomy`
/// runs the same checks.
/// The grid cell every section and mass is held to (half a medium cell of the creature's largest
/// extent without its ears; ears are held to 1.5 of it).
pub fn thickness_floor_radius(graph: &AnatomyGraph) -> f32 {
    build::min_radius(&graph.nodes)
}

pub fn validate_anatomy(species: &SpeciesDefinition, graph: &AnatomyGraph) -> Vec<Diagnostic> {
    validate::check_graph(species, graph)
}
