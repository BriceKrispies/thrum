//! The design lift (docs/design-ir.md, section 1): the default [`CreatureDesign`] as a pure
//! function of identity, archetype, development, the construction modules' declarations and the
//! art profile.
//!
//! [`DeriveInput`] is plain data, so this crate does not depend on the anatomy. The anatomy crate
//! fills it after its first compile: identity and development from the creature document, the
//! archetype from the species and the solved `Design`, and one [`ModuleDeclaration`] per
//! construction module with the parts, relations and parameters it owns.

use crate::grammar::resolve_shape;
use crate::id::{Impression, ModuleId, PartId, RelationId};
use crate::identity::measure_signature;
use crate::ir::{
    AcquiredTrait, Band, Binding, BodyPlanGraph, CreatureDesign, DeformationDesign, Focal, FormLevel, Identity, IdentitySignature, Intent, NegativeSpace,
    Param, Part, RegionClass, Relation, ShapeLanguage, SilhouetteIntent, Source, SurfaceDesign, Unit, DESIGN_SCHEMA,
};
use crate::profile::LoadedProfile;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use thrum_gen_core::species::Archetype;
use thrum_gen_core::{Design, DevelopmentState};

/// Who the creature is (development state comes separately in [`DevelopmentInput`]).
#[derive(Clone, Debug, PartialEq)]
pub struct IdentityInput {
    pub species: String,
    pub species_revision: u32,
    pub creature_id: String,
    pub seed: u64,
    /// Shape families, primary first.
    pub lineage: Vec<String>,
    /// Genetic trait values (`shape.<axis>` included).
    pub inherited: BTreeMap<String, f32>,
    pub acquired: Vec<AcquiredTrait>,
}

/// The archetype the creature follows, with the solved values where the anatomy has them.
#[derive(Clone, Debug, PartialEq)]
pub struct ArchetypeInput {
    pub id: String,
    /// Ratio targets; solved ratios replace the sheet's target values.
    pub targets: BTreeMap<String, f32>,
    /// Form profiles by region, then control.
    pub forms: BTreeMap<String, BTreeMap<String, f32>>,
    pub gesture: [[f32; 2]; 4],
    pub motif: String,
    pub designs: BTreeMap<String, String>,
    pub palettes: Vec<String>,
}

impl ArchetypeInput {
    /// From the species' character sheet and, when available, the anatomy's solved design
    /// (whose measured ratios, motif and part designs take precedence).
    pub fn from_core(archetype: &Archetype, solved: Option<&Design>) -> ArchetypeInput {
        let mut targets: BTreeMap<String, f32> = archetype.targets.iter().map(|(k, t)| (k.clone(), t.value.to_f32())).collect();
        let mut motif = archetype.motif.clone();
        let mut designs = archetype.designs.clone();
        if let Some(d) = solved {
            targets.extend(d.ratios.iter().map(|(k, v)| (k.clone(), *v)));
            if !d.motif.is_empty() {
                motif = d.motif.clone();
            }
            designs.extend(d.designs.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        ArchetypeInput {
            id: archetype.id.clone(),
            targets,
            forms: archetype.forms.iter().map(|(r, c)| (r.clone(), c.iter().map(|(k, v)| (k.clone(), v.to_f32())).collect())).collect(),
            gesture: archetype.gesture.map(|p| p.map(|x| x.to_f32())),
            motif,
            designs,
            palettes: archetype.palettes.clone(),
        }
    }
}

/// Development state the design reads.
#[derive(Clone, Debug, PartialEq)]
pub struct DevelopmentInput {
    pub tick: u64,
    pub stage: String,
    pub growth: f32,
    pub maturation: f32,
    pub elder: f32,
    pub adaptations: BTreeMap<String, f32>,
}

impl From<&DevelopmentState> for DevelopmentInput {
    fn from(s: &DevelopmentState) -> Self {
        DevelopmentInput {
            tick: s.tick,
            stage: s.stage.clone(),
            growth: s.growth.to_f32(),
            maturation: s.maturation.to_f32(),
            elder: s.elder.to_f32(),
            adaptations: s.adaptations.iter().map(|(k, v)| (k.clone(), v.to_f32())).collect(),
        }
    }
}

/// A parameter as a construction module declares it for one part.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamDeclaration {
    pub value: f32,
    pub range: Band,
    pub unit: Unit,
    pub source: Source,
    pub binding: Binding,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PartDeclaration {
    pub id: PartId,
    pub level: FormLevel,
    pub class: RegionClass,
    pub anatomy: Vec<String>,
    pub params: BTreeMap<String, ParamDeclaration>,
    pub protected: bool,
}

/// Everything one construction module owns in this creature.
#[derive(Clone, Debug, PartialEq)]
pub struct ModuleDeclaration {
    pub module: ModuleId,
    pub parts: Vec<PartDeclaration>,
    pub relations: Vec<Relation>,
}

#[derive(Clone, Debug)]
pub struct DeriveInput {
    pub identity: IdentityInput,
    /// Personality axes `0..1` (`CreatureDocument.personality`).
    pub personality: BTreeMap<String, f32>,
    pub archetype: ArchetypeInput,
    pub development: DevelopmentInput,
    pub declarations: Vec<ModuleDeclaration>,
    pub surface: SurfaceDesign,
    pub behavior: DeformationDesign,
    pub profile: LoadedProfile,
}

/// Declarations that contradict each other.
#[derive(Clone, Debug, PartialEq)]
pub enum DeriveError {
    DuplicatePart { part: PartId, first: ModuleId, second: ModuleId },
    DuplicateRelation { relation: RelationId, first: ModuleId, second: ModuleId },
}

impl fmt::Display for DeriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeriveError::DuplicatePart { part, first, second } => write!(f, "part `{part}` is declared by both `{first}` and `{second}`"),
            DeriveError::DuplicateRelation { relation, first, second } => {
                write!(f, "relation `{relation}` is declared by both `{first}` and `{second}`")
            }
        }
    }
}
impl std::error::Error for DeriveError {}

/// The value of an impression-mapping input for this creature (0 when it has none).
fn input_value(input: &DeriveInput, name: &str) -> f32 {
    let dev = &input.development;
    match name {
        "growth" => return dev.growth,
        "maturation" => return dev.maturation,
        "elder" => return dev.elder,
        _ => {}
    }
    let Some((prefix, rest)) = name.split_once('.') else { return 0.0 };
    let flag = |b: bool| if b { 1.0 } else { 0.0 };
    match prefix {
        "personality" => input.personality.get(rest).copied().unwrap_or(0.0),
        "archetype" => flag(input.archetype.id == rest),
        "motif" => flag(input.archetype.motif == rest),
        "shape" => input.identity.inherited.get(name).copied().unwrap_or(0.0),
        "trait" => input.identity.inherited.get(rest).copied().unwrap_or(0.0),
        "adapt" => dev.adaptations.get(rest).copied().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Impression weights from the profile's mappings: `clamp(base + Σ w·input, 0, 1)`.
pub fn impressions(input: &DeriveInput) -> BTreeMap<Impression, f32> {
    input
        .profile
        .impressions
        .iter()
        .map(|(imp, m)| {
            let v = m.terms.iter().fold(m.base, |acc, (name, w)| acc + w * input_value(input, name));
            (imp.clone(), v.clamp(0.0, 1.0))
        })
        .collect()
}

fn shape_language(input: &DeriveInput) -> ShapeLanguage {
    let axis = |a: &str| input.identity.inherited.get(&format!("shape.{a}")).copied().unwrap_or(0.5).clamp(0.0, 1.0);
    ShapeLanguage {
        roundness: axis("round"),
        angularity: axis("angular"),
        taper: axis("taper"),
        heft: axis("heft"),
        flow: axis("flow"),
        gesture: input.archetype.gesture,
        proportions: input.archetype.targets.clone(),
    }
}

fn plan(input: &DeriveInput) -> Result<BodyPlanGraph, DeriveError> {
    let mut parts = BTreeMap::new();
    let mut owner: BTreeMap<PartId, ModuleId> = BTreeMap::new();
    let mut relations = Vec::new();
    let mut rel_owner: BTreeMap<RelationId, ModuleId> = BTreeMap::new();
    for decl in &input.declarations {
        for p in &decl.parts {
            if let Some(first) = owner.insert(p.id.clone(), decl.module.clone()) {
                return Err(DeriveError::DuplicatePart { part: p.id.clone(), first, second: decl.module.clone() });
            }
            let params =
                p.params.iter().map(|(name, d)| (name.clone(), Param::declared(d.value, d.range, d.unit, d.source.clone(), d.binding.clone()))).collect();
            parts.insert(
                p.id.clone(),
                Part {
                    id: p.id.clone(),
                    level: p.level,
                    class: p.class,
                    module: decl.module.clone(),
                    anatomy: p.anatomy.clone(),
                    params,
                    shape: BTreeMap::new(),
                    protected: p.protected,
                    corrections: Vec::new(),
                },
            );
        }
        for r in &decl.relations {
            if let Some(first) = rel_owner.insert(r.id.clone(), decl.module.clone()) {
                return Err(DeriveError::DuplicateRelation { relation: r.id.clone(), first, second: decl.module.clone() });
            }
            relations.push(r.clone());
        }
    }
    relations.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(BodyPlanGraph { parts, relations })
}

fn intent(input: &DeriveInput, plan: &BodyPlanGraph) -> Intent {
    let profile = &input.profile;
    let mut focal: Vec<Focal> = plan
        .parts
        .keys()
        .filter_map(|id| {
            let w = profile.detail.focal.iter().filter(|r| r.pattern.matches(id)).map(|r| r.weight).fold(0.0f32, f32::max);
            (w > 0.0).then(|| Focal { part: id.clone(), weight: w })
        })
        .collect();
    // Stable sort over id order: equal weights stay in id order.
    focal.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    let matching = |pattern: &crate::id::PartPattern| -> Vec<PartId> { plan.parts.keys().filter(|id| pattern.matches(id)).cloned().collect() };
    let must_read: BTreeSet<PartId> = profile.silhouette.must_read.iter().flat_map(matching).collect();
    let negative_spaces = profile
        .silhouette
        .negative_spaces
        .iter()
        .filter_map(|n| {
            let (a, b) = (matching(&n.a), matching(&n.b));
            (!a.is_empty() && !b.is_empty()).then(|| NegativeSpace { id: n.id.clone(), a, b, min_fraction: n.min_fraction })
        })
        .collect();
    Intent {
        impressions: impressions(input),
        shape_language: shape_language(input),
        focal,
        silhouette: SilhouetteIntent { must_read: must_read.into_iter().collect(), negative_spaces, max_lobes: profile.silhouette.max_lobes },
        detail: profile.detail.budgets.clone(),
    }
}

/// Derive the default design: identity, intent (impressions from the profile's mappings),
/// the declared plan, shape resolution under the profile, and the identity signature measured
/// from the resolved parameters.
pub fn derive(input: &DeriveInput) -> Result<CreatureDesign, DeriveError> {
    let plan = plan(input)?;
    let intent = intent(input, &plan);
    let dev = &input.development;
    let tolerance = input.profile.identity.tolerance;
    let unresolved = CreatureDesign {
        schema: DESIGN_SCHEMA.to_string(),
        identity: Identity {
            species: input.identity.species.clone(),
            species_revision: input.identity.species_revision,
            archetype: input.archetype.id.clone(),
            lineage: input.identity.lineage.clone(),
            creature_id: input.identity.creature_id.clone(),
            seed: input.identity.seed,
            tick: dev.tick,
            stage: dev.stage.clone(),
            growth: dev.growth,
            inherited: input.identity.inherited.clone(),
            acquired: input.identity.acquired.clone(),
            signature: IdentitySignature {
                archetype: input.archetype.id.clone(),
                palette: String::new(),
                markings: Vec::new(),
                protected: Vec::new(),
                values: BTreeMap::new(),
                tolerance,
            },
        },
        intent,
        plan,
        surface: input.surface.clone(),
        behavior: input.behavior.clone(),
        profile: input.profile.reference(),
        sculpt: Vec::new(),
        junctions: BTreeMap::new(),
    };
    let mut design = resolve_shape(&unresolved, &input.profile);
    design.identity.signature = measure_signature(&design, tolerance);
    Ok(design)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{derive_input, design, part, registry};

    #[test]
    fn derivation_is_deterministic_and_valid() {
        let a = design();
        let b = derive(&derive_input()).unwrap();
        assert_eq!(a.hash().unwrap(), b.hash().unwrap());
        a.validate(&registry()).unwrap();
        assert_eq!(a.schema, DESIGN_SCHEMA);
    }

    #[test]
    fn impressions_follow_the_profile_mapping() {
        let mut input = derive_input();
        input.development.growth = 0.25;
        let w = impressions(&input);
        assert_eq!(w[&Impression::new("juvenile").unwrap()], 0.75, "juvenile = 1 - growth in the storybook profile");
        input.development.growth = 1.0;
        assert_eq!(impressions(&input)[&Impression::new("juvenile").unwrap()], 0.0);
        input.personality.insert("curiosity".into(), 0.9);
        assert!(impressions(&input)[&Impression::new("curious").unwrap()] >= 0.9 - 1e-6);
    }

    #[test]
    fn younger_creatures_get_larger_heads_and_shorter_muzzles() {
        let mut young = derive_input();
        young.development.growth = 0.1;
        let mut adult = derive_input();
        adult.development.growth = 1.0;
        let (young, adult) = (derive(&young).unwrap(), derive(&adult).unwrap());
        let head = |d: &CreatureDesign| d.part(&part("head")).unwrap().shape[&crate::ir::ShapeAspect::Mass].value;
        let muzzle = |d: &CreatureDesign| d.part(&part("head/muzzle")).unwrap().params["length"].value;
        assert!(head(&young) > head(&adult));
        assert!(muzzle(&young) < muzzle(&adult));
    }

    #[test]
    fn signature_covers_protected_parts_markings_and_palette() {
        let d = design();
        let s = &d.identity.signature;
        assert!(s.protected.contains(&part("head/eye.left")));
        assert!(s.values.contains_key("param:head/eye.left#size"));
        assert!(!s.values.keys().any(|k| k.starts_with("param:tail#")), "unprotected parts are not in the signature");
        assert_eq!(s.palette, d.surface.palette);
        assert_eq!(s.markings, vec!["mask@head/muzzle".to_string()]);
        let eye = &s.values["param:head/eye.left#size"];
        let range = d.part(&part("head/eye.left")).unwrap().params["size"].range;
        assert!((eye.tolerance - s.tolerance * range.span()).abs() < 1e-6);
    }

    #[test]
    fn intent_lists_focal_parts_strongest_first_and_silhouette_features() {
        let d = design();
        let weights: Vec<f32> = d.intent.focal.iter().map(|f| f.weight).collect();
        assert!(weights.windows(2).all(|w| w[0] >= w[1]));
        assert_eq!(d.intent.focal[0].part, part("head/eye.left"));
        assert!(d.intent.silhouette.must_read.contains(&part("tail")));
        assert!(d.intent.silhouette.negative_spaces.iter().all(|n| !n.a.is_empty() && !n.b.is_empty()));
    }

    #[test]
    fn duplicate_declarations_are_refused() {
        let mut input = derive_input();
        let dup = input.declarations[0].clone();
        input.declarations.push(ModuleDeclaration { module: ModuleId::new("other").unwrap(), ..dup });
        assert!(matches!(derive(&input), Err(DeriveError::DuplicatePart { .. })));
    }
}
