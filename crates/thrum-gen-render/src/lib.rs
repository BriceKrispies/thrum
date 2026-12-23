//! `thrum-gen-render`: a Vulkan renderer (wgpu) with first-class headless capture.
//!
//! One draw routine serves both the windowed studio (`Renderer::render_to_view`) and offscreen
//! capture (`Renderer::render`, which adds a padded readback). Only the Vulkan backend is ever
//! requested; if no adapter exists the error is `gpu.no_vulkan_adapter`, never a different API.
//! See `docs/rendering.md`.

mod camera;
mod diff;
mod gpu;
mod lighting;
mod mip;
mod overlay;
mod passes;
mod pipelines;
mod readback;
mod renderer;
mod resources;
mod shaders;
mod types;

pub use camera::{
    bounds_corners, camera_matrices, orbit_direction, pixel_ray, project_point, transform_bounds, union_bounds, CameraMatrices, ProjectedPoint, FRAME_MARGIN,
};
pub use diff::{image_diff, image_diff_with_threshold, ImageDiff, DIFF_PIXEL_THRESHOLD};
pub use gpu::{create_instance, open_device, select_adapter, ADAPTER_ENV, VALIDATION_ENV};
pub use lighting::{background_gradient, lighting_params, linear_to_srgb, srgb_to_linear, LightingParams, STUDIO_BOTTOM, STUDIO_TOP};
pub use mip::{generate_mips, mip_count};
pub use passes::{heat_color, id_color, part_color, part_colors, tissue_color, zone_color};
pub use readback::{padded_bytes_per_row, strip_row_padding};
pub use renderer::Renderer;
pub use resources::{MAX_RENDER_SIZE, MSAA_SAMPLES, SHADOW_SIZE};
pub use shaders::{validate_wgsl, BUILTIN_SHADERS};
pub use types::{
    style_from_art, AdapterReport, Background, CameraSpec, CreatureGpuInput, CreatureHandle, DebugVolume, HeatRange, LightingPreset, Overlays, Projection,
    RenderPassKind, RenderStats, SceneCreature, SceneRequest, StyleParams, ViewPreset, IDENTITY_MATRIX,
};
