//! The deform document and spec types (`docs/deformation.md` sections 1, 2, 4, 5 and 6).
//!
//! Serialisation convention: every data-carrying enum is internally tagged with `kind` in
//! snake_case with one struct per variant, enums without data are snake_case strings, there is no
//! `flatten`, every struct denies unknown fields, and optional fields that are `None` (and empty
//! notes) are omitted on output.

use crate::revise::DeformOp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{RevisionLog, Side, Tissue};

/// Schema string of a deform document.
pub const DEFORM_SCHEMA: &str = "ontogen.deform/1";

fn yes() -> bool {
    true
}
fn half() -> f32 {
    0.5
}
fn eight() -> u32 {
    8
}
fn two() -> u32 {
    2
}
fn deg120() -> f32 {
    120.0
}
fn dev_default() -> f32 {
    0.04
}
fn targets_default() -> u32 {
    64
}
fn active_default() -> u32 {
    16
}

/// A base spec and its revision log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeformDocument {
    pub schema: String,
    pub base: DeformSpec,
    #[serde(default)]
    pub log: RevisionLog<DeformOp>,
}

impl DeformDocument {
    /// A document with no revisions.
    pub fn new(base: DeformSpec) -> DeformDocument {
        DeformDocument { schema: DEFORM_SCHEMA.to_string(), base, log: RevisionLog::default() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeformSpec {
    /// A slug.
    pub id: String,
    pub name: String,
    /// Order is semantic: within a stage the last element selecting a vertex gives its strength.
    #[serde(default)]
    pub elements: Vec<Element>,
    #[serde(default)]
    pub binding: DeformBinding,
    #[serde(default)]
    pub budget: Budget,
}

impl DeformSpec {
    /// An empty spec.
    pub fn empty(id: &str) -> DeformSpec {
        DeformSpec { id: id.to_string(), name: id.to_string(), elements: Vec::new(), binding: DeformBinding::default(), budget: Budget::default() }
    }
    pub fn element(&self, id: &str) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }
}

/// The articulation signature the spec was authored against, if any.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeformBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    #[serde(default = "targets_default")]
    pub max_targets: u32,
    /// At least 1.
    #[serde(default = "active_default")]
    pub max_active: u32,
    /// Total delta vertices over all targets; 0 means no limit.
    #[serde(default)]
    pub max_delta_vertices: u32,
}

impl Default for Budget {
    fn default() -> Self {
        Budget { max_targets: 64, max_active: 16, max_delta_vertices: 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Element {
    /// `[a-z][a-z0-9_.-]*`, unique in the spec.
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    pub select: Selector,
    pub spec: ElementSpec,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ElementSpec {
    Blend(BlendSpec),
    Relax(RelaxSpec),
    Volume(VolumeSpec),
    Preserve(PreserveSpec),
    Skin(SkinSpec),
    Helper(HelperElement),
    Corrective(CorrectiveSpec),
}

impl ElementSpec {
    /// The `kind` tag.
    pub fn kind(&self) -> &'static str {
        match self {
            ElementSpec::Blend(_) => "blend",
            ElementSpec::Relax(_) => "relax",
            ElementSpec::Volume(_) => "volume",
            ElementSpec::Preserve(_) => "preserve",
            ElementSpec::Skin(_) => "skin",
            ElementSpec::Helper(_) => "helper",
            ElementSpec::Corrective(_) => "corrective",
        }
    }
}

/// `0` linear .. `1` dual quaternion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendSpec {
    pub factor: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelaxSpec {
    #[serde(default = "half")]
    pub strength: f32,
    #[serde(default = "eight")]
    pub iterations: u32,
    #[serde(default = "half")]
    pub lambda: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bulge: Option<Bulge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross_scale: Option<CrossScale>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bulge {
    /// `0..1`.
    pub strength: f32,
    #[serde(default = "deg120")]
    pub max_angle_deg: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossScale {
    pub strength: f32,
    /// Stretch and squash channels (`body:squash`, `tail:stretch`).
    #[serde(default)]
    pub channels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreserveSpec {
    pub strength: f32,
    #[serde(default)]
    pub allow_scale: bool,
    #[serde(default = "dev_default")]
    pub max_deviation: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkinSpec {
    /// `0..1`, Laplacian smoothing strength of the weights inside the selection.
    #[serde(default)]
    pub smooth: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bias: Option<WeightBias>,
    /// `1..=4`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_influences: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeightBias {
    pub from_bone: String,
    pub to_bone: String,
    /// `-1..1`.
    pub shift: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperElement {
    pub helper: HelperSpec,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HelperSpec {
    Twist(TwistHelper),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TwistHelper {
    pub bone: String,
    /// `1..=4`.
    pub count: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CorrectiveSpec {
    pub driver: Driver,
    pub recipe: Recipe,
    #[serde(default = "yes")]
    pub mergeable: bool,
}

// ------------------------------------------------------------------ selectors

/// Surface named by meaning: a vertex is selected when any `include` atom holds and no
/// `exclude` atom holds.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selector {
    #[serde(default)]
    pub include: Vec<Atom>,
    #[serde(default)]
    pub exclude: Vec<Atom>,
    /// Reference lengths, `0..=1`.
    #[serde(default)]
    pub feather: f32,
}

/// All set fields must hold.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Atom {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub along: Option<Along>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tissue: Option<Tissue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl Atom {
    pub fn is_empty(&self) -> bool {
        self.node.is_none()
            && self.t.is_none()
            && self.along.is_none()
            && self.side.is_none()
            && self.part.is_none()
            && self.zone.is_none()
            && self.tissue.is_none()
            && self.group.is_none()
    }
}

/// Signed distance along a chain from the named bone's start, in reference lengths.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Along {
    pub bone: String,
    pub from_len: f32,
    pub to_len: f32,
}

// ------------------------------------------------------------------ drivers

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Driver {
    Always(AlwaysDriver),
    JointCone(JointConeDriver),
    Rbf(RbfDriver),
    Channel(ChannelDriver),
    All(AllDriver),
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlwaysDriver {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointConeDriver {
    pub bone: String,
    /// Intrinsic XYZ degrees of the relative rotation at the centre.
    pub center_deg: [f32; 3],
    pub radius_deg: f32,
    #[serde(default)]
    pub kernel: Kernel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RbfDriver {
    pub bones: Vec<String>,
    pub centers: Vec<RbfCenter>,
    pub sigma_deg: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RbfCenter {
    /// Per bone, intrinsic XYZ degrees.
    pub rotations_deg: Vec<[f32; 3]>,
    pub value: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelDriver {
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f32>,
    pub to: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllDriver {
    pub of: Vec<Driver>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kernel {
    #[default]
    Cosine,
    Linear,
}

// ------------------------------------------------------------------ recipes

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Recipe {
    Fit(FitRecipe),
    Sculpt(SculptRecipe),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FitRecipe {
    #[serde(default)]
    pub samples: Vec<Sample>,
    #[serde(default = "two")]
    pub sweeps: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SculptRecipe {
    pub ops: Vec<SculptOp>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Sample {
    Pose(PoseSample),
    State(StateSample),
}

/// A generated pose-set name (section 10).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseSample {
    pub name: String,
}

/// Channel values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateSample {
    pub values: BTreeMap<String, f32>,
}

// ------------------------------------------------------------------ sculpt

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SculptOp {
    /// Unique within the element.
    pub id: String,
    pub kind: SculptKind,
    /// Restricts the vertices the operation may move.
    pub region: Selector,
    pub at: SurfacePoint,
    /// Reference lengths, positive.
    pub radius: f32,
    #[serde(default)]
    pub falloff: Falloff,
    /// Inflate, deflate, pull: reference lengths; smooth: `0..1`.
    pub amount: f32,
    /// Pull only.
    #[serde(default = "Direction::normal")]
    pub direction: Direction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SculptKind {
    Inflate,
    Deflate,
    Smooth,
    Pull,
}

/// Along the chain and around its axis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfacePoint {
    pub t: f32,
    pub angle_deg: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Falloff {
    #[default]
    Smooth,
    Linear,
    Gaussian,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Direction {
    Normal(NormalDirection),
    Named(NamedDirection),
    Vector(VectorDirection),
}

impl Direction {
    pub fn normal() -> Direction {
        Direction::Normal(NormalDirection {})
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalDirection {}

/// `up`, `down`, `forward`, `back`, `left`, `right`, `along_chain`, `against_chain`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedDirection {
    pub name: String,
}

/// In the frame of the dominant bone of the centre vertex.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VectorDirection {
    pub v: [f32; 3],
}

/// The named directions sculpt `pull` accepts.
pub const NAMED_DIRECTIONS: [&str; 8] = ["up", "down", "forward", "back", "left", "right", "along_chain", "against_chain"];
