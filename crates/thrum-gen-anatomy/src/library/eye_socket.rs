//! The eye socket: the eyeball seated in its orbit.

use crate::geom::*;
use crate::library::skull_muzzle::{head_dims, head_frame};
use crate::library::{
    measured, mirror_relations, module_finding, node_index, node_part, pid, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec, PartGeom, Stage,
    ValidateCtx,
};
use crate::piece::{Ctx, ParentGeom, Piece};
use crate::spec::Params;
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Anchor, JointDef, JointKind, PartKind, Result, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, FormLevel, JointRange, ModuleContext, ModuleId, ParamSpec, Part, PartSchema, RegionClass, Relation, RelationKind};

/// Eye frame: X lateral (hinge), Y gaze, Z up.
pub(crate) fn eye_axes(gaze: Vec3, up: Vec3) -> [Vec3; 3] {
    basis(gaze, up)
}

pub(crate) fn eye_radius(head_p: &Params, ctx: &Ctx) -> f32 {
    head_dims(head_p, ctx).eye_r
}

pub(crate) fn eye(p: &Params, anchor: &Anchor, head_p: &Params, pg: &ParentGeom, ctx: &Ctx) -> Piece {
    let fs = ctx.face;
    let r = eye_radius(head_p, ctx);
    let c = v3(anchor.position);
    let g = normalize_or(v3(anchor.direction), pg.y);
    let (f, up) = head_frame(pg);
    let ax = eye_axes(g, up);
    let mut piece = Piece::with_blend(ctx.soft(0.2 * r));
    // Local +Z points down: positive X rotation pitches the gaze down.
    let joint = JointDef { role: "eye".to_string(), kind: JointKind::Ball, min_deg: [-30.0, 0.0, -30.0], max_deg: [30.0, 0.0, 30.0] };
    piece.seg("eye", c - g * (0.9 * r), c - g * (0.05 * r), -ax[2], [0.2 * r; 2], [0.2 * r; 2], joint);
    // Iris and pupil as the eyeball part's parameters: the sine of their angular radii.
    let iris0 = p.get("iris");
    let pupil0 = clamp01(p.get("pupil") * (0.5 + ctx.art.get("face.pupil")));
    let iris = fs.value("iris.diameter", iris0).clamp(0.05, 0.98);
    let ratio = fs.value("pupil.diameter", pupil0 / iris0.max(1e-6));
    let pupil = if fs.is_set("iris.diameter") || fs.is_set("pupil.diameter") { (ratio * iris).min(0.97 * iris) } else { pupil0 };
    let shape = fs.value("pupil.shape", 0.0);
    // A gaze offset turns the iris and pupil (the eyeball part), not the lids around it.
    let yaw = fs.target("pupil.offset_yaw", 0.0);
    let pitch = fs.target("pupil.offset_pitch", 0.0);
    let ball = if yaw.is_some() || pitch.is_some() {
        let toward_nose = normalize_or(f - g * g.dot(f), f);
        let g2 = normalize_or(g + toward_nose * yaw.unwrap_or(0.0).to_radians().tan() + ax[2] * pitch.unwrap_or(0.0).to_radians().tan(), g);
        eye_axes(g2, up)
    } else {
        ax
    };
    let size = match fs.target("eye.bulge", 0.0) {
        // The cornea bulges forward: the eyeball's radius along the gaze grows.
        Some(b) => [r, r * (1.0 + b), r],
        None => [r; 3],
    };
    piece.part("ball", PartKind::Eyeball, 0, c, ball, size, Tissue::Eye, "eye", [iris, pupil, shape, 0.0]);
    piece.landmark("eye", c, 0);
    piece
}

// ------------------------------------------------------------------ module

/// The eye socket: the eyeball seated in the side of the skull, enclosed by the orbital masses the
/// skull builder places around it (orbit, brow ridge, zygomatic arch, cheek).
pub(crate) struct EyeSocket;
pub(crate) static MODULE: EyeSocket = EyeSocket;

/// The eyeball part of an eye node: centre and radius.
fn eyeball(n: &AnatomyNode) -> Option<(Vec3, f32)> {
    n.parts.iter().find(|p| p.kind == PartKind::Eyeball).map(|p| (v3(p.center), p.size[0]))
}

impl ConstructionModule for EyeSocket {
    fn id(&self) -> ModuleId {
        ModuleId::new("eye_socket").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Face], structures: vec![StructureKind::Eye] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        Vec::new()
    }

    fn part_schemas(&self) -> Vec<PartSchema> {
        crate::library::face::part_schemas("eye_socket", &|_| Vec::new())
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let mut out = Declared::default();
        let skull = crate::library::ear::skull_geom(cx.graph);
        for n in cx.nodes_of(self) {
            let Some(id) = node_part(cx.graph, n) else { continue };
            let side = if n.id.ends_with(".right") { "right" } else { "left" };
            for (k, _) in crate::library::face::kinds_of("eye_socket") {
                // The eye is protected (it carries the identity); its parts are declared under it.
                let protected = k.key == "eye";
                out.parts.extend(crate::library::face::declare_kind(k, side, cx.graph, vec![n.id.clone()], protected, Vec::new()));
                if k.key != "eye" {
                    out.relations.extend(crate::library::face::parent_relation(k, side));
                }
            }
            let (Some(socket), Some(skull_id)) = (pid(&format!("head/eye.{side}/socket")), pid("head/skull")) else { continue };
            // The socket holds the eyeball; the eye's size is proportional to the skull's width.
            out.relations.push(Relation::new(RelationKind::Encloses, socket, id.clone()));
            if let Some(ratio) = cx.graph.face.get("eye.diameter").copied().filter(|r| *r > 0.0) {
                let quantity = crate::library::face::EYE_PROPORTION.to_string();
                out.relations.push(Relation::new(RelationKind::ProportionalTo { quantity, ratio, band: 0.1 * ratio }, id.clone(), skull_id.clone()));
            }
            let (Some((c, r)), Some(skull)) = (eyeball(n), skull.as_ref()) else { continue };
            let depth = crate::library::ear::sink_fraction(skull, cx.graph, c, r).clamp(0.0, 1.0);
            out.relations.push(Relation::new(RelationKind::AttachedTo { region: "orbit".into(), depth }, id.clone(), skull_id));
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        let piece = eye(st.params, st.anchor, st.parent_params, st.pg, st.ctx);
        let built = Built::of_piece(&piece, &|_| FormLevel::Secondary);
        st.out = Some(piece);
        Ok(built)
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let i = node_index(graph, part.anatomy.first()?)?;
        let (c, r) = eyeball(&graph.nodes[i])?;
        let gaze = graph.nodes[i].segments.first().map_or(Vec3::Z, |s| normalize_or(v3(s.end) - v3(s.start), Vec3::Z));
        match part.id.kind() {
            // The orbit mass the head builder places behind the eye.
            "socket" => {
                let side = if part.id.as_str().contains(".right") { "right" } else { "left" };
                let head = graph.nodes.iter().position(|n| n.kind == StructureKind::Head)?;
                let name = format!("orbit.{side}");
                PartGeom::of_blobs(graph, head, &|b| b.name == name)
            }
            "eye" | "sclera" | "iris" | "pupil" => Some(PartGeom {
                root: c,
                tip: c + gaze * r,
                dir: gaze,
                size: r,
                node: Some(i),
                segments: None,
                blobs: Some(Vec::new()),
                sections: Vec::new(),
                head_form: false,
            }),
            // Painted (highlights, ring) and outline (canthi) parts have no volume of their own.
            _ => None,
        }
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        let Some(head) = cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Head) else { return out };
        for part in cx.parts().filter(|p| p.id.kind() == "eye") {
            let Some(g) = self.realize(part, cx.graph) else { continue };
            // Most of the eyeball's front stays clear of the head (the seat rule of the skull builder).
            let ax = basis(g.dir, Vec3::Y);
            let blocked = |p: Vec3| head.segments.iter().any(|s| inside_segment(s, p, 1.0)) || head.blobs.iter().any(|b| !b.subtract && inside_blob(b, p, 1.0));
            let visible = crate::library::skull_muzzle::visible_fraction(g.root, g.size, ax, &blocked);
            if visible < 0.6 {
                out.push(module_finding(&cx.module, "visible", &part.id, Category::Form, format!("`{}` is buried in the head", part.id)).evidence(measured(
                    "visible fraction of the eyeball front",
                    visible,
                    (0.6, 1.0),
                )));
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
