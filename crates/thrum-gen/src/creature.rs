//! Creature operations ported from Ontogen's `ontogen-runtime::creature`: genesis from a seed,
//! derived descriptors, event application and the integrity check that guards both.

use crate::design;
use crate::spec::Event;
use std::collections::BTreeMap;
use thrum_gen_core::SpeciesRef as DocSpeciesRef;
use thrum_gen_core::{
    content_hash, diagnostics_to_result, events_hash, hash_bytes, AnimationCapabilities, ArtDirection, BoneSummary, ContentHash, CreatureDocument,
    EventEnvelope, EventLogRef, EventSource, Fx, GeneratorInfo, Genome, Hashes, MorphologyDescriptor, NodeSummary, OntogenError, Provenance, Result,
    RigDescriptor, SemanticFeatures, SpeciesDefinition, ANATOMY_SCHEMA, CREATURE_CONTRACT, EVENT_SCHEMA, GENERATOR_VERSION, RNG_ALGORITHM,
};
use thrum_gen_development as dev;

/// Build identity recorded in the document's generator info.
const BUILD: &str = env!("CARGO_PKG_VERSION");

/// Prefix of the provenance operation that records how a bred creature came to be.
const BREED_OPERATION: &str = "breed:";

/// The expression environment of derived descriptors: the development environment plus
/// `personality.<axis>` and `art.<group>.<field>`.
pub(crate) fn derived_env<'a>(
    base: &'a dyn Fn(&str) -> Option<Fx>,
    personality: &'a BTreeMap<String, Fx>,
    art: &'a ArtDirection,
) -> impl Fn(&str) -> Option<Fx> + 'a {
    move |name: &str| {
        if let Some(axis) = name.strip_prefix("personality.") {
            personality.get(axis).copied()
        } else if let Some(key) = name.strip_prefix("art.") {
            art.get(key)
        } else {
            base(name)
        }
    }
}

/// Everything derived from (species, genome, development): the descriptors stored in the document.
fn derive_descriptors(doc: &mut CreatureDocument, species: &SpeciesDefinition, art: &ArtDirection) -> Result<()> {
    let phenotype = dev::express_phenotype(species, &doc.genome, &doc.development)?;
    let base_env = dev::expression_env(&doc.genome, &doc.development, species, &phenotype);
    let personality = dev::express_personality(species, &doc.genome, &doc.development, &phenotype)?;
    let env = derived_env(&base_env, &personality, art);
    let graph = thrum_gen_anatomy::compile_anatomy(species, &phenotype, &env, &doc.development, art)?;
    let rig = thrum_gen_rig::build_rig(&graph)?;

    let nodes = graph
        .nodes
        .iter()
        .map(|n| NodeSummary {
            id: n.id.clone(),
            structure: n.structure.clone(),
            kind: serde_json::to_value(n.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
            role: n.role.clone(),
            parent: n.parent.clone(),
            length: Fx::from_f32(n.chain_length()),
        })
        .collect();
    doc.morphology = MorphologyDescriptor {
        params: phenotype.clone(),
        nodes,
        topology_hash: thrum_gen_anatomy::topology_hash(&graph),
        height: Fx::from_f32(graph.bounds_max[1]),
        length: Fx::from_f32(graph.bounds_max[2] - graph.bounds_min[2]),
    };
    doc.rig = RigDescriptor {
        bones: rig
            .bones
            .iter()
            .map(|b| BoneSummary { id: b.id.clone(), parent: b.parent.map(|p| rig.bones[p as usize].id.clone()), role: b.role.clone() })
            .collect(),
        topology_hash: rig.topology_hash(),
    };
    // Numeric surface values recorded by design revisions reach the material resolution as the art
    // values they name.
    let revised = design::revised_art(doc)?;
    let material_env = |name: &str| name.strip_prefix("art.").and_then(|k| revised.get(k).copied()).or_else(|| env(name));
    doc.material = thrum_gen_material::resolve_material(species, doc.seed, &material_env, &doc.development)?;

    // Personality and social state are kept on the document, as the runtime does. Animation
    // capabilities are not part of this facade, so they stay at their default.
    doc.animation = AnimationCapabilities::default();
    doc.personality = personality.clone();
    doc.features = SemanticFeatures {
        active: doc.development.features.keys().cloned().collect(),
        anchors: doc.development.anchors.iter().map(|a| a.id.clone()).collect(),
    };
    doc.hashes.rig = Some(rig.rig_hash());
    Ok(())
}

/// Recompute every derived field and hash of the document from its canonical inputs.
pub(crate) fn refresh(doc: &mut CreatureDocument, art: &ArtDirection) -> Result<()> {
    let species = doc.inline_species()?.clone();
    let events = doc.inline_events()?.to_vec();
    doc.species.content_hash = content_hash(&species)?;
    doc.events.count = events.len() as u64;
    doc.events.hash = events_hash(&events)?;
    let previous_geometry = doc.hashes.geometry.take();
    let previous_state = doc.hashes.state.clone();
    derive_descriptors(doc, &species, art)?;
    doc.hashes.genome = content_hash(&doc.genome)?;
    doc.hashes.events = doc.events.hash.clone();
    doc.hashes.species = doc.species.content_hash.clone();
    doc.hashes.state = doc.compute_state_hash()?;
    // A geometry hash recorded for an identical state stays valid.
    if previous_state == doc.hashes.state {
        doc.hashes.geometry = previous_geometry;
    }
    Ok(())
}

/// The breeding record of a bred creature, as far as integrity checks read it.
#[derive(serde::Deserialize)]
struct Breeding {
    parents: [ParentRecord; 2],
}

#[derive(serde::Deserialize)]
struct ParentRecord {
    genome_hash: ContentHash,
    genome: Genome,
}

fn breeding_of(doc: &CreatureDocument) -> Result<Option<Breeding>> {
    let Some(op) = doc.provenance.operations.iter().find(|o| o.starts_with(BREED_OPERATION)) else {
        return Ok(None);
    };
    let record: Breeding = serde_json::from_str(&op[BREED_OPERATION.len()..]).map_err(|e| {
        OntogenError::new("creature.breeding", format!("the breeding record in provenance.operations does not parse: {e}")).subject(doc.creature_id.clone())
    })?;
    Ok(Some(record))
}

fn base_id(creature_id: &str) -> &str {
    creature_id.split('~').next().unwrap_or(creature_id)
}

fn derive_bred_id(species: &DocSpeciesRef, seed: u64, generator_version: &str, a: &ContentHash, b: &ContentHash) -> String {
    let text = format!("{}\n{}\n{}\n{seed}\n{generator_version}\nbred\n{a}\n{b}", species.id, species.revision, species.content_hash);
    format!("cr-{}", hash_bytes(text.as_bytes()).short(16))
}

/// The creature id (without a branch suffix) that the document's own inputs derive.
fn expected_base_id(doc: &CreatureDocument) -> Result<String> {
    Ok(match breeding_of(doc)? {
        Some(b) => derive_bred_id(&doc.species, doc.seed, &doc.generator.version, &b.parents[0].genome_hash, &b.parents[1].genome_hash),
        None => CreatureDocument::derive_creature_id(&doc.species.id, doc.species.revision, &doc.species.content_hash, doc.seed, &doc.generator.version),
    })
}

/// Check a document's recorded identity, hashes and event order against its own inlined inputs.
/// Every operation that builds on a document calls this first.
pub(crate) fn verify_integrity(doc: &CreatureDocument) -> Result<()> {
    let fail = |message: String| {
        OntogenError::new("creature.integrity", message).subject(doc.creature_id.clone()).hint("rebuild the document from its seed and events")
    };
    let species = doc.inline_species()?;
    let events = doc.inline_events()?;
    if content_hash(species)? != doc.species.content_hash {
        return Err(fail("recorded species hash does not match the inlined species definition".to_string()));
    }
    if events.len() as u64 != doc.events.count || events_hash(events)? != doc.events.hash {
        return Err(fail("recorded event count or hash does not match the inlined events".to_string()));
    }
    let mut ids = std::collections::BTreeSet::new();
    for (i, e) in events.iter().enumerate() {
        if !ids.insert(e.id.as_str()) {
            return Err(fail(format!("event id `{}` appears more than once in the log", e.id)));
        }
        if i > 0 && events[i - 1].order_key() >= e.order_key() {
            return Err(fail(format!("event `{}` is not in (tick, seq, id) order", e.id)));
        }
    }
    if doc.compute_state_hash()? != doc.hashes.state {
        return Err(fail("recorded state hash does not match the document's state".to_string()));
    }
    if let Some(b) = breeding_of(doc)? {
        for (i, parent) in b.parents.iter().enumerate() {
            if content_hash(&parent.genome)? != parent.genome_hash {
                return Err(fail(format!("the recorded genome of parent {} does not match its recorded hash", i + 1)));
            }
        }
    }
    let derived = expected_base_id(doc)?;
    if base_id(&doc.creature_id) != derived {
        return Err(fail(format!("creature id `{}` does not match the id derived from its species, seed and generator (`{derived}`)", doc.creature_id)));
    }
    Ok(())
}

/// A creature at genesis, its genome sampled from the seed.
pub(crate) fn generate(species: &SpeciesDefinition, seed: u64, created_by: &str, art: &ArtDirection) -> Result<CreatureDocument> {
    let diags = thrum_gen_genetics::validate_species(species);
    diagnostics_to_result("species.invalid", "the species definition is invalid", diags)?;
    let species_hash = content_hash(species)?;
    let species_ref =
        DocSpeciesRef { id: species.id.clone(), revision: species.revision, content_hash: species_hash.clone(), inline: Some(species.clone()), uri: None };
    let genome = thrum_gen_genetics::generate_genome(species, seed)?;
    let creature_id = CreatureDocument::derive_creature_id(&species.id, species.revision, &species_hash, seed, GENERATOR_VERSION);
    let development = dev::initial_state(species, &genome)?;
    let mut doc = CreatureDocument {
        contract: CREATURE_CONTRACT.to_string(),
        creature_id,
        species: species_ref,
        seed,
        generator: GeneratorInfo { version: GENERATOR_VERSION.to_string(), rng: RNG_ALGORITHM.to_string(), build: BUILD.to_string() },
        anatomy_schema: ANATOMY_SCHEMA.to_string(),
        genome,
        development,
        events: EventLogRef { count: 0, hash: events_hash(&[])?, inline: Some(Vec::new()), uri: None },
        morphology: MorphologyDescriptor::default(),
        material: Default::default(),
        rig: RigDescriptor::default(),
        animation: AnimationCapabilities::default(),
        personality: BTreeMap::new(),
        features: SemanticFeatures::default(),
        assets: Vec::new(),
        hashes: Hashes::default(),
        provenance: Provenance { created_by: created_by.to_string(), operations: vec![format!("generate:seed={seed}")], ..Default::default() },
        design: None,
    };
    refresh(&mut doc, art)?;
    Ok(doc)
}

/// Build the envelope of an event as a caller wrote it, filling unspecified ordering fields
/// deterministically (the runtime's `fill_event`).
fn fill_event(doc: &CreatureDocument, input: Event, log: &[EventEnvelope], origin: &str) -> Result<EventEnvelope> {
    if let Some(s) = &input.schema {
        if s != EVENT_SCHEMA {
            return Err(OntogenError::new("event.schema", format!("event schema `{s}` is not `{EVENT_SCHEMA}`")));
        }
    }
    if let Some(cid) = &input.creature_id {
        if !cid.is_empty() && cid != &doc.creature_id && cid != base_id(&doc.creature_id) {
            return Err(OntogenError::new(
                "event.wrong_creature",
                format!("event is addressed to creature `{cid}` but is being applied to `{}`", doc.creature_id),
            )
            .subject(cid.clone()));
        }
    }
    // Re-submitting an event that is already in the log is recognised as that event.
    if let Some(existing) = input.id.as_ref().and_then(|id| log.iter().find(|e| &e.id == id)) {
        if existing.kind == input.kind && input.tick.is_none_or(|t| t == existing.tick) && input.seq.is_none_or(|q| q == existing.seq) {
            return Ok(existing.clone());
        }
    }
    let tick = input.tick.unwrap_or(doc.development.tick);
    let seq = match input.seq {
        Some(q) => q,
        None => {
            let mut next = 0u32;
            for e in log.iter().filter(|e| e.tick == tick) {
                let after = e.seq.checked_add(1).ok_or_else(|| {
                    OntogenError::new("event.invalid_params", format!("event `{}` already uses the largest `seq` at tick {tick}", e.id)).subject(e.id.clone())
                })?;
                next = next.max(after);
            }
            next
        }
    };
    let id = match input.id {
        Some(id) => id,
        None => {
            let mut n = log.len() + 1;
            loop {
                let candidate = format!("ev-{n:04}");
                if !log.iter().any(|e| e.id == candidate) {
                    break candidate;
                }
                n += 1;
            }
        }
    };
    Ok(EventEnvelope {
        schema: EVENT_SCHEMA.to_string(),
        id,
        creature_id: base_id(&doc.creature_id).to_string(),
        tick,
        seq,
        kind: input.kind,
        source: input.source.unwrap_or(EventSource { origin: origin.to_string(), note: String::new() }),
    })
}

/// Apply events to a document. On any error the document is left exactly as it was.
///
/// An event that sorts before the end of the log is refused with `event.out_of_order` unless
/// `allow_reorder` is set, in which case the log is replayed from genesis.
pub(crate) fn apply_events(doc: &mut CreatureDocument, inputs: Vec<Event>, allow_reorder: bool, origin: &str, art: &ArtDirection) -> Result<()> {
    doc.check_compatibility()?;
    verify_integrity(doc)?;
    let species = doc.inline_species()?.clone();
    let mut work = doc.clone();
    let mut log = work.inline_events()?.to_vec();
    let mut applied: Vec<String> = Vec::new();

    for input in inputs {
        let event = fill_event(&work, input, &log, origin)?;
        match dev::insert_event(&mut log, event.clone())? {
            dev::InsertOutcome::Duplicate => continue,
            dev::InsertOutcome::Appended => {}
            dev::InsertOutcome::Inserted { .. } => {
                if !allow_reorder {
                    return Err(OntogenError::new("event.out_of_order", format!("event `{}` sorts before events that are already in the log", event.id))
                        .subject(event.id));
                }
                work.development = dev::replay(&species, &work.genome, &log, None)?;
                applied.push(event.id);
                continue;
            }
        }
        match dev::apply_event(&species, &work.genome, &mut work.development, &event) {
            Ok(dev::ApplyOutcome::Applied) | Ok(dev::ApplyOutcome::AppliedNoEffect) => applied.push(event.id),
            Ok(dev::ApplyOutcome::AlreadyApplied) => {}
            Err(e) if e.code == "event.out_of_order" && allow_reorder => {
                work.development = dev::replay(&species, &work.genome, &log, None)?;
                applied.push(event.id);
            }
            Err(e) => return Err(e.subject(event.id)),
        }
    }

    work.events.inline = Some(log);
    for id in &applied {
        work.provenance.operations.push(format!("event:{id}"));
    }
    refresh(&mut work, art)?;
    *doc = work;
    Ok(())
}

/// Record the design profile and the document's own revision log, then refresh the document.
pub(crate) fn record_design(doc: &mut CreatureDocument, profile: &str, art: &ArtDirection) -> Result<()> {
    let log = design::revision_log(doc)?;
    let revisions: thrum_gen_core::DesignLogRecord = serde_json::from_value(serde_json::to_value(&log)?)?;
    let record = thrum_gen_core::DesignRecord { profile: profile.to_string(), revisions };
    doc.design = if record.is_default() { None } else { Some(record) };
    refresh(doc, art)
}
