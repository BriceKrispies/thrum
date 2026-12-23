//! The JSON Schemas under `assets/gen/schemas/` must accept what the Rust types really
//! write, and reject the malformed copies checked below.

use jsonschema::{Registry, Validator};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_core::{
    content_hash, events_hash, fx, AnchorCoord, AnchorStatus, AnimationCapabilities, BoneSummary, Contribution, CreatureDocument, DevelopmentState,
    EventEnvelope, EventKind, EventLogRef, EventSource, FeatureActivation, FeatureAnchor, GeneratorInfo, Genome, Hashes, Injury, InjuryKind,
    MaterialDescriptor, MorphologyDescriptor, NodeSummary, Provenance, RigDescriptor, SemanticFeatures, SpeciesDefinition, SpeciesRef, ANATOMY_SCHEMA,
    CREATURE_CONTRACT, EVENT_SCHEMA, GENERATOR_VERSION, RNG_ALGORITHM,
};

const SPECIES_TEXT: &str = include_str!("../../../assets/gen/schemas/species.schema.json");
const EVENT_TEXT: &str = include_str!("../../../assets/gen/schemas/event.schema.json");
const CREATURE_TEXT: &str = include_str!("../../../assets/gen/schemas/creature.schema.json");
const PACKAGE_TEXT: &str = include_str!("../../../assets/gen/schemas/package-manifest.schema.json");
const ART_TEXT: &str = include_str!("../../../assets/gen/schemas/art.schema.json");
const QUADRUPED_TEXT: &str = include_str!("../../../assets/gen/species/quadruped.json");

const SPECIES_ID: &str = "https://ontogen.dev/schemas/species/1";
const EVENT_ID: &str = "https://ontogen.dev/schemas/event/1";
const CREATURE_ID: &str = "https://ontogen.dev/schemas/creature/1";
const PACKAGE_ID: &str = "https://ontogen.dev/schemas/package/1";
const ART_ID: &str = "https://ontogen.dev/schemas/art/1";

fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("file is valid JSON")
}

/// All five schemas registered under their `$id`, so cross-schema `$ref`s resolve offline.
fn registry() -> Registry<'static> {
    Registry::new()
        .add(SPECIES_ID, parse(SPECIES_TEXT))
        .expect("species $id is a valid URI")
        .add(EVENT_ID, parse(EVENT_TEXT))
        .expect("event $id is a valid URI")
        .add(CREATURE_ID, parse(CREATURE_TEXT))
        .expect("creature $id is a valid URI")
        .add(PACKAGE_ID, parse(PACKAGE_TEXT))
        .expect("package $id is a valid URI")
        .add(ART_ID, parse(ART_TEXT))
        .expect("art $id is a valid URI")
        .prepare()
        .expect("schema resources prepare")
}

fn validator(registry: &Registry<'_>, schema: &Value) -> Validator {
    jsonschema::options().with_registry(registry).build(schema).expect("schema compiles to a validator")
}

fn errors(validator: &Validator, instance: &Value) -> Vec<String> {
    validator.iter_errors(instance).map(|e| format!("{e} (at {})", e.instance_path())).collect()
}

fn assert_valid(validator: &Validator, instance: &Value, what: &str) {
    let found = errors(validator, instance);
    assert!(found.is_empty(), "{what} must validate, but got:\n  {}", found.join("\n  "));
}

fn assert_invalid(validator: &Validator, instance: &Value, what: &str) {
    assert!(!validator.is_valid(instance), "{what} must be rejected");
}

fn anchor_coord() -> AnchorCoord {
    AnchorCoord { t: fx(0.9), angle: fx(0.25), depth: fx(1.0) }
}
fn sample_species() -> SpeciesDefinition {
    serde_json::from_str(QUADRUPED_TEXT).expect("quadruped example parses as a species definition")
}

fn sample_creature() -> CreatureDocument {
    let species = sample_species();
    let species_hash = content_hash(&species).expect("species hashes");

    let events = vec![
        EventEnvelope {
            schema: EVENT_SCHEMA.into(),
            id: "ev-0001".into(),
            creature_id: String::new(),
            tick: 0,
            seq: 0,
            kind: EventKind::TimeAdvance { ticks: 120 },
            source: EventSource { origin: "cli".into(), note: String::new() },
        },
        EventEnvelope {
            schema: EVENT_SCHEMA.into(),
            id: "ev-0002".into(),
            creature_id: String::new(),
            tick: 120,
            seq: 0,
            kind: EventKind::Injury { target: "horn.left".into(), injury: InjuryKind::Truncate, severity: fx(0.5), at: Some(anchor_coord()) },
            source: EventSource { origin: "cli".into(), note: "field note".into() },
        },
    ];
    let event_hash = events_hash(&events).expect("events hash");

    let genome = Genome {
        traits: BTreeMap::from([("body_size".to_string(), fx(0.7)), ("leg_length".to_string(), fx(0.4)), ("shape.round".to_string(), fx(0.6))]),
        shape_families: vec!["soft".into(), "keen".into()],
    };

    let development = DevelopmentState {
        tick: 160,
        stage: "juvenile".into(),
        maturation: fx(0.31),
        growth: fx(0.28),
        elder: fx(0.0),
        nutrition: fx(1.1),
        nutrition_hold: 12,
        nourishment: fx(0.05),
        exposure: BTreeMap::from([("cold_coat".to_string(), fx(4.5))]),
        exposure_source: BTreeMap::from([("cold_coat".to_string(), "ev-0001".to_string())]),
        adaptations: BTreeMap::from([("insulation".to_string(), fx(0.2)), ("aquatic".to_string(), fx(0.6))]),
        conditioning: BTreeMap::from([("bold".to_string(), fx(0.3))]),
        features: BTreeMap::from([("dorsal_fin".to_string(), FeatureActivation { tick: 120, event_id: "ev-0001".into() })]),
        injuries: vec![Injury {
            id: "ev-0002".into(),
            target: "horn.left".into(),
            injury: InjuryKind::Truncate,
            severity: fx(0.5),
            healed: fx(0.25),
            tick: 120,
        }],
        anchors: vec![FeatureAnchor {
            id: "ev-0002".into(),
            kind: "truncation".into(),
            node: "horn.left".into(),
            coord: anchor_coord(),
            size: fx(0.02),
            strength: fx(0.5),
            color: String::new(),
            created_tick: 120,
            status: AnchorStatus::Migrated,
        }],
        removed: Vec::new(),
        truncated: BTreeMap::from([("horn.left".to_string(), fx(0.5))]),
        social: BTreeMap::from([("play".to_string(), fx(0.5)), ("isolation".to_string(), fx(-0.25))]),
        skills: BTreeMap::from([("fetch".to_string(), fx(0.25))]),
        applied: vec!["ev-0001".into(), "ev-0002".into()],
        last_order: (120, 0, "ev-0002".into()),
        ledger: vec![Contribution { event_id: "ev-0002".into(), variable: "injury.horn.left".into(), delta: fx(-0.5), tick: 120 }],
    };

    let morphology = MorphologyDescriptor {
        params: BTreeMap::from([("body_length".to_string(), fx(0.6)), ("leg_length".to_string(), fx(0.45))]),
        nodes: vec![
            NodeSummary { id: "torso".into(), structure: "torso".into(), kind: "torso".into(), role: "core".into(), parent: None, length: fx(0.6) },
            NodeSummary {
                id: "neck".into(),
                structure: "neck".into(),
                kind: "neck".into(),
                role: "core.neck".into(),
                parent: Some("torso".into()),
                length: fx(0.15),
            },
            NodeSummary {
                id: "head".into(),
                structure: "head".into(),
                kind: "head".into(),
                role: "core.head".into(),
                parent: Some("neck".into()),
                length: fx(0.2),
            },
        ],
        topology_hash: content_hash(&["torso", "neck", "head"]).expect("topology hashes"),
        height: fx(0.4),
        length: fx(0.8),
    };

    let rig = RigDescriptor {
        bones: vec![
            BoneSummary { id: "root".into(), parent: None, role: "root".into() },
            BoneSummary { id: "torso".into(), parent: Some("root".into()), role: "core".into() },
        ],
        topology_hash: content_hash(&["root", "torso"]).expect("rig topology hashes"),
    };

    let mut doc = CreatureDocument {
        contract: CREATURE_CONTRACT.into(),
        creature_id: CreatureDocument::derive_creature_id(&species.id, species.revision, &species_hash, 42, GENERATOR_VERSION),
        species: SpeciesRef { id: species.id.clone(), revision: species.revision, content_hash: species_hash.clone(), inline: Some(species), uri: None },
        seed: 42,
        generator: GeneratorInfo { version: GENERATOR_VERSION.into(), rng: RNG_ALGORITHM.into(), build: "0.1.0".into() },
        anatomy_schema: ANATOMY_SCHEMA.into(),
        genome,
        development,
        events: EventLogRef { count: events.len() as u64, hash: event_hash.clone(), inline: Some(events), uri: None },
        morphology,
        material: MaterialDescriptor::default(),
        rig,
        personality: BTreeMap::from([("boldness".to_string(), fx(0.75)), ("calm".to_string(), fx(0.25))]),
        animation: AnimationCapabilities {
            locomotion: "quadruped".into(),
            animations: vec!["idle".into(), "walk".into(), "run".into()],
            params: BTreeMap::from([("cadence_scale".to_string(), fx(1.1))]),
        },
        features: SemanticFeatures { active: vec!["dorsal_fin".into()], anchors: vec!["ev-0002".into()] },
        assets: Vec::new(),
        hashes: Hashes::default(),
        provenance: Provenance {
            created_by: "ontogen-cli 0.1.0".into(),
            operations: vec!["generate".into(), "event:ev-0002".into()],
            branched_from: None,
            imported_from: None,
        },
        design: None,
    };

    let state = doc.compute_state_hash().expect("state hashes");
    doc.hashes = Hashes {
        state,
        genome: content_hash(&doc.genome).expect("genome hashes"),
        events: event_hash,
        species: species_hash,
        geometry: None,
        rig: Some(content_hash(&doc.rig).expect("rig hashes")),
    };
    doc
}

#[test]
fn rust_built_creature_document_validates_and_malformed_copies_are_rejected() {
    let reg = registry();
    let v = validator(&reg, &parse(CREATURE_TEXT));
    let value = serde_json::to_value(sample_creature()).expect("creature serializes");
    assert_valid(&v, &value, "a CreatureDocument built in Rust");

    assert_eq!(value["genome"]["shape_families"], json!(["soft", "keen"]));
    assert_eq!(value["development"]["social"]["isolation"], json!(-0.25));
    assert_eq!(value["development"]["skills"]["fetch"], json!(0.25));
    assert_eq!(value["personality"]["boldness"], json!(0.75));

    let mut family_as_number = value.clone();
    family_as_number["genome"]["shape_families"] = json!([1, 2]);
    assert_invalid(&v, &family_as_number, "creature whose shape families are numbers");

    let mut personality_as_text = value.clone();
    personality_as_text["personality"]["boldness"] = json!("high");
    assert_invalid(&v, &personality_as_text, "creature whose personality value is text");

    let mut skills_as_list = value.clone();
    skills_as_list["development"]["skills"] = json!(["fetch"]);
    assert_invalid(&v, &skills_as_list, "creature whose skills are a list");

    let mut wrong_contract = value.clone();
    wrong_contract["contract"] = json!("ontogen.creature/9");
    assert_invalid(&v, &wrong_contract, "creature with contract ontogen.creature/9");

    let mut short_state_hash = value.clone();
    short_state_hash["hashes"]["state"] = json!("abc");
    assert_invalid(&v, &short_state_hash, "creature with hashes.state set to abc");
}
