//! Seeded genetics for a species.
//!
//! [`generate_genome`] draws one inherited value per trait, applies the species'
//! correlations and then its trait constraints. [`inherit`] mixes two parent
//! genomes. All arithmetic is [`thrum_gen_core::Fx`]. All randomness comes from one
//! [`thrum_gen_core::StreamDomain`] per trait, so adding a trait never changes the
//! values of the others.
//!
//! A species with a `shape_language` also gets a primary and a secondary shape family, a blend
//! and per-axis jitter, stored as the traits `shape.<axis>` and `Genome.shape_families`.

mod sample;
mod validate;

pub use sample::{generate_genome, inherit};
pub use validate::{validate_art, validate_genome, validate_species};
