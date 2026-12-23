mod common;

use thrum_gen::{CreatureDocument, GenSpec, Generator, MeshQuality, SpeciesRef, DEFAULT_TEXTURE_SIZE};

#[test]
fn saved_ontogen_document_generates() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/dog-42.creature.json");
    let text = std::fs::read_to_string(path).expect("fixture reads");
    let doc: CreatureDocument = serde_json::from_str(&text).expect("fixture parses as a creature document");

    // Defaults for quality and texture size: this is the one test that runs at the runtime's settings.
    let spec = GenSpec {
        species: SpeciesRef::Path("assets/gen/species/quadruped.json".to_string()),
        seed: 42,
        events: Vec::new(),
        art: None,
        profile: None,
        quality: MeshQuality::default(),
        texture_size: DEFAULT_TEXTURE_SIZE,
        overrides: Default::default(),
        document: Some(Box::new(doc)),
    };
    let g = Generator::new(common::asset_root()).generate(&spec).expect("saved document generates");
    assert_eq!(g.document.seed, 42);
    assert!(!g.mesh.positions.is_empty());
}
