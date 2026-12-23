//! The shoulder transition: where a forelimb or arm emerges from the chest, the scapula riding
//! up the body wall toward the withers and the pectoral reaching under to the sternum.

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

/// Scapula: from the point of the shoulder up the body wall toward the withers.
pub(crate) fn scapula(fr: &LimbFrame, ctx: &Ctx) -> Mass {
    let (r, m, pts) = (fr.l.radii, fr.m, fr.pts);
    let reach = fr.top - pts[0];
    let along = normalize_or(reach, Vec3::Y);
    let c = pts[0] + reach * 0.45 + fr.xo * (0.3 * r[0][0]) + fr.trunk_y * (0.12 * fr.l.lens[0]);
    let radii = [r[0][0] * (0.7 + 0.4 * m), reach.length() * 0.6 + 0.25 * r[0][1], r[0][1] * (1.1 + 0.5 * m)];
    muscle(ctx, "scapula", 0, c, radii, basis(along, fr.trunk_y), "limb_upper").bind_parent(0.6)
}

/// Pectoral: from the upper arm to the sternum.
pub(crate) fn pectoral(fr: &LimbFrame, ctx: &Ctx) -> Mass {
    let (r, m, pts) = (fr.l.radii, fr.m, fr.pts);
    let c = pts[0].lerp(fr.under, 0.45);
    let radii = [r[0][0] * (0.7 + 0.3 * m), r[0][1] * (0.8 + 0.3 * m), r[0][0] * (0.8 + 0.3 * m)];
    muscle(ctx, "pectoral", 0, c, radii, basis(fr.trunk_y, Vec3::Y), "chest").bind_parent(0.55)
}

// ------------------------------------------------------------------ module

/// The shoulder transition of fore limbs and arms: the scapula and pectoral masses bridging into
/// the chest, the girdle sections where the limb's form leaves the trunk, and the trunk station
/// over the shoulders (withers) they fill out.
pub(crate) struct ShoulderTransition;
pub(crate) static MODULE: ShoulderTransition = ShoulderTransition;

/// The trunk station over the shoulders.
fn withers(biped: bool) -> &'static str {
    if biped {
        "shoulders"
    } else {
        "withers"
    }
}

fn applies(role: &str) -> bool {
    matches!(LimbForm::of(role), LimbForm::Front | LimbForm::Arm)
}

impl ConstructionModule for ShoulderTransition {
    fn id(&self) -> ModuleId {
        ModuleId::new("shoulder_transition").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Limb], structures: vec![StructureKind::Limb] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("volume", Ratio, (0.2, 5.0), 1.0, form_binding("trunk", "withers", "volume")),
            spec("size", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "scapula", "size")),
            spec("girdle", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "girdle", "size")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in cx.graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb && applies(&n.role)) {
            let base = limb_part(&n.id);
            let (Some(id), Some(limb)) = (pid(&format!("{base}/shoulder")), pid(&base)) else { continue };
            out.parts.push(declare_part(
                &schema,
                id.clone(),
                FormLevel::Secondary,
                RegionClass::Limb,
                vec![n.id.clone()],
                false,
                vec![
                    ("volume", 1.0, Source::Species, form_binding("trunk", withers(cx.plan.biped), "volume")),
                    ("size", 1.0, Source::Species, part_binding(&n.id, "scapula", "size")),
                    ("girdle", 1.0, Source::Species, part_binding(&n.id, "girdle", "size")),
                ],
            ));
            out.relations.push(Relation::new(RelationKind::EmergesFrom { region: "girdle".into() }, id, limb));
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        // Refines the limb piece `vertebrate_limb` built: the revised scapula size.
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        if !applies(&st.structure.role) {
            return Ok(Built::none());
        }
        let Some(piece) = st.out.as_mut() else { return Ok(Built::none()) };
        if let Some(k) = size_override(st.ctx.applied, st.node, "scapula") {
            let along = piece.segments.first().map_or(Vec3::Y, |s| normalize_or(v3(s.end) - v3(s.start), Vec3::Y));
            scale_masses(piece, "scapula", along, [k; 3]);
        }
        Ok(Built { tags: vec![(Item::Blob("scapula".into()), FormLevel::Secondary), (Item::Blob("pectoral".into()), FormLevel::Secondary)] })
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let i = node_index(graph, part.anatomy.first()?)?;
        let mut g = PartGeom::of_blobs(graph, i, &|b| b.name == "scapula" || b.name == "pectoral")?;
        // It starts at the shoulder joint, where the limb leaves the trunk.
        if let Some(s) = graph.nodes[i].segments.first() {
            g.root = v3(s.start);
        }
        Some(g)
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        for part in cx.parts() {
            let Some(n) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)).map(|i| &cx.graph.nodes[i]) else { continue };
            // The scapula bridges into the trunk: it is bound to the bone the limb hangs from.
            let bridged = n.blobs.iter().any(|b| b.name == "scapula" && b.bind2.as_ref().is_some_and(|m| Some(&m.node) == n.parent.as_ref()));
            if !bridged {
                out.push(
                    module_finding(
                        &cx.module,
                        "bridge",
                        &part.id,
                        Category::Deformation,
                        format!("the scapula of `{}` does not bridge into the trunk", part.id),
                    )
                    .evidence(measured("scapula bridged", 0.0, (1.0, 1.0))),
                );
            }
        }
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
