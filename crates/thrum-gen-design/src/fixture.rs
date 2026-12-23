//! A small quadruped design used by the unit tests: the storybook profile, a module registry and
//! the declarations construction modules would supply.

use crate::derive::{derive, ArchetypeInput, DeriveInput, DevelopmentInput, IdentityInput, ModuleDeclaration, ParamDeclaration, PartDeclaration};
use crate::id::{ModuleId, PartId};
use crate::ir::{
    Band, Binding, Continuity, CreatureDesign, DeformationDesign, FormLevel, JointRange, MarkingElement, MaterialRegion, MirrorPlane, Part, RegionClass,
    Relation, RelationKind, Source, Spring, SurfaceDesign, Unit,
};
use crate::module::{ModuleContext, ModuleRegistry, ModuleSchema, ParamSpec};
use crate::profile::{ArtProfile, LoadedProfile, ProfileSet};
use std::collections::BTreeMap;
use thrum_gen_core::{JointKind, Tissue};

pub const STORYBOOK: &str = include_str!("../../../assets/gen/profiles/storybook.json");

pub fn storybook() -> LoadedProfile {
    ArtProfile::from_json(STORYBOOK).unwrap_or_else(|e| panic!("storybook profile loads: {e:?}"))
}

pub fn profiles() -> ProfileSet {
    let mut set = ProfileSet::new();
    set.insert(storybook());
    set
}

pub fn part(s: &str) -> PartId {
    PartId::new(s).unwrap()
}

fn structure(s: &str, p: &str) -> Binding {
    Binding::Structure { structure: s.into(), param: p.into() }
}
fn feature(part: &str, field: &str) -> Binding {
    Binding::Part { node: "{node}".into(), part: part.into(), field: field.into() }
}
fn form(control: &str) -> Binding {
    Binding::Form { chain: "trunk".into(), region: "{leaf}".into(), control: control.into() }
}
fn motion(key: &str) -> Binding {
    Binding::Motion { key: key.into() }
}

fn spec(name: &str, unit: Unit, range: (f32, f32), default: f32, binding: Binding) -> ParamSpec {
    ParamSpec { name: name.into(), unit, range: Band(range.0, range.1), default, binding }
}

fn module(id: &str, classes: &[RegionClass], params: Vec<ParamSpec>) -> ModuleSchema {
    ModuleSchema::new(ModuleId::new(id).unwrap(), ModuleContext { classes: classes.to_vec(), structures: Vec::new() }, params)
}

pub fn registry() -> ModuleRegistry {
    use RegionClass::*;
    use Unit::*;
    let mut r = ModuleRegistry::new();
    for m in [
        module("body", &[Trunk], vec![spec("stance_width", Ratio, (0.6, 1.6), 1.0, structure("torso", "stance_width"))]),
        module(
            "quadruped_trunk",
            &[Trunk],
            vec![
                spec("round_top", Exponent, (1.5, 4.0), 2.2, form("round_top")),
                spec("round_bottom", Exponent, (1.5, 4.0), 2.2, form("round_bottom")),
                spec("plane", Fraction, (0.0, 1.0), 0.2, form("plane")),
                spec("depth", Ratio, (0.6, 1.6), 1.0, structure("torso", "depth")),
            ],
        ),
        module("neck", &[Neck], vec![spec("length", Ratio, (0.5, 1.6), 1.0, structure("neck", "length"))]),
        module(
            "skull",
            &[Head],
            vec![spec("size", Ratio, (0.6, 1.6), 1.0, structure("head", "size")), spec("tilt", Degrees, (-30.0, 30.0), 0.0, motion("head.tilt"))],
        ),
        module(
            "muzzle",
            &[Face],
            vec![spec("length", Ratio, (0.4, 1.6), 1.0, feature("muzzle", "length")), spec("width", Ratio, (0.5, 1.5), 1.0, feature("muzzle", "width"))],
        ),
        module("eye_socket", &[Face], vec![spec("size", Ratio, (0.5, 1.8), 1.0, feature("eye", "size"))]),
        module(
            "ear.floppy",
            &[Appendage],
            vec![
                spec("length", Ratio, (0.5, 1.8), 1.0, feature("ear", "length")),
                spec("droop", Fraction, (0.0, 1.0), 0.6, feature("ear", "droop")),
                spec("lift", Fraction, (0.0, 1.0), 0.3, feature("ear", "lift")),
            ],
        ),
        module(
            "ear.pricked",
            &[Appendage],
            vec![
                spec("length", Ratio, (0.5, 1.8), 1.0, feature("ear", "length")),
                spec("lift", Fraction, (0.0, 1.0), 0.6, feature("ear", "lift")),
                spec("tip", Fraction, (0.0, 1.0), 0.5, feature("ear", "tip")),
            ],
        ),
        module(
            "vertebrate_limb",
            &[Limb],
            vec![
                spec("length", Ratio, (0.6, 1.5), 1.0, structure("leg.front", "length")),
                spec("girth", Ratio, (0.6, 1.6), 1.0, structure("leg.front", "girth")),
            ],
        ),
        module(
            "paw",
            &[Extremity],
            vec![spec("toes", Count, (3.0, 5.0), 4.0, feature("paw", "toes")), spec("spread", Fraction, (0.0, 1.0), 0.3, feature("paw", "spread"))],
        ),
        module(
            "tail",
            &[Appendage],
            vec![
                spec("length", Ratio, (0.3, 2.0), 1.0, structure("tail", "length")),
                spec("lift", Fraction, (0.0, 1.0), 0.4, motion("tail.lift")),
                spec("bounce", Ratio, (0.2, 2.0), 1.0, motion("tail.bounce")),
            ],
        ),
        module("tail_tip", &[Appendage], vec![spec("tuft", Fraction, (0.0, 1.0), 0.5, feature("tip", "tuft"))]),
    ] {
        r.register(m).unwrap();
    }
    r
}

/// A part declaration with every parameter at its schema default (source `Species`), except
/// the given overrides.
#[allow(clippy::too_many_arguments)]
fn declare(
    reg: &ModuleRegistry,
    module: &str,
    id: &str,
    level: FormLevel,
    class: RegionClass,
    node: &str,
    protected: bool,
    overrides: &[(&str, f32, Source)],
) -> PartDeclaration {
    let schema = reg.get(&ModuleId::new(module).unwrap()).unwrap();
    let probe = Part {
        id: part(id),
        level,
        class,
        module: schema.id.clone(),
        anatomy: vec![node.to_string()],
        params: BTreeMap::new(),
        shape: BTreeMap::new(),
        protected,
        corrections: Vec::new(),
    };
    let params = schema
        .params
        .iter()
        .map(|s| {
            let (value, source) = overrides.iter().find(|o| o.0 == s.name).map_or((s.default, Source::Species), |o| (o.1, o.2.clone()));
            (s.name.clone(), ParamDeclaration { value, range: s.range, unit: s.unit, source, binding: s.binding.instantiate(&probe) })
        })
        .collect();
    PartDeclaration { id: part(id), level, class, anatomy: vec![node.to_string()], params, protected }
}

fn rel(kind: RelationKind, a: &str, b: &str) -> Relation {
    Relation::new(kind, part(a), part(b))
}

fn mirrors(a: &str, b: &str) -> Relation {
    rel(RelationKind::Mirrors { plane: MirrorPlane::Sagittal }, a, b)
}

pub fn derive_input() -> DeriveInput {
    use FormLevel::*;
    use RegionClass::*;
    let reg = registry();
    let d =
        |module: &str, parts: Vec<PartDeclaration>, relations: Vec<Relation>| ModuleDeclaration { module: ModuleId::new(module).unwrap(), parts, relations };
    let arch = Source::Archetype;
    let declarations = vec![
        d("body", vec![declare(&reg, "body", "body", Primary, Trunk, "torso", false, &[])], vec![]),
        d(
            "quadruped_trunk",
            vec![declare(
                &reg,
                "quadruped_trunk",
                "body/trunk",
                Primary,
                Trunk,
                "torso",
                false,
                &[("round_top", 2.6, arch.clone()), ("round_bottom", 2.2, arch.clone()), ("plane", 0.3, arch.clone())],
            )],
            vec![rel(RelationKind::EmergesFrom { region: "core".into() }, "body/trunk", "body")],
        ),
        d(
            "neck",
            vec![declare(&reg, "neck", "body/neck", Secondary, Neck, "neck", false, &[])],
            vec![rel(RelationKind::ContinuesFrom, "body/neck", "body/trunk")],
        ),
        d(
            "skull",
            vec![declare(&reg, "skull", "head", Primary, Head, "head", true, &[])],
            vec![
                rel(RelationKind::ContinuesFrom, "head", "body/neck"),
                rel(RelationKind::FlowsInto { continuity: Continuity::G2 }, "body/neck", "head"),
                rel(RelationKind::ProportionalTo { quantity: "mass".into(), ratio: 0.04, band: 0.02 }, "head", "body/trunk"),
            ],
        ),
        d(
            "muzzle",
            vec![declare(&reg, "muzzle", "head/muzzle", Secondary, Face, "head", false, &[])],
            vec![rel(RelationKind::EmergesFrom { region: "face".into() }, "head/muzzle", "head")],
        ),
        d(
            "eye_socket",
            vec![
                declare(&reg, "eye_socket", "head/eye.left", Tertiary, Face, "eye.left", true, &[]),
                declare(&reg, "eye_socket", "head/eye.right", Tertiary, Face, "eye.right", true, &[]),
            ],
            vec![
                rel(RelationKind::AttachedTo { region: "orbit".into(), depth: 0.3 }, "head/eye.left", "head"),
                rel(RelationKind::AttachedTo { region: "orbit".into(), depth: 0.3 }, "head/eye.right", "head"),
                rel(RelationKind::Encloses, "head", "head/eye.left"),
                rel(RelationKind::Encloses, "head", "head/eye.right"),
                mirrors("head/eye.right", "head/eye.left"),
            ],
        ),
        d(
            "ear.floppy",
            vec![
                declare(&reg, "ear.floppy", "head/ear.left", Secondary, Appendage, "ear.left", false, &[]),
                declare(&reg, "ear.floppy", "head/ear.right", Secondary, Appendage, "ear.right", false, &[]),
            ],
            vec![
                rel(RelationKind::AttachedTo { region: "crown".into(), depth: 0.2 }, "head/ear.left", "head"),
                rel(RelationKind::AttachedTo { region: "crown".into(), depth: 0.2 }, "head/ear.right", "head"),
                mirrors("head/ear.right", "head/ear.left"),
            ],
        ),
        d(
            "vertebrate_limb",
            vec![
                declare(&reg, "vertebrate_limb", "limb.fore.left", Primary, Limb, "leg.front.left", false, &[]),
                declare(&reg, "vertebrate_limb", "limb.fore.right", Primary, Limb, "leg.front.right", false, &[]),
            ],
            vec![
                rel(RelationKind::EmergesFrom { region: "shoulder".into() }, "limb.fore.left", "body/trunk"),
                rel(RelationKind::EmergesFrom { region: "shoulder".into() }, "limb.fore.right", "body/trunk"),
                rel(RelationKind::Supports, "limb.fore.left", "body/trunk"),
                rel(RelationKind::Supports, "limb.fore.right", "body/trunk"),
                mirrors("limb.fore.right", "limb.fore.left"),
            ],
        ),
        d(
            "paw",
            vec![
                declare(&reg, "paw", "limb.fore.left/paw", Tertiary, Extremity, "leg.front.left", false, &[]),
                declare(&reg, "paw", "limb.fore.right/paw", Tertiary, Extremity, "leg.front.right", false, &[]),
            ],
            vec![
                rel(RelationKind::ContinuesFrom, "limb.fore.left/paw", "limb.fore.left"),
                rel(RelationKind::ContinuesFrom, "limb.fore.right/paw", "limb.fore.right"),
                mirrors("limb.fore.right/paw", "limb.fore.left/paw"),
            ],
        ),
        d(
            "tail",
            vec![declare(&reg, "tail", "tail", Primary, Appendage, "tail", false, &[])],
            vec![rel(RelationKind::ContinuesFrom, "tail", "body/trunk"), rel(RelationKind::TapersToward { ratio: 0.4 }, "tail", "tail/tip")],
        ),
        d(
            "tail_tip",
            vec![declare(&reg, "tail_tip", "tail/tip", Secondary, Appendage, "tail", false, &[])],
            vec![rel(RelationKind::ContinuesFrom, "tail/tip", "tail")],
        ),
    ];
    let f = |pairs: &[(&str, f32)]| pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect::<BTreeMap<String, f32>>();
    DeriveInput {
        identity: IdentityInput {
            species: "quadruped.lurra".into(),
            species_revision: 3,
            creature_id: "cr-0123456789abcdef".into(),
            seed: 42,
            lineage: vec!["soft".into(), "keen".into()],
            inherited: f(&[("shape.round", 0.8), ("shape.heft", 0.5), ("shape.taper", 0.4), ("shape.flow", 0.5), ("shape.angular", 0.2), ("body_size", 0.6)]),
            acquired: Vec::new(),
        },
        personality: f(&[("curiosity", 0.6), ("boldness", 0.5), ("energy", 0.5), ("calm", 0.5), ("sociability", 0.5), ("affection", 0.5)]),
        archetype: ArchetypeInput {
            id: "soft".into(),
            targets: f(&[("heads_tall", 2.3), ("leg_clearance", 0.48)]),
            forms: BTreeMap::from([("chest".to_string(), f(&[("round_top", 2.2), ("plane", 0.2)]))]),
            gesture: [[0.0, 0.0], [0.9, 0.02], [1.05, 0.85], [1.55, 0.75]],
            motif: "ears".into(),
            designs: BTreeMap::from([("ear".to_string(), "round".to_string())]),
            palettes: vec!["sand".into()],
        },
        development: DevelopmentInput { tick: 200, stage: "juvenile".into(), growth: 0.6, maturation: 0.5, elder: 0.0, adaptations: BTreeMap::new() },
        declarations,
        surface: SurfaceDesign {
            palette: "sand".into(),
            regions: BTreeMap::from([(part("head/muzzle"), MaterialRegion { tissue: Tissue::Soft, zone: "muzzle".into(), roughness: 0.7 })]),
            markings: vec![MarkingElement { id: "mask".into(), kind: "mask".into(), anchor: part("head/muzzle"), strength: 0.6, color: "#553322".into() }],
            values: BTreeMap::from([("roughness.coat".to_string(), serde_json::json!(0.75))]),
            aging: Vec::new(),
        },
        behavior: DeformationDesign {
            joints: BTreeMap::from([(
                part("limb.fore.left"),
                JointRange { kind: JointKind::Ball, min_deg: [-60.0, -10.0, -10.0], max_deg: [40.0, 10.0, 10.0] },
            )]),
            soft_tissue: BTreeMap::from([(part("body/trunk"), 0.3)]),
            facial: BTreeMap::from([("blink".to_string(), 1.0)]),
            springs: BTreeMap::from([(part("tail"), Spring { stiffness: 30.0, damping: 4.0 })]),
        },
        profile: storybook(),
    }
}

/// The fixture's default design.
pub fn design() -> CreatureDesign {
    derive(&derive_input()).expect("fixture declarations are consistent")
}
