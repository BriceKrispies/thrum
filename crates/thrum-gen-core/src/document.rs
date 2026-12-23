//! The canonical `CreatureDocument` (`ontogen.creature/1`): the versioned
//! interchange contract every subsystem consumes or produces.

use crate::artifact::MaterialDescriptor;
use crate::canonical::{content_hash, ContentHash};
use crate::error::{OntogenError, Result};
use crate::event::{DevelopmentState, EventEnvelope, EventLogRef};
use crate::fixed::Fx;
use crate::species::SpeciesDefinition;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CREATURE_CONTRACT: &str = "ontogen.creature/1";
/// Art-direction profile a creature's design is resolved under when its document names none.
pub const DEFAULT_DESIGN_PROFILE: &str = "storybook";
/// Contract revisions this build can read.
pub const SUPPORTED_CONTRACTS: &[&str] = &[CREATURE_CONTRACT];

/// Inherited trait values keyed by trait id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Genome {
    pub traits: BTreeMap<String, Fx>,
    /// Shape families the individual inherited: primary first, then secondary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shape_families: Vec<String>,
}

/// Current phenotype parameters keyed by parameter id (the morphological descriptor's values).
pub type Phenotype = BTreeMap<String, Fx>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeciesRef {
    pub id: String,
    pub revision: u32,
    /// Hash of the canonical species definition; part of the reconstruction identity.
    pub content_hash: ContentHash,
    /// The definition itself, inlined so a saved creature stays pinned to its rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<SpeciesDefinition>,
    /// Relative path to the definition inside an interchange package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeneratorInfo {
    /// Generation semantics version ([`crate::GENERATOR_VERSION`]).
    pub version: String,
    /// Random algorithm tag ([`crate::rng::RNG_ALGORITHM`]).
    pub rng: String,
    /// Crate version of the build that wrote the document (informational, not hashed).
    pub build: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeSummary {
    pub id: String,
    pub structure: String,
    pub kind: String,
    pub role: String,
    pub parent: Option<String>,
    /// Chain length in metres, quantized.
    pub length: Fx,
}

/// What the creature currently looks like, in semantic terms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MorphologyDescriptor {
    /// Phenotype parameter values.
    pub params: Phenotype,
    pub nodes: Vec<NodeSummary>,
    /// Hash over the node ids and parent links (changes only when topology changes).
    pub topology_hash: ContentHash,
    pub height: Fx,
    pub length: Fx,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoneSummary {
    pub id: String,
    pub parent: Option<String>,
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct RigDescriptor {
    pub bones: Vec<BoneSummary>,
    pub topology_hash: ContentHash,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct AnimationCapabilities {
    pub locomotion: String,
    /// Animations that can be evaluated and baked.
    pub animations: Vec<String>,
    /// Resolved controller parameters.
    pub params: BTreeMap<String, Fx>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct SemanticFeatures {
    /// Active feature ids.
    pub active: Vec<String>,
    /// Ids of persistent anchors (scars, marks, truncations); details live in `development.anchors`.
    pub anchors: Vec<String>,
}

/// Typed reference to a generated asset. `id` is `asset:<kind>/<name>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetRef {
    pub id: String,
    /// `glb`, `png`, `events`, `species`, `schema`.
    pub kind: String,
    /// `current`, `stage:<id>`, `screenshot:<view>`, …
    pub role: String,
    /// Relative path.
    pub uri: String,
    pub hash: ContentHash,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Hashes {
    /// Hash of the reconstruction identity plus canonical state (see [`CreatureDocument::compute_state_hash`]).
    pub state: ContentHash,
    pub genome: ContentHash,
    pub events: ContentHash,
    pub species: ContentHash,
    /// Geometry hash at medium quality, when geometry has been generated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<ContentHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rig: Option<ContentHash>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BranchOrigin {
    pub creature_id: String,
    pub tick: u64,
    pub state_hash: ContentHash,
    pub event_count: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Provenance {
    /// Tool that created the document, e.g. `ontogen-cli 0.1.0`.
    pub created_by: String,
    /// Operations that produced this document, oldest first (`generate`, `event:<id>`, `import`, …).
    pub operations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branched_from: Option<BranchOrigin>,
    /// Package or file this document was imported from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_from: Option<String>,
}

/// The recorded design revisions of a creature, as the document stores them: the JSON form of
/// `thrum_gen_design::RevisionLog` (`schemas/revision.schema.json`). The core crate keeps the
/// revisions as JSON values because the design types live in a crate that depends on this one;
/// the runtime converts them and checks every revision id when it applies the log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct DesignLogRecord {
    #[serde(default)]
    pub revisions: Vec<serde_json::Value>,
    /// Effective head (`rev-<16 hex>`); `None` before the first revision.
    #[serde(default)]
    pub head: Option<String>,
}

impl DesignLogRecord {
    pub fn is_empty(&self) -> bool {
        self.revisions.is_empty() && self.head.is_none()
    }
}

/// Authoring state of a creature (docs/design-ir.md, section 9): the art-direction profile its
/// design is resolved under and the append-only log of recorded design revisions.
///
/// Hashing: a document whose design section is absent, or present with the default profile and
/// an empty log, has exactly the state hash it had before this section existed. Any other design
/// section enters the state hash, so a revised creature is a different state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesignRecord {
    /// Profile id (`examples/profiles/<id>.json` or a built-in profile).
    #[serde(default = "default_design_profile")]
    pub profile: String,
    #[serde(default)]
    pub revisions: DesignLogRecord,
}

fn default_design_profile() -> String {
    DEFAULT_DESIGN_PROFILE.to_string()
}

impl Default for DesignRecord {
    fn default() -> Self {
        DesignRecord { profile: default_design_profile(), revisions: DesignLogRecord::default() }
    }
}

impl DesignRecord {
    /// The default profile and no revisions: the creature as generated.
    pub fn is_default(&self) -> bool {
        self.profile == DEFAULT_DESIGN_PROFILE && self.revisions.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreatureDocument {
    /// Contract version, [`CREATURE_CONTRACT`].
    pub contract: String,
    pub creature_id: String,
    pub species: SpeciesRef,
    /// Genesis seed.
    pub seed: u64,
    pub generator: GeneratorInfo,
    /// Anatomical schema reference ([`crate::anatomy::ANATOMY_SCHEMA`]).
    pub anatomy_schema: String,
    pub genome: Genome,
    pub development: DevelopmentState,
    pub events: EventLogRef,
    pub morphology: MorphologyDescriptor,
    pub material: MaterialDescriptor,
    pub rig: RigDescriptor,
    pub animation: AnimationCapabilities,
    /// Derived personality axes in `0..1` (docs/organism.md, section 2).
    #[serde(default)]
    pub personality: BTreeMap<String, Fx>,
    pub features: SemanticFeatures,
    #[serde(default)]
    pub assets: Vec<AssetRef>,
    pub hashes: Hashes,
    pub provenance: Provenance,
    /// Design profile and recorded revisions; absent for a creature as generated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design: Option<DesignRecord>,
}

/// The exact inputs of `Creature = Generate(SpeciesDefinition, Seed, OrderedEvents, GeneratorVersion)`
/// together with the resulting canonical state. This is what the state hash covers.
#[derive(Serialize)]
struct StateIdentity<'a> {
    contract: &'a str,
    species_id: &'a str,
    species_revision: u32,
    species_hash: &'a ContentHash,
    seed: u64,
    generator_version: &'a str,
    rng: &'a str,
    genome: &'a Genome,
    development: &'a DevelopmentState,
    events_hash: &'a ContentHash,
    /// Only a non-default design section is hashed, so documents without revisions keep their hash.
    #[serde(skip_serializing_if = "Option::is_none")]
    design: Option<&'a DesignRecord>,
}

impl CreatureDocument {
    /// Stable creature id: derived from species identity, seed and generator version only,
    /// so it never changes as the creature develops. Branches get a `~<suffix>`.
    pub fn derive_creature_id(species_id: &str, revision: u32, species_hash: &ContentHash, seed: u64, generator_version: &str) -> String {
        let h = crate::canonical::hash_bytes(format!("{species_id}\n{revision}\n{species_hash}\n{seed}\n{generator_version}").as_bytes());
        format!("cr-{}", h.short(16))
    }

    pub fn compute_state_hash(&self) -> Result<ContentHash> {
        content_hash(&StateIdentity {
            contract: &self.contract,
            species_id: &self.species.id,
            species_revision: self.species.revision,
            species_hash: &self.species.content_hash,
            seed: self.seed,
            generator_version: &self.generator.version,
            rng: &self.generator.rng,
            genome: &self.genome,
            development: &self.development,
            events_hash: &self.events.hash,
            design: self.design.as_ref().filter(|d| !d.is_default()),
        })
    }

    /// The design profile id this creature is resolved under.
    pub fn design_profile(&self) -> &str {
        self.design.as_ref().map_or(DEFAULT_DESIGN_PROFILE, |d| d.profile.as_str())
    }

    /// Inlined events, or an error telling the caller the log is external.
    pub fn inline_events(&self) -> Result<&[EventEnvelope]> {
        match &self.events.inline {
            Some(e) => Ok(e),
            None if self.events.count == 0 => Ok(&[]),
            None => Err(OntogenError::new("creature.events_external", "the creature document references an external event log that has not been loaded")
                .hint("load the interchange package the document belongs to, or use a standalone creature file")),
        }
    }

    /// Inlined species definition, or an error telling the caller it is external.
    pub fn inline_species(&self) -> Result<&SpeciesDefinition> {
        self.species.inline.as_ref().ok_or_else(|| {
            OntogenError::new("creature.species_external", "the creature document references an external species definition that has not been loaded")
                .subject(self.species.id.clone())
                .hint("load the interchange package the document belongs to, or pass --species")
        })
    }

    /// Reject contracts and generator versions this build must not reinterpret.
    pub fn check_compatibility(&self) -> Result<()> {
        if !SUPPORTED_CONTRACTS.contains(&self.contract.as_str()) {
            return Err(OntogenError::new("contract.unsupported", format!("creature contract `{}` is not supported by this build", self.contract))
                .hint(format!("supported contracts: {}", SUPPORTED_CONTRACTS.join(", "))));
        }
        if self.generator.version != crate::GENERATOR_VERSION {
            return Err(OntogenError::new(
                "generator.version_mismatch",
                format!(
                    "creature was generated by `{}`; this build implements `{}` and will not silently reinterpret it",
                    self.generator.version,
                    crate::GENERATOR_VERSION
                ),
            )
            .hint("use a build implementing the original generator version, or run an explicit migration"));
        }
        if self.generator.rng != crate::rng::RNG_ALGORITHM {
            return Err(OntogenError::new(
                "generator.rng_mismatch",
                format!("creature uses random algorithm `{}`; this build implements `{}`", self.generator.rng, crate::rng::RNG_ALGORITHM),
            ));
        }
        Ok(())
    }
}

/// Hash of an ordered event list: the canonical JSON array of each event's projection
/// `{id, tick, seq, type, params}`. Provenance (`source`), `creature_id` and `schema` are not part of
/// the hash, so histories that differ only in who recorded them hash alike.
pub fn events_hash(events: &[EventEnvelope]) -> Result<ContentHash> {
    let mut projected = Vec::with_capacity(events.len());
    for event in events {
        let value = serde_json::to_value(event)?;
        let serde_json::Value::Object(mut full) = value else {
            return Err(OntogenError::new("canonical.event", "an event did not serialize to an object").subject(event.id.clone()));
        };
        let mut kept = serde_json::Map::new();
        for key in ["id", "tick", "seq", "type", "params"] {
            if let Some(v) = full.remove(key) {
                kept.insert(key.to_string(), v);
            }
        }
        projected.push(serde_json::Value::Object(kept));
    }
    content_hash(&projected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{EventKind, EventSource, EVENT_SCHEMA};

    fn event(id: &str, intensity: f64) -> EventEnvelope {
        EventEnvelope {
            schema: EVENT_SCHEMA.to_string(),
            id: id.to_string(),
            creature_id: "cr-1".to_string(),
            tick: 5,
            seq: 0,
            kind: EventKind::Activity { activity: "swimming".to_string(), intensity: crate::fixed::fx(intensity), duration: 10 },
            source: EventSource { origin: "cli".to_string(), note: "first".to_string() },
        }
    }

    #[test]
    fn events_hash_ignores_provenance_and_creature_id_but_not_parameters() {
        let base = events_hash(&[event("a", 0.5)]).unwrap();

        let mut noted = event("a", 0.5);
        noted.source.note = "different note".to_string();
        noted.source.origin = "studio".to_string();
        assert_eq!(events_hash(&[noted]).unwrap(), base);

        let mut moved = event("a", 0.5);
        moved.creature_id = "cr-2".to_string();
        assert_eq!(events_hash(&[moved]).unwrap(), base);

        assert_ne!(events_hash(&[event("a", 0.75)]).unwrap(), base);
        assert_ne!(events_hash(&[event("b", 0.5)]).unwrap(), base);
    }
}
