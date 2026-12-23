//! The body plan as every stage reads it: how many weight-bearing limb structures a body has and
//! whether its trunk stands upright. One definition, shared by the anatomy compiler, the mesh, the
//! rig, the animation, the materials, quality control and species validation, and read from the
//! structures and the compiled skeleton only, never from a family, species or archetype name.

use crate::anatomy::AnatomyGraph;
use crate::species::{SpeciesDefinition, StructureKind};

/// Elevation (degrees above horizontal) from which a trunk on one weight-bearing limb structure
/// stands upright: its legs leave from the bottom of the pelvis. Below it (a theropod or a bird
/// leaning over its hips) the trunk is carried horizontally, as on two structures.
pub const UPRIGHT_DEG: f32 = 45.0;

/// Whether a structure bears weight: a limb whose role starts `locomotion.`.
pub fn is_weight_bearing(kind: StructureKind, role: &str) -> bool {
    kind == StructureKind::Limb && role.starts_with("locomotion.")
}

/// Number of weight-bearing limb structures a species declares. Every structure counts once,
/// whether it is a pair or a single unpaired limb, so a creature that loses a leg keeps its plan.
pub fn weight_bearing_structures(species: &SpeciesDefinition) -> usize {
    species.body_plan.structures.iter().filter(|s| is_weight_bearing(s.kind, &s.role)).count()
}

/// Number of weight-bearing limb structures of a compiled body: the distinct structures of its
/// weight-bearing nodes (the same rule as [`weight_bearing_structures`]).
pub fn weight_bearing_structures_of(graph: &AnatomyGraph) -> usize {
    let mut ids: Vec<&str> = graph.nodes.iter().filter(|n| is_weight_bearing(n.kind, &n.role)).map(|n| n.structure.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.len()
}

/// How a trunk is carried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrunkPlan {
    /// Two or more weight-bearing structures, or one under a spine pitched below [`UPRIGHT_DEG`].
    Horizontal,
    /// One weight-bearing structure under a spine pitched at least [`UPRIGHT_DEG`].
    Upright,
    /// No weight-bearing limbs: the trunk rests on its sole.
    Sole,
}

impl TrunkPlan {
    /// The plan of a body with `structures` weight-bearing limb structures whose trunk is
    /// pitched `pitch_deg` degrees above horizontal.
    pub fn of(structures: usize, pitch_deg: f32) -> TrunkPlan {
        match structures {
            0 => TrunkPlan::Sole,
            1 if pitch_deg >= UPRIGHT_DEG => TrunkPlan::Upright,
            _ => TrunkPlan::Horizontal,
        }
    }
}

/// Elevation (degrees) of a compiled trunk: the pelvis bone (the root torso's first bone), from
/// its start to its end, above the horizontal forward axis.
pub fn trunk_elevation(graph: &AnatomyGraph) -> Option<f32> {
    let torso = graph.nodes.iter().find(|n| n.kind == StructureKind::Torso && n.parent.is_none())?;
    let s = torso.segments.first()?;
    let (dy, dz) = (s.end[1] - s.start[1], s.end[2] - s.start[2]);
    Some(dy.atan2(dz).to_degrees())
}

/// Whether a compiled trunk stands upright: its pelvis bone rises at least [`UPRIGHT_DEG`]. The
/// anatomy compiler builds the upright trunk exactly when this holds (it checks the compiled
/// skeleton against the plan it chose from the torso's pitch), so every later stage reads the
/// plan from here.
pub fn stands_upright(graph: &AnatomyGraph) -> bool {
    trunk_elevation(graph).is_some_and(|e| e >= UPRIGHT_DEG)
}

/// The plan of a compiled body.
pub fn trunk_plan(graph: &AnatomyGraph) -> TrunkPlan {
    match weight_bearing_structures_of(graph) {
        0 => TrunkPlan::Sole,
        1 if stands_upright(graph) => TrunkPlan::Upright,
        _ => TrunkPlan::Horizontal,
    }
}

/// The locomotion plan of `structures` weight-bearing limb structures: `none`, `biped` (one),
/// `quadruped` (two) or `multiped` (three or more, which has no gait).
pub fn locomotion_plan(structures: usize) -> &'static str {
    match structures {
        0 => "none",
        1 => "biped",
        2 => "quadruped",
        _ => "multiped",
    }
}

/// Every locomotion plan a species may declare.
pub const LOCOMOTION_PLANS: [&str; 4] = ["none", "biped", "quadruped", "multiped"];
