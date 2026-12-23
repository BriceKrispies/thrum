//! Canonical creature operations: generation, event application, replay
//! verification, rewind and branching. Nothing here needs a GPU or builds a mesh.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{
    content_hash, events_hash, hash_bytes, AnimationCapabilities, BoneSummary, BranchOrigin, ContentHash, CreatureDocument, EventEnvelope, EventKind,
    EventLogRef, EventSource, Fx, GeneratorInfo, Genome, Hashes, MorphologyDescriptor, NodeSummary, OntogenError, Provenance, Result, RigDescriptor,
    SemanticFeatures, SpeciesDefinition, SpeciesRef, ANATOMY_SCHEMA, CREATURE_CONTRACT, EVENT_SCHEMA, GENERATOR_VERSION, RNG_ALGORITHM,
};
use thrum_gen_development as dev;

pub const BUILD: &str = env!("CARGO_PKG_VERSION");

/// An event as callers write it: everything but `type`/`params` may be omitted
/// and is filled in deterministically from the creature's current state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creature_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u32>,
    #[serde(flatten)]
    pub kind: EventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<EventSource>,
}

/// Parse a JSON value holding one event or an array of events.
pub fn parse_event_inputs(value: serde_json::Value) -> Result<Vec<EventInput>> {
    let list = match value {
        serde_json::Value::Array(a) => a,
        other => vec![other],
    };
    list.into_iter()
        .enumerate()
        .map(|(i, v)| {
            serde_json::from_value::<EventInput>(v).map_err(|e| {
                OntogenError::new("event.parse", format!("event #{i} is not a valid event: {e}"))
                    .hint("an event needs `type` and `params`; see `ontogen schema --command event.apply` and schemas/event.schema.json")
            })
        })
        .collect()
}

/// Resolved animation parameters are stored within `-limit..=limit`.
const ANIMATION_PARAM_LIMIT: i32 = 1000;

fn base_id(creature_id: &str) -> &str {
    creature_id.split('~').next().unwrap_or(creature_id)
}

/// The built-in art direction (`examples/art/default.json`). Descriptors stored in a creature
/// document are always derived under it, so a document never depends on a session's styling.
pub fn builtin_art() -> &'static thrum_gen_core::ArtDirection {
    static ART: std::sync::OnceLock<thrum_gen_core::ArtDirection> = std::sync::OnceLock::new();
    ART.get_or_init(|| serde_json::from_str(include_str!("../../../assets/gen/art/default.json")).expect("built-in art direction parses"))
}

/// Expression environment for derived descriptors: the development environment plus
/// `personality.<axis>` and `art.<group>.<field>`.
pub fn derived_env<'a>(
    base: &'a dyn Fn(&str) -> Option<Fx>,
    personality: &'a BTreeMap<String, Fx>,
    art: &'a thrum_gen_core::ArtDirection,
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
fn derive_descriptors(doc: &mut CreatureDocument, species: &SpeciesDefinition) -> Result<()> {
    let phenotype = dev::express_phenotype(species, &doc.genome, &doc.development)?;
    let base_env = dev::expression_env(&doc.genome, &doc.development, species, &phenotype);
    let personality = dev::express_personality(species, &doc.genome, &doc.development, &phenotype)?;
    let art = builtin_art();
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
    // Numeric surface values recorded by design revisions (the palette pin `look.palette`, look and
    // material keys) reach the material resolution as the art values they name.
    let revised = crate::design::revised_art(doc)?;
    let material_env = |name: &str| name.strip_prefix("art.").and_then(|k| revised.get(k).copied()).or_else(|| env(name));
    doc.material = thrum_gen_material::resolve_material(species, doc.seed, &material_env, &doc.development)?;

    let mut params = BTreeMap::new();
    for (name, expr) in &species.animation.params {
        let v = thrum_gen_core::expr::eval_str(expr, &env).map_err(|e| e.subject(format!("animation.params.{name}")))?;
        params.insert(name.clone(), v.clamp(Fx::from_int(-ANIMATION_PARAM_LIMIT), Fx::from_int(ANIMATION_PARAM_LIMIT)));
    }
    for inj in &doc.development.injuries {
        if inj.injury == thrum_gen_core::InjuryKind::Fracture {
            if let Some(v) = env(&format!("injury.{}", inj.target)) {
                params.insert(format!("limp.{}", inj.target), v);
            }
        }
    }
    // Personality and social state reach the animation controllers as parameters.
    for (axis, v) in &personality {
        params.insert(format!("personality.{axis}"), *v);
    }
    for (kind, v) in &doc.development.social {
        params.insert(format!("social.{kind}"), *v);
    }
    params.insert("state.fatigue".to_string(), (Fx::ONE - doc.development.nutrition).clamp01());
    let supported = thrum_gen_animation::supported_animations(&species.animation.locomotion);
    doc.animation = AnimationCapabilities {
        locomotion: species.animation.locomotion.clone(),
        animations: species.animation.capabilities.iter().filter(|c| supported.contains(&c.as_str())).cloned().collect(),
        params,
    };
    doc.personality = personality.clone();
    doc.features = SemanticFeatures {
        active: doc.development.features.keys().cloned().collect(),
        anchors: doc.development.anchors.iter().map(|a| a.id.clone()).collect(),
    };
    doc.hashes.rig = Some(rig.rig_hash());
    Ok(())
}

/// Recompute every derived field and hash of the document from its canonical inputs
/// (inlined species, seed, genome, development state, inlined events).
pub fn refresh(doc: &mut CreatureDocument) -> Result<()> {
    let species = doc.inline_species()?.clone();
    let events = doc.inline_events()?.to_vec();
    doc.species.content_hash = content_hash(&species)?;
    doc.events.count = events.len() as u64;
    doc.events.hash = events_hash(&events)?;
    let previous_geometry = doc.hashes.geometry.take();
    let previous_state = doc.hashes.state.clone();
    derive_descriptors(doc, &species)?;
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

/// Prefix of the provenance operation that records how a bred creature came to be.
pub const BREED_OPERATION: &str = "breed:";

/// One parent of a bred creature, as recorded in the child's provenance. The genome is stored in
/// full so the child can be regenerated, and its integrity checked, without the parents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParentRecord {
    pub creature_id: String,
    /// State hash of the parent at the moment of breeding.
    pub state_hash: ContentHash,
    pub genome_hash: ContentHash,
    pub genome: Genome,
}

/// The inputs of `Inherit(species, parent a, parent b, seed)`. A bred creature's identity is
/// (species, the genome hashes of both parents in order, seed).
///
/// `thrum_gen_core::Provenance` has no field for parents, so the record travels as one entry of
/// `provenance.operations`: the text [`BREED_OPERATION`] followed by this value as compact JSON.
/// Operations are never part of the state hash; the creature id and `replay` bind the record to
/// the creature.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Breeding {
    pub seed: u64,
    pub parents: [ParentRecord; 2],
}

impl Breeding {
    /// The provenance operation text carrying this record.
    pub fn operation(&self) -> Result<String> {
        Ok(format!("{BREED_OPERATION}{}", serde_json::to_string(self)?))
    }
}

/// The breeding record of a document, when it was bred.
pub fn breeding_of(doc: &CreatureDocument) -> Result<Option<Breeding>> {
    let Some(op) = doc.provenance.operations.iter().find(|o| o.starts_with(BREED_OPERATION)) else {
        return Ok(None);
    };
    let record: Breeding = serde_json::from_str(&op[BREED_OPERATION.len()..]).map_err(|e| {
        OntogenError::new("creature.breeding", format!("the breeding record in provenance.operations does not parse: {e}"))
            .subject(doc.creature_id.clone())
            .hint("rebuild the creature with `breed` from its parents")
    })?;
    Ok(Some(record))
}

fn derive_bred_id(species: &SpeciesRef, seed: u64, generator_version: &str, a: &ContentHash, b: &ContentHash) -> String {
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

/// A creature at genesis: its genome comes from the seed (`breeding` is `None`) or from inheritance.
fn fresh(species: &SpeciesDefinition, seed: u64, created_by: &str, breeding: Option<&Breeding>) -> Result<CreatureDocument> {
    let diags = thrum_gen_genetics::validate_species(species);
    thrum_gen_core::diagnostics_to_result("species.invalid", "the species definition is invalid", diags)?;
    let species_hash = content_hash(species)?;
    let species_ref =
        SpeciesRef { id: species.id.clone(), revision: species.revision, content_hash: species_hash.clone(), inline: Some(species.clone()), uri: None };
    let (genome, creature_id, operation) = match breeding {
        None => (
            thrum_gen_genetics::generate_genome(species, seed)?,
            CreatureDocument::derive_creature_id(&species.id, species.revision, &species_hash, seed, GENERATOR_VERSION),
            format!("generate:seed={seed}"),
        ),
        Some(b) => (
            thrum_gen_genetics::inherit(species, &b.parents[0].genome, &b.parents[1].genome, seed)?,
            derive_bred_id(&species_ref, seed, GENERATOR_VERSION, &b.parents[0].genome_hash, &b.parents[1].genome_hash),
            b.operation()?,
        ),
    };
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
        provenance: Provenance { created_by: created_by.to_string(), operations: vec![operation], ..Default::default() },
        design: None,
    };
    refresh(&mut doc)?;
    Ok(doc)
}

/// `Generate(SpeciesDefinition, Seed, [], GeneratorVersion)`.
pub fn generate(species: &SpeciesDefinition, seed: u64, created_by: &str) -> Result<CreatureDocument> {
    fresh(species, seed, created_by, None)
}

/// Offspring of two creatures of one species: `Inherit(species, a, b, seed)`.
///
/// Both parents are checked for integrity first. The child's genome comes from
/// `thrum_gen_genetics::inherit`; its provenance records both parents (creature id, state hash and
/// genome), so `replay` can rebuild it. The child starts at tick 0 with an empty event log.
pub fn breed(a: &CreatureDocument, b: &CreatureDocument, seed: u64, created_by: &str) -> Result<CreatureDocument> {
    for parent in [a, b] {
        parent.check_compatibility()?;
        verify_integrity(parent)?;
    }
    if a.species.content_hash != b.species.content_hash {
        return Err(OntogenError::new(
            "breed.species_mismatch",
            format!("parents come from different species definitions (`{}` and `{}`)", a.species.id, b.species.id),
        )
        .subjects([a.creature_id.clone(), b.creature_id.clone()])
        .hint("breed two creatures generated from the same species definition"));
    }
    let record = |parent: &CreatureDocument| -> Result<ParentRecord> {
        Ok(ParentRecord {
            creature_id: parent.creature_id.clone(),
            state_hash: parent.hashes.state.clone(),
            genome_hash: content_hash(&parent.genome)?,
            genome: parent.genome.clone(),
        })
    };
    let breeding = Breeding { seed, parents: [record(a)?, record(b)?] };
    fresh(a.inline_species()?, seed, created_by, Some(&breeding))
}

/// What applying a batch of events did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApplyReport {
    /// Ids of events that changed the log, in application order.
    pub applied: Vec<String>,
    /// Ids that were already in the log with identical content (idempotent no-ops).
    pub already_applied: Vec<String>,
    /// Ids accepted by the log that matched no rule of the species (recorded, no effect).
    pub no_effect: Vec<String>,
    /// True when an event had to be inserted before the head of the log and the history was replayed.
    pub replayed: bool,
    pub tick_before: u64,
    pub tick_after: u64,
    pub stage_before: String,
    pub stage_after: String,
    pub state_hash_before: thrum_gen_core::ContentHash,
    pub state_hash_after: thrum_gen_core::ContentHash,
    /// Phenotype parameters that changed: id → [before, after].
    pub phenotype_changes: BTreeMap<String, [Fx; 2]>,
    pub features_activated: Vec<String>,
    /// True when the set of anatomical nodes changed (mesh and rig topology differ).
    pub topology_changed: bool,
}

fn fill_event(doc: &CreatureDocument, input: EventInput, log: &[EventEnvelope], origin: &str) -> Result<EventEnvelope> {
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
            .subject(cid.clone())
            .hint("omit `creature_id` to address whichever creature the event is applied to"));
        }
    }
    // Re-submitting an event that is already in the log (same id, same content) must be recognised
    // as that event, so unspecified ordering fields take the values it was recorded with.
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
                    OntogenError::new("event.invalid_params", format!("event `{}` already uses the largest `seq` at tick {tick}", e.id))
                        .subject(e.id.clone())
                        .hint("give the new event an explicit `tick` or `seq`")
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
/// Events at or after the current tick are applied incrementally. An event
/// earlier than the current tick is rejected with `event.out_of_order` unless
/// `allow_reorder` is set, in which case it is inserted into the log at its
/// ordered position and the whole history is replayed from genesis.
pub fn apply_events(doc: &mut CreatureDocument, inputs: Vec<EventInput>, allow_reorder: bool, origin: &str) -> Result<ApplyReport> {
    doc.check_compatibility()?;
    verify_integrity(doc)?;
    let species = doc.inline_species()?.clone();
    let mut work = doc.clone();
    let mut log = work.inline_events()?.to_vec();
    let before_nodes: Vec<String> = doc.morphology.nodes.iter().map(|n| n.id.clone()).collect();
    let before_features: Vec<String> = doc.development.features.keys().cloned().collect();
    let mut report = ApplyReport {
        applied: Vec::new(),
        already_applied: Vec::new(),
        no_effect: Vec::new(),
        replayed: false,
        tick_before: doc.development.tick,
        tick_after: doc.development.tick,
        stage_before: doc.development.stage.clone(),
        stage_after: doc.development.stage.clone(),
        state_hash_before: doc.hashes.state.clone(),
        state_hash_after: doc.hashes.state.clone(),
        phenotype_changes: BTreeMap::new(),
        features_activated: Vec::new(),
        topology_changed: false,
    };

    for input in inputs {
        let event = fill_event(&work, input, &log, origin)?;
        match dev::insert_event(&mut log, event.clone())? {
            dev::InsertOutcome::Duplicate => {
                report.already_applied.push(event.id);
                continue;
            }
            dev::InsertOutcome::Appended => {}
            dev::InsertOutcome::Inserted { .. } => {
                // Applying an event that sorts before the end of the log one by one would give a
                // state that differs from replaying the log.
                if !allow_reorder {
                    return Err(OntogenError::new("event.out_of_order", format!("event `{}` sorts before events that are already in the log", event.id))
                        .subject(event.id)
                        .hint("pass `allow_reorder` to insert it at its ordered position and replay the history"));
                }
                work.development = dev::replay(&species, &work.genome, &log, None)?;
                report.replayed = true;
                report.applied.push(event.id);
                continue;
            }
        }
        match dev::apply_event(&species, &work.genome, &mut work.development, &event) {
            Ok(dev::ApplyOutcome::Applied) => report.applied.push(event.id),
            Ok(dev::ApplyOutcome::AppliedNoEffect) => {
                report.applied.push(event.id.clone());
                report.no_effect.push(event.id);
            }
            Ok(dev::ApplyOutcome::AlreadyApplied) => report.already_applied.push(event.id),
            Err(e) if e.code == "event.out_of_order" && allow_reorder => {
                work.development = dev::replay(&species, &work.genome, &log, None)?;
                report.replayed = true;
                report.applied.push(event.id);
            }
            Err(e) => return Err(e.subject(event.id)),
        }
    }

    work.events.inline = Some(log);
    for id in &report.applied {
        work.provenance.operations.push(format!("event:{id}"));
    }
    refresh(&mut work)?;

    report.tick_after = work.development.tick;
    report.stage_after = work.development.stage.clone();
    report.state_hash_after = work.hashes.state.clone();
    for (k, after) in &work.morphology.params {
        let before = doc.morphology.params.get(k).copied().unwrap_or(Fx::ZERO);
        if before != *after {
            report.phenotype_changes.insert(k.clone(), [before, *after]);
        }
    }
    report.features_activated = work.development.features.keys().filter(|f| !before_features.contains(f)).cloned().collect();
    let after_nodes: Vec<String> = work.morphology.nodes.iter().map(|n| n.id.clone()).collect();
    report.topology_changed = before_nodes != after_nodes;
    *doc = work;
    Ok(report)
}

/// Outcome of rebuilding a creature from genesis and comparing with what the document records.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub verified: bool,
    pub genome_matches: bool,
    pub state_matches: bool,
    pub events_hash_matches: bool,
    pub species_hash_matches: bool,
    pub descriptors_match: bool,
    pub recorded_state_hash: thrum_gen_core::ContentHash,
    pub replayed_state_hash: thrum_gen_core::ContentHash,
    pub event_count: u64,
    pub tick: u64,
    pub generator_version: String,
    /// What differed, when not verified.
    pub mismatches: Vec<String>,
}

/// Check a document's recorded identity, hashes and event order against its own inlined inputs,
/// without regenerating anything. Every operation that builds on a document calls this first, so a
/// hand-edited document is refused before it can be mutated.
pub fn verify_integrity(doc: &CreatureDocument) -> Result<()> {
    let fail = |message: String| {
        OntogenError::new("creature.integrity", message)
            .subject(doc.creature_id.clone())
            .hint("run `replay` to see what differs, and rebuild the document from its seed and events")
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

/// Morphology fields that do not depend on the floating-point math of the platform: the phenotype
/// parameters, the node structure and the topology hash. Heights and lengths are left out.
fn morphology_stable_eq(a: &MorphologyDescriptor, b: &MorphologyDescriptor) -> bool {
    a.params == b.params
        && a.topology_hash == b.topology_hash
        && a.nodes.len() == b.nodes.len()
        && a.nodes.iter().zip(&b.nodes).all(|(x, y)| x.id == y.id && x.structure == y.structure && x.kind == y.kind && x.role == y.role && x.parent == y.parent)
}

/// Regenerate from (species, seed, events) alone and compare with the stored state.
pub fn replay(doc: &CreatureDocument) -> Result<(CreatureDocument, ReplayReport)> {
    doc.check_compatibility()?;
    let species = doc.inline_species()?;
    let events = doc.inline_events()?;
    let breeding = breeding_of(doc)?;
    let mut rebuilt = fresh(species, doc.seed, &doc.provenance.created_by, breeding.as_ref())?;
    let derived_base = base_id(&rebuilt.creature_id).to_string();
    if let Some((_, suffix)) = doc.creature_id.split_once('~') {
        rebuilt.creature_id = format!("{derived_base}~{suffix}");
    }
    rebuilt.provenance = doc.provenance.clone();
    rebuilt.assets = doc.assets.clone();
    // Recorded design revisions are canonical input, like the events: they replay with the creature.
    rebuilt.design = doc.design.clone();
    rebuilt.development = dev::replay(species, &rebuilt.genome, events, None)?;
    rebuilt.events.inline = Some(events.to_vec());
    refresh(&mut rebuilt)?;
    rebuilt.hashes.geometry = doc.hashes.geometry.clone();

    let mut mismatches = Vec::new();
    if base_id(&doc.creature_id) != derived_base {
        mismatches.push(format!("creature id `{}` does not match the id derived from its species, seed and generator (`{derived_base}`)", doc.creature_id));
    }
    let genome_matches = rebuilt.genome == doc.genome;
    if !genome_matches {
        mismatches.push("genome differs from the one regenerated from the seed".to_string());
    }
    let genome_hash_matches = rebuilt.hashes.genome == doc.hashes.genome;
    if !genome_hash_matches {
        mismatches.push("recorded genome hash differs from the hash of the regenerated genome".to_string());
    }
    let state_matches = rebuilt.development == doc.development;
    if !state_matches {
        mismatches.push("development state differs from the replayed event history".to_string());
    }
    let events_hash_matches = rebuilt.events.hash == doc.events.hash && rebuilt.events.count == doc.events.count;
    if !events_hash_matches {
        mismatches.push("recorded event-log hash or count does not match the inlined events".to_string());
    }
    if rebuilt.hashes.events != doc.hashes.events {
        mismatches.push("recorded hashes.events differs from the hash of the inlined events".to_string());
    }
    let species_hash_matches = rebuilt.species.content_hash == doc.species.content_hash;
    if !species_hash_matches {
        mismatches.push("recorded species hash does not match the inlined species definition".to_string());
    }
    if rebuilt.hashes.species != doc.hashes.species {
        mismatches.push("recorded hashes.species differs from the hash of the inlined species".to_string());
    }
    if doc.hashes.rig.is_some() && rebuilt.hashes.rig != doc.hashes.rig {
        mismatches.push("recorded rig hash differs from the rig derived from the replayed state".to_string());
    }
    // Heights and lengths are quantised from f32 geometry and may differ by a step across math
    // libraries, so only the platform-independent parts of the morphology are compared.
    let descriptors_match = morphology_stable_eq(&rebuilt.morphology, &doc.morphology)
        && rebuilt.material == doc.material
        && rebuilt.rig == doc.rig
        && rebuilt.animation == doc.animation
        && rebuilt.features == doc.features;
    if !descriptors_match {
        mismatches.push("derived descriptors (morphology, material, rig, animation or features) are stale".to_string());
    }
    let hash_matches = rebuilt.hashes.state == doc.hashes.state;
    if !hash_matches {
        mismatches.push("recorded state hash differs from the replayed state hash".to_string());
    }
    let report = ReplayReport {
        verified: mismatches.is_empty(),
        genome_matches: genome_matches && genome_hash_matches,
        state_matches,
        events_hash_matches,
        species_hash_matches,
        descriptors_match,
        recorded_state_hash: doc.hashes.state.clone(),
        replayed_state_hash: rebuilt.hashes.state.clone(),
        event_count: events.len() as u64,
        tick: rebuilt.development.tick,
        generator_version: doc.generator.version.clone(),
        mismatches,
    };
    Ok((rebuilt, report))
}

/// The creature as it was at `tick` (same identity, history cut at that tick).
pub fn rewind(doc: &CreatureDocument, tick: u64) -> Result<CreatureDocument> {
    doc.check_compatibility()?;
    verify_integrity(doc)?;
    if tick > doc.development.tick {
        return Err(OntogenError::new("rewind.future_tick", format!("cannot rewind to tick {tick}: the creature is at tick {}", doc.development.tick))
            .hint("use `advance` to move forward in time"));
    }
    let species = doc.inline_species()?;
    let events = dev::truncate_log(doc.inline_events()?, tick);
    let mut out = doc.clone();
    out.development = dev::replay(species, &doc.genome, &events, Some(tick))?;
    out.events.inline = Some(events);
    // Assets describe the state they were made from, not the rewound one.
    out.assets.clear();
    out.provenance.operations.push(format!("rewind:tick={tick}"));
    refresh(&mut out)?;
    Ok(out)
}

/// A new line of history that shares this creature's past up to `at_tick`.
pub fn branch(doc: &CreatureDocument, at_tick: Option<u64>, label: &str) -> Result<CreatureDocument> {
    doc.check_compatibility()?;
    verify_integrity(doc)?;
    let tick = at_tick.unwrap_or(doc.development.tick);
    let mut out = rewind(doc, tick)?;
    out.provenance.operations.pop();
    let label: String = label.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if label.is_empty() {
        return Err(OntogenError::new("branch.label", "a branch needs a label made of letters, digits, `-` or `_`"));
    }
    out.provenance.branched_from =
        Some(BranchOrigin { creature_id: doc.creature_id.clone(), tick, state_hash: out.hashes.state.clone(), event_count: out.events.count });
    out.creature_id = format!("{}~{label}", base_id(&doc.creature_id));
    out.provenance.operations.push(format!("branch:{label}@{tick}"));
    out.assets.clear();
    Ok(out)
}

/// Re-pin a creature to a different species revision by regenerating it from its seed and
/// event history under the new definition. This is the only way a saved creature changes rules.
pub fn migrate(doc: &CreatureDocument, species: &SpeciesDefinition) -> Result<CreatureDocument> {
    doc.check_compatibility()?;
    verify_integrity(doc)?;
    let mut events = doc.inline_events()?.to_vec();
    let breeding = breeding_of(doc)?;
    let mut out = fresh(species, doc.seed, &doc.provenance.created_by, breeding.as_ref())?;
    // The events now belong to the creature that the new species definition derives.
    let new_base = base_id(&out.creature_id).to_string();
    for e in &mut events {
        e.creature_id = new_base.clone();
    }
    out.assets.clear();
    out.provenance = doc.provenance.clone();
    out.provenance.operations.push(format!("migrate:{}@{}->{}@{}", doc.species.id, doc.species.revision, species.id, species.revision));
    out.development = dev::replay(species, &out.genome, &events, None)?;
    out.events.inline = Some(events);
    // Revisions name semantic parts, so they carry over; one the new definition cannot apply is
    // reported when the creature is next synthesized.
    out.design = doc.design.clone();
    refresh(&mut out)?;
    Ok(out)
}

/// Structural checks of a document against its own canonical inputs.
pub fn validate_document(doc: &CreatureDocument) -> Vec<thrum_gen_core::Diagnostic> {
    use thrum_gen_core::Diagnostic;
    let mut out = Vec::new();
    if let Err(e) = doc.check_compatibility() {
        out.push(Diagnostic::error(&e.code, e.message));
        return out;
    }
    let species = match doc.inline_species() {
        Ok(s) => s,
        Err(e) => {
            out.push(Diagnostic::error(&e.code, e.message));
            return out;
        }
    };
    out.extend(thrum_gen_genetics::validate_species(species));
    out.extend(thrum_gen_genetics::validate_genome(species, &doc.genome));
    if doc.species.id != species.id || doc.species.revision != species.revision {
        out.push(Diagnostic::error("creature.species_ref", "species reference does not match the inlined definition").subject(doc.species.id.clone()));
    }
    match replay(doc) {
        Ok((_, report)) => {
            for m in report.mismatches {
                out.push(Diagnostic::error("creature.replay_mismatch", m));
            }
        }
        Err(e) => out.push(Diagnostic::error(&e.code, e.message).subject(doc.creature_id.clone())),
    }
    out
}
