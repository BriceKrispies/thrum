//! Request and report types. Everything here is plain data that can be driven from JSON.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{BakedTextures, MeshData, RigData};

/// Column-major 4x4 identity.
pub const IDENTITY_MATRIX: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

fn identity_matrix() -> [f32; 16] {
    IDENTITY_MATRIX
}
fn default_zoom() -> f32 {
    1.0
}
fn default_fov() -> f32 {
    35.0
}
fn default_size() -> u32 {
    512
}

/// Everything the renderer needs to put one creature on the GPU.
#[derive(Debug, Clone, Copy)]
pub struct CreatureGpuInput<'a> {
    pub mesh: &'a MeshData,
    pub textures: &'a BakedTextures,
    pub rig: &'a RigData,
}

/// Opaque id of an uploaded creature.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct CreatureHandle(pub u32);

/// One creature placed in a scene.
///
/// `skin_matrices[b]` maps a bind-pose model-space point to its posed model-space position
/// (`world_bone * inverse_bind`). Empty means identity for every bone. `bone_world_matrices[b]` is the
/// posed model-space bone matrix, used only by the skeleton and joint axis overlays; empty means the
/// rig's bind pose. `model` places the creature in the world.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneCreature {
    pub handle: CreatureHandle,
    #[serde(default)]
    pub skin_matrices: Vec<[f32; 16]>,
    #[serde(default)]
    pub bone_world_matrices: Vec<[f32; 16]>,
    #[serde(default = "identity_matrix")]
    pub model: [f32; 16],
    #[serde(default)]
    pub highlight_bone: Option<u32>,
    /// Volumes the `masses` pass draws, in the creature's model space (placed by `model`).
    #[serde(default)]
    pub debug_volumes: Vec<DebugVolume>,
    /// Landmarks the `masses` pass draws as small spheres: model-space position and rgb colour.
    #[serde(default)]
    pub debug_points: Vec<([f32; 3], [f32; 3])>,
    /// Model-space points where feet touch the ground; the `contacts` overlay draws them as discs.
    #[serde(default)]
    pub contact_points: Vec<[f32; 3]>,
    /// Blend shape weights by morph target name (`Pose.morphs`), applied to the bind-pose vertices
    /// before skinning. Weights are clamped to 0..=1; names the mesh does not have are ignored.
    #[serde(default)]
    pub morphs: BTreeMap<String, f32>,
    /// One scalar per mesh vertex, coloured by the `heat` pass through `SceneRequest::heat`; empty
    /// means zero everywhere. Other passes ignore it.
    #[serde(default)]
    pub vertex_scalars: Vec<f32>,
    /// Model-space vertex positions drawn instead of the skinned mesh (one per mesh vertex): the
    /// creature is drawn with identity skinning and no morphs. Empty means unused.
    #[serde(default)]
    pub override_positions: Vec<[f32; 3]>,
    /// Vertex normals for `override_positions`; empty keeps the mesh's bind normals.
    #[serde(default)]
    pub override_normals: Vec<[f32; 3]>,
    /// When non-empty, only triangles whose three vertices belong to a listed semantic part id
    /// (`MeshData::part_ids`) are drawn.
    #[serde(default)]
    pub part_filter: Vec<String>,
}

impl SceneCreature {
    /// A creature in its bind pose at the world origin.
    pub fn new(handle: CreatureHandle) -> SceneCreature {
        SceneCreature {
            handle,
            skin_matrices: Vec::new(),
            bone_world_matrices: Vec::new(),
            model: IDENTITY_MATRIX,
            highlight_bone: None,
            debug_volumes: Vec::new(),
            debug_points: Vec::new(),
            contact_points: Vec::new(),
            morphs: BTreeMap::new(),
            vertex_scalars: Vec::new(),
            override_positions: Vec::new(),
            override_normals: Vec::new(),
            part_filter: Vec::new(),
        }
    }
}

/// The scalar values the `heat` pass maps to its colour ramp: `lo` is the cool end, `mid` neutral
/// pale and `hi` the warm end. The default suits an area ratio.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HeatRange {
    pub lo: f32,
    pub mid: f32,
    pub hi: f32,
}

impl Default for HeatRange {
    fn default() -> Self {
        HeatRange { lo: 0.5, mid: 1.0, hi: 1.5 }
    }
}

impl HeatRange {
    /// Position on the ramp (0 cool end, 0.5 neutral, 1 warm end) of a scalar value; piecewise
    /// linear through `lo`, `mid` and `hi`, clamped, and 0.5 for a degenerate range or a NaN.
    pub fn ramp_position(&self, value: f32) -> f32 {
        if !value.is_finite() {
            return 0.5;
        }
        if value <= self.mid {
            let span = self.mid - self.lo;
            if span <= 1e-9 {
                return if value < self.mid { 0.0 } else { 0.5 };
            }
            0.5 * ((value - self.lo) / span).clamp(0.0, 1.0)
        } else {
            let span = self.hi - self.mid;
            if span <= 1e-9 {
                return 1.0;
            }
            0.5 + 0.5 * ((value - self.mid) / span).clamp(0.0, 1.0)
        }
    }
}

/// One ellipsoid of the `masses` pass: `center` plus three orthonormal `axes`, with `radii[i]` along
/// `axes[i]`, drawn translucent in `color` (rgba, rgb as sRGB display values, alpha is the opacity).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DebugVolume {
    pub center: [f32; 3],
    pub axes: [[f32; 3]; 3],
    pub radii: [f32; 3],
    pub color: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ViewPreset {
    Front,
    Side,
    Rear,
    #[default]
    #[serde(alias = "three-quarter")]
    ThreeQuarter,
    #[serde(alias = "rear-three-quarter")]
    RearThreeQuarter,
    Top,
}

impl ViewPreset {
    /// Accepts `front`, `side`, `rear`, `three-quarter` / `three_quarter`, `rear-three-quarter` /
    /// `rear_three_quarter` and `top`, in any case.
    pub fn parse(s: &str) -> Option<ViewPreset> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "front" => Some(ViewPreset::Front),
            "side" => Some(ViewPreset::Side),
            "rear" => Some(ViewPreset::Rear),
            "three-quarter" => Some(ViewPreset::ThreeQuarter),
            "rear-three-quarter" => Some(ViewPreset::RearThreeQuarter),
            "top" => Some(ViewPreset::Top),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ViewPreset::Front => "front",
            ViewPreset::Side => "side",
            ViewPreset::Rear => "rear",
            ViewPreset::ThreeQuarter => "three-quarter",
            ViewPreset::RearThreeQuarter => "rear-three-quarter",
            ViewPreset::Top => "top",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    Perspective {
        #[serde(default = "default_fov")]
        fov_y_deg: f32,
    },
    /// `height` is the full visible height in metres; `0` fits the frame bounds.
    Orthographic {
        #[serde(default)]
        height: f32,
    },
}

impl Default for Projection {
    fn default() -> Self {
        Projection::Perspective { fov_y_deg: 35.0 }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraSpec {
    /// Deterministic auto-framing of the frame bounds.
    Preset {
        #[serde(default)]
        view: ViewPreset,
        #[serde(default)]
        projection: Projection,
        #[serde(default = "default_zoom")]
        zoom: f32,
    },
    /// Spherical placement around a target: yaw from +Z towards +X, pitch above the horizon.
    Orbit {
        target: [f32; 3],
        yaw_deg: f32,
        pitch_deg: f32,
        distance: f32,
        #[serde(default)]
        projection: Projection,
    },
    Explicit {
        position: [f32; 3],
        target: [f32; 3],
        #[serde(default = "default_up")]
        up: [f32; 3],
        #[serde(default)]
        projection: Projection,
    },
}

fn default_up() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}

impl Default for CameraSpec {
    fn default() -> Self {
        CameraSpec::Preset { view: ViewPreset::ThreeQuarter, projection: Projection::default(), zoom: 1.0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RenderPassKind {
    #[default]
    Beauty,
    Albedo,
    Normals,
    Depth,
    Id,
    Skeleton,
    Weights,
    /// Creature solid black on white.
    Silhouette,
    /// Flat colour per tissue.
    Tissue,
    /// Flat colour per material zone.
    Zones,
    /// Debug volumes and points over a faint silhouette.
    Masses,
    /// Flat unlit colour per semantic part (`MeshData::part_ids`), keyed by a hash of the part id.
    Semantic,
    /// Mean curvature of the final surface: convex warm, concave cool, flat pale. Computed per pixel
    /// from the interpolated vertex normals and positions of the mesh; the colour scale is fixed
    /// to the size of the frame bounds, so images of one creature compare across cameras.
    Curvature,
    /// Reflection lines: black and white stripes of the reflected view ray's height, which kink
    /// where the surface normal is not continuous.
    Reflection,
    /// Flat-shaded planes: one normal per triangle, lit by two fixed lights, to read plane changes.
    Planes,
    /// A per-vertex scalar (`SceneCreature::vertex_scalars`) on a diverging ramp (`heat_color`), lightly
    /// shaded so the form stays readable.
    Heat,
}

impl RenderPassKind {
    pub const ALL: [RenderPassKind; 16] = [
        RenderPassKind::Beauty,
        RenderPassKind::Albedo,
        RenderPassKind::Normals,
        RenderPassKind::Depth,
        RenderPassKind::Id,
        RenderPassKind::Skeleton,
        RenderPassKind::Weights,
        RenderPassKind::Silhouette,
        RenderPassKind::Tissue,
        RenderPassKind::Zones,
        RenderPassKind::Masses,
        RenderPassKind::Semantic,
        RenderPassKind::Curvature,
        RenderPassKind::Reflection,
        RenderPassKind::Planes,
        RenderPassKind::Heat,
    ];

    pub fn parse(s: &str) -> Option<RenderPassKind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "beauty" => Some(RenderPassKind::Beauty),
            "albedo" => Some(RenderPassKind::Albedo),
            "normals" => Some(RenderPassKind::Normals),
            "depth" => Some(RenderPassKind::Depth),
            "id" => Some(RenderPassKind::Id),
            "skeleton" => Some(RenderPassKind::Skeleton),
            "weights" => Some(RenderPassKind::Weights),
            "silhouette" => Some(RenderPassKind::Silhouette),
            "tissue" => Some(RenderPassKind::Tissue),
            "zones" => Some(RenderPassKind::Zones),
            "masses" => Some(RenderPassKind::Masses),
            "semantic" => Some(RenderPassKind::Semantic),
            "curvature" => Some(RenderPassKind::Curvature),
            "reflection" => Some(RenderPassKind::Reflection),
            "planes" => Some(RenderPassKind::Planes),
            "heat" => Some(RenderPassKind::Heat),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            RenderPassKind::Beauty => "beauty",
            RenderPassKind::Albedo => "albedo",
            RenderPassKind::Normals => "normals",
            RenderPassKind::Depth => "depth",
            RenderPassKind::Id => "id",
            RenderPassKind::Skeleton => "skeleton",
            RenderPassKind::Weights => "weights",
            RenderPassKind::Silhouette => "silhouette",
            RenderPassKind::Tissue => "tissue",
            RenderPassKind::Zones => "zones",
            RenderPassKind::Masses => "masses",
            RenderPassKind::Semantic => "semantic",
            RenderPassKind::Curvature => "curvature",
            RenderPassKind::Reflection => "reflection",
            RenderPassKind::Planes => "planes",
            RenderPassKind::Heat => "heat",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LightingPreset {
    #[default]
    Studio,
    Soft,
    Dramatic,
    Flat,
    /// Neutral, even light for model sheets and diagnostics.
    Turnaround,
}

/// Background colours are sRGB display values.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Background {
    #[default]
    Studio,
    Solid([f32; 3]),
    Transparent,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Overlays {
    pub ground: bool,
    pub grid: bool,
    pub shadows: bool,
    pub wireframe: bool,
    pub skeleton: bool,
    pub joint_axes: bool,
    pub normals: bool,
    /// Discs on the ground at `SceneCreature::contact_points`.
    pub contacts: bool,
}

impl Default for Overlays {
    fn default() -> Self {
        Overlays { ground: true, grid: false, shadows: true, wireframe: false, skeleton: false, joint_axes: false, normals: false, contacts: false }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneRequest {
    pub creatures: Vec<SceneCreature>,
    pub camera: CameraSpec,
    pub width: u32,
    pub height: u32,
    pub pass: RenderPassKind,
    pub lighting: LightingPreset,
    pub background: Background,
    pub overlays: Overlays,
    /// What presets frame and what the light and depth ranges are fitted to. `None` uses the union
    /// of the creatures' bind-pose bounds transformed by their model matrices.
    pub frame_bounds: Option<([f32; 3], [f32; 3])>,
    /// The stylised shading model's parameters; `None` uses the built-in defaults. Only Beauty and
    /// Skeleton are affected; data passes never read it.
    pub style: Option<StyleParams>,
    /// Grow shell fur from each creature's fur map (`BakedTextures::fur`). Only the Beauty and
    /// Silhouette passes draw fur (the silhouette must show what the viewer sees); every other pass
    /// shows the bare surface. On by default; creatures without a fur map never draw any.
    pub fur: bool,
    /// The value range of the `heat` pass.
    pub heat: HeatRange,
}

/// Parameters of the ramp (painted light) shading model, the rim band and the outline.
///
/// The diffuse term is `albedo * ramp(t)` where `t` is the key light's wrapped n.l times the key
/// shadow. The ramp is a 1D function with three bands: shadow below `shadow_edge`, mid between the
/// edges, light above `light_edge`, each edge `softness` wide on either side.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StyleParams {
    /// `t` below which the shadow band starts to turn into the mid band.
    pub shadow_edge: f32,
    /// `t` above which the mid band turns into the light band.
    pub light_edge: f32,
    /// Half width of the band edges, in `t`; small but not zero.
    pub softness: f32,
    pub shadow_value: f32,
    pub mid_value: f32,
    pub light_value: f32,
    /// Multiplied into the shadow band (cool, slightly saturated).
    pub shadow_tint: [f32; 3],
    /// Warm saturated tint in a narrow band at the shadow edge.
    pub terminator_tint: [f32; 3],
    /// How much of the terminator tint is mixed in at the shadow edge (0 to 1).
    pub terminator_strength: f32,
    /// Strength of the thin rim band lit by the kicker; the kicker colour tints it.
    pub rim_strength: f32,
    /// Draw the inverted-hull outline (Beauty and Skeleton).
    pub outline: bool,
    /// Outline width in pixels at 1080 lines; it scales with the render height.
    pub outline_width_px: f32,
    /// The outline is the albedo (a little desaturated) multiplied by this.
    pub outline_darken: f32,
    /// Weight (0 to 1) of a very soft, thin, warm darkening of the form's edge, drawn in the surface
    /// shader instead of a line. Zero is off.
    pub edge_soften: f32,
}

impl Default for StyleParams {
    fn default() -> Self {
        StyleParams {
            shadow_edge: 0.35,
            light_edge: 0.65,
            softness: 0.06,
            shadow_value: 0.55,
            mid_value: 0.85,
            light_value: 1.0,
            shadow_tint: [0.78, 0.82, 1.0],
            terminator_tint: [1.0, 0.75, 0.6],
            terminator_strength: 0.25,
            rim_strength: 0.6,
            outline: true,
            outline_width_px: 1.6,
            outline_darken: 0.35,
            edge_soften: 0.0,
        }
    }
}

/// Reads the shading and outline art values (`shading.shadow_edge`, `shading.light_edge`,
/// `shading.softness`, `shading.shadow_value`, `shading.mid_value`, `shading.shadow_tint_r/g/b`,
/// `shading.terminator_r/g/b`, `shading.terminator_strength`, `shading.rim_strength`, `outline.width`,
/// `outline.darken`, `outline.enabled`, `shading.edge_soften`). Missing keys keep their defaults; `outline.enabled` is on at
/// 0.5 and above.
pub fn style_from_art(values: &BTreeMap<String, f32>) -> StyleParams {
    let d = StyleParams::default();
    let get = |key: &str, fallback: f32| values.get(key).copied().filter(|v| v.is_finite()).unwrap_or(fallback);
    StyleParams {
        shadow_edge: get("shading.shadow_edge", d.shadow_edge),
        light_edge: get("shading.light_edge", d.light_edge),
        softness: get("shading.softness", d.softness),
        shadow_value: get("shading.shadow_value", d.shadow_value),
        mid_value: get("shading.mid_value", d.mid_value),
        light_value: d.light_value,
        shadow_tint: [
            get("shading.shadow_tint_r", d.shadow_tint[0]),
            get("shading.shadow_tint_g", d.shadow_tint[1]),
            get("shading.shadow_tint_b", d.shadow_tint[2]),
        ],
        terminator_tint: [
            get("shading.terminator_r", d.terminator_tint[0]),
            get("shading.terminator_g", d.terminator_tint[1]),
            get("shading.terminator_b", d.terminator_tint[2]),
        ],
        terminator_strength: get("shading.terminator_strength", d.terminator_strength),
        rim_strength: get("shading.rim_strength", d.rim_strength),
        outline: get("outline.enabled", if d.outline { 1.0 } else { 0.0 }) >= 0.5,
        outline_width_px: get("outline.width", d.outline_width_px),
        outline_darken: get("outline.darken", d.outline_darken),
        edge_soften: get("shading.edge_soften", d.edge_soften).clamp(0.0, 1.0),
    }
}

impl Default for SceneRequest {
    fn default() -> Self {
        SceneRequest {
            creatures: Vec::new(),
            camera: CameraSpec::default(),
            width: default_size(),
            height: default_size(),
            pass: RenderPassKind::Beauty,
            lighting: LightingPreset::Studio,
            background: Background::Studio,
            overlays: Overlays::default(),
            frame_bounds: None,
            style: None,
            fur: true,
            heat: HeatRange::default(),
        }
    }
}

/// What the renderer found and which device it opened.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdapterReport {
    /// Always `Vulkan`.
    pub backend: String,
    pub name: String,
    pub vendor: u32,
    pub device: u32,
    /// `DiscreteGpu`, `IntegratedGpu`, `VirtualGpu`, `Cpu` or `Other`.
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    /// Features enabled on the device.
    pub features: Vec<String>,
    /// Features the adapter offers (not necessarily enabled).
    #[serde(default)]
    pub available_features: Vec<String>,
    /// The limits the renderer relies on, as reported by the adapter.
    pub limits: serde_json::Value,
    /// True for CPU Vulkan implementations such as lavapipe or SwiftShader.
    pub software: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RenderStats {
    pub frames: u64,
    pub last_draw_calls: u32,
    /// Triangles submitted to the main pass (creatures and ground), excluding the shadow pass.
    pub last_triangles: u64,
    pub last_render_ms: f32,
    pub last_readback_ms: f32,
    pub shader_generation: u32,
}
