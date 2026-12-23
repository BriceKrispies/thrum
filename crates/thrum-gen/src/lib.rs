//! Creature generation facade over the vendored Ontogen crates.
//!
//! A [`GenSpec`] (species, seed, events, art, profile, quality, texture size, parameter overrides)
//! goes into a [`Generator`], which returns a [`Generated`] creature: its document, anatomy graph,
//! skinned mesh, rig, baked textures, validation diagnostics, stage timings and stage hashes.
//! There is no rendering, command layer or session here.

mod creature;
mod design;
mod generator;
mod params;
mod physics;
mod spec;

pub use generator::{Generated, Generator, StageHashes};
pub use params::{set_param, Affects, GenParam};
pub use spec::{ArtRef, Event, GenError, GenSpec, SpeciesRef, DEFAULT_TEXTURE_SIZE};

pub use thrum_gen_core::{AnatomyGraph, BakedTextures, ContentHash, CreatureDocument, Diagnostic, MeshData, MeshQuality, RigData, Severity};
