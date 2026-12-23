//! Ears: a two-bone cartilage leaf on the skull, and its designed loft.

use crate::design::{scale, set};
use crate::geom::*;
use crate::library::clump::tufts;
use crate::library::{
    measured, mirror_relations, module_finding, node_index, node_part, part_binding, pid, spec, structure_binding, Built, ConstructionModule, DeclareCtx,
    Declared, DeformationSpec, Item, PartGeom, PartsPass, Stage, ValidateCtx,
};
use crate::piece::{ball, Ctx, Mass, Piece};
use crate::spec::Params;
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Result, StructureKind, Tissue};
use thrum_gen_design::ear_outline::{Teardrop, TEARDROP};
use thrum_gen_design::{
    Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, Part, PartSchema, RegionClass, Relation, RelationId, RelationKind, RevisionOp, Source,
    Spring, Unit,
};

pub(crate) fn ear(p: &Params, root: Vec3, f: Vec3, up: Vec3, hh: f32, ctx: &Ctx) -> Piece {
    let fs = ctx.face;
    let scale = ctx.art.prop("ear");
    let mut len = p.get("length") * scale * ctx.shape.ear_length();
    if let Some(t) = fs.target("ear.length", len / hh) {
        len = t * hh * length_shift(p);
    }
    let sh = ctx.shape;
    // Rounded leaf ↔ pointed blade.
    let sharp = (0.5 * sh.sharp() + 0.5 * p.get("point")).clamp(0.0, 1.0);
    let mut w = p.get("width") * scale * ctx.shape.ear_width() * (1.0 + 0.3 * (sh.round - 0.5) - 0.2 * (sh.angular - 0.5));
    if let Some(t) = fs.target("ear.width", w / len) {
        w = t * len;
    }
    let mut th = p.get("thickness");
    if let Some(t) = fs.target("ear.thickness", th / w) {
        th = t * w;
    }
    let droop = p.get("droop");
    let cup = p.get("cup");
    let x = Vec3::X;
    let (tr, sr) = (p.get("tilt").to_radians(), p.get("splay").to_radians());
    let v1 = up * tr.cos() - f * tr.sin();
    let v = normalize_or(v1 * sr.cos() + x * sr.sin(), up);
    // The blade faces forward and a little outward.
    let n_ref = normalize_or(f + x * 0.35, f);
    let nb = normalize_or(n_ref - v * n_ref.dot(v), f);
    // The bend at the ear's joint follows the curvature rule: soft arc ↔ angular kink.
    let back = (4.0 + 20.0 * sh.angular).to_radians();
    let tb = normalize_or(v * back.cos() - nb * back.sin(), v);
    let o = x - up * 0.5;
    let o_perp = normalize_or(o - tb * o.dot(tb), x);
    let a = (droop * 100.0).to_radians();
    let td = normalize_or(tb * a.cos() + o_perp * a.sin(), tb);
    let nt = normalize_or(nb - td * nb.dot(td), nb);

    let joint_at = lerp(0.5, 0.38, sharp);
    let p1 = root + v * (joint_at * len);
    let p2 = p1 + td * ((1.0 - joint_at) * len);
    let mut r0 = [w * 0.5 * lerp(0.6, 0.85, sharp), th * 0.5];
    if let Some(t) = fs.target("ear.root.width", lerp(0.6, 0.85, sharp)) {
        r0[0] = w * 0.5 * t;
    }
    let r1 = [w * 0.5 * lerp(1.0, 0.78, sharp), th * 0.45];
    let r2 = [(w * 0.5 * lerp(0.55, 0.06, sharp)).max(th * 0.3), th * 0.3];
    let mut piece = Piece::with_blend(ctx.soft(0.4 * r0[0]));
    piece.seg("base", root, p1, nb, r0, r1, ball("ear", [35.0, 30.0, 35.0]));
    piece.seg("tip", p1, p2, nt, r1, r2, ball("ear", [35.0, 30.0, 35.0]));
    piece.anchor("tip", p2, td, 1);

    // Base of the ear: a funnel rising from the skull (a bridge into it); the inner
    // face of the leaf. Fine interior detail is painted, not modelled.
    let ax = basis(v, nb);
    let rb = [r0[0] * 0.95, len * 0.22, th * 2.8];
    piece.mass(
        Mass::new("base", 0, root + v * (0.12 * len), rb, [ax[0], ax[1], ax[2]])
            .tissue(Tissue::Soft, "ear_outer")
            .blend(ctx.soft(0.5 * rb[2]))
            .bind_parent(0.5),
    );
    // The inner face: a broad flat mass just proud of the front of the leaf.
    let rc = [r1[0] * (0.55 + 0.25 * cup), joint_at * len * 0.6, th * 0.45];
    piece.mass(
        Mass::new("cup", 0, root.lerp(p1, 0.75) + nb * (0.25 * th), rc, [ax[0], ax[1], ax[2]])
            .tissue(Tissue::Cartilage, "ear_inner")
            .blend(ctx.soft(0.3 * rc[2]))
            .bind_self(1, 0.4),
    );
    // Ear-tip tufts (lynx tips) for keen shape languages.
    let tuft = p.get("tuft");
    if tuft > 0.05 {
        let a = p2 - td * (0.12 * len);
        tufts(&mut piece, "tip", 1, a, a, td, td, (0.15 + 0.3 * tuft) * len, (r2[0] + th * 0.5) * 0.6, "ear_outer", ctx);
    }
    piece.landmark("ear_base", root, 0);
    piece
}

/// The archetype's own move of its ear length (adaptation, revised proportions; the design solve's
/// `length_shift`): a face-table `ear.length` is the archetype's design, so it moves with it rather
/// than replacing what the phenotype did to it.
fn length_shift(p: &Params) -> f32 {
    let k = p.get("length_shift");
    if k > 0.0 {
        k
    } else {
        1.0
    }
}

/// The ear designs of the archetypes as parameter changes, applied in the archetype solve.
pub(crate) fn apply_design(params: &mut [Option<Params>], i: usize, design: &str) {
    match design {
        "blade" => {
            set(params, i, "point", &|_| 1.0);
            scale(params, i, &["width"], 0.75);
            set(params, i, "tilt", &|v| v - 6.0);
            set(params, i, "droop", &|_| 0.0);
        }
        "round" => {
            set(params, i, "point", &|_| 0.0);
            scale(params, i, &["width"], 1.3);
        }
        "lop" => {
            set(params, i, "droop", &|v| v.max(0.75));
            scale(params, i, &["width"], 1.15);
            set(params, i, "splay", &|v| v + 20.0);
        }
        PENDANT => {
            set(params, i, "hang", &|_| 1.0);
            set(params, i, "droop", &|_| 1.0);
            set(params, i, "point", &|_| 0.0);
            set(params, i, "splay", &|_| PENDANT_SPLAY);
            set(params, i, "curve", &|v| v.max(PENDANT_CURVE));
            scale(params, i, &["width"], 1.3);
        }
        _ => {}
    }
}

/// The pendant design: large thick teardrop ears hanging with gravity from a fold high on the
/// back of the skull, lying against the head and flaring out at the bottom.
pub(crate) const PENDANT: &str = "pendant";
/// Splay the pendant design starts from; a repair that splays further flares the hang outward.
const PENDANT_SPLAY: f32 = 60.0;
/// Highest a pendant ear's root sits on the skull: degrees from the top of the skull section.
const PENDANT_ROOT_FROM_TOP: f32 = 55.0;
/// Share of a pendant ear's length in the fold at its root (the first bone).
const PENDANT_FOLD: f32 = 0.2;
/// Width of a pendant ear (widest) over its length, and the band the design keeps it in.
const PENDANT_WIDTH: (f32, f32) = (0.66, 0.76);
/// Outward swing (degrees) of a pendant ear's hang: it stands a little off the head.
const PENDANT_CURVE: f32 = 32.0;
/// Lowest a pendant ear's tip may hang, as a fraction of its root's height above the ground: it
/// stays well clear of the ground and the paws however low the head is carried.
const PENDANT_TIP_FLOOR: f32 = 0.35;
/// Thickness of a pendant ear over its widest width.
pub(crate) const PENDANT_THICKNESS: f32 = 0.28;
/// The cup of the pendant loft profile (`thrum-gen-mesh::loft`): its bow over the widest width.
const PENDANT_CUP: f32 = 0.16;
/// The root flare of every loft (`thrum-gen-mesh::loft`, `ROOT_FLARE`): a pendant ear's at the
/// default `ear.base.burr` of 0.5.
const PENDANT_ROOT_FLARE: f32 = 0.3;

/// Degrees from the top of the skull section to `pos`, seen along the skull.
fn root_angle(pg: &crate::piece::ParentGeom, pos: Vec3) -> f32 {
    let o = pos - pg.c;
    (o.dot(pg.x) * pg.left()).atan2(o.dot(pg.z)).to_degrees()
}

/// `pos` moved around the skull section to `deg` degrees from its top, at the same relative depth.
fn root_at_angle(pg: &crate::piece::ParentGeom, pos: Vec3, deg: f32) -> Vec3 {
    let o = pos - pg.c;
    let left = pg.left();
    let (ox, oz) = (o.dot(pg.x), o.dot(pg.z));
    let rho = (ox * ox + oz * oz).sqrt();
    if rho < 1e-9 {
        return pos;
    }
    let reach = section_radius(pg.r, &pg.shape, ox / rho, oz / rho).max(1e-9);
    let to = deg.to_radians();
    let along = o - pg.x * ox - pg.z * oz;
    pg.surface(left * to.sin(), to.cos(), rho / reach) + along
}

/// A root moved up around the skull section toward its top, to at most `from_top` degrees from
/// the top, at the same relative depth: ears set high on the head.
fn raised_root(pg: &crate::piece::ParentGeom, pos: Vec3, from_top: f32) -> Vec3 {
    let o = pos - pg.c;
    let left = pg.left();
    let (ox, oz) = (o.dot(pg.x), o.dot(pg.z));
    let rho = (ox * ox + oz * oz).sqrt();
    if rho < 1e-9 {
        return pos;
    }
    let phi = (ox * left).atan2(oz);
    let to = from_top.to_radians();
    if phi <= to {
        return pos;
    }
    let reach = section_radius(pg.r, &pg.shape, ox / rho, oz / rho).max(1e-9);
    let depth = rho / reach;
    let along = o - pg.x * ox - pg.z * oz;
    pg.surface(left * to.sin(), to.cos(), depth) + along
}

/// The teardrop outline of a pendant ear from the face vocabulary: root width, where it is widest,
/// its taper toward the tip and how pointed the tip is (`thrum_gen_design::ear_outline`); the
/// construction's own where the vocabulary sets none.
pub(crate) fn teardrop_of(fs: &crate::library::face::FaceSpec) -> Teardrop {
    let t = TEARDROP;
    let v = |k: &str, legacy: f32| fs.target(k, legacy).unwrap_or(legacy);
    Teardrop {
        root: v("ear.root.width", t.root),
        widest: v("ear.leather.widest_at", t.widest),
        taper: v("ear.leather.taper", t.taper),
        tip: v("ear.tip.shape", t.tip),
    }
}

/// A pendant ear: a short fold up and out of the skull (the first bone), then the leaf hanging
/// with gravity (the second bone), bowing out toward the bottom. `root` is the attachment, `f` the
/// head's forward axis.
pub(crate) fn pendant_ear(p: &Params, root: Vec3, f: Vec3, hh: f32, ctx: &Ctx) -> Piece {
    let fs = ctx.face;
    let scale = ctx.art.prop("ear");
    let mut len = p.get("length") * scale * ctx.shape.ear_length();
    if let Some(t) = fs.target("ear.length", len / hh) {
        len = t * hh * length_shift(p);
    }
    let sh = ctx.shape;
    let w_raw = p.get("width") * scale * ctx.shape.ear_width() * (1.0 + 0.3 * (sh.round - 0.5) - 0.2 * (sh.angular - 0.5));
    let mut width = w_raw.clamp(PENDANT_WIDTH.0 * len, PENDANT_WIDTH.1 * len);
    if let Some(t) = fs.target("ear.width", width / len) {
        width = t * len;
    }
    let mut th = p.get("thickness").max(PENDANT_THICKNESS * width);
    if let Some(t) = fs.target("ear.thickness", th / width) {
        th = t * width;
    }
    let x = Vec3::X;
    let down = Vec3::NEG_Y;
    // Forward along the ground, whatever the head's pitch: the hang follows gravity.
    let fh = normalize_or(Vec3::new(0.0, 0.0, f.z), Vec3::Z);
    // Splay past the design's opens the hang outward (a repair's way of clearing it).
    let mut flare = (p.get("curve") + 0.3 * (p.get("splay") - PENDANT_SPLAY).max(0.0)).clamp(0.0, 45.0);
    if let Some(t) = fs.target("ear.leather.hang", flare) {
        flare = t;
    }
    // The fold carries the leaf out beside the skull, so it hangs a little off the head.
    let mut fold = normalize_or(x + Vec3::Y * 0.8 - fh * 0.15, x);
    if let Some(t) = fs.target("ear.root.fold_angle", fold.y.clamp(-1.0, 1.0).asin().to_degrees()) {
        let out = normalize_or(x - fh * 0.15, x);
        let a = t.to_radians();
        fold = normalize_or(out * a.cos() + Vec3::Y * a.sin(), x);
    }
    let mut lift = PENDANT_FOLD;
    if let Some(t) = fs.target("ear.base.lift", lift) {
        lift = t;
    }
    let p1 = root + fold * (lift * len);
    // The chord of the hang: down, out by the flare, a little back.
    let fr = flare.to_radians();
    let mut hang = normalize_or(down * fr.cos() + x * fr.sin() - fh * 0.12, down);
    if let Some(t) = fs.target("ear.leather.swing", hang.dot(fh).clamp(-1.0, 1.0).asin().to_degrees()) {
        hang = normalize_or(down * fr.cos() + x * fr.sin() + fh * t.to_radians().tan(), down);
    }
    let mut hang_len = (1.0 - lift) * len;
    // Never down to the ground or the paws: a low head shortens the hang (recorded as a repair).
    let floor = PENDANT_TIP_FLOOR * root.y.max(0.0);
    let drop = -hang.y.min(-1e-3);
    let room = ((p1.y - floor) / drop).max(0.25 * hang_len);
    let shortened = room < hang_len;
    if shortened {
        hang_len = room;
    }
    let p2 = p1 + hang * hang_len;
    // The leaf faces out and a little forward; its normal is kept square to each bone.
    // Turned well forward, so the broad face of both ears frames the face; `ear.leather.facing`
    // sets how far it turns out from forward (the construction's own is about 31 degrees).
    let mut n_ref = normalize_or(x * 0.6 + fh, x);
    if let Some(t) = fs.target("ear.leather.facing", (n_ref.dot(x)).clamp(-1.0, 1.0).asin().to_degrees()) {
        let a = t.to_radians();
        n_ref = normalize_or(fh * a.cos() + x * a.sin(), x);
    }
    let normal = |along: Vec3| normalize_or(n_ref - along * n_ref.dot(along), x);
    let (d0, d1) = (normalize_or(p1 - root, fold), normalize_or(p2 - p1, hang));
    let half = 0.5 * width;
    let t2 = 0.5 * th;
    // Bone radii `[half width, half thickness]` follow the teardrop; the loft redraws it finely.
    let drop_shape = teardrop_of(fs);
    let r0 = [half * drop_shape.width(0.0), t2 * 0.95];
    let r1 = [half * drop_shape.width(lift), t2];
    let r2 = [half, t2 * 0.8];
    let mut piece = Piece::with_blend(ctx.soft(0.4 * r0[0]));
    piece.seg("base", root, p1, normal(d0), r0, r1, ball("ear", [35.0, 30.0, 35.0]));
    piece.seg("tip", p1, p2, normal(d1), r1, r2, ball("ear", [35.0, 30.0, 35.0]));
    piece.anchor("tip", p2, hang, 1);
    if shortened {
        piece.repairs.push(thrum_gen_core::Repair {
            constraint: "anatomy.ground".to_string(),
            structure: "ear".to_string(),
            parameter: "length".to_string(),
            from: len,
            to: lift * len + hang_len,
        });
    }

    // The fold: a soft funnel rising from the skull (a bridge into it).
    let a0 = basis(d0, normal(d0));
    let mut rb = [r1[0] * 0.95, (p1 - root).length() * 0.6 + 0.2 * t2, th * 1.2];
    if let Some(t) = fs.target("ear.base.burr", 0.5) {
        let k = 0.6 + 0.8 * t;
        rb = [rb[0] * k, rb[1], rb[2] * k];
    }
    piece.mass(
        // A pendant ear's thick outer lobe is its feathering; the leather is the cartilage cup.
        Mass::new("base", 0, root.lerp(p1, 0.5), rb, [a0[0], a0[1], a0[2]]).tissue(Tissue::Fur, "ear_outer").blend(ctx.soft(0.5 * rb[2])).bind_parent(0.5),
    );
    // The leaf: a broad flat mass along the hanging bone.
    let a1 = basis(d1, normal(d1));
    let rc = [half * 0.8, hang_len * 0.38, t2 * 0.9];
    piece.mass(
        Mass::new("cup", 1, p1.lerp(p2, 0.55), rc, [a1[0], a1[1], a1[2]]).tissue(Tissue::Cartilage, "ear_inner").blend(ctx.soft(0.3 * rc[2])).bind_self(0, 0.4),
    );
    piece.landmark("ear_base", root, 0);
    piece
}

/// The designed loft of a pendant ear: a smooth curve from the root through the fold and down the
/// hang, bowing out toward the bottom (the bones are its chords), with teardrop sections of real
/// thickness. Computed for the left ear and mirrored for the right, like every loft.
pub(crate) fn pendant_loft(node: &AnatomyNode, thick: f32, fs: &crate::library::face::FaceSpec) -> Option<thrum_gen_core::Part> {
    let right = node.side == thrum_gen_core::Side::Right;
    let un = |a: [f32; 3]| if right { mirror_v(v3(a)) } else { v3(a) };
    let (s0, s1) = (node.segments.first()?, node.segments.get(1)?);
    let (root, p1, p2) = (un(s0.start), un(s0.end), un(s1.end));
    let hang = p2 - p1;
    let hang_len = hang.length();
    if hang_len <= 1e-6 || (p1 - root).length() <= 1e-6 {
        return None;
    }
    let half = s1.radii_end[0].max(s0.radii_start[0]).max(1e-4);
    let t2 = s0.radii_start[1].max(s1.radii_start[1]).max(1e-4) * thick;
    // Outward bow of the hang, growing toward the bottom (the bottom flares out).
    let out = Vec3::X;
    let bow = 0.1 * hang_len;
    let lift = Vec3::Y * (0.04 * (p1 - root).length());
    let curl = fs.target("ear.tip.curl", 0.0).map(|c| c.to_radians().tan() * hang_len);
    let hang_at = |s: f32| {
        // `s (1 - s)` keeps both ends on the bones; the bow peaks below the middle.
        let mut q = p1 + hang * s + out * (bow * 4.0 * s * (1.0 - s) * (0.4 + 0.6 * s));
        if let Some(c) = curl {
            // The last stretch curls out (or in) toward the tip.
            q += out * (0.5 * c * ((s - 0.6).max(0.0) / 0.4).powi(2));
        }
        q
    };
    let fold_len = (p1 - root).length();
    let radius = fs.target("ear.root.fold_radius", 0.0).filter(|r| *r > 1e-4);
    let mut path: Vec<Vec3> = Vec::new();
    match radius {
        // A rounded fold: the path leaves the base and joins the hang through an arc of this radius
        // (a quadratic Bezier on the corner), so the leather turns
        // over a soft roll instead of a corner.
        Some(r) => {
            let d0 = normalize_or(p1 - root, Vec3::X);
            let d1 = normalize_or(hang_at(0.1) - p1, hang);
            let turn = d0.dot(d1).clamp(-1.0, 1.0).acos();
            // The arc's tangent lengths: equal (a circle's) unless the short base or the hang
            // cannot hold it; the hang side then still takes its full share, so the roll stays wide.
            let t = r * (fold_len + hang_len) * (0.5 * turn).tan();
            let (t0, t1) = (t.min(0.8 * fold_len), t.min(0.45 * hang_len));
            let s_b = t1 / hang_len;
            let (a, b) = (p1 - d0 * t0, hang_at(s_b));
            path.push(root);
            if (a - root).length() > 0.25 * fold_len {
                path.push(root.lerp(a, 0.5) + lift);
            }
            // Three points on the arc and four down the hang: the loft's spline rounds between them.
            const ARC: usize = 2;
            for k in 0..=ARC {
                let u = k as f32 / ARC as f32;
                path.push(a * (1.0 - u) * (1.0 - u) + p1 * (2.0 * u * (1.0 - u)) + b * (u * u));
            }
            for k in 1..=4 {
                let s = s_b + (1.0 - s_b) * k as f32 / 4.0;
                path.push(hang_at(s));
            }
        }
        None => {
            path.extend([root, root.lerp(p1, 0.5) + lift, p1]);
            for k in 1..=6 {
                path.push(hang_at(k as f32 / 6.0));
            }
        }
    }
    let mut cum = vec![0.0f32];
    for w in path.windows(2) {
        cum.push(cum[cum.len() - 1] + (w[1] - w[0]).length());
    }
    let total = cum[cum.len() - 1].max(1e-9);
    let drop_shape = teardrop_of(fs);
    let sections: Vec<[f32; 2]> = cum
        .iter()
        .map(|a| {
            let w = drop_shape.width(a / total);
            [(half * w).max(1e-4), (t2 * (0.75 + 0.25 * w)).max(1e-4)]
        })
        .collect();
    let (first, last) = (path[0], path[path.len() - 1]);
    // The leaf's frame from the hanging bone: broad fore and aft, thin across (out of the head).
    let axes = basis(last - first, un(s1.up));
    let size = [half, (0.5 * (last - first).length()).max(1e-4), t2];
    let fix = |v: Vec3| if right { mirror_v(v) } else { v };
    let zone = if node.zone.is_empty() { "ear_outer".to_string() } else { node.zone.clone() };
    // The pillow section, the arch over the fold and the root's flare when the vocabulary sets any
    // of them (`thrum-gen-mesh::loft`, `Profile::Pendant`); none set keeps the profile's own.
    let fullness = fs.target("ear.leather.fullness", -1.0);
    let arch = fs.target("ear.base.arch", 0.0);
    let burr = fs.target("ear.base.burr", 0.5);
    // With them comes the outline itself, which the mesh samples at every station of the sweep.
    let profile = if fullness.is_some() || arch.is_some() || burr.is_some() {
        let mut v = vec![fullness.unwrap_or(-1.0), arch.unwrap_or(0.0), PENDANT_ROOT_FLARE * burr.unwrap_or(0.5) / 0.5];
        v.extend(drop_shape.to_array());
        v
    } else {
        Vec::new()
    };
    Some(thrum_gen_core::Part {
        name: "loft".to_string(),
        kind: thrum_gen_core::PartKind::Loft,
        segment: 0,
        center: fix(first.lerp(last, 0.5)).to_array(),
        axes: [fix(axes[0]).to_array(), fix(axes[1]).to_array(), fix(axes[2]).to_array()],
        size,
        // The lobe's thickness is its feathering; its leather is a few millimetres of cartilage,
        // too thin for the body's voxels. As a mass it is coat (it shades as an ear either way).
        tissue: Tissue::Fur,
        zone,
        // The loft profile's cup, rim roundness and edge curl when the vocabulary sets them, offset
        // so that `0` keeps the profile's own (see `thrum-gen-mesh::loft`, `Profile::Pendant`).
        params: [
            fs.target("ear.leather.cup", PENDANT_CUP).map_or(0.0, |c| 1.0 + c),
            fs.target("ear.rim.roundness", 0.5).map_or(0.0, |r| 1.0 + r),
            fs.target("ear.leather.curl", 0.0).map_or(0.0, |c| 2.0 + c),
            1.0,
        ],
        design: PENDANT.to_string(),
        path: path.into_iter().map(|q| fix(q).to_array()).collect(),
        sections,
        profile,
    })
}

// ------------------------------------------------------------------ module

/// One ear design. The designs share the cartilage leaf and its loft; each is its own module so a
/// revision swaps an ear's design with `SetModule` (keeping its parameters, which every design
/// shares) and the design's changes in the archetype solve follow.
pub(crate) struct EarModule {
    id: &'static str,
    /// The archetype design id it realizes (a swap to this module takes it).
    design: &'static str,
    /// Further archetype designs it realizes.
    also: &'static [&'static str],
    /// Default droop of the design.
    droop: f32,
}

pub(crate) static ROUND: EarModule = EarModule { id: "ear.round", design: "round", also: &[], droop: 0.1 };
pub(crate) static PRICKED: EarModule = EarModule { id: "ear.pricked", design: "blade", also: &[], droop: 0.0 };
pub(crate) static LEAF: EarModule = EarModule { id: "ear.leaf", design: "leaf", also: &[], droop: 0.2 };
/// Floppy ears: the hanging pendant ear, and the older lop (a leaf bent down at its joint).
pub(crate) static FLOPPY: EarModule = EarModule { id: "ear.floppy", design: PENDANT, also: &["lop"], droop: 0.75 };
const DESIGNS: [&EarModule; 4] = [&ROUND, &PRICKED, &LEAF, &FLOPPY];
/// The design an archetype without one gets.
pub(crate) const DEFAULT_DESIGN: &str = "round";

/// The module of an archetype ear design (`round` for none or an unknown one).
pub(crate) fn for_design(design: &str) -> &'static EarModule {
    DESIGNS.into_iter().find(|m| m.design == design || m.also.contains(&design)).unwrap_or(&ROUND)
}

/// The archetype design id an ear module realizes.
pub(crate) fn design_of(module: &ModuleId) -> Option<&'static str> {
    DESIGNS.into_iter().find(|m| module.as_str() == m.id).map(|m| m.design)
}

/// The ear module's own parameters of a vocabulary kind: the ear's droop, tip tuft and pendant hang
/// switch, the root's sink into the skull.
fn ear_extras(kind: &str, droop: f32, node: &str) -> Vec<ParamSpec> {
    use Unit::*;
    match kind {
        "ear" => vec![
            spec("droop", Fraction, (0.0, 1.0), droop, structure_binding("ear", "droop")),
            spec("tuft", Fraction, (0.0, 1.0), 0.0, structure_binding("ear", "tuft")),
            // Pendant ears: how fully the leaf hangs with gravity.
            spec("hang", Fraction, (0.0, 1.0), 0.0, structure_binding("ear", "hang")),
        ],
        "root" => vec![spec("sink", Fraction, (0.0, 1.0), 0.0, part_binding(node, "loft", "sink"))],
        _ => Vec::new(),
    }
}

/// Sink of a root point into a parent volume as a fraction of the root's size (negative: outside).
pub(crate) fn sink_fraction(parent: &PartGeom, graph: &AnatomyGraph, root: Vec3, size: f32) -> f32 {
    -parent.distance(graph, root) / size.max(1e-6)
}

/// The skull as ears, horns and eyes attach to it: the head's skull bone and the masses on it.
pub(crate) fn skull_geom(graph: &AnatomyGraph) -> Option<PartGeom> {
    let head = graph.nodes.iter().position(|n| n.kind == StructureKind::Head)?;
    let mut g = PartGeom::of_segment(graph, head, 0)?;
    let n = &graph.nodes[head];
    g.blobs = Some(n.blobs.iter().enumerate().filter(|(_, b)| b.segment == 0 && !b.subtract).map(|(i, _)| i).collect());
    let s = &n.segments[0];
    g.size = 0.5 * (s.radii_start[0] + s.radii_start[1]);
    // With a face cage the skull is the head's primary form, the surface the cage lies on.
    g.head_form = crate::library::head_form::form(graph).is_some();
    Some(g)
}

/// The `(default, revised)` depth of the `AttachedTo` relation from the part of node `node`
/// (named `head/<what><side>`) to the skull, when a revision changed it.
pub(crate) fn revised_depth(applied: &crate::overrides::Applied, what: &str, node: &str) -> Option<(f32, f32)> {
    let side = if node.ends_with(".left") {
        ".left"
    } else if node.ends_with(".right") {
        ".right"
    } else {
        ""
    };
    let (me, skull) = (pid(&format!("head/{what}{side}"))?, pid("head/skull")?);
    match applied.relations.get(&RelationId::new("attached_to", &me, &skull).ok()?)? {
        (RelationKind::AttachedTo { depth: d0, .. }, RelationKind::AttachedTo { depth: d1, .. }) => Some((*d0, *d1)),
        _ => None,
    }
}

impl ConstructionModule for EarModule {
    fn id(&self) -> ModuleId {
        ModuleId::new(self.id).expect("ear module ids are well formed")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Appendage], structures: vec![StructureKind::Ear] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        Vec::new()
    }

    /// The vocabulary's ear kinds (every ear design shares them), with the ear module's own
    /// parameters: the ear's droop, tip tuft and pendant hang switch, the root's sink.
    fn part_schemas(&self) -> Vec<PartSchema> {
        let droop = self.droop;
        crate::library::face::part_schemas("ear", &|kind| ear_extras(kind, droop, "{node}"))
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let mut out = Declared::default();
        let skull = skull_geom(cx.graph);
        for n in cx.nodes_of(self) {
            let (Some(id), Some(p)) = (node_part(cx.graph, n), cx.params_of(&n.structure)) else { continue };
            let side = if n.id.ends_with(".right") { "right" } else { "left" };
            let s = n.structure.as_str();
            for (k, _) in crate::library::face::kinds_of("ear") {
                let extras = ear_extras(k.kind, self.droop, &n.id);
                let value = |name: &str| match name {
                    "droop" => p.get("droop").clamp(0.0, 1.0),
                    "tuft" => p.get("tuft").clamp(0.0, 1.0),
                    "hang" => p.get("hang").clamp(0.0, 1.0),
                    _ => 0.0,
                };
                let extra = extras
                    .iter()
                    .map(|e| {
                        let binding = match e.name.as_str() {
                            "sink" => part_binding(&n.id, "loft", "sink"),
                            other => structure_binding(s, other),
                        };
                        let source = if e.name == "hang" { Source::Archetype } else { Source::Species };
                        let d = thrum_gen_design::ParamDeclaration { value: value(&e.name), range: e.range, unit: e.unit, source, binding };
                        (e.name.as_str(), d)
                    })
                    .collect();
                out.parts.extend(crate::library::face::declare_kind(k, side, cx.graph, vec![n.id.clone()], false, extra));
                if k.key != "ear" {
                    out.relations.extend(crate::library::face::parent_relation(k, side));
                }
            }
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
                let hang = p.get("hang") > 0.5;
                let anchor = Vec3::from_array(st.anchor.position);
                // A pendant ear is set high on the back of the skull.
                let mut base = if hang { raised_root(st.pg, anchor, PENDANT_ROOT_FROM_TOP) } else { anchor };
                if let Some(t) = ctx.face.target("ear.root.angle", root_angle(st.pg, base)) {
                    base = root_at_angle(st.pg, base, t);
                }
                let pos = crate::build::shifted_root(st.pg, base, p.get("root_shift"));
                let hh = crate::library::skull_muzzle::head_dims(st.parent_params, ctx).hr;
                let make = |at: Vec3| if hang { pendant_ear(p, at, st.pg.y, hh, ctx) } else { ear(p, at, st.pg.y, st.pg.z, hh, ctx) };
                let mut piece = make(pos);
                // A revised `AttachedTo` depth sinks the root further into (or out of) the skull,
                // along the anchor's outward direction, by the change times the root's size.
                if let Some((d0, d1)) = revised_depth(ctx.applied, "ear", st.node) {
                    let size = piece.segments.first().map_or(0.0, |s| s.radii_start[0]);
                    let out = crate::geom::normalize_or(Vec3::from_array(st.anchor.direction), st.pg.z);
                    piece = make(pos - out * ((d1 - d0) * size));
                }
                for r in &mut piece.repairs {
                    r.structure = st.structure.id.clone();
                }
                let built = Built::of_piece(&piece, &|item| match item {
                    Item::Blob(name) if name.starts_with("tuft.") => FormLevel::Tertiary,
                    _ => FormLevel::Secondary,
                });
                st.out = Some(piece);
                Ok(built)
            }
            Stage::Parts(st) if st.pass == PartsPass::Lofts => {
                let design = st.designs.and_then(|d| d.get("ear")).filter(|d| !d.is_empty()).map_or(DEFAULT_DESIGN, String::as_str);
                let id = self.id();
                let (plan, applied) = (st.plan, st.applied);
                for n in st.nodes.iter_mut().filter(|n| plan.module_of(&n.structure).is_some_and(|m| m.id() == id)) {
                    let thick = applied.part(&n.id, "loft", "thickness").map_or(1.0, |a| a.factor());
                    // Ears: thickness at least 15 % of the width, so the solid never tears to a sheet.
                    let built = if design == PENDANT {
                        pendant_loft(n, thick, st.face)
                    } else {
                        crate::build::loft(n, design, &|_, w, h| [w, h.max(0.15 * w) * thick])
                    };
                    let Some(mut part) = built else { continue };
                    if let Some(sink) = applied.part(&n.id, "loft", "sink").map(|a| a.apply(0.0)) {
                        // The root cap sinks deeper into the skull along the loft's own axis.
                        if part.path.len() > 1 {
                            let (a, b) = (Vec3::from_array(part.path[0]), Vec3::from_array(part.path[1]));
                            let dir = crate::geom::normalize_or(b - a, Vec3::Y);
                            part.path[0] = (a - dir * (sink * part.sections[0][0])).to_array();
                        }
                    }
                    n.parts.push(part);
                    st.levels.tags.insert((n.structure.clone(), Item::Part("loft".into())), FormLevel::Secondary);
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
        // The floor the construction applies: the thinness floors are set before the lofts exist
        // (they enter the bounds only afterwards), so they are measured without them.
        let unlofted: Vec<thrum_gen_core::AnatomyNode> = cx
            .graph
            .nodes
            .iter()
            .map(|n| {
                let mut n = n.clone();
                n.parts.retain(|p| p.kind != thrum_gen_core::PartKind::Loft);
                n
            })
            .collect();
        let floor = crate::build::ear_radius(&unlofted);
        for part in cx.parts().filter(|p| p.id.kind() == "ear") {
            let Some(g) = self.realize(part, cx.graph) else { continue };
            let root = part.id.child("root").unwrap_or_else(|_| part.id.clone());
            // The root lies inside the skull, at most the skull's mean radius deep.
            let sink = -skull.distance(cx.graph, g.root) / skull.size.max(1e-6);
            let band = (0.0, 1.0);
            if !(band.0..=band.1).contains(&sink) {
                out.push(
                    module_finding(
                        &cx.module,
                        "root_band",
                        &part.id,
                        Category::Anatomy,
                        format!("the root of `{}` is not seated in the skull's surface band", part.id),
                    )
                    .evidence(measured("root sink / skull radius", sink, band))
                    .recommend(vec![RevisionOp::SetParam { part: root, param: "sink".into(), value: 0.3 }]),
                );
            }
            // The root keeps the ear's thickness floor (1.5 grid cells a side).
            let node = part.anatomy.first().and_then(|n| node_index(cx.graph, n)).map(|i| &cx.graph.nodes[i]);
            let root = node.and_then(|n| n.segments.first()).map_or(0.0, |s| s.radii_start[1]);
            if root < 0.99 * floor {
                out.push(
                    module_finding(
                        &cx.module,
                        "root_thickness",
                        &part.id,
                        Category::Form,
                        format!("the root of `{}` is thinner than the ear thickness floor", part.id),
                    )
                    .evidence(measured("root half-thickness (m)", root, (floor, f32::MAX)))
                    .recommend(vec![RevisionOp::ScaleParam {
                        part: part.id.clone(),
                        param: "thickness".into(),
                        factor: floor / root.max(1e-6),
                    }]),
                );
            }
        }
        out
    }

    fn deformation(&self, cx: &DeclareCtx<'_>) -> DeformationSpec {
        let mut out = DeformationSpec::default();
        for n in cx.nodes_of(self) {
            if let Some(id) = node_part(cx.graph, n) {
                out.springs.insert(id, Spring { stiffness: 20.0 + 80.0 * n.stiffness, damping: 2.0 + 4.0 * n.stiffness });
            }
        }
        out
    }
}
