# Rendering

`crates/thrum-gen-render` draws generated creatures with wgpu on Vulkan. One draw routine serves the windowed studio (`Renderer::render_to_view`) and offscreen capture (`Renderer::render`, which adds a padded readback). The same code produces the studio viewport and the images that the runtime's render, capture and reference commands produce. This document describes what the crate does. Its types are in `src/types.rs` and its WGSL shaders are in `shaders/`.

The crate is separate from Thrum's own renderer, `crates/thrum-render`. The two share the Vulkan-only rule, and little else. The comparison is at the end of this document.

## Modules

| Module | Contents |
|---|---|
| `gpu` | Instance, adapter selection and device creation (`create_instance`, `select_adapter`, `open_device`) |
| `renderer` | The `Renderer` type: upload, texture update, shader reload, `render` and `render_to_view` |
| `types` | Request and report types: `SceneRequest`, `SceneCreature`, `CameraSpec`, `Projection`, `ViewPreset`, `RenderPassKind`, `LightingPreset`, `Background`, `Overlays`, `StyleParams`, `AdapterReport`, `RenderStats` |
| `resources` | GPU-side data: vertex format, uniforms, per-creature buffers and textures, instance slots, morph application, fur |
| `pipelines` | Bind group layouts and render pipelines, built atomically from a set of shader sources |
| `passes` | What each pass kind does, the per-pass behaviour table, and the colour palettes (`id_color`, `part_color`, `tissue_color`, `zone_color`, `heat_color`) |
| `camera` | Deterministic framing as a pure function: presets, orbit and explicit cameras, projection, picking helpers |
| `lighting` | Lighting presets, background gradients and the sRGB and linear conversions |
| `overlay` | CPU-built overlay geometry: skeleton lines, joint dots, joint axes, contact discs |
| `shaders` | Built-in WGSL sources, loading from a directory, and CPU-side validation with naga (`validate_wgsl`) |
| `readback` | Row padding for texture-to-buffer copies, mapping and box downsampling |
| `mip` | CPU mip-chain generation with a box filter, in linear light for colour |
| `diff` | Tolerant image comparison (`image_diff`) |

The crate's dependencies are `thrum-gen-core`, `serde`, `serde_json`, `glam`, `wgpu`, `bytemuck` and `pollster`. The crate's source is 4,249 lines across fourteen files (measured with `wc -l` on `src/`).

## Vulkan only, and adapter selection

Only the Vulkan backend is ever requested. `create_instance()` builds an instance with `wgpu::Backends::VULKAN`. The studio creates its window surface from that same instance, so the device it later hands to `Renderer::with_device` can present to it. If no Vulkan adapter exists, the error is `gpu.no_vulkan_adapter`; the renderer does not fall back to another API.

`select_adapter(instance, compatible_surface)` ranks the Vulkan adapters it finds. Lower rank wins:

1. discrete GPU
2. integrated GPU
3. virtual GPU
4. any other type
5. software implementations (a CPU device, or one whose name marks it as software)

Ties keep enumeration order. With a surface, only adapters that can present to it are considered.

Two environment variables change this:

| Variable | Effect |
|---|---|
| `ONTOGEN_ADAPTER` | A case-insensitive substring of an adapter name. Only adapters whose name contains it are kept, whatever their rank, software ones included. If nothing matches, the call fails and lists the adapters it saw. |
| `ONTOGEN_GPU_VALIDATION` | Set to enable the Vulkan validation layer when it is installed. |

`open_device(adapter)` requests a device with no optional features beyond the baseline. A refusal is `gpu.device_request_failed`.

Every selection produces an `AdapterReport`:

| Field | Meaning |
|---|---|
| `backend` | Always `Vulkan` |
| `name`, `vendor`, `device` | As reported by the driver |
| `device_type` | `DiscreteGpu`, `IntegratedGpu`, `VirtualGpu`, `Cpu` or `Other` |
| `driver`, `driver_info` | Driver name and version string |
| `features` | Features enabled on the device |
| `available_features` | Features the adapter offers |
| `limits` | The limits the renderer relies on, as reported by the adapter |
| `software` | True for CPU Vulkan implementations such as lavapipe or SwiftShader |

## Renderer

| Entry point | Purpose |
|---|---|
| `Renderer::new_headless()` | Creates its own instance, selects an adapter, opens a device |
| `Renderer::with_device(device, queue, report)` | Wraps a device the caller opened (the studio shares its device this way). The renderer installs its own uncaptured-error and device-lost handlers. |
| `upload_creature(&CreatureGpuInput) -> CreatureHandle` | Uploads one creature's mesh, rig and textures |
| `update_textures(handle, &BakedTextures)` | Replaces a creature's textures |
| `remove_creature(handle)` | Frees a creature's buffers |
| `render(&SceneRequest) -> TextureImage` | Renders offscreen and reads the pixels back |
| `render_to_view(&SceneRequest, view, format)` | Renders into a caller's texture view (a swapchain image) |
| `reload_shaders(dir) -> Vec<String>` | Reads the three shader files from a directory, validates them, and rebuilds every pipeline |
| `stats() -> RenderStats` | Frame count, draw calls, triangles submitted, timings, and the shader generation |

`CreatureGpuInput` takes a `MeshData`, `BakedTextures` and a `RigData`, all from `thrum-gen-core`. Creatures are referred to by handle in a scene.

`render` and `render_to_view` both validate the request first. Sizes must be between 1 and `MAX_RENDER_SIZE` (8192) in each dimension (`render.invalid_size`), and every creature must be uploaded (`render.unknown_creature`). Device loss is sticky: after `gpu.device_lost`, a new `Renderer` is needed.

## Scene request

`SceneRequest` describes one frame:

| Field | Meaning |
|---|---|
| `creatures` | The `SceneCreature` values to draw |
| `camera` | A `CameraSpec` |
| `width`, `height` | Output size in pixels |
| `pass` | A `RenderPassKind` |
| `lighting` | A `LightingPreset` |
| `background` | `Studio` (a gradient), `Solid(rgb)` or `Transparent` |
| `overlays` | `Overlays`: ground, grid, shadows, wireframe, skeleton, joint axes, normals, contacts |
| `frame_bounds` | What presets frame and what the light and depth ranges are fitted to; `None` uses the union of the creatures' bind-pose bounds under their model matrices |
| `style` | `StyleParams` for the stylised shading; `None` uses the defaults. Only Beauty and Skeleton read it. |
| `fur` | Draw shell fur from each creature's fur map. Only Beauty and Silhouette draw fur. |
| `heat` | A `HeatRange` for the heat pass |

Each `SceneCreature` places one creature:

| Field | Meaning |
|---|---|
| `handle` | The uploaded creature |
| `model` | Model matrix (column-major) |
| `skin_matrices` | Per bone, `world_bone * inverse_bind`; empty means identity |
| `bone_world_matrices` | Posed bone matrices for the skeleton and joint-axis overlays; empty means the rig's bind pose |
| `morphs` | Blend-shape weights by morph target name, clamped to 0..1; unknown names are ignored |
| `override_positions`, `override_normals` | Model-space vertices drawn instead of the skinned mesh (identity skinning, no morphs) |
| `vertex_scalars` | One scalar per vertex, coloured by the heat pass |
| `part_filter` | When non-empty, only triangles whose three vertices belong to a listed semantic part are drawn |
| `highlight_bone` | A bone drawn in red in the skeleton overlay |
| `debug_volumes`, `debug_points` | Volumes and points drawn by the masses pass |
| `contact_points` | Ground contact points drawn as discs by the contacts overlay |

## Passes

`RenderPassKind` has sixteen kinds. Each has a lowercase name (`RenderPassKind::name` and `parse`).

| Pass | What it draws |
|---|---|
| `beauty` | The lit image, with the stylised shading, outline and fur. Default. |
| `albedo` | The base colour, with lighting |
| `normals` | Surface normals |
| `depth` | Depth |
| `id` | A flat colour per creature and region, from `id_color`. The mapping is injective over creature indices 0 to 255 and never black. |
| `skeleton` | The lit creature with the skeleton overlay |
| `weights` | Skin weights |
| `silhouette` | Creature solid black on white; fur is drawn so the silhouette matches what the viewer sees |
| `tissue` | A flat colour per tissue, from `tissue_color` |
| `zones` | A flat colour per material zone, from `zone_color` |
| `masses` | Debug volumes and points over a faint silhouette |
| `semantic` | A flat, unlit colour per semantic part, keyed by a hash of the part id |
| `curvature` | Mean curvature of the surface: convex warm, concave cool, flat pale. The colour scale is fixed to the frame bounds, so images of one creature compare across cameras. |
| `reflection` | Black and white stripes of the reflected view ray's height, which kink where the normal is discontinuous |
| `planes` | Flat-shaded planes: one normal per triangle, lit by two fixed lights |
| `heat` | `vertex_scalars` on a diverging ramp (`heat_color`), lightly shaded |

The per-pass behaviour is a table in `passes.rs` (`behavior(pass)`). It sets whether the pass uses multisampling, an sRGB target, the background, the scene extras, the overlays, the outline and the fur. Multisampling (4 samples, `MSAA_SAMPLES`) is on for Beauty, Albedo, Skeleton, Silhouette and Masses. Data passes such as Normals, Depth and Id keep one sample per pixel so their values are exact.

Supersampling: a lit pass with multisampling, the scene extras and an sRGB target (Beauty and Skeleton) renders at twice the requested width and height, then box-filters down. This is skipped when the doubled size exceeds the device's 2D texture limit or 4096 x 4096 pixels. Data passes are not supersampled.

## Overlays

`overlay.rs` builds the overlay geometry in world space on the CPU:

* Skeleton: a line from each bone to its parent and a camera-facing dot at each joint, with the highlighted bone in red (`build_skeleton`). Joint dots have radius `DOT_RADIUS` (0.008 m).
* Joint axes: three short lines per bone along its local X, Y and Z, of length `AXIS_LENGTH` (0.03 m) (`build_axes`).
* Contacts: a flat disc with a dark rim under each contact point, radius `CONTACT_RADIUS` (0.03 m), `CONTACT_SEGMENTS` (24) segments, raised `CONTACT_HEIGHT` (0.004 m) above the ground (`build_contacts`).

The ground plane, grid and shadows are part of the scene pipeline, switched by `Overlays`.

## Cameras

`camera_matrices(&CameraSpec, bounds, aspect)` is a pure function: identical inputs give identical matrices. Three forms:

| Form | Meaning |
|---|---|
| `Preset { view, projection, zoom }` | Auto-framing of the frame bounds. Presets look at the bounds centre from a distance at which the bounding sphere fits the smaller field of view. The margin constant is `FRAME_MARGIN` (1.08, described as 8%); the doc comment on `camera_matrices` says 12%, so the two disagree in the source. |
| `Orbit { target, yaw_deg, pitch_deg, distance, projection }` | Spherical placement around a target. Yaw runs from +Z towards +X. |
| `Explicit { position, target, up, projection }` | A camera at a given position looking at a target. |

View presets are `front`, `side`, `rear`, `three-quarter` (the default), `rear-three-quarter` and `top`. `ViewPreset::parse` accepts underscores and any case. The three-quarter preset uses a narrower field of view (`THREE_QUARTER_FOV_DEG` 28) at yaw 32 degrees and pitch 8 degrees. The default perspective field of view is 35 degrees. An orthographic projection takes a height in metres, and 0 fits the frame bounds.

The renderer draws with a near plane pulled in to a fraction of the camera-to-centre distance, so a ground plane that stretches towards the camera is not cut off (`camera_matrices_wide`).

Helpers exported for overlays and tools: `project_point` (a world point into an image), `pixel_ray` (the ray through an image position), `bounds_corners`, `transform_bounds`, `union_bounds` and `orbit_direction`.

## Lighting and background

`LightingPreset` has five presets: `studio` (the default), `soft`, `dramatic`, `flat` and `turnaround`. `lighting_params(preset)` gives the key, fill and kicker directions and intensities, and the ambient colours. The studio preset is described in its source as a warm key from the front left and above that clearly dominates, a cool dim fill from the other side, a strong rim from behind right and above, and low hemisphere ambient.

The studio background is a vertical gradient between `STUDIO_TOP` and `STUDIO_BOTTOM` (sRGB display values). The floor uses the same gradient, so it melts into the background.

## Fur

Fur is drawn as shells grown from the creature's fur map (`BakedTextures::fur`). `fur_shells(quality)` gives 12 shells for low, 24 for medium and 32 for high mesh quality. The shadow map receives fewer shells, `fur_shadow_shells` (a quarter of the main shells, at least two). Triangles are culled to those whose UV footprint has fur (`furred_triangles`). Only the Beauty and Silhouette passes draw fur, and creatures without a fur map draw none.

## Morph targets and overrides

Morph targets are applied on the CPU before skinning. `morph_weights` maps the scene's weights to the mesh's targets, and `apply_morphs` adds the weighted deltas to the bind-pose vertices. Morph names the mesh does not have are ignored. `override_vertices` replaces positions and normals with model-space data and skips skinning and morphs. The crate does not solve poses; the caller supplies skin matrices, bone matrices and morph weights.

## Shaders

The three built-in shaders are `shaders/mesh.wgsl`, `shaders/background.wgsl` and `shaders/overlay.wgsl`. They are compiled in with `include_str!` (`BUILTIN_SHADERS`).

`reload_shaders(dir)` reads the three files from a directory, checks each with `validate_wgsl` (a CPU-side parse and validation with naga, no GPU involved), and only then builds the new pipeline set. If any step fails, the previous pipelines stay in place and the call returns the error. `stats().shader_generation` goes up by one on success.

| Code | Cause |
|---|---|
| `shader.read_failed` | a shader file cannot be read |
| `shader.compile_failed` | a shader does not validate or a pipeline does not build |

## Readback and alignment

`padded_bytes_per_row(width)` gives the row stride the copy to a buffer needs, and `strip_row_padding` removes the padding from the mapped rows. `map_and_collect` maps the readback buffer. `box_downsample_srgb` reduces an sRGB image by an integer factor, used after supersampling.

Readback failures are `render.readback_failed`.

## Image comparison

`image_diff(a, b)` compares two images without requiring bit-identical pixels, because rendered pixels are not identical across drivers. A pixel counts as different when a channel differs by more than `DIFF_PIXEL_THRESHOLD` (2/255); `image_diff_with_threshold` takes another threshold. It returns statistics in 0..1 (`ImageDiff`). Images of different sizes are maximally different.

## Errors

Every error is an `OntogenError` with a code and a hint.

| Code | Cause |
|---|---|
| `gpu.no_vulkan_adapter` | no Vulkan adapter matches; the message lists the adapters seen |
| `gpu.wrong_backend` | an adapter is not Vulkan |
| `gpu.device_request_failed` | the device could not be opened |
| `gpu.device_lost` | the device was lost; create a new `Renderer` |
| `render.invalid_size` | a width or height outside 1 to 8192 |
| `render.unknown_creature` | a scene refers to a creature that is not uploaded |
| `render.invalid_mesh`, `render.invalid_texture` | the uploaded geometry or texture cannot be drawn |
| `render.readback_failed` | copying the frame back to the CPU failed |
| `render.gpu_error` | the device reported an error during rendering |
| `render.handles_exhausted` | no creature handle is left |
| `shader.read_failed`, `shader.compile_failed` | see Shaders |

## Differences from `thrum-render`

Both crates use wgpu on Vulkan only, and both can draw offscreen. The code shows these differences:

| Aspect | `thrum-gen-render` (this crate) | `thrum-render` (Thrum's renderer) |
|---|---|---|
| Input types | `MeshData`, `BakedTextures`, `RigData` and `SceneRequest` from `thrum-gen-core`. Plain data that the runtime can drive. | `thrum_core` types: `SkinnedMesh`, `Vertex`, `Terrain`, `Camera`, `Mat4`, `Vec3`, `EyePose` (`thrum-render/src/renderer.rs:7-9`, `scene.rs:4-5`, `:152`). |
| Shaders | Three WGSL files (`mesh`, `background`, `overlay`) compiled in with `include_str!`, with `reload_shaders` for a directory. No post-process pass. | `assets/shaders/scene.wgsl` and `assets/shaders/post.wgsl`, compiled in with `include_str!` (`thrum-render/src/renderer.rs:22-23`). |
| Colour pipeline | 8-bit sRGB offscreen target (`OFFSCREEN_FORMAT`, `Rgba8UnormSrgb`) and an unorm data target. No HDR target. | HDR `Rgba16Float` scene target (`renderer.rs:13`) and a tonemapping post pass that draws into the output view (`renderer.rs:1`, `:860`). |
| Pass set | `RenderPassKind` with sixteen kinds, including Id, Tissue, Zones, Semantic, Curvature, Reflection, Planes and Heat. Data passes stay at one sample per pixel. | `RenderMode` with seven modes: `Lit`, `Albedo`, `Normals`, `Parts`, `Weights`, `Silhouette` and `Clay` (`thrum-render/src/scene.rs:9-17`). |
| Supersampling | Lit passes (Beauty and Skeleton) render at 2x and box-filter down. | No supersampling found in the vendored source (grep for `supersampl`, `SSAA`). |
| Morph targets | Applied per creature from `SceneCreature::morphs`. | No morph handling in the vendored source. |
| Overlays | Skeleton, joint axes, contacts, normals, grid, ground, shadows, wireframe, all in `Overlays`. | Overlay lines through a `LineBatch`. |
| Adapter report | `AdapterReport` with `software` and the enabled and available features. | `AdapterReport` and `Gpu::with_instance`, which returns `WrongBackend` for a non-Vulkan adapter (`thrum-render/src/gpu.rs:55-65`). |
| Environment | `ONTOGEN_ADAPTER`, `ONTOGEN_GPU_VALIDATION` | `THRUM_VK_VALIDATION` (per the vendored source) |

One constant matches in both sources: the shadow map is 2048 pixels (`SHADOW_SIZE`).

## Source files

* `crates/thrum-gen-render/src/lib.rs`: module list and re-exports.
* `crates/thrum-gen-render/src/gpu.rs`: instance, adapter ranking, device.
* `crates/thrum-gen-render/src/renderer.rs`: the `Renderer`, `render`, `render_to_view`, supersampling, shader reload.
* `crates/thrum-gen-render/src/types.rs`: request and report types, cameras, passes, lighting and background enums.
* `crates/thrum-gen-render/src/resources.rs`: vertex format, uniforms, creature buffers, morphs, overrides, fur.
* `crates/thrum-gen-render/src/pipelines.rs`: bind group layouts and pipeline sets.
* `crates/thrum-gen-render/src/passes.rs`: the per-pass behaviour table and the colour palettes.
* `crates/thrum-gen-render/src/camera.rs`: presets, orbit, explicit cameras, projection helpers.
* `crates/thrum-gen-render/src/lighting.rs`: lighting presets, backgrounds, colour conversions.
* `crates/thrum-gen-render/src/overlay.rs`: skeleton, axes and contact geometry.
* `crates/thrum-gen-render/src/shaders.rs`: built-in and directory shader sources, `validate_wgsl`.
* `crates/thrum-gen-render/src/readback.rs`, `mip.rs`, `diff.rs`: readback, mip chains, image comparison.
* `crates/thrum-gen-render/shaders/mesh.wgsl`, `background.wgsl`, `overlay.wgsl`: the WGSL sources.

## Wired into Thrum

Searched with `grep -rn "thrum_gen_render\|thrum-gen-render" crates --include=*.rs --include=*.toml` from the repository root, with every hit under `crates/thrum-gen-*` removed. No file outside the `thrum-gen-*` crates names the crate.

(a) Thrum code outside `crates/thrum-gen-*` that calls into the crate: none. The crate is reached only through two `thrum-gen-*` crates:

* `thrum-gen-runtime` (`crates/thrum-gen-runtime/Cargo.toml:25`) uses it in its render, capture, critique, reference, deform, motion and perform command families (for example `src/commands/render_cmds.rs`, `src/commands/capture_cmds.rs:20`, `src/commands/motion_render.rs:14` and `src/annotate.rs:30`). Thrum reaches these only through `crates/thrum-tools/src/tools_gen.rs`, which runs any runtime command through `execute` (`tools_gen.rs:37-48`, and the `gen.command` tool at `:256-262`).
* `thrum-gen-studio` (`crates/thrum-gen-studio/Cargo.toml`) uses it for its viewport. Nothing outside `thrum-gen-*` depends on the studio.

What Thrum's renderer uses from its own code: `thrum-render` depends on `thrum-core` and uses its `Camera`, `SkinnedMesh`, `Vertex`, `Terrain`, `EyePose`, `Vec3` and `Mat4` types (`crates/thrum-render/src/renderer.rs:7-9`, `src/scene.rs:4-5` and `:152`), and its scene and post shaders from `assets/shaders/` (`renderer.rs:22-23`). Its callers are `crates/thrum-cli/src/main.rs:10`, `crates/thrum-studio/src/gfx.rs:5`, `crates/thrum-studio/src/app.rs:10` and `crates/thrum-tools/src/session.rs:15`, with further uses in `tools_render.rs`, `tools_sim.rs`, `tools_reference.rs` and `view.rs`.

(b) Vendored but unused by any crate outside `crates/thrum-gen-*`: yes. No crate outside those names it. Its dependents are `thrum-gen-runtime` (`Cargo.toml:25`) and `thrum-gen-studio`, and Thrum reaches the runtime only through the `gen.*` tools in `tools_gen.rs`. Thrum's renderer is `thrum-render`, which does not depend on this crate.
