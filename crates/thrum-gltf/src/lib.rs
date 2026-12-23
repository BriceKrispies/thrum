//! glTF 2.0 export and import for Thrum creatures.
//!
//! # Conventions
//!
//! Thrum and glTF 2.0 share one coordinate convention, so no axis conversion is applied
//! on export or import:
//!
//! * right-handed, +Y up, +Z forward (the creature faces +Z);
//! * metres and radians; quaternions are stored `xyzw`;
//! * a bone points along its local +Y; bone 0 is the root.
//!
//! Blender's own glTF importer and exporter perform the Y-up / Z-up conversion.
//!
//! # What the GLB carries
//!
//! One mesh with one triangle primitive, one skin (one node per bone), baked animation
//! clips, morph targets, vertex colours (linear RGB, roughness in the material) and the
//! application attributes `_THRUM_KIND` and `_THRUM_PART`. Everything glTF cannot carry
//! (bone roles, joint limits, chains, eye sockets, the procedural definition, ...) goes
//! in the JSON sidecar, see [`Sidecar`].
//!
//! Import is lenient and reports what it could not use as [`ImportIssue`]s rather than
//! failing or staying silent.

mod compare;
mod container;
mod export;
mod import;
mod sidecar;

pub use compare::{compare, RoundTripReport, Tolerance};
pub use export::{export_glb, write_glb, Clip, ExportInput, MorphTarget};
pub use import::{apply_sidecar, import_glb, read_glb, ImportIssue, ImportReport, ImportedAsset, ImportedMaterial, ImportedTexture, Severity};
pub use sidecar::{read_sidecar, sidecar_for, write_sidecar, ClipInfo, Conventions, Sidecar};

use std::path::PathBuf;

/// Errors from export, import and sidecar handling.
#[derive(Debug, thiserror::Error)]
pub enum GltfError {
    #[error("i/o error on `{}`: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid export input: {0}")]
    Invalid(String),
    #[error("malformed glTF: {0}")]
    Malformed(String),
    #[error("unsupported glTF: {0}")]
    Unsupported(String),
    #[error("sidecar format version {found} is newer than the supported version {supported}")]
    Version { found: u64, supported: u32 },
}
