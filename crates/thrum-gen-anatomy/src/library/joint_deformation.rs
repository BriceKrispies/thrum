//! Joint deformation: the articulations of the limbs, the masses that mark them (the point of the
//! elbow, the carpus, the point of the hock), the bulges of the limb sections at each joint and
//! the joint ranges the rig gets.

use crate::library::vertebrate_limb::{girdle_leaf, joint_leaf, trunk_part, LimbForm, LimbFrame};
use crate::library::{
    declare_part, limb_part, measured, mirror_relations, module_finding, node_index, part_binding, pid, spec, Built, ConstructionModule, DeclareCtx, Declared,
    DeformationSpec, Item, PartGeom, Stage, ValidateCtx,
};
use crate::piece::{Ctx, Mass};
use thrum_gen_core::{AnatomyGraph, Result, StructureKind, Tissue};
use thrum_gen_design::{
    Binding, Category, Finding, FormLevel, JointRange, ModuleContext, ModuleId, ParamSpec, Part, RegionClass, Relation, RelationKind, Source, Unit,
};

/// The point of the elbow, a bone mass behind the joint.
pub(crate) fn elbow_mass(fr: &LimbFrame, ctx: &Ctx) -> Mass {
    let (r, pts, xo) = (fr.l.radii, fr.pts, fr.xo);
    let (d1, f1) = (fr.dirs[1], fr.fronts[1]);
    let radii = [r[1][0] * 0.6, r[1][1] * 0.7, r[1][1] * 0.55];
    Mass::new("elbow", 1, pts[1] - f1 * (0.85 * r[1][1]), radii, [xo, d1, f1])
        .tissue(Tissue::Bone, "limb_upper")
        .blend(ctx.hard(0.4 * radii[0]))
        .bind_self(0, 0.5)
}

/// The carpus: a slight bump at the front of the wrist.
pub(crate) fn carpus_mass(fr: &LimbFrame, ctx: &Ctx) -> Mass {
    let (r, pts, xo) = (fr.l.radii, fr.pts, fr.xo);
    let (d2, f2) = (fr.dirs[2], fr.fronts[2]);
    let radii = [r[2][0] * 0.85, r[2][1] * 0.55, r[2][1] * 0.6];
    Mass::new("carpus", 2, pts[2] + f2 * (0.35 * r[2][1]), radii, [xo, d2, f2])
        .tissue(Tissue::Soft, "limb_lower")
        .blend(ctx.soft(0.4 * radii[1]))
        .bind_self(1, 0.4)
}

/// The point of the hock.
pub(crate) fn hock_mass(fr: &LimbFrame, ctx: &Ctx) -> Mass {
    let (r, pts, xo) = (fr.l.radii, fr.pts, fr.xo);
    let (d2, f2) = (fr.dirs[2], fr.fronts[2]);
    let radii = [r[2][0] * 0.6, r[2][1] * 0.8, r[2][1] * 0.55];
    Mass::new("hock", 2, pts[2] - f2 * (0.8 * r[2][1]) - d2 * (0.15 * r[2][1]), radii, [xo, d2, f2])
        .tissue(Tissue::Bone, "limb_lower")
        .blend(ctx.hard(0.4 * radii[0]))
        .bind_self(1, 0.4)
}

/// Bulge of the limb sections at joint `nb` (1 the middle joint, 2 the distal one):
/// `[width, front, back]` multipliers. Elbow and wrist bulge behind; the knee bulges in front;
/// the hock points behind.
pub(crate) fn bulge(form: LimbForm, nb: usize) -> [f32; 3] {
    match (form, nb) {
        (LimbForm::Front | LimbForm::Arm | LimbForm::Wing, 1) => [1.10, 1.0, 1.28],
        (LimbForm::Front | LimbForm::Arm | LimbForm::Wing, _) => [1.10, 1.05, 1.12],
        (LimbForm::Hind | LimbForm::Leg, 1) => [1.10, 1.25, 1.0],
        (LimbForm::Hind, _) => [1.12, 1.0, 1.3],
        (LimbForm::Leg, _) => [1.10, 1.05, 1.10],
    }
}

// ------------------------------------------------------------------ module

/// The limb joints: the hip (hind limbs and legs), the middle joint (elbow, knee) and the distal
/// one (wrist, ankle), each a section bulge on the limb form, a joint mass and a joint range.
pub(crate) struct JointDeformation;
pub(crate) static MODULE: JointDeformation = JointDeformation;

/// `(part leaf, segment whose joint it is, segment index of its centre, at the segment's end)`.
fn joints(form: LimbForm) -> Vec<(&'static str, usize, bool)> {
    let mut out = Vec::new();
    if matches!(form, LimbForm::Hind | LimbForm::Leg) {
        out.push(("hip", 0, false));
    }
    out.push((joint_leaf(form, 1), 1, false));
    out.push((joint_leaf(form, 2), 2, false));
    out
}

fn motion(node: &str, leaf: &str) -> Binding {
    Binding::Motion { key: format!("joint.{node}.{leaf}.flex") }
}

impl ConstructionModule for JointDeformation {
    fn id(&self) -> ModuleId {
        ModuleId::new("joint_deformation").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Limb], structures: vec![StructureKind::Limb] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("width", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "width")),
            spec("depth", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "depth")),
            spec("flex", Degrees, (-180.0, 180.0), 90.0, Binding::Motion { key: "joint.{node}.{leaf}.flex".into() }),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in cx.graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb) {
            let form = LimbForm::of(&n.role);
            let base = limb_part(&n.id);
            let Some(limb) = pid(&base) else { continue };
            for (leaf, seg, _) in joints(form) {
                let Some(id) = pid(&format!("{base}/{leaf}")) else { continue };
                let flex = n.segments.get(seg).map_or(0.0, |s| s.joint.max_deg[0]).clamp(-180.0, 180.0);
                out.parts.push(declare_part(
                    &schema,
                    id.clone(),
                    FormLevel::Secondary,
                    RegionClass::Limb,
                    vec![n.id.clone()],
                    false,
                    vec![
                        ("width", 1.0, Source::Species, part_binding(&n.id, leaf, "width")),
                        ("depth", 1.0, Source::Species, part_binding(&n.id, leaf, "depth")),
                        ("flex", flex, Source::Species, motion(&n.id, leaf)),
                    ],
                ));
                // The hip is the girdle of a hind limb; the other joints continue the bone above them.
                let (parent, kind) = match leaf {
                    "hip" => (limb.clone(), RelationKind::EmergesFrom { region: "girdle".into() }),
                    _ if seg == 1 => (pid(&format!("{base}/upper")).unwrap_or(limb.clone()), RelationKind::ContinuesFrom),
                    _ => (pid(&format!("{base}/lower")).unwrap_or(limb.clone()), RelationKind::ContinuesFrom),
                };
                out.relations.push(Relation::new(kind, id, parent));
            }
            // The upper bone articulates with the trunk at the girdle, the lower with the upper.
            let rel = |joint: &str, a: &str, b: &str| -> Option<Relation> {
                Some(Relation::new(RelationKind::ArticulatesWith { joint: joint.into() }, pid(a)?, pid(b)?))
            };
            out.relations.extend(rel(girdle_leaf(form), &format!("{base}/upper"), trunk_part(form)));
            out.relations.extend(rel(joint_leaf(form, 1), &format!("{base}/lower"), &format!("{base}/upper")));
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        // The joint masses of the limb piece `vertebrate_limb` built (`elbow_mass`, `carpus_mass`,
        // `hock_mass`); the joint bulges are laid out with the limb form (`bulge`).
        let Stage::Piece(_) = stage else { return Ok(Built::none()) };
        Ok(Built { tags: ["elbow", "carpus", "hock"].into_iter().map(|n| (Item::Blob(n.to_string()), FormLevel::Secondary)).collect() })
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let i = node_index(graph, part.anatomy.first()?)?;
        let n = &graph.nodes[i];
        let form = LimbForm::of(&n.role);
        let (_, seg, _) = joints(form).into_iter().find(|(leaf, _, _)| *leaf == part.id.leaf())?;
        // The joint centre is the start of its segment; its volume the two bones meeting there.
        let s = n.segments.get(seg)?;
        let mut g = PartGeom::of_segment(graph, i, seg)?;
        g.segments = Some(if seg > 0 { vec![seg - 1, seg] } else { vec![seg] });
        g.size = s.radii_start[0].max(s.radii_start[1]);
        Some(g)
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        for part in cx.parts() {
            let Some(n) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)).map(|i| &cx.graph.nodes[i]) else { continue };
            let Some((_, seg, _)) = joints(LimbForm::of(&n.role)).into_iter().find(|(leaf, _, _)| *leaf == part.id.leaf()) else {
                continue;
            };
            let Some(s) = n.segments.get(seg) else { continue };
            // A joint's range is ordered and includes the rest pose.
            let j = &s.joint;
            if (0..3).any(|k| j.min_deg[k] > j.max_deg[k] || j.min_deg[k] > 0.0 || j.max_deg[k] < 0.0) {
                out.push(
                    module_finding(&cx.module, "range", &part.id, Category::Deformation, format!("the range of `{}` excludes the rest pose", part.id))
                        .evidence(measured("flexion range span (deg)", j.max_deg[0] - j.min_deg[0], (0.0, 360.0))),
                );
            }
        }
        out
    }

    fn deformation(&self, cx: &DeclareCtx<'_>) -> DeformationSpec {
        let mut out = DeformationSpec::default();
        for n in cx.graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb) {
            let form = LimbForm::of(&n.role);
            let base = limb_part(&n.id);
            let mut all: Vec<(&str, usize)> = joints(form).into_iter().map(|(leaf, seg, _)| (leaf, seg)).collect();
            if matches!(form, LimbForm::Front | LimbForm::Arm | LimbForm::Wing) {
                all.push(("shoulder", 0));
            }
            for (leaf, seg) in all {
                if let (Some(id), Some(s)) = (pid(&format!("{base}/{leaf}")), n.segments.get(seg)) {
                    out.joints.insert(id, JointRange { kind: s.joint.kind, min_deg: s.joint.min_deg, max_deg: s.joint.max_deg });
                }
            }
        }
        out
    }
}
