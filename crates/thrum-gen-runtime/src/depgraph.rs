//! Dependency-aware regeneration graph.
//!
//! Every resource kind lists what it is computed from. When an input changes,
//! [`invalidated_by`] returns exactly the derived resources that must be
//! regenerated — and nothing else. Both the interactive studio and the
//! headless service use this one graph.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thrum_gen_core::SpeciesDefinition;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    // ---- sources (files or sections of files)
    /// Trait ranges, correlations, trait constraints.
    GeneticsRules,
    /// Life stages, growth, responses, features.
    DevelopmentRules,
    /// Phenotype expressions and integrity constraints.
    PhenotypeRules,
    /// Body plan structures and topology transitions.
    BodyPlan,
    MaterialRules,
    AnimationRules,
    /// Art direction (`ontogen.art/1`): presentation of the anatomy. Never canonical state.
    ArtDirection,
    /// A creature's ordered event log.
    EventLog,
    /// Mesh-generation parameters (quality level, algorithm options).
    MeshParams,
    ShaderSource,
    // ---- derived
    Genome,
    DevelopmentState,
    Phenotype,
    Anatomy,
    Mesh,
    Rig,
    SkinWeights,
    AnimationParams,
    AnimationClips,
    MaterialDescriptor,
    Textures,
    GpuGeometry,
    GpuTextures,
    RenderPipelines,
}

impl Resource {
    pub const ALL: &'static [Resource] = &[
        Resource::GeneticsRules,
        Resource::DevelopmentRules,
        Resource::PhenotypeRules,
        Resource::BodyPlan,
        Resource::MaterialRules,
        Resource::AnimationRules,
        Resource::ArtDirection,
        Resource::EventLog,
        Resource::MeshParams,
        Resource::ShaderSource,
        Resource::Genome,
        Resource::DevelopmentState,
        Resource::Phenotype,
        Resource::Anatomy,
        Resource::Mesh,
        Resource::Rig,
        Resource::SkinWeights,
        Resource::AnimationParams,
        Resource::AnimationClips,
        Resource::MaterialDescriptor,
        Resource::Textures,
        Resource::GpuGeometry,
        Resource::GpuTextures,
        Resource::RenderPipelines,
    ];

    /// Direct inputs of this resource. Sources have none.
    pub fn inputs(self) -> &'static [Resource] {
        use Resource::*;
        match self {
            GeneticsRules | DevelopmentRules | PhenotypeRules | BodyPlan | MaterialRules | AnimationRules | ArtDirection | EventLog | MeshParams
            | ShaderSource => &[],
            Genome => &[GeneticsRules],
            DevelopmentState => &[DevelopmentRules, Genome, EventLog],
            Phenotype => &[PhenotypeRules, Genome, DevelopmentState],
            Anatomy => &[BodyPlan, ArtDirection, Phenotype, DevelopmentState],
            Mesh => &[Anatomy, MeshParams],
            Rig => &[Anatomy],
            SkinWeights => &[Mesh, Rig],
            AnimationParams => &[AnimationRules, Phenotype, DevelopmentState],
            AnimationClips => &[AnimationParams, Rig],
            MaterialDescriptor => &[MaterialRules, Genome, Phenotype, DevelopmentState],
            Textures => &[MaterialDescriptor, Mesh, Anatomy],
            GpuGeometry => &[Mesh, SkinWeights],
            GpuTextures => &[Textures],
            RenderPipelines => &[ShaderSource],
        }
    }

    pub fn is_source(self) -> bool {
        self.inputs().is_empty()
    }

    /// True for resources that are part of a creature's canonical identity.
    pub fn is_canonical(self) -> bool {
        matches!(self, Resource::Genome | Resource::DevelopmentState | Resource::Phenotype | Resource::MaterialDescriptor)
    }
}

/// Every derived resource that transitively depends on any of `changed`, in
/// regeneration (topological) order. The changed sources themselves are not included.
pub fn invalidated_by(changed: &[Resource]) -> Vec<Resource> {
    let mut dirty: BTreeSet<Resource> = changed.iter().copied().collect();
    let mut order = Vec::new();
    // `Resource::ALL` lists every resource after its inputs, so one pass is a topological sweep.
    for &r in Resource::ALL {
        if r.is_source() {
            continue;
        }
        if r.inputs().iter().any(|i| dirty.contains(i)) {
            dirty.insert(r);
            order.push(r);
        }
    }
    order
}

/// How a species edit relates to creatures generated under the previous definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compatibility {
    /// Nothing that affects output changed.
    Identical,
    /// Only the species `name` or `description` changed: the output is unchanged, but the species
    /// content hash changes, and with it the creature id and the state hash.
    Identity,
    /// Only derived presentation changed (materials, animation parameters): canonical state is untouched.
    Presentation,
    /// Canonical generation semantics changed (traits, development rules, phenotype expressions);
    /// creatures regenerated under the new definition have different state.
    Semantics,
    /// The body plan changed in a way that alters topology (structures added, removed or re-parented).
    Topology,
}

/// Result of comparing two revisions of a species definition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeciesChange {
    /// Source resources whose content differs.
    pub changed: Vec<Resource>,
    /// Derived resources that must be regenerated, in order.
    pub invalidated: Vec<Resource>,
    pub compatibility: Compatibility,
    /// Structure ids added, removed or re-parented.
    pub topology_changes: Vec<String>,
    /// True when the `revision` differs. The revision feeds every random stream, so a revision
    /// change produces a different individual from the same seed.
    pub revision_changed: bool,
    /// One sentence on what this class means for creatures that already exist.
    pub note: String,
}

fn class_note(compatibility: Compatibility, revision_changed: bool) -> &'static str {
    if revision_changed {
        return "The revision feeds every random stream, so every individual is re-rolled: the same seed gives a different creature.";
    }
    match compatibility {
        Compatibility::Identical => "Nothing that affects output changed; existing creatures are unaffected.",
        Compatibility::Identity | Compatibility::Presentation => {
            "Canonical genome and development are unchanged, but the creature id and state hash change because they include the species hash."
        }
        Compatibility::Semantics => {
            "Canonical generation rules changed; regenerated creatures differ in genome, development or phenotype and have a different state hash."
        }
        Compatibility::Topology => {
            "The body plan's topology changed; regenerated creatures have a different structure set, mesh and rig, while ids of unaffected structures are kept."
        }
    }
}

fn differs<T: PartialEq>(a: &T, b: &T) -> bool {
    a != b
}

/// Classify an edit of a species definition precisely by section.
pub fn classify_species_change(old: &SpeciesDefinition, new: &SpeciesDefinition) -> SpeciesChange {
    let mut changed: BTreeSet<Resource> = BTreeSet::new();
    if differs(&old.traits, &new.traits) || differs(&old.correlations, &new.correlations) || differs(&old.trait_constraints, &new.trait_constraints) {
        changed.insert(Resource::GeneticsRules);
    }
    if differs(&old.life_stages, &new.life_stages)
        || differs(&old.growth, &new.growth)
        || differs(&old.responses, &new.responses)
        || differs(&old.features, &new.features)
    {
        changed.insert(Resource::DevelopmentRules);
    }
    if differs(&old.phenotype, &new.phenotype) || differs(&old.integrity, &new.integrity) {
        changed.insert(Resource::PhenotypeRules);
    }
    let mut topology_changes = Vec::new();
    if differs(&old.body_plan, &new.body_plan) || differs(&old.topology_transitions, &new.topology_transitions) {
        changed.insert(Resource::BodyPlan);
        let key = |s: &thrum_gen_core::species::StructureDef| {
            (
                s.id.clone(),
                s.kind,
                s.parent.clone(),
                s.anchor.clone(),
                matches!(s.symmetry, thrum_gen_core::species::Symmetry::Pair),
                s.requires_feature.clone(),
            )
        };
        let old_keys: BTreeSet<_> = old.body_plan.structures.iter().map(key).collect();
        let new_keys: BTreeSet<_> = new.body_plan.structures.iter().map(key).collect();
        let ids: BTreeSet<String> = old_keys.symmetric_difference(&new_keys).map(|k| k.0.clone()).collect();
        topology_changes = ids.into_iter().collect();
    }
    if differs(&old.material, &new.material) {
        changed.insert(Resource::MaterialRules);
    }
    if differs(&old.animation, &new.animation) {
        changed.insert(Resource::AnimationRules);
    }
    // Identity changes (id, family) alter every random stream and the creature id.
    if old.id != new.id || old.family != new.family || old.schema != new.schema {
        changed.insert(Resource::GeneticsRules);
    }
    // The revision is part of every random stream: a different revision is a different individual.
    let revision_changed = old.revision != new.revision;
    if revision_changed {
        changed.insert(Resource::GeneticsRules);
        changed.insert(Resource::MaterialRules);
    }
    let changed: Vec<Resource> = changed.into_iter().collect();

    let mut compatibility = if changed.is_empty() {
        Compatibility::Identical
    } else if !topology_changes.is_empty() {
        Compatibility::Topology
    } else if changed.iter().all(|r| matches!(r, Resource::MaterialRules | Resource::AnimationRules)) {
        Compatibility::Presentation
    } else {
        Compatibility::Semantics
    };
    if revision_changed {
        compatibility = compatibility.max(Compatibility::Semantics);
    }
    // Any remaining difference (name, description) leaves the output alone but still changes the
    // species content hash, which creature ids and state hashes include.
    if compatibility == Compatibility::Identical && thrum_gen_core::content_hash(old).ok() != thrum_gen_core::content_hash(new).ok() {
        compatibility = Compatibility::Identity;
    }
    let invalidated = invalidated_by(&changed);
    SpeciesChange { revision_changed, note: class_note(compatibility, revision_changed).to_string(), changed, invalidated, compatibility, topology_changes }
}
