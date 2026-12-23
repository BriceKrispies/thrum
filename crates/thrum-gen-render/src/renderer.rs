//! The renderer: owns the device, uploads creatures and draws scenes.
//!
//! `render` (offscreen, with readback) and `render_to_view` (into a swapchain view) share one draw
//! routine, `encode_scene`.

use crate::camera::{bounds_corners, camera_matrices_wide, transform_bounds, union_bounds};
use crate::gpu::{create_instance, open_device, select_adapter};
use crate::lighting::{background_gradient, light_view_proj, lighting_params, srgb_to_linear, STUDIO_BOTTOM};
use crate::overlay::{build_axes, build_contacts, build_skeleton, OverlayGeometry};
use crate::passes::{behavior, PassBehavior};
use crate::pipelines::{Layouts, PipelineSet, VariantKey};
use crate::readback::{box_downsample_srgb, map_and_collect, padded_bytes_per_row};
use crate::resources::{
    build_unit_sphere, build_vertices, fur_shadow_shells, material_bind_group, matrix_capacity, rig_overlay_data, upload_geometry, upload_textures,
    volume_instance, CreatureGpu, FrameUniform, FurGpu, VolumeInstance, DEPTH_FORMAT, MAX_OCCLUDERS, MAX_RENDER_SIZE, MSAA_SAMPLES, OFFSCREEN_DATA_FORMAT,
    OFFSCREEN_FORMAT, POINT_RADIUS, SHADOW_SIZE,
};
use crate::shaders::{validate_wgsl, ShaderSources};
use crate::types::{AdapterReport, Background, CreatureGpuInput, CreatureHandle, RenderStats, SceneCreature, SceneRequest, StyleParams};
use bytemuck::Pod;
use glam::{Mat4, Vec3};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use thrum_gen_core::{BakedTextures, OntogenError, Result, TextureImage};
use wgpu::util::DeviceExt;

// ------------------------------------------------------------------ gpu issues

/// Errors wgpu reports outside any error scope, and device loss, collected for the caller.
#[derive(Default)]
struct Issues {
    errors: Mutex<Vec<String>>,
    lost: Mutex<Option<String>>,
}

impl Issues {
    fn push_error(&self, message: String) {
        let mut errors = self.errors.lock().unwrap_or_else(|e| e.into_inner());
        if errors.len() < 16 {
            errors.push(message);
        }
    }

    fn set_lost(&self, message: String) {
        *self.lost.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
    }

    fn lost(&self) -> Option<String> {
        self.lost.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn take_errors(&self) -> Vec<String> {
        std::mem::take(&mut *self.errors.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

// --------------------------------------------------------------- target cache

struct Offscreen {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    srgb_view: wgpu::TextureView,
    unorm_view: wgpu::TextureView,
}

struct DepthTarget {
    width: u32,
    height: u32,
    samples: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct MsaaTarget {
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// Render targets cached by size and sample count; entries of any other size are released when a
/// frame of a new size arrives.
#[derive(Default)]
struct TargetCache {
    offscreen: Option<Offscreen>,
    depth: Vec<DepthTarget>,
    msaa: Vec<MsaaTarget>,
}

impl TargetCache {
    fn prune(&mut self, width: u32, height: u32) {
        if self.offscreen.as_ref().is_some_and(|o| (o.width, o.height) != (width, height)) {
            if let Some(o) = self.offscreen.take() {
                o.texture.destroy();
            }
        }
        self.depth.retain(|d| {
            let keep = (d.width, d.height) == (width, height);
            if !keep {
                d.texture.destroy();
            }
            keep
        });
        self.msaa.retain(|m| {
            let keep = (m.width, m.height) == (width, height);
            if !keep {
                m.texture.destroy();
            }
            keep
        });
    }

    fn destroy_all(&mut self) {
        self.prune(u32::MAX, u32::MAX);
        if let Some(o) = self.offscreen.take() {
            o.texture.destroy();
        }
    }

    fn offscreen(&mut self, device: &wgpu::Device, width: u32, height: u32) -> (wgpu::Texture, wgpu::TextureView, wgpu::TextureView) {
        let o = self.offscreen.get_or_insert_with(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("offscreen.color"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: OFFSCREEN_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[OFFSCREEN_DATA_FORMAT],
            });
            let srgb_view =
                texture.create_view(&wgpu::TextureViewDescriptor { label: Some("offscreen.srgb"), format: Some(OFFSCREEN_FORMAT), ..Default::default() });
            let unorm_view =
                texture.create_view(&wgpu::TextureViewDescriptor { label: Some("offscreen.unorm"), format: Some(OFFSCREEN_DATA_FORMAT), ..Default::default() });
            Offscreen { width, height, texture, srgb_view, unorm_view }
        });
        (o.texture.clone(), o.srgb_view.clone(), o.unorm_view.clone())
    }

    fn depth_view(&mut self, device: &wgpu::Device, width: u32, height: u32, samples: u32) -> wgpu::TextureView {
        if let Some(d) = self.depth.iter().find(|d| (d.width, d.height, d.samples) == (width, height, samples)) {
            return d.view.clone();
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target.depth"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.depth.push(DepthTarget { width, height, samples, texture, view: view.clone() });
        view
    }

    fn msaa_view(&mut self, device: &wgpu::Device, width: u32, height: u32, format: wgpu::TextureFormat) -> wgpu::TextureView {
        if let Some(m) = self.msaa.iter().find(|m| (m.width, m.height, m.format) == (width, height, format)) {
            return m.view.clone();
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target.msaa"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: MSAA_SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.msaa.push(MsaaTarget { width, height, format, texture, view: view.clone() });
        view
    }
}

/// A vertex buffer rewritten every frame, grown by doubling.
#[derive(Default)]
struct DynamicBuffer {
    buffer: Option<wgpu::Buffer>,
    capacity: u64,
}

impl DynamicBuffer {
    /// Uploads `data`; returns the byte length written.
    fn write<T: Pod>(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, label: &str, data: &[T]) -> u64 {
        let bytes = std::mem::size_of_val(data) as u64;
        if bytes == 0 {
            return 0;
        }
        if self.buffer.is_none() || self.capacity < bytes {
            if let Some(old) = self.buffer.take() {
                old.destroy();
            }
            let capacity = bytes.next_power_of_two().max(4096);
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.capacity = capacity;
        }
        if let Some(buffer) = &self.buffer {
            queue.write_buffer(buffer, 0, bytemuck::cast_slice(data));
        }
        bytes
    }
}

// -------------------------------------------------------------------- renderer

/// Strengths of the stylised shading terms, in the order of the `style` uniform: fuzz/sheen on coat
/// tissues, translucency of thin tissues, eye catch-light, darkening in concave junctions.
/// The near plane is pulled in to this share of the distance to the frame centre, so the ground
/// stretching towards the camera is not clipped (the depth range of the data passes does not use it).
const NEAR_FRACTION: f32 = 0.25;
/// The curvature pass saturates at a radius of curvature of this fraction of the frame bounds' radius
/// (`pool.y` in the frame uniform).
const CURVATURE_SCALE_OF_RADIUS: f32 = 0.04;

const STYLE: [f32; 4] = [1.0, 0.55, 1.0, 0.7];

/// Second style vector: x blend of the two-band toon ramp into wrapped Lambert (0 is plain wrapped
/// Lambert, 1 the pure ramp), z saturation boost of the ambient colour in shadows.
const STYLE2: [f32; 4] = [0.7, 0.0, 0.35, 0.0];

/// Strength of the soft contact shadow under the body and of the tight ones under each foot.
const BLOB_STRENGTH: f32 = 0.75;
const FOOT_STRENGTH: f32 = 0.6;

struct FrameCounts {
    draw_calls: u32,
    triangles: u64,
}

/// Vulkan renderer shared by headless capture and the windowed studio.
pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    report: AdapterReport,
    /// Keeps the instance alive for renderers that created their own.
    _instance: Option<wgpu::Instance>,
    issues: Arc<Issues>,
    layouts: Layouts,
    pipelines: PipelineSet,
    material_sampler: wgpu::Sampler,
    shadow_texture: wgpu::Texture,
    shadow_view: wgpu::TextureView,
    frame_buffer: wgpu::Buffer,
    frame_bind_full: wgpu::BindGroup,
    frame_bind_only: wgpu::BindGroup,
    creatures: BTreeMap<u32, CreatureGpu>,
    next_handle: u32,
    targets: TargetCache,
    readback: Option<wgpu::Buffer>,
    overlay_lines: DynamicBuffer,
    overlay_tris: DynamicBuffer,
    overlay_depth_tris: DynamicBuffer,
    volume_instances: DynamicBuffer,
    sphere_vertices: wgpu::Buffer,
    sphere_indices: wgpu::Buffer,
    sphere_index_count: u32,
    stats: RenderStats,
}

fn unknown_creature(handle: CreatureHandle) -> OntogenError {
    OntogenError::new("render.unknown_creature", format!("creature handle {} is not uploaded", handle.0))
        .subject(handle.0.to_string())
        .hint("upload_creature returns the handle; remove_creature invalidates it")
}

fn clear_color(background: Background, behavior: &PassBehavior, target_srgb: bool) -> wgpu::Color {
    let convert = |c: [f32; 3]| {
        let ch = |v: f32| {
            let v = v.clamp(0.0, 1.0);
            f64::from(if target_srgb { srgb_to_linear(v) } else { v })
        };
        wgpu::Color { r: ch(c[0]), g: ch(c[1]), b: ch(c[2]), a: 1.0 }
    };
    if matches!(background, Background::Transparent) {
        return wgpu::Color::TRANSPARENT;
    }
    if let Some(flat) = behavior.clear {
        return convert(flat);
    }
    if !behavior.uses_background {
        return wgpu::Color::BLACK;
    }
    match background {
        Background::Solid(c) => convert(c),
        _ => convert(STUDIO_BOTTOM),
    }
}

impl Renderer {
    /// Opens the preferred Vulkan adapter without a window.
    pub fn new_headless() -> Result<Renderer> {
        let instance = create_instance();
        let (adapter, report) = select_adapter(&instance, None)?;
        let (device, queue) = open_device(&adapter)?;
        Renderer::build(device, queue, report, Some(instance))
    }

    /// Wraps a device opened by the caller (the windowed studio shares its device this way). The
    /// renderer installs its own uncaptured-error and device-lost handlers on it.
    pub fn with_device(device: wgpu::Device, queue: wgpu::Queue, report: AdapterReport) -> Result<Renderer> {
        Renderer::build(device, queue, report, None)
    }

    fn build(device: wgpu::Device, queue: wgpu::Queue, report: AdapterReport, instance: Option<wgpu::Instance>) -> Result<Renderer> {
        if !report.backend.eq_ignore_ascii_case("vulkan") {
            return Err(OntogenError::new("gpu.wrong_backend", format!("the renderer is Vulkan-only but the device is {}", report.backend))
                .hint("create the instance with thrum_gen_render::create_instance"));
        }
        let issues = Arc::new(Issues::default());
        {
            let issues = Arc::clone(&issues);
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| issues.push_error(e.to_string())));
        }
        {
            let issues = Arc::clone(&issues);
            device.set_device_lost_callback(move |reason, message| issues.set_lost(format!("{reason:?}: {message}")));
        }

        let layouts = Layouts::new(&device);
        let initial = [VariantKey { format: OFFSCREEN_FORMAT, samples: MSAA_SAMPLES }, VariantKey { format: OFFSCREEN_DATA_FORMAT, samples: 1 }];
        let pipelines = PipelineSet::build(&device, &layouts, &ShaderSources::builtin(), &initial)?;

        let material_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("material.sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow.sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow.map"),
            size: wgpu::Extent3d { width: SHADOW_SIZE, height: SHADOW_SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame.uniform"),
            size: std::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bind_full = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame.full"),
            layout: &layouts.frame_full,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: frame_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&shadow_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&shadow_sampler) },
            ],
        });
        let frame_bind_only = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame.only"),
            layout: &layouts.frame_only,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: frame_buffer.as_entire_binding() }],
        });

        let (sphere_positions, sphere_index_data) = build_unit_sphere();
        let sphere_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("debug.sphere.vertices"),
            contents: bytemuck::cast_slice(&sphere_positions),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let sphere_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("debug.sphere.indices"),
            contents: bytemuck::cast_slice(&sphere_index_data),
            usage: wgpu::BufferUsages::INDEX,
        });

        let renderer = Renderer {
            device,
            queue,
            report,
            _instance: instance,
            issues,
            layouts,
            pipelines,
            material_sampler,
            shadow_texture,
            shadow_view,
            frame_buffer,
            frame_bind_full,
            frame_bind_only,
            creatures: BTreeMap::new(),
            next_handle: 1,
            targets: TargetCache::default(),
            readback: None,
            overlay_lines: DynamicBuffer::default(),
            overlay_tris: DynamicBuffer::default(),
            overlay_depth_tris: DynamicBuffer::default(),
            volume_instances: DynamicBuffer::default(),
            sphere_vertices,
            sphere_indices,
            sphere_index_count: sphere_index_data.len() as u32,
            stats: RenderStats::default(),
        };
        renderer.check_issues()?;
        Ok(renderer)
    }

    pub fn adapter_report(&self) -> &AdapterReport {
        &self.report
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn stats(&self) -> RenderStats {
        self.stats.clone()
    }

    // ------------------------------------------------------------ error surfacing

    fn check_ready(&self) -> Result<()> {
        match self.issues.lost() {
            Some(why) => Err(OntogenError::new("gpu.device_lost", format!("the GPU device was lost: {why}"))
                .hint("create a new Renderer; resources of the lost device cannot be reused")),
            None => Ok(()),
        }
    }

    /// Turns errors wgpu reported outside any error scope into an `OntogenError`.
    fn check_issues(&self) -> Result<()> {
        self.check_ready()?;
        let errors = self.issues.take_errors();
        if errors.is_empty() {
            return Ok(());
        }
        Err(OntogenError::new("render.gpu_error", format!("the GPU reported {} error(s): {}", errors.len(), errors.join("; ")))
            .hint("set ONTOGEN_GPU_VALIDATION=1 for validation layer messages"))
    }

    // ------------------------------------------------------------------ creatures

    /// Uploads geometry once; later frames only update skin matrices.
    pub fn upload_creature(&mut self, input: &CreatureGpuInput) -> Result<CreatureHandle> {
        let _zone = thrum_gen_core::zone!("upload creature to GPU");
        self.check_ready()?;
        let id = self.next_handle;
        let next = id.checked_add(1).ok_or_else(|| OntogenError::new("render.handles_exhausted", "creature handle space is exhausted"))?;
        let geometry = upload_geometry(&self.device, input.mesh)?;
        let textures = match upload_textures(&self.device, &self.queue, input.textures) {
            Ok(t) => t,
            Err(e) => {
                geometry.vertex_buffer.destroy();
                geometry.index_buffer.destroy();
                geometry.edge_buffer.destroy();
                geometry.normal_buffer.destroy();
                return Err(e);
            }
        };
        let material_bind_group = material_bind_group(&self.device, &self.layouts.material, &textures, &self.material_sampler);
        let (parents, bind_world) = rig_overlay_data(input.rig);
        let creature = CreatureGpu {
            vertex_buffer: geometry.vertex_buffer,
            index_buffer: geometry.index_buffer,
            index_count: geometry.index_count,
            edge_buffer: geometry.edge_buffer,
            edge_index_count: geometry.edge_index_count,
            normal_buffer: geometry.normal_buffer,
            normal_vertex_count: geometry.normal_vertex_count,
            textures,
            material_bind_group,
            bounds: input.mesh.bounds(),
            matrix_capacity: matrix_capacity(input.mesh, input.rig),
            parents,
            bind_world,
            slots: Vec::new(),
            base_vertices: build_vertices(input.mesh)?,
            part_ids: input.mesh.part_ids.clone(),
            vertex_part: input.mesh.vertex_part.clone(),
            morph_targets: input.mesh.morphs.clone(),
            fur: FurGpu::new(&self.device, input.mesh, input.textures),
        };
        if let Err(e) = self.check_issues() {
            creature.destroy();
            return Err(e);
        }
        self.next_handle = next;
        self.creatures.insert(id, creature);
        Ok(CreatureHandle(id))
    }

    /// Replaces the textures of an uploaded creature (for example after a material edit).
    pub fn update_textures(&mut self, handle: CreatureHandle, textures: &BakedTextures) -> Result<()> {
        self.check_ready()?;
        if !self.creatures.contains_key(&handle.0) {
            return Err(unknown_creature(handle));
        }
        let new = upload_textures(&self.device, &self.queue, textures)?;
        let bind_group = material_bind_group(&self.device, &self.layouts.material, &new, &self.material_sampler);
        if let Some(creature) = self.creatures.get_mut(&handle.0) {
            let old = std::mem::replace(&mut creature.textures, new);
            creature.material_bind_group = bind_group;
            old.destroy();
            creature.fur.rebuild(&self.device, textures);
        }
        self.check_issues()
    }

    /// Frees the creature's buffers and textures immediately. Unknown handles are ignored.
    pub fn remove_creature(&mut self, handle: CreatureHandle) {
        if let Some(creature) = self.creatures.remove(&handle.0) {
            creature.destroy();
        }
    }

    // --------------------------------------------------------------------- shaders

    /// Recompiles every shader from `source_dir` (same file names as the built-in ones). Either all
    /// pipelines are replaced or none are: on any error the previous pipelines stay active.
    pub fn reload_shaders(&mut self, source_dir: &Path) -> Result<Vec<String>> {
        self.check_ready()?;
        let sources = ShaderSources::from_dir(source_dir)?;
        for (name, source) in sources.files() {
            validate_wgsl(name, source)?;
        }
        let keys = self.pipelines.keys();
        let rebuilt = PipelineSet::build(&self.device, &self.layouts, &sources, &keys)?;
        self.pipelines = rebuilt;
        self.stats.shader_generation += 1;
        Ok(sources.files().iter().map(|(name, _)| (*name).to_string()).collect())
    }

    // ------------------------------------------------------------------- rendering

    fn validate_scene(&self, scene: &SceneRequest) -> Result<()> {
        let (w, h) = (scene.width, scene.height);
        if w == 0 || h == 0 || w > MAX_RENDER_SIZE || h > MAX_RENDER_SIZE {
            return Err(OntogenError::new("render.invalid_size", format!("{w}x{h} is outside 1..={MAX_RENDER_SIZE} in each dimension"))
                .subject(format!("{w}x{h}"))
                .hint("request a width and height between 1 and 8192"));
        }
        for sc in &scene.creatures {
            if !self.creatures.contains_key(&sc.handle.0) {
                return Err(unknown_creature(sc.handle));
            }
        }
        Ok(())
    }

    fn scene_bounds(&self, scene: &SceneRequest) -> ([f32; 3], [f32; 3]) {
        if let Some(bounds) = scene.frame_bounds {
            return bounds;
        }
        let mut acc: Option<([f32; 3], [f32; 3])> = None;
        for sc in &scene.creatures {
            if let Some(c) = self.creatures.get(&sc.handle.0) {
                let b = transform_bounds(c.bounds, &sc.model);
                acc = Some(acc.map_or(b, |a| union_bounds(a, b)));
            }
        }
        acc.unwrap_or(([-0.5, 0.0, -0.5], [0.5, 1.0, 0.5]))
    }

    /// Renders offscreen and reads the pixels back as tight RGBA8 (rows top to bottom).
    pub fn render(&mut self, scene: &SceneRequest) -> Result<TextureImage> {
        let _zone = thrum_gen_core::zone!("render");
        self.check_ready()?;
        self.validate_scene(scene)?;
        let started = Instant::now();
        let (out_width, out_height) = (scene.width, scene.height);
        let behavior = behavior(scene.pass);
        // Lit passes render at twice the size in each dimension and are box-filtered down, on top of
        // the multisampling, so silhouettes, outlines and texture edges are antialiased. Data passes
        // stay at one sample per pixel so their values are exact.
        let factor = self.supersample_factor(scene, &behavior);
        let (width, height) = (out_width * factor, out_height * factor);
        let scaled;
        let scene = if factor > 1 {
            let mut copy = scene.clone();
            copy.width = width;
            copy.height = height;
            scaled = copy;
            &scaled
        } else {
            scene
        };

        self.targets.prune(width, height);
        let (texture, srgb_view, unorm_view) = self.targets.offscreen(&self.device, width, height);
        let (view, format) = if behavior.srgb_target { (srgb_view, OFFSCREEN_FORMAT) } else { (unorm_view, OFFSCREEN_DATA_FORMAT) };

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render") });
        let counts = self.encode_scene(scene, &view, format, &mut encoder)?;

        let padded = padded_bytes_per_row(width);
        let readback = self.readback_buffer(u64::from(padded) * u64::from(height));
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(height) },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.queue.submit(std::iter::once(encoder.finish()));
        let render_ms = started.elapsed().as_secs_f32() * 1000.0;

        let readback_started = Instant::now();
        let rgba = map_and_collect(&self.device, &readback, width, height, padded)?;
        let readback_ms = readback_started.elapsed().as_secs_f32() * 1000.0;

        self.check_issues()?;
        self.record(&counts, render_ms, readback_ms);
        if factor > 1 {
            let rgba = box_downsample_srgb(&rgba, width, height, factor);
            return Ok(TextureImage { width: out_width, height: out_height, rgba });
        }
        Ok(TextureImage { width, height, rgba })
    }

    /// 2 when a lit offscreen render is supersampled, else 1. Skipped when the doubled target would
    /// exceed the device's texture limit or 16 megapixels.
    fn supersample_factor(&self, scene: &SceneRequest, b: &PassBehavior) -> u32 {
        let limit = self.device.limits().max_texture_dimension_2d;
        let (w, h) = (u64::from(scene.width) * 2, u64::from(scene.height) * 2);
        let fits = w <= u64::from(limit) && h <= u64::from(limit) && w * h <= 4096 * 4096;
        if b.msaa && b.scene_extras && b.srgb_target && fits {
            2
        } else {
            1
        }
    }

    /// Draws the same passes into `target` (for example a swapchain view). `scene.width` and
    /// `scene.height` must equal the target's size and `target_format` its format.
    pub fn render_to_view(&mut self, scene: &SceneRequest, target: &wgpu::TextureView, target_format: wgpu::TextureFormat) -> Result<()> {
        self.check_ready()?;
        self.validate_scene(scene)?;
        let started = Instant::now();
        self.targets.prune(scene.width, scene.height);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render_to_view") });
        let counts = self.encode_scene(scene, target, target_format, &mut encoder)?;
        self.queue.submit(std::iter::once(encoder.finish()));
        let render_ms = started.elapsed().as_secs_f32() * 1000.0;
        self.check_issues()?;
        self.record(&counts, render_ms, 0.0);
        Ok(())
    }

    fn record(&mut self, counts: &FrameCounts, render_ms: f32, readback_ms: f32) {
        self.stats.frames += 1;
        self.stats.last_draw_calls = counts.draw_calls;
        self.stats.last_triangles = counts.triangles;
        self.stats.last_render_ms = render_ms;
        self.stats.last_readback_ms = readback_ms;
    }

    /// A readback buffer of exactly `size` bytes, reused while the size stays the same.
    fn readback_buffer(&mut self, size: u64) -> wgpu::Buffer {
        if let Some(existing) = &self.readback {
            if existing.size() == size {
                return existing.clone();
            }
        }
        if let Some(old) = self.readback.take() {
            old.destroy();
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.readback = Some(buffer.clone());
        buffer
    }

    fn ensure_variant(&mut self, key: VariantKey) -> Result<usize> {
        if let Some(i) = self.pipelines.variant_index(key) {
            return Ok(i);
        }
        let variant = self.pipelines.build_variant(&self.device, &self.layouts, key)?;
        self.pipelines.variants.push(variant);
        Ok(self.pipelines.variants.len() - 1)
    }

    /// The one draw routine behind `render` and `render_to_view`.
    fn encode_scene(
        &mut self,
        scene: &SceneRequest,
        final_view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<FrameCounts> {
        let b = behavior(scene.pass);
        let (width, height) = (scene.width, scene.height);
        let samples = if b.msaa { MSAA_SAMPLES } else { 1 };
        let target_srgb = format.is_srgb();
        let transparent = matches!(scene.background, Background::Transparent);

        // Camera and frame uniform.
        let bounds = self.scene_bounds(scene);
        let camera = camera_matrices_wide(&scene.camera, bounds, width as f32 / height as f32, NEAR_FRACTION);
        let view_m = Mat4::from_cols_array(&camera.view);
        let proj_m = Mat4::from_cols_array(&camera.proj);
        let light = lighting_params(scene.lighting);
        let shadows = b.scene_extras && scene.overlays.shadows && light.key_intensity > 0.0;
        let draw_ground = b.scene_extras && !transparent && (scene.overlays.ground || scene.overlays.grid);
        let draw_background = b.uses_background && matches!(scene.background, Background::Studio);

        let eye = Vec3::from(camera.position);
        let forward = Vec3::from(camera.forward);
        let (mut d_min, mut d_max) = (f32::MAX, f32::MIN);
        for corner in bounds_corners(bounds) {
            let d = (Vec3::from(corner) - eye).dot(forward);
            d_min = d_min.min(d);
            d_max = d_max.max(d);
        }
        if d_max - d_min < 1e-4 {
            d_max = d_min + 1e-4;
        }
        let center = (Vec3::from(bounds.0) + Vec3::from(bounds.1)) * 0.5;
        let radius = ((Vec3::from(bounds.1) - Vec3::from(bounds.0)).length() * 0.5).max(0.01);
        let ground_reach = (radius * 10.0).max(3.0);
        // The ground fades into the background between here and the far plane, where it is cut off.
        let center_depth = (center - eye).dot(forward);
        let fade_start = (center_depth + 0.35 * (camera.far - center_depth)).min(camera.far - 1e-3).max(camera.near);

        let (bg_top, bg_bottom) = background_gradient(scene.background);
        let linear = |c: [f32; 3]| [srgb_to_linear(c[0]), srgb_to_linear(c[1]), srgb_to_linear(c[2]), 1.0];
        let scale = |c: [f32; 3], k: f32| [c[0] * k, c[1] * k, c[2] * k, 0.0];
        let dir4 = |d: [f32; 3], w: f32| [d[0], d[1], d[2], w];
        // Soft ground occluders: a blurred blob under each creature, from its placed bounds, and a
        // tight one under every supplied contact point.
        let mut occ_a = [[0.0f32; 4]; MAX_OCCLUDERS];
        let mut occ_b = [[0.0f32; 4]; MAX_OCCLUDERS];
        let mut occ_count = 0usize;
        if b.scene_extras && scene.overlays.shadows {
            let mut push = |a: [f32; 4], strength: f32| {
                if occ_count < MAX_OCCLUDERS {
                    occ_a[occ_count] = a;
                    occ_b[occ_count] = [strength, 0.0, 0.0, 0.0];
                    occ_count += 1;
                }
            };
            for sc in &scene.creatures {
                let Some(c) = self.creatures.get(&sc.handle.0) else { continue };
                let (lo, hi) = transform_bounds(c.bounds, &sc.model);
                let (half_x, half_z) = ((hi[0] - lo[0]) * 0.5, (hi[2] - lo[2]) * 0.5);
                push([(lo[0] + hi[0]) * 0.5, (lo[2] + hi[2]) * 0.5, half_x * 1.4 + 0.05, half_z * 1.4 + 0.05], BLOB_STRENGTH);
                let foot = (half_x.max(half_z) * 0.18).clamp(0.02, 0.08);
                let model = Mat4::from_cols_array(&sc.model);
                for point in &sc.contact_points {
                    let w = model.transform_point3(Vec3::from(*point));
                    push([w.x, w.z, foot, foot], FOOT_STRENGTH);
                }
            }
        }

        let style_params: StyleParams = scene.style.unwrap_or_default();
        let draw_outline = b.outline && style_params.outline && !b.masses;
        // Shell fur: only where the pass shows what the viewer sees, and only for creatures with fur.
        let draw_fur = scene.fur && b.fur;
        let tint4 = |c: [f32; 3]| [c[0], c[1], c[2], 0.0];
        let frame = FrameUniform {
            view_proj: (proj_m * view_m).to_cols_array(),
            light_view_proj: light_view_proj(light.key_dir, bounds).to_cols_array(),
            camera_pos: [eye.x, eye.y, eye.z, if camera.orthographic { 1.0 } else { 0.0 }],
            camera_fwd: [forward.x, forward.y, forward.z, 0.0],
            key_dir: dir4(light.key_dir, light.key_intensity),
            key_color: scale(light.key_color, 1.0),
            fill_dir: dir4(light.fill_dir, light.fill_intensity),
            fill_color: scale(light.fill_color, 1.0),
            ambient_sky: scale(light.ambient_sky, 1.0),
            ambient_ground: scale(light.ambient_ground, 1.0),
            rim: [light.rim_color[0], light.rim_color[1], light.rim_color[2], light.rim_strength],
            bg_top: linear(bg_top),
            bg_bottom: linear(bg_bottom),
            mode: [b.mode, u32::from(shadows), occ_count as u32, u32::from(target_srgb)],
            depth_range: [d_min, d_max, fade_start, camera.far],
            ground: [center.x, center.z, ground_reach * 1.25, if scene.overlays.grid { 1.0 } else { 0.0 }],
            viewport: [width as f32, height as f32, b.body_alpha, b.body_desaturation],
            shadow_params: [SHADOW_SIZE as f32, radius * 0.003, 0.0, 0.0],
            style: STYLE,
            kicker_dir: [light.kicker_dir[0], light.kicker_dir[1], light.kicker_dir[2], light.kicker_intensity],
            kicker_color: scale(light.kicker_color, 1.0),
            style2: STYLE2,
            pool: [(radius * 3.0).max(0.8), radius * CURVATURE_SCALE_OF_RADIUS, 0.0, 0.0],
            ramp: [style_params.shadow_edge, style_params.light_edge, style_params.softness, style_params.rim_strength],
            ramp_values: [style_params.shadow_value, style_params.mid_value, style_params.light_value, style_params.terminator_strength],
            shadow_tint: tint4(style_params.shadow_tint),
            term_tint: tint4(style_params.terminator_tint),
            outline: [style_params.outline_width_px, style_params.outline_darken, f32::from(u8::from(draw_outline)), style_params.edge_soften],
            occ_a,
            occ_b,
            fur: [samples as f32, 0.0, 0.0, 0.0],
        };
        self.queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&frame));

        let variant_index = self.ensure_variant(VariantKey { format, samples })?;

        // Per-instance buffers: each placement of a creature gets its own slot.
        let heat = (scene.pass == crate::types::RenderPassKind::Heat).then_some(scene.heat);
        let mut placements: BTreeMap<u32, usize> = BTreeMap::new();
        let mut draws: Vec<(u32, usize)> = Vec::with_capacity(scene.creatures.len());
        for (index, sc) in scene.creatures.iter().enumerate() {
            let used = placements.entry(sc.handle.0).or_insert(0);
            let slot = *used;
            *used += 1;
            let creature = self.creatures.get_mut(&sc.handle.0).ok_or_else(|| unknown_creature(sc.handle))?;
            creature.prepare_instance(&self.device, &self.queue, &self.layouts.instance, slot, sc, index as u32, heat);
            draws.push((sc.handle.0, slot));
        }

        // Overlay geometry.
        let mut geometry = OverlayGeometry::default();
        if b.overlays && (scene.overlays.skeleton || b.force_skeleton || scene.overlays.joint_axes) {
            let right = view_m.row(0).truncate();
            let up = view_m.row(1).truncate();
            for sc in &scene.creatures {
                if let Some(creature) = self.creatures.get(&sc.handle.0) {
                    let bones = bone_matrices(sc, creature);
                    let model = Mat4::from_cols_array(&sc.model);
                    if scene.overlays.skeleton || b.force_skeleton {
                        build_skeleton(&mut geometry, &bones, &creature.parents, &model, sc.highlight_bone, right, up);
                    }
                    if scene.overlays.joint_axes {
                        build_axes(&mut geometry, &bones, &model);
                    }
                }
            }
        }
        if b.overlays && scene.overlays.contacts {
            for sc in &scene.creatures {
                build_contacts(&mut geometry, &sc.contact_points, &Mat4::from_cols_array(&sc.model));
            }
        }

        // Debug volumes, back to front by distance along the view axis, then the points.
        let mut volumes: Vec<(f32, VolumeInstance)> = Vec::new();
        let mut points: Vec<VolumeInstance> = Vec::new();
        if b.masses {
            let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            for sc in &scene.creatures {
                let model = Mat4::from_cols_array(&sc.model);
                for v in &sc.debug_volumes {
                    let instance = volume_instance(&model, v.center, v.axes, v.radii, v.color);
                    let c = Vec3::new(instance.center[0], instance.center[1], instance.center[2]);
                    volumes.push(((c - eye).dot(forward), instance));
                }
                for (position, rgb) in &sc.debug_points {
                    points.push(volume_instance(&model, *position, axes, [POINT_RADIUS; 3], [rgb[0], rgb[1], rgb[2], 1.0]));
                }
            }
            volumes.sort_by(|a, c| c.0.total_cmp(&a.0));
        }
        let volume_count = volumes.len() as u32;
        let point_count = points.len() as u32;
        let instances: Vec<VolumeInstance> = volumes.into_iter().map(|(_, i)| i).chain(points).collect();
        let instance_bytes = self.volume_instances.write(&self.device, &self.queue, "debug.instances", &instances);

        let depth_tri_bytes = self.overlay_depth_tris.write(&self.device, &self.queue, "overlay.depth_tris", &geometry.depth_tris);
        let line_bytes = self.overlay_lines.write(&self.device, &self.queue, "overlay.lines", &geometry.lines);
        let tri_bytes = self.overlay_tris.write(&self.device, &self.queue, "overlay.tris", &geometry.tris);

        let depth_view = self.targets.depth_view(&self.device, width, height, samples);
        let msaa_view = (samples > 1).then(|| self.targets.msaa_view(&self.device, width, height, format));
        let clear = clear_color(scene.background, &b, target_srgb);

        let mut counts = FrameCounts { draw_calls: 0, triangles: 0 };
        let creatures = &self.creatures;

        // Shadow pass.
        if shadows {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipelines.shadow);
            pass.set_bind_group(0, &self.frame_bind_only, &[]);
            for (handle, slot) in &draws {
                if let Some(c) = creatures.get(handle) {
                    pass.set_bind_group(1, &c.material_bind_group, &[]);
                    pass.set_bind_group(2, &c.slots[*slot].bind_group, &[]);
                    let (indices, index_count) = c.indices_for(*slot);
                    pass.set_vertex_buffer(0, c.vertex_buffer_for(*slot).slice(..));
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..index_count, 0, 0..1);
                    counts.draw_calls += 1;
                }
            }
            // A few alpha-tested fur shells, so the coat's outer silhouette casts a soft shadow.
            if draw_fur {
                pass.set_pipeline(&self.pipelines.fur_shadow);
                pass.set_bind_group(0, &self.frame_bind_only, &[]);
                for (handle, slot) in &draws {
                    if let Some(c) = creatures.get(handle) {
                        let Some(fur_indices) = c.fur.indices.as_ref().filter(|_| c.fur.active()) else { continue };
                        pass.set_bind_group(1, &c.material_bind_group, &[]);
                        pass.set_bind_group(2, &c.slots[*slot].bind_group, &[]);
                        pass.set_vertex_buffer(0, c.vertex_buffer_for(*slot).slice(..));
                        pass.set_index_buffer(fur_indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..c.fur.index_count, 0, 0..fur_shadow_shells(c.fur.shells));
                        counts.draw_calls += 1;
                    }
                }
            }
        }

        // Main pass.
        {
            let (color_view, resolve_target, store) = match msaa_view.as_ref() {
                Some(msaa) => (msaa, Some(final_view), wgpu::StoreOp::Discard),
                None => (final_view, None, wgpu::StoreOp::Store),
            };
            let variant = &self.pipelines.variants[variant_index];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear), store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if draw_background {
                pass.set_pipeline(&variant.background);
                pass.set_bind_group(0, &self.frame_bind_only, &[]);
                pass.draw(0..3, 0..1);
                counts.draw_calls += 1;
            }
            if draw_ground {
                pass.set_pipeline(&variant.ground);
                pass.set_bind_group(0, &self.frame_bind_full, &[]);
                pass.draw(0..6, 0..1);
                counts.draw_calls += 1;
                counts.triangles += 2;
            }

            pass.set_pipeline(if b.masses { &variant.ghost } else { &variant.mesh });
            pass.set_bind_group(0, &self.frame_bind_full, &[]);
            for (handle, slot) in &draws {
                if let Some(c) = creatures.get(handle) {
                    pass.set_bind_group(1, &c.material_bind_group, &[]);
                    pass.set_bind_group(2, &c.slots[*slot].bind_group, &[]);
                    let (indices, index_count) = c.indices_for(*slot);
                    pass.set_vertex_buffer(0, c.vertex_buffer_for(*slot).slice(..));
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..index_count, 0, 0..1);
                    counts.draw_calls += 1;
                    counts.triangles += u64::from(index_count / 3);
                }
            }

            // Fur shells over the surface, innermost first, each writing depth so the coat occludes
            // itself; instance i is shell i + 1 of the creature's shell count.
            if draw_fur {
                pass.set_pipeline(&variant.fur);
                pass.set_bind_group(0, &self.frame_bind_full, &[]);
                for (handle, slot) in &draws {
                    if let Some(c) = creatures.get(handle) {
                        let Some(fur_indices) = c.fur.indices.as_ref().filter(|_| c.fur.active()) else { continue };
                        pass.set_bind_group(1, &c.material_bind_group, &[]);
                        pass.set_bind_group(2, &c.slots[*slot].bind_group, &[]);
                        pass.set_vertex_buffer(0, c.vertex_buffer_for(*slot).slice(..));
                        pass.set_index_buffer(fur_indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..c.fur.index_count, 0, 0..c.fur.shells);
                        counts.draw_calls += 1;
                        counts.triangles += u64::from(c.fur.index_count / 3) * u64::from(c.fur.shells);
                    }
                }
            }

            if draw_outline {
                pass.set_pipeline(&variant.outline);
                pass.set_bind_group(0, &self.frame_bind_full, &[]);
                for (handle, slot) in &draws {
                    if let Some(c) = creatures.get(handle) {
                        pass.set_bind_group(1, &c.material_bind_group, &[]);
                        pass.set_bind_group(2, &c.slots[*slot].bind_group, &[]);
                        let (indices, index_count) = c.indices_for(*slot);
                        pass.set_vertex_buffer(0, c.vertex_buffer_for(*slot).slice(..));
                        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..index_count, 0, 0..1);
                        counts.draw_calls += 1;
                    }
                }
            }

            if let (Some(buffer), true) = (&self.volume_instances.buffer, instance_bytes > 0) {
                pass.set_pipeline(&variant.volumes);
                pass.set_bind_group(0, &self.frame_bind_full, &[]);
                pass.set_vertex_buffer(0, self.sphere_vertices.slice(..));
                pass.set_vertex_buffer(1, buffer.slice(0..instance_bytes));
                pass.set_index_buffer(self.sphere_indices.slice(..), wgpu::IndexFormat::Uint32);
                for range in [0..volume_count, volume_count..volume_count + point_count] {
                    if !range.is_empty() {
                        counts.triangles += u64::from(self.sphere_index_count / 3) * u64::from(range.end - range.start);
                        pass.draw_indexed(0..self.sphere_index_count, 0, range);
                        counts.draw_calls += 1;
                    }
                }
            }

            if b.overlays && scene.overlays.wireframe {
                pass.set_pipeline(&variant.wire);
                pass.set_bind_group(0, &self.frame_bind_full, &[]);
                for (handle, slot) in &draws {
                    if let Some(c) = creatures.get(handle) {
                        pass.set_bind_group(1, &c.material_bind_group, &[]);
                        pass.set_bind_group(2, &c.slots[*slot].bind_group, &[]);
                        pass.set_vertex_buffer(0, c.vertex_buffer_for(*slot).slice(..));
                        pass.set_index_buffer(c.edge_buffer.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..c.edge_index_count, 0, 0..1);
                        counts.draw_calls += 1;
                    }
                }
            }
            if b.overlays && scene.overlays.normals {
                pass.set_pipeline(&variant.normals);
                pass.set_bind_group(0, &self.frame_bind_full, &[]);
                for (handle, slot) in &draws {
                    if let Some(c) = creatures.get(handle) {
                        pass.set_bind_group(1, &c.material_bind_group, &[]);
                        pass.set_bind_group(2, &c.slots[*slot].bind_group, &[]);
                        pass.set_vertex_buffer(0, c.normal_buffer.slice(..));
                        pass.draw(0..c.normal_vertex_count, 0..1);
                        counts.draw_calls += 1;
                    }
                }
            }

            if let (Some(buffer), true) = (&self.overlay_depth_tris.buffer, depth_tri_bytes > 0) {
                pass.set_pipeline(&variant.overlay_tris_depth);
                pass.set_bind_group(0, &self.frame_bind_only, &[]);
                pass.set_vertex_buffer(0, buffer.slice(0..depth_tri_bytes));
                pass.draw(0..geometry.depth_tris.len() as u32, 0..1);
                counts.draw_calls += 1;
            }
            if let (Some(buffer), true) = (&self.overlay_tris.buffer, tri_bytes > 0) {
                pass.set_pipeline(&variant.overlay_tris);
                pass.set_bind_group(0, &self.frame_bind_only, &[]);
                pass.set_vertex_buffer(0, buffer.slice(0..tri_bytes));
                pass.draw(0..geometry.tris.len() as u32, 0..1);
                counts.draw_calls += 1;
            }
            if let (Some(buffer), true) = (&self.overlay_lines.buffer, line_bytes > 0) {
                pass.set_pipeline(&variant.overlay_lines);
                pass.set_bind_group(0, &self.frame_bind_only, &[]);
                pass.set_vertex_buffer(0, buffer.slice(0..line_bytes));
                pass.draw(0..geometry.lines.len() as u32, 0..1);
                counts.draw_calls += 1;
            }
        }
        Ok(counts)
    }
}

/// Bone matrices for overlays: the scene's posed matrices, or the rig's bind pose when none are given.
fn bone_matrices(sc: &SceneCreature, creature: &CreatureGpu) -> Vec<Mat4> {
    if sc.bone_world_matrices.is_empty() {
        creature.bind_world.clone()
    } else {
        sc.bone_world_matrices.iter().map(Mat4::from_cols_array).collect()
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        for creature in std::mem::take(&mut self.creatures).into_values() {
            creature.destroy();
        }
        self.targets.destroy_all();
        if let Some(buffer) = self.readback.take() {
            buffer.destroy();
        }
        if let Some(buffer) = self.overlay_lines.buffer.take() {
            buffer.destroy();
        }
        if let Some(buffer) = self.overlay_tris.buffer.take() {
            buffer.destroy();
        }
        if let Some(buffer) = self.overlay_depth_tris.buffer.take() {
            buffer.destroy();
        }
        if let Some(buffer) = self.volume_instances.buffer.take() {
            buffer.destroy();
        }
        self.sphere_vertices.destroy();
        self.sphere_indices.destroy();
        self.shadow_texture.destroy();
        self.frame_buffer.destroy();
    }
}
