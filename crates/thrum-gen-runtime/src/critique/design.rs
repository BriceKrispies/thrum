//! The design a critique runs against.
//!
//! Until synthesis builds a `CreatureDesign` of its own, a critique stands one up from the mesh's
//! part table: every part id that is a valid [`PartId`] becomes a part of a derived design, with
//! its form level and region class read from its name ([`classify`]). Findings and observations
//! are then about those part ids. A real design can be passed instead; the relation-based checks
//! run only then (see [`super::validators::attachment_pairs`]).

use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_design::{
    derive, ArchetypeInput, ArtProfile, CreatureDesign, DeformationDesign, DeriveInput, DevelopmentInput, FormLevel, IdentityInput, LoadedProfile,
    ModuleDeclaration, ModuleId, PartDeclaration, PartId, RegionClass, SurfaceDesign,
};

/// The default art-direction profile (`examples/profiles/storybook.json`).
pub const STORYBOOK: &str = include_str!("../../../../assets/gen/profiles/storybook.json");

/// The default profile, loaded.
pub fn default_profile() -> Result<LoadedProfile> {
    ArtProfile::from_json(STORYBOOK).map_err(|e| OntogenError::new("art.profile_invalid", format!("the storybook profile does not load: {e:?}")))
}

/// Mesh part ids and the design parts they became.
#[derive(Clone, Debug)]
pub struct PartTable {
    /// The design the critique runs against.
    pub design: CreatureDesign,
    /// Mesh part id to design part id (the same string unless it had to be sanitised).
    pub ids: BTreeMap<String, PartId>,
    /// Mesh part ids that cannot be design part ids.
    pub unmapped: Vec<String>,
}

impl PartTable {
    pub fn part(&self, mesh_id: &str) -> Option<&PartId> {
        self.ids.get(mesh_id)
    }

    /// The part id a finding about this mesh part is filed under: the design's, else the
    /// sanitised mesh id.
    pub fn subject(&self, mesh_id: &str) -> Option<PartId> {
        self.ids.get(mesh_id).cloned().or_else(|| sanitise(mesh_id))
    }

    /// Region class of a mesh part: the design's, else read from the name.
    pub fn class(&self, mesh_id: &str) -> RegionClass {
        match self.ids.get(mesh_id).and_then(|p| self.design.part(p)) {
            Some(p) => p.class,
            None => PartId::new(mesh_id).map(|p| classify(&p).1).unwrap_or(RegionClass::Trunk),
        }
    }
}

/// Form level and region class of a part, read from its path. The paths are the ones the mesh
/// part table uses (`head/ear.left`, `limb.fore.left/paw/claw.0`, `body/trunk/ribcage`).
pub fn classify(id: &PartId) -> (FormLevel, RegionClass) {
    use FormLevel::*;
    use RegionClass::*;
    let segments: Vec<&str> = id.segments().collect();
    let leaf = id.leaf();
    let first = segments[0];
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| leaf.starts_with(p));
    if starts(&["claw", "nail", "hoof", "toe"]) {
        return (Tertiary, Extremity);
    }
    if segments.contains(&"paw") {
        return (Secondary, Extremity);
    }
    if leaf.starts_with("clump") {
        return (Tertiary, Ornament);
    }
    match first {
        "head" => {
            if segments.len() == 1 || leaf == "skull" {
                (Primary, Head)
            } else if segments.iter().any(|s| s.starts_with("eye.")) || starts(&["nose", "mouth", "brow", "cheek", "tooth", "lip", "lid"]) {
                (Tertiary, Face)
            } else if starts(&["ear"]) {
                (Secondary, Appendage)
            } else if starts(&["horn"]) {
                (Secondary, Ornament)
            } else if starts(&["muzzle", "jaw"]) {
                (Secondary, Face)
            } else {
                (Secondary, Head)
            }
        }
        "body" => {
            if segments.get(1) == Some(&"neck") {
                (Secondary, Neck)
            } else {
                (Primary, Trunk)
            }
        }
        "tail" => (Primary, Appendage),
        s if s.starts_with("limb.") => (Primary, Limb),
        _ => (Secondary, Trunk),
    }
}

/// A valid part id for a mesh part id: lowercase, characters outside `[a-z0-9._]` become `_`, a
/// segment that does not start with a letter gets a `p` in front.
pub fn sanitise(mesh_id: &str) -> Option<PartId> {
    if let Ok(p) = PartId::new(mesh_id) {
        return Some(p);
    }
    let fixed: Vec<String> = mesh_id
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|seg| {
            let s: String = seg.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c.to_ascii_lowercase() } else { '_' }).collect();
            if s.starts_with(|c: char| c.is_ascii_lowercase()) {
                s
            } else {
                format!("p{s}")
            }
        })
        .collect();
    PartId::new(fixed.join("/")).ok()
}

/// Who the creature is, for the derived design's identity.
#[derive(Clone, Debug, Default)]
pub struct Who {
    pub species: String,
    pub species_revision: u32,
    pub creature_id: String,
    pub seed: u64,
    pub tick: u64,
}

/// Stand up a design from the mesh part table under `profile`.
pub fn design_from_parts(part_ids: &[String], who: &Who, profile: &LoadedProfile) -> Result<PartTable> {
    let mut ids = BTreeMap::new();
    let mut unmapped = Vec::new();
    let mut parts: BTreeMap<PartId, PartDeclaration> = BTreeMap::new();
    for mesh_id in part_ids {
        match sanitise(mesh_id) {
            Some(id) => {
                ids.insert(mesh_id.clone(), id.clone());
                let (level, class) = classify(&id);
                parts.entry(id.clone()).or_insert(PartDeclaration { id, level, class, anatomy: Vec::new(), params: BTreeMap::new(), protected: false });
            }
            None => unmapped.push(mesh_id.clone()),
        }
    }
    let module = ModuleId::new("mesh.parts").map_err(|e| OntogenError::new("internal.module_id", e.to_string()))?;
    let input = DeriveInput {
        identity: IdentityInput {
            species: who.species.clone(),
            species_revision: who.species_revision,
            creature_id: who.creature_id.clone(),
            seed: who.seed,
            lineage: Vec::new(),
            inherited: BTreeMap::new(),
            acquired: Vec::new(),
        },
        personality: BTreeMap::new(),
        archetype: ArchetypeInput {
            id: "mesh".to_string(),
            targets: BTreeMap::new(),
            forms: BTreeMap::new(),
            gesture: [[0.0; 2]; 4],
            motif: String::new(),
            designs: BTreeMap::new(),
            palettes: Vec::new(),
        },
        development: DevelopmentInput { tick: who.tick, stage: "adult".to_string(), growth: 1.0, maturation: 1.0, elder: 0.0, adaptations: BTreeMap::new() },
        declarations: vec![ModuleDeclaration { module, parts: parts.into_values().collect(), relations: Vec::new() }],
        surface: SurfaceDesign::default(),
        behavior: DeformationDesign::default(),
        profile: profile.clone(),
    };
    let design = derive(&input).map_err(|e| OntogenError::new("internal.design_derive", e.to_string()))?;
    Ok(PartTable { design, ids, unmapped })
}

/// A table over a design that was passed in: the mesh parts whose id is a part of the design map
/// to it; the others stay unmapped and are classified by name.
pub fn table_from_design(part_ids: &[String], design: &CreatureDesign) -> PartTable {
    let mut ids = BTreeMap::new();
    let mut unmapped = Vec::new();
    for mesh_id in part_ids {
        match PartId::new(mesh_id.clone()) {
            Ok(id) if design.plan.parts.contains_key(&id) => {
                ids.insert(mesh_id.clone(), id);
            }
            _ => unmapped.push(mesh_id.clone()),
        }
    }
    PartTable { design: design.clone(), ids, unmapped }
}
