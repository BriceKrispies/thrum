//! The wgpu renderer: shadow pass, MSAA HDR scene pass, tonemapping post pass.
use crate::gpu::RenderError;
use crate::mip;
use crate::scene::*;
use bytemuck::{Pod, Zeroable};
use std::collections::HashMap;
use thrum_core::mesh::{SkinnedMesh, Vertex};
use thrum_core::world::Terrain;
use thrum_core::Vec3;
use wgpu::util::DeviceExt;

pub const SAMPLES: u32 = 4;
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub const SHADOW_SIZE: u32 = 2048;
pub const MAX_JOINTS: usize = 128;
pub const MAX_DECALS: usize = 24;
pub const MAX_EYES: usize = 4;
/// Shells drawn per creature with fur (the shadow pass draws fewer; see `fur_shadow_shells`).
pub const FUR_SHELLS: u32 = 24;

pub const SCENE_WGSL: &str = include_str!("../../../assets/shaders/scene.wgsl");
pub const POST_WGSL: &str = include_str!("../../../assets/shaders/post.wgsl");

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    light_vp: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    light_dir: [f32; 4],
    light_color: [f32; 4],
    sky: [f32; 4],
    ground_amb: [f32; 4],
    bg_top: [f32; 4],
    bg_bottom: [f32; 4],
    ground_color: [f32; 4],
    params: [f32; 4],
    viewport: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CreatureU {
    eye_gaze: [[f32; 4]; MAX_EYES],
    eye_lids: [[f32; 4]; MAX_EYES],
    sclera: [f32; 4],
    iris: [f32; 4],
    pupil: [f32; 4],
    lid_color: [f32; 4],
    counts: [f32; 4],
    decal_a: [[f32; 4]; MAX_DECALS],
    decal_b: [[f32; 4]; MAX_DECALS],
    decal_color: [[f32; 4]; MAX_DECALS],
    /// x textured, y normal map present, z fur present.
    tex: [f32; 4],
    /// x max fur length (m), y strand cells per UV unit, z tip lightening, w shell count.
    fur: [f32; 4],
}

/// GPU textures of one creature (or the 1x1 defaults), with their views.
struct TexSet {
    /// Keeps the textures alive for their views.
    _images: Vec<wgpu::Texture>,
    base: wgpu::TextureView,
    mr: wgpu::TextureView,
    normal: wgpu::TextureView,
    fur: wgpu::TextureView,
}

/// Uploaded surface textures of one creature, with the per-creature shader flags.
struct CreatureTexRes {
    set: TexSet,
    /// x textured, y normal map present, z fur present (the creature uniform's `tex`).
    flags: [f32; 4],
    /// The creature uniform's `fur` vector; all zero without fur.
    fur: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GroundVertex {
    pos: [f32; 3],
    normal: [f32; 3],
    /// Multiplies the lighting's ground colour.
    tint: [f32; 3],
}

struct DrawSlot {
    joints: wgpu::Buffer,
    cu: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

struct GpuMesh {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
    slot: DrawSlot,
    look: CreatureLook,
}

/// The pipelines whose shaders depend on the look. Each look has its own, with the others compiled
/// out, so that none pays for the rest; phones feel that even in branches they never take.
struct LookPipelines {
    scene: wgpu::RenderPipeline,
    ground: wgpu::RenderPipeline,
    background: wgpu::RenderPipeline,
}

struct Pipelines {
    module: wgpu::ShaderModule,
    /// Made when first drawn; the plain look at once.
    looks: HashMap<Look, LookPipelines>,
    shadow: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    /// Shell fur drawn after the opaque creature (depth tested and written, sample-mask coverage).
    fur: wgpu::RenderPipeline,
    /// Alpha-tested fur shells into the shadow map.
    fur_shadow: wgpu::RenderPipeline,
    post_module: wgpu::ShaderModule,
    post: HashMap<(wgpu::TextureFormat, Look), wgpu::RenderPipeline>,
}

/// Size-dependent render targets.
pub struct Target {
    pub width: u32,
    pub height: u32,
    msaa: wgpu::TextureView,
    resolve: wgpu::TextureView,
    depth: wgpu::TextureView,
    post_bind: wgpu::BindGroup,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    globals: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    shadow_globals_bind: wgpu::BindGroup,
    shadow_view: wgpu::TextureView,
    l_globals: wgpu::BindGroupLayout,
    l_shadow_globals: wgpu::BindGroupLayout,
    l_draw: wgpu::BindGroupLayout,
    l_post: wgpu::BindGroupLayout,
    post_u: wgpu::Buffer,
    sampler: wgpu::Sampler,
    pipes: Pipelines,
    meshes: HashMap<String, GpuMesh>,
    prop_meshes: [(wgpu::Buffer, wgpu::Buffer, u32); 2],
    prop_slots: Vec<DrawSlot>,
    ground: (wgpu::Buffer, wgpu::Buffer, u32),
    ground_terrain: Terrain,
    line_buf: wgpu::Buffer,
    line_cap: usize,
    /// Material sampler for creature textures (repeat, trilinear, anisotropic).
    mat_sampler: wgpu::Sampler,
    /// 1x1 defaults bound by creatures without textures and by props.
    default_tex: TexSet,
    /// Uploaded textures by creature key.
    textures: HashMap<String, CreatureTexRes>,
    /// Whose textures a creature is drawn with, when not its own.
    borrowed: HashMap<String, String>,
    headless: Option<(Target, wgpu::Texture)>,
    /// Shader sources currently live.
    pub scene_src: String,
    pub post_src: String,
    /// Most recent shader compile failure, if the last reload was rejected.
    pub last_shader_error: Option<String>,
}

fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![
        0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Uint16x4, 6 => Uint32, 7 => Float32x2, 8 => Float32x4
    ];
    wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Vertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &ATTRS }
}

fn uniform_entry(binding: u32, vis: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: vis,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn texture_entry(binding: u32, vis: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: vis,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn texel(rgba: [u8; 4]) -> TextureData {
    TextureData { width: 1, height: 1, rgba: rgba.to_vec() }
}

/// Uploads `image` with its full mip chain (`srgb` averages colour in linear light).
fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &TextureData,
    format: wgpu::TextureFormat,
    srgb: bool,
    label: &str,
) -> (wgpu::Texture, wgpu::TextureView) {
    let levels = mip::chain(image, srgb);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: image.width, height: image.height, depth_or_array_layers: 1 },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, data) in levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &data.rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(data.width * 4), rows_per_image: Some(data.height) },
            wgpu::Extent3d { width: data.width, height: data.height, depth_or_array_layers: 1 },
        );
    }
    let view = texture.create_view(&Default::default());
    (texture, view)
}

/// The four textures of a creature, in the binding order of group 1.
fn upload_tex_set(device: &wgpu::Device, queue: &wgpu::Queue, base: &TextureData, mr: &TextureData, normal: &TextureData, fur: &TextureData) -> TexSet {
    let (tb, vb) = upload_texture(device, queue, base, wgpu::TextureFormat::Rgba8UnormSrgb, true, "creature base colour");
    let (tm, vm) = upload_texture(device, queue, mr, wgpu::TextureFormat::Rgba8Unorm, false, "creature metallic roughness");
    let (tn, vn) = upload_texture(device, queue, normal, wgpu::TextureFormat::Rgba8Unorm, false, "creature normal");
    let (tf, vf) = upload_texture(device, queue, fur, wgpu::TextureFormat::Rgba8Unorm, false, "creature fur");
    TexSet { _images: vec![tb, tm, tn, tf], base: vb, mr: vm, normal: vn, fur: vf }
}

/// Cells of noise along a side of the noise texture, which repeats after them.
const NOISE_CELLS: usize = 32;

/// Smooth noise that repeats: in red the sum of three finer and finer layers, in green one alone.
/// It is looked up where it would otherwise be worked out afresh for every pixel.
fn noise_image() -> TextureData {
    const SIDE: usize = 512;
    let layer = |cells: usize, seed: u32, x: f32, y: f32| {
        let at = |i: usize, j: usize| {
            let mut h = (i % cells) as u32 ^ ((j % cells) as u32).wrapping_mul(0x9E37_79B9) ^ seed.wrapping_mul(0x85EB_CA6B);
            h = (h ^ (h >> 16)).wrapping_mul(0x7FEB_352D);
            h = (h ^ (h >> 15)).wrapping_mul(0x846C_A68B);
            ((h ^ (h >> 16)) & 0xFFFF) as f32 / 65535.0
        };
        let (i, j) = (x as usize, y as usize);
        let soft = |t: f32| t * t * (3.0 - 2.0 * t);
        let (u, v) = (soft(x.fract()), soft(y.fract()));
        let (a, b) = (at(i, j) + (at(i + 1, j) - at(i, j)) * u, at(i, j + 1) + (at(i + 1, j + 1) - at(i, j + 1)) * u);
        a + (b - a) * v
    };
    let mut rgba = Vec::with_capacity(SIDE * SIDE * 4);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let n = |k: usize, seed: u32| {
                let s = (NOISE_CELLS * k) as f32 / SIDE as f32;
                layer(NOISE_CELLS * k, seed, x as f32 * s, y as f32 * s)
            };
            let sum = 0.5 * n(1, 1) + 0.3 * n(2, 2) + 0.2 * n(4, 3);
            rgba.extend([(sum * 255.0) as u8, (n(1, 4) * 255.0) as u8, 0, 255]);
        }
    }
    TextureData { width: SIDE as u32, height: SIDE as u32, rgba }
}

/// Group 1 of a draw: joints, creature uniform, the four textures and the material sampler.
fn make_draw_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    joints: &wgpu::Buffer,
    cu: &wgpu::Buffer,
    tex: &TexSet,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("draw"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: joints.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: cu.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&tex.base) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&tex.mr) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&tex.normal) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&tex.fur) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

/// A texture that is present and usable; `None` for an absent (0x0) or invalid image.
fn checked_texture<'a>(image: &'a TextureData, limit: u32, what: &str) -> Option<&'a TextureData> {
    if image.width == 0 && image.height == 0 && image.rgba.is_empty() {
        return None;
    }
    let (w, h) = (image.width, image.height);
    let valid = w > 0 && h > 0 && w <= limit && h <= limit && image.rgba.len() == w as usize * h as usize * 4;
    if !valid {
        tracing::warn!(what = what, width = w, height = h, bytes = image.rgba.len(), "creature texture rejected; the default is used");
        return None;
    }
    Some(image)
}

/// The artistic style a creature is drawn in under `mode`: the mode itself when it is a style,
/// the creature's own style in the lit view, else none (strand fur or a debug view).
fn styled(mode: RenderMode, look: &CreatureLook) -> Option<RenderMode> {
    if mode.is_style() {
        Some(mode)
    } else if mode == RenderMode::Lit {
        look.style.filter(|s| s.is_style())
    } else {
        None
    }
}

/// Per vertex: the metres of surface per UV unit around it (the surrounding triangles' world area
/// over their UV area), relative to the whole mesh's, smoothed over neighbouring vertices so the
/// strand grid changes scale gradually. 1 where the mesh has no UVs.
pub fn uv_surface_scale(mesh: &SkinnedMesh) -> Vec<f32> {
    let n = mesh.vertices.len();
    let tris: Vec<&[u32]> = mesh.indices.chunks_exact(3).filter(|t| t.iter().all(|i| (*i as usize) < n)).collect();
    let mut world = vec![0.0f64; n];
    let mut uv = vec![0.0f64; n];
    let (mut tw, mut tu) = (0.0f64, 0.0f64);
    for t in &tris {
        let v = |k: usize| &mesh.vertices[t[k] as usize];
        let (a, b, c) = (Vec3::from(v(0).pos), Vec3::from(v(1).pos), Vec3::from(v(2).pos));
        let w = 0.5 * (b - a).cross(c - a).length() as f64;
        let (ua, ub, uc) = (thrum_core::Vec2::from(v(0).uv), thrum_core::Vec2::from(v(1).uv), thrum_core::Vec2::from(v(2).uv));
        let u = 0.5 * (ub - ua).perp_dot(uc - ua).abs() as f64;
        for &i in t.iter() {
            world[i as usize] += w;
            uv[i as usize] += u;
        }
        tw += w;
        tu += u;
    }
    if tu <= 1e-12 {
        return vec![1.0; n];
    }
    let global = (tw / tu).sqrt();
    let mut k: Vec<f64> = (0..n).map(|i| if uv[i] > 1e-14 && world[i] > 0.0 { ((world[i] / uv[i]).sqrt() / global).clamp(0.05, 20.0) } else { 1.0 }).collect();
    // Smooth in log space over the triangle neighbourhood.
    for _ in 0..4 {
        let mut sum = vec![0.0f64; n];
        let mut cnt = vec![0.0f64; n];
        for t in &tris {
            let m = t.iter().map(|i| k[*i as usize].ln()).sum::<f64>() / 3.0;
            for &i in t.iter() {
                sum[i as usize] += m;
                cnt[i as usize] += 1.0;
            }
        }
        for i in 0..n {
            if cnt[i] > 0.0 {
                k[i] = (0.5 * k[i].ln() + 0.5 * sum[i] / cnt[i]).exp();
            }
        }
    }
    k.into_iter().map(|x| x as f32).collect()
}

/// Shells drawn into the shadow map for `shells` main-pass shells (`vs_fur_shadow` computes the same).
pub fn fur_shadow_shells(shells: u32) -> u32 {
    (shells / 4).max(2)
}

/// A browser reports shader errors later, to its own console; a page cannot wait for them here.
#[cfg(target_arch = "wasm32")]
fn check_scope(guard: wgpu::ErrorScopeGuard, _file: &str) -> Result<(), RenderError> {
    drop(guard.pop());
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn check_scope(guard: wgpu::ErrorScopeGuard, file: &str) -> Result<(), RenderError> {
    match pollster::block_on(guard.pop()) {
        Some(e) => {
            // Include the whole cause chain: the WGSL diagnostic with its line is at the end.
            let mut message = e.to_string();
            let mut source = std::error::Error::source(&e);
            while let Some(inner) = source {
                message.push_str(&format!(
                    "
{inner}"
                ));
                source = inner.source();
            }
            Err(RenderError::Shader { file: file.to_string(), message })
        }
        None => Ok(()),
    }
}

impl Renderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Renderer, RenderError> {
        let device = device.clone();
        let queue = queue.clone();
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let l_globals = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[
                uniform_entry(0, vf),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                texture_entry(3, wgpu::ShaderStages::FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let l_shadow_globals =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("shadow globals"), entries: &[uniform_entry(0, vf)] });
        // Group 1: joints, creature uniform, base colour, metallic-roughness, normal map, fur map
        // (read by the fur shells in both stages) and the material sampler.
        let l_draw = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("draw"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX),
                uniform_entry(1, vf),
                texture_entry(2, wgpu::ShaderStages::FRAGMENT),
                texture_entry(3, wgpu::ShaderStages::FRAGMENT),
                texture_entry(4, wgpu::ShaderStages::FRAGMENT),
                texture_entry(5, vf),
                wgpu::BindGroupLayoutEntry { binding: 6, visibility: vf, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let l_post = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_entry(2, wgpu::ShaderStages::FRAGMENT),
            ],
        });

        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let post_u = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow"),
            size: wgpu::Extent3d { width: SHADOW_SIZE, height: SHADOW_SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_tex.create_view(&Default::default());
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mat_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("material"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        // Creatures without textures: white base colour, roughness 0.8, non-metal, flat normal, no fur.
        let default_tex =
            upload_tex_set(&device, &queue, &texel([255, 255, 255, 255]), &texel([255, 204, 0, 255]), &texel([128, 128, 255, 255]), &texel([0, 0, 0, 0]));
        let (_noise, noise_view) = upload_texture(&device, &queue, &noise_image(), wgpu::TextureFormat::Rgba8Unorm, false, "noise");
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &l_globals,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&shadow_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&shadow_sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&noise_view) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&mat_sampler) },
            ],
        });
        let shadow_globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow globals"),
            layout: &l_shadow_globals,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });

        let pipes = Self::build_pipelines(&device, &l_globals, &l_shadow_globals, &l_draw, SCENE_WGSL, POST_WGSL)?;
        let prop_meshes = [Self::upload_raw(&device, &sphere_mesh()), Self::upload_raw(&device, &cube_mesh())];
        let ground = Self::build_ground(&device, &Terrain::Flat);
        let line_cap = 4096;
        let line_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lines"),
            size: (line_cap * std::mem::size_of::<LineVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Renderer {
            device,
            queue,
            globals,
            globals_bind,
            shadow_globals_bind,
            shadow_view,
            l_globals,
            l_shadow_globals,
            l_draw,
            l_post,
            post_u,
            sampler,
            mat_sampler,
            default_tex,
            textures: HashMap::new(),
            borrowed: HashMap::new(),
            pipes,
            meshes: HashMap::new(),
            prop_meshes,
            prop_slots: Vec::new(),
            ground,
            ground_terrain: Terrain::Flat,
            line_buf,
            line_cap,
            headless: None,
            scene_src: SCENE_WGSL.to_string(),
            post_src: POST_WGSL.to_string(),
            last_shader_error: None,
        })
    }

    fn build_pipelines(
        device: &wgpu::Device,
        l_globals: &wgpu::BindGroupLayout,
        l_shadow_globals: &wgpu::BindGroupLayout,
        l_draw: &wgpu::BindGroupLayout,
        scene_src: &str,
        post_src: &str,
    ) -> Result<Pipelines, RenderError> {
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module =
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("scene.wgsl"), source: wgpu::ShaderSource::Wgsl(scene_src.into()) });
        check_scope(guard, "scene.wgsl")?;
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let post_module =
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("post.wgsl"), source: wgpu::ShaderSource::Wgsl(post_src.into()) });
        check_scope(guard, "post.wgsl")?;

        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let layout_scene = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene"),
            bind_group_layouts: &[Some(l_globals), Some(l_draw)],
            immediate_size: 0,
        });
        let layout_shadow = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow"),
            bind_group_layouts: &[Some(l_shadow_globals), Some(l_draw)],
            immediate_size: 0,
        });
        let layout_globals = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("globals only"),
            bind_group_layouts: &[Some(l_globals)],
            immediate_size: 0,
        });
        let ms = wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false };
        let depth = |write: bool, compare: wgpu::CompareFunction| {
            Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias: Default::default(),
            })
        };
        let color = [Some(wgpu::ColorTargetState { format: HDR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        let color_blend =
            [Some(wgpu::ColorTargetState { format: HDR_FORMAT, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })];
        let vbuf = [Some(vertex_layout())];
        let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: Some(&layout_shadow),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_shadow"), compilation_options: Default::default(), buffers: &vbuf },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        const LATTRS: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x4];
        let lbuf = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<LineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &LATTRS,
        })];
        let lines = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lines"),
            layout: Some(&layout_globals),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_line"), compilation_options: Default::default(), buffers: &lbuf },
            primitive: Default::default(),
            depth_stencil: depth(false, wgpu::CompareFunction::Always),
            multisample: ms,
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_line"),
                compilation_options: Default::default(),
                targets: &color_blend,
            }),
            multiview_mask: None,
            cache: None,
        });
        // Shell fur: the creature mesh instanced once per shell. Depth tested and written; coverage
        // is written as a sample mask, so there is no blending.
        let fur = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fur"),
            layout: Some(&layout_scene),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_fur"), compilation_options: Default::default(), buffers: &vbuf },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: depth(true, wgpu::CompareFunction::LessEqual),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_fur"), compilation_options: Default::default(), targets: &color }),
            multiview_mask: None,
            cache: None,
        });
        // Depth-only shells that discard outside the strands; no colour target.
        let fur_shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fur shadow"),
            layout: Some(&layout_shadow),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_fur_shadow"), compilation_options: Default::default(), buffers: &vbuf },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_fur_shadow"), compilation_options: Default::default(), targets: &[] }),
            multiview_mask: None,
            cache: None,
        });
        let plain = Self::look_pipelines(device, l_globals, l_draw, &module, Look::Plain);
        check_scope(guard, "scene.wgsl")?;
        let looks = HashMap::from([(Look::Plain, plain)]);
        Ok(Pipelines { module, looks, shadow, lines, fur, fur_shadow, post_module, post: HashMap::new() })
    }

    /// The pipelines for one look: the same shaders with every other look compiled out.
    fn look_pipelines(
        device: &wgpu::Device,
        l_globals: &wgpu::BindGroupLayout,
        l_draw: &wgpu::BindGroupLayout,
        module: &wgpu::ShaderModule,
        look: Look,
    ) -> LookPipelines {
        let layout = |label: &str, groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: groups, immediate_size: 0 })
        };
        let layout_scene = layout("scene", &[Some(l_globals), Some(l_draw)]);
        let layout_globals = layout("globals only", &[Some(l_globals)]);
        let constants = [("LOOK", f64::from(look.code()))];
        let options = wgpu::PipelineCompilationOptions { constants: &constants, ..Default::default() };
        let ms = wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false };
        let depth = |write: bool, compare: wgpu::CompareFunction| {
            Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias: Default::default(),
            })
        };
        let color = [Some(wgpu::ColorTargetState { format: HDR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        let vbuf = [Some(vertex_layout())];
        let scene = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("scene"),
            layout: Some(&layout_scene),
            vertex: wgpu::VertexState { module, entry_point: Some("vs_main"), compilation_options: options.clone(), buffers: &vbuf },
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: depth(true, wgpu::CompareFunction::Less),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module, entry_point: Some("fs_main"), compilation_options: options.clone(), targets: &color }),
            multiview_mask: None,
            cache: None,
        });
        const GATTRS: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3];
        let gbuf = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GroundVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &GATTRS,
        })];
        let ground = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ground"),
            layout: Some(&layout_globals),
            vertex: wgpu::VertexState { module, entry_point: Some("vs_ground"), compilation_options: options.clone(), buffers: &gbuf },
            primitive: Default::default(),
            depth_stencil: depth(true, wgpu::CompareFunction::Less),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module, entry_point: Some("fs_ground"), compilation_options: options.clone(), targets: &color }),
            multiview_mask: None,
            cache: None,
        });
        let background = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("background"),
            layout: Some(&layout_globals),
            vertex: wgpu::VertexState { module, entry_point: Some("vs_bg"), compilation_options: options.clone(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: depth(false, wgpu::CompareFunction::LessEqual),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module, entry_point: Some("fs_bg"), compilation_options: options.clone(), targets: &color }),
            multiview_mask: None,
            cache: None,
        });
        LookPipelines { scene, ground, background }
    }

    /// Replace the live shaders. On any error the previous pipelines keep running and
    /// the error is returned (and remembered in `last_shader_error`).
    pub fn set_shaders(&mut self, scene_src: Option<&str>, post_src: Option<&str>) -> Result<(), RenderError> {
        let scene = scene_src.unwrap_or(&self.scene_src).to_string();
        let post = post_src.unwrap_or(&self.post_src).to_string();
        let built = Self::build_pipelines(&self.device, &self.l_globals, &self.l_shadow_globals, &self.l_draw, &scene, &post).and_then(|mut p| {
            // Build one post pipeline eagerly so post shader errors surface now.
            let guard = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
            let pipe = Self::post_pipeline(&self.device, &self.l_post, &p.post_module, wgpu::TextureFormat::Rgba8UnormSrgb, Look::Plain);
            check_scope(guard, "post.wgsl")?;
            p.post.insert((wgpu::TextureFormat::Rgba8UnormSrgb, Look::Plain), pipe);
            Ok(p)
        });
        match built {
            Ok(p) => {
                self.pipes = p;
                self.scene_src = scene;
                self.post_src = post;
                self.last_shader_error = None;
                Ok(())
            }
            Err(e) => {
                self.last_shader_error = Some(e.to_string());
                Err(e)
            }
        }
    }

    fn post_pipeline(
        device: &wgpu::Device,
        l_post: &wgpu::BindGroupLayout,
        module: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        look: Look,
    ) -> wgpu::RenderPipeline {
        let layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("post"), bind_group_layouts: &[Some(l_post)], immediate_size: 0 });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("post"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module, entry_point: Some("vs_post"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("fs_post"),
                compilation_options: wgpu::PipelineCompilationOptions { constants: &[("LOOK", f64::from(look.code()))], ..Default::default() },
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    fn new_slot(&self, key: Option<&str>) -> DrawSlot {
        let joints = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("joints"),
            size: (MAX_JOINTS * 64) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cu = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("creature"),
            size: std::mem::size_of::<CreatureU>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = self.bind_for(key, &joints, &cu);
        DrawSlot { joints, cu, bind }
    }

    /// The group 1 bind group of a draw of creature `key` (the default textures when it has none).
    fn bind_for(&self, key: Option<&str>, joints: &wgpu::Buffer, cu: &wgpu::Buffer) -> wgpu::BindGroup {
        let tex = key.and_then(|k| self.textures_of(k)).map(|t| &t.set).unwrap_or(&self.default_tex);
        make_draw_bind(&self.device, &self.l_draw, joints, cu, tex, &self.mat_sampler)
    }

    fn upload_raw(device: &wgpu::Device, mesh: &(Vec<Vertex>, Vec<u32>)) -> (wgpu::Buffer, wgpu::Buffer, u32) {
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertices"),
            contents: bytemuck::cast_slice(&mesh.0),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("indices"),
            contents: bytemuck::cast_slice(&mesh.1),
            usage: wgpu::BufferUsages::INDEX,
        });
        (vbuf, ibuf, mesh.1.len() as u32)
    }

    /// Upload (or replace) a creature mesh under `key`.
    pub fn upload_creature(&mut self, key: &str, mesh: &SkinnedMesh, look: CreatureLook) {
        let mut verts = mesh.vertices.clone();
        for (v, part) in verts.iter_mut().zip(&mesh.vertex_part) {
            v.kind |= (*part as u32) << 8;
        }
        // Fur strands are laid out over the UV layout, which is packed at different texel densities
        // over the body; each non-eye vertex carries its local surface scale relative to the whole
        // mesh (aux.z), and the fur shader sizes strands in metres rather than UV units.
        for (v, k) in verts.iter_mut().zip(uv_surface_scale(mesh)) {
            if v.kind & 255 != 1 {
                v.aux[2] = k;
            }
        }
        let (vbuf, ibuf, index_count) = Self::upload_raw(&self.device, &(verts, mesh.indices.clone()));
        let slot = match self.meshes.remove(key) {
            Some(old) => {
                let mut slot = old.slot;
                slot.bind = self.bind_for(Some(key), &slot.joints, &slot.cu);
                slot
            }
            None => self.new_slot(Some(key)),
        };
        self.meshes.insert(key.to_string(), GpuMesh { vbuf, ibuf, index_count, slot, look });
    }

    /// Replace only the static look (colours, decals) of an uploaded creature.
    pub fn set_look(&mut self, key: &str, look: CreatureLook) {
        if let Some(m) = self.meshes.get_mut(key) {
            m.look = look;
        }
    }

    pub fn remove_creature(&mut self, key: &str) {
        self.meshes.remove(key);
        self.textures.remove(key);
        self.borrowed.remove(key);
    }

    fn textures_of(&self, key: &str) -> Option<&CreatureTexRes> {
        self.textures.get(self.borrowed.get(key).map_or(key, String::as_str))
    }

    /// Draw creature `key` with the textures set for `owner`, without a second copy of them. The
    /// owner needs no mesh of its own, and its textures may come later.
    pub fn borrow_textures(&mut self, key: &str, owner: &str) {
        self.borrowed.insert(key.to_string(), owner.to_string());
        self.rebind(key);
    }

    /// Upload (or replace) the surface textures of creature `key`; `None` clears them, and the
    /// creature falls back to the 1x1 defaults. Works before or after `upload_creature`. An absent
    /// image (0x0) leaves its slot at the default; an invalid one is logged and treated the same.
    pub fn set_textures(&mut self, key: &str, textures: Option<&CreatureTextures>) {
        let res = textures.map(|t| self.build_textures(t));
        match res {
            Some(r) => {
                self.textures.insert(key.to_string(), r);
            }
            None => {
                self.textures.remove(key);
            }
        }
        let borrowers: Vec<String> = self.borrowed.iter().filter(|(_, owner)| *owner == key).map(|(k, _)| k.clone()).collect();
        self.rebind(key);
        for b in borrowers {
            self.rebind(&b);
        }
    }

    /// Point a mesh at the textures it is drawn with, after those have changed.
    fn rebind(&mut self, key: &str) {
        let bind = self.meshes.get(key).map(|m| self.bind_for(Some(key), &m.slot.joints, &m.slot.cu));
        if let (Some(bind), Some(m)) = (bind, self.meshes.get_mut(key)) {
            m.slot.bind = bind;
        }
    }

    fn build_textures(&self, t: &CreatureTextures) -> CreatureTexRes {
        let limit = self.device.limits().max_texture_dimension_2d;
        let base = checked_texture(&t.base_color, limit, "base colour");
        let mr = checked_texture(&t.metallic_roughness, limit, "metallic-roughness");
        let normal = checked_texture(&t.normal, limit, "normal map");
        let fur = checked_texture(&t.fur, limit, "fur map");
        let fur_on = fur.is_some() && t.fur_max_length.is_finite() && t.fur_max_length > 0.0;
        let textured = base.is_some() || mr.is_some() || normal.is_some() || fur.is_some();
        let d_base = texel([255, 255, 255, 255]);
        let d_mr = texel([255, 204, 0, 255]);
        let d_normal = texel([128, 128, 255, 255]);
        let d_fur = texel([0, 0, 0, 0]);
        let set = upload_tex_set(&self.device, &self.queue, base.unwrap_or(&d_base), mr.unwrap_or(&d_mr), normal.unwrap_or(&d_normal), fur.unwrap_or(&d_fur));
        let flag = |on: bool| if on { 1.0 } else { 0.0 };
        let cells = if t.fur_strand_spacing > 0.0 && t.fur_uv_metres.is_finite() { t.fur_uv_metres / t.fur_strand_spacing } else { 0.0 };
        let tip = if t.fur_tip_lighten.is_finite() { t.fur_tip_lighten.clamp(0.0, 1.0) } else { 0.0 };
        CreatureTexRes {
            set,
            flags: [flag(textured), flag(normal.is_some()), flag(fur_on), 0.0],
            fur: if fur_on { [t.fur_max_length, cells, tip, FUR_SHELLS as f32] } else { [0.0; 4] },
        }
    }

    pub fn has_creature(&self, key: &str) -> bool {
        self.meshes.contains_key(key)
    }

    fn build_ground(device: &wgpu::Device, terrain: &Terrain) -> (wgpu::Buffer, wgpu::Buffer, u32) {
        let (n, half) = match terrain {
            Terrain::Flat => (2usize, 14.0f32),
            Terrain::Hills { .. } => (220usize, 7.0f32),
        };
        let lines: Vec<f32> = (0..=n).map(|i| -half + 2.0 * half * i as f32 / n as f32).collect();
        Self::ground_mesh(device, &lines, &|x, z| (terrain.height(x, z), terrain.normal(x, z), [1.0; 3]))
    }

    /// A square with corners where these lines cross, from its height, normal and tint at any point.
    fn ground_mesh(device: &wgpu::Device, lines: &[f32], at: &dyn Fn(f32, f32) -> (f32, Vec3, [f32; 3])) -> (wgpu::Buffer, wgpu::Buffer, u32) {
        let n = lines.len().saturating_sub(1);
        let mut verts = Vec::with_capacity(lines.len() * lines.len());
        for z in lines.iter().copied() {
            for x in lines.iter().copied() {
                let (y, normal, tint) = at(x, z);
                verts.push(GroundVertex { pos: [x, y, z], normal: normal.to_array(), tint });
            }
        }
        let mut idx: Vec<u32> = Vec::with_capacity(n * n * 6);
        let w = (n + 1) as u32;
        for j in 0..n as u32 {
            for i in 0..n as u32 {
                let a = j * w + i;
                idx.extend_from_slice(&[a, a + w, a + 1, a + 1, a + w, a + w + 1]);
            }
        }
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ground v"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ground i"),
            contents: bytemuck::cast_slice(&idx),
            usage: wgpu::BufferUsages::INDEX,
        });
        (vbuf, ibuf, idx.len() as u32)
    }

    /// Rebuild the ground mesh when the terrain changes.
    pub fn set_terrain(&mut self, terrain: &Terrain) {
        if *terrain != self.ground_terrain {
            self.ground = Self::build_ground(&self.device, terrain);
            self.ground_terrain = *terrain;
        }
    }

    /// Lay ground of the caller's own making. Its corners are where `lines` cross, in x and in z alike,
    /// so they can be close where it matters; `at` gives the height, normal and tint at a point.
    pub fn set_ground(&mut self, lines: &[f32], at: &dyn Fn(f32, f32) -> (f32, Vec3, [f32; 3])) {
        self.ground = Self::ground_mesh(&self.device, lines, at);
        self.ground_terrain = Terrain::Hills { amplitude: f32::NAN, scale: 1.0, seed: 0 };
    }

    pub fn create_target(&self, width: u32, height: u32) -> Target {
        let (width, height) = (width.max(1), height.max(1));
        let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let tex = |label: &str, format, samples, usage| {
            self.device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let msaa = tex("hdr msaa", HDR_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let resolve = tex("hdr resolve", HDR_FORMAT, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
        let depth = tex("depth", DEPTH_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let post_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post"),
            layout: &self.l_post,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&resolve) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: self.post_u.as_entire_binding() },
            ],
        });
        Target { width, height, msaa, resolve, depth, post_bind }
    }

    /// Make a look's pipelines ahead of its first frame, which would otherwise wait for them.
    pub fn prepare(&mut self, look: Look, output_format: wgpu::TextureFormat) {
        if !self.pipes.post.contains_key(&(output_format, look)) {
            let p = Self::post_pipeline(&self.device, &self.l_post, &self.pipes.post_module, output_format, look);
            self.pipes.post.insert((output_format, look), p);
        }
        if !self.pipes.looks.contains_key(&look) {
            let p = Self::look_pipelines(&self.device, &self.l_globals, &self.l_draw, &self.pipes.module, look);
            self.pipes.looks.insert(look, p);
        }
    }

    /// Render `scene` into `target`, then tonemap into `output` (of `output_format`).
    pub fn render(&mut self, target: &Target, output: &wgpu::TextureView, output_format: wgpu::TextureFormat, scene: &Scene) -> wgpu::CommandBuffer {
        let aspect = target.width as f32 / target.height as f32;
        let l = scene.lighting;
        let view_proj = scene.camera.view_proj(aspect);
        let light_dir = Vec3::from(l.light_dir).normalize_or(Vec3::Y);
        let reach = scene.reach;
        let radius = 1.6 * reach;
        let light_view = thrum_core::glam::camera::rh::view::look_at_mat4(
            scene.focus + light_dir * 6.0 * reach,
            scene.focus,
            if light_dir.y.abs() > 0.98 { Vec3::Z } else { Vec3::Y },
        );
        let light_vp = thrum_core::glam::camera::rh::proj::directx::orthographic(-radius, radius, -radius, radius, 0.5, 12.0 * reach) * light_view;
        let v4 = |c: [f32; 3], w: f32| [c[0], c[1], c[2], w];
        let lc = Vec3::from(l.light_color) * l.light_intensity;
        let globals = Globals {
            view_proj: view_proj.to_cols_array_2d(),
            light_vp: light_vp.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            camera_pos: scene.camera.eye().extend(1.0).to_array(),
            light_dir: light_dir.extend(0.0).to_array(),
            light_color: lc.extend(1.0).to_array(),
            sky: v4(l.sky, 1.0),
            ground_amb: v4(l.ground_bounce, 1.0),
            bg_top: v4(l.bg_top, 1.0),
            bg_bottom: v4(l.bg_bottom, 1.0),
            ground_color: v4(l.ground_color, reach),
            params: [scene.time, scene.mode.code(), l.exposure, l.shadow_strength],
            viewport: [target.width as f32, target.height as f32, 1.0 / target.width as f32, 1.0 / target.height as f32],
        };
        self.queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        self.queue.write_buffer(&self.post_u, 0, bytemuck::bytes_of(&[l.exposure, scene.mode.code(), l.vignette, scene.time]));

        // Per-draw uniforms.
        for c in &scene.creatures {
            let Some(m) = self.meshes.get(c.key) else {
                continue;
            };
            let mut joints = [[[0.0f32; 4]; 4]; MAX_JOINTS];
            for (dst, src) in joints.iter_mut().zip(c.joints.iter()) {
                *dst = src.to_cols_array_2d();
            }
            self.queue.write_buffer(&m.slot.joints, 0, bytemuck::cast_slice(&joints[..c.joints.len().clamp(1, MAX_JOINTS)]));
            let mut cu = CreatureU::zeroed();
            if let Some(t) = self.textures_of(c.key) {
                cu.tex = t.flags;
                cu.fur = t.fur;
            }
            // The creature's own style replaces strand fur in the lit view.
            if let Some(style) = styled(scene.mode, &m.look) {
                cu.tex[3] = style.code();
            }
            for (i, e) in c.eyes.iter().take(MAX_EYES).enumerate() {
                let g = e.gaze.normalize_or(Vec3::Z);
                cu.eye_gaze[i] = [g.x, g.y, g.z, e.pupil];
                let spec = m.look.eyes.get(i).copied().unwrap_or([0.7, 0.5]);
                cu.eye_lids[i] = [e.upper_lid, e.lower_lid, spec[0] * 0.95, spec[1]];
            }
            cu.sclera = v4(m.look.sclera, 1.0);
            cu.iris = v4(m.look.iris, 1.0);
            cu.pupil = v4(m.look.pupil, 1.0);
            cu.lid_color = m.look.lid_color;
            cu.counts = [m.look.decals.len().min(MAX_DECALS) as f32, 0.0, 0.0, 0.0];
            for (i, (a, b, r, col)) in m.look.decals.iter().take(MAX_DECALS).enumerate() {
                cu.decal_a[i] = [a[0], a[1], a[2], *r];
                cu.decal_b[i] = [b[0], b[1], b[2], 0.0];
                cu.decal_color[i] = [col[0], col[1], col[2], 1.0];
            }
            self.queue.write_buffer(&m.slot.cu, 0, bytemuck::bytes_of(&cu));
        }
        while self.prop_slots.len() < scene.props.len() {
            let slot = self.new_slot(None);
            self.prop_slots.push(slot);
        }
        for (p, slot) in scene.props.iter().zip(&self.prop_slots) {
            self.queue.write_buffer(&slot.joints, 0, bytemuck::bytes_of(&p.model.to_cols_array_2d()));
            let mut cu = CreatureU::zeroed();
            cu.lid_color = v4(p.color, 0.6);
            self.queue.write_buffer(&slot.cu, 0, bytemuck::bytes_of(&cu));
        }
        let line_count = scene.lines.map(|l| l.verts.len()).unwrap_or(0);
        if line_count > self.line_cap {
            self.line_cap = line_count.next_power_of_two();
            self.line_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lines"),
                size: (self.line_cap * std::mem::size_of::<LineVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if let Some(lines) = scene.lines {
            if !lines.verts.is_empty() {
                self.queue.write_buffer(&self.line_buf, 0, bytemuck::cast_slice(&lines.verts));
            }
        }
        let look = l.look;
        self.prepare(look, output_format);
        let look_pipes = &self.pipes.looks[&look];

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipes.shadow);
            pass.set_bind_group(0, &self.shadow_globals_bind, &[]);
            self.draw_meshes(&mut pass, scene);
            self.draw_shadow_fur(&mut pass, scene);
        }
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.msaa,
                    depth_slice: None,
                    resolve_target: Some(&target.resolve),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_pipeline(&look_pipes.scene);
            self.draw_meshes(&mut pass, scene);
            // Fur shells read as the coat in the lit and silhouette views; other modes show the bare surface.
            if matches!(scene.mode, RenderMode::Lit | RenderMode::Silhouette | RenderMode::FurHeight | RenderMode::FurMap) || scene.mode.is_style() {
                self.draw_fur(&mut pass, scene);
            }
            // The ground and the sky come last, to be worked out only where nothing stands before them.
            if scene.show_ground {
                pass.set_pipeline(&look_pipes.ground);
                pass.set_vertex_buffer(0, self.ground.0.slice(..));
                pass.set_index_buffer(self.ground.1.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.ground.2, 0, 0..1);
            }
            pass.set_pipeline(&look_pipes.background);
            pass.draw(0..3, 0..1);
            if line_count > 0 {
                pass.set_pipeline(&self.pipes.lines);
                pass.set_vertex_buffer(0, self.line_buf.slice(..(line_count * std::mem::size_of::<LineVertex>()) as u64));
                pass.draw(0..line_count as u32, 0..1);
            }
        }
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_pipeline(&self.pipes.post[&(output_format, look)]);
            pass.set_bind_group(0, &target.post_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        enc.finish()
    }

    /// Shell fur of every creature with fur, after its opaque surface.
    fn draw_fur(&self, pass: &mut wgpu::RenderPass<'_>, scene: &Scene) {
        pass.set_pipeline(&self.pipes.fur);
        pass.set_bind_group(0, &self.globals_bind, &[]);
        for c in &scene.creatures {
            let (Some(m), Some(t)) = (self.meshes.get(c.key), self.textures.get(c.key)) else {
                continue;
            };
            if t.fur[3] <= 0.0 {
                continue;
            }
            pass.set_bind_group(1, &m.slot.bind, &[]);
            pass.set_vertex_buffer(0, m.vbuf.slice(..));
            pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            let shells = if styled(scene.mode, &m.look).is_some() { 1 } else { FUR_SHELLS };
            pass.draw_indexed(0..m.index_count, 0, 0..shells);
        }
    }

    /// A few alpha-tested fur shells, so the coat's outer silhouette casts a soft shadow.
    fn draw_shadow_fur(&self, pass: &mut wgpu::RenderPass<'_>, scene: &Scene) {
        pass.set_pipeline(&self.pipes.fur_shadow);
        pass.set_bind_group(0, &self.shadow_globals_bind, &[]);
        for c in &scene.creatures {
            let (Some(m), Some(t)) = (self.meshes.get(c.key), self.textures.get(c.key)) else {
                continue;
            };
            if t.fur[3] <= 0.0 {
                continue;
            }
            pass.set_bind_group(1, &m.slot.bind, &[]);
            pass.set_vertex_buffer(0, m.vbuf.slice(..));
            pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..m.index_count, 0, 0..fur_shadow_shells(FUR_SHELLS));
        }
    }

    fn draw_meshes(&self, pass: &mut wgpu::RenderPass<'_>, scene: &Scene) {
        for c in &scene.creatures {
            let Some(m) = self.meshes.get(c.key).filter(|m| m.index_count > 0) else {
                continue;
            };
            pass.set_bind_group(1, &m.slot.bind, &[]);
            pass.set_vertex_buffer(0, m.vbuf.slice(..));
            pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..m.index_count, 0, 0..1);
        }
        for (p, slot) in scene.props.iter().zip(&self.prop_slots) {
            let (vbuf, ibuf, n) = &self.prop_meshes[if p.shape == PropShape::Sphere { 0 } else { 1 }];
            pass.set_bind_group(1, &slot.bind, &[]);
            pass.set_vertex_buffer(0, vbuf.slice(..));
            pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..*n, 0, 0..1);
        }
    }

    /// Render a frame off-screen and read it back as an sRGB image.
    pub fn render_image(&mut self, scene: &Scene, width: u32, height: u32) -> Result<image::RgbaImage, RenderError> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let reuse = matches!(&self.headless, Some((t, _)) if t.width == width && t.height == height);
        if !reuse {
            let target = self.create_target(width, height);
            let out = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("headless out"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.headless = Some((target, out));
        }
        let (target, out) = self.headless.take().ok_or_else(|| RenderError::Other("headless target missing".into()))?;
        let view = out.create_view(&Default::default());
        let cmd = self.render(&target, &view, format, scene);
        let row = (width * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &out, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.queue.submit([cmd, enc.finish()]);
        self.headless = Some((target, out));
        let (tx, rx) = std::sync::mpsc::channel();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| RenderError::Other(e.to_string()))?;
        rx.recv().map_err(|e| RenderError::Other(e.to_string()))?.map_err(|e| RenderError::Other(e.to_string()))?;
        let data = buf.slice(..).get_mapped_range().map_err(|e| RenderError::Other(format!("{e:?}")))?;
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let start = (y * row) as usize;
            pixels.extend_from_slice(&data[start..start + (width * 4) as usize]);
        }
        drop(data);
        buf.unmap();
        image::RgbaImage::from_raw(width, height, pixels).ok_or_else(|| RenderError::Other("readback size mismatch".into()))
    }
}

fn prop_vertex(pos: Vec3, normal: Vec3) -> Vertex {
    Vertex {
        pos: pos.to_array(),
        normal: normal.to_array(),
        color: [1.0, 1.0, 1.0, 0.6],
        weights: [1.0, 0.0, 0.0, 0.0],
        aux: [0.0; 4],
        joints: [0; 4],
        kind: 3,
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    }
}

fn sphere_mesh() -> (Vec<Vertex>, Vec<u32>) {
    let (segs, rings) = (32u32, 20u32);
    let mut v = Vec::new();
    for r in 0..=rings {
        let phi = std::f32::consts::PI * r as f32 / rings as f32;
        for s in 0..=segs {
            let th = std::f32::consts::TAU * s as f32 / segs as f32;
            let d = Vec3::new(phi.sin() * th.cos(), phi.cos(), phi.sin() * th.sin());
            v.push(prop_vertex(d, d));
        }
    }
    let mut idx = Vec::new();
    let w = segs + 1;
    for r in 0..rings {
        for s in 0..segs {
            let a = r * w + s;
            let b = a + w;
            idx.extend_from_slice(&[a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (v, idx)
}

fn cube_mesh() -> (Vec<Vertex>, Vec<u32>) {
    let mut v = Vec::new();
    let mut idx = Vec::new();
    for (n, u, w) in [
        (Vec3::X, Vec3::Y, Vec3::Z),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::Z, Vec3::X),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::Y, Vec3::X),
    ] {
        let base = v.len() as u32;
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            v.push(prop_vertex(n + u * a + w * b, n));
        }
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (v, idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn vertex_layout_matches_core_vertex() {
        assert_eq!(std::mem::size_of::<Vertex>(), 108);
        let layout = vertex_layout();
        assert_eq!(layout.array_stride, 108);
        let expected = [
            (0u32, offset_of!(Vertex, pos)),
            (1, offset_of!(Vertex, normal)),
            (2, offset_of!(Vertex, color)),
            (3, offset_of!(Vertex, weights)),
            (4, offset_of!(Vertex, aux)),
            (5, offset_of!(Vertex, joints)),
            (6, offset_of!(Vertex, kind)),
            (7, offset_of!(Vertex, uv)),
            (8, offset_of!(Vertex, tangent)),
        ];
        assert_eq!(layout.attributes.len(), expected.len());
        for (attr, (location, offset)) in layout.attributes.iter().zip(expected) {
            assert_eq!(attr.shader_location, location);
            assert_eq!(attr.offset, offset as u64);
        }
    }
}
