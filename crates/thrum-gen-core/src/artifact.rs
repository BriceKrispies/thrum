//! Derived artifacts: mesh, rig, poses, clips, materials and textures.
//!
//! These are *generated* from canonical state and never the source of truth.
//! They are plain data so that every crate can produce or consume them without
//! depending on the crate that computes them.

use crate::canonical::{hash_bytes, ContentHash};
use crate::event::FeatureAnchor;
use crate::fixed::Fx;
use crate::species::{PatternKind, SurfaceTreatment};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ------------------------------------------------------------------- mesh

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MeshQuality {
    /// Coarse preview / mobile LOD.
    Low,
    #[default]
    Medium,
    High,
}

impl MeshQuality {
    pub fn parse(s: &str) -> Option<MeshQuality> {
        match s {
            "low" => Some(MeshQuality::Low),
            "medium" => Some(MeshQuality::Medium),
            "high" => Some(MeshQuality::High),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            MeshQuality::Low => "low",
            MeshQuality::Medium => "medium",
            MeshQuality::High => "high",
        }
    }
}

/// Indexed triangle mesh in bind pose. All per-vertex arrays have the same length.
///
/// Winding is counter-clockwise seen from outside. `joints`/`weights` are empty
/// until `thrum_gen_rig::skin_mesh` fills them.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MeshData {
    pub quality: MeshQuality,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// xyz tangent plus handedness in w (glTF convention).
    pub tangents: Vec<[f32; 4]>,
    pub uvs: Vec<[f32; 2]>,
    /// Index into `region_names` (= anatomy node index) of the node that dominates each vertex.
    pub regions: Vec<u16>,
    /// Position along the dominant node's chain, `0` root … `1` tip.
    pub region_t: Vec<f32>,
    /// Anatomy node ids, in anatomy-graph order.
    pub region_names: Vec<String>,
    pub indices: Vec<u32>,
    /// Bone indices into `RigData::bones`, up to four influences.
    pub joints: Vec<[u16; 4]>,
    /// Matching weights; each row sums to 1.
    pub weights: Vec<[f32; 4]>,
    /// Per-vertex tissue (`Tissue::index`). Empty in meshes that carry no tissue data.
    pub tissue: Vec<u8>,
    /// Per-vertex material zone, an index into `zone_names`.
    pub zones: Vec<u16>,
    pub zone_names: Vec<String>,
    /// Per-vertex unit tangent of the surface flow of the body (root to tip along the anatomy).
    pub flow: Vec<[f32; 3]>,
    /// Analytic parts appended after the continuous surface; each is its own connected component.
    pub parts: Vec<MeshPart>,
    /// Named weighted vertex groups on fixed-topology regions (`lid.upper.left`, `lip.lower`, ...).
    pub groups: BTreeMap<String, Vec<(u32, f32)>>,
    /// Id of the fixed-topology cage used for the head, when one was used.
    pub topology: Option<String>,
    /// Morph targets (blend shapes): sparse per-vertex deltas in bind space.
    pub morphs: Vec<MorphTarget>,
    /// Semantic part ids (docs/design-ir.md, section 2) indexed by `vertex_part`.
    pub part_ids: Vec<String>,
    /// Per vertex: index into `part_ids` of the semantic part the vertex belongs to.
    pub vertex_part: Vec<u16>,
}

/// A blend shape: position and normal deltas for a sparse set of vertices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MorphTarget {
    /// `blink.left`, `smile`, `snarl`, `brow_up.left`, `jaw_open`, ...
    pub name: String,
    pub indices: Vec<u32>,
    pub d_pos: Vec<[f32; 3]>,
    pub d_nrm: Vec<[f32; 3]>,
}

/// Index and vertex range of one analytic part inside a [`MeshData`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MeshPart {
    /// `<node id>:<part name>`.
    pub name: String,
    /// Bone id the part is rigidly skinned to.
    pub bone: String,
    pub first_vertex: u32,
    pub vertex_count: u32,
    pub first_index: u32,
    pub index_count: u32,
}

impl MeshData {
    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for p in &self.positions {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
        if self.positions.is_empty() {
            return ([0.0; 3], [0.0; 3]);
        }
        (lo, hi)
    }
    /// Deterministic little-endian byte image of the geometry, used for the geometry hash.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.positions.len() * 64 + self.indices.len() * 4 + 64);
        out.extend_from_slice(b"thrum-gen-mesh/1");
        out.extend_from_slice(&(self.positions.len() as u64).to_le_bytes());
        out.extend_from_slice(&(self.indices.len() as u64).to_le_bytes());
        for p in &self.positions {
            p.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        for n in &self.normals {
            n.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        for t in &self.tangents {
            t.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        for uv in &self.uvs {
            uv.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        for r in &self.regions {
            out.extend_from_slice(&r.to_le_bytes());
        }
        for i in &self.indices {
            out.extend_from_slice(&i.to_le_bytes());
        }
        for j in &self.joints {
            j.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        for w in &self.weights {
            w.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        out.extend_from_slice(&self.tissue);
        for z in &self.zones {
            out.extend_from_slice(&z.to_le_bytes());
        }
        for f in &self.flow {
            f.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        out
    }
    pub fn geometry_hash(&self) -> ContentHash {
        hash_bytes(&self.canonical_bytes())
    }
}

/// Counts and findings from mesh validation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MeshReport {
    pub vertices: u32,
    pub triangles: u32,
    pub degenerate_triangles: u32,
    /// Edges not shared by exactly two triangles.
    pub non_manifold_edges: u32,
    pub boundary_edges: u32,
    /// Vertices whose triangle fan is not a single closed disc.
    pub non_manifold_vertices: u32,
    pub invalid_normals: u32,
    pub invalid_uvs: u32,
    pub non_finite_attributes: u32,
    pub connected_components: u32,
    /// Triangles whose winding disagrees with a neighbour.
    pub inconsistent_winding: u32,
    /// Sampled count of intersecting non-adjacent triangle pairs.
    pub self_intersections: u32,
    /// Vertices where the local thickness is below the quality level's stability threshold.
    pub thin_vertices: u32,
    pub surface_area: f32,
    /// Signed volume; positive for an outward-wound closed mesh.
    pub volume: f32,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    /// Share of the unit UV square covered by triangles.
    pub uv_coverage: f32,
    pub diagnostics: Vec<crate::error::Diagnostic>,
}

// -------------------------------------------------------------------- rig

/// Translation, rotation (quaternion xyzw) and scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Transform {
    pub const IDENTITY: Transform = Transform { translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };
}
impl Default for Transform {
    fn default() -> Self {
        Transform::IDENTITY
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bone {
    /// Stable bone id; equals the anatomy segment id, or `root` for the root bone.
    pub id: String,
    /// Index of the parent bone; `None` only for `root`. Parents precede children.
    pub parent: Option<u32>,
    /// Anatomy node the bone belongs to (empty for `root`).
    pub node: String,
    /// Semantic joint role copied from the segment's joint.
    pub role: String,
    pub joint: crate::anatomy::JointDef,
    /// Bind transform relative to the parent bone.
    pub bind_local: Transform,
    /// Column-major model-space bind matrix.
    pub bind_world: [f32; 16],
    /// Column-major inverse of `bind_world`.
    pub inverse_bind: [f32; 16],
    /// Bone length along its local +Y.
    pub length: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct RigData {
    pub bones: Vec<Bone>,
}

impl RigData {
    pub fn bone_index(&self, id: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.id == id)
    }
    /// Bone ids and parent ids only: the part of the rig that defines topology.
    pub fn topology_hash(&self) -> ContentHash {
        let mut text = String::new();
        for b in &self.bones {
            text.push_str(&b.id);
            text.push('<');
            if let Some(p) = b.parent {
                text.push_str(&self.bones[p as usize].id);
            }
            text.push('\n');
        }
        hash_bytes(text.as_bytes())
    }
    /// Deterministic byte image of the full rig, used for the rig hash.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"thrum-gen-rig/1");
        for b in &self.bones {
            out.extend_from_slice(b.id.as_bytes());
            out.push(0);
            out.extend_from_slice(&b.parent.map(|p| p as i64).unwrap_or(-1).to_le_bytes());
            b.bind_world.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
            b.inverse_bind.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        out
    }
    pub fn rig_hash(&self) -> ContentHash {
        hash_bytes(&self.canonical_bytes())
    }
}

// -------------------------------------------------------------- animation

/// Local transform per bone, indexed like `RigData::bones`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Pose {
    pub locals: Vec<Transform>,
    /// Morph-target weights by name, `0..1`; absent targets are 0.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub morphs: BTreeMap<String, f32>,
}

/// Semantic request for a pose: an intention, not bone rotations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnimationRequest {
    /// `bind`, `idle`, `walk`, `run`, `turn`, `sit`, `rest`, `look`, `express`.
    pub animation: String,
    /// Seconds into the animation.
    #[serde(default)]
    pub time: f32,
    /// Locomotion speed in metres per second; `None` uses the creature's natural speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f32>,
    /// Turning rate `-1` (right) … `1` (left).
    #[serde(default)]
    pub turn: f32,
    /// Model-space point the head should look at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_at: Option<[f32; 3]>,
    /// Expressive movement: `alert`, `happy`, `shy`, `shake`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    /// Extra rotations in degrees (local X, Y, Z) applied on top, keyed by bone id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, [f32; 3]>,
    /// Emotion layered on the animation: face controls and body language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emotion: Option<Emotion>,
    /// Things the creature may attend to. With none, it attends to where it is heading.
    /// `look_at` still forces a single target over these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points_of_interest: Vec<PointOfInterest>,
}

/// Something worth looking at: a model-space point (the frame of `look_at`, which travels with
/// the body's mean motion) and how salient it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PointOfInterest {
    pub position: [f32; 3],
    /// `0..1`: how strongly it draws attention.
    #[serde(default = "default_salience")]
    pub salience: f32,
    /// A name for reports; never read by the animation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn default_salience() -> f32 {
    0.5
}

/// An emotional state to express: `neutral`, `curiosity`, `happiness`, `fear`, `anger`,
/// `fatigue`, `affection`, `alertness`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Emotion {
    pub name: String,
    /// `0..1`.
    pub intensity: f32,
}

impl Default for AnimationRequest {
    fn default() -> Self {
        AnimationRequest {
            animation: "bind".into(),
            time: 0.0,
            speed: None,
            turn: 0.0,
            look_at: None,
            expression: None,
            overrides: BTreeMap::new(),
            emotion: None,
            points_of_interest: Vec::new(),
        }
    }
}

/// Baked clip: `frames[f].locals[b]` is bone `b` at time `f / fps`.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationClip {
    pub name: String,
    pub fps: f32,
    pub looping: bool,
    pub frames: Vec<Pose>,
}

impl AnimationClip {
    pub fn duration(&self) -> f32 {
        if self.frames.len() < 2 {
            0.0
        } else {
            (self.frames.len() - 1) as f32 / self.fps
        }
    }
}

// --------------------------------------------------------------- material

/// sRGB colour, components `0..1`.
pub type Rgb = [Fx; 3];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct PatternInstance {
    pub kind: PatternKind,
    /// Feature size in metres.
    pub scale: Fx,
    pub contrast: Fx,
    /// Seed of the pattern's own noise stream.
    pub seed: u64,
    /// Structure kinds covered; empty means the whole body.
    pub regions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResolvedRegionRule {
    pub select: String,
    pub color: Rgb,
    pub from_t: Fx,
    pub strength: Fx,
    pub roughness: Option<Fx>,
}

/// Fully resolved, renderer-independent description of a creature's surface.
/// Both the runtime renderer and the glTF texture bake evaluate this one description.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MaterialDescriptor {
    pub surface: SurfaceTreatment,
    pub palette: String,
    pub base: Rgb,
    pub belly: Rgb,
    pub accent: Rgb,
    pub feature: Rgb,
    pub eye: Rgb,
    pub pattern: PatternInstance,
    pub region_rules: Vec<ResolvedRegionRule>,
    pub countershade: Fx,
    pub roughness: Fx,
    pub metallic: Fx,
    /// Coat thickness `0..1`.
    pub coat: Fx,
    /// Age greying `0..1`.
    pub greying: Fx,
    /// Wet/sleek sheen `0..1`.
    pub sheen: Fx,
    /// Scars and cosmetic marks, anchored to semantic anatomy.
    pub marks: Vec<FeatureAnchor>,
}

/// 8-bit RGBA image, rows top to bottom.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TextureImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl TextureImage {
    pub fn new(width: u32, height: u32) -> Self {
        TextureImage { width, height, rgba: vec![0; (width * height * 4) as usize] }
    }
}

/// Textures baked from a [`MaterialDescriptor`] over a mesh's UV layout.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BakedTextures {
    /// sRGB base colour, alpha 255.
    pub base_color: TextureImage,
    /// glTF packing: G = roughness, B = metallic (linear).
    pub metallic_roughness: TextureImage,
    /// Tangent-space normal map (glTF convention, +Y up); empty (0x0) when not baked.
    pub normal: TextureImage,
    /// Fur description over the same UV layout (linear RGBA8): R length as a share of
    /// `fur_params.max_length`, G strand density, B droop (how far strands lie down toward
    /// gravity), A clumping. Empty (0x0) when the creature has no fur; the renderer then draws none.
    pub fur: TextureImage,
    /// Scalars that go with `fur`.
    pub fur_params: FurParams,
}

/// Scalars of a fur map (`BakedTextures::fur`). All zero when there is no fur.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct FurParams {
    /// Fur length in metres that a fur-map R value of 255 stands for.
    pub max_length: f32,
    /// Distance between neighbouring strands on the surface, metres.
    pub strand_spacing: f32,
    /// Metres of surface per unit of UV (the atlas's mean scale), so the renderer can lay a
    /// strand pattern of `strand_spacing` over the UV layout.
    pub uv_metres: f32,
    /// How much lighter (and a little more saturated) strand tips are than their roots, `0..1`.
    pub tip_lighten: f32,
}
