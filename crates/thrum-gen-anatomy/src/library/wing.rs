//! Wings: a limb of three bones (`upper`, `fore`, `hand`) carrying the wing surface as three
//! lofted blades, one on each bone, trailing behind it. `fold` lays the wing from fully folded
//! against the flank (`0`: a Z-fold, the chord hanging down along the body), through lowered along
//! the flank (`0.5`: a surface lying on the side of the body), to half spread (`1`: the bones
//! reaching out sideways, the chord running back). The blades are the membrane the
//! feathers are laid on later; they are separate surfaces (parts) skinned along the wing's bones,
//! so a folded wing may stack its blades without the body surface folding through itself.

use crate::geom::*;
use crate::library::{
    declare_part, limb_part, mirror_relations, node_index, pid, spec, structure_binding, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec,
    Item, PartGeom, Stage, ValidateCtx,
};
use crate::piece::{ball, hinge, Ctx, Mass, Piece};
use crate::spec::Params;
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, Part, PartKind, Result, SectionShape, StructureKind, Tissue};
use thrum_gen_design::{Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, RegionClass, Source, Unit};

/// A limb whose role starts `flight.` is a wing.
pub(crate) fn is_wing(role: &str) -> bool {
    role.starts_with("flight.")
}

/// Bone directions (left wing, +X out) folded, lowered along the flank and half spread: upper,
/// fore, hand. Folded is a Z-fold close against the flank (the humerus back, the forearm forward
/// to the wrist at the shoulder, the hand back along the top of the folded wing); lowered keeps
/// the bones close to the flank but opens the fold backward and down, so the wing is a surface
/// lying on the side of the body; half spread reaches out sideways.
const FOLDED: [[f32; 3]; 3] = [[0.12, -0.15, -1.0], [0.1, 0.15, 1.0], [0.07, 0.02, -1.0]];
const LOWERED: [[f32; 3]; 3] = [[0.16, -0.55, -1.0], [0.12, -0.2, 0.25], [0.09, -0.12, -1.0]];
const SPREAD: [[f32; 3]; 3] = [[1.0, 0.15, -0.35], [1.0, 0.0, 0.15], [1.0, -0.05, -0.45]];
/// Chord direction folded and lowered (down the flank, a little back) and spread (running back).
const CHORD_FOLDED: Vec3 = Vec3::new(0.0, -1.0, -0.45);
const CHORD_LOWERED: Vec3 = Vec3::new(0.05, -1.0, -0.45);
const CHORD_SPREAD: Vec3 = Vec3::new(0.0, 0.0, -1.0);
/// Chord of each blade at its root and tip, as fractions of the wing's chord; the hand's blade
/// (the primaries) runs on past the bone tip by this share of the hand.
const BLADE_CHORD: [[f32; 2]; 3] = [[0.55, 0.8], [0.8, 1.0], [1.0, 0.55]];
const HAND_OVERHANG: f32 = 0.45;
/// Half thickness of a blade, as a fraction of its half chord.
const BLADE_THICKNESS: f32 = 0.16;
/// Path points of one blade.
const BLADE_POINTS: usize = 5;
pub(crate) const BONES: [&str; 3] = ["upper", "fore", "hand"];

/// Directions of the three bones and the chord direction across each, for a left wing: `fold`
/// `0..0.5` opens the folded wing along the flank, `0.5..1` lifts it out to half spread.
pub(crate) fn wing_frames(fold: f32) -> ([Vec3; 3], [Vec3; 3]) {
    let f = clamp01(fold);
    let (a, b, k) = if f < 0.5 { (&FOLDED, &LOWERED, f / 0.5) } else { (&LOWERED, &SPREAD, (f - 0.5) / 0.5) };
    let dirs: [Vec3; 3] = std::array::from_fn(|i| {
        let x = Vec3::from_array(a[i]).normalize();
        let y = Vec3::from_array(b[i]).normalize();
        normalize_or(x.lerp(y, k), y)
    });
    let (ca, cb) = if f < 0.5 { (CHORD_FOLDED, CHORD_LOWERED) } else { (CHORD_LOWERED, CHORD_SPREAD) };
    let c = normalize_or(ca.normalize().lerp(cb.normalize(), k), cb);
    let chords = dirs.map(|d| normalize_or(c - d * c.dot(d), c));
    (dirs, chords)
}

/// The wing piece: three bones from the root high on the body wall, the blades, the landmarks.
pub(crate) fn wing(p: &Params, root: Vec3, ctx: &Ctx) -> Piece {
    let girth = ctx.art.prop("limb_girth") * ctx.shape.girth();
    let lens = [p.get("upper_length"), p.get("lower_length"), p.get("foot_length")];
    let span: f32 = lens.iter().sum();
    let uw = p.get("upper_width") * girth;
    let lw = p.get("lower_width") * girth;
    let radii = [[0.5 * uw, 0.45 * uw], [0.5 * lw, 0.45 * lw], [0.35 * lw, 0.3 * lw], [0.2 * lw, 0.18 * lw]];
    let (dirs, chords) = wing_frames(p.get("fold"));
    let mut pts = vec![root];
    for i in 0..3 {
        pts.push(pts[i] + dirs[i] * lens[i]);
    }
    let joints = [ball("shoulder", [80.0, 60.0, 80.0]), hinge("elbow", -10.0, 150.0), hinge("wrist", -10.0, 150.0)];
    let mut piece = Piece::with_blend(ctx.soft(0.4 * radii[0][0]));
    for i in 0..3 {
        let up = normalize_or(dirs[i].cross(chords[i]), Vec3::Y);
        piece.seg_shaped(BONES[i], pts[i], pts[i + 1], up, radii[i], radii[i + 1], joints[i].clone(), SectionShape::default(), SectionShape::default());
    }
    // A soft root where the wing leaves the body wall (a bridge to the trunk).
    let rr = [radii[0][0] * 1.3, lens[0] * 0.25, radii[0][1] * 1.3];
    piece.mass(
        Mass::new("wing_root", 0, root + dirs[0] * (0.15 * lens[0]), rr, basis(dirs[0], chords[0]))
            .tissue(Tissue::Soft, "flank")
            .blend(ctx.soft(0.5 * rr[0]))
            .bind_parent(0.5),
    );

    // The blades: each bone is the leading edge of its own blade, which trails behind it along the chord.
    let chord = p.get("chord").max(0.05) * span;
    for i in 0..3 {
        let (a, mut b) = (pts[i], pts[i + 1]);
        if i == 2 {
            b += dirs[2] * (HAND_OVERHANG * lens[2]);
        }
        let c = chords[i];
        let n = dirs[i].cross(c);
        let half = |t: f32| 0.5 * chord * lerp(BLADE_CHORD[i][0], BLADE_CHORD[i][1], t);
        let mut path = Vec::with_capacity(BLADE_POINTS);
        let mut sections = Vec::with_capacity(BLADE_POINTS);
        for k in 0..BLADE_POINTS {
            let t = k as f32 / (BLADE_POINTS - 1) as f32;
            let h = half(t);
            // The blade's end rounds off: the hand's tip closes to a point.
            let h = if i == 2 { h * (1.0 - 0.6 * smooth((t - 0.6) / 0.4)) } else { h };
            path.push(a.lerp(b, t) + c * h);
            sections.push([h.max(1e-3), (BLADE_THICKNESS * h).max(radii[i + 1][1] * 0.5).max(5e-4)]);
        }
        let mid = path[BLADE_POINTS / 2];
        let size = [sections.iter().map(|s| s[0]).fold(1e-4, f32::max), 0.5 * (b - a).length().max(1e-4), sections.iter().map(|s| s[1]).fold(1e-4, f32::max)];
        piece.parts.push(Part {
            name: format!("wing.{}", BONES[i]),
            kind: PartKind::Loft,
            segment: i as u32,
            center: mid.to_array(),
            axes: [c.to_array(), dirs[i].to_array(), normalize_or(n, Vec3::Y).to_array()],
            size,
            tissue: Tissue::Membrane,
            zone: "web".to_string(),
            // params[3] = 1: the blades replace the wing's own tube surface.
            params: [0.0, 0.0, 0.0, 1.0],
            design: "blade".to_string(),
            path: path.into_iter().map(|q| q.to_array()).collect(),
            sections,
            profile: Vec::new(),
        });
    }

    piece.anchor("knee", pts[1], dirs[0] - dirs[1], 1);
    piece.anchor("foot", pts[3], dirs[2], 2);
    for (name, i, seg) in [("wing_root", 0, 0), ("wing_elbow", 1, 1), ("wing_wrist", 2, 2), ("wing_tip", 3, 2)] {
        piece.landmark(name, pts[i], seg);
    }
    piece
}

// ------------------------------------------------------------------ module

/// A wing: three bones and the blades of the wing surface.
pub(crate) struct Wing;
pub(crate) static MODULE: Wing = Wing;

impl ConstructionModule for Wing {
    fn id(&self) -> ModuleId {
        ModuleId::new("wing").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Limb], structures: vec![StructureKind::Limb] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("fold", Fraction, (0.0, 1.0), 0.0, structure_binding("{node}", "fold")),
            spec("chord", Fraction, (0.05, 1.0), 0.35, structure_binding("{node}", "chord")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in cx.graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb && is_wing(&n.role)) {
            let Some(id) = pid(&limb_part(&n.id)) else { continue };
            let p = cx.params_of(&n.structure);
            let get = |k: &str, d: f32| p.map_or(d, |p| p.get(k));
            let values = vec![
                ("fold", get("fold", 0.0), Source::Species, structure_binding(&n.structure, "fold")),
                ("chord", get("chord", 0.35), Source::Species, structure_binding(&n.structure, "chord")),
            ];
            out.parts.push(declare_part(&schema, id, FormLevel::Primary, RegionClass::Limb, vec![n.id.clone()], false, values));
        }
        out.relations = mirror_relations(&out.parts);
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        // The root sits high on the body wall, above the low limb socket the anchor marks.
        let left = st.pg.left();
        let root = st.pg.surface(0.8 * left, 0.6, 0.8);
        let piece = wing(st.params, root, st.ctx);
        let built = Built::of_piece(&piece, &|item| match item {
            Item::Part(_) => FormLevel::Primary,
            _ => FormLevel::Secondary,
        });
        st.out = Some(piece);
        Ok(built)
    }

    fn realize(&self, part: &thrum_gen_design::Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        PartGeom::of_node(graph, node_index(graph, part.anatomy.first()?)?)
    }

    fn validate(&self, _cx: &ValidateCtx<'_>) -> Vec<Finding> {
        Vec::new()
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
