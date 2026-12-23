//! Compiled anatomical graph: the single coordinate system from which the
//! mesh, the rig, the materials and the animation are all derived.
//!
//! Conventions (shared by every crate):
//! * right-handed, **+Y up**, creature faces **+Z**, **+X is the creature's left**;
//! * units are metres; the ground plane is `y = 0` and feet rest on it in bind pose;
//! * the bind pose is a neutral standing pose.

use crate::species::StructureKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const ANATOMY_SCHEMA: &str = "ontogen.anatomy/2";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Center,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeCategory {
    /// Torso, neck, head.
    Core,
    /// Load-bearing or manipulating limbs.
    Limb,
    /// Tails, fins.
    Appendage,
    /// Ears.
    Sensory,
    /// Horns and similar rigid ornaments.
    Ornament,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JointKind {
    /// Three rotational degrees of freedom.
    Ball,
    /// One rotational degree of freedom about the bone's local X axis.
    Hinge,
    /// Does not articulate (rigid structures such as horns).
    Fixed,
}

/// Kind of tissue a volume is made of. Controls edge quality in the surface, skinning
/// rigidity and material response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tissue {
    /// Skin over unspecified soft tissue.
    #[default]
    Soft,
    Muscle,
    Fat,
    Bone,
    /// Horn, claw, hoof, beak.
    Keratin,
    /// Foot and nose pads.
    Pad,
    /// Ears and similar thin flexible structures.
    Cartilage,
    /// Webbing, fins.
    Membrane,
    Eye,
    /// Coat sculpted as volume: a ruff, a plume, feathering, a tuft. Hair and the air between,
    /// so a tenth of the density of flesh; it shades like the skin it grows from.
    Fur,
}

impl Tissue {
    pub const ALL: [Tissue; 10] =
        [Tissue::Soft, Tissue::Muscle, Tissue::Fat, Tissue::Bone, Tissue::Keratin, Tissue::Pad, Tissue::Cartilage, Tissue::Membrane, Tissue::Eye, Tissue::Fur];
    pub fn index(self) -> u8 {
        Tissue::ALL.iter().position(|t| *t == self).unwrap_or(0) as u8
    }
    pub fn from_index(i: u8) -> Tissue {
        Tissue::ALL.get(i as usize).copied().unwrap_or_default()
    }
    /// True for tissues that keep crisp edges and follow a single bone.
    pub fn is_hard(self) -> bool {
        matches!(self, Tissue::Bone | Tissue::Keratin | Tissue::Eye)
    }
}

/// Shape of a segment cross-section beyond its two radii (docs/organism.md, section 3.1).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SectionShape {
    /// Multiplier of the half-height above the bone axis (local +Z).
    pub dorsal: f32,
    /// Multiplier of the half-height below the bone axis (local -Z).
    pub ventral: f32,
    /// `0` ellipse to `1` nearly rectangular.
    pub square: f32,
    /// `0..1` narrowing of the width toward the dorsal edge.
    pub pinch_top: f32,
    /// `0..1` narrowing of the width toward the ventral edge.
    pub pinch_bottom: f32,
}

impl Default for SectionShape {
    fn default() -> Self {
        SectionShape { dorsal: 1.0, ventral: 1.0, square: 0.0, pinch_top: 0.0, pinch_bottom: 0.0 }
    }
}

/// Second binding of a mass that spans a joint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MassBinding {
    /// Node id of the node owning the other bone.
    pub node: String,
    /// Segment index within that node.
    pub segment: u32,
    /// Share of the mass that follows this second bone, `0..1`.
    pub weight: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    Eyeball,
    /// Upper lid: a spherical shell segment hinged about the part axis X.
    EyelidUpper,
    EyelidLower,
    Claw,
    Hoof,
    Tooth,
    /// A profile swept along `path` with cross-sections `sections` (ears, horns, crests, plumes).
    Loft,
    /// A tapered fur clump strip along `path`, skinned like the surface beneath its root.
    Clump,
    /// A foot built as a small fixed-topology cage (toes, hoof wall, coronet).
    FootCage,
}

/// A small crisp structure tessellated analytically and skinned rigidly to one bone
/// (docs/organism.md, section 3.4). Parts are separate connected components by design.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// Unique within the node, e.g. `ball`, `claw.2`.
    pub name: String,
    pub kind: PartKind,
    /// Index of the segment of the node that the part moves with.
    pub segment: u32,
    pub center: [f32; 3],
    /// Orthonormal model-space axes: X (hinge / lateral), Y (forward / growth direction), Z (up).
    pub axes: [[f32; 3]; 3],
    /// Semi-extents along the axes.
    pub size: [f32; 3],
    pub tissue: Tissue,
    /// Material zone tag (`eye`, `eyelid`, `claw`, `hoof`).
    pub zone: String,
    /// Kind-specific parameters. Eyeball: `[iris radius 0..1, pupil radius 0..1, 0, 0]`.
    /// Eyelid: `[rest closure 0..1, coverage angle in radians, 0, 0]`. Claw: `[curve in radians, 0, 0, 0]`.
    #[serde(default)]
    pub params: [f32; 4],
    /// Design id selecting the authored profile family (`leaf`, `blade`, `lyre`, `spiral`, ...).
    #[serde(default)]
    pub design: String,
    /// Control points of the sweep path in model space (lofts and clumps).
    #[serde(default)]
    pub path: Vec<[f32; 3]>,
    /// Cross-section half-extents `[x, z]` at each path point.
    #[serde(default)]
    pub sections: Vec<[f32; 2]>,
    /// Profile values of a loft beyond `params`, by profile family (empty: the family's own).
    /// Pendant ear: `[fullness, arch, root flare]` (`thrum-gen-mesh::loft`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profile: Vec<f32>,
}

/// Named anatomical point that other structures, materials and animation refer to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Landmark {
    pub position: [f32; 3],
    /// Node the landmark belongs to.
    pub node: String,
    /// Segment index it moves with.
    pub segment: u32,
}

/// The solved design of an individual: which archetype it follows and the ratios, gesture and
/// part designs that were solved for (docs/organism.md, section 12).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Design {
    /// Archetype id.
    pub archetype: String,
    /// Line of action in side view: four cubic Bezier control points in model space (x = 0).
    pub gesture: [[f32; 3]; 4],
    /// Solved ratios by name (`heads_tall`, `leg_clearance`, `neck_trunk`, `hind_fore`, ...).
    pub ratios: BTreeMap<String, f32>,
    /// Signature feature emphasised for this individual (`ears`, `crest`, `tail_plume`, `horns`, `ruff`).
    pub motif: String,
    /// Design id per part kind (`ear`, `horn`, `tail`, `muzzle`, `foot`, `crest`).
    pub designs: BTreeMap<String, String>,
}

/// A designed cross-section of the body at one station (docs/organism.md, section 13).
///
/// The section lies in the plane through `center` perpendicular to `tangent`; `up` is the
/// section's up direction and `side = tangent x up` its width direction. The outline is two
/// superellipse halves: above the centre `|x/w_top|^r_top + |y/top|^r_top = 1`, below it with
/// `bottom`, `w_bottom`, `r_bottom`, where `w_top = half_width * taper_top` at the very top edge
/// blending to `half_width` at the centre line (and likewise below).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FormSection {
    pub center: [f32; 3],
    /// Unit direction of the body line here: toward the head along trunk and neck, toward the tip
    /// along limbs and the tail.
    pub tangent: [f32; 3],
    /// Unit up of the section, perpendicular to `tangent` (dorsal for the trunk, anterior for
    /// the limbs).
    pub up: [f32; 3],
    /// Half-width at the centre line.
    pub half_width: f32,
    /// Extent above and below the centre along `up`.
    pub top: f32,
    pub bottom: f32,
    /// Superellipse exponents of the upper and lower halves: 2 is an ellipse, larger is boxier
    /// (flat planes with turned corners), below 2 is a keel or ridge.
    pub round_top: f32,
    pub round_bottom: f32,
    /// Width at the top and at the bottom edge as a fraction of `half_width` (a narrow back, a
    /// broad belly, a keel).
    pub taper_top: f32,
    pub taper_bottom: f32,
    /// `0..1`: how sharply the side plane turns into the top and bottom planes (0 soft, 1 a
    /// clear plane break that subdivision keeps as a semi-sharp crease).
    pub plane: f32,
}

/// One branch of the designed body: the trunk with neck, a limb, or the tail.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FormChain {
    /// `trunk`, `leg.front.left`, `arm.left`, `tail`, ...
    pub id: String,
    /// Anatomy nodes this chain covers, root first (for regions, zones and skinning).
    pub nodes: Vec<String>,
    /// Sections from root to tip, at least four.
    pub sections: Vec<FormSection>,
    /// The chain this one branches from (`None` for the trunk).
    #[serde(default)]
    pub parent: Option<String>,
    /// Arc parameter `0..1` along the parent where this chain leaves it.
    #[serde(default)]
    pub joins_at: f32,
    /// Named stations, by section index (`shoulder`, `elbow`, `wrist`, `hip`, `knee`, `hock`,
    /// `withers`, `waist`, `neck_base`, ...).
    #[serde(default)]
    pub stations: BTreeMap<String, u32>,
    /// The branch continues the trunk instead of leaving it through a narrower root: a tail as
    /// thick at its root as the hips it leaves (the mesh opens the trunk's rear end to it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continues: bool,
}

/// The designed body: continuous chains of designed sections that the mesh builds one closed
/// surface from (topology `body.v1`). The head is the `head.v1` cage, joined at the trunk's
/// last section; ears, horns, crests and feet stay parts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct BodyForm {
    pub chains: Vec<FormChain>,
}

/// A deterministic, bounded adjustment the compiler made to satisfy a constraint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Repair {
    /// Constraint code that would have failed, e.g. `anatomy.intersection`.
    pub constraint: String,
    /// Node or structure that was adjusted.
    pub structure: String,
    pub parameter: String,
    pub from: f32,
    pub to: f32,
}

/// Joint at the *start* of a segment, connecting it to its parent bone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JointDef {
    /// Semantic role: `root`, `spine`, `neck`, `head`, `jaw`, `shoulder`, `elbow`, `wrist`,
    /// `hip`, `knee`, `ankle`, `toe`, `tail`, `ear`, `horn`, `fin`.
    pub role: String,
    pub kind: JointKind,
    /// Lower rotation limits in degrees about the bone's local X, Y, Z axes.
    pub min_deg: [f32; 3],
    /// Upper rotation limits in degrees about the bone's local X, Y, Z axes.
    pub max_deg: [f32; 3],
}

/// One bone-like piece of a node: a tapered tube with elliptical cross-sections.
///
/// The bone's local frame is: **+Y** from `start` to `end`, **+Z** = `up` made
/// perpendicular to +Y, **+X** = `Y × Z`. `radii[0]` is the half-width along
/// local X and `radii[1]` the half-width along local Z.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    /// Stable bone id: `<node id>/<segment name>`, e.g. `leg.front.left/upper`.
    pub id: String,
    pub start: [f32; 3],
    pub end: [f32; 3],
    /// Reference direction for the cross-section; need not be exactly perpendicular.
    pub up: [f32; 3],
    pub radii_start: [f32; 2],
    pub radii_end: [f32; 2],
    pub joint: JointDef,
    /// Cross-section shape at the start of the segment.
    #[serde(default)]
    pub shape_start: SectionShape,
    /// Cross-section shape at the end of the segment.
    #[serde(default)]
    pub shape_end: SectionShape,
}

/// Extra ellipsoidal mass (or carve) that refines a node's surface, rigidly
/// attached to one of its segments. Used for haunches, shoulders, cheeks,
/// brows, nose, paws, eye bulges and similar anatomical detail.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Blob {
    /// Short name unique within the node, e.g. `haunch`, `eye`.
    pub name: String,
    /// Index into the node's `segments` this blob moves with.
    pub segment: u32,
    pub center: [f32; 3],
    /// Semi-axes along the orthonormal `axes`.
    pub radii: [f32; 3],
    /// Three orthonormal model-space directions.
    pub axes: [[f32; 3]; 3],
    /// Smooth-union radius used when merging into the node.
    pub blend: f32,
    /// When true the blob is smoothly subtracted instead of added.
    #[serde(default)]
    pub subtract: bool,
    #[serde(default)]
    pub tissue: Tissue,
    /// Material zone tag (`belly`, `back`, `muzzle`, `nose`, `pad`, ...); empty means the node default.
    #[serde(default)]
    pub zone: String,
    /// Second binding: the mass spans a joint, blends with both nodes and is skinned to both bones.
    #[serde(default)]
    pub bind2: Option<MassBinding>,
}

/// Attachment point a node offers to its children and to materials/animation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    pub position: [f32; 3],
    /// Outward direction (unit length).
    pub direction: [f32; 3],
    /// Index of the segment the anchor moves with.
    pub segment: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnatomyNode {
    /// Stable semantic node id, e.g. `torso`, `leg.front.left`, `horn.right`.
    pub id: String,
    /// Id of the species `StructureDef` this node was compiled from.
    pub structure: String,
    pub kind: StructureKind,
    /// Semantic role with side, e.g. `locomotion.front.left`.
    pub role: String,
    pub category: NodeCategory,
    /// Parent node id; `None` only for the root.
    pub parent: Option<String>,
    /// Anchor name on the parent this node attaches to.
    pub attach_anchor: Option<String>,
    /// Bone id (segment id) of the parent that this node's first segment hangs from.
    pub parent_segment: Option<String>,
    pub side: Side,
    /// Id of the mirrored counterpart for paired structures.
    pub mirror_of: Option<String>,
    /// Root-to-tip chain. Consecutive segments share end/start points.
    pub segments: Vec<Segment>,
    #[serde(default)]
    pub blobs: Vec<Blob>,
    /// Named anchors (children attach here; materials and animation read `eye`, `foot`, …).
    pub anchors: BTreeMap<String, Anchor>,
    /// Smooth-union radius (metres) used where this node meets its parent.
    pub blend: f32,
    /// `0` soft tissue … `1` rigid; rigid nodes take skin weights from a single bone.
    pub stiffness: f32,
    /// Growth scale applied to this node (`0..1+`), informational.
    pub growth: f32,
    /// Remaining length fraction if truncated by injury, else `1`.
    pub truncation: f32,
    /// Radius of a bounding capsule around the chain, for intersection constraints.
    pub collision_radius: f32,
    /// Tissue of the swept volume of the node itself.
    #[serde(default)]
    pub tissue: Tissue,
    /// Default material zone of the node surface (`back`, `limb`, `ear`, `horn`, ...).
    #[serde(default)]
    pub zone: String,
    /// Analytic parts carried by the bones of this node.
    #[serde(default)]
    pub parts: Vec<Part>,
}

impl AnatomyNode {
    /// Total length of the segment chain.
    pub fn chain_length(&self) -> f32 {
        self.segments
            .iter()
            .map(|s| {
                let d = [s.end[0] - s.start[0], s.end[1] - s.start[1], s.end[2] - s.start[2]];
                (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
            })
            .sum()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnatomyGraph {
    /// Must equal [`ANATOMY_SCHEMA`].
    pub schema: String,
    /// Body-plan family (`quadruped`, `biped`).
    pub family: String,
    /// Nodes in deterministic order: parents before children, declaration order,
    /// `.left` before `.right`.
    pub nodes: Vec<AnatomyNode>,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    /// Named anatomical points (docs/organism.md, section 3.3).
    #[serde(default)]
    pub landmarks: BTreeMap<String, Landmark>,
    /// Constraint repairs applied while compiling.
    #[serde(default)]
    pub repairs: Vec<Repair>,
    /// Estimated body mass in kilograms.
    #[serde(default)]
    pub mass_kg: f32,
    #[serde(default)]
    pub center_of_mass: [f32; 3],
    /// Art-direction values the surface and materials read, flattened as `group.field`.
    #[serde(default)]
    pub art: BTreeMap<String, f32>,
    /// The solved design, when the species declares archetypes.
    #[serde(default)]
    pub design: Option<Design>,
    /// The face vocabulary resolved for this creature (`ontogen.face/1`,
    /// docs/face-vocabulary.md): `<kind>.<param>` to the value construction used, whether the
    /// archetype or a revision set it or the construction's own (legacy) value stood.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub face: BTreeMap<String, f32>,
    /// The designed body form, when the species declares archetype forms (section 13).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<BodyForm>,
    /// The design's edits of the head's sculpt stack (`ontogen.sculpt/1`, docs/head-sculpt.md),
    /// applied by name on top of the head archetype's default stack when the mesh is built.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sculpt: Vec<crate::sculpt::SculptEdit>,
    /// The head form's junction edits (docs/sculptural-anatomy.md section 2.5) of the archetype
    /// and the revisions, by junction id; the head form applies them to its default table.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub junctions: BTreeMap<String, crate::sculpt::JunctionEdit>,
}

impl AnatomyGraph {
    /// Art-direction value, or `default` when the graph carries none.
    pub fn art_value(&self, key: &str, default: f32) -> f32 {
        self.art.get(key).copied().unwrap_or(default)
    }
    /// Total number of analytic parts over all nodes.
    pub fn part_count(&self) -> usize {
        self.nodes.iter().map(|n| n.parts.len()).sum()
    }
    pub fn node(&self, id: &str) -> Option<&AnatomyNode> {
        self.nodes.iter().find(|n| n.id == id)
    }
    pub fn node_index(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }
    pub fn children<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a AnatomyNode> + 'a {
        self.nodes.iter().filter(move |n| n.parent.as_deref() == Some(id))
    }
    /// Find a segment (bone) by id, returning `(node index, segment index)`.
    pub fn segment_index(&self, bone_id: &str) -> Option<(usize, usize)> {
        for (ni, n) in self.nodes.iter().enumerate() {
            if let Some(si) = n.segments.iter().position(|s| s.id == bone_id) {
                return Some((ni, si));
            }
        }
        None
    }
    /// Height of the creature above the ground plane.
    pub fn height(&self) -> f32 {
        self.bounds_max[1]
    }
}
