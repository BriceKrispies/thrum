mod common;

use common::*;
use serde_json::Value;
use thrum_gen_core::{
    content_hash, events_hash, fx, has_errors, hash_bytes, CreatureDocument, EventEnvelope, EventKind, EventLogRef, EventSource, GeneratorInfo, Genome, Hashes,
    Provenance, SpeciesDefinition, SpeciesRef, ANATOMY_SCHEMA, CREATURE_CONTRACT, EVENT_SCHEMA, GENERATOR_VERSION, RNG_ALGORITHM,
};
use thrum_gen_export::*;

fn event(id: &str, tick: u64, kind: EventKind) -> EventEnvelope {
    EventEnvelope {
        schema: EVENT_SCHEMA.to_string(),
        id: id.to_string(),
        creature_id: "cr-test".to_string(),
        tick,
        seq: 0,
        kind,
        source: EventSource { origin: "test".to_string(), note: String::new() },
    }
}

/// A package with consistent hashes: `creature.events`, `species.content_hash` and `hashes.state`
/// all derive from the helpers in thrum-gen-core.
fn contents() -> PackageContents {
    let species: SpeciesDefinition = serde_json::from_str(include_str!("../../../assets/gen/species/quadruped.json")).unwrap();
    let events = vec![event("ev-0001", 10, EventKind::TimeAdvance { ticks: 10 }), event("ev-0002", 20, EventKind::Growth { amount: fx(0.25) })];
    let mut creature = CreatureDocument {
        contract: CREATURE_CONTRACT.to_string(),
        creature_id: "cr-test".to_string(),
        species: SpeciesRef {
            id: species.id.clone(),
            revision: species.revision,
            content_hash: content_hash(&species).unwrap(),
            inline: Some(species.clone()),
            uri: None,
        },
        seed: 42,
        generator: GeneratorInfo { version: GENERATOR_VERSION.to_string(), rng: RNG_ALGORITHM.to_string(), build: "test".to_string() },
        anatomy_schema: ANATOMY_SCHEMA.to_string(),
        genome: Genome::default(),
        development: Default::default(),
        events: EventLogRef { count: 2, hash: events_hash(&events).unwrap(), inline: Some(events.clone()), uri: None },
        morphology: Default::default(),
        material: Default::default(),
        rig: Default::default(),
        animation: Default::default(),
        features: Default::default(),
        personality: Default::default(),
        assets: Vec::new(),
        hashes: Hashes::default(),
        provenance: Provenance { created_by: "test".to_string(), ..Provenance::default() },
        design: None,
    };
    creature.hashes.state = creature.compute_state_hash().unwrap();
    creature.hashes.events = creature.events.hash.clone();
    creature.hashes.species = creature.species.content_hash.clone();

    let fx_ = fixture();
    let glb = |name: &str| {
        write_glb(&GlbInput {
            name,
            mesh: &fx_.mesh,
            rig: &fx_.rig,
            clips: &fx_.clips,
            textures: &fx_.textures,
            material: &fx_.material,
            extras: fx_.extras.clone(),
        })
        .unwrap()
    };
    PackageContents {
        creature,
        species,
        events,
        current_glb: glb("adult"),
        stages: vec![("juvenile".to_string(), glb("juvenile")), ("adult".to_string(), glb("adult"))],
        screenshots: vec![("front".to_string(), encode_png(&fx_.textures.base_color).unwrap())],
        schemas: vec![("creature.schema.json".to_string(), "{\"type\":\"object\"}\n".to_string())],
        created_by: "ontogen-test 0.1.0".to_string(),
        design: None,
    }
}

/// The creature as `read_package` should return it: inline restored, uris as written.
fn expected_creature(pkg: &PackageContents) -> CreatureDocument {
    let mut c = pkg.creature.clone();
    c.species.uri = Some("species.json".to_string());
    c.events.uri = Some("events.ndjson".to_string());
    c
}

#[test]
fn directory_round_trip_restores_everything_and_lists_every_file() {
    let pkg = contents();
    let dir = TempDir::new("dir-roundtrip");
    let target = dir.path("pkg");
    let manifest = write_package_dir(&pkg, &target).unwrap();

    let loaded = read_package(&target).unwrap();
    assert_eq!(loaded.manifest, manifest);
    assert_eq!(loaded.creature, expected_creature(&pkg));
    assert_eq!(loaded.species, pkg.species);
    assert_eq!(loaded.events, pkg.events);

    let paths: Vec<&str> = manifest.artifacts.iter().map(|a| a.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "entries are sorted by path");
    assert_eq!(
        paths,
        [
            "creature.json",
            "current.glb",
            "events.ndjson",
            "assets/gen/schemas/creature.schema.json",
            "screenshots/front.png",
            "species.json",
            "stages/adult.glb",
            "stages/juvenile.glb",
        ]
    );
    assert_eq!(loaded.files.keys().map(String::as_str).collect::<Vec<_>>(), paths);
    for a in &manifest.artifacts {
        let bytes = &loaded.files[&a.path];
        assert_eq!(a.hash, hash_bytes(bytes), "{}", a.path);
        assert_eq!(a.bytes, bytes.len() as u64);
    }
    let by_path = |p: &str| manifest.artifacts.iter().find(|a| a.path == p).unwrap();
    let role_kind = |p: &str| (by_path(p).role.clone(), by_path(p).kind.clone());
    assert_eq!(role_kind("creature.json"), ("creature".to_string(), "json".to_string()));
    assert_eq!(role_kind("species.json"), ("species".to_string(), "json".to_string()));
    assert_eq!(role_kind("events.ndjson"), ("events".to_string(), "ndjson".to_string()));
    assert_eq!(role_kind("current.glb"), ("current".to_string(), "glb".to_string()));
    assert_eq!(role_kind("stages/juvenile.glb"), ("stage:juvenile".to_string(), "glb".to_string()));
    assert_eq!(role_kind("screenshots/front.png"), ("screenshot:front".to_string(), "png".to_string()));
    assert_eq!(role_kind("assets/gen/schemas/creature.schema.json"), ("schema:creature.schema.json".to_string(), "schema".to_string()));
    assert_eq!(by_path("creature.json").depends_on, ["species.json", "events.ndjson"]);
    assert_eq!(by_path("current.glb").depends_on, ["creature.json"]);
    assert!(by_path("species.json").depends_on.is_empty());

    assert_eq!(manifest.format, "ontogen.package/1");
    assert_eq!(manifest.state_hash, pkg.creature.hashes.state);
    assert_eq!(manifest.species_hash, pkg.creature.species.content_hash);
    assert_eq!(manifest.event_count, 2);
    assert_eq!(manifest.created_by, "ontogen-test 0.1.0");

    // The creature file points at its sibling files instead of inlining them.
    let creature_text = std::fs::read_to_string(target.join("creature.json")).unwrap();
    let raw: Value = serde_json::from_str(&creature_text).unwrap();
    assert!(raw["species"].get("inline").is_none() && raw["events"].get("inline").is_none());
    assert_eq!(raw["species"]["uri"], "species.json");
    assert_eq!(raw["events"]["uri"], "events.ndjson");
    let events_text = std::fs::read_to_string(target.join("events.ndjson")).unwrap();
    assert_eq!(events_text.lines().count(), 2);
    assert!(events_text.lines().next().unwrap().starts_with("{\"creature_id\":\"cr-test\""));

    assert!(!has_errors(&validate_package(&target)));
}

#[test]
fn zip_round_trip_matches_the_directory_and_is_deterministic() {
    let pkg = contents();
    let dir = TempDir::new("zip-roundtrip");
    write_package_dir(&pkg, &dir.path("pkg")).unwrap();
    write_package_zip(&pkg, &dir.path("a.zip")).unwrap();
    write_package_zip(&pkg, &dir.path("b.zip")).unwrap();
    assert_eq!(std::fs::read(dir.path("a.zip")).unwrap(), std::fs::read(dir.path("b.zip")).unwrap());

    let from_dir = read_package(&dir.path("pkg")).unwrap();
    let from_zip = read_package(&dir.path("a.zip")).unwrap();
    assert_eq!(from_dir, from_zip);
    assert!(!has_errors(&validate_package(&dir.path("a.zip"))));
}

#[test]
fn tampering_with_a_glb_is_a_hash_mismatch_naming_the_file() {
    let dir = TempDir::new("tamper");
    let target = dir.path("pkg");
    write_package_dir(&contents(), &target).unwrap();
    let file = target.join("current.glb");
    let mut bytes = std::fs::read(&file).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    std::fs::write(&file, bytes).unwrap();

    let e = read_package(&target).unwrap_err();
    assert_eq!(e.code, "package.hash_mismatch");
    assert_eq!(e.subjects, ["current.glb"]);
    let diags = validate_package(&target);
    assert!(diags.iter().any(|d| d.code == "package.hash_mismatch" && d.subjects == ["current.glb"]));
}
