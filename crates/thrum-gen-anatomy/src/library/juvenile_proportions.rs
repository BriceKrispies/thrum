//! Juvenile proportions: the proportion rules of the archetype solve (`ProportionalTo`
//! relations) and how the young differ from them (the species' juvenile offsets, fading with
//! growth).

use crate::design::{scale, Family};
use crate::library::{
    declare_part, measured, module_finding, pid, spec, structure_binding, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec, PartGeom, Stage,
    ValidateCtx, DESIGN_STRUCTURE,
};
use crate::overrides::Applied;
use crate::spec::Params;
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, Result, StructureKind};
use thrum_gen_design::{Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, Part, RegionClass, Relation, RelationKind, Source, Unit};

/// Head-to-trunk ratio a juvenile may exceed the family band by (fraction of the band's top, at growth 0).
pub(crate) const JUVENILE_HEAD_ALLOWANCE: f32 = 1.0;
/// Trunk depth a juvenile may exceed the family band by (at growth 0).
pub(crate) const JUVENILE_DEPTH_ALLOWANCE: f32 = 0.06;

/// The solve's youth: `1 - growth`, or the revised value.
pub(crate) fn youth(growth: f32, applied: &Applied) -> f32 {
    match applied.youth {
        Some(a) => a.apply(1.0 - growth).clamp(0.0, 1.0),
        None => 1.0 - growth,
    }
}

/// The juvenile offset of an archetype target.
pub(crate) fn target_offset(family: &Family, name: &str, young: f32) -> f32 {
    family.young(name) * young
}

/// The young have shorter muzzles and larger eyes than their adult proportions give.
pub(crate) fn young_head(params: &mut [Option<Params>], i: usize, family: &Family, young: f32) {
    scale(params, i, &["muzzle_length"], (1.0 + family.young("muzzle_length") * young).max(0.3));
    scale(params, i, &["eye_size"], (1.0 + family.young("eye_size") * young).max(0.3));
}

/// The proportion rules declared as relations: `(solve target, part a, part b)`, `a`'s measured
/// quantity being the ratio times `b`'s. `{fore}`/`{hind}` stand for the fore and hind limbs.
const PROPORTIONS: [(&str, &str, &str); 12] = [
    ("neck_trunk", "body/neck", "body/trunk"),
    ("tail_body", "tail", "body/trunk"),
    ("heads_tall", "body", "head"),
    ("head_mass", "head", "body/trunk"),
    ("haunch_mass", "body/trunk/pelvis", "body/trunk/ribcage"),
    ("trunk_depth", "body/trunk/ribcage", "body/trunk"),
    ("leg_clearance", "body/trunk/waist", "body/trunk"),
    ("hind_fore", "{hind}", "{fore}"),
    ("limb_girth", "{fore}", "body/trunk/ribcage"),
    ("ear_head", "head/ear.left", "head"),
    ("ear_head", "head/ear.right", "head"),
    ("horn_head", "head/horn.left", "head"),
];

// ------------------------------------------------------------------ module

pub(crate) struct JuvenileProportions;
pub(crate) static MODULE: JuvenileProportions = JuvenileProportions;

impl ConstructionModule for JuvenileProportions {
    fn id(&self) -> ModuleId {
        ModuleId::new("juvenile_proportions").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Trunk], structures: Vec::new() }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        vec![spec("youth", Unit::Fraction, (0.0, 1.0), 0.0, structure_binding(DESIGN_STRUCTURE, "youth"))]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let mut out = Declared::default();
        let Some(body) = pid("body") else { return out };
        let torso = cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Torso).map(|n| n.id.clone()).into_iter().collect();
        out.parts.push(declare_part(
            &self.schema(),
            body,
            FormLevel::Primary,
            RegionClass::Trunk,
            torso,
            false,
            vec![("youth", (1.0 - cx.growth).clamp(0.0, 1.0), Source::Development, structure_binding(DESIGN_STRUCTURE, "youth"))],
        ));
        let Some(design) = cx.graph.design.as_ref() else { return out };
        let archetype = cx.species.archetypes.iter().find(|a| a.id == design.archetype);
        let first = |prefix: &str| cx.known.iter().find(|p| p.as_str().starts_with(prefix) && !p.as_str().contains('/')).cloned();
        let (fore, hind) = if cx.plan.biped { (first("limb.arm."), first("limb.leg.")) } else { (first("limb.fore."), first("limb.hind.")) };
        for (quantity, a, b) in PROPORTIONS {
            let resolve = |s: &str| match s {
                "{fore}" => fore.clone(),
                "{hind}" => hind.clone(),
                other => pid(other),
            };
            let (Some(a), Some(b)) = (resolve(a), resolve(b)) else { continue };
            let solved = archetype.is_some_and(|x| x.targets.contains_key(quantity));
            let Some(ratio) = design.ratios.get(quantity).copied() else { continue };
            if !solved || !(cx.known.contains(&a) || a.as_str() == "body") || !cx.known.contains(&b) || !(1.0e-3..=1.0e3).contains(&ratio) {
                continue;
            }
            let band = (0.1 * ratio).max(0.02);
            out.relations.push(Relation::new(RelationKind::ProportionalTo { quantity: quantity.to_string(), ratio, band }, a, b));
        }
        out
    }

    fn build(&self, _stage: Stage<'_, '_>) -> Result<Built> {
        // The proportion rules act inside the archetype solve (`youth`, `target_offset`,
        // `young_head`, revised targets), before any node is built.
        Ok(Built::none())
    }

    fn realize(&self, _part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let root = graph.nodes.first()?.segments.first().map(|s| Vec3::from_array(s.start))?;
        Some(PartGeom {
            root,
            tip: root,
            dir: Vec3::Z,
            size: 0.5 * (graph.bounds_max[1] - graph.bounds_min[1]).max(1e-6),
            node: None,
            segments: None,
            blobs: None,
            sections: Vec::new(),
            head_form: false,
        })
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        // The youth the design was derived with is the creature's development state.
        for part in cx.parts() {
            let Some(p) = part.params.get("youth") else { continue };
            let expected = (1.0 - cx.design.identity.growth).clamp(0.0, 1.0);
            if (p.base - expected).abs() > 1.0e-4 {
                out.push(
                    module_finding(&cx.module, "youth", &part.id, Category::Anatomy, "the design's youth does not follow its growth".into())
                        .evidence(measured("youth", p.base, (expected, expected))),
                );
            }
        }
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
