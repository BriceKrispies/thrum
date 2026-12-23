//! Hooves: a pair of keratin walls standing on the ground at the end of the foot bone, with the
//! heel bulb, the coronet and the dewclaws.

use crate::geom::*;
use crate::library::paw::{declare_extremities, extremity_schema, grounded, realize_extremity, scale_cage, scale_part, FootSpec};
use crate::library::vertebrate_limb::LimbForm;
use crate::library::{dims_override, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec, PartGeom, Stage, ValidateCtx};
use crate::piece::{Ctx, Mass, Piece};
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Part, PartKind, Result, StructureKind, Tissue};
use thrum_gen_design::{Finding, ModuleContext, ModuleId, ParamSpec, RegionClass};

/// Build a cloven hoof on segment 2 and return its contact point.
pub(crate) fn hoof_foot(piece: &mut Piece, f: &FootSpec, ctx: &Ctx, pad_th: f32) -> Vec3 {
    let up = Vec3::Y;
    let fwd = Vec3::Z;
    let lat = Vec3::X;
    let ground = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
    let k = 0.75 + 0.5 * (f.shape.hoof - 0.5);
    let b = f.breadth;
    let hh = 0.26 * f.fw * k;
    let e = ground(f.e);
    // One cage per hoof: the hoof wall only, 0.8 as wide as it is long and 0.45 as high, wide
    // enough to wrap the end of the foot bone, standing on the ground (y = 0), the two walls
    // side by side with a narrow gap. Slightly broader at the ground than at the coronet
    // (docs/organism.md, section 12.6).
    let len = (0.64 * b * k).max(2.75 * f.r3[0]);
    let half = [0.4 * len, 0.5 * len, 0.225 * len];
    const WALL: [(f32, f32); 5] = [(0.8, 0.9), (1.0, 1.0), (1.0, 1.0), (0.95, 0.9), (0.75, 0.7)];
    for (i, sx) in [1.0f32, -1.0].into_iter().enumerate() {
        let c = Vec3::new(e.x + 0.44 * len * sx, half[2], e.z + 0.15 * b);
        let path: Vec<[f32; 3]> = (0..5).map(|j| [c.x, c.y, c.z - half[1] + len * j as f32 / 4.0]).collect();
        let sections: Vec<[f32; 2]> = WALL.iter().map(|(w, h)| [half[0] * w, half[2] * h]).collect();
        piece.parts.push(Part {
            name: format!("foot_cage.hoof.{i}"),
            kind: PartKind::FootCage,
            segment: 2,
            center: c.to_array(),
            axes: [lat.to_array(), fwd.to_array(), up.to_array()],
            size: half,
            tissue: Tissue::Keratin,
            zone: "hoof".to_string(),
            params: [1.0, 0.0, 0.0, 0.0],
            design: "hoof".to_string(),
            path,
            sections,
            profile: Vec::new(),
        });
        piece.landmark(&format!("toe.{i}"), c + fwd * (0.5 * len), 2);
    }
    let bulb = e - fwd * (0.12 * b) + up * pad_th;
    piece.mass(Mass::new("pad.bulb", 2, bulb, [0.32 * b, pad_th, 0.16 * b], [lat, up, fwd]).tissue(Tissue::Pad, "pad").blend(ctx.soft(0.5 * pad_th)));
    // The coronet sits on the end of the foot bone and overlaps the hoof tops.
    let cor = f.e + up * (0.3 * hh);
    let rc = [0.42 * b, 0.6 * hh, 0.36 * b];
    piece.mass(Mass::new("coronet", 2, cor, rc, [lat, up, fwd]).tissue(Tissue::Soft, "foot").blend(ctx.soft(0.5 * rc[1])));
    if f.dewclaw > 0.05 {
        let ks = 0.6 + 0.6 * f.dewclaw;
        for (i, sx) in [1.0f32, -1.0].into_iter().enumerate() {
            let c = e + lat * (0.16 * b * sx) + up * (2.0 * hh + 0.12 * f.fw) - fwd * (0.28 * b);
            let along = normalize_or(-up - fwd * 0.5, -up);
            let size = [0.06 * f.fw * ks, 0.07 * f.fw * ks, 0.05 * f.fw * ks];
            piece.part(&format!("dewclaw.{i}"), PartKind::Hoof, 2, c, basis(along, lat), size, Tissue::Keratin, "hoof", [0.5, 0.0, 0.0, 0.0]);
        }
    }
    bulb - up * pad_th
}

// ------------------------------------------------------------------ module

/// A cloven hoof: two keratin walls on the ground, the heel bulb, the coronet and the dewclaws.
pub(crate) struct Hoof;
pub(crate) static MODULE: Hoof = Hoof;

impl ConstructionModule for Hoof {
    fn id(&self) -> ModuleId {
        ModuleId::new("hoof").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Extremity], structures: vec![StructureKind::Limb] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        extremity_schema()
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let dew = |n: &AnatomyNode| crate::library::paw::extremity_extras(cx, n);
        let detail = |p: &Part| (p.kind == PartKind::FootCage && p.name.starts_with("foot_cage.hoof.")) || p.kind == PartKind::Hoof;
        declare_extremities(cx, "hoof", &self.schema(), &detail, &dew, "hoof")
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        // Refines the limb piece: the revised hoof (both walls), each wall and the dewclaws.
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        let Some(piece) = st.out.as_mut() else { return Ok(Built::none()) };
        if LimbForm::of(&st.structure.role) == LimbForm::Arm || !piece.parts.iter().any(|p| p.design == "hoof") {
            return Ok(Built::none());
        }
        let whole = dims_override(st.ctx.applied, st.node, "hoof");
        for p in piece.parts.iter_mut() {
            let own = dims_override(st.ctx.applied, st.node, &p.name);
            match p.kind {
                PartKind::FootCage if p.design == "hoof" => {
                    for k in [whole, own].into_iter().flatten() {
                        scale_cage(p, k);
                    }
                }
                PartKind::Hoof => {
                    if let Some(k) = own {
                        scale_part(p, k);
                    }
                }
                _ => {}
            }
        }
        Ok(Built::none())
    }

    fn realize(&self, part: &thrum_gen_design::Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        realize_extremity(part, graph, &|p| p.design == "hoof", &["coronet", "pad.bulb"])
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        grounded(cx, &mut out);
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
