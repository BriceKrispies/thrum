//! The creature definition: the single editable, serializable source of truth from which
//! geometry, rig, behaviour and motor control are derived.
//!
//! Every tunable number is a named, bounded parameter addressed as `<part id>.<param>`
//! (morphology), `personality.<trait>`, `motor.<param>` or `perception.<param>`.
use crate::graph::{Arg, GraphDoc};
use crate::CoreError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreatureDef {
    pub format_version: u32,
    /// Stable identifier; never reused for a different creature.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub seed: u64,
    pub morphology: Morphology,
    pub materials: Materials,
    pub personality: Personality,
    #[serde(default)]
    pub perception: PerceptionDef,
    pub behavior: BehaviorDef,
    #[serde(default)]
    pub motor: MotorDef,
    /// When present, the anatomy, surface, textures and rig come from the generator
    /// (through `thrum-gen`), and `morphology.parts` is not used or validated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<GeneratorDef>,
}

// ---------------------------------------------------------------- generator

/// The inputs of a generated creature, in the field names of `thrum_gen::GenSpec`. The sim
/// converts it to a `GenSpec` in one place, so the names are not repeated here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeneratorDef {
    /// Species file path, relative to the asset root.
    pub species: String,
    pub seed: u64,
    /// Ordered development events (an array of event objects); `null` for none.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub events: serde_json::Value,
    /// Art direction file path; `None` uses the default art direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    /// Art profile file path; `None` keeps the document's own profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Mesh quality name (`low`, `medium`, `high`); `None` is the generator default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    /// Baked texture size; `None` is the generator default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_size: Option<u32>,
    /// Parameter overrides by generator path (`genome.<trait>`, `material.<name>`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, f64>,
    /// Saved creature document path, relative to the asset root. When present it is the
    /// starting document instead of sampling from species and seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
}

// ---------------------------------------------------------------- morphology

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Morphology {
    /// Marching grid cell size in metres. Smaller is finer and slower.
    #[serde(default = "default_cell")]
    pub cell_size: f32,
    pub parts: Vec<PartDef>,
}

fn default_cell() -> f32 {
    0.006
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    Torso,
    Neck,
    Head,
    Snout,
    Jaw,
    Eye,
    Ear,
    Leg,
    Arm,
    Tail,
    Horn,
    Tuft,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartDef {
    /// Stable id, unique within the creature. Mirrored parts instantiate as `<id>.l`
    /// (creature's left, +X) and `<id>.r`.
    pub id: String,
    pub kind: PartKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirror: bool,
    /// Explicit values; anything absent takes the default from [`param_specs`].
    #[serde(default)]
    pub params: BTreeMap<String, f32>,
    /// Key into [`Materials::surfaces`]. Defaults to `"body"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
}

impl PartDef {
    pub fn get(&self, name: &str) -> f32 {
        if let Some(v) = self.params.get(name) {
            return *v;
        }
        param_specs(self.kind).iter().find(|s| s.name == name).map(|s| s.default).unwrap_or(0.0)
    }
}

/// Machine-readable description of one bounded parameter.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ParamSpec {
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub doc: &'static str,
}

const fn p(name: &'static str, min: f32, max: f32, default: f32, doc: &'static str) -> ParamSpec {
    ParamSpec { name, min, max, default, doc }
}

/// The parameter vocabulary of each anatomical part kind.
pub fn param_specs(kind: PartKind) -> &'static [ParamSpec] {
    match kind {
        PartKind::Torso => {
            const S: &[ParamSpec] = &[
                p("length", 0.04, 0.8, 0.22, "hip-to-chest distance along the spine (m)"),
                p("width", 0.04, 0.6, 0.17, "full body width (m)"),
                p("height", 0.04, 0.6, 0.16, "full body height (m)"),
                p("chest", 0.5, 1.8, 1.0, "chest girth scale"),
                p("belly", 0.5, 1.8, 1.05, "belly girth scale"),
                p("hip", 0.5, 1.8, 0.95, "hip girth scale"),
                p("belly_sag", -0.3, 0.6, 0.12, "how far the belly hangs below the spine line, as a fraction of height"),
                p("pitch_deg", -20.0, 90.0, 4.0, "spine pitch: 0 horizontal (quadruped), 90 upright (biped)"),
                p("stance", 0.6, 0.98, 0.88, "leg extension ratio of the supporting legs at rest"),
                p("blend", 0.005, 0.2, 0.05, "smooth blend radius between body masses (m)"),
            ];
            S
        }
        PartKind::Neck => {
            const S: &[ParamSpec] = &[
                p("length", 0.0, 0.4, 0.06, "neck length (m)"),
                p("radius", 0.01, 0.25, 0.055, "neck radius at the base (m)"),
                p("taper", 0.4, 1.3, 0.85, "radius ratio at the head end"),
                p("pitch_deg", -30.0, 110.0, 50.0, "neck direction above horizontal-forward"),
                p("fore", -1.0, 1.0, 0.55, "attachment position along the chest front (fraction)"),
                p("rise", -1.0, 1.0, 0.35, "attachment height on the chest (fraction of half height)"),
                p("blend", 0.005, 0.2, 0.045, "smooth blend radius (m)"),
            ];
            S
        }
        PartKind::Head => {
            const S: &[ParamSpec] = &[
                p("size", 0.02, 0.4, 0.095, "base head radius (m)"),
                p("width", 0.5, 1.8, 1.08, "width scale"),
                p("height", 0.5, 1.8, 0.94, "height scale"),
                p("depth", 0.5, 1.8, 1.0, "front-to-back scale"),
                p("tilt_deg", -45.0, 45.0, 0.0, "resting head pitch, positive looks up"),
                p("cheek", 0.0, 0.8, 0.25, "cheek fullness"),
                p("brow", 0.0, 0.6, 0.1, "brow ridge fullness above the eyes"),
                p("scale", 0.3, 3.0, 1.0, "uniform scale of the head and everything attached to it"),
                p("blend", 0.005, 0.2, 0.04, "smooth blend radius (m)"),
            ];
            S
        }
        PartKind::Snout => {
            const S: &[ParamSpec] = &[
                p("length", 0.0, 0.4, 0.05, "muzzle length beyond the skull (m)"),
                p("width", 0.15, 1.0, 0.52, "width as a fraction of head width"),
                p("height", 0.15, 1.0, 0.42, "height as a fraction of head height"),
                p("drop", -0.4, 0.8, 0.28, "vertical offset below the head centre (fraction of half height)"),
                p("taper", 0.3, 1.2, 0.8, "tip radius ratio"),
                p("nose", 0.0, 0.06, 0.014, "nose pad radius (m), 0 for none"),
                p("blend", 0.005, 0.2, 0.03, "smooth blend radius (m)"),
            ];
            S
        }
        PartKind::Jaw => {
            const S: &[ParamSpec] = &[
                p("length", 0.3, 1.2, 0.85, "jaw length relative to the muzzle"),
                p("width", 0.2, 1.2, 0.8, "jaw width relative to the muzzle"),
                p("depth", 0.1, 1.0, 0.45, "jaw thickness relative to muzzle height"),
                p("drop", 0.0, 1.0, 0.45, "how far the jaw sits below the muzzle axis (fraction of muzzle height)"),
                p("blend", 0.002, 0.1, 0.012, "smooth blend radius (m)"),
            ];
            S
        }
        PartKind::Eye => {
            const S: &[ParamSpec] = &[
                p("size", 0.004, 0.1, 0.027, "eyeball radius (m)"),
                p("spacing", 0.05, 0.95, 0.5, "lateral position on the face (fraction of half width)"),
                p("height", -0.7, 0.8, 0.12, "vertical position on the face (fraction of half height)"),
                p("bulge", 0.0, 1.0, 0.45, "how far the eyeball protrudes from the skull"),
                p("iris", 0.2, 0.98, 0.72, "iris radius as a fraction of the eye"),
                p("pupil", 0.1, 0.95, 0.55, "pupil radius as a fraction of the iris"),
                p("lid", 0.0, 0.9, 0.12, "resting upper eyelid closure"),
            ];
            S
        }
        PartKind::Ear => {
            const S: &[ParamSpec] = &[
                p("length", 0.01, 0.5, 0.09, "ear length (m)"),
                p("width", 0.008, 0.25, 0.05, "ear width at the base (m)"),
                p("thickness", 0.003, 0.08, 0.012, "ear thickness (m)"),
                p("tip", 0.1, 1.3, 0.45, "tip width ratio; below 1 is pointed"),
                p("side", 0.0, 1.0, 0.6, "lateral attachment (fraction of half width)"),
                p("up", -0.3, 1.0, 0.7, "vertical attachment (fraction of half height)"),
                p("back", -1.0, 1.0, 0.15, "attachment behind the head centre (fraction of half depth)"),
                p("splay_deg", -30.0, 180.0, 22.0, "outward tilt from vertical; beyond 90 the ear hangs down"),
                p("back_deg", -60.0, 90.0, 8.0, "backward tilt"),
                p("blend", 0.002, 0.1, 0.014, "smooth blend radius (m)"),
            ];
            S
        }
        PartKind::Leg => {
            const S: &[ParamSpec] = &[
                p("upper", 0.02, 0.5, 0.085, "upper leg length (m)"),
                p("lower", 0.02, 0.5, 0.085, "lower leg length (m)"),
                p("foot", 0.01, 0.2, 0.04, "paw length forward of the ankle (m)"),
                p("thickness", 0.008, 0.2, 0.036, "upper leg radius (m)"),
                p("taper", 0.3, 1.2, 0.68, "ankle radius ratio"),
                p("paw", 0.008, 0.15, 0.03, "paw radius (m)"),
                p("toes", 0.0, 1.0, 0.35, "toe bump prominence"),
                p("muscle", 0.0, 1.0, 0.4, "fullness of the thigh or shoulder muscle"),
                p("nails", 0.0, 1.0, 0.0, "size of the dark nails at the front of the toes, 0 for none"),
                p("at_u", 0.0, 1.0, 0.0, "attachment along the spine: 0 hip, 1 chest"),
                p("at_side", 0.0, 1.3, 0.62, "lateral attachment (fraction of half width)"),
                p("at_drop", -0.5, 1.2, 0.35, "attachment below the spine (fraction of half height)"),
                p("stance_side", -0.6, 0.8, 0.05, "extra lateral foot offset (fraction of half width)"),
                p("stance_fore", -0.8, 0.8, 0.0, "foot offset forward of the hip joint (fraction of leg length)"),
                p("knee", -1.0, 1.0, 1.0, "knee bend direction: +1 forward, -1 backward"),
                p("blend", 0.005, 0.2, 0.03, "smooth blend radius (m)"),
            ];
            S
        }
        PartKind::Arm => {
            const S: &[ParamSpec] = &[
                p("upper", 0.01, 0.4, 0.055, "upper arm length (m)"),
                p("lower", 0.01, 0.4, 0.055, "forearm length (m)"),
                p("hand", 0.005, 0.12, 0.022, "hand radius (m)"),
                p("thickness", 0.005, 0.15, 0.022, "upper arm radius (m)"),
                p("taper", 0.3, 1.2, 0.8, "wrist radius ratio"),
                p("at_u", 0.0, 1.0, 0.92, "attachment along the spine: 0 hip, 1 chest"),
                p("at_side", 0.0, 1.3, 0.9, "lateral attachment (fraction of half width)"),
                p("at_drop", -0.8, 1.0, -0.1, "attachment below the spine (fraction of half height)"),
                p("hang_deg", 0.0, 100.0, 22.0, "outward angle from straight down"),
                p("fore_deg", -60.0, 90.0, 12.0, "forward swing of the resting arm"),
                p("elbow_deg", 0.0, 120.0, 28.0, "resting elbow bend"),
                p("blend", 0.005, 0.2, 0.025, "smooth blend radius (m)"),
            ];
            S
        }
        PartKind::Tail => {
            const S: &[ParamSpec] = &[
                p("length", 0.01, 0.8, 0.16, "tail length (m)"),
                p("base", 0.005, 0.2, 0.032, "radius at the base (m)"),
                p("tip", 0.003, 0.2, 0.016, "radius at the tip (m)"),
                p("lift_deg", -60.0, 110.0, 38.0, "angle of the tail base above horizontal-backward"),
                p("curl_deg", -120.0, 200.0, 35.0, "total upward curl along the tail"),
                p("tuft", 0.0, 0.12, 0.0, "tuft radius at the tip (m), 0 for none"),
                p("at_drop", -1.0, 1.0, -0.25, "attachment below the spine (fraction of half height)"),
                p("blend", 0.005, 0.2, 0.03, "smooth blend radius (m)"),
            ];
            S
        }
        PartKind::Horn => {
            const S: &[ParamSpec] = &[
                p("length", 0.005, 0.3, 0.04, "horn length (m)"),
                p("radius", 0.003, 0.08, 0.012, "base radius (m)"),
                p("side", 0.0, 1.0, 0.3, "lateral attachment (fraction of half width)"),
                p("up", -0.3, 1.0, 0.9, "vertical attachment (fraction of half height)"),
                p("back", -1.0, 1.0, 0.0, "attachment behind the head centre (fraction of half depth)"),
                p("splay_deg", -30.0, 120.0, 12.0, "outward tilt from vertical"),
                p("back_deg", -60.0, 90.0, 20.0, "backward tilt"),
            ];
            S
        }
        PartKind::Tuft => {
            const S: &[ParamSpec] = &[
                p("at_x", -1.5, 1.5, 0.0, "lateral anchor in the parent frame (fraction of half width)"),
                p("at_y", -1.5, 1.5, 0.0, "vertical anchor in the parent frame (fraction of half height)"),
                p("at_z", -1.5, 1.5, 0.0, "fore-aft anchor in the parent frame (fraction of half depth)"),
                p("rx", 0.003, 0.3, 0.03, "lateral radius (m)"),
                p("ry", 0.003, 0.3, 0.03, "vertical radius (m)"),
                p("rz", 0.003, 0.3, 0.03, "fore-aft radius (m)"),
                p("blend", 0.002, 0.2, 0.03, "smooth blend radius (m)"),
            ];
            S
        }
    }
}

// ---------------------------------------------------------------- materials

/// Colours are sRGB in [0, 1] as authored; consumers convert to linear.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Materials {
    pub surfaces: BTreeMap<String, SurfaceMaterial>,
    #[serde(default)]
    pub layers: Vec<PaintLayer>,
    #[serde(default)]
    pub eye: EyeMaterial,
    #[serde(default = "default_nose")]
    pub nose_color: [f32; 3],
    #[serde(default)]
    pub decals: Vec<DecalDef>,
    /// Artistic render style of the creature in the lit view: `plush`, `toon` or `painterly`
    /// draw the coat as one sculpted surface instead of strands. Absent: strand fur.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

/// The artistic render styles a creature may name in `materials.style`.
pub const RENDER_STYLES: [&str; 3] = ["plush", "toon", "painterly"];

fn default_nose() -> [f32; 3] {
    [0.09, 0.07, 0.08]
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceMaterial {
    pub color: [f32; 3],
    #[serde(default = "default_rough")]
    pub roughness: f32,
}

fn default_rough() -> f32 {
    0.75
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EyeMaterial {
    pub sclera: [f32; 3],
    pub iris: [f32; 3],
    pub pupil: [f32; 3],
}

impl Default for EyeMaterial {
    fn default() -> Self {
        Self { sclera: [0.97, 0.96, 0.94], iris: [0.25, 0.42, 0.3], pupil: [0.03, 0.03, 0.04] }
    }
}

/// A procedural colour layer applied over the base surface colour, in list order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaintLayer {
    pub id: String,
    pub kind: PaintKind,
    pub color: [f32; 3],
    #[serde(default = "one")]
    pub amount: f32,
    /// Part ids (definition ids, not mirrored instance names) the layer applies to;
    /// empty means every part.
    #[serde(default)]
    pub parts: Vec<String>,
}

fn one() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PaintKind {
    /// Lighter underside: weight grows where the surface faces down.
    Underside { softness: f32 },
    /// Towards the far end of a limb, tail or ear, beyond `start` in [0, 1].
    Distal { start: f32, softness: f32 },
    /// Noise blotches in rest space.
    Spots { scale: f32, threshold: f32, seed: u32 },
    /// A soft ball around a point given in the frame of `anchor` (normalized
    /// coordinates), with `radius` in metres.
    Mask { anchor: String, at: [f32; 3], radius: f32, softness: f32 },
    /// Bands along the part axis.
    Bands { count: f32, width: f32 },
    /// The side of a part facing the creature's front (inner ear).
    Front { softness: f32 },
}

/// A crisp painted stroke evaluated per pixel in rest space (mouth line, brow, marks).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecalDef {
    pub id: String,
    /// Part instance whose frame the points are given in (normalized by its radii).
    pub anchor: String,
    pub a: [f32; 3],
    pub b: [f32; 3],
    /// Stroke radius in metres.
    pub radius: f32,
    pub color: [f32; 3],
}

// ---------------------------------------------------------------- personality

/// Persistent traits in [0, 1]. They never change at runtime; internal state does.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Personality {
    pub curiosity: f32,
    pub caution: f32,
    pub sociability: f32,
    pub energy: f32,
    pub confidence: f32,
    pub excitability: f32,
}

pub const TRAIT_NAMES: [&str; 6] = ["curiosity", "caution", "sociability", "energy", "confidence", "excitability"];

impl Personality {
    pub fn get(&self, name: &str) -> Option<f32> {
        Some(match name {
            "curiosity" => self.curiosity,
            "caution" => self.caution,
            "sociability" => self.sociability,
            "energy" => self.energy,
            "confidence" => self.confidence,
            "excitability" => self.excitability,
            _ => return None,
        })
    }
    pub fn set(&mut self, name: &str, v: f32) -> Result<(), CoreError> {
        if !(0.0..=1.0).contains(&v) {
            return Err(CoreError::OutOfBounds { name: format!("personality.{name}"), value: v, min: 0.0, max: 1.0 });
        }
        let slot = match name {
            "curiosity" => &mut self.curiosity,
            "caution" => &mut self.caution,
            "sociability" => &mut self.sociability,
            "energy" => &mut self.energy,
            "confidence" => &mut self.confidence,
            "excitability" => &mut self.excitability,
            _ => return Err(CoreError::UnknownParam(format!("personality.{name}"))),
        };
        *slot = v;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PerceptionDef {
    /// Total horizontal field of view in degrees.
    pub fov_deg: f32,
    /// Farthest distance at which anything is seen (m).
    pub view_range: f32,
    /// Distance at which a sound of loudness 1 is just audible (m).
    pub hearing_range: f32,
    /// Radius within which things are sensed regardless of direction (m).
    pub near_sense: f32,
    /// How long an unobserved thing is remembered (s).
    pub memory_span: f32,
}

impl Default for PerceptionDef {
    fn default() -> Self {
        Self { fov_deg: 210.0, view_range: 4.0, hearing_range: 6.0, near_sense: 0.3, memory_span: 20.0 }
    }
}

// ---------------------------------------------------------------- behaviour and motor

/// The high-level intentions the motor system knows how to carry out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentKind {
    /// Stay put, relaxed; attention drifts.
    Idle,
    /// Stay put and attend to the focus.
    Observe,
    /// Walk towards the focus, stopping at `standoff`.
    Approach,
    /// Close-range inspection: lean in, sniff.
    Investigate,
    /// Back away from the focus while watching it.
    Retreat,
    /// Turn and move away fast.
    Flee,
    /// Settle and recover energy.
    Rest,
    /// Amble to a self-chosen nearby spot.
    Wander,
    /// Crouch, leap and turn a full backward somersault on the spot.
    Backflip,
    /// Move along a heading or to a point at a steady pace. Set by a drive (see `directive`),
    /// never selected by a policy.
    Travel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IntentDef {
    pub id: String,
    pub kind: IntentKind,
    /// Utility expression; the highest utility wins (with hysteresis).
    pub utility: Arg,
    /// Named motor parameters for this intent (`speed`, `standoff`, `crouch`, ...).
    #[serde(default)]
    pub params: BTreeMap<String, Arg>,
}

/// A behaviour policy: a typed expression graph plus the intents that read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BehaviorDef {
    #[serde(default)]
    pub graph: GraphDoc,
    pub intents: Vec<IntentDef>,
    /// Utility bonus given to the currently active intent.
    #[serde(default = "default_hysteresis")]
    pub hysteresis: f32,
    /// Minimum time an intent stays active unless something exceeds it by `urgent_margin`.
    #[serde(default = "default_commit")]
    pub min_commit: f32,
    #[serde(default = "default_urgent")]
    pub urgent_margin: f32,
}

fn default_hysteresis() -> f32 {
    0.08
}
fn default_commit() -> f32 {
    0.8
}
fn default_urgent() -> f32 {
    0.35
}

/// How much of a creature's motion comes from simulating its body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Physicality {
    /// The kinematic motor poses the body exactly (including authored feats such as the
    /// backflip); a secondary-motion layer adds spring lag, bounce and droop to soft parts
    /// (ears, tail, cheeks). The default.
    #[default]
    Animated,
    /// Reserved for the motor-driven body with physical assistance (WG-4791). Until that lands
    /// it behaves exactly like [`Physicality::Realistic`].
    Assisted,
    /// The creature is a physical body (docs/physics.md): the motor's pose is only the target
    /// its muscles track.
    Realistic,
}

impl Physicality {
    /// True when thrum-sim runs the physical body (`Assisted` is treated as `Realistic` for now).
    pub fn runs_physical_body(self) -> bool {
        !matches!(self, Physicality::Animated)
    }

    pub fn name(self) -> &'static str {
        match self {
            Physicality::Animated => "animated",
            Physicality::Assisted => "assisted",
            Physicality::Realistic => "realistic",
        }
    }
}

/// Tuning of the secondary-motion solver (soft parts as damped springs about their joints):
/// natural frequency in Hz and damping ratio per kind of soft part.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecondaryDef {
    pub ear_hz: f32,
    pub ear_zeta: f32,
    pub tail_hz: f32,
    pub tail_zeta: f32,
    pub cheek_hz: f32,
    pub cheek_zeta: f32,
}

impl Default for SecondaryDef {
    fn default() -> Self {
        Self { ear_hz: 3.0, ear_zeta: 0.35, tail_hz: 3.0, tail_zeta: 0.5, cheek_hz: 6.0, cheek_zeta: 0.5 }
    }
}

impl SecondaryDef {
    /// Every value finite and in a range the integrator is stable for.
    pub fn validate(&self) -> Result<(), String> {
        for (name, hz, zeta) in [("ear", self.ear_hz, self.ear_zeta), ("tail", self.tail_hz, self.tail_zeta), ("cheek", self.cheek_hz, self.cheek_zeta)] {
            if !(hz.is_finite() && (0.2..=12.0).contains(&hz)) {
                return Err(format!("secondary.{name}_hz must be within 0.2..=12 Hz, got {hz}"));
            }
            if !(zeta.is_finite() && (0.0..=2.0).contains(&zeta)) {
                return Err(format!("secondary.{name}_zeta must be within 0..=2, got {zeta}"));
            }
        }
        Ok(())
    }
}

/// Motor-control tuning: fixed parameter overrides plus a graph whose outputs replace
/// named parameters every tick (for example making stride depend on arousal).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "MotorDefWire")]
pub struct MotorDef {
    #[serde(default)]
    pub params: BTreeMap<String, f32>,
    #[serde(default)]
    pub graph: GraphDoc,
    /// How the body is simulated (docs/physics.md). `Animated` (the default, omitted from the
    /// JSON) is the kinematic motor plus secondary motion; `Realistic` simulates the creature as
    /// a physical body whose muscles track the motor's pose.
    #[serde(default, skip_serializing_if = "is_animated")]
    pub physicality: Physicality,
    /// Spring tuning of the soft parts in animated mode; omitted from the JSON when default.
    #[serde(default, skip_serializing_if = "is_default_secondary")]
    pub secondary: SecondaryDef,
}

/// What a motor definition looks like on disk, including the retired `physics: true` flag
/// (loaded as `Realistic` when no `physicality` is given).
#[derive(Deserialize)]
struct MotorDefWire {
    #[serde(default)]
    params: BTreeMap<String, f32>,
    #[serde(default)]
    graph: GraphDoc,
    #[serde(default)]
    physicality: Option<Physicality>,
    #[serde(default)]
    physics: bool,
    #[serde(default)]
    secondary: SecondaryDef,
}

impl From<MotorDefWire> for MotorDef {
    fn from(w: MotorDefWire) -> Self {
        let physicality = w.physicality.unwrap_or(if w.physics { Physicality::Realistic } else { Physicality::Animated });
        MotorDef { params: w.params, graph: w.graph, physicality, secondary: w.secondary }
    }
}

fn is_animated(p: &Physicality) -> bool {
    *p == Physicality::Animated
}

fn is_default_secondary(s: &SecondaryDef) -> bool {
    *s == SecondaryDef::default()
}

// ---------------------------------------------------------------- parameter addressing

/// One addressable parameter with its current value and bounds.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ParamInfo {
    pub path: String,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub explicit: bool,
    pub doc: String,
}

impl CreatureDef {
    pub fn part(&self, id: &str) -> Option<&PartDef> {
        self.morphology.parts.iter().find(|p| p.id == id)
    }

    /// Every morphology parameter of every part, with bounds.
    pub fn morph_params(&self) -> Vec<ParamInfo> {
        let mut out = Vec::new();
        for part in &self.morphology.parts {
            for s in param_specs(part.kind) {
                out.push(ParamInfo {
                    path: format!("{}.{}", part.id, s.name),
                    value: part.get(s.name),
                    min: s.min,
                    max: s.max,
                    default: s.default,
                    explicit: part.params.contains_key(s.name),
                    doc: s.doc.to_string(),
                });
            }
        }
        out
    }

    fn split(path: &str) -> Result<(&str, &str), CoreError> {
        path.rsplit_once('.').ok_or_else(|| CoreError::UnknownParam(path.to_string()))
    }

    /// Read a parameter by path: `<part>.<param>`, `personality.<trait>`.
    pub fn get_param(&self, path: &str) -> Result<f32, CoreError> {
        let (head, name) = Self::split(path)?;
        if head == "personality" {
            return self.personality.get(name).ok_or_else(|| CoreError::UnknownParam(path.to_string()));
        }
        let part = self.part(head).ok_or_else(|| CoreError::UnknownPart(head.to_string()))?;
        if !param_specs(part.kind).iter().any(|s| s.name == name) {
            return Err(CoreError::UnknownParam(path.to_string()));
        }
        Ok(part.get(name))
    }

    /// Set a parameter by path, enforcing its bounds. Returns the previous value.
    pub fn set_param(&mut self, path: &str, value: f32) -> Result<f32, CoreError> {
        if !value.is_finite() {
            return Err(CoreError::Invalid(format!("{path}: value is not finite")));
        }
        let (head, name) = Self::split(path)?;
        if head == "personality" {
            let old = self.personality.get(name).ok_or_else(|| CoreError::UnknownParam(path.to_string()))?;
            self.personality.set(name, value)?;
            return Ok(old);
        }
        let part = self.morphology.parts.iter_mut().find(|p| p.id == head).ok_or_else(|| CoreError::UnknownPart(head.to_string()))?;
        let spec = param_specs(part.kind).iter().find(|s| s.name == name).ok_or_else(|| CoreError::UnknownParam(path.to_string()))?;
        if value < spec.min || value > spec.max {
            return Err(CoreError::OutOfBounds { name: path.to_string(), value, min: spec.min, max: spec.max });
        }
        let old = part.get(name);
        part.params.insert(name.to_string(), value);
        Ok(old)
    }

    /// Structural validation: ids, parents, parameter names and bounds, personality
    /// range. Geometric constraints are checked when the blueprint is resolved.
    pub fn validate(&self) -> Result<(), Vec<CoreError>> {
        let mut errs = Vec::new();
        if self.id.is_empty() {
            errs.push(CoreError::Invalid("creature id is empty".into()));
        }
        // A generated creature takes its anatomy from the generator, so parts are not checked.
        let generated = self.generator.is_some();
        let parts: &[PartDef] = if generated { &[] } else { &self.morphology.parts };
        let mut seen = std::collections::BTreeSet::new();
        for part in parts {
            if !seen.insert(part.id.as_str()) {
                errs.push(CoreError::Invalid(format!("duplicate part id `{}`", part.id)));
            }
            if part.id.contains('.') || part.id.is_empty() || part.id == "personality" {
                errs.push(CoreError::Invalid(format!("part id `{}` must be non-empty, without dots", part.id)));
            }
            let specs = param_specs(part.kind);
            for (k, v) in &part.params {
                match specs.iter().find(|s| s.name == k) {
                    None => errs.push(CoreError::UnknownParam(format!("{}.{}", part.id, k))),
                    Some(s) if !v.is_finite() || *v < s.min || *v > s.max => {
                        errs.push(CoreError::OutOfBounds { name: format!("{}.{}", part.id, k), value: *v, min: s.min, max: s.max })
                    }
                    _ => {}
                }
            }
            match (&part.parent, part.kind) {
                (None, PartKind::Torso) => {}
                (None, _) => errs.push(CoreError::Invalid(format!("part `{}` needs a parent", part.id))),
                (Some(parent), _) => match self.part(parent) {
                    None => errs.push(CoreError::UnknownPart(parent.clone())),
                    Some(pp) => {
                        let ok = match part.kind {
                            PartKind::Torso => false,
                            PartKind::Neck | PartKind::Leg | PartKind::Arm | PartKind::Tail => pp.kind == PartKind::Torso,
                            PartKind::Head => matches!(pp.kind, PartKind::Neck | PartKind::Torso),
                            PartKind::Snout | PartKind::Eye | PartKind::Ear | PartKind::Horn => pp.kind == PartKind::Head,
                            PartKind::Jaw => pp.kind == PartKind::Snout,
                            PartKind::Tuft => matches!(pp.kind, PartKind::Torso | PartKind::Head),
                        };
                        if !ok {
                            errs.push(CoreError::Invalid(format!("part `{}` ({:?}) cannot attach to `{}` ({:?})", part.id, part.kind, pp.id, pp.kind)));
                        }
                        if pp.mirror && !part.mirror {
                            errs.push(CoreError::Invalid(format!("part `{}` attaches to mirrored `{}` and must be mirrored too", part.id, pp.id)));
                        }
                    }
                },
            }
        }
        if !generated {
            let torsos = parts.iter().filter(|p| p.kind == PartKind::Torso).count();
            if torsos != 1 {
                errs.push(CoreError::Invalid(format!("exactly one torso is required, found {torsos}")));
            }
        }
        if !(0.002..=0.03).contains(&self.morphology.cell_size) {
            errs.push(CoreError::Invalid("morphology.cell_size must be within [0.002, 0.03]".into()));
        }
        for name in TRAIT_NAMES {
            let v = self.personality.get(name).unwrap_or(0.0);
            if !(0.0..=1.0).contains(&v) {
                errs.push(CoreError::OutOfBounds { name: format!("personality.{name}"), value: v, min: 0.0, max: 1.0 });
            }
        }
        for (name, s) in &self.materials.surfaces {
            if s.color.iter().any(|c| !(0.0..=1.0).contains(c)) {
                errs.push(CoreError::Invalid(format!("material `{name}` colour outside [0, 1]")));
            }
        }
        for part in parts {
            if let Some(m) = &part.material {
                if !self.materials.surfaces.contains_key(m) {
                    errs.push(CoreError::Invalid(format!("part `{}` uses unknown material `{m}`", part.id)));
                }
            }
        }
        if !self.materials.surfaces.contains_key("body") {
            errs.push(CoreError::Invalid("materials.surfaces must define `body`".into()));
        }
        if self.behavior.intents.is_empty() {
            errs.push(CoreError::Invalid("behavior.intents is empty".into()));
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }

    /// Hash of only the fields that determine the surface geometry and rig.
    pub fn shape_hash(&self) -> u64 {
        crate::hash::hash_json(&self.morphology)
    }
    pub fn material_hash(&self) -> u64 {
        crate::hash::hash_json(&self.materials)
    }
}
