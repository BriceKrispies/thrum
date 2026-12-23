//! Fins and crests: a membrane blade on a fleshy base.

use crate::design::{scale, set};
use crate::geom::*;
use crate::library::{
    declare_part, measured, module_finding, node_index, node_part, pid, spec, structure_binding, Built, ConstructionModule, DeclareCtx, Declared,
    DeformationSpec, Item, PartGeom, PartsPass, Stage, ValidateCtx,
};
use crate::piece::{fixed, Ctx, Mass, Piece};
use crate::spec::Params;
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, Anchor, Result, Segment, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, Part, RegionClass, Relation, RelationKind, Source, Unit};

pub(crate) fn fin(p: &Params, anchor: &Anchor, parent_seg: &Segment, zone: &'static str, ctx: &Ctx) -> Piece {
    let len = p.get("length");
    let h = p.get("height");
    let th = p.get("thickness");
    let rake = p.get("rake");
    let sh = ctx.shape;
    let dir0 = normalize_or(v3(anchor.direction), Vec3::Y);
    let fr = segment_frame(parent_seg);
    let reference = if fr.y.dot(dir0).abs() > 0.9 { fr.z } else { fr.y };
    let long = normalize_or(reference - dir0 * reference.dot(dir0), Vec3::Z);
    // Raked back fins lean toward the tail of the parent.
    let dir = normalize_or(dir0 - long * (0.6 * rake * 0.5), dir0);
    let p0 = v3(anchor.position);
    let p1 = p0 + dir * h;
    // Rounded lobe ↔ tall pointed blade.
    let sharp = sh.sharp();
    let mut piece = Piece::with_blend(ctx.soft(0.5 * th + 0.15 * h));
    piece.seg("fin", p0, p1, long, [th * 0.5, len * 0.5], [th * 0.225, len * lerp(0.3, 0.06, sharp)], fixed("fin"));
    piece.anchor("tip", p1, dir, 0);
    // A thick fleshy base blending into the parent, the blade tapering above it.
    let rbase = [(0.12 * len).max(th), 0.35 * h, 0.45 * len];
    piece
        .mass(Mass::new("base", 0, p0 + dir * (0.15 * h), rbase, basis(dir, long)).tissue(Tissue::Soft, zone).blend(ctx.soft(0.5 * rbase[0])).bind_parent(0.5));
    let rl = [th * 0.4, h * 0.38, len * 0.42 * (1.0 - 0.6 * sharp)];
    if rl[2] > th * 0.3 {
        piece.mass(Mass::new("lobe", 0, p0.lerp(p1, 0.45), rl, basis(dir, long)).tissue(Tissue::Membrane, zone).blend(ctx.soft(0.5 * rl[0])));
    }
    piece
}

/// The crest designs of the archetypes as parameter changes, applied in the archetype solve.
pub(crate) fn apply_design(params: &mut [Option<Params>], i: usize, design: &str) {
    match design {
        "ridge" => {
            scale(params, i, &["height"], 0.7);
            scale(params, i, &["length"], 1.3);
        }
        "sail" => {
            scale(params, i, &["height"], 1.6);
            set(params, i, "rake", &|_| 0.2);
        }
        "comb" => {
            scale(params, i, &["height"], 1.25);
            scale(params, i, &["length"], 0.8);
            set(params, i, "rake", &|_| 0.0);
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ module

/// Fins and head crests: a membrane blade on a fleshy base, and its designed loft.
pub(crate) struct Fin;
pub(crate) static MODULE: Fin = Fin;

/// The design key of a fin (`crest` on the head, `fin` elsewhere) and its default design.
fn key_of(parent: Option<StructureKind>) -> (&'static str, &'static str) {
    if parent == Some(StructureKind::Head) {
        ("crest", "ridge")
    } else {
        ("fin", "dorsal")
    }
}

impl ConstructionModule for Fin {
    fn id(&self) -> ModuleId {
        ModuleId::new("fin").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Ornament, RegionClass::Appendage], structures: vec![StructureKind::Fin] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("length", Ratio, (0.2, 5.0), 1.0, structure_binding("{node}", "length")),
            spec("height", Ratio, (0.2, 5.0), 1.0, structure_binding("{node}", "height")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in cx.nodes_of(self) {
            let Some(id) = node_part(cx.graph, n) else { continue };
            let parent = n.parent.as_deref().and_then(|p| cx.node(p));
            let Some(parent_part) = parent.and_then(|p| node_part(cx.graph, p)) else { continue };
            let on_head = parent.is_some_and(|p| p.kind == StructureKind::Head);
            let s = n.structure.as_str();
            out.parts.push(declare_part(
                &schema,
                id.clone(),
                FormLevel::Secondary,
                if on_head { RegionClass::Ornament } else { RegionClass::Appendage },
                vec![n.id.clone()],
                false,
                vec![("length", 1.0, Source::Species, structure_binding(s, "length")), ("height", 1.0, Source::Archetype, structure_binding(s, "height"))],
            ));
            // The crest rises from the skull, a dorsal fin from the back of the trunk.
            let parent_part = if on_head { pid("head/skull").unwrap_or(parent_part) } else { parent_part };
            let region = if on_head { "crown" } else { "back" };
            out.relations.push(Relation::new(RelationKind::EmergesFrom { region: region.into() }, id, parent_part));
        }
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        match stage {
            Stage::Piece(st) => {
                let zone = crate::spec::tissue_zone(StructureKind::Fin, Some(st.parent.kind)).1;
                let piece = fin(st.params, st.anchor, st.segment, zone, st.ctx);
                let built = Built::of_piece(&piece, &|_| FormLevel::Secondary);
                st.out = Some(piece);
                Ok(built)
            }
            Stage::Parts(st) if st.pass == PartsPass::Lofts => {
                let id = self.id();
                let kinds: Vec<Option<StructureKind>> =
                    st.nodes.iter().map(|n| n.parent.as_deref().and_then(|p| st.nodes.iter().find(|o| o.id == p)).map(|o| o.kind)).collect();
                let plan = st.plan;
                for (n, parent) in st.nodes.iter_mut().zip(kinds) {
                    if plan.module_of(&n.structure).is_none_or(|m| m.id() != id) {
                        continue;
                    }
                    let (key, default) = key_of(parent);
                    let design = st.designs.and_then(|d| d.get(key)).filter(|d| !d.is_empty()).map_or(default, String::as_str);
                    // A fin's bone is thin across and long along the ridge: width is the chord.
                    if let Some(part) = crate::build::loft(n, design, &|_, w, h| [h, w.max(0.12 * h)]) {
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
        for part in cx.parts() {
            let Some(i) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)) else { continue };
            let n = &cx.graph.nodes[i];
            let Some(parent) = n.parent.as_deref().and_then(|p| node_index(cx.graph, p)) else { continue };
            let Some(base) = n.segments.first() else { continue };
            // The blade stands on its parent: the base of its bone lies inside the parent.
            let d = PartGeom::of_node(cx.graph, parent).map_or(0.0, |g| g.distance(cx.graph, Vec3::from_array(base.start)));
            if d > 0.0 {
                out.push(
                    module_finding(&cx.module, "base_inside", &part.id, Category::Anatomy, format!("`{}` stands off its parent", part.id)).evidence(measured(
                        "base distance outside the parent (m)",
                        d,
                        (f32::MIN, 0.0),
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
