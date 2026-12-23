//! `thrum-gen-core`: canonical data types, stable identifiers, versioning,
//! hashing, deterministic random streams and the error contract.
//!
//! This crate has no knowledge of how creatures are generated. It defines the
//! data every other crate exchanges, so that crates depend on *contracts* and
//! not on each other.
//!
//! ```text
//! Creature = Generate(SpeciesDefinition, Seed, OrderedEvents, GeneratorVersion)
//! ```

pub mod anatomy;
pub mod artifact;
pub mod body_plan;
pub mod canonical;
pub mod document;
pub mod error;
pub mod event;
pub mod expr;
pub mod fixed;
pub mod fixtures;
pub mod revlog;
pub mod rng;
pub mod sculpt;
pub mod species;
pub mod trace;

pub use anatomy::{
    AnatomyGraph, AnatomyNode, Anchor, Blob, BodyForm, Design, FormChain, FormSection, JointDef, JointKind, Landmark, MassBinding, NodeCategory, Part,
    PartKind, Repair, SectionShape, Segment, Side, Tissue, ANATOMY_SCHEMA,
};
pub use artifact::{
    AnimationClip, AnimationRequest, BakedTextures, Bone, Emotion, FurParams, MaterialDescriptor, MeshData, MeshPart, MeshQuality, MeshReport, MorphTarget,
    PatternInstance, PointOfInterest, Pose, ResolvedRegionRule, Rgb, RigData, TextureImage, Transform,
};
pub use canonical::{canonical_bytes, content_hash, hash_bytes, pretty_json, ContentHash};
pub use document::{
    events_hash, AnimationCapabilities, AssetRef, BoneSummary, BranchOrigin, CreatureDocument, DesignLogRecord, DesignRecord, GeneratorInfo, Genome, Hashes,
    MorphologyDescriptor, NodeSummary, Phenotype, Provenance, RigDescriptor, SemanticFeatures, SpeciesRef, CREATURE_CONTRACT, DEFAULT_DESIGN_PROFILE,
    SUPPORTED_CONTRACTS,
};
pub use error::{diagnostics_to_result, has_errors, Diagnostic, OntogenError, Result, Severity};
pub use event::{
    AnchorCoord, AnchorStatus, Contribution, DevelopmentState, EventEnvelope, EventKind, EventLogRef, EventSource, FeatureActivation, FeatureAnchor, Injury,
    InjuryKind, EVENT_SCHEMA,
};
pub use fixed::{fx, Fx};
pub use revlog::{Author, AuthorKind, Revision, RevisionId, RevisionLog, RevisionOp};
pub use rng::{RngStream, StreamDomain, RNG_ALGORITHM};
pub use species::{ArtDirection, SpeciesDefinition, StructureKind, ART_SCHEMA, SPECIES_SCHEMA};

/// Version of the generation semantics. Part of every creature's reconstruction
/// identity: a creature saved under one version is never reinterpreted under another.
///
/// Bump when any change alters what a given (species, seed, events) produces:
/// genome sampling, event rules, phenotype evaluation, anatomy compilation,
/// mesh synthesis, rigging or skinning.
pub const GENERATOR_VERSION: &str = "ontogen-gen/2";

/// Parse `#rrggbb` into sRGB components.
pub fn parse_hex_color(s: &str) -> Result<Rgb> {
    let h = s.strip_prefix('#').unwrap_or(s);
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(OntogenError::new("color.invalid", format!("`{s}` is not a `#rrggbb` colour")).subject(s));
    }
    let c = |i: usize| Fx::from_ratio(i64::from_str_radix(&h[i..i + 2], 16).unwrap_or(0), 255);
    Ok([c(0), c(2), c(4)])
}
