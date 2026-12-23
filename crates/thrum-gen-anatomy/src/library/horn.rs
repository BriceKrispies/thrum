//! Horns: three keratin pieces on a bony pedicle.

use crate::design::{scale, set};
use crate::geom::*;
use crate::library::ear::{revised_depth, sink_fraction, skull_geom};
use crate::library::{
    declare_part, measured, mirror_relations, module_finding, node_index, node_part, pid, spec, structure_binding, Built, ConstructionModule, DeclareCtx,
    Declared, DeformationSpec, Item, PartGeom, PartsPass, Stage, ValidateCtx,
};
use crate::piece::{fixed, Ctx, Mass, Piece};
use crate::spec::Params;
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, Result, SectionShape, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, Part, RegionClass, Relation, RelationKind, Source, Unit};

pub(crate) fn horn(p: &Params, root: Vec3, f: Vec3, up: Vec3, ctx: &Ctx) -> Piece {
    let len = p.get("length") * ctx.shape.horn_length();
    let sh = ctx.shape;
    let rb = p.get("base_width") * 0.5 * ctx.shape.horn_girth();
    // Round horns curl in one fuller arc; tapered ones sweep straighter.
    let curve = p.get("curve") + 30.0 * (sh.round - 0.5) - 20.0 * (sh.taper - 0.5);
    let tilt = p.get("tilt");
    // Flowing shapes open into a lyre.
    let twist = (p.get("twist") + 0.8 * (sh.flow - 0.5).max(0.0)).min(1.0);
    let ridges = p.get("ridges");
    let s = p.get("splay").to_radians();
    let x = Vec3::X;
    let share = [0.38, 0.33, 0.29];
    // Smooth arc ↔ angular kink: how the sweep is distributed over the three pieces.
    let ang = sh.angular;
    let bend = [lerp(1.0 / 3.0, 0.12, ang), lerp(1.0 / 3.0, 0.76, ang), lerp(1.0 / 3.0, 0.12, ang)];
    let tip = (rb * 0.12).max(0.0015);
    let k1 = lerp(0.8, 0.6, sh.taper);
    let k2 = lerp(0.55, 0.3, sh.taper);
    let radii = [[rb, rb], [rb * k1, rb * k1], [rb * k2, rb * k2], [tip, tip]];
    // Round ↔ ridged section.
    let section = SectionShape {
        square: (0.05 + 0.5 * ang + 0.25 * ridges - 0.2 * sh.round).clamp(0.0, 0.7),
        pinch_top: (0.15 + 0.35 * ang).clamp(0.0, 0.8),
        ..SectionShape::default()
    };
    let tip_shape = SectionShape::default();
    let mut piece = Piece::with_blend(ctx.hard(0.4 * rb));
    let mut pt = root;
    let mut last = up;
    let mut swept = 0.0;
    for i in 0..3 {
        swept += curve * bend[i];
        let a = (tilt + swept - 0.5 * curve * bend[i]).to_radians();
        let w = up * a.cos() - f * a.sin();
        let spread = s + twist * 0.35 * i as f32;
        let dir = normalize_or(w * spread.cos() + x * spread.sin(), up);
        let front = up * a.sin() + f * a.cos();
        let end = pt + dir * (len * share[i]);
        let sb = if i == 2 { tip_shape } else { section };
        piece.seg_shaped(&i.to_string(), pt, end, front, radii[i], radii[i + 1], fixed("horn"), section, sb);
        pt = end;
        last = dir;
    }
    piece.anchor("tip", pt, last, 2);
    // The horn grows from a short bony pedicle, itself rising from a soft mound of skin.
    let d0 = piece.segments.first().map_or(up, |s0| normalize_or(v3(s0.end) - v3(s0.start), up));
    let rboss = [rb * 1.25, rb * 0.9, rb * 1.25];
    piece.mass(Mass::new("boss", 0, root + d0 * (0.2 * rb), rboss, basis(d0, f)).tissue(Tissue::Bone, "horn").blend(ctx.hard(0.5 * rb)).bind_parent(0.5));
    let rskin = [rb * 1.8, rb * 0.7, rb * 1.8];
    piece.mass(Mass::new("pedicle", 0, root - d0 * (0.15 * rb), rskin, basis(d0, f)).tissue(Tissue::Soft, "crown").blend(ctx.soft(0.8 * rb)).bind_parent(0.6));
    piece
}

/// The horn designs of the archetypes as parameter changes, applied in the archetype solve.
/// `none` is an archetype that never carries horns: the structure is left out, whatever the
/// individual's horn potential (the `horns` feature still records it, for its descendants).
pub(crate) fn apply_design(params: &mut [Option<Params>], i: usize, design: &str) {
    match design {
        "none" => {
            if let Some(p) = params.get_mut(i) {
                *p = None;
            }
        }
        "lyre" => {
            set(params, i, "twist", &|_| 0.8);
            set(params, i, "splay", &|v| v + 12.0);
            scale(params, i, &["curve"], 0.8);
        }
        "nub" => {
            scale(params, i, &["curve"], 0.3);
            scale(params, i, &["base_width"], 1.4);
        }
        "spiral" => {
            set(params, i, "curve", &|v| (v * 2.2).min(260.0));
            set(params, i, "twist", &|_| 1.0);
            scale(params, i, &["base_width"], 1.3);
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ module

/// Horns on the crown: the keratin pieces, their bony base and their designed loft.
pub(crate) struct Horn;
pub(crate) static MODULE: Horn = Horn;
/// The design an archetype without one gets.
const DEFAULT_DESIGN: &str = "sweep";

impl ConstructionModule for Horn {
    fn id(&self) -> ModuleId {
        ModuleId::new("horn").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Ornament], structures: vec![StructureKind::Horn] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("length", Ratio, (0.2, 5.0), 1.0, structure_binding("horn", "length")),
            spec("girth", Ratio, (0.2, 5.0), 1.0, structure_binding("horn", "base_width")),
            spec("curve", Degrees, (-360.0, 360.0), 40.0, structure_binding("horn", "curve")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        let skull = skull_geom(cx.graph);
        for n in cx.nodes_of(self) {
            let (Some(id), Some(p)) = (node_part(cx.graph, n), cx.params_of(&n.structure)) else { continue };
            let s = n.structure.as_str();
            out.parts.push(declare_part(
                &schema,
                id.clone(),
                FormLevel::Secondary,
                RegionClass::Ornament,
                vec![n.id.clone()],
                false,
                vec![
                    ("length", 1.0, Source::Archetype, structure_binding(s, "length")),
                    ("girth", 1.0, Source::Archetype, structure_binding(s, "base_width")),
                    ("curve", p.get("curve").clamp(-360.0, 360.0), Source::Species, structure_binding(s, "curve")),
                ],
            ));
            let root = node_index(cx.graph, &n.id).and_then(|i| PartGeom::of_node(cx.graph, i));
            if let (Some(root), Some(head), Some(skull_id)) = (root, skull.as_ref(), pid("head/skull")) {
                let depth = sink_fraction(head, cx.graph, root.root, root.size).clamp(0.0, 1.0);
                out.relations.push(Relation::new(RelationKind::AttachedTo { region: "crown".into(), depth }, id, skull_id));
            }
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        match stage {
            Stage::Piece(st) => {
                let (p, ctx) = (st.params, st.ctx);
                let pos = crate::build::shifted_root(st.pg, Vec3::from_array(st.anchor.position), p.get("root_shift"));
                let mut piece = horn(p, pos, st.pg.y, st.pg.z, ctx);
                // A revised `AttachedTo` depth moves the root along the anchor's outward direction.
                if let Some((d0, d1)) = revised_depth(ctx.applied, "horn", st.node) {
                    let size = piece.segments.first().map_or(0.0, |s| s.radii_start[0]);
                    let out = crate::geom::normalize_or(Vec3::from_array(st.anchor.direction), st.pg.z);
                    piece = horn(p, pos - out * ((d1 - d0) * size), st.pg.y, st.pg.z, ctx);
                }
                let built = Built::of_piece(&piece, &|_| FormLevel::Secondary);
                st.out = Some(piece);
                Ok(built)
            }
            Stage::Parts(st) if st.pass == PartsPass::Lofts => {
                let design = st.designs.and_then(|d| d.get("horn")).filter(|d| !d.is_empty()).map_or(DEFAULT_DESIGN, String::as_str);
                let id = self.id();
                let plan = st.plan;
                for n in st.nodes.iter_mut().filter(|n| plan.module_of(&n.structure).is_some_and(|m| m.id() == id)) {
                    if let Some(part) = crate::build::loft(n, design, &|_, w, h| [w, h]) {
                        n.parts.push(part);
                        st.levels.tags.insert((n.structure.clone(), Item::Part("loft".into())), FormLevel::Secondary);
                    }
                }
                Ok(Built::none())
            }
            _ => Ok(Built::none()),
        }
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        PartGeom::of_node(graph, node_index(graph, part.anatomy.first()?)?)
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        let Some(skull) = skull_geom(cx.graph) else { return out };
        for part in cx.parts() {
            let Some(g) = self.realize(part, cx.graph) else { continue };
            // The horn grows out of the skull: its root lies inside it.
            let d = skull.distance(cx.graph, g.root);
            if d > 0.0 {
                out.push(
                    module_finding(&cx.module, "root_inside", &part.id, Category::Anatomy, format!("`{}` starts outside the skull", part.id))
                        .evidence(measured("root distance outside the skull (m)", d, (f32::MIN, 0.0))),
                );
            }
        }
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
