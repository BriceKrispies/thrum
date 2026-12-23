//! `thrum-gen-export`: standard asset export and import.
//!
//! * PNG encode/decode for baked textures.
//! * A glTF 2.0 binary (GLB) writer, an internal structural validator, a bridge to the Khronos
//!   `gltf_validator`, and an importer for ordinary GLB files.
//! * The interchange package (directory or zip) holding a creature document, its species,
//!   its event log and its generated artifacts, with a hashed manifest.
//!
//! Conventions: +Y up, +Z forward, metres, column-major matrices, quaternions `[x, y, z, w]`,
//! counter-clockwise triangles, UV (0, 0) at the top left.

mod glb_import;
mod glb_read;
mod glb_validate;
mod glb_write;
mod khronos;
mod metadata;
mod package;
mod png_io;
mod xform;

pub use glb_import::{import_glb, ImportedAsset};
pub use glb_validate::{validate_glb, GlbReport, GlbStats};
pub use glb_write::{write_glb, write_glb_with_root, GlbInput, GlbRootMotion};
pub use khronos::{run_khronos_validator, KhronosValidation};
pub use metadata::{validate_metadata, GLB_METADATA_SCHEMA};
pub use package::{
    read_package, read_package_with_limit, validate_package, write_package_dir, write_package_zip, LoadedPackage, ManifestEntry, PackageContents,
    PackageManifest, PACKAGE_FORMAT,
};
pub use png_io::{decode_png, encode_png};
