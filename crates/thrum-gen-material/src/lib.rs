//! `thrum-gen-material`: procedural appearance.
//!
//! One [`MaterialDescriptor`](thrum_gen_core::MaterialDescriptor) serves both the real-time
//! renderer and the glTF export: both use the textures [`bake_textures`] produces from
//! [`shade`], so an exported model looks like the in-engine one. See `docs/materials.md`.
//!
//! When the mesh carries semantic part ids (`MeshData::part_ids`), the surface level is placed by
//! them: marking elements apply to the parts that suit them, with edges set by the element's own
//! measure and a soft blend across part boundaries. [`surface_findings`] reports category E
//! critique findings about the result.

mod bake;
mod fur;
mod lines;
mod marking;
mod noise;
mod occlusion;
mod parts;
mod placement;
mod resolve;
mod scheme;
mod shade;
mod validate;
mod vmath;

pub use bake::bake_textures;
#[doc(hidden)]
pub use bake::{bake_textures_stats, bake_textures_threads, texture_hashes, BakeStats};
pub use occlusion::{ambient_occlusion, Occluders};
pub use resolve::resolve_material;
#[doc(hidden)]
pub use resolve::resolve_material_unfiltered;
pub use shade::{palette_scheme, prepare, shade, MaterialContext, PaletteScheme, SurfaceSample, Texel};
pub use validate::{surface_findings, surface_findings_with, SurfaceChecks};
