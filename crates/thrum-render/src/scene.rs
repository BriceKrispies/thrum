//! Frame description handed to the renderer. Plain data; nothing here touches the GPU.
use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};
use thrum_core::camera::Camera;
use thrum_core::{Mat4, Vec3};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderMode {
    Lit,
    Albedo,
    Normals,
    Parts,
    Weights,
    Silhouette,
    Clay,
    /// Fur shells coloured by their height in the coat (root blue, tip red) over a dark skin.
    FurHeight,
    /// The fur map's channels on the shells: length (R), density (G), droop (B); clump as brightness.
    FurMap,
    /// Artistic style: a felted soft toy (the coat is a smooth sculpted hull, no strands).
    Plush,
    /// Artistic style: cel shading with hue-shifted shadows, a rim band and an ink line.
    Toon,
    /// Artistic style: storybook gouache, soft brushy bands with warm lights and cool shadows.
    Painterly,
}

impl RenderMode {
    pub const ALL: [RenderMode; 12] = [
        RenderMode::Lit,
        RenderMode::Albedo,
        RenderMode::Normals,
        RenderMode::Parts,
        RenderMode::Weights,
        RenderMode::Silhouette,
        RenderMode::Clay,
        RenderMode::FurHeight,
        RenderMode::FurMap,
        RenderMode::Plush,
        RenderMode::Toon,
        RenderMode::Painterly,
    ];
    pub fn code(self) -> f32 {
        match self {
            RenderMode::Lit => 0.0,
            RenderMode::Albedo => 1.0,
            RenderMode::Normals => 2.0,
            RenderMode::Parts => 3.0,
            RenderMode::Weights => 4.0,
            RenderMode::Silhouette => 5.0,
            RenderMode::Clay => 6.0,
            RenderMode::FurHeight => 7.0,
            RenderMode::FurMap => 8.0,
            RenderMode::Plush => 9.0,
            RenderMode::Toon => 10.0,
            RenderMode::Painterly => 11.0,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            RenderMode::Lit => "lit",
            RenderMode::Albedo => "albedo",
            RenderMode::Normals => "normals",
            RenderMode::Parts => "parts",
            RenderMode::Weights => "weights",
            RenderMode::Silhouette => "silhouette",
            RenderMode::Clay => "clay",
            RenderMode::FurHeight => "fur_height",
            RenderMode::FurMap => "fur_map",
            RenderMode::Plush => "plush",
            RenderMode::Toon => "toon",
            RenderMode::Painterly => "painterly",
        }
    }
    /// The artistic styles, which draw the coat as one smooth hull.
    pub fn is_style(self) -> bool {
        matches!(self, RenderMode::Plush | RenderMode::Toon | RenderMode::Painterly)
    }
    pub fn parse(s: &str) -> Option<RenderMode> {
        RenderMode::ALL.into_iter().find(|m| m.name() == s)
    }
}

/// How a whole scene is drawn in the lit view: every surface, the ground, the sky and the finish.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    /// As the materials are.
    #[default]
    Plain,
    /// Hand-painted fantasy: broad colour, light painted in from head to foot, dabs of the brush.
    Painted,
    /// Watercolour on paper.
    Storybook,
    /// Two flat tones and an ink outline.
    Cartoon,
    /// Low light, mist and little colour.
    Grim,
    /// A mid-nineties console: big wobbling pixels, swimming textures, near fog.
    Ps1,
    /// Brush and ink on rice paper, with one red.
    Ink,
    /// A clear-line comic: flat milky colour, fine lines, hatched shade, an enormous sky.
    Moebius,
    /// A theatre of cut card, sheet behind sheet, under one lamp.
    Paper,
    /// Stained glass, lit from behind and leaded.
    Glass,
    /// One ink from a carved block.
    Woodcut,
    /// Modelled by hand and filmed picture by picture.
    Clay,
    /// Woven wool with a thousand flowers.
    Tapestry,
    /// Four greens, 160 pixels across.
    GameBoy,
    /// Black and white, night and rain.
    Noir,
    /// Built of tiny cubes.
    Voxel,
}

impl Look {
    pub const ALL: [Look; 16] = [
        Look::Plain,
        Look::Painted,
        Look::Storybook,
        Look::Cartoon,
        Look::Grim,
        Look::Ps1,
        Look::Ink,
        Look::Moebius,
        Look::Paper,
        Look::Glass,
        Look::Woodcut,
        Look::Clay,
        Look::Tapestry,
        Look::GameBoy,
        Look::Noir,
        Look::Voxel,
    ];

    /// Its number in the shaders.
    pub fn code(self) -> f32 {
        self as u8 as f32
    }
    pub fn name(self) -> &'static str {
        match self {
            Look::Plain => "plain",
            Look::Painted => "painted",
            Look::Storybook => "storybook",
            Look::Cartoon => "cartoon",
            Look::Grim => "grim",
            Look::Ps1 => "ps1",
            Look::Ink => "ink",
            Look::Moebius => "moebius",
            Look::Paper => "paper",
            Look::Glass => "glass",
            Look::Woodcut => "woodcut",
            Look::Clay => "clay",
            Look::Tapestry => "tapestry",
            Look::GameBoy => "game_boy",
            Look::Noir => "noir",
            Look::Voxel => "voxel",
        }
    }
    /// The short side of the picture to draw, for looks that have big pixels or stitches: twice as
    /// many as post.wgsl makes of it.
    pub fn short_side(self) -> Option<u32> {
        match self {
            Look::Ps1 => Some(480),
            Look::Tapestry => Some(340),
            Look::GameBoy => Some(320),
            _ => None,
        }
    }
    pub fn parse(s: &str) -> Option<Look> {
        Look::ALL.into_iter().find(|l| l.name() == s)
    }
}

/// A lighting setup. Colours are linear; hot-reloadable from `assets/lighting/*.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lighting {
    pub name: String,
    /// Direction towards the key light.
    pub light_dir: [f32; 3],
    pub light_color: [f32; 3],
    pub light_intensity: f32,
    pub sky: [f32; 3],
    pub ground_bounce: [f32; 3],
    pub bg_top: [f32; 3],
    pub bg_bottom: [f32; 3],
    pub ground_color: [f32; 3],
    pub exposure: f32,
    pub shadow_strength: f32,
    pub vignette: f32,
    #[serde(default)]
    pub look: Look,
}

impl Lighting {
    pub fn preset(name: &str) -> Option<Lighting> {
        let l =
            |name: &str, dir: [f32; 3], col: [f32; 3], int: f32, sky: [f32; 3], gb: [f32; 3], top: [f32; 3], bot: [f32; 3], gc: [f32; 3], exp: f32| Lighting {
                name: name.to_string(),
                light_dir: dir,
                light_color: col,
                light_intensity: int,
                sky,
                ground_bounce: gb,
                bg_top: top,
                bg_bottom: bot,
                ground_color: gc,
                exposure: exp,
                shadow_strength: 0.8,
                vignette: 0.35,
                look: Look::Plain,
            };
        Some(match name {
            "studio" => l(
                "studio",
                [0.45, 0.8, 0.55],
                [1.0, 0.95, 0.88],
                1.75,
                [0.26, 0.3, 0.37],
                [0.13, 0.11, 0.1],
                [0.36, 0.42, 0.5],
                [0.72, 0.72, 0.7],
                [0.6, 0.59, 0.56],
                1.0,
            ),
            "sunny" => l(
                "sunny",
                [0.35, 0.75, -0.4],
                [1.0, 0.93, 0.8],
                3.4,
                [0.35, 0.5, 0.75],
                [0.22, 0.2, 0.12],
                [0.25, 0.45, 0.8],
                [0.75, 0.8, 0.82],
                [0.42, 0.52, 0.3],
                0.95,
            ),
            "overcast" => l(
                "overcast",
                [0.1, 0.95, 0.2],
                [0.9, 0.93, 1.0],
                1.3,
                [0.62, 0.66, 0.72],
                [0.25, 0.25, 0.25],
                [0.55, 0.58, 0.62],
                [0.7, 0.71, 0.72],
                [0.5, 0.5, 0.48],
                1.05,
            ),
            "dusk" => l(
                "dusk",
                [-0.7, 0.3, 0.45],
                [1.0, 0.55, 0.3],
                2.8,
                [0.2, 0.22, 0.4],
                [0.12, 0.08, 0.1],
                [0.12, 0.14, 0.32],
                [0.75, 0.45, 0.35],
                [0.33, 0.3, 0.3],
                1.1,
            ),
            "neutral" => l(
                "neutral",
                [0.3, 0.85, 0.45],
                [1.0, 1.0, 1.0],
                2.2,
                [0.5, 0.5, 0.5],
                [0.25, 0.25, 0.25],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
                1.0,
            ),
            _ => return None,
        })
    }
    pub const PRESETS: [&'static str; 5] = ["studio", "sunny", "overcast", "dusk", "neutral"];
}

/// Per-frame state of one eye (defined in core so motor control can produce it).
pub use thrum_core::skeleton::EyePose as EyeState;

/// Static look data uploaded with a creature mesh.
#[derive(Clone, Debug, Default)]
pub struct CreatureLook {
    /// Linear colours.
    pub sclera: [f32; 3],
    pub iris: [f32; 3],
    pub pupil: [f32; 3],
    /// Linear skin colour around the eyes, roughness in alpha.
    pub lid_color: [f32; 4],
    /// Per eye: iris radius fraction and pupil fraction of the iris.
    pub eyes: Vec<[f32; 2]>,
    /// Strokes: start, end, radius, linear colour.
    pub decals: Vec<([f32; 3], [f32; 3], f32, [f32; 3])>,
    /// The creature's own artistic style, drawn in the lit view (other modes override it).
    pub style: Option<RenderMode>,
}

/// One RGBA8 image, row-major, 4 bytes per pixel.
#[derive(Clone, Debug, Default)]
pub struct TextureData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Baked surface textures of a generated creature. An empty image (0x0) means "not present".
#[derive(Clone, Debug, Default)]
pub struct CreatureTextures {
    /// sRGB.
    pub base_color: TextureData,
    /// Linear, glTF packing: G roughness, B metallic.
    pub metallic_roughness: TextureData,
    /// Linear tangent-space normal map, glTF convention (+Y up).
    pub normal: TextureData,
    /// Linear: R length share, G density, B droop, A clumping.
    pub fur: TextureData,
    /// Metres of fur length that a fur R value of 1 stands for.
    pub fur_max_length: f32,
    /// Distance between neighbouring strands on the surface, metres.
    pub fur_strand_spacing: f32,
    /// Metres of surface per unit of UV.
    pub fur_uv_metres: f32,
    /// How much lighter strand tips are than their roots, 0..1.
    pub fur_tip_lighten: f32,
}

pub struct CreatureDraw<'a> {
    /// Key of an uploaded creature mesh.
    pub key: &'a str,
    /// Skinning matrices in world space.
    pub joints: &'a [Mat4],
    pub eyes: &'a [EyeState],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropShape {
    Sphere,
    Cube,
}

#[derive(Clone, Copy, Debug)]
pub struct PropDraw {
    pub shape: PropShape,
    pub model: Mat4,
    /// Linear colour.
    pub color: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct LineVertex {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub corner: [f32; 3],
    pub color: [f32; 4],
}

/// Screen-space-width line overlay geometry.
#[derive(Clone, Debug, Default)]
pub struct LineBatch {
    pub verts: Vec<LineVertex>,
}

impl LineBatch {
    pub fn clear(&mut self) {
        self.verts.clear();
    }
    pub fn line(&mut self, a: Vec3, b: Vec3, color: [f32; 4], width_px: f32) {
        for (t, s) in [(0.0, -1.0), (1.0, -1.0), (1.0, 1.0), (0.0, -1.0), (1.0, 1.0), (0.0, 1.0)] {
            self.verts.push(LineVertex { a: a.to_array(), b: b.to_array(), corner: [t, s, width_px], color });
        }
    }
    pub fn cross(&mut self, p: Vec3, size: f32, color: [f32; 4], width_px: f32) {
        self.line(p - Vec3::X * size, p + Vec3::X * size, color, width_px);
        self.line(p - Vec3::Y * size, p + Vec3::Y * size, color, width_px);
        self.line(p - Vec3::Z * size, p + Vec3::Z * size, color, width_px);
    }
    /// Circle in the plane perpendicular to `normal`.
    pub fn circle(&mut self, c: Vec3, normal: Vec3, radius: f32, color: [f32; 4], width_px: f32) {
        let n = normal.normalize_or(Vec3::Y);
        let u = n.any_orthonormal_vector();
        let v = n.cross(u);
        let segs = 28;
        let mut prev = c + u * radius;
        for i in 1..=segs {
            let a = i as f32 / segs as f32 * std::f32::consts::TAU;
            let p = c + (u * a.cos() + v * a.sin()) * radius;
            self.line(prev, p, color, width_px);
            prev = p;
        }
    }
    pub fn arrow(&mut self, from: Vec3, to: Vec3, color: [f32; 4], width_px: f32) {
        self.line(from, to, color, width_px);
        let d = to - from;
        let len = d.length();
        if len < 1e-5 {
            return;
        }
        let dir = d / len;
        let side = dir.any_orthonormal_vector();
        let head = len.min(0.04);
        self.line(to, to - dir * head + side * head * 0.45, color, width_px);
        self.line(to, to - dir * head - side * head * 0.45, color, width_px);
    }
}

pub struct Scene<'a> {
    pub camera: Camera,
    pub lighting: &'a Lighting,
    pub mode: RenderMode,
    pub creatures: Vec<CreatureDraw<'a>>,
    pub props: Vec<PropDraw>,
    pub lines: Option<&'a LineBatch>,
    pub time: f32,
    pub show_ground: bool,
    /// Centre of the shadowed region.
    pub focus: Vec3,
    /// How far things matter: 1 for a creature on a studio floor, more for a place to walk about in.
    /// It scales the shadowed region and the distance at which the floor fades into the backdrop.
    pub reach: f32,
}
