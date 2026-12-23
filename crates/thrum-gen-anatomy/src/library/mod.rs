//! The construction library (docs/design-ir.md, section 8).
//!
//! Every structure of a body plan is realized by one construction module, picked by the
//! structure's kind and the body plan ([`ModulePlan`]). A module owns, for the parts it realizes:
//!
//! - its parameter schema ([`ConstructionModule::schema`]: units, ranges, defaults, bindings);
//! - the parts and relations it declares into the design ([`ConstructionModule::declare`]), read
//!   from the first compile;
//! - its construction ([`ConstructionModule::build`]), called at three stages of the compile: the
//!   node piece of a structure (skeleton, masses, landmarks), the graph-wide parts passes (lofts,
//!   foot cages, overlaps, grounding) and the designed body form (sections). Every contribution is
//!   tagged with its form level, so a level mask is exact;
//! - its realized geometry per part ([`ConstructionModule::realize`]), which relation validators
//!   measure, and its own checks ([`ConstructionModule::validate`]);
//! - the deformation behaviour it expects ([`ConstructionModule::deformation`]).
//!
//! The trait differs from the sketch in the contract in three ways: `schema` returns owned specs
//! (they carry strings), `build` takes the compile stage it is called at, and `realize` exposes the
//! per-part geometry the contract's `Realized` stands for.

pub(crate) mod biped_trunk;
pub(crate) mod clump;
pub(crate) mod ear;
pub(crate) mod eye_socket;
pub(crate) mod eyelid;
pub(crate) mod face;
pub use face::face_measures;
pub(crate) mod fin;
pub(crate) mod fur;
pub(crate) mod hand;
pub(crate) mod haunch;
pub(crate) mod head_form;
pub(crate) mod hoof;
pub(crate) mod horn;
pub(crate) mod joint_deformation;
pub(crate) mod juvenile_proportions;
pub(crate) mod paw;
pub(crate) mod quadruped_trunk;
pub(crate) mod shoulder_transition;
pub(crate) mod skull_muzzle;
pub(crate) mod soft_tissue_overlap;
pub(crate) mod tail;
pub(crate) mod vertebrate_limb;
pub(crate) mod wing;

use crate::form::{Forms, Probe};
use crate::overrides::{Adjust, Applied};
use crate::piece::{Ctx, ParentGeom, Piece};
use crate::spec::Params;
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::species::StructureDef;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Anchor, Blob, FormChain, OntogenError, Result, Segment, SpeciesDefinition, StructureKind};
use thrum_gen_design::{
    Band, Binding, Category, CreatureDesign, Evidence, Finding, FormLevel, JointRange, ModuleContext, ModuleDeclaration, ModuleId, ModuleRegistry,
    ModuleSchema, ParamDeclaration, ParamSpec, Part, PartDeclaration, PartId, RegionClass, Relation, RelationKind, Source, Spring, Subject, Unit,
};

/// Pseudo-structure of `Binding::Structure` for inputs of the archetype solve itself.
pub const DESIGN_STRUCTURE: &str = "design";

// ------------------------------------------------------------------ the contract

/// A construction module (docs/design-ir.md, section 8).
pub(crate) trait ConstructionModule: Sync {
    fn id(&self) -> ModuleId;
    /// Region classes it realizes and structure kinds body plans pick it for.
    fn context(&self) -> ModuleContext;
    fn schema(&self) -> Vec<ParamSpec>;
    /// Parameter lists by part kind, for modules whose parts do not share one list (the face).
    fn part_schemas(&self) -> Vec<thrum_gen_design::PartSchema> {
        Vec::new()
    }
    /// Parts and relations this module owns in the creature compiled in `cx`.
    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared;
    /// Construction at one stage of the compile; returns the contributions it made, by level.
    fn build(&self, stage: Stage<'_, '_>) -> Result<Built>;
    /// Realized geometry of one of its parts.
    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom>;
    /// Module-specific checks on the realized anatomy.
    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding>;
    /// Expected joint, soft-tissue, spring and facial behaviour of its parts.
    fn deformation(&self, cx: &DeclareCtx<'_>) -> DeformationSpec;
}

/// What a module declares: its parts and the relations it owns.
#[derive(Clone, Debug, Default)]
pub(crate) struct Declared {
    pub parts: Vec<PartDeclaration>,
    pub relations: Vec<Relation>,
}

/// Expected deformation behaviour (merged into the design's `DeformationDesign`).
#[derive(Clone, Debug, Default)]
pub(crate) struct DeformationSpec {
    pub joints: BTreeMap<PartId, JointRange>,
    pub soft_tissue: BTreeMap<PartId, f32>,
    pub springs: BTreeMap<PartId, Spring>,
    pub facial: BTreeMap<String, f32>,
}

/// The first compile, as modules read it to declare their parts.
pub(crate) struct DeclareCtx<'a> {
    pub species: &'a SpeciesDefinition,
    pub graph: &'a AnatomyGraph,
    /// Final structure parameters, by structure index.
    pub params: &'a [Option<Params>],
    /// The archetype's form controls.
    pub forms: &'a Forms,
    pub growth: f32,
    pub plan: &'a ModulePlan,
    /// Parts declared by the modules declared before this one.
    pub known: &'a std::collections::BTreeSet<PartId>,
}

impl DeclareCtx<'_> {
    pub fn params_of(&self, structure: &str) -> Option<&Params> {
        let i = self.species.body_plan.structures.iter().position(|s| s.id == structure)?;
        self.params[i].as_ref()
    }
    /// Nodes this module realizes, in graph order.
    pub fn nodes_of(&self, module: &dyn ConstructionModule) -> Vec<&AnatomyNode> {
        let id = module.id();
        self.graph.nodes.iter().filter(|n| self.plan.module_of(&n.structure).is_some_and(|m| m.id() == id)).collect()
    }
    pub fn node(&self, id: &str) -> Option<&AnatomyNode> {
        self.graph.nodes.iter().find(|n| n.id == id)
    }
    /// The realized form chain `id`.
    pub fn chain(&self, id: &str) -> Option<&FormChain> {
        self.graph.form.as_ref()?.chains.iter().find(|c| c.id == id)
    }
}

/// What module validators read.
pub(crate) struct ValidateCtx<'a> {
    pub design: &'a CreatureDesign,
    pub graph: &'a AnatomyGraph,
    pub module: ModuleId,
}

impl ValidateCtx<'_> {
    /// The design parts this module realizes.
    pub fn parts(&self) -> impl Iterator<Item = &Part> {
        self.design.plan.parts.values().filter(move |p| p.module == self.module)
    }
}

// ------------------------------------------------------------------ build stages

/// The node piece of one structure (the left or centre version; right nodes are mirrors).
pub(crate) struct PieceStage<'a> {
    pub structure: &'a StructureDef,
    pub params: &'a Params,
    pub parent: &'a AnatomyNode,
    pub parent_params: &'a Params,
    /// Parent anchor the piece hangs from, its segment and the parent's section there.
    pub anchor_name: &'a str,
    pub anchor: &'a Anchor,
    pub segment: &'a Segment,
    pub pg: &'a ParentGeom,
    /// Node id of the piece being built.
    pub node: &'a str,
    pub ctx: &'a Ctx<'a>,
    pub out: Option<Piece>,
}

/// Graph-wide passes after every node is placed, in the order the compile runs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PartsPass {
    /// Foot cages (before the thinness floors, and again once the feet are final).
    FootCages,
    /// Bridge masses embedded into what carries them (`Overlaps`).
    Embed,
    /// Feet set on the ground (`Supports`).
    Ground,
    /// Designed lofts of ears, horns, fins and tails.
    Lofts,
}

pub(crate) struct PartsStage<'a> {
    pub pass: PartsPass,
    pub nodes: &'a mut [AnatomyNode],
    pub designs: Option<&'a BTreeMap<String, String>>,
    pub plan: &'a ModulePlan,
    pub applied: &'a Applied,
    /// The face vocabulary values of the compile.
    pub face: &'a face::FaceSpec,
    /// Repairs recorded by the pass.
    pub repairs: Vec<thrum_gen_core::Repair>,
    /// Level tags of what the pass added.
    pub levels: Levels,
}

/// The designed sections of the chains a module owns.
pub(crate) struct FormStage<'a> {
    pub graph: &'a AnatomyGraph,
    pub torso: &'a AnatomyNode,
    /// The trunk as already laid out (limbs and tails branch from it).
    pub probe: Option<&'a Probe>,
    pub node: &'a AnatomyNode,
    /// The final parameters of the node's structure.
    pub params: Option<&'a Params>,
    pub forms: &'a Forms,
    pub designs: &'a BTreeMap<String, String>,
    pub applied: &'a Applied,
    pub out: Vec<FormChain>,
}

pub(crate) enum Stage<'s, 'a> {
    Piece(&'s mut PieceStage<'a>),
    Parts(&'s mut PartsStage<'a>),
    Form(&'s mut FormStage<'a>),
}

/// One contribution of a module to a node.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Item {
    Blob(String),
    Part(String),
}

/// Contributions by structure id, tagged with their form level.
#[derive(Clone, Debug, Default)]
pub(crate) struct Built {
    pub tags: Vec<(Item, FormLevel)>,
}

impl Built {
    pub fn none() -> Built {
        Built::default()
    }
    /// Tag every mass and part of `piece` with `classify(item)`.
    pub fn of_piece(piece: &Piece, classify: &dyn Fn(&Item) -> FormLevel) -> Built {
        let mut tags = Vec::new();
        for b in &piece.blobs {
            let item = Item::Blob(b.name.clone());
            tags.push((item.clone(), classify(&item)));
        }
        for p in &piece.parts {
            let item = Item::Part(p.name.clone());
            tags.push((item.clone(), classify(&item)));
        }
        Built { tags }
    }
}

/// Level tags of the whole compile: `(structure id, item) -> level`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Levels {
    pub tags: BTreeMap<(String, Item), FormLevel>,
}

impl Levels {
    pub fn add(&mut self, structure: &str, built: Built) {
        for (item, level) in built.tags {
            self.tags.insert((structure.to_string(), item), level);
        }
    }
    pub fn level(&self, structure: &str, item: &Item) -> FormLevel {
        self.tags.get(&(structure.to_string(), item.clone())).copied().unwrap_or(FormLevel::Primary)
    }
}

// ------------------------------------------------------------------ realized geometry

/// Realized geometry of one part, as relation and module validators measure it.
#[derive(Clone, Debug)]
pub(crate) struct PartGeom {
    /// Where the part starts (its root, attachment or junction).
    pub root: Vec3,
    /// Where it ends.
    pub tip: Vec3,
    /// Direction at the root (unit).
    pub dir: Vec3,
    /// Size of the root (an equivalent radius), for relative measures.
    pub size: f32,
    /// Node whose volume the part is (`None`: the whole graph).
    pub node: Option<usize>,
    /// Restrict the volume to these segments and masses of the node (`None`: all of them).
    pub segments: Option<Vec<usize>>,
    pub blobs: Option<Vec<usize>>,
    /// Realized sections root to tip, for parts that are a stretch of a form chain.
    pub sections: Vec<thrum_gen_core::FormSection>,
    /// The volume is the head's primary form (`thrum_gen_design::head_form`), for archetypes with
    /// a face cage: the head surface the mesh is built on.
    pub head_form: bool,
}

impl PartGeom {
    pub fn of_node(graph: &AnatomyGraph, node: usize) -> Option<PartGeom> {
        let n = graph.nodes.get(node)?;
        let first = n.segments.first()?;
        let last = n.segments.last()?;
        let (a, b) = (Vec3::from_array(first.start), Vec3::from_array(last.end));
        Some(PartGeom {
            root: a,
            tip: b,
            dir: crate::geom::normalize_or(Vec3::from_array(first.end) - a, Vec3::Y),
            size: first.radii_start[0].max(first.radii_start[1]),
            node: Some(node),
            segments: None,
            blobs: None,
            sections: Vec::new(),
            head_form: false,
        })
    }

    /// Only segment `i` of the node.
    pub fn of_segment(graph: &AnatomyGraph, node: usize, i: usize) -> Option<PartGeom> {
        let s = graph.nodes.get(node)?.segments.get(i)?;
        let (a, b) = (Vec3::from_array(s.start), Vec3::from_array(s.end));
        Some(PartGeom {
            root: a,
            tip: b,
            dir: crate::geom::normalize_or(b - a, Vec3::Y),
            size: s.radii_start[0].max(s.radii_start[1]),
            node: Some(node),
            segments: Some(vec![i]),
            blobs: Some(Vec::new()),
            sections: Vec::new(),
            head_form: false,
        })
    }

    /// The masses of the node whose names satisfy `pick`, rooted at the first one.
    pub fn of_blobs(graph: &AnatomyGraph, node: usize, pick: &dyn Fn(&Blob) -> bool) -> Option<PartGeom> {
        let n = graph.nodes.get(node)?;
        let idx: Vec<usize> = n.blobs.iter().enumerate().filter(|(_, b)| pick(b) && !b.subtract).map(|(i, _)| i).collect();
        let b = n.blobs.get(*idx.first()?)?;
        let c = Vec3::from_array(b.center);
        let axis = Vec3::from_array(b.axes[1]);
        Some(PartGeom {
            root: c,
            tip: c + axis * b.radii[1],
            dir: axis,
            size: b.radii.iter().copied().fold(f32::MAX, f32::min),
            node: Some(node),
            segments: Some(Vec::new()),
            blobs: Some(idx),
            sections: Vec::new(),
            head_form: false,
        })
    }

    /// Sections `range` of a form chain.
    pub fn of_sections(sections: &[thrum_gen_core::FormSection], node: Option<usize>) -> Option<PartGeom> {
        let first = sections.first()?;
        let last = sections.last()?;
        Some(PartGeom {
            root: Vec3::from_array(first.center),
            tip: Vec3::from_array(last.center),
            dir: crate::geom::normalize_or(Vec3::from_array(first.tangent), Vec3::Z),
            size: section_size(first),
            node,
            segments: None,
            blobs: None,
            sections: sections.to_vec(),
            head_form: false,
        })
    }

    /// Signed distance from `p` to the part's volume (negative inside).
    pub fn distance(&self, graph: &AnatomyGraph, p: Vec3) -> f32 {
        if self.head_form {
            if let Some(f) = thrum_gen_design::head_form::HeadForm::from_graph(graph) {
                return f.solid_world(p);
            }
        }
        if !self.sections.is_empty() {
            return sections_distance(&self.sections, p);
        }
        let Some(n) = self.node.and_then(|i| graph.nodes.get(i)) else {
            return graph.nodes.iter().map(|n| crate::geom::volume_distance(&n.segments, &n.blobs, None, p)).fold(f32::MAX, f32::min);
        };
        let segs: Vec<Segment> = match &self.segments {
            Some(idx) => idx.iter().filter_map(|i| n.segments.get(*i).cloned()).collect(),
            None => n.segments.clone(),
        };
        let blobs: Vec<Blob> = match &self.blobs {
            Some(idx) => idx.iter().filter_map(|i| n.blobs.get(*i).cloned()).collect(),
            None => n.blobs.clone(),
        };
        crate::geom::volume_distance(&segs, &blobs, None, p)
    }
}

/// Equivalent radius of a section: the geometric mean of half-width and mean half-height.
pub(crate) fn section_size(s: &thrum_gen_core::FormSection) -> f32 {
    (s.half_width.max(0.0) * 0.5 * (s.top + s.bottom).max(0.0)).sqrt()
}

/// Approximate signed distance from `p` to a swept chain of sections (elliptic sections, negative
/// inside), measured in the plane of the nearest section.
pub(crate) fn sections_distance(sections: &[thrum_gen_core::FormSection], p: Vec3) -> f32 {
    let mut best = f32::MAX;
    for s in sections {
        let c = Vec3::from_array(s.center);
        let t = crate::geom::normalize_or(Vec3::from_array(s.tangent), Vec3::Z);
        let up = crate::geom::normalize_or(Vec3::from_array(s.up), Vec3::Y);
        let side = crate::geom::normalize_or(t.cross(up), Vec3::X);
        let o = p - c;
        let along = o.dot(t);
        let (x, y) = (o.dot(side), o.dot(up));
        let h = if y >= 0.0 { s.top } else { s.bottom }.max(1e-6);
        let w = s.half_width.max(1e-6);
        let rho = ((x / w).powi(2) + (y / h).powi(2)).sqrt();
        let scale = if rho > 1e-9 { (x * x + y * y).sqrt() / rho } else { w.min(h) };
        let radial = (rho - 1.0) * scale;
        let d = radial.max(along.abs() - 0.5 * w.min(h));
        best = best.min(d);
    }
    best
}

// ------------------------------------------------------------------ the module plan

/// Every module of the library.
pub(crate) fn modules() -> [&'static dyn ConstructionModule; 28] {
    [
        &juvenile_proportions::MODULE,
        &quadruped_trunk::MODULE,
        &biped_trunk::MODULE,
        &biped_trunk::SOLE_MODULE,
        &skull_muzzle::MODULE,
        &face::MUZZLE,
        &face::MOUTH,
        &face::CHEEK,
        &eye_socket::MODULE,
        &eyelid::MODULE,
        &ear::ROUND,
        &ear::PRICKED,
        &ear::LEAF,
        &ear::FLOPPY,
        &horn::MODULE,
        &fin::MODULE,
        &vertebrate_limb::MODULE,
        &wing::MODULE,
        &shoulder_transition::MODULE,
        &haunch::MODULE,
        &joint_deformation::MODULE,
        &paw::MODULE,
        &hoof::MODULE,
        &hand::MODULE,
        &clump::MODULE,
        &fur::MODULE,
        &tail::MODULE,
        &soft_tissue_overlap::MODULE,
    ]
}

/// The schema of every module, for design validation and `SetModule` revisions.
pub fn registry() -> ModuleRegistry {
    let mut r = ModuleRegistry::new();
    for m in modules() {
        r.register(ModuleSchema { id: m.id(), context: m.context(), params: m.schema(), parts: m.part_schemas() })
            .expect("library module schemas are distinct and well formed");
    }
    r
}

/// Ids of every module in the library.
pub fn module_ids() -> Vec<ModuleId> {
    modules().iter().map(|m| m.id()).collect()
}

pub(crate) fn module(id: &ModuleId) -> Option<&'static dyn ConstructionModule> {
    modules().into_iter().find(|m| &m.id() == id)
}

/// Which module realizes each structure of a body plan, and the modules that act on the whole
/// body (proportion rules, soft tissue, joints, extremity details).
#[derive(Clone)]
pub(crate) struct ModulePlan {
    by_structure: BTreeMap<String, &'static dyn ConstructionModule>,
    /// One weight-bearing limb structure: the upright station table and its region names.
    pub biped: bool,
    pub trunk: quadruped_trunk::TrunkPlan,
    /// Some structure attaches to the torso's `flank` socket (a middle limb pair): the torso
    /// places that socket only then, so bodies without one keep their anchors.
    pub flank: bool,
}

impl std::fmt::Debug for ModulePlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.by_structure.iter().map(|(s, m)| (s, m.id()))).finish()
    }
}

impl ModulePlan {
    /// The plan of `species` with the part designs in force (`ear` decides the ear module).
    pub fn new(species: &SpeciesDefinition, params: &[Option<Params>], designs: &BTreeMap<String, String>) -> ModulePlan {
        // The trunk follows the number of weight-bearing limb structures (a pair is one).
        let pairs = thrum_gen_core::body_plan::weight_bearing_structures(species);
        let pitch = species
            .body_plan
            .structures
            .iter()
            .position(|s| s.kind == StructureKind::Torso && s.parent.is_none())
            .and_then(|i| params.get(i)?.as_ref())
            .map_or(0.0, |p| p.get("pitch"));
        let plan = quadruped_trunk::TrunkPlan::of(pairs, pitch);
        let biped = plan == quadruped_trunk::TrunkPlan::Upright;
        let trunk: &'static dyn ConstructionModule = match plan {
            quadruped_trunk::TrunkPlan::Horizontal => &quadruped_trunk::MODULE,
            quadruped_trunk::TrunkPlan::Upright => &biped_trunk::MODULE,
            quadruped_trunk::TrunkPlan::Sole => &biped_trunk::SOLE_MODULE,
        };
        let mut by_structure = BTreeMap::new();
        for s in &species.body_plan.structures {
            let m: Option<&'static dyn ConstructionModule> = match s.kind {
                StructureKind::Torso | StructureKind::Neck => Some(trunk),
                StructureKind::Head | StructureKind::Brow => Some(&skull_muzzle::MODULE),
                StructureKind::Jaw => Some(&face::MOUTH),
                StructureKind::Eye => Some(&eye_socket::MODULE),
                StructureKind::Eyelid => Some(&eyelid::MODULE),
                StructureKind::Ear => Some(ear::for_design(designs.get("ear").map(String::as_str).unwrap_or(""))),
                StructureKind::Horn => Some(&horn::MODULE),
                StructureKind::Fin => Some(&fin::MODULE),
                StructureKind::Limb if wing::is_wing(&s.role) => Some(&wing::MODULE),
                StructureKind::Limb => Some(&vertebrate_limb::MODULE),
                StructureKind::Tail => Some(&tail::MODULE),
                StructureKind::Digit => None,
            };
            if let Some(m) = m {
                by_structure.insert(s.id.clone(), m);
            }
        }
        let flank = species.body_plan.structures.iter().any(|s| s.anchor.as_deref() == Some("flank"));
        ModulePlan { by_structure, biped, trunk: plan, flank }
    }

    pub fn module_of(&self, structure: &str) -> Option<&'static dyn ConstructionModule> {
        self.by_structure.get(structure).copied()
    }

    /// Modules in declaration order: one entry per distinct structure module, then the modules
    /// that refine them, then the body-wide ones (which relate parts the others declare).
    pub fn declaring(&self) -> Vec<&'static dyn ConstructionModule> {
        let mut out: Vec<&'static dyn ConstructionModule> = Vec::new();
        for m in self.by_structure.values() {
            if !out.iter().any(|o| o.id() == m.id()) {
                out.push(*m);
            }
        }
        for m in [
            &face::MUZZLE as &'static dyn ConstructionModule,
            &face::MOUTH,
            &face::CHEEK,
            &shoulder_transition::MODULE,
            &haunch::MODULE,
            &joint_deformation::MODULE,
            &paw::MODULE,
            &hoof::MODULE,
            &hand::MODULE,
            &clump::MODULE,
            &fur::MODULE,
            &juvenile_proportions::MODULE,
            &soft_tissue_overlap::MODULE,
        ] {
            if !out.iter().any(|o| o.id() == m.id()) {
                out.push(m);
            }
        }
        out
    }
}

/// The modules that take part in a parts pass, in the order they run.
pub(crate) fn parts_modules(plan: &ModulePlan, pass: PartsPass) -> Vec<&'static dyn ConstructionModule> {
    match pass {
        PartsPass::FootCages | PartsPass::Ground => vec![&paw::MODULE],
        PartsPass::Embed => vec![&soft_tissue_overlap::MODULE],
        PartsPass::Lofts => {
            let mut out: Vec<&'static dyn ConstructionModule> = Vec::new();
            for m in plan.by_structure.values() {
                if !out.iter().any(|o| o.id() == m.id()) {
                    out.push(*m);
                }
            }
            out
        }
    }
}

/// A module swap from a revision (`SetModule`), as construction inputs.
pub(crate) fn swap_module(out: &mut Applied, before: &Part, to: &ModuleId) -> Result<()> {
    if &before.module == to {
        return Ok(());
    }
    if let (Some(_), Some(design)) = (ear::design_of(&before.module), ear::design_of(to)) {
        out.designs.insert("ear".to_string(), design.to_string());
        return Ok(());
    }
    let foot = |m: &ModuleId| -> Option<f32> {
        if m == &paw::MODULE.id() {
            Some(0.0)
        } else if m == &hoof::MODULE.id() {
            Some(1.0)
        } else {
            None
        }
    };
    if let (Some(_), Some(form)) = (foot(&before.module), foot(to)) {
        if let Some(structure) = before.anatomy.first().map(|n| structure_of_node(n)) {
            out.structure.entry(structure).or_default().insert("foot_form".to_string(), Adjust::Set(form));
            return Ok(());
        }
    }
    Err(OntogenError::new(
        "design.module_swap",
        format!("part `{}` cannot be realized by `{to}` instead of `{}`: no construction swaps them", before.id, before.module),
    )
    .subject(before.id.to_string()))
}

// ------------------------------------------------------------------ shared helpers

/// The structure id of a node id (`ear.left` -> `ear`).
pub(crate) fn structure_of_node(node: &str) -> String {
    node.strip_suffix(".left").or_else(|| node.strip_suffix(".right")).unwrap_or(node).to_string()
}

/// A part id, or `None` when the text is not a valid id (such a part is not declared).
pub(crate) fn pid(s: &str) -> Option<PartId> {
    PartId::new(s).ok()
}

/// The coarse part id of a limb node, as the mesh names it: `leg.front.left` is `limb.fore.left`.
pub(crate) fn limb_part(node: &str) -> String {
    let side = if node.ends_with(".left") {
        ".left"
    } else if node.ends_with(".right") {
        ".right"
    } else {
        ""
    };
    let stem = if node.starts_with("leg.front") {
        "limb.fore"
    } else if node.starts_with("leg.hind") {
        "limb.hind"
    } else if node.starts_with("arm") {
        "limb.arm"
    } else if let Some(pair) = node.strip_prefix("leg.").and_then(|r| r.split('.').next()).filter(|r| !matches!(*r, "left" | "right")) {
        // A further pair of legs on the same trunk (`leg.mid.left`) is its own part.
        return format!("limb.{}{side}", pair.replace(['/', ' '], "_"));
    } else if node.starts_with("leg") {
        "limb.leg"
    } else {
        return format!("limb.{}", node.replace(['/', ' '], "_"));
    };
    format!("{stem}{side}")
}

/// The part a node is realized as (structure-level), the way the mesh names node vertices.
pub(crate) fn node_part(graph: &AnatomyGraph, node: &AnatomyNode) -> Option<PartId> {
    let side = match node.side {
        thrum_gen_core::Side::Left => ".left",
        thrum_gen_core::Side::Right => ".right",
        thrum_gen_core::Side::Center => "",
    };
    let text = match node.kind {
        StructureKind::Torso => "body/trunk".to_string(),
        StructureKind::Neck => "body/neck".to_string(),
        StructureKind::Head => "head".to_string(),
        StructureKind::Jaw => "head/jaw".to_string(),
        StructureKind::Tail => "tail".to_string(),
        StructureKind::Limb => limb_part(&node.id),
        StructureKind::Eye => format!("head/eye{side}"),
        StructureKind::Eyelid => format!("head/eye{side}/lid.{}", if node.id.starts_with("lid.lower") { "lower" } else { "upper" }),
        StructureKind::Ear => format!("head/ear{side}"),
        StructureKind::Horn => format!("head/horn{side}"),
        StructureKind::Brow => format!("head/brow{side}"),
        StructureKind::Fin | StructureKind::Digit => {
            let parent = node.parent.as_deref().and_then(|p| graph.nodes.iter().find(|n| n.id == p))?;
            let base = node_part(graph, parent)?;
            format!("{base}/{}", node.id)
        }
    };
    pid(&text)
}

/// Index of node `id`.
pub(crate) fn node_index(graph: &AnatomyGraph, id: &str) -> Option<usize> {
    graph.nodes.iter().position(|n| n.id == id)
}

/// Mirror relations `right` <- `left` for every declared `.left` part with a declared counterpart.
pub(crate) fn mirror_relations(parts: &[PartDeclaration]) -> Vec<Relation> {
    let mut out = Vec::new();
    for p in parts.iter().filter(|p| p.id.as_str().contains(".left")) {
        if let Some(right) = p.id.mirrored().filter(|r| parts.iter().any(|q| &q.id == r)) {
            out.push(Relation::new(RelationKind::Mirrors { plane: thrum_gen_design::MirrorPlane::Sagittal }, right, p.id.clone()));
        }
    }
    out
}

/// A parameter spec.
pub(crate) fn spec(name: &str, unit: Unit, range: (f32, f32), default: f32, binding: Binding) -> ParamSpec {
    ParamSpec { name: name.to_string(), unit, range: Band(range.0, range.1), default, binding }
}

pub(crate) fn structure_binding(structure: &str, param: &str) -> Binding {
    Binding::Structure { structure: structure.to_string(), param: param.to_string() }
}

pub(crate) fn form_binding(chain: &str, region: &str, control: &str) -> Binding {
    Binding::Form { chain: chain.to_string(), region: region.to_string(), control: control.to_string() }
}

pub(crate) fn part_binding(node: &str, part: &str, field: &str) -> Binding {
    Binding::Part { node: node.to_string(), part: part.to_string(), field: field.to_string() }
}

/// A part declaration whose parameters follow `schema`: each `(name, value, source, binding)`
/// takes the unit and range of its spec. Every schema parameter must be given.
#[allow(clippy::too_many_arguments)]
pub(crate) fn declare_part(
    schema: &[ParamSpec],
    id: PartId,
    level: FormLevel,
    class: RegionClass,
    anatomy: Vec<String>,
    protected: bool,
    values: Vec<(&str, f32, Source, Binding)>,
) -> PartDeclaration {
    let params = values
        .into_iter()
        .map(|(name, value, source, binding)| {
            let s = schema.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("`{name}` is not in the module schema"));
            (name.to_string(), ParamDeclaration { value, range: s.range, unit: s.unit, source, binding })
        })
        .collect();
    PartDeclaration { id, level, class, anatomy, params, protected }
}

/// Scale the masses named `name` (exactly, or `name.left`/`name.right`) of `piece` along their own
/// axes by `[width, length, height]`, an axis being the length axis when it is most aligned with
/// `forward`, the width axis when most aligned with X, the height axis otherwise.
pub(crate) fn scale_masses(piece: &mut Piece, name: &str, forward: Vec3, k: [f32; 3]) {
    for b in piece.blobs.iter_mut().filter(|b| b.name == name) {
        for j in 0..3 {
            let a = Vec3::from_array(b.axes[j]);
            let (x, f) = (a.dot(Vec3::X).abs(), a.dot(forward).abs());
            let up = (1.0 - x * x - f * f).max(0.0).sqrt();
            let which = if f >= x && f >= up {
                1
            } else if x >= up {
                0
            } else {
                2
            };
            b.radii[j] *= k[which];
        }
    }
}

/// `[width, length, height]` factors of a `Binding::Part` with fields `width`, `length`, `height`.
pub(crate) fn dims_override(applied: &Applied, node: &str, part: &str) -> Option<[f32; 3]> {
    let get = |f: &str| applied.part(node, part, f).map(|a| a.factor());
    let (w, l, h) = (get("width"), get("length"), get("height"));
    (w.is_some() || l.is_some() || h.is_some()).then(|| [w.unwrap_or(1.0), l.unwrap_or(1.0), h.unwrap_or(1.0)])
}

/// A uniform `size` factor of a `Binding::Part`.
pub(crate) fn size_override(applied: &Applied, node: &str, part: &str) -> Option<f32> {
    applied.part(node, part, "size").map(|a| a.factor())
}

// ------------------------------------------------------------------ findings

/// A deterministic finding of module `module` on `part`.
pub(crate) fn module_finding(module: &ModuleId, check: &str, part: &PartId, category: Category, summary: String) -> Finding {
    Finding::deterministic(&format!("module.{module}.{check}"), Subject::Part(part.clone()), category, thrum_gen_core::Severity::Warning)
        .summary(summary)
        .violating(&format!("{module}.{check}"))
        .scope_part(part)
}

/// `value` against `band` as evidence.
pub(crate) fn measured(metric: &str, value: f32, band: (f32, f32)) -> Evidence {
    Evidence::measured(metric, value, Band(band.0, band.1))
}

/// Run every module's validator over the design's parts.
pub fn validate_modules(design: &CreatureDesign, graph: &AnatomyGraph) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut seen: Vec<ModuleId> = Vec::new();
    for part in design.plan.parts.values() {
        if seen.contains(&part.module) {
            continue;
        }
        seen.push(part.module.clone());
        if let Some(m) = module(&part.module) {
            out.extend(m.validate(&ValidateCtx { design, graph, module: m.id() }));
        }
    }
    out
}

/// The realized geometry of a design part, from the module that realizes it.
pub(crate) fn realize(design: &CreatureDesign, graph: &AnatomyGraph, part: &PartId) -> Option<PartGeom> {
    let p = design.part(part)?;
    module(&p.module)?.realize(p, graph)
}

// ------------------------------------------------------------------ compile hooks

/// Modules that refine every node piece after its own module built it (fur clumps).
pub(crate) fn refine_piece(st: &mut PieceStage<'_>) -> Result<Built> {
    clump::MODULE.build(Stage::Piece(st))
}

/// Structure parameters a module's parameter group scales (`length` of a limb is its three bones).
fn param_group(kind: StructureKind, name: &str) -> Option<&'static [&'static str]> {
    match kind {
        StructureKind::Limb => vertebrate_limb::param_group(name),
        StructureKind::Tail => tail::param_group(name),
        _ => None,
    }
}

/// Apply the `Binding::Structure` overrides to the solved structure parameters.
pub(crate) fn apply_structure(species: &SpeciesDefinition, params: &mut [Option<Params>], applied: &Applied) -> Result<()> {
    for (structure, adjustments) in &applied.structure {
        let unbound = |what: String| {
            OntogenError::new("design.override_unbound", what).subject(structure.clone()).hint("the structure or parameter does not exist in this body plan")
        };
        let i = species.body_plan.structures.iter().position(|s| &s.id == structure).ok_or_else(|| unbound(format!("no structure `{structure}`")))?;
        let kind = species.body_plan.structures[i].kind;
        let Some(p) = params[i].as_mut() else { continue };
        for (name, a) in adjustments {
            let single = [name.as_str()];
            let names: &[&str] = match param_group(kind, name) {
                Some(g) => g,
                None => &single,
            };
            for n in names {
                if !p.has(n) {
                    return Err(unbound(format!("structure `{structure}` has no parameter `{n}`")));
                }
                p.set(n, a.apply(p.get(n)));
            }
        }
    }
    Ok(())
}

/// Every module's declarations and expected deformation for the creature compiled in `cx`'s
/// graph. Modules declare in [`ModulePlan::declaring`] order, each seeing the parts declared
/// before it.
pub(crate) fn declare_all(
    species: &SpeciesDefinition,
    graph: &AnatomyGraph,
    params: &[Option<Params>],
    forms: &Forms,
    growth: f32,
    plan: &ModulePlan,
) -> (Vec<ModuleDeclaration>, thrum_gen_design::DeformationDesign) {
    let mut known = std::collections::BTreeSet::new();
    let mut declarations = Vec::new();
    let mut behavior = thrum_gen_design::DeformationDesign::default();
    for m in plan.declaring() {
        let cx = DeclareCtx { species, graph, params, forms, growth, plan, known: &known };
        let d = m.declare(&cx);
        let spec = m.deformation(&cx);
        known.extend(d.parts.iter().map(|p| p.id.clone()));
        behavior.joints.extend(spec.joints);
        behavior.soft_tissue.extend(spec.soft_tissue);
        behavior.springs.extend(spec.springs);
        behavior.facial.extend(spec.facial);
        declarations.push(ModuleDeclaration { module: m.id(), parts: d.parts, relations: d.relations });
    }
    // Relations name parts of other modules; a part a body plan does not have is not related.
    for d in &mut declarations {
        d.relations.retain(|r| known.contains(&r.a) && known.contains(&r.b));
    }
    behavior.joints.retain(|p, _| known.contains(p));
    behavior.soft_tissue.retain(|p, _| known.contains(p));
    behavior.springs.retain(|p, _| known.contains(p));
    (declarations, behavior)
}

/// Remove every mass and part above the level mask (docs/design-ir.md, section 5), by the level
/// each module tagged it with. Bones, anchors and landmarks stay: the skeleton is primary.
pub(crate) fn apply_mask(graph: &mut AnatomyGraph, levels: &Levels, mask: thrum_gen_design::LevelMask) {
    for n in &mut graph.nodes {
        let structure = n.structure.clone();
        n.blobs.retain(|b| mask.includes(levels.level(&structure, &Item::Blob(b.name.clone()))));
        n.parts.retain(|p| mask.includes(levels.level(&structure, &Item::Part(p.name.clone()))));
    }
}
