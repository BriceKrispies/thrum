#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use thrum_gen::{GenSpec, MeshQuality, SpeciesRef};

/// The repository root, where `assets/gen` lives.
pub fn asset_root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// A spec for a species file under `assets/gen/species`, at the cheapest settings: lowest mesh
/// quality and a 256 texture.
pub fn cheap_spec(species: &str, seed: u64) -> GenSpec {
    GenSpec {
        species: SpeciesRef::Path(format!("assets/gen/species/{species}.json")),
        seed,
        events: Vec::new(),
        art: None,
        profile: None,
        quality: MeshQuality::Low,
        texture_size: 256,
        overrides: BTreeMap::new(),
        document: None,
    }
}
