//! Bind group layouts and render pipelines, built atomically from a set of shader sources.

use crate::overlay::OVERLAY_ATTRIBUTES;
use crate::resources::{vertex_layout, VolumeInstance, DEPTH_FORMAT, SPHERE_ATTRIBUTES, VOLUME_ATTRIBUTES};
use crate::shaders::{compile_failed, ShaderSources, BACKGROUND_FILE, MESH_FILE, OVERLAY_FILE};
use thrum_gen_core::Result;

const VERTEX_FRAGMENT: wgpu::ShaderStages = wgpu::ShaderStages::VERTEX_FRAGMENT;

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn texture_entry(binding: u32, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        count: None,
    }
}

fn sampler_entry(binding: u32, ty: wgpu::SamplerBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(ty), count: None }
}

/// Bind group and pipeline layouts. They depend on no shader text, so they survive reloads.
pub struct Layouts {
    /// Frame uniform, shadow map and its comparison sampler.
    pub frame_full: wgpu::BindGroupLayout,
    /// Frame uniform only (shadow pass, background, overlays).
    pub frame_only: wgpu::BindGroupLayout,
    /// Base colour, metallic-roughness, sampler and normal map.
    pub material: wgpu::BindGroupLayout,
    /// Draw uniform and skin matrices.
    pub instance: wgpu::BindGroupLayout,
    /// frame_full, material, instance
    pub mesh: wgpu::PipelineLayout,
    /// frame_only, material, instance
    pub shadow: wgpu::PipelineLayout,
    /// frame_full
    pub ground: wgpu::PipelineLayout,
    /// frame_only
    pub simple: wgpu::PipelineLayout,
}

impl Layouts {
    pub fn new(device: &wgpu::Device) -> Layouts {
        let frame_full = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame.full"),
            entries: &[
                uniform_entry(0, VERTEX_FRAGMENT),
                texture_entry(1, wgpu::TextureSampleType::Depth),
                sampler_entry(2, wgpu::SamplerBindingType::Comparison),
            ],
        });
        let frame_only =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("frame.only"), entries: &[uniform_entry(0, VERTEX_FRAGMENT)] });
        // The fur shells read the fur map (4) in the vertex stage too, through the material sampler.
        let mut fur_map = texture_entry(4, wgpu::TextureSampleType::Float { filterable: true });
        fur_map.visibility = VERTEX_FRAGMENT;
        let mut material_sampler = sampler_entry(2, wgpu::SamplerBindingType::Filtering);
        material_sampler.visibility = VERTEX_FRAGMENT;
        let material = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material"),
            entries: &[
                texture_entry(0, wgpu::TextureSampleType::Float { filterable: true }),
                texture_entry(1, wgpu::TextureSampleType::Float { filterable: true }),
                material_sampler,
                texture_entry(3, wgpu::TextureSampleType::Float { filterable: true }),
                fur_map,
            ],
        });
        let instance = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("instance"),
            entries: &[
                uniform_entry(0, VERTEX_FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let layout = |label: &str, groups: &[&wgpu::BindGroupLayout]| {
            let entries: Vec<Option<&wgpu::BindGroupLayout>> = groups.iter().map(|g| Some(*g)).collect();
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &entries, immediate_size: 0 })
        };
        let mesh = layout("pipeline.mesh", &[&frame_full, &material, &instance]);
        let shadow = layout("pipeline.shadow", &[&frame_only, &material, &instance]);
        let ground = layout("pipeline.ground", &[&frame_full]);
        let simple = layout("pipeline.simple", &[&frame_only]);
        Layouts { frame_full, frame_only, material, instance, mesh, shadow, ground, simple }
    }
}

/// Colour format and sample count a set of pipelines draws into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VariantKey {
    pub format: wgpu::TextureFormat,
    pub samples: u32,
}

/// The pipelines of one (format, samples) combination.
pub struct Variant {
    pub key: VariantKey,
    pub mesh: wgpu::RenderPipeline,
    pub ground: wgpu::RenderPipeline,
    pub wire: wgpu::RenderPipeline,
    /// The creature drawn as a faint translucent ghost without depth writes (masses pass).
    pub ghost: wgpu::RenderPipeline,
    /// Inverted-hull outline: back faces only, pushed out along the normal.
    pub outline: wgpu::RenderPipeline,
    /// Fur shells: the furred triangles instanced once per shell, strand coverage written as a
    /// sample mask, depth tested and written, no blending.
    pub fur: wgpu::RenderPipeline,
    /// Instanced unit spheres for debug volumes and points (masses pass).
    pub volumes: wgpu::RenderPipeline,
    pub normals: wgpu::RenderPipeline,
    pub background: wgpu::RenderPipeline,
    pub overlay_lines: wgpu::RenderPipeline,
    pub overlay_tris: wgpu::RenderPipeline,
    /// Overlay triangles that are hidden by the scene's depth (contact discs).
    pub overlay_tris_depth: wgpu::RenderPipeline,
}

struct Modules {
    mesh: wgpu::ShaderModule,
    background: wgpu::ShaderModule,
    overlay: wgpu::ShaderModule,
}

/// Everything compiled from one set of shader sources.
pub struct PipelineSet {
    modules: Modules,
    pub shadow: wgpu::RenderPipeline,
    /// Alpha-tested fur shells into the shadow map (depth only).
    pub fur_shadow: wgpu::RenderPipeline,
    pub variants: Vec<Variant>,
}

/// Runs `f` inside validation and internal error scopes and returns what they caught.
fn scoped<T>(device: &wgpu::Device, f: impl FnOnce() -> T) -> (T, Option<wgpu::Error>) {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let value = f();
    let validation_error = pollster::block_on(validation.pop());
    let internal_error = pollster::block_on(internal.pop());
    (value, validation_error.or(internal_error))
}

fn checked<T>(device: &wgpu::Device, file: &str, what: &str, f: impl FnOnce() -> T) -> Result<T> {
    let (value, error) = scoped(device, f);
    match error {
        None => Ok(value),
        Some(e) => Err(compile_failed(file, format!("{what}: {e}"))),
    }
}

fn depth_state(write: bool, compare: wgpu::CompareFunction) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(compare),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

fn multisample(samples: u32) -> wgpu::MultisampleState {
    wgpu::MultisampleState { count: samples, mask: !0, alpha_to_coverage_enabled: false }
}

fn color_target(format: wgpu::TextureFormat, blend: bool) -> Option<wgpu::ColorTargetState> {
    Some(wgpu::ColorTargetState { format, blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })
}

struct PipelineSpec<'a> {
    label: &'a str,
    layout: &'a wgpu::PipelineLayout,
    module: &'a wgpu::ShaderModule,
    vs: &'a str,
    fs: Option<&'a str>,
    buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    topology: wgpu::PrimitiveTopology,
    depth: wgpu::DepthStencilState,
    samples: u32,
    target: Option<wgpu::ColorTargetState>,
    cull: Option<wgpu::Face>,
}

fn create_pipeline(device: &wgpu::Device, spec: PipelineSpec<'_>) -> wgpu::RenderPipeline {
    let targets = [spec.target];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(spec.label),
        layout: Some(spec.layout),
        vertex: wgpu::VertexState { module: spec.module, entry_point: Some(spec.vs), compilation_options: Default::default(), buffers: spec.buffers },
        primitive: wgpu::PrimitiveState { topology: spec.topology, cull_mode: spec.cull, ..Default::default() },
        depth_stencil: Some(spec.depth),
        multisample: multisample(spec.samples),
        fragment: spec.fs.map(|entry| wgpu::FragmentState {
            module: spec.module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl PipelineSet {
    /// Compiles `sources` and builds the shadow pipeline and a variant for every key in `keys`.
    /// Any wgpu validation error aborts with `shader.compile_failed` naming the offending file.
    pub fn build(device: &wgpu::Device, layouts: &Layouts, sources: &ShaderSources, keys: &[VariantKey]) -> Result<PipelineSet> {
        let module = |file: &str, source: &str| {
            checked(device, file, "shader module", || {
                device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(file), source: wgpu::ShaderSource::Wgsl(source.into()) })
            })
        };
        let modules = Modules {
            mesh: module(MESH_FILE, &sources.mesh)?,
            background: module(BACKGROUND_FILE, &sources.background)?,
            overlay: module(OVERLAY_FILE, &sources.overlay)?,
        };

        let vbl = vertex_layout();
        let shadow = checked(device, MESH_FILE, "shadow pipeline", || {
            let mut depth = depth_state(true, wgpu::CompareFunction::LessEqual);
            depth.bias = wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 };
            create_pipeline(
                device,
                PipelineSpec {
                    label: "pipeline.shadow",
                    layout: &layouts.shadow,
                    module: &modules.mesh,
                    vs: "vs_shadow",
                    fs: None,
                    buffers: &[Some(vbl.clone())],
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    depth,
                    samples: 1,
                    target: None,
                    cull: None,
                },
            )
        })?;

        // Fur shells into the shadow map: a fragment stage that only discards outside the strands,
        // and no colour targets.
        let fur_shadow = checked(device, MESH_FILE, "fur shadow pipeline", || {
            let mut depth = depth_state(true, wgpu::CompareFunction::LessEqual);
            depth.bias = wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 };
            let buffers = [Some(vbl.clone())];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pipeline.fur_shadow"),
                layout: Some(&layouts.shadow),
                vertex: wgpu::VertexState {
                    module: &modules.mesh,
                    entry_point: Some("vs_fur_shadow"),
                    compilation_options: Default::default(),
                    buffers: &buffers,
                },
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
                depth_stencil: Some(depth),
                multisample: multisample(1),
                fragment: Some(wgpu::FragmentState {
                    module: &modules.mesh,
                    entry_point: Some("fs_fur_shadow"),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: None,
            })
        })?;

        let mut set = PipelineSet { modules, shadow, fur_shadow, variants: Vec::new() };
        for key in keys {
            let variant = set.build_variant(device, layouts, *key)?;
            set.variants.push(variant);
        }
        Ok(set)
    }

    pub fn variant_index(&self, key: VariantKey) -> Option<usize> {
        self.variants.iter().position(|v| v.key == key)
    }

    pub fn keys(&self) -> Vec<VariantKey> {
        self.variants.iter().map(|v| v.key).collect()
    }

    /// Builds the pipelines for `key` from the current modules.
    pub fn build_variant(&self, device: &wgpu::Device, layouts: &Layouts, key: VariantKey) -> Result<Variant> {
        let vbl = vertex_layout();
        let overlay_vbl = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<crate::overlay::LineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &OVERLAY_ATTRIBUTES,
        };
        let mesh_buffers = [Some(vbl.clone())];
        let overlay_buffers = [Some(overlay_vbl.clone())];
        let m = &self.modules;
        let mesh_spec = |label: &'static str, vs: &'static str, fs: &'static str, topology, depth, blend| PipelineSpec {
            label,
            layout: &layouts.mesh,
            module: &m.mesh,
            vs,
            fs: Some(fs),
            buffers: &mesh_buffers,
            topology,
            depth,
            samples: key.samples,
            target: color_target(key.format, blend),
            cull: None,
        };
        let tris = wgpu::PrimitiveTopology::TriangleList;
        let lines = wgpu::PrimitiveTopology::LineList;
        let test = depth_state(true, wgpu::CompareFunction::LessEqual);
        let test_no_write = depth_state(false, wgpu::CompareFunction::LessEqual);
        let always = depth_state(false, wgpu::CompareFunction::Always);

        let mesh = checked(device, MESH_FILE, "surface pipeline", || {
            create_pipeline(device, mesh_spec("pipeline.surface", "vs_main", "fs_main", tris, test.clone(), true))
        })?;
        let wire = checked(device, MESH_FILE, "wireframe pipeline", || {
            create_pipeline(device, mesh_spec("pipeline.wire", "vs_wire", "fs_wire", lines, test_no_write.clone(), true))
        })?;
        let normals = checked(device, MESH_FILE, "normal line pipeline", || {
            create_pipeline(device, mesh_spec("pipeline.normals", "vs_normal_line", "fs_normal_line", lines, test_no_write.clone(), true))
        })?;
        let ghost = checked(device, MESH_FILE, "ghost pipeline", || {
            create_pipeline(device, mesh_spec("pipeline.ghost", "vs_main", "fs_main", tris, always.clone(), true))
        })?;
        let outline = checked(device, MESH_FILE, "outline pipeline", || {
            let mut spec = mesh_spec("pipeline.outline", "vs_outline", "fs_outline", tris, test.clone(), true);
            spec.cull = Some(wgpu::Face::Front);
            create_pipeline(device, spec)
        })?;
        let fur =
            checked(device, MESH_FILE, "fur pipeline", || create_pipeline(device, mesh_spec("pipeline.fur", "vs_fur", "fs_fur", tris, test.clone(), false)))?;
        let sphere_vbl = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<[f32; 3]>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &SPHERE_ATTRIBUTES,
        };
        let instance_vbl = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<VolumeInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &VOLUME_ATTRIBUTES,
        };
        let volume_buffers = [Some(sphere_vbl), Some(instance_vbl)];
        let volumes = checked(device, MESH_FILE, "volume pipeline", || {
            create_pipeline(
                device,
                PipelineSpec {
                    label: "pipeline.volumes",
                    layout: &layouts.ground,
                    module: &m.mesh,
                    vs: "vs_volume",
                    fs: Some("fs_volume"),
                    buffers: &volume_buffers,
                    topology: tris,
                    depth: always.clone(),
                    samples: key.samples,
                    target: color_target(key.format, true),
                    cull: None,
                },
            )
        })?;
        let ground = checked(device, MESH_FILE, "ground pipeline", || {
            create_pipeline(
                device,
                PipelineSpec {
                    label: "pipeline.ground",
                    layout: &layouts.ground,
                    module: &m.mesh,
                    vs: "vs_ground",
                    fs: Some("fs_ground"),
                    buffers: &[],
                    topology: tris,
                    depth: test.clone(),
                    samples: key.samples,
                    target: color_target(key.format, false),
                    cull: None,
                },
            )
        })?;
        let background = checked(device, BACKGROUND_FILE, "background pipeline", || {
            create_pipeline(
                device,
                PipelineSpec {
                    label: "pipeline.background",
                    layout: &layouts.simple,
                    module: &m.background,
                    vs: "vs_bg",
                    fs: Some("fs_bg"),
                    buffers: &[],
                    topology: tris,
                    depth: always.clone(),
                    samples: key.samples,
                    target: color_target(key.format, false),
                    cull: None,
                },
            )
        })?;
        let overlay = |label: &'static str, topology, depth| PipelineSpec {
            label,
            layout: &layouts.simple,
            module: &m.overlay,
            vs: "vs_overlay",
            fs: Some("fs_overlay"),
            buffers: &overlay_buffers,
            topology,
            depth,
            samples: key.samples,
            target: color_target(key.format, true),
            cull: None,
        };
        let overlay_lines =
            checked(device, OVERLAY_FILE, "overlay line pipeline", || create_pipeline(device, overlay("pipeline.overlay.lines", lines, always.clone())))?;
        let overlay_tris =
            checked(device, OVERLAY_FILE, "overlay dot pipeline", || create_pipeline(device, overlay("pipeline.overlay.tris", tris, always.clone())))?;
        let overlay_tris_depth = checked(device, OVERLAY_FILE, "overlay disc pipeline", || {
            create_pipeline(device, overlay("pipeline.overlay.tris_depth", tris, test_no_write.clone()))
        })?;
        Ok(Variant { key, mesh, ground, wire, ghost, outline, fur, volumes, normals, background, overlay_lines, overlay_tris, overlay_tris_depth })
    }
}
