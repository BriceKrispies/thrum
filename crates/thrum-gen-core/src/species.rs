//! Versioned, data-driven species definition (`ontogen.species/1`).
//!
//! A species definition is authored as JSON (see `examples/species/` and
//! `schemas/species.schema.json`). It declares developmental *potential* and
//! the rules that turn potential plus history into a phenotype; it never
//! stores vertex positions. Every string field documented as an *expression*
//! uses the language in [`crate::expr`].

use crate::fixed::Fx;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SPECIES_SCHEMA: &str = "ontogen.species/1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeciesDefinition {
    /// Must equal [`SPECIES_SCHEMA`].
    pub schema: String,
    /// Stable identifier, e.g. `quadruped.lurra`.
    pub id: String,
    /// Monotonic revision. Any semantic change must bump it.
    pub revision: u32,
    pub name: String,
    /// Body-plan family: a lowercase name such as `quadruped`, `biped`, `hexapod` or `serpent`.
    pub family: String,
    #[serde(default)]
    pub description: String,
    /// Inherited traits keyed by trait id. Values express potential, usually in `0..1`.
    pub traits: BTreeMap<String, TraitDef>,
    /// Correlated traits: `to` is pulled toward the normalized position of `from`.
    #[serde(default)]
    pub correlations: Vec<Correlation>,
    /// Mutual constraints applied in order after sampling and correlation.
    #[serde(default)]
    pub trait_constraints: Vec<TraitConstraint>,
    /// Life stages ordered by `from_tick`; the first must start at tick 0.
    pub life_stages: Vec<LifeStage>,
    pub growth: GrowthDef,
    /// How events move persistent adaptation variables.
    #[serde(default)]
    pub responses: Vec<ResponseRule>,
    /// Dormant or conditional anatomical features.
    #[serde(default)]
    pub features: Vec<FeatureDef>,
    /// Trait expression rules, evaluated in order. Later entries may read earlier ones as `p.<id>`.
    pub phenotype: Vec<PhenotypeParam>,
    pub body_plan: BodyPlan,
    /// Anatomical integrity and visual coherence constraints over phenotype parameters.
    #[serde(default)]
    pub integrity: Vec<IntegrityConstraint>,
    pub material: MaterialRules,
    pub animation: AnimationDef,
    /// The only topology changes development is allowed to make.
    #[serde(default)]
    pub topology_transitions: Vec<TopologyTransition>,
    /// Shape vocabulary individuals inherit (docs/organism.md, section 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape_language: Option<ShapeLanguage>,
    /// Personality axes, each an expression over `trait.*`, `cond.*`, `social.*`, `skill.*`,
    /// `adapt.*`, `injury.*`, `nutrition`, clamped to `0..1`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub personality: BTreeMap<String, String>,
    /// Character sheets: one per shape family id (docs/organism.md, section 12).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archetypes: Vec<Archetype>,
}

/// A design target the solver must hit: `value ± band`, the position inside the band taken from
/// a trait's normalized value when `trait` is given (so individuals vary without leaving the design).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesignTarget {
    pub value: Fx,
    #[serde(default)]
    pub band: Fx,
    #[serde(default, rename = "trait", skip_serializing_if = "Option::is_none")]
    pub trait_id: Option<String>,
}

/// A character sheet: the proportions, gesture and signature of one lineage design.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archetype {
    /// Equals the shape family id it belongs to.
    pub id: String,
    #[serde(default)]
    pub description: String,
    /// Named ratio targets: `heads_tall`, `leg_clearance`, `neck_trunk`, `hind_fore`, `trunk_depth`,
    /// `chest_mass`, `haunch_mass`, `head_mass`, `tail_body`, `ear_head`, ... (see docs/organism.md).
    pub targets: BTreeMap<String, DesignTarget>,
    /// Line of action in side view as four cubic Bezier control points `[forward, up]`, in units of
    /// trunk length, from tail root to nose.
    pub gesture: [[Fx; 2]; 4],
    /// Signature feature to exaggerate: `ears`, `crest`, `tail_plume`, `horns`, `ruff`.
    pub motif: String,
    /// Design id per part kind: `ear`, `horn`, `tail`, `muzzle`, `foot`, `crest`.
    #[serde(default)]
    pub designs: BTreeMap<String, String>,
    /// Palette ids (from `material.palettes`) this archetype may use; empty means any.
    #[serde(default)]
    pub palettes: Vec<String>,
    /// Form profiles by body region (docs/organism.md, section 13): region id to named
    /// controls such as `width`, `top`, `bottom`, `round_top`, `round_bottom`, `taper_top`,
    /// `taper_bottom`, `plane`, `at`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub forms: BTreeMap<String, BTreeMap<String, Fx>>,
    /// Face vocabulary values (`ontogen.face/1`, docs/face-vocabulary.md) by `<kind>.<param>`
    /// (`eye.spacing`, `lid.upper.closure`, `cheek.left.spot_size`): the archetype's face. Values
    /// it leaves out keep the construction's own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub face: BTreeMap<String, Fx>,
    /// Edits of the head form's junctions (docs/sculptural-anatomy.md section 2.5), keyed by
    /// junction id (`face.muzzle`) or its relation id (`emerge:head/face->head/muzzle`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub junctions: BTreeMap<String, crate::sculpt::JunctionEdit>,
}

/// Axes and families of the shape vocabulary of a species.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeLanguage {
    /// Axis names; each becomes a trait `shape.<axis>` in `0..1`.
    pub axes: Vec<String>,
    pub families: Vec<ShapeFamily>,
    /// Largest per-axis deviation of an individual from its blended families.
    #[serde(default)]
    pub jitter: Fx,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeFamily {
    pub id: String,
    pub weight: Fx,
    /// Value per axis, `0..1`. Missing axes default to `0.5`.
    pub values: BTreeMap<String, Fx>,
}

pub const ART_SCHEMA: &str = "ontogen.art/1";

/// Data-driven art direction (docs/organism.md, section 4). Values are read in expressions and
/// by compilers as `art.<group>.<field>`. Never part of canonical creature state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtDirection {
    /// Must equal [`ART_SCHEMA`].
    pub schema: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Group, then field, then value.
    pub values: BTreeMap<String, BTreeMap<String, Fx>>,
}

impl ArtDirection {
    /// Value of `group.field`.
    pub fn get(&self, key: &str) -> Option<Fx> {
        let (group, field) = key.split_once('.')?;
        self.values.get(group)?.get(field).copied()
    }
    /// Every value flattened to `group.field`.
    pub fn flattened(&self) -> BTreeMap<String, Fx> {
        let mut out = BTreeMap::new();
        for (g, fields) in &self.values {
            for (f, v) in fields {
                out.insert(format!("{g}.{f}"), *v);
            }
        }
        out
    }
}

/// A landmark-placed marking program with its chance and strength (docs/organism.md, section 7).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkingDef {
    /// `dorsal_stripe`, `saddle`, `mask`, `blaze`, `socks`, `tail_rings`, `rosettes`, `brindle`, `points`, `belly`.
    pub program: String,
    /// Expression giving the probability `0..1` that an individual carries it.
    pub chance: String,
    /// Expression giving the strength `0..1` (so development can fade or deepen it).
    pub strength: String,
    /// Colour role: `accent`, `belly`, `feature` or `#rrggbb`.
    #[serde(default)]
    pub color: String,
    /// Programs that cannot co-occur with this one.
    #[serde(default)]
    pub excludes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Distribution {
    Uniform,
    /// Concentrated around the middle of the range.
    #[default]
    Bell,
    /// Concentrated near `min`.
    SkewLow,
    /// Concentrated near `max`.
    SkewHigh,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraitDef {
    pub min: Fx,
    pub max: Fx,
    #[serde(default)]
    pub distribution: Distribution,
    /// `morphology`, `appearance`, `behavior` or `response`.
    #[serde(default)]
    pub category: String,
    /// Share of a parent value kept when inheriting (`0..1`); the rest is re-sampled.
    #[serde(default = "one")]
    pub heritability: Fx,
    #[serde(default)]
    pub description: String,
}

fn one() -> Fx {
    Fx::ONE
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Correlation {
    pub from: String,
    pub to: String,
    /// `-1..1`. Positive pulls `to` toward `from`'s normalized position, negative toward its mirror.
    pub strength: Fx,
}

/// Clamp `trait` into `[min, max]`, where each bound is an expression over `trait.*`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraitConstraint {
    #[serde(rename = "trait")]
    pub trait_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifeStage {
    /// e.g. `infant`, `juvenile`, `adolescent`, `adult`, `elder`.
    pub id: String,
    pub from_tick: u64,
    /// Multiplier on every response rule while in this stage (age-dependent sensitivity).
    #[serde(default = "one")]
    pub sensitivity: Fx,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CurveKind {
    Linear,
    #[default]
    Smooth,
    /// Fast early growth that levels off.
    EaseOut,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrowthDef {
    /// Tick at which a well-fed creature reaches `growth == 1`.
    pub maturity_tick: u64,
    /// Tick from which `elder` rises from 0 toward 1.
    pub elder_tick: u64,
    /// Ticks over which `elder` goes from 0 to 1.
    pub elder_span: u64,
    #[serde(default)]
    pub curve: CurveKind,
    /// How strongly nutrition scales the growth rate (`0` ignores nutrition).
    #[serde(default)]
    pub nutrition_weight: Fx,
    /// Per-tick drift of the nutrition level back toward 1 (neutral).
    #[serde(default)]
    pub nutrition_recovery: Fx,
}

/// A bounded rule moving one persistent adaptation variable in response to events.
///
/// Matching events add `intensity * duration` to a temporary exposure
/// `temp.<rule id>`. Each tick, exposure above `threshold` moves `adapt.<target>`
/// toward `saturation` at `rate * sensitivity * stage sensitivity`, limited by
/// `inertia`, and the exposure decays by `decay`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseRule {
    pub id: String,
    /// Event type: `environment` or `activity` (the only events that add exposure).
    pub event: String,
    /// Event key: the environment factor, activity name or behaviour name.
    pub key: String,
    /// Adaptation variable name (read in expressions as `adapt.<target>`).
    pub target: String,
    /// Gain per tick at full exposure, before sensitivity.
    pub rate: Fx,
    /// Exposure that must be exceeded before adaptation moves at all.
    #[serde(default)]
    pub threshold: Fx,
    /// Upper bound of the adaptation variable.
    #[serde(default = "one")]
    pub saturation: Fx,
    /// Largest change of the adaptation variable in one tick.
    #[serde(default = "one")]
    pub inertia: Fx,
    /// Fraction of the temporary exposure lost each tick (`0..1`).
    pub decay: Fx,
    /// Optional expression over `trait.*` scaling the response (inherited responsiveness).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<String>,
    /// Per-tick regression of the adaptation when there is no exposure (`0` = permanent).
    #[serde(default)]
    pub regression: Fx,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureDef {
    pub id: String,
    /// Earliest life stage at which the feature can activate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_stage: Option<String>,
    /// Expression over `trait.*`, `adapt.*`, `cond.*`, `growth`, `age`, `elder`, `nutrition` (never
    /// `p.*`: it is evaluated before a phenotype exists); the feature needs it `> 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// When true the feature only activates through a `rare_activation` event
    /// (which still has to satisfy `min_stage` and `condition`).
    #[serde(default)]
    pub rare: bool,
    /// A developmental milestone (weaning, puberty, maturity, senescence) reported in timelines.
    #[serde(default)]
    pub milestone: bool,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhenotypeParam {
    pub id: String,
    /// Expression giving the current value.
    pub expr: String,
    pub min: Fx,
    pub max: Fx,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyPlan {
    /// Structures in declaration order; a parent must be declared before its children.
    pub structures: Vec<StructureDef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructureKind {
    Torso,
    Neck,
    Head,
    Limb,
    Tail,
    Ear,
    Horn,
    Fin,
    /// Lower jaw, hinged on the head.
    Jaw,
    /// Eye bone carrying an eyeball part.
    Eye,
    /// Eyelid hinge bone carrying a lid part.
    Eyelid,
    /// Brow control carrying the brow mass.
    Brow,
    /// Toe of a limb.
    Digit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Symmetry {
    /// A single structure on the sagittal plane.
    #[default]
    None,
    /// Mirrored left/right pair; node ids get `.left` / `.right` suffixes.
    Pair,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructureDef {
    /// Stable semantic identifier, e.g. `leg.front`.
    pub id: String,
    pub kind: StructureKind,
    /// Semantic role, e.g. `core`, `locomotion.front`, `sensory.ear`, `ornament.horn`.
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Name of the attachment anchor on the parent (see docs/geometry.md for anchors per kind).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    #[serde(default)]
    pub symmetry: Symmetry,
    /// When set, the structure exists only while this feature is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_feature: Option<String>,
    /// Kind-specific named dimensions, each an expression (see docs/geometry.md).
    #[serde(default)]
    pub params: BTreeMap<String, String>,
}

/// `expr` (over `p.*`, `trait.*`, `growth`) must evaluate `>= 0`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrityConstraint {
    pub id: String,
    pub expr: String,
    pub message: String,
    /// Structure ids named in the diagnostic when the constraint fails.
    #[serde(default)]
    pub structures: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    /// A structure appears when a feature activates.
    Emerge,
    /// A structure is shortened by injury (e.g. a broken horn).
    Truncate,
    /// A structure is removed by injury.
    Loss,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopologyTransition {
    pub kind: TransitionKind,
    /// Structure id the transition applies to.
    pub structure: String,
    #[serde(default)]
    pub description: String,
}

// ---------------------------------------------------------------- materials

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceTreatment {
    #[default]
    Fur,
    Scales,
    Skin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PatternKind {
    #[default]
    None,
    Spots,
    Stripes,
    Patches,
}

/// Inclusive range between two sRGB colours written `#rrggbb`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorRange {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaletteDef {
    pub id: String,
    /// Relative selection weight.
    pub weight: Fx,
    /// Main coat colour.
    pub base: ColorRange,
    /// Underside colour (countershading target).
    pub belly: ColorRange,
    /// Marking colour.
    pub accent: ColorRange,
    /// Horns, claws and other keratin.
    pub feature: ColorRange,
    pub eye: ColorRange,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternDef {
    pub kind: PatternKind,
    pub weight: Fx,
    /// Feature size range in metres `[min, max]`.
    pub scale: [Fx; 2],
    /// Blend strength range `[min, max]` in `0..1`.
    pub contrast: [Fx; 2],
    /// Structure kinds the pattern covers (snake_case kind names); empty means the whole body.
    #[serde(default)]
    pub regions: Vec<String>,
}

/// Colour override for anatomical regions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionRule {
    /// Structure kind (`horn`), structure id (`leg.front`) or node id (`ear.left`).
    pub select: String,
    /// `base`, `belly`, `accent`, `feature`, or a literal `#rrggbb`.
    pub color: String,
    /// `0..1`; how far along the structure (root to tip) the colour starts.
    #[serde(default)]
    pub from_t: Fx,
    /// Blend strength `0..1`.
    #[serde(default = "one")]
    pub strength: Fx,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roughness: Option<Fx>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialRules {
    pub surface: SurfaceTreatment,
    pub palettes: Vec<PaletteDef>,
    #[serde(default)]
    pub patterns: Vec<PatternDef>,
    #[serde(default)]
    pub regions: Vec<RegionRule>,
    /// Base roughness `0..1`.
    pub roughness: Fx,
    /// Strength of the dorsal-to-ventral gradient toward the belly colour.
    #[serde(default)]
    pub countershade: Fx,
    /// Expression for coat thickness `0..1` (drives fur shading and roughness).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coat: Option<String>,
    /// Expression for age greying `0..1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greying: Option<String>,
    /// Expression for skin sheen `0..1` (aquatic adaptation lowers roughness).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheen: Option<String>,
    /// Marking programs an individual may carry.
    #[serde(default)]
    pub markings: Vec<MarkingDef>,
}

// ---------------------------------------------------------------- animation

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationDef {
    /// Locomotion controller named after the gait family, such as `quadruped` or `biped`.
    pub locomotion: String,
    /// Animations this species supports: `idle`, `walk`, `run`, `turn`, `sit`, `rest`, `look`, `express`.
    pub capabilities: Vec<String>,
    /// Tunable controller parameters, each an expression over `p.*`, `trait.*`,
    /// `cond.*`, `adapt.*` and `growth` (see docs/geometry.md for names and defaults).
    #[serde(default)]
    pub params: BTreeMap<String, String>,
}
