//! GPU-side data: vertex format, uniforms, per-creature buffers and textures, instance slots.

use crate::mip::{generate_mips, mip_count};
use crate::types::{HeatRange, SceneCreature, IDENTITY_MATRIX};
use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Mat4, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::{BakedTextures, FurParams, MeshData, MeshQuality, MorphTarget, OntogenError, Result, RigData, TextureImage};
use wgpu::util::DeviceExt;

pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Format of offscreen captures; data passes render through an 8-bit view without the sRGB curve.
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
pub const OFFSCREEN_DATA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const SHADOW_SIZE: u32 = 2048;
pub const MSAA_SAMPLES: u32 = 4;
/// Largest render target edge accepted by `render`.
pub const MAX_RENDER_SIZE: u32 = 8192;
/// Vertex normal debug lines are subsampled to at most this many.
pub const MAX_NORMAL_LINES: usize = 4000;
/// Marks the far end of a normal debug line in `GpuVertex::region`.
pub const NORMAL_TIP_FLAG: u32 = 1 << 16;

fn invalid_mesh(message: impl Into<String>) -> OntogenError {
    OntogenError::new("render.invalid_mesh", message)
        .hint("per-vertex arrays must be empty or the same length as positions, and indices must be triangles into them")
}

/// One vertex as the shader reads it: 100 bytes, attribute locations 0..=10.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
    pub joints: [u16; 4],
    pub weights: [f32; 4],
    pub region: u32,
    /// `Tissue::index` of the vertex; 0 when the mesh carries no tissue data.
    pub tissue: u32,
    /// Material zone (index into `zone_names`); 0 when the mesh carries none.
    pub zone: u32,
    /// Unit tangent of the surface flow; zero when the mesh carries none.
    pub flow: [f32; 3],
    /// Packed `0xRRGGBB` colour of the vertex part (`part_color` of its id in
    /// `MeshData::part_ids`); neutral grey when the mesh carries no part channel.
    pub part: u32,
}

/// Semantic-pass colour of vertices of a mesh without a part channel.
pub const NO_PART_COLOR: u32 = 0x808080;

pub const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 11] = wgpu::vertex_attr_array![
    0 => Float32x3,
    1 => Float32x3,
    2 => Float32x4,
    3 => Float32x2,
    4 => Uint16x4,
    5 => Float32x4,
    6 => Uint32,
    7 => Uint32,
    8 => Uint32,
    9 => Float32x3,
    10 => Uint32
];

pub fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<GpuVertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &VERTEX_ATTRIBUTES }
}

/// Positions of the unit sphere that debug volumes and points instance: attribute location 0.
pub const SPHERE_ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];

/// One ellipsoid or point of the `masses` pass, as the shader reads it per instance (locations 1..=8).
///
/// A unit-sphere point `u` is placed at `center + m * u`; its normal is `n * u` with `n` the inverse
/// transpose of `m`. The fourth component of each vector is unused except in `center` and `color`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct VolumeInstance {
    pub center: [f32; 4],
    /// Columns of `m`.
    pub m: [[f32; 4]; 3],
    /// Columns of the normal matrix.
    pub n: [[f32; 4]; 3],
    pub color: [f32; 4],
}

pub const VOLUME_ATTRIBUTES: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![
    1 => Float32x4,
    2 => Float32x4,
    3 => Float32x4,
    4 => Float32x4,
    5 => Float32x4,
    6 => Float32x4,
    7 => Float32x4,
    8 => Float32x4
];

/// Ground occluders (body blobs and feet) the frame uniform holds.
pub const MAX_OCCLUDERS: usize = 24;

/// Radius of the sphere that stands for a debug point, in metres.
pub const POINT_RADIUS: f32 = 0.012;

/// Longitude and latitude segments of the unit sphere.
const SPHERE_LON: u32 = 24;
const SPHERE_LAT: u32 = 12;

/// A unit sphere (counter-clockwise outside, no degenerate triangles) as positions and indices.
pub fn build_unit_sphere() -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut positions = Vec::with_capacity(((SPHERE_LAT + 1) * (SPHERE_LON + 1)) as usize);
    for i in 0..=SPHERE_LAT {
        let phi = std::f32::consts::PI * i as f32 / SPHERE_LAT as f32;
        let (sp, cp) = phi.sin_cos();
        for j in 0..=SPHERE_LON {
            let theta = std::f32::consts::TAU * j as f32 / SPHERE_LON as f32;
            let (st, ct) = theta.sin_cos();
            positions.push([sp * ct, cp, sp * st]);
        }
    }
    let at = |i: u32, j: u32| i * (SPHERE_LON + 1) + j;
    let mut indices = Vec::new();
    for i in 0..SPHERE_LAT {
        for j in 0..SPHERE_LON {
            if i != 0 {
                indices.extend_from_slice(&[at(i, j), at(i, j + 1), at(i + 1, j)]);
            }
            if i != SPHERE_LAT - 1 {
                indices.extend_from_slice(&[at(i, j + 1), at(i + 1, j + 1), at(i + 1, j)]);
            }
        }
    }
    (positions, indices)
}

/// The instance of a debug ellipsoid placed by `model`. Axes are normalised (a zero or non-finite
/// axis falls back to the matching coordinate axis) and radii are kept above 0.1 mm.
pub fn volume_instance(model: &Mat4, center: [f32; 3], axes: [[f32; 3]; 3], radii: [f32; 3], color: [f32; 4]) -> VolumeInstance {
    let basis = [Vec3::X, Vec3::Y, Vec3::Z];
    let column = |k: usize| {
        let a = Vec3::from(axes[k]);
        let unit = if a.is_finite() { a.try_normalize().unwrap_or(basis[k]) } else { basis[k] };
        unit * radii[k].abs().max(1e-4)
    };
    let m_local = Mat3::from_cols(column(0), column(1), column(2));
    let linear = Mat3::from_cols(model.x_axis.truncate(), model.y_axis.truncate(), model.z_axis.truncate());
    let m = linear * m_local;
    let n = if m.determinant().abs() > 1e-18 { m.inverse().transpose() } else { Mat3::IDENTITY };
    let c = model.transform_point3(Vec3::from(center));
    let col4 = |v: Vec3| [v.x, v.y, v.z, 0.0];
    VolumeInstance {
        center: [c.x, c.y, c.z, 1.0],
        m: [col4(m.x_axis), col4(m.y_axis), col4(m.z_axis)],
        n: [col4(n.x_axis), col4(n.y_axis), col4(n.z_axis)],
        color,
    }
}

/// Per-frame uniform; mirrors `Frame` in the shaders field for field.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FrameUniform {
    pub view_proj: [f32; 16],
    pub light_view_proj: [f32; 16],
    pub camera_pos: [f32; 4],
    pub camera_fwd: [f32; 4],
    pub key_dir: [f32; 4],
    pub key_color: [f32; 4],
    pub fill_dir: [f32; 4],
    pub fill_color: [f32; 4],
    pub ambient_sky: [f32; 4],
    pub ambient_ground: [f32; 4],
    pub rim: [f32; 4],
    pub bg_top: [f32; 4],
    pub bg_bottom: [f32; 4],
    pub mode: [u32; 4],
    pub depth_range: [f32; 4],
    pub ground: [f32; 4],
    pub viewport: [f32; 4],
    pub shadow_params: [f32; 4],
    /// Style strengths: x fuzz/sheen, y thin-tissue translucency, z eye catch-light, w cavity darkening.
    pub style: [f32; 4],
    /// Back rim light: xyz direction towards it, w intensity.
    pub kicker_dir: [f32; 4],
    pub kicker_color: [f32; 4],
    /// x blend of the two-band toon ramp into wrapped Lambert, z saturation boost of the ambient colour.
    pub style2: [f32; 4],
    /// x radius of the pool of light on the floor.
    pub pool: [f32; 4],
    /// Ramp: shadow edge, light edge, softness, rim strength.
    pub ramp: [f32; 4],
    /// Ramp band values (shadow, mid, light) and the terminator strength.
    pub ramp_values: [f32; 4],
    pub shadow_tint: [f32; 4],
    pub term_tint: [f32; 4],
    /// Outline: width in px at 1080 lines, darken factor, enabled.
    pub outline: [f32; 4],
    /// Soft ground occluders: centre x, centre z, radius x, radius z.
    pub occ_a: [[f32; 4]; MAX_OCCLUDERS],
    /// Soft ground occluders: x strength.
    pub occ_b: [[f32; 4]; MAX_OCCLUDERS],
    /// Fur: x samples per pixel of the colour target (the shell shader turns strand coverage into
    /// that many sample-mask bits).
    pub fur: [f32; 4],
}

/// Per-instance uniform; mirrors `Draw` in `mesh.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct DrawUniform {
    pub model: [f32; 16],
    pub normal_mat: [f32; 16],
    pub ids: [u32; 4],
    pub misc: [f32; 4],
    /// Fur of this creature: x length in metres of a fur-map value of 1, y strand cells per UV
    /// unit, z tip lightening, w shell count (0 draws no fur).
    pub fur: [f32; 4],
}

// ------------------------------------------------------------------ mesh data

/// Converts a mesh to GPU vertices. Missing optional arrays get neutral defaults; unskinned meshes
/// are bound entirely to bone 0.
pub fn build_vertices(mesh: &MeshData) -> Result<Vec<GpuVertex>> {
    let n = mesh.positions.len();
    if n == 0 || mesh.indices.is_empty() {
        return Err(invalid_mesh("mesh has no vertices or no indices"));
    }
    if mesh.indices.len() % 3 != 0 {
        return Err(invalid_mesh(format!("index count {} is not a multiple of 3", mesh.indices.len())));
    }
    if let Some(bad) = mesh.indices.iter().find(|i| **i as usize >= n) {
        return Err(invalid_mesh(format!("index {bad} is out of range for {n} vertices")));
    }
    let lens = [
        ("normals", mesh.normals.len()),
        ("tangents", mesh.tangents.len()),
        ("uvs", mesh.uvs.len()),
        ("regions", mesh.regions.len()),
        ("joints", mesh.joints.len()),
        ("weights", mesh.weights.len()),
        ("tissue", mesh.tissue.len()),
        ("zones", mesh.zones.len()),
        ("flow", mesh.flow.len()),
        ("vertex_part", mesh.vertex_part.len()),
    ];
    for (name, len) in lens {
        if len != 0 && len != n {
            return Err(invalid_mesh(format!("{name} has {len} entries for {n} vertices")));
        }
    }
    let part_colors = crate::passes::part_colors(&mesh.part_ids);
    Ok((0..n)
        .map(|i| {
            let mut weights = mesh.weights.get(i).copied().unwrap_or([1.0, 0.0, 0.0, 0.0]);
            let sum: f32 = weights.iter().sum();
            if sum.is_finite() && sum > 1e-6 {
                weights.iter_mut().for_each(|w| *w /= sum);
            } else {
                weights = [1.0, 0.0, 0.0, 0.0];
            }
            GpuVertex {
                position: mesh.positions[i],
                normal: mesh.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                tangent: mesh.tangents.get(i).copied().unwrap_or([1.0, 0.0, 0.0, 1.0]),
                uv: mesh.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                joints: mesh.joints.get(i).copied().unwrap_or([0; 4]),
                weights,
                region: u32::from(mesh.regions.get(i).copied().unwrap_or(0)),
                tissue: u32::from(mesh.tissue.get(i).copied().unwrap_or(0)),
                zone: u32::from(mesh.zones.get(i).copied().unwrap_or(0)),
                flow: mesh.flow.get(i).copied().unwrap_or([0.0; 3]),
                part: mesh.vertex_part.get(i).and_then(|&p| part_colors.get(usize::from(p)).copied()).unwrap_or(NO_PART_COLOR),
            }
        })
        .collect())
}

// ----------------------------------------------------------------- morph targets

/// The morph targets of `morphs` that `weights` switches on, as (target index, weight). Weights are
/// clamped to 0..=1 and non-finite or zero weights are dropped; names without a target are ignored.
/// The result follows the mesh's target order, so it is deterministic.
pub fn morph_weights(morphs: &[MorphTarget], weights: &BTreeMap<String, f32>) -> Vec<(usize, f32)> {
    morphs
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let w = *weights.get(&m.name)?;
            (w.is_finite() && w > 0.0).then_some((i, w.min(1.0)))
        })
        .collect()
}

/// Bind-pose vertices with the `active` morph targets added: `weight * d_pos` to the position and
/// `weight * d_nrm` to the normal (renormalised) of every listed vertex. Skinning then runs on the
/// result. Vertices no active target lists are returned bit for bit; indices outside the mesh and
/// deltas missing from a short array are ignored.
pub fn apply_morphs(base: &[GpuVertex], morphs: &[MorphTarget], active: &[(usize, f32)]) -> Vec<GpuVertex> {
    let mut out = base.to_vec();
    let mut touched = vec![false; out.len()];
    for &(target, weight) in active {
        let Some(m) = morphs.get(target) else { continue };
        for (k, &vi) in m.indices.iter().enumerate() {
            let vi = vi as usize;
            let Some(v) = out.get_mut(vi) else { continue };
            if let Some(d) = m.d_pos.get(k) {
                v.position = (Vec3::from(v.position) + weight * Vec3::from(*d)).to_array();
            }
            if let Some(d) = m.d_nrm.get(k) {
                v.normal = (Vec3::from(v.normal) + weight * Vec3::from(*d)).to_array();
            }
            touched[vi] = true;
        }
    }
    for (v, was_touched) in out.iter_mut().zip(&touched) {
        if *was_touched {
            if let Some(unit) = Vec3::from(v.normal).try_normalize() {
                v.normal = unit.to_array();
            }
        }
    }
    out
}

/// Unique triangle edges as a line-list index buffer, in a fixed order.
pub fn build_edges(indices: &[u32]) -> Vec<u32> {
    let mut edges: Vec<(u32, u32)> = Vec::with_capacity(indices.len());
    for tri in indices.chunks_exact(3) {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            edges.push((a.min(b), a.max(b)));
        }
    }
    edges.sort_unstable();
    edges.dedup();
    edges.into_iter().flat_map(|(a, b)| [a, b]).collect()
}

/// Two vertices per sampled mesh vertex: the vertex itself and a copy flagged as the line tip, which
/// the shader pushes along the skinned normal.
pub fn build_normal_lines(vertices: &[GpuVertex]) -> Vec<GpuVertex> {
    let stride = vertices.len().div_ceil(MAX_NORMAL_LINES).max(1);
    let mut out = Vec::with_capacity(vertices.len() / stride * 2 + 2);
    for v in vertices.iter().step_by(stride) {
        out.push(*v);
        let mut tip = *v;
        tip.region |= NORMAL_TIP_FLAG;
        out.push(tip);
    }
    out
}

// ------------------------------------------------------------------- textures

/// Base colour, metallic-roughness and normal textures of one creature, with their mip chains uploaded.
pub struct MaterialTextures {
    pub base: wgpu::Texture,
    pub base_view: wgpu::TextureView,
    pub metallic_roughness: wgpu::Texture,
    pub metallic_roughness_view: wgpu::TextureView,
    pub normal: wgpu::Texture,
    pub normal_view: wgpu::TextureView,
    /// The fur map (linear); a 1x1 zero texel when the creature has none.
    pub fur: wgpu::Texture,
    pub fur_view: wgpu::TextureView,
}

impl MaterialTextures {
    pub fn destroy(&self) {
        self.base.destroy();
        self.metallic_roughness.destroy();
        self.normal.destroy();
        self.fur.destroy();
    }
}

/// Texel of the stand-in normal map: the tangent-space normal `(0, 0, 1)`.
pub const FLAT_NORMAL_TEXEL: [u8; 4] = [128, 128, 255, 255];

fn checked_image(image: &TextureImage, fallback: [u8; 4], limit: u32, what: &str) -> Result<TextureImage> {
    let invalid = |msg: String| OntogenError::new("render.invalid_texture", msg).subject(what);
    if image.width == 0 || image.height == 0 {
        if image.rgba.is_empty() {
            return Ok(TextureImage { width: 1, height: 1, rgba: fallback.to_vec() });
        }
        return Err(invalid(format!("{what} has a zero dimension but {} bytes of data", image.rgba.len())));
    }
    if image.width > limit || image.height > limit {
        return Err(invalid(format!("{what} is {}x{}, larger than the device limit {limit}", image.width, image.height)));
    }
    let expected = image.width as usize * image.height as usize * 4;
    if image.rgba.len() != expected {
        return Err(invalid(format!("{what} is {}x{} and needs {expected} bytes of RGBA8 but has {}", image.width, image.height, image.rgba.len())));
    }
    Ok(image.clone())
}

fn upload_mipped(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &TextureImage,
    format: wgpu::TextureFormat,
    srgb: bool,
    label: &str,
) -> (wgpu::Texture, wgpu::TextureView) {
    let levels = generate_mips(image, srgb);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: image.width, height: image.height, depth_or_array_layers: 1 },
        mip_level_count: mip_count(image.width, image.height),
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
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

pub fn upload_textures(device: &wgpu::Device, queue: &wgpu::Queue, textures: &BakedTextures) -> Result<MaterialTextures> {
    let limit = device.limits().max_texture_dimension_2d;
    let base = checked_image(&textures.base_color, [255, 255, 255, 255], limit, "base_color")?;
    // Missing metallic-roughness: fully rough, non-metal (G = roughness, B = metallic).
    let mr = checked_image(&textures.metallic_roughness, [255, 255, 0, 255], limit, "metallic_roughness")?;
    let (base_tex, base_view) = upload_mipped(device, queue, &base, wgpu::TextureFormat::Rgba8UnormSrgb, true, "creature.base_color");
    let (mr_tex, mr_view) = upload_mipped(device, queue, &mr, wgpu::TextureFormat::Rgba8Unorm, false, "creature.metallic_roughness");
    // Missing normal map: a flat 1x1 normal. The map is linear data, so no sRGB decoding.
    let normal = checked_image(&textures.normal, FLAT_NORMAL_TEXEL, limit, "normal")?;
    let (normal_tex, normal_view) = upload_mipped(device, queue, &normal, wgpu::TextureFormat::Rgba8Unorm, false, "creature.normal");
    // Missing fur map: zero length everywhere.
    let fur = checked_image(&textures.fur, [0, 0, 0, 0], limit, "fur")?;
    let (fur_tex, fur_view) = upload_mipped(device, queue, &fur, wgpu::TextureFormat::Rgba8Unorm, false, "creature.fur");
    Ok(MaterialTextures {
        base: base_tex,
        base_view,
        metallic_roughness: mr_tex,
        metallic_roughness_view: mr_view,
        normal: normal_tex,
        normal_view,
        fur: fur_tex,
        fur_view,
    })
}

/// Replaces positions and normals with the overridden surface and binds every vertex to bone 0
/// (the caller writes identity skin matrices). A short normal list keeps the bind normals.
pub fn override_vertices(vertices: &mut [GpuVertex], positions: &[[f32; 3]], normals: &[[f32; 3]]) {
    for (i, v) in vertices.iter_mut().enumerate() {
        if let Some(p) = positions.get(i) {
            v.position = *p;
        }
        if let Some(n) = normals.get(i) {
            v.normal = *n;
        }
        v.joints = [0; 4];
        v.weights = [1.0, 0.0, 0.0, 0.0];
        v.flow = [0.0; 3];
    }
}

/// Writes the heat colour of each vertex's scalar into `uv` (red, green) and `tangent.w` (blue), which
/// the `heat` pass shader reads; missing scalars are zero.
pub fn heat_vertices(vertices: &mut [GpuVertex], scalars: &[f32], range: &HeatRange) {
    for (i, v) in vertices.iter_mut().enumerate() {
        let value = scalars.get(i).copied().unwrap_or(0.0);
        let c = crate::passes::heat_color(range.ramp_position(value));
        v.uv = [c[0], c[1]];
        v.tangent[3] = c[2];
    }
}

/// The triangles of `indices` whose three vertices belong to one of the part ids in `keep`, as an
/// index list in mesh order.
pub fn filter_triangles(indices: &[u32], vertex_part: &[u16], part_ids: &[String], keep: &[String]) -> Vec<u32> {
    let wanted: Vec<bool> = part_ids.iter().map(|id| keep.contains(id)).collect();
    let kept = |v: u32| vertex_part.get(v as usize).and_then(|&p| wanted.get(usize::from(p))).copied().unwrap_or(false);
    let mut out = Vec::new();
    for tri in indices.chunks_exact(3) {
        if tri.iter().all(|&v| kept(v)) {
            out.extend_from_slice(tri);
        }
    }
    out
}

// ------------------------------------------------------------------ instances

/// Skin matrix storage and draw uniform for one placement of a creature in a scene.
pub struct InstanceSlot {
    pub draw_buffer: wgpu::Buffer,
    pub skin_buffer: wgpu::Buffer,
    pub capacity: u32,
    pub bind_group: wgpu::BindGroup,
    /// Morphed copy of the creature's vertices for this placement; `None` draws the shared buffer.
    pub morph_buffer: Option<wgpu::Buffer>,
    /// Active (target, weight bits) the morph buffer was written for.
    pub morph_key: Vec<(usize, u32)>,
    /// Index buffer of the triangles a part filter keeps; `None` draws the shared index buffer.
    pub filter_indices: Option<wgpu::Buffer>,
    pub filter_count: u32,
    /// The part filter `filter_indices` was built for.
    pub filter_key: Vec<String>,
}

impl InstanceSlot {
    pub fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, capacity: u32) -> InstanceSlot {
        let draw_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instance.draw"),
            size: std::mem::size_of::<DrawUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let skin_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instance.skin"),
            size: u64::from(capacity.max(1)) * 64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("instance"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: draw_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: skin_buffer.as_entire_binding() },
            ],
        });
        InstanceSlot {
            draw_buffer,
            skin_buffer,
            capacity: capacity.max(1),
            bind_group,
            morph_buffer: None,
            morph_key: Vec::new(),
            filter_indices: None,
            filter_count: 0,
            filter_key: Vec::new(),
        }
    }

    pub fn destroy(&self) {
        self.draw_buffer.destroy();
        self.skin_buffer.destroy();
        if let Some(b) = &self.morph_buffer {
            b.destroy();
        }
        if let Some(b) = &self.filter_indices {
            b.destroy();
        }
    }
}

// ------------------------------------------------------------------- creature

/// Everything resident on the GPU for one uploaded creature.
pub struct CreatureGpu {
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub index_count: u32,
    pub edge_buffer: wgpu::Buffer,
    pub edge_index_count: u32,
    pub normal_buffer: wgpu::Buffer,
    pub normal_vertex_count: u32,
    pub textures: MaterialTextures,
    pub material_bind_group: wgpu::BindGroup,
    pub bounds: ([f32; 3], [f32; 3]),
    /// Skin matrices the instance buffers must hold at least.
    pub matrix_capacity: u32,
    pub parents: Vec<Option<u32>>,
    pub bind_world: Vec<Mat4>,
    /// One slot per placement of this creature in the most demanding scene so far.
    pub slots: Vec<InstanceSlot>,
    /// Bind-pose vertices and morph targets, kept only when the mesh has morph targets.
    pub base_vertices: Vec<GpuVertex>,
    pub morph_targets: Vec<MorphTarget>,
    /// Semantic part ids and each vertex's part, for `SceneCreature::part_filter`.
    pub part_ids: Vec<String>,
    pub vertex_part: Vec<u16>,
    /// Fur shells: the triangles that grow fur, drawn once per shell; empty without fur.
    pub fur: FurGpu,
}

/// What the fur shells of one creature need.
pub struct FurGpu {
    /// Index buffer of the triangles with fur at any of their corners; `None` when there are none.
    pub indices: Option<wgpu::Buffer>,
    pub index_count: u32,
    pub params: FurParams,
    /// Shells drawn in the main pass (by mesh quality).
    pub shells: u32,
    /// The mesh's UVs and indices, kept to rebuild the index buffer when the textures change.
    pub uvs: Vec<[f32; 2]>,
    pub mesh_indices: Vec<u32>,
}

impl FurGpu {
    /// The fur of `mesh` under the fur map of `textures`.
    pub fn new(device: &wgpu::Device, mesh: &MeshData, textures: &BakedTextures) -> FurGpu {
        let mut fur = FurGpu {
            indices: None,
            index_count: 0,
            params: FurParams::default(),
            shells: fur_shells(mesh.quality),
            uvs: mesh.uvs.clone(),
            mesh_indices: mesh.indices.clone(),
        };
        fur.rebuild(device, textures);
        fur
    }

    /// Rebuilds the furred-triangle index buffer for a new fur map.
    pub fn rebuild(&mut self, device: &wgpu::Device, textures: &BakedTextures) {
        if let Some(old) = self.indices.take() {
            old.destroy();
        }
        self.index_count = 0;
        self.params = textures.fur_params;
        if !(self.params.max_length.is_finite() && self.params.max_length > 0.0) {
            return;
        }
        let tris = furred_triangles(&self.uvs, &self.mesh_indices, &textures.fur);
        if tris.is_empty() {
            return;
        }
        self.indices = Some(device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("creature.fur_indices"),
            contents: bytemuck::cast_slice(&tris),
            usage: wgpu::BufferUsages::INDEX,
        }));
        self.index_count = tris.len() as u32;
    }

    /// Whether this creature draws fur shells.
    pub fn active(&self) -> bool {
        self.indices.is_some() && self.index_count > 0 && self.shells > 0
    }

    /// The `fur` vector of the draw uniform; all zero without fur.
    pub fn uniform(&self) -> [f32; 4] {
        if !self.active() {
            return [0.0; 4];
        }
        let p = &self.params;
        let cells = if p.strand_spacing > 0.0 && p.uv_metres.is_finite() { p.uv_metres / p.strand_spacing } else { 0.0 };
        [p.max_length, cells, p.tip_lighten.clamp(0.0, 1.0), self.shells as f32]
    }

    pub fn destroy(&self) {
        if let Some(b) = &self.indices {
            b.destroy();
        }
    }
}

/// Shells drawn in the main pass for a mesh of `quality`.
pub fn fur_shells(quality: MeshQuality) -> u32 {
    match quality {
        MeshQuality::Low => 12,
        MeshQuality::Medium => 24,
        MeshQuality::High => 32,
    }
}

/// Shells drawn into the shadow map for `shells` main-pass shells. `vs_fur_shadow` in mesh.wgsl
/// computes the same number (`max(floor(shells / 4), 2)`).
pub fn fur_shadow_shells(shells: u32) -> u32 {
    (shells / 4).max(2)
}

/// Whether the fur map has any length in the bilinear footprint of `uv` (repeat addressing, as the
/// material sampler), so the vertex shader's level-0 sample there can be non-zero.
fn fur_at_uv(fur: &TextureImage, uv: [f32; 2]) -> bool {
    let (w, h) = (i64::from(fur.width), i64::from(fur.height));
    if w == 0 || h == 0 || fur.rgba.len() != (w * h * 4) as usize || !uv[0].is_finite() || !uv[1].is_finite() {
        return false;
    }
    let x0 = (f64::from(uv[0]) * w as f64 - 0.5).floor() as i64;
    let y0 = (f64::from(uv[1]) * h as f64 - 0.5).floor() as i64;
    (0..2).any(|dy| {
        (0..2).any(|dx| {
            let (x, y) = ((x0 + dx).rem_euclid(w), (y0 + dy).rem_euclid(h));
            fur.rgba[((y * w + x) * 4) as usize] > 0
        })
    })
}

/// The triangles of `indices` with fur at any corner, as an index list in mesh order. A triangle
/// whose three corners are bare would only get zero-length shells, so it is never drawn as fur.
pub fn furred_triangles(uvs: &[[f32; 2]], indices: &[u32], fur: &TextureImage) -> Vec<u32> {
    if uvs.is_empty() || fur.width == 0 || fur.height == 0 {
        return Vec::new();
    }
    let furred: Vec<bool> = uvs.iter().map(|uv| fur_at_uv(fur, *uv)).collect();
    let mut out = Vec::new();
    for tri in indices.chunks_exact(3) {
        if tri.iter().any(|&i| furred.get(i as usize).copied().unwrap_or(false)) {
            out.extend_from_slice(tri);
        }
    }
    out
}

impl CreatureGpu {
    /// The vertex buffer placement `slot` draws: its morphed copy when it has one.
    pub fn vertex_buffer_for(&self, slot: usize) -> &wgpu::Buffer {
        self.slots.get(slot).and_then(|s| s.morph_buffer.as_ref()).unwrap_or(&self.vertex_buffer)
    }

    /// The index buffer and index count placement `slot` draws: its part-filtered triangles when it
    /// has a filter, else the whole mesh.
    pub fn indices_for(&self, slot: usize) -> (&wgpu::Buffer, u32) {
        match self.slots.get(slot) {
            Some(s) => match &s.filter_indices {
                Some(buffer) => (buffer, s.filter_count),
                None => (&self.index_buffer, self.index_count),
            },
            None => (&self.index_buffer, self.index_count),
        }
    }

    /// Releases every GPU resource now rather than when the last reference drops.
    pub fn destroy(self) {
        self.vertex_buffer.destroy();
        self.index_buffer.destroy();
        self.edge_buffer.destroy();
        self.normal_buffer.destroy();
        self.textures.destroy();
        self.fur.destroy();
        for slot in &self.slots {
            slot.destroy();
        }
    }

    /// Writes this frame's skin matrices and draw uniform for placement `slot_index`.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_instance(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instance_layout: &wgpu::BindGroupLayout,
        slot_index: usize,
        scene_creature: &SceneCreature,
        creature_index: u32,
        heat: Option<HeatRange>,
    ) {
        let needed = self.matrix_capacity.max(scene_creature.skin_matrices.len() as u32).max(1);
        while self.slots.len() <= slot_index {
            self.slots.push(InstanceSlot::new(device, instance_layout, needed));
        }
        if self.slots[slot_index].capacity < needed {
            self.slots[slot_index].destroy();
            self.slots[slot_index] = InstanceSlot::new(device, instance_layout, needed);
        }

        // Blend shapes act on the bind pose before skinning, so a placement with active weights draws
        // its own morphed copy of the vertices. A placement with overridden positions or a heat pass
        // draws a copy built from the request.
        let active = if self.morph_targets.is_empty() { Vec::new() } else { morph_weights(&self.morph_targets, &scene_creature.morphs) };
        let key: Vec<(usize, u32)> = active.iter().map(|(i, w)| (*i, w.to_bits())).collect();
        let n = self.base_vertices.len();
        let overridden = n > 0 && scene_creature.override_positions.len() == n;
        let custom = overridden || heat.is_some();
        {
            let slot = &mut self.slots[slot_index];
            if custom {
                let mut vertices = if overridden { self.base_vertices.clone() } else { apply_morphs(&self.base_vertices, &self.morph_targets, &active) };
                if overridden {
                    override_vertices(&mut vertices, &scene_creature.override_positions, &scene_creature.override_normals);
                }
                if let Some(range) = heat {
                    heat_vertices(&mut vertices, &scene_creature.vertex_scalars, &range);
                }
                let bytes: &[u8] = bytemuck::cast_slice(&vertices);
                let buffer = slot.morph_buffer.get_or_insert_with(|| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("instance.morphed_vertices"),
                        size: bytes.len() as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                });
                queue.write_buffer(buffer, 0, bytes);
                // Never equal to a real morph key, so the next plain frame rebuilds or drops the buffer.
                slot.morph_key = vec![(usize::MAX, 0)];
            } else if active.is_empty() {
                if let Some(old) = slot.morph_buffer.take() {
                    old.destroy();
                }
                slot.morph_key.clear();
            } else if slot.morph_buffer.is_none() || slot.morph_key != key {
                let vertices = apply_morphs(&self.base_vertices, &self.morph_targets, &active);
                let bytes: &[u8] = bytemuck::cast_slice(&vertices);
                let buffer = slot.morph_buffer.get_or_insert_with(|| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("instance.morphed_vertices"),
                        size: bytes.len() as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                });
                queue.write_buffer(buffer, 0, bytes);
                slot.morph_key = key;
            }
            // The part filter: the triangles whose corners all lie in a listed part.
            if scene_creature.part_filter.is_empty() {
                if let Some(old) = slot.filter_indices.take() {
                    old.destroy();
                }
                slot.filter_count = 0;
                slot.filter_key.clear();
            } else if slot.filter_indices.is_none() || slot.filter_key != scene_creature.part_filter {
                let kept = filter_triangles(&self.fur.mesh_indices, &self.vertex_part, &self.part_ids, &scene_creature.part_filter);
                if let Some(old) = slot.filter_indices.take() {
                    old.destroy();
                }
                let mut bytes: Vec<u8> = bytemuck::cast_slice(&kept).to_vec();
                bytes.resize(bytes.len().max(4), 0);
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("instance.filtered_indices"),
                    size: bytes.len() as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&buffer, 0, &bytes);
                slot.filter_indices = Some(buffer);
                slot.filter_count = kept.len() as u32;
                slot.filter_key = scene_creature.part_filter.clone();
            }
        }
        let slot = &self.slots[slot_index];

        // Overridden positions are final model-space positions: identity skinning.
        let mut skin = if overridden { Vec::new() } else { scene_creature.skin_matrices.clone() };
        skin.resize(slot.capacity as usize, IDENTITY_MATRIX);
        queue.write_buffer(&slot.skin_buffer, 0, bytemuck::cast_slice(&skin));

        let model = Mat4::from_cols_array(&scene_creature.model);
        let normal_mat = if model.determinant().abs() > 1e-12 { model.inverse().transpose() } else { model };
        let draw = DrawUniform {
            model: model.to_cols_array(),
            normal_mat: normal_mat.to_cols_array(),
            ids: [creature_index, 0, 0, 0],
            misc: [scene_creature.highlight_bone.map_or(-1.0, |b| b as f32), 0.0, 0.0, 0.0],
            fur: self.fur.uniform(),
        };
        queue.write_buffer(&slot.draw_buffer, 0, bytemuck::bytes_of(&draw));
    }
}

pub fn material_bind_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, textures: &MaterialTextures, sampler: &wgpu::Sampler) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("material"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&textures.base_view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&textures.metallic_roughness_view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&textures.normal_view) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&textures.fur_view) },
        ],
    })
}

/// Uploads geometry, derived line buffers and textures. The bind groups are built by the caller.
pub struct UploadedGeometry {
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub index_count: u32,
    pub edge_buffer: wgpu::Buffer,
    pub edge_index_count: u32,
    pub normal_buffer: wgpu::Buffer,
    pub normal_vertex_count: u32,
}

pub fn upload_geometry(device: &wgpu::Device, mesh: &MeshData) -> Result<UploadedGeometry> {
    let vertices = build_vertices(mesh)?;
    let edges = build_edges(&mesh.indices);
    let normal_lines = build_normal_lines(&vertices);
    let make = |label: &str, contents: &[u8], usage: wgpu::BufferUsages| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
    };
    Ok(UploadedGeometry {
        vertex_buffer: make("creature.vertices", bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX),
        index_buffer: make("creature.indices", bytemuck::cast_slice(&mesh.indices), wgpu::BufferUsages::INDEX),
        index_count: mesh.indices.len() as u32,
        edge_buffer: make("creature.edges", bytemuck::cast_slice(&edges), wgpu::BufferUsages::INDEX),
        edge_index_count: edges.len() as u32,
        normal_buffer: make("creature.normal_lines", bytemuck::cast_slice(&normal_lines), wgpu::BufferUsages::VERTEX),
        normal_vertex_count: normal_lines.len() as u32,
    })
}

/// Rig data the overlays need: parent indices and bind-pose bone matrices.
pub fn rig_overlay_data(rig: &RigData) -> (Vec<Option<u32>>, Vec<Mat4>) {
    (rig.bones.iter().map(|b| b.parent).collect(), rig.bones.iter().map(|b| Mat4::from_cols_array(&b.bind_world)).collect())
}

/// Skin matrices the instance buffers must hold for `mesh` and `rig`.
pub fn matrix_capacity(mesh: &MeshData, rig: &RigData) -> u32 {
    let max_joint = mesh.joints.iter().flat_map(|j| j.iter()).copied().max().map_or(0, |m| u32::from(m) + 1);
    (rig.bones.len() as u32).max(max_joint).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad_mesh() -> MeshData {
        MeshData { positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]], indices: vec![0, 1, 2, 0, 2, 3], ..Default::default() }
    }

    #[test]
    fn malformed_meshes_are_rejected_with_a_structured_error() {
        let mut out_of_range = quad_mesh();
        out_of_range.indices[4] = 9;
        assert_eq!(build_vertices(&out_of_range).expect_err("range").code, "render.invalid_mesh");
        let mut ragged = quad_mesh();
        ragged.uvs = vec![[0.0, 0.0]; 3];
        assert_eq!(build_vertices(&ragged).expect_err("ragged").code, "render.invalid_mesh");
        let mut not_triangles = quad_mesh();
        not_triangles.indices.pop();
        assert_eq!(build_vertices(&not_triangles).expect_err("tris").code, "render.invalid_mesh");
        assert_eq!(build_vertices(&MeshData::default()).expect_err("empty").code, "render.invalid_mesh");
    }

    #[test]
    fn textures_with_wrong_data_length_are_rejected() {
        let bad = TextureImage { width: 2, height: 2, rgba: vec![0; 15] };
        assert_eq!(checked_image(&bad, [0; 4], 8192, "t").expect_err("bad").code, "render.invalid_texture");
        let empty = checked_image(&TextureImage::default(), [1, 2, 3, 4], 8192, "t").expect("fallback");
        assert_eq!((empty.width, empty.height, empty.rgba), (1, 1, vec![1, 2, 3, 4]));
        let flat = checked_image(&TextureImage::default(), FLAT_NORMAL_TEXEL, 8192, "normal").expect("flat normal");
        assert_eq!(flat.rgba, vec![128, 128, 255, 255]);
    }
}
