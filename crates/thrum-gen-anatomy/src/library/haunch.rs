//! The haunch: the gluteal mass over the hip, rising toward the croup, and the trunk's haunch
//! station it fills out.

use crate::geom::*;
use crate::library::vertebrate_limb::{muscle, LimbForm, LimbFrame};
use crate::library::{
    declare_part, form_binding, limb_part, measured, mirror_relations, module_finding, node_index, part_binding, pid, scale_masses, size_override, spec, Built,
    ConstructionModule, DeclareCtx, Declared, DeformationSpec, Item, PartGeom, Stage, ValidateCtx,
};
use crate::piece::{Ctx, Mass};
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, Result, StructureKind};
use thrum_gen_design::{Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, Part, RegionClass, Relation, RelationKind, Source, Unit};

/// Haunch (gluteals): from the hip joint up and back toward the croup.
pub(crate) fn haunch_mass(fr: &LimbFrame, ctx: &Ctx) -> Mass {
    let (r, m, pts) = (fr.l.radii, fr.m, fr.pts);
    let reach = fr.top - pts[0];
    let along = normalize_or(reach, Vec3::Y);
    let c = pts[0] + reach * 0.35 + fr.trunk_y * (0.05 * fr.l.lens[0]);
    let radii = [r[0][0] * (0.6 + 0.4 * m), reach.length() * 0.5 + 0.15 * r[0][1], r[0][1] * (0.8 + 0.4 * m)];
    muscle(ctx, "haunch", 0, c, radii, basis(along, fr.trunk_y), "limb_upper").bind_parent(0.55)
}

// ------------------------------------------------------------------ module

/// The haunch of hind limbs and legs: the gluteal mass bridging into the rump and the trunk's
/// haunch station (pelvis on a biped) it fills out.
pub(crate) struct Haunch;
pub(crate) static MODULE: Haunch = Haunch;

/// The trunk station over the hips.
fn station(biped: bool) -> &'static str {
    if biped {
        "pelvis"
    } else {
        "haunch"
    }
}

fn applies(role: &str) -> bool {
    matches!(LimbForm::of(role), LimbForm::Hind | LimbForm::Leg)
}

impl ConstructionModule for Haunch {
    fn id(&self) -> ModuleId {
        ModuleId::new("haunch").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Limb], structures: vec![StructureKind::Limb] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("volume", Ratio, (0.2, 5.0), 1.0, form_binding("trunk", "haunch", "volume")),
            spec("size", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "haunch", "size")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in cx.graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb && applies(&n.role)) {
            let base = limb_part(&n.id);
            let (Some(id), Some(hip)) = (pid(&format!("{base}/haunch")), pid(&format!("{base}/hip"))) else { continue };
            out.parts.push(declare_part(
                &schema,
                id.clone(),
                FormLevel::Secondary,
                RegionClass::Limb,
                vec![n.id.clone()],
                false,
                vec![
                    ("volume", 1.0, Source::Species, form_binding("trunk", station(cx.plan.biped), "volume")),
                    ("size", 1.0, Source::Species, part_binding(&n.id, "haunch", "size")),
                ],
            ));
            out.relations.push(Relation::new(RelationKind::EmergesFrom { region: "croup".into() }, id, hip));
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        // Refines the limb piece `vertebrate_limb` built: the revised haunch mass.
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        if !applies(&st.structure.role) {
            return Ok(Built::none());
        }
        let Some(piece) = st.out.as_mut() else { return Ok(Built::none()) };
        if let Some(k) = size_override(st.ctx.applied, st.node, "haunch") {
            let along = piece.segments.first().map_or(Vec3::Y, |s| normalize_or(v3(s.end) - v3(s.start), Vec3::Y));
            scale_masses(piece, "haunch", along, [k; 3]);
        }
        Ok(Built { tags: vec![(Item::Blob("haunch".into()), FormLevel::Secondary)] })
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let i = node_index(graph, part.anatomy.first()?)?;
        let mut g = PartGeom::of_blobs(graph, i, &|b| b.name == "haunch")?;
        // It rises from the hip joint toward the croup.
        if let Some(s) = graph.nodes[i].segments.first() {
            g.root = v3(s.start);
        }
        Some(g)
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        let rump = cx.graph.form.as_ref().and_then(|f| f.chains.iter().find(|c| c.id == "trunk"));
        for part in cx.parts() {
            let Some(i) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)) else { continue };
            let Some(g) = PartGeom::of_blobs(cx.graph, i, &|b| b.name == "haunch") else { continue };
            // The haunch mass sits at the rump: its centre lies within the trunk's sections, or
            // at most one of its own radii outside them.
            if let Some(t) = rump {
                let d = crate::library::sections_distance(&t.sections, g.root);
                if d > g.size {
                    out.push(
                        module_finding(&cx.module, "at_rump", &part.id, Category::Anatomy, format!("`{}` stands away from the rump", part.id))
                            .evidence(measured("haunch centre outside the trunk (m)", d, (f32::MIN, g.size))),
                    );
                }
            }
        }
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
