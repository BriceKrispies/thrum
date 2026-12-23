//! Hands: palm, fingers and claws at the end of an arm.

use crate::geom::*;
use crate::library::paw::{declare_extremities, realize_extremity, scale_part, FootSpec};
use crate::library::vertebrate_limb::LimbForm;
use crate::library::{
    dims_override, measured, module_finding, node_index, part_binding, scale_masses, spec, structure_binding, Built, ConstructionModule, DeclareCtx, Declared,
    DeformationSpec, PartGeom, Stage, ValidateCtx,
};
use crate::piece::{Ctx, Mass, Piece};
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, PartKind, Result, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, ModuleContext, ModuleId, ParamSpec, RegionClass, Unit};

/// A hand: palm, fingers and claws at the end of an arm. Returns the palm centre.
pub(crate) fn hand(piece: &mut Piece, f: &FootSpec, ctx: &Ctx) -> Vec3 {
    let along = normalize_or(f.dir, Vec3::NEG_Y);
    let ax = basis(along, f.front);
    let w = f.fw;
    let palm = f.e + along * (0.3 * w);
    let rp = [0.55 * w, 0.45 * w, 0.32 * w];
    piece.mass(Mass::new("palm", 2, palm, rp, ax).tissue(Tissue::Soft, "foot").blend(ctx.soft(0.5 * rp[2])));
    let n = f.n;
    for i in 0..n {
        let a = if n > 1 { 0.75 * (i as f32 / (n - 1) as f32 - 0.5) } else { 0.0 };
        let dir = normalize_or(along * a.cos() + ax[2] * (0.25 * a.sin()) - ax[0] * a.sin(), along);
        let c = palm + dir * (0.5 * w);
        piece.landmark(&format!("toe.{i}"), c + dir * (0.18 * w), 2);
        let rf = [0.17 * w, 0.27 * w, 0.15 * w];
        piece.mass(Mass::new(format!("finger.{i}"), 2, c, rf, basis(dir, ax[2])).tissue(Tissue::Soft, "foot").blend(ctx.soft(0.45 * rf[0])));
        let cl = f.claw * 0.2 * w;
        if cl > 0.002 {
            let tip = c + dir * (0.85 * rf[1]);
            piece.part(
                &format!("claw.{i}"),
                PartKind::Claw,
                2,
                tip + dir * (0.5 * cl),
                basis(dir, ax[2]),
                [0.07 * w, 0.5 * cl, 0.07 * w],
                Tissue::Keratin,
                "claw",
                [0.5, 0.0, 0.0, 0.0],
            );
        }
    }
    palm
}

// ------------------------------------------------------------------ module

/// A hand at the end of an arm: the palm, the fingers and their claws.
pub(crate) struct Hand;
pub(crate) static MODULE: Hand = Hand;

impl ConstructionModule for Hand {
    fn id(&self) -> ModuleId {
        ModuleId::new("hand").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Extremity], structures: vec![StructureKind::Limb] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("breadth", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "breadth")),
            spec("length", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "length")),
            spec("height", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "height")),
            spec("claw", Ratio, (0.2, 5.0), 1.0, structure_binding("{node}", "claw_length")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let claw = |n: &AnatomyNode| vec![("claw", 1.0, structure_binding(&n.structure, "claw_length"))];
        declare_extremities(cx, "hand", &self.schema(), &|p| p.kind == PartKind::Claw, &claw, "palm")
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        // Refines the arm piece: the revised palm and claws.
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        if LimbForm::of(&st.structure.role) != LimbForm::Arm {
            return Ok(Built::none());
        }
        let Some(piece) = st.out.as_mut() else { return Ok(Built::none()) };
        if let Some(k) = dims_override(st.ctx.applied, st.node, "palm") {
            let along = piece.segments.last().map_or(Vec3::NEG_Y, |s| normalize_or(v3(s.end) - v3(s.start), Vec3::NEG_Y));
            // `scale_masses` reads `[width, length, height]`: breadth across, length along the arm.
            scale_masses(piece, "palm", along, k);
        }
        for p in piece.parts.iter_mut().filter(|p| p.kind == PartKind::Claw) {
            if let Some(k) = dims_override(st.ctx.applied, st.node, &p.name) {
                scale_part(p, k);
            }
        }
        Ok(Built::none())
    }

    fn realize(&self, part: &thrum_gen_design::Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        realize_extremity(part, graph, &|_| false, &["palm"])
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        for part in cx.parts().filter(|p| p.id.leaf() == "paw") {
            let Some(n) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)).map(|i| &cx.graph.nodes[i]) else { continue };
            // A hand has a palm and fingers.
            let fingers = n.blobs.iter().filter(|b| b.name.starts_with("finger.")).count();
            if fingers == 0 || !n.blobs.iter().any(|b| b.name == "palm") {
                out.push(
                    module_finding(&cx.module, "fingers", &part.id, Category::Anatomy, format!("`{}` has no palm and fingers", part.id)).evidence(measured(
                        "fingers",
                        fingers as f32,
                        (1.0, 5.0),
                    )),
                );
            }
        }
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
