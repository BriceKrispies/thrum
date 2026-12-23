//! Eyelids: shells hinged on the eye's horizontal axis.

use crate::geom::*;
use crate::library::eye_socket::{eye_axes, eye_radius};
use crate::library::skull_muzzle::head_frame;
use crate::library::{
    measured, mirror_relations, module_finding, node_index, node_part, spec, structure_binding, Built, ConstructionModule, DeclareCtx, Declared,
    DeformationSpec, PartGeom, Stage, ValidateCtx,
};
use crate::piece::{hinge, Ctx, ParentGeom, Piece};
use crate::spec::Params;
use thrum_gen_core::{AnatomyGraph, Anchor, PartKind, Result, StructureKind, Tissue};
use thrum_gen_design::{
    Category, Finding, FormLevel, JointRange, ModuleContext, ModuleId, ParamDeclaration, ParamSpec, Part, PartSchema, RegionClass, Relation, RelationKind,
    Source, Unit,
};

pub(crate) fn eyelid(p: &Params, anchor: &Anchor, head_p: &Params, pg: &ParentGeom, ctx: &Ctx) -> Piece {
    let r = eye_radius(head_p, ctx);
    let c = v3(anchor.position);
    let g = normalize_or(v3(anchor.direction), pg.y);
    let (_, up) = head_frame(pg);
    let ax = eye_axes(g, up);
    let lower = p.get("lower") >= 0.5;
    // The bone's +Z is chosen so that positive rotation about X closes the lid.
    let (seg_up, joint, kind) =
        if lower { (ax[2], hinge("eyelid", -10.0, 40.0), PartKind::EyelidLower) } else { (-ax[2], hinge("eyelid", -20.0, 60.0), PartKind::EyelidUpper) };
    let mut piece = Piece::with_blend(ctx.soft(0.15 * r));
    piece.seg("lid", c - g * (0.85 * r), c - g * (0.1 * r), seg_up, [0.18 * r; 2], [0.18 * r; 2], joint);
    let name = if lower { "lid.lower" } else { "lid.upper" };
    // The rest closure: the construction's own (the cage opens the rim to `1 - 0.55 k` radians from
    // the gaze above, `0.9 - 0.4 k` below) as the vocabulary's `0 open .. 1 shut`.
    let per = if lower { LOWER_CLOSURE } else { UPPER_CLOSURE };
    let mut closure = p.get("closure");
    if let Some(t) = ctx.face.target(&format!("{name}.closure"), per * closure) {
        closure = t / per;
    }
    let coverage = p.get("coverage").to_radians().clamp(0.2, 3.0);
    // The mesh draws the lid shell at 1.06 of this radius, just outside the eyeball.
    piece.part(name, kind, 0, c, ax, [r; 3], Tissue::Soft, "eyelid", [closure, coverage, 0.0, 0.0]);
    piece
}

/// The vocabulary's closure per unit of the lid's construction closure: the upper rim's polar angle
/// is `1 - 0.55 k` radians (shut at `1`), the lower's `0.9 (1 - c)` with `c = (0.4 / 0.9) k`.
pub(crate) const UPPER_CLOSURE: f32 = 0.55;
pub(crate) const LOWER_CLOSURE: f32 = 0.4 / 0.9;

// ------------------------------------------------------------------ module

/// Eyelids: shells hinged on the eye's horizontal axis, closing over the eyeball.
pub(crate) struct Eyelid;
pub(crate) static MODULE: Eyelid = Eyelid;

impl ConstructionModule for Eyelid {
    fn id(&self) -> ModuleId {
        ModuleId::new("eyelid").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Face], structures: vec![StructureKind::Eyelid] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        Vec::new()
    }

    fn part_schemas(&self) -> Vec<PartSchema> {
        // Besides the vocabulary, the lid shell's angular coverage (the shell lids of heads without
        // a cage).
        crate::library::face::part_schemas("eyelid", &|_| vec![spec("coverage", Unit::Degrees, (0.0, 360.0), 110.0, structure_binding("{node}", "coverage"))])
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let mut out = Declared::default();
        let coverage = spec("coverage", Unit::Degrees, (0.0, 360.0), 110.0, structure_binding("{node}", "coverage"));
        for n in cx.nodes_of(self) {
            let (Some(id), Some(p)) = (node_part(cx.graph, n), cx.params_of(&n.structure)) else { continue };
            let Some(eye) = id.path_parent() else { continue };
            let side = if n.id.ends_with(".right") { "right" } else { "left" };
            let key = if n.id.starts_with("lid.lower") { "lid.lower" } else { "lid.upper" };
            let Some(k) = thrum_gen_design::face::kind(key) else { continue };
            let extra = vec![(
                "coverage",
                ParamDeclaration {
                    value: p.get("coverage").clamp(0.0, 360.0),
                    range: coverage.range,
                    unit: coverage.unit,
                    source: Source::Species,
                    binding: structure_binding(&n.structure, "coverage"),
                },
            )];
            out.parts.extend(crate::library::face::declare_kind(k, side, cx.graph, vec![n.id.clone()], false, extra));
            // The lid emerges from the socket's rim and articulates with the eyeball.
            out.relations.extend(crate::library::face::parent_relation(k, side));
            out.relations.push(Relation::new(RelationKind::ArticulatesWith { joint: "eyelid".into() }, id, eye));
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        // Paired lids read the eye anchor of their own side.
        let name = match st.anchor_name.rsplit_once('.') {
            Some((_, side)) if side == "left" || side == "right" => format!("eye.{side}"),
            _ => "eye".to_string(),
        };
        let eye_anchor = st.parent.anchors.get(&name).unwrap_or(st.anchor);
        let piece = eyelid(st.params, eye_anchor, st.parent_params, st.pg, st.ctx);
        let built = Built::of_piece(&piece, &|_| FormLevel::Tertiary);
        st.out = Some(piece);
        Ok(built)
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        PartGeom::of_node(graph, node_index(graph, part.anatomy.first()?)?)
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        for part in cx.parts() {
            let Some(i) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)) else { continue };
            let n = &cx.graph.nodes[i];
            let Some(shell) = n.parts.first() else { continue };
            let eye = part.id.path_parent().and_then(|e| cx.design.part(&e)).and_then(|e| e.anatomy.first().cloned());
            let ball = eye
                .and_then(|e| node_index(cx.graph, &e))
                .and_then(|j| cx.graph.nodes[j].parts.iter().find(|p| p.kind == PartKind::Eyeball).map(|p| v3(p.center)));
            // The lid is hinged on the eyeball's centre, so it closes over it.
            if let Some(c) = ball {
                let off = (v3(shell.center) - c).length();
                if off > 0.05 * shell.size[0] + 1e-5 {
                    out.push(
                        module_finding(&cx.module, "hinge", &part.id, Category::Deformation, format!("`{}` is not hinged on its eye", part.id))
                            .evidence(measured("lid centre off the eye centre (m)", off, (0.0, 0.05 * shell.size[0]))),
                    );
                }
            }
        }
        out
    }

    fn deformation(&self, cx: &DeclareCtx<'_>) -> DeformationSpec {
        let mut out = DeformationSpec::default();
        for n in cx.nodes_of(self) {
            if let (Some(id), Some(s)) = (node_part(cx.graph, n), n.segments.first()) {
                out.joints.insert(id, JointRange { kind: s.joint.kind, min_deg: s.joint.min_deg, max_deg: s.joint.max_deg });
            }
        }
        out
    }
}
