//! Test helper: samples a creature through the generation pipeline (genome, development,
//! anatomy, bind mesh, rig and skin weights) at the lowest mesh quality.

#![allow(dead_code)]

use thrum_gen_anatomy::compile_anatomy;
use thrum_gen_core::{AnatomyGraph, ArtDirection, MeshData, MeshQuality, RigData, SpeciesDefinition};
use thrum_gen_development::{express_phenotype, expression_env, initial_state};
use thrum_gen_genetics::generate_genome;
use thrum_gen_mesh::synthesize_mesh;
use thrum_gen_rig::{build_rig, skin_mesh};

/// Every species file shipped in `assets/gen/species`.
pub const SPECIES: [(&str, &str); 8] = [
    ("avian", include_str!("../../../../assets/gen/species/avian.json")),
    ("biped", include_str!("../../../../assets/gen/species/biped.json")),
    ("gastropod", include_str!("../../../../assets/gen/species/gastropod.json")),
    ("hexapod", include_str!("../../../../assets/gen/species/hexapod.json")),
    ("hopper", include_str!("../../../../assets/gen/species/hopper.json")),
    ("quadruped", include_str!("../../../../assets/gen/species/quadruped.json")),
    ("serpent", include_str!("../../../../assets/gen/species/serpent.json")),
    ("theropod", include_str!("../../../../assets/gen/species/theropod.json")),
];

pub const QUADRUPED: &str = include_str!("../../../../assets/gen/species/quadruped.json");
pub const BIPED: &str = include_str!("../../../../assets/gen/species/biped.json");

/// The generator's built-in art direction.
pub fn art() -> ArtDirection {
    serde_json::from_str(include_str!("../../../../assets/gen/art/default.json")).expect("art direction parses")
}

pub fn species(text: &str) -> SpeciesDefinition {
    serde_json::from_str(text).expect("species parses")
}

/// One sampled creature in the generator's own types.
pub struct Built {
    pub graph: AnatomyGraph,
    pub mesh: MeshData,
    pub rig: RigData,
}

/// Sample a genome from `seed`, develop it, compile its anatomy and build its mesh, rig and skin.
pub fn build(sp: &SpeciesDefinition, seed: u64) -> Built {
    let genome = generate_genome(sp, seed).expect("genome samples");
    let state = initial_state(sp, &genome).expect("initial state");
    let phenotype = express_phenotype(sp, &genome, &state).expect("phenotype expresses");
    let env = expression_env(&genome, &state, sp, &phenotype);
    let graph = compile_anatomy(sp, &phenotype, &env, &state, &art()).expect("anatomy compiles");
    let mut mesh = synthesize_mesh(&graph, MeshQuality::Low).expect("mesh synthesises");
    let rig = build_rig(&graph).expect("rig builds");
    skin_mesh(&mut mesh, &rig, &graph, 4).expect("skin weights");
    Built { graph, mesh, rig }
}
