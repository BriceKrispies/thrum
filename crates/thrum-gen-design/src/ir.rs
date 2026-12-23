//! The Creature Design IR (`ontogen.design/1`, docs/design-ir.md section 3).
//!
//! A [`CreatureDesign`] is derived from the anatomy compile ([`crate::derive`]), edited only by
//! recorded revisions ([`crate::revise`]) and resolved into construction overrides
//! ([`crate::resolve`]). Invariants are checked by [`CreatureDesign::validate`]
//! (in [`crate::validate`]).

use crate::id::{Impression, ModuleId, PartId, RelationId, RevisionId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use thrum_gen_core::{content_hash, ContentHash, JointKind, Tissue};

pub const DESIGN_SCHEMA: &str = "ontogen.design/1";

/// A closed interval `[lo, hi]`, written as a two-element JSON array.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Band(pub f32, pub f32);

impl Band {
    pub fn lo(self) -> f32 {
        self.0
    }
    pub fn hi(self) -> f32 {
        self.1
    }
    pub fn mid(self) -> f32 {
        0.5 * (self.0 + self.1)
    }
    pub fn span(self) -> f32 {
        self.1 - self.0
    }
    /// Finite with `lo <= hi`.
    pub fn is_valid(self) -> bool {
        self.0.is_finite() && self.1.is_finite() && self.0 <= self.1
    }
    pub fn contains(self, v: f32) -> bool {
        v >= self.0 && v <= self.1
    }
    /// `self` lies inside `outer`.
    pub fn within(self, outer: Band) -> bool {
        self.0 >= outer.0 && self.1 <= outer.1
    }
    pub fn clamp(self, v: f32) -> f32 {
        v.max(self.0).min(self.1)
    }
}

impl fmt::Display for Band {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}, {}]", self.0, self.1)
    }
}

/// The whole design of one individual at one point of its development.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatureDesign {
    /// Must equal [`DESIGN_SCHEMA`].
    pub schema: String,
    pub identity: Identity,
    pub intent: Intent,
    /// Parts and relations: the anatomical relationship graph.
    pub plan: BodyPlanGraph,
    pub surface: SurfaceDesign,
    pub behavior: DeformationDesign,
    /// Art-direction profile the shape targets were resolved under.
    pub profile: ProfileRef,
    /// Edits of the head's sculpt stack recorded by revisions, in order (docs/head-sculpt.md).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sculpt: Vec<thrum_gen_core::sculpt::SculptEdit>,
    /// Edits of the head form's junctions recorded by revisions (`set_relation` on a junction's
    /// relation id, docs/sculptural-anatomy.md section 2.5), by junction id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub junctions: BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit>,
}

impl CreatureDesign {
    /// Content hash of the canonical JSON. Fails only on a non-finite number.
    pub fn hash(&self) -> thrum_gen_core::Result<ContentHash> {
        content_hash(self)
    }
    pub fn part(&self, id: &PartId) -> Option<&Part> {
        self.plan.parts.get(id)
    }
    pub fn relation(&self, id: &RelationId) -> Option<&Relation> {
        self.plan.relations.iter().find(|r| &r.id == id)
    }
    /// The counterpart of `part` through a `Mirrors` relation, if any.
    pub fn mirror_of(&self, part: &PartId) -> Option<&PartId> {
        self.plan.relations.iter().find_map(|r| match r.kind {
            RelationKind::Mirrors { .. } if &r.a == part => Some(&r.b),
            RelationKind::Mirrors { .. } if &r.b == part => Some(&r.a),
            _ => None,
        })
    }
    /// The structural parent of `part` (end `b` of its `AttachedTo`/`EmergesFrom`/`ContinuesFrom`).
    pub fn structural_parent(&self, part: &PartId) -> Option<&PartId> {
        self.plan.relations.iter().find(|r| r.kind.is_structural() && &r.a == part).map(|r| &r.b)
    }
}

/// Who the creature is: lineage, development, inheritance and the measured invariants that must
/// survive edits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub species: String,
    pub species_revision: u32,
    pub archetype: String,
    /// Shape families, primary first.
    pub lineage: Vec<String>,
    pub creature_id: String,
    pub seed: u64,
    pub tick: u64,
    pub stage: String,
    /// `0..1`.
    pub growth: f32,
    /// Genetic trait values.
    pub inherited: BTreeMap<String, f32>,
    /// Traits acquired from events (injury, adaptation, training).
    pub acquired: Vec<AcquiredTrait>,
    /// Reference values the identity guard compares revisions against.
    pub signature: IdentitySignature,
}

/// A trait acquired from an event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcquiredTrait {
    /// Event id the trait comes from.
    pub event: String,
    /// `injury`, `adaptation`, `conditioning`, `skill`, ...
    pub kind: String,
    /// What it applies to (node, adaptation or skill id).
    pub target: String,
    pub value: f32,
    pub tick: u64,
}

/// One measured value of the identity signature with its tolerance (same unit as the value).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignatureValue {
    pub value: f32,
    pub tolerance: f32,
}

/// Measured invariants that make this individual recognisable: facial and protected-part
/// proportions, marking layout, palette, archetype and the set of protected parts. Signature
/// keys: `archetype`, `palette`, `markings`, `protected`, and `param:<part>#<param>` for every
/// parameter of a protected part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentitySignature {
    pub archetype: String,
    pub palette: String,
    /// Marking layout as `<kind>@<anchor part>`, sorted.
    pub markings: Vec<String>,
    /// Protected parts, sorted.
    pub protected: Vec<PartId>,
    pub values: BTreeMap<String, SignatureValue>,
    /// Tolerance of each value as a fraction of its parameter's range span.
    pub tolerance: f32,
}

/// What the design should convey, and the global shape vocabulary that serves it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    /// Weight of each impression, `0..1`.
    pub impressions: BTreeMap<Impression, f32>,
    pub shape_language: ShapeLanguage,
    /// Visual hierarchy: strongest focus first.
    pub focal: Vec<Focal>,
    pub silhouette: SilhouetteIntent,
    /// Detail density budget per region class, `0..1`.
    pub detail: BTreeMap<RegionClass, f32>,
}

/// Global shape-language targets (docs/design-ir.md, section 6).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeLanguage {
    /// `0` angular .. `1` round.
    pub roundness: f32,
    /// Share of the form allowed to read angular, `0..1`.
    pub angularity: f32,
    /// How strongly masses narrow along chains, `0..1`.
    pub taper: f32,
    /// Broad, heavy masses (`1`) versus narrow ones (`0`).
    pub heft: f32,
    /// Continuity of the line of action, `0..1`.
    pub flow: f32,
    /// Line of action in side view: cubic Bezier control points `[forward, up]` in trunk lengths.
    pub gesture: [[f32; 2]; 4],
    /// Named proportion targets from the archetype (`heads_tall`, `leg_clearance`, ...).
    pub proportions: BTreeMap<String, f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Focal {
    pub part: PartId,
    pub weight: f32,
}

/// Features that must read in silhouette and the negative spaces to keep.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SilhouetteIntent {
    pub must_read: Vec<PartId>,
    pub negative_spaces: Vec<NegativeSpace>,
    /// Most silhouette lobes the side view should show.
    pub max_lobes: u32,
}

/// A gap that must stay open between two groups of parts (legs, neck and chest, tail and haunch).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NegativeSpace {
    /// Profile rule id.
    pub id: String,
    pub a: Vec<PartId>,
    pub b: Vec<PartId>,
    /// Smallest hole area as a fraction of the silhouette's bounding area.
    pub min_fraction: f32,
}

/// Broad region classes parts belong to; profiles key curvature and detail by them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionClass {
    Trunk,
    Neck,
    Head,
    Face,
    Limb,
    /// Paws, hooves, hands, toes, claws.
    Extremity,
    /// Tails, ears, fins.
    Appendage,
    /// Horns, crests, plumes.
    Ornament,
}

impl RegionClass {
    pub const ALL: [RegionClass; 8] = [
        RegionClass::Trunk,
        RegionClass::Neck,
        RegionClass::Head,
        RegionClass::Face,
        RegionClass::Limb,
        RegionClass::Extremity,
        RegionClass::Appendage,
        RegionClass::Ornament,
    ];
    pub fn name(self) -> &'static str {
        match self {
            RegionClass::Trunk => "trunk",
            RegionClass::Neck => "neck",
            RegionClass::Head => "head",
            RegionClass::Face => "face",
            RegionClass::Limb => "limb",
            RegionClass::Extremity => "extremity",
            RegionClass::Appendage => "appendage",
            RegionClass::Ornament => "ornament",
        }
    }
}

impl fmt::Display for RegionClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Form hierarchy (docs/design-ir.md, section 5). Surface is level 4 and lives in [`SurfaceDesign`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormLevel {
    Primary,
    Secondary,
    Tertiary,
}

impl FormLevel {
    pub fn name(self) -> &'static str {
        match self {
            FormLevel::Primary => "primary",
            FormLevel::Secondary => "secondary",
            FormLevel::Tertiary => "tertiary",
        }
    }
}

impl fmt::Display for FormLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Parts and relations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct BodyPlanGraph {
    pub parts: BTreeMap<PartId, Part>,
    pub relations: Vec<Relation>,
}

/// Module-declared parameters of a part, by name.
pub type ParamSet = BTreeMap<String, Param>;

/// Resolved shape-language targets of a part.
pub type ShapeTargets = BTreeMap<ShapeAspect, ShapeTarget>;

/// One semantic part, realized by one construction module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub id: PartId,
    pub level: FormLevel,
    pub class: RegionClass,
    /// Construction module that realizes it.
    pub module: ModuleId,
    /// Anatomy node ids it covers.
    pub anatomy: Vec<String>,
    pub params: ParamSet,
    pub shape: ShapeTargets,
    /// Part of the identity signature.
    pub protected: bool,
    /// Explicit low-level corrections recorded by revisions, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrections: Vec<MeshCorrection>,
}

/// A typed construction parameter. `base`/`base_source` hold the value the module declared
/// (species, archetype, development, inheritance) before the profile and intent layers; shape
/// resolution recomputes `value` from `base`, so changing an impression or the profile never
/// compounds. Revision-set values are kept as they are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Param {
    pub value: f32,
    pub range: Band,
    pub unit: Unit,
    /// Where `value` came from.
    pub source: Source,
    /// What the value drives in construction.
    pub binding: Binding,
    pub base: f32,
    pub base_source: Source,
}

impl Param {
    /// A parameter whose value is its declared base.
    pub fn declared(value: f32, range: Band, unit: Unit, source: Source, binding: Binding) -> Param {
        Param { value, range, unit, source: source.clone(), binding, base: value, base_source: source }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    /// Dimensionless multiplier or ratio.
    Ratio,
    /// `0..1` fraction.
    Fraction,
    Metres,
    Degrees,
    /// Superellipse exponent.
    Exponent,
    Count,
}

/// Where a value came from (docs/design-ir.md, section 12).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Species,
    Archetype,
    Intent(Impression),
    Profile,
    Development,
    Inherited,
    /// Event id.
    Acquired(String),
    Revision(RevisionId),
}

impl Source {
    pub fn is_revision(&self) -> bool {
        matches!(self, Source::Revision(_))
    }
}

/// What a parameter drives in construction. Binding strings in a module schema may use the
/// placeholders `{node}` (the part's first anatomy node), `{leaf}` (the last segment of the part
/// id) and `{part}` (the part id); [`Binding::instantiate`] fills them in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Binding {
    /// Skeleton / proportion solve (anatomy structure params).
    Structure { structure: String, param: String },
    /// Body form profiles (docs/organism.md, section 13).
    Form { chain: String, region: String, control: String },
    /// Lofts, foot cages, clumps, head features.
    Part { node: String, part: String, field: String },
    /// Material descriptor / marking scheme.
    Surface { key: String },
    /// Animation params, springs, morph gains.
    Motion { key: String },
}

impl Binding {
    /// Fill `{node}`, `{leaf}` and `{part}` from the part this binding is attached to.
    pub fn instantiate(&self, part: &Part) -> Binding {
        let node = part.anatomy.first().map(String::as_str).unwrap_or(part.id.as_str());
        let fill = |s: &String| s.replace("{node}", node).replace("{leaf}", part.id.leaf()).replace("{part}", part.id.as_str());
        match self {
            Binding::Structure { structure, param } => Binding::Structure { structure: fill(structure), param: fill(param) },
            Binding::Form { chain, region, control } => Binding::Form { chain: fill(chain), region: fill(region), control: fill(control) },
            Binding::Part { node: n, part: p, field } => Binding::Part { node: fill(n), part: fill(p), field: fill(field) },
            Binding::Surface { key } => Binding::Surface { key: fill(key) },
            Binding::Motion { key } => Binding::Motion { key: fill(key) },
        }
    }
}

impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Binding::Structure { structure, param } => write!(f, "structure {structure}.{param}"),
            Binding::Form { chain, region, control } => write!(f, "form {chain}/{region}.{control}"),
            Binding::Part { node, part, field } => write!(f, "part {node}/{part}.{field}"),
            Binding::Surface { key } => write!(f, "surface {key}"),
            Binding::Motion { key } => write!(f, "motion {key}"),
        }
    }
}

/// Named shape-language target of a part (docs/design-ir.md, section 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeAspect {
    /// Mean section superellipse exponent (2 ellipse, larger boxier, below 2 a keel).
    Exponent,
    /// Plane-break sharpness `0..1`.
    Plane,
    /// Section scale ratio from the part's root to its tip.
    Taper,
    /// Size multiplier relative to the archetype solution (head/body, chest/haunch, ...).
    Mass,
    /// Detail density budget `0..1`.
    Detail,
}

impl ShapeAspect {
    pub const ALL: [ShapeAspect; 5] = [ShapeAspect::Exponent, ShapeAspect::Plane, ShapeAspect::Taper, ShapeAspect::Mass, ShapeAspect::Detail];
    pub fn name(self) -> &'static str {
        match self {
            ShapeAspect::Exponent => "exponent",
            ShapeAspect::Plane => "plane",
            ShapeAspect::Taper => "taper",
            ShapeAspect::Mass => "mass",
            ShapeAspect::Detail => "detail",
        }
    }
    pub fn parse(s: &str) -> Option<ShapeAspect> {
        ShapeAspect::ALL.into_iter().find(|a| a.name() == s)
    }
}

impl fmt::Display for ShapeAspect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A resolved target: value, the band the profile allows, and where the value came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeTarget {
    pub value: f32,
    pub band: Band,
    pub source: Source,
}

/// An explicit low-level correction: displace the named surface region of the part along its
/// normal by `offset` metres and relax it by `smooth` (`0..1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshCorrection {
    pub region: String,
    pub offset: f32,
    pub smooth: f32,
}

/// Junction continuity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Continuity {
    /// Sharp (positional only).
    G0,
    /// Smooth (tangent).
    G1,
    /// Curvature-smooth.
    G2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorPlane {
    /// `x = 0`.
    Sagittal,
}

/// An axis of the parent's local frame: `long` (+Y along the bone), `up` (+Z), `side` (+X).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Long,
    Up,
    Side,
}

/// Relationship kinds (docs/design-ir.md, section 4). Ends are read "`a` <kind> `b`": the
/// child is `a` and the parent `b` for the structural kinds; for `Mirrors`, `a` is generated as
/// the mirror of `b`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelationKind {
    /// `a`'s root placed on `b`'s surface region, sunk by `depth` (fraction of `a`'s root size).
    AttachedTo {
        region: String,
        depth: f32,
    },
    /// `a` starts inside `b` and blends out through a junction fillet.
    EmergesFrom {
        region: String,
    },
    /// Joint placement and range from the joint definition.
    ArticulatesWith {
        joint: String,
    },
    FlowsInto {
        continuity: Continuity,
    },
    /// Soft-tissue overlap of the secondary mass `a` over `b`.
    Overlaps {
        amount: f32,
    },
    /// `a`'s outline kept outside `b` (socket around eyeball).
    Encloses,
    /// `a` carries `b`'s load.
    Supports,
    DeformsWith {
        weight: f32,
    },
    Mirrors {
        plane: MirrorPlane,
    },
    /// Sections narrow from `a` toward `b` by `ratio`.
    TapersToward {
        ratio: f32,
    },
    AlignsWith {
        axis: Axis,
    },
    /// Chain continuation (tail continues the spine).
    ContinuesFrom,
    /// `a`'s `quantity` is `ratio` times `b`'s, within `ratio ± band`.
    ProportionalTo {
        quantity: String,
        ratio: f32,
        band: f32,
    },
}

impl RelationKind {
    pub fn name(&self) -> &'static str {
        match self {
            RelationKind::AttachedTo { .. } => "attached_to",
            RelationKind::EmergesFrom { .. } => "emerges_from",
            RelationKind::ArticulatesWith { .. } => "articulates_with",
            RelationKind::FlowsInto { .. } => "flows_into",
            RelationKind::Overlaps { .. } => "overlaps",
            RelationKind::Encloses => "encloses",
            RelationKind::Supports => "supports",
            RelationKind::DeformsWith { .. } => "deforms_with",
            RelationKind::Mirrors { .. } => "mirrors",
            RelationKind::TapersToward { .. } => "tapers_toward",
            RelationKind::AlignsWith { .. } => "aligns_with",
            RelationKind::ContinuesFrom => "continues_from",
            RelationKind::ProportionalTo { .. } => "proportional_to",
        }
    }

    /// `AttachedTo`, `EmergesFrom` and `ContinuesFrom` make `b` the structural parent of `a`.
    pub fn is_structural(&self) -> bool {
        matches!(self, RelationKind::AttachedTo { .. } | RelationKind::EmergesFrom { .. } | RelationKind::ContinuesFrom)
    }

    /// The numeric fields of this kind with their values.
    pub fn numeric_fields(&self) -> Vec<(&'static str, f32)> {
        match self {
            RelationKind::AttachedTo { depth, .. } => vec![("depth", *depth)],
            RelationKind::Overlaps { amount } => vec![("amount", *amount)],
            RelationKind::DeformsWith { weight } => vec![("weight", *weight)],
            RelationKind::TapersToward { ratio } => vec![("ratio", *ratio)],
            RelationKind::ProportionalTo { ratio, band, .. } => vec![("ratio", *ratio), ("band", *band)],
            _ => Vec::new(),
        }
    }

    /// Allowed values of a numeric field.
    pub fn field_bounds(field: &str) -> Band {
        match field {
            "weight" => Band(0.0, 1.0),
            "depth" | "amount" => Band(0.0, 1.0),
            "ratio" => Band(1.0e-3, 1.0e3),
            _ => Band(0.0, 1.0e3),
        }
    }

    /// Set a numeric field by name. Fails when the kind has no such field.
    pub fn set_field(&mut self, field: &str, value: f32) -> Result<(), String> {
        let slot = match (self, field) {
            (RelationKind::AttachedTo { depth, .. }, "depth") => depth,
            (RelationKind::Overlaps { amount }, "amount") => amount,
            (RelationKind::DeformsWith { weight }, "weight") => weight,
            (RelationKind::TapersToward { ratio }, "ratio") => ratio,
            (RelationKind::ProportionalTo { ratio, .. }, "ratio") => ratio,
            (RelationKind::ProportionalTo { band, .. }, "band") => band,
            (kind, _) => return Err(format!("relation kind `{}` has no numeric field `{field}`", kind.name())),
        };
        *slot = value;
        Ok(())
    }
}

/// An edge of the anatomical relationship graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    /// `"<kind>:<a>-><b>"`.
    pub id: RelationId,
    pub kind: RelationKind,
    pub a: PartId,
    pub b: PartId,
}

impl Relation {
    pub fn new(kind: RelationKind, a: PartId, b: PartId) -> Relation {
        // A kind name is always a snake_case word, so the id is always well formed.
        let id = RelationId::new(kind.name(), &a, &b).expect("relation kind names are snake_case words");
        Relation { id, kind, a, b }
    }
}

/// Surface design: material regions by part, marking scheme, conventions and age changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDesign {
    /// Palette id.
    pub palette: String,
    pub regions: BTreeMap<PartId, MaterialRegion>,
    pub markings: Vec<MarkingElement>,
    /// Roughness/colour conventions and other surface keys (`Binding::Surface` keys).
    pub values: BTreeMap<String, serde_json::Value>,
    pub aging: Vec<AgeChange>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialRegion {
    pub tissue: Tissue,
    pub zone: String,
    pub roughness: f32,
}

/// One element of the marking scheme, anchored to a part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkingElement {
    pub id: String,
    /// `dorsal_stripe`, `saddle`, `mask`, `socks`, ...
    pub kind: String,
    pub anchor: PartId,
    pub strength: f32,
    /// `#rrggbb`.
    pub color: String,
}

/// A surface key that changes with life stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgeChange {
    pub stage: String,
    pub key: String,
    pub value: serde_json::Value,
}

/// Expected deformation behaviour: joint ranges, soft tissue, facial articulation, springs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DeformationDesign {
    pub joints: BTreeMap<PartId, JointRange>,
    /// Soft-tissue jiggle coefficient per part, `0..1`.
    pub soft_tissue: BTreeMap<PartId, f32>,
    /// Facial articulation set: morph name to gain.
    pub facial: BTreeMap<String, f32>,
    /// Appendage flexibility.
    pub springs: BTreeMap<PartId, Spring>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointRange {
    pub kind: JointKind,
    pub min_deg: [f32; 3],
    pub max_deg: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spring {
    pub stiffness: f32,
    pub damping: f32,
}

/// The art-direction profile a design was resolved under.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRef {
    pub id: String,
    pub version: u32,
    pub hash: ContentHash,
}
