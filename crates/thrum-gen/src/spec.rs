//! The inputs that determine a generated creature, and the errors generation reports.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{ArtDirection, CreatureDocument, EventKind, EventSource, MeshQuality, OntogenError, SpeciesDefinition};

/// Default baked texture size (the runtime's default).
pub const DEFAULT_TEXTURE_SIZE: u32 = 1024;

fn default_texture_size() -> u32 {
    DEFAULT_TEXTURE_SIZE
}

/// A species: a file path relative to the asset root, or an inline definition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SpeciesRef {
    Path(String),
    Inline(Box<SpeciesDefinition>),
}

/// An art direction: a file path relative to the asset root, or an inline definition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArtRef {
    Path(String),
    Inline(Box<ArtDirection>),
}

/// A development event, as a caller writes it. Everything but `kind` may be omitted and is then
/// filled in deterministically from the creature's current state (Ontogen's `EventInput`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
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

/// Everything that determines a generated creature.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenSpec {
    /// Species, by path or inline. Ignored when `document` is present: the saved document carries its own species.
    pub species: SpeciesRef,
    pub seed: u64,
    /// Ordered development events, applied after birth.
    #[serde(default)]
    pub events: Vec<Event>,
    /// Art direction; `None` uses `assets/gen/art/default.json`, as the runtime does.
    #[serde(default)]
    pub art: Option<ArtRef>,
    /// Art profile file path (e.g. `assets/gen/profiles/storybook.json`); `None` keeps the
    /// document's own design profile, which is the built-in `storybook`.
    #[serde(default)]
    pub profile: Option<String>,
    /// Mesh quality; the default is the runtime's `Medium`.
    #[serde(default)]
    pub quality: MeshQuality,
    /// Baked texture size, 16..=4096. The default is the runtime's 1024.
    #[serde(default = "default_texture_size")]
    pub texture_size: u32,
    /// Parameter overrides by path (see [`crate::Generator::params`]), applied on top of the generated document.
    #[serde(default)]
    pub overrides: BTreeMap<String, f64>,
    /// A complete creature document saved by Ontogen. When present it is the starting document
    /// instead of sampling from species and seed.
    #[serde(default)]
    pub document: Option<Box<CreatureDocument>>,
}

/// Errors of the generation facade.
#[derive(Debug, thiserror::Error)]
pub enum GenError {
    #[error("cannot read `{path}`: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("`{path}` is not valid: {message}")]
    Parse { path: String, message: String },
    #[error("unknown parameter `{0}`")]
    UnknownParam(String),
    #[error("parameter `{path}` = {value} is outside [{min}, {max}]")]
    OutOfBounds { path: String, value: f64, min: f64, max: f64 },
    #[error("invalid specification: {0}")]
    Invalid(String),
    #[error("synthesis failed: {0}")]
    Synthesis(String),
}

impl From<OntogenError> for GenError {
    fn from(e: OntogenError) -> Self {
        GenError::Synthesis(format!("{}: {}", e.code, e.message))
    }
}
