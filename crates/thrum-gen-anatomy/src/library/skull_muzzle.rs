//! Head (skull planes, orbits, cheek, brow ridge, stop, muzzle, nose pad, lips)
//! and its control structures: jaw, eyes, eyelids and brows (docs/organism.md, section 11).
//!
//! Every face vocabulary value (`ontogen.face/1`, docs/face-vocabulary.md) the builders here read
//! comes through `ctx.face` ([`crate::library::face::FaceSpec`]): each is measured on the legacy
//! construction first and corrected toward its set value only when one is set.

use crate::design::scale;
use crate::geom::*;
use crate::library::clump::{clump_count, clumps, tufts, ClumpRow};
use crate::library::eye_socket::eye_radius;
use crate::library::{
    declare_part, mirror_relations, node_index, part_binding, pid, spec, structure_binding, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec,
    Item, PartGeom, PieceStage, Stage, ValidateCtx,
};
use crate::piece::{ball, fixed, hinge, Ctx, Mass, ParentGeom, Piece};
use crate::spec::Params;
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, Anchor, JointDef, JointKind, Result, SectionShape, StructureKind, Tissue};
use thrum_gen_design::{Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, Part, PartSchema, RegionClass, Relation, RelationKind, Source, Unit};

/// Head dimensions after art direction and the face vocabulary's skull and eye values.
pub(crate) struct HeadDims {
    pub lh: f32,
    pub wh: f32,
    pub hh: f32,
    pub lm: f32,
    pub wm: f32,
    pub hm: f32,
    /// Eye radius.
    pub eye_r: f32,
    /// Eye radius before `eye.diameter`: what the cheeks and their fur are sized from, so the eye's
    /// own size leaves them alone.
    pub eye_r0: f32,
    /// The face vocabulary's units: the realized skull's width and height
    /// ([`crate::library::face::realized_skull`]).
    pub hw: f32,
    pub hr: f32,
}

pub(crate) fn head_dims(p: &Params, ctx: &Ctx) -> HeadDims {
    let hs = ctx.art.head(ctx.growth);
    let fs = ctx.face;
    use crate::library::face::{bone_skull, realized_skull};
    let mut wh = p.get("width") * hs;
    // A taller, rounder cranium than the species proportions give, rounder still for round shapes.
    let mut hh = p.get("height") * hs * 1.15 * (1.0 + 0.15 * (ctx.shape.round - 0.5));
    let (hw0, _) = realized_skull(wh, hh);
    if let Some(t) = fs.target("skull.width", hw0) {
        (wh, hh) = bone_skull(t, realized_skull(wh, hh).1 * t / hw0);
    }
    let (hw1, hr1) = realized_skull(wh, hh);
    if let Some(t) = fs.target("skull.height", hr1 / hw1) {
        hh = bone_skull(hw1, t * hw1).1;
    }
    let (hw, hr) = realized_skull(wh, hh);
    let eye_r0 = 0.5 * p.get("eye_size") * hs * ctx.art.eye(ctx.growth);
    let mut eye_r = eye_r0;
    if let Some(t) = fs.target("eye.diameter", 2.0 * eye_r0 / hw) {
        eye_r = 0.5 * t * hw;
    }
    HeadDims {
        lh: p.get("length") * hs,
        wh,
        hh,
        lm: p.get("muzzle_length") * hs * ctx.shape.muzzle_length(),
        wm: p.get("muzzle_width") * hs * ctx.shape.muzzle_width(),
        hm: p.get("muzzle_height") * hs,
        eye_r,
        eye_r0,
        hw,
        hr,
    }
}

/// Upper-muzzle profile: radii at the root and tip and their section shapes. The
/// upper muzzle (maxilla) is squared and wedge-shaped; the mandible forms the
/// lower part of the snout below it.
pub(crate) struct Muzzle {
    pub r1: [f32; 2],
    pub r2: [f32; 2],
    pub root: SectionShape,
    pub tip: SectionShape,
}

pub(crate) fn muzzle_profile(d: &HeadDims, ctx: &Ctx) -> Muzzle {
    let sh = ctx.shape;
    let fs = ctx.face;
    // Taper from the shape language: blunt and broad ↔ fine and narrow.
    let taper = (1.18 - 0.6 * sh.taper - 0.15 * (sh.angular - 0.5)).clamp(0.5, 1.2);
    let mut sq = (0.4 + 0.25 * (sh.heft - 0.5) + 0.15 * (sh.angular - 0.5) - 0.25 * (sh.round - 0.5)).clamp(0.15, 0.7);
    if let Some(t) = fs.target("muzzle.roundness", 1.0 - sq / 0.7) {
        sq = 0.7 * (1.0 - t);
    }
    let mut r1 = [d.wm * 0.5, d.hm * 0.5];
    let mut r2 = [d.wm * 0.5 * 0.72 * taper, d.hm * 0.5 * 0.62 * lerp(1.0, taper, 0.6)];
    if let Some(t) = fs.target("muzzle.width_root", 2.0 * r1[0] / d.hw) {
        r1[0] = 0.5 * t * d.hw;
    }
    if let Some(t) = fs.target("muzzle.width_tip", 2.0 * r2[0] / d.hw) {
        r2[0] = 0.5 * t * d.hw;
    }
    if let Some(t) = fs.target("muzzle.depth_root", 2.0 * r1[1] / d.hr) {
        r1[1] = 0.5 * t * d.hr;
    }
    if let Some(t) = fs.target("muzzle.depth_tip", 2.0 * r2[1] / d.hr) {
        r2[1] = 0.5 * t * d.hr;
    }
    Muzzle {
        r1,
        r2,
        root: SectionShape { dorsal: 0.9, ventral: 0.6, square: 0.8 * sq, pinch_top: 0.06, pinch_bottom: 0.0 },
        tip: SectionShape { dorsal: 0.9, ventral: 0.55, square: sq, pinch_top: 0.06 + 0.12 * sh.angular, pinch_bottom: 0.0 },
    }
}

/// The muzzle's drop below the skull axis (degrees): the species value, or `-muzzle.pitch`.
pub(crate) fn muzzle_drop(p: &Params, ctx: &Ctx) -> f32 {
    let legacy = p.get("muzzle_drop");
    match ctx.face.target("muzzle.pitch", -legacy) {
        Some(t) => -t,
        None => legacy,
    }
}

/// The head's bone chain length (skull plus muzzle bone) as `head_with` builds it: the muzzle bone
/// runs from the skull's end to the muzzle tip, which a lowered or set-back muzzle root
/// (`muzzle.root_drop`, `muzzle.set_back`) moves. Closed form, so the solve stays smooth. Without
/// those face values it is `0.8 lh + lm`.
pub(crate) fn chain_length(p: &Params, ctx: &Ctx) -> f32 {
    let d = head_dims(p, ctx);
    let fs = ctx.face;
    let lmz = d.lm + 0.3 * d.lh;
    let drop = if fs.is_set("muzzle.root_drop") { fs.value("muzzle.root_drop", 0.0) * d.hr } else { 0.0 };
    let back = if fs.is_set("muzzle.set_back") { fs.value("muzzle.set_back", 0.0) * d.hw } else { 0.0 };
    if drop == 0.0 && back == 0.0 {
        return 0.8 * d.lh + d.lm;
    }
    let md = muzzle_drop(p, ctx).to_radians();
    let along = lmz * md.cos() - back;
    let down = lmz * md.sin() + drop;
    0.5 * d.lh + (along * along + down * down).sqrt()
}

/// The head: the cranium and the muzzle, with `muzzle.length` (stop to nose tip over occiput to
/// nose tip, on the head's own profile landmarks) solved by one correction of the muzzle bone.
pub(crate) fn head(p: &Params, anchor: Vec3, neck_r: f32, has_jaw: bool, ctx: &Ctx) -> Piece {
    let piece = head_with(p, anchor, neck_r, has_jaw, ctx, None);
    let d = head_dims(p, ctx);
    let lmz = d.lm + 0.3 * d.lh;
    // A head with a face cage realizes `muzzle.length` in its head form (the visible muzzle,
    // `thrum_gen_design::head_form`): the bones keep the length the proportions give, so the
    // archetype solve's head chain, ears and heads-tall never follow the face's muzzle.
    if thrum_gen_design::head_form::design_in(ctx.designs).is_some() {
        return piece;
    }
    let (ml, hl) = muzzle_lengths(&piece);
    // The realized head runs the skull's soft tissue further back than the bone's occiput.
    let hl = hl + 0.5 * (d.hw - d.wh);
    if hl.is_nan() || hl <= 0.0 {
        return piece;
    }
    match ctx.face.target("muzzle.length", ml / hl) {
        Some(t) if t < 0.95 => {
            // The landmarks move with the bone along the muzzle: d(ml) = d(hl) = d(lmz).
            let delta = (t * hl - ml) / (1.0 - t);
            head_with(p, anchor, neck_r, has_jaw, ctx, Some((lmz + delta).max(0.2 * lmz)))
        }
        _ => piece,
    }
}

/// Stop-to-nose-tip and occiput-to-nose-tip distances of a head piece (the `muzzle.length` measure).
fn muzzle_lengths(piece: &Piece) -> (f32, f32) {
    let (Some(skull), Some(muzzle)) = (piece.segments.first(), piece.segments.get(1)) else { return (0.0, 0.0) };
    let root = piece.landmarks.iter().find(|l| l.0 == "muzzle.root").map(|l| l.1);
    let Some(pp) = crate::library::face::profile_points(&piece.segments, &piece.blobs, skull, muzzle, root) else { return (0.0, 0.0) };
    ((pp.tip - pp.stop).length(), (pp.tip - pp.occiput).length())
}

pub(crate) fn head_with(p: &Params, anchor: Vec3, neck_r: f32, has_jaw: bool, ctx: &Ctx, lmz_set: Option<f32>) -> Piece {
    let fs = ctx.face;
    let dims = head_dims(p, ctx);
    let HeadDims { lh, wh, hh, lm, wm, hm, eye_r, eye_r0, hw, hr } = head_dims(p, ctx);
    let pitch = p.get("pitch");
    let cheek = p.get("cheek");
    let brow = p.get("brow");
    let sh = ctx.shape;
    let face = |k: &str| ctx.art.get(&format!("face.{k}"));
    let spacing = clamp01(p.get("eye_spacing") + face("eye_spacing") - 0.5);
    let mut forward = clamp01(p.get("eye_forward") + face("eye_forward") - 0.5);
    if let Some(t) = fs.target("eye.forward", forward) {
        forward = t;
    }
    let stop = clamp01(p.get("stop") + 0.35 * (sh.angular - 0.5) - 0.3 * (sh.round - 0.5));
    let mut cranium = p.get("cranium");
    if let Some(t) = fs.target("skull.dome", cranium) {
        cranium = t;
    }
    let zyg = p.get("zygomatic");
    let nose = p.get("nose");
    let rise = p.get("nostril_rise");
    let ear_set = p.get("ear_set");
    let x = Vec3::X;
    let f = sag(pitch);
    let up = sag(pitch + 90.0);

    // The neck enters the underside of the back of the cranium.
    let k = (0.22 * lh).min(0.7 * neck_r);
    let mut ls = 0.5 * lh;
    // The realized cranium's length: the bone with the soft tissue the field lays front and back.
    if let Some(t) = fs.target("skull.length", (ls + (hw - wh)) / hw) {
        ls = (t * hw - (hw - wh)).max(0.2 * ls);
    }
    // A head with a face cage sits on the neck at the base of its skull: the neck's end enters the
    // head form's cranium low at the back (`CraniumDims::neck_seat`), not the middle of its
    // underside.
    let p0 = if thrum_gen_design::head_form::design_in(ctx.designs).is_some() {
        let cd = thrum_gen_design::head_form::CraniumDims::new(hw, hr, ls, fs.value("skull.dome", 0.5), fs.value("skull.occiput", 0.5));
        // (`skull.neck_back`, `skull.neck_down` move the seat; unset, nothing is read or recorded.)
        let seat = thrum_gen_design::head_form::NECK_SEAT;
        let at = |k: &str, d: f32| if fs.is_set(k) { fs.value(k, d) } else { d };
        let (ys, zs) = cd.neck_seat_at([at("skull.neck_back", seat[0]), at("skull.neck_down", seat[1])]);
        anchor - f * ys - up * zs
    } else {
        anchor - f * k
    };
    let p1 = p0 + f * ls;
    let em = pitch - muzzle_drop(p, ctx);
    let fm = sag(em);
    let um = sag(em + 90.0);
    let lmz = lmz_set.unwrap_or(lm + 0.3 * lh);
    // The muzzle root: by default the skull's front end on the skull axis. A face that sets
    // `muzzle.root_drop` or `muzzle.set_back` hangs the muzzle lower or further back, under the eyes
    // (the muzzle bone then starts below the skull bone's end). Unset, nothing is read or recorded.
    let mut pm = p1;
    if fs.is_set("muzzle.root_drop") {
        if let Some(t) = fs.target("muzzle.root_drop", 0.0) {
            pm -= up * (t * hr);
        }
    }
    if fs.is_set("muzzle.set_back") {
        if let Some(t) = fs.target("muzzle.set_back", 0.0) {
            pm -= f * (t * hw);
        }
    }
    let p2 = pm + fm * lmz;
    let mz = muzzle_profile(&dims, ctx);
    let (r1, r2) = (mz.r1, mz.r2);
    let r0 = [wh * 0.5, hh * 0.5];
    // The front of the skull stays broad (the face plane the eyes sit in) before the
    // narrower muzzle begins.
    let rse = [(wh * 0.4).max(r1[0] * 1.05), (hh * 0.4).max(r1[1] * 1.05)];
    let skull_shape = SectionShape { dorsal: 1.05, ventral: 0.85, square: 0.0, pinch_top: 0.0, pinch_bottom: 0.0 };

    let mut piece = Piece::with_blend(ctx.soft(0.35 * r0[0].min(r0[1])));
    piece.seg_shaped("skull", p0, p1, up, r0, rse, ball("head", [45.0, 50.0, 30.0]), skull_shape, skull_shape);
    // The muzzle bone always starts at the skull's end, so the skeleton stays connected; a muzzle
    // hung lower or further back is its masses, landmarks and the `muzzle.root` landmark.
    piece.seg_shaped("muzzle", p1, p2, um, r1, r2, fixed("jaw"), mz.root, mz.tip);
    if pm != p1 {
        piece.landmark("muzzle.root", pm, 1);
    }

    let skull_at = |t: f32| (p0 + f * (ls * t), lerp(r0[0], rse[0], t), lerp(r0[1], rse[1], t));
    let surface = |t: f32, v: Vec3, depth: f32| {
        let (c, rx, rz) = skull_at(t);
        let a = v.dot(x) / rx;
        let b = v.dot(up) / rz;
        c + v * (depth / (a * a + b * b).sqrt().max(1e-6))
    };
    // Muzzle centre, half-width and half-height (before the dorsal / ventral multipliers).
    let muzzle_at = |t: f32| (pm.lerp(p2, t), lerp(r1[0], r2[0], t), lerp(r1[1], r2[1], t));
    let ventral = |t: f32| lerp(mz.root.ventral, mz.tip.ventral, t);
    // The underside of the upper muzzle on the midline, where the mandible meets it.
    let bottom = |t: f32| {
        let (c, _, rz) = muzzle_at(t);
        c - um * (rz * ventral(t))
    };

    // Ears set high on the cranium, or low and back (aquatic).
    let ear_v = normalize_or(x * (0.9 - 0.1 * ear_set) + up * (0.44 - 0.3 * ear_set), up);
    let mut ear_t = 0.05 - 0.05 * ear_set;
    if let Some(t) = fs.target("ear.root.forward", ear_t) {
        ear_t = t;
    }
    let ear_pos = surface(ear_t, ear_v, 0.8);
    // Horns grow from the crown, up the skull and well forward of the ears.
    let horn_v = normalize_or(x * 0.42 + up * 0.9, up);
    let horn_pos = surface(0.8, horn_v, 0.8);

    // Skull planes: a domed cranium and a forehead that overhangs the stop, and the cheeks.
    let mut crown_t = 0.45;
    if let Some(t) = fs.target("skull.crown_peak", crown_t) {
        crown_t = t;
    }
    let (cc, _, _) = skull_at(crown_t);
    let mut rc = [wh * 0.48, hh * 0.5 * (0.9 + 0.2 * cranium), lh * 0.4];
    // The temples carry the skull's soft tissue too.
    if let Some(t) = fs.target("skull.temple_width", (2.0 * rc[0] + (hw - wh)) / hw) {
        rc[0] = (0.5 * (t * hw - (hw - wh))).max(0.1 * wh);
    }
    let mut c_cranium = cc + up * (0.15 * hh);
    if let Some(t) = fs.target("skull.parietal_flat", 0.0) {
        // The top flattens; the bottom of the mass stays where it was.
        let flat = rc[1] * (1.0 - 0.35 * t);
        c_cranium -= up * (rc[1] - flat);
        rc[1] = flat;
    }
    piece.mass(Mass::new("cranium", 0, c_cranium, rc, [x, up, f]).tissue(Tissue::Soft, "crown").blend(ctx.soft(0.15 * hh)));
    let (cf, _, _) = skull_at(0.8);
    let mut rf = [wh * 0.26, hh * (0.24 + 0.08 * stop), lh * 0.22];
    let mut c_front = cf + up * (0.28 * hh);
    let mut front_axes = [x, up, f];
    let mut front_blend = 0.3;
    if let Some(t) = fs.target("forehead.height", 2.0 * rf[1] / hr) {
        rf[1] = 0.5 * t * hr;
    }
    if let Some(t) = fs.target("forehead.fullness", 0.5) {
        let r = lh * 0.22 * (0.6 + 0.8 * t);
        c_front += f * (0.5 * (r - rf[2]));
        rf[2] = r;
    }
    if let Some(t) = fs.target("forehead.slope", 20.0) {
        // Leaning the forehead back tips the frontal mass's up axis toward the back.
        let a = (t - 20.0).to_radians();
        front_axes = [x, up * a.cos() - f * a.sin(), f * a.cos() + up * a.sin()];
    }
    // The stop: the frontal mass's centre above the top of the bridge at the muzzle root, in skull
    // heights. A deeper stop raises the forehead over the bridge and brings it forward over it.
    let bridge_top = pm + um * (r1[1] * mz.root.dorsal);
    let stop0 = (c_front - bridge_top).dot(up) / hr;
    if let Some(t) = fs.target("stop.depth", stop0) {
        let d = (t - stop0) * hr;
        c_front += up * d + f * (0.5 * d);
    }
    if let Some(t) = fs.target("stop.softness", 0.5) {
        front_blend = 0.6 * t;
    }
    piece.mass(Mass::new("frontal", 0, c_front, rf, front_axes).tissue(Tissue::Soft, "crown").blend(ctx.soft(front_blend * rf[1])));
    let (co, _, rzo) = skull_at(0.1);
    let mut ro = [wh * 0.18, hh * 0.13, lh * 0.12];
    if let Some(t) = fs.target("skull.occiput", 0.5) {
        let kk = 0.4 + 1.2 * t;
        ro = [ro[0] * kk, ro[1] * kk, ro[2] * kk];
    }
    piece.mass(Mass::new("occiput", 0, co + up * (0.75 * rzo), ro, [x, up, f]).tissue(Tissue::Bone, "crown").blend(ctx.hard(0.5 * ro[1])));
    // Eyes: shallowly seated in the side of the skull so most of the front of the
    // eyeball stays clear. The masses around the eye keep off its forward half: a soft
    // orbital rim behind it, the brow ridge above, the zygomatic arch below and back.
    // On the front-side corners of the broad skull front, low enough to read in three-quarter view.
    let te = 0.93;
    let w = normalize_or(x * (0.6 + 0.3 * spacing) + up * (0.3 - 0.25 * spacing), x);
    let (ce, rxe, rze) = skull_at(te);
    let se = skull_shape;
    let re = crate::geom::section_radius([rxe, rze], &se, w.dot(x), w.dot(up));
    let phi = lerp(62.0f32, 18.0, forward).to_radians();
    let gaze = normalize_or(f * phi.cos() + x * phi.sin() + up * 0.06, f);
    let eb = basis(gaze, up);
    // A button face's large eyes keep soft cheeks inside the skull ball (sized as for an eye
    // of 0.6 the radius), and the cheek fur follows the cheeks.
    let kc = if p.get("button") > 0.5 { 0.6 } else { 1.0 };
    let cheek_mass = |c: Vec3| -> Mass {
        let rk = [eye_r0 * kc * (0.5 + 0.3 * cheek), eye_r0 * kc * (0.9 + 0.3 * cheek), eye_r0 * kc * (0.5 + 0.2 * cheek)];
        Mass::new("", 0, c - up * (1.5 * eye_r0) - f * (0.35 * eye_r0) + w * (0.05 * eye_r0), rk, [x, f, up])
            .tissue(Tissue::Soft, "face")
            .blend(ctx.soft(0.45 * rk[2]))
    };
    // The masses around an eye of radius `r` at `c` as construction has them (the seat reads them).
    let eye_masses = |c: Vec3, r: f32| -> Vec<(&'static str, Mass)> {
        let rr = [r * 1.3, r * 0.55, r * 1.25];
        let rb = [r * 1.05, r * 0.5, r * 0.3 * (0.6 + 0.8 * brow)];
        let rz = [r * 0.35, r * 1.6, r * 0.3 * (0.6 + 0.8 * zyg)];
        vec![
            ("cheek", cheek_mass(c)),
            ("orbit", Mass::new("", 0, c - gaze * (0.55 * r), rr, eb).tissue(Tissue::Soft, "face").blend(ctx.soft(0.4 * r))),
            (
                "brow_ridge",
                Mass::new("", 0, c + up * (1.1 * r) + w * (0.1 * r) - gaze * (0.25 * r), rb, eb).tissue(Tissue::Bone, "face").blend(ctx.hard(0.3 * r)),
            ),
            (
                "zygomatic",
                Mass::new("", 0, c - up * (1.4 * r) - f * (0.8 * r) + w * (0.05 * r), rz, [x, f, up]).tissue(Tissue::Bone, "face").blend(ctx.hard(0.35 * r)),
            ),
        ]
    };
    // Seat the eye 0.2 radii deep, then bring it out (at most 0.5 radii) until no more
    // than a tenth of its visible front is buried in the head.
    let seat_with = |r: f32| -> (Vec3, f32) {
        let mut c = ce + w * (re - 0.2 * r);
        let mut seat = 0.2f32;
        for k in 0..=10 {
            seat = 0.2 - 0.05 * k as f32;
            c = ce + w * (re - seat * r);
            let around = eye_masses(c, r);
            let blocked = |q: Vec3| {
                piece.segments.iter().any(|s| crate::geom::inside_segment(s, q, 1.0))
                    || piece.blobs.iter().any(|b| !b.subtract && crate::geom::inside_blob(b, q, 1.0))
                    || around.iter().any(|(_, m)| inside_mass(m, q))
            };
            if visible_fraction(c, r, eb, &blocked) >= 0.9 {
                break;
            }
        }
        (c, seat)
    };
    let (seated, seat) = seat_with(eye_r);
    let mut eye_c = seated;
    if let Some(t) = fs.target("eye.depth", seat) {
        eye_c = ce + w * (re - t * eye_r);
    }
    // A revised `AttachedTo` depth of the eye sinks it further into its socket (or lifts it).
    let revised = crate::library::ear::revised_depth(ctx.applied, "eye", "eye.left");
    if let Some((d0, d1)) = revised {
        eye_c -= w * ((d1 - d0) * eye_r);
    }
    // The cheeks hang from where the eye of the construction's own size and seat sits, so the eye's
    // own parameters leave them alone.
    let cheek_eye = if eye_r != eye_r0 || fs.is_set("eye.depth") {
        let (mut c, _) = if eye_r != eye_r0 { seat_with(eye_r0) } else { (seated, seat) };
        if let Some((d0, d1)) = revised {
            c -= w * ((d1 - d0) * eye_r0);
        }
        c
    } else {
        eye_c
    };
    if let Some(t) = fs.target("eye.spacing", 2.0 * eye_c.dot(x) / hw) {
        eye_c += x * (0.5 * t * hw - eye_c.dot(x));
    }
    let eye_h = (eye_c - pm).dot(up) / hr;
    if let Some(t) = fs.target("eye.height", eye_h) {
        eye_c += up * ((t - eye_h) * hr);
    }
    // The cheek, from its own vocabulary.
    let mut ck = cheek_mass(cheek_eye);
    let ck0 = ck.center;
    if let Some(t) = fs.target("cheek.fullness", 2.0 * ck.radii[0] / hw) {
        ck.radii[0] = 0.5 * t * hw;
    }
    if let Some(t) = fs.target("cheek.width", 2.0 * ck.radii[1] / hw) {
        ck.radii[1] = 0.5 * t * hw;
    }
    let ch0 = (ck.center - cheek_eye).dot(up) / hr;
    if let Some(t) = fs.target("cheek.height", ch0) {
        ck.center += up * ((t - ch0) * hr);
    }
    let cf0 = (ck.center - cheek_eye).dot(f) / hw;
    if let Some(t) = fs.target("cheek.forward", cf0) {
        ck.center += f * ((t - cf0) * hw);
    }
    if let Some(t) = fs.target("cheek.softness", 0.5) {
        ck.blend = ctx.soft(0.9 * t * ck.radii[2]);
    }
    let cheek_shift = ck.center - ck0;
    pair(&mut piece, "cheek", ck);
    for (name, mut m) in eye_masses(eye_c, eye_r) {
        match name {
            "cheek" => continue,
            "brow_ridge" => {
                if let Some(t) = fs.target("brow.prominence", m.radii[1] / eye_r) {
                    m.radii[1] = t * eye_r;
                }
            }
            "zygomatic" => {
                if let Some(t) = fs.target("zygomatic.prominence", m.radii[0] / eye_r) {
                    m.radii[0] = t * eye_r;
                }
            }
            _ => {}
        }
        pair(&mut piece, name, m);
    }
    let brow_c = eye_c + up * (1.05 * eye_r) + w * (0.3 * eye_r) - gaze * (0.15 * eye_r);
    for (name, pos, dir) in [("ear", ear_pos, ear_v), ("horn", horn_pos, horn_v), ("eye", eye_c, gaze), ("brow", brow_c, gaze)] {
        piece.anchor(&format!("{name}.left"), pos, dir, 0);
        piece.anchor(&format!("{name}.right"), mirror_v(pos), mirror_v(dir), 0);
    }
    let (cm, _, _) = skull_at(0.5);
    piece.anchor("crown", cm + up * (0.5 * hh), up, 0);
    piece.anchor("nose", p2 + fm * r2[1], fm, 1);
    // Jaw hinge low in the skull behind the eye; the mandible runs under the whole
    // muzzle from the mouth corner to the chin.
    let (ct, _, rzt) = skull_at(0.62);
    let tmj = ct - up * (0.45 * rzt);
    let mut mouth_t = 0.08;
    if let Some(t) = fs.target("mouth.corner.position", mouth_t) {
        mouth_t = t;
    }
    let mouth = bottom(mouth_t);
    let chin = bottom(0.97);
    piece.anchor("jaw", tmj, chin - tmj, 0);
    piece.anchor("chin", chin, fm, 1);
    piece.anchor("mouth", mouth, fm, 1);

    // Upper muzzle: nasal ridge, whisker pads, the upper lip standing a little proud of
    // the mandible (the mouth line is that step; the seam itself is painted), the nose pad.
    let (cn, rxn, rzn) = muzzle_at(0.5);
    // A button muzzle's ridge is a soft round rise, not a thin bony line.
    let mut rn = if p.get("button") > 0.5 { [wm * 0.16, hm * 0.13, lmz * 0.4] } else { [wm * 0.12, hm * 0.06, lmz * 0.4] };
    let mut c_nasal = cn + um * (0.8 * rzn);
    if let Some(t) = fs.target("muzzle.bridge_width", rn[0] / rxn) {
        rn[0] = t * rxn;
    }
    if let Some(t) = fs.target("bridge.flatness", 1.0 - rn[1] / rn[0]) {
        rn[1] = (1.0 - t).max(0.05) * rn[0];
    }
    if let Some(t) = fs.target("muzzle.bridge_profile", 0.0) {
        c_nasal += um * (0.35 * t * rzn);
    }
    piece.mass(Mass::new("nasal", 1, c_nasal, rn, [x, um, fm]).tissue(Tissue::Bone, "muzzle").blend(ctx.hard(0.6 * rn[1])));
    let mut wt = 0.72;
    if let Some(t) = fs.target("whisker_pad.forward", wt) {
        wt = t;
    }
    let (cw, rxw, rzw) = muzzle_at(wt);
    let mut rw = [wm * 0.18, hm * 0.22, lmz * 0.26];
    if let Some(t) = fs.target("whisker_pad.fullness", rw[0] / wm) {
        rw[0] = t * wm;
    }
    let mut cw_c = cw + x * (0.6 * rxw) - um * (0.15 * rzw);
    if let Some(t) = fs.target("whisker_pad.height", -0.15) {
        cw_c += um * ((t + 0.15) * rzw);
    }
    pair(&mut piece, "whisker_pad", Mass::new("", 1, cw_c, rw, [x, um, fm]).tissue(Tissue::Soft, "muzzle").blend(ctx.soft(0.5 * rw[0])));
    let (cl, rxl, rzl) = muzzle_at(0.5);
    let mut rl = [rxl * 0.32, lmz * 0.4, hm * 0.15];
    if let Some(t) = fs.target("lip.upper.fullness", rl[0] / rxl) {
        rl[0] = t * rxl;
    }
    if let Some(t) = fs.target("lip.upper.flew_length", rl[1] / lmz) {
        rl[1] = t * lmz;
    }
    pair(
        &mut piece,
        "lip",
        Mass::new("", 1, cl + x * (0.85 * rxl) - um * (rzl * ventral(0.5) * 0.85), rl, basis(fm + um * 0.18, um))
            .tissue(Tissue::Soft, "lips")
            .blend(ctx.soft(0.35 * rl[2])),
    );
    let cap = (r2[0] * r2[1] * 0.5 * (mz.tip.dorsal + mz.tip.ventral)).max(0.0).sqrt();
    let pad = p.get("nose_pad");
    let mut nk = 0.85 + 0.3 * nose;
    let mut rnp = [r2[0] * 1.02 * nk, r2[0] * 0.62 * nk, cap * 0.55];
    let mut nose_c = p2 + fm * (0.55 * cap) + um * ((0.15 + 0.4 * rise) * r2[1]);
    if pad > 0.0 {
        // A large rounded pad: broader and deeper, standing proud of the tip.
        nk += 0.35 * pad;
        rnp = [r2[0] * 1.02 * nk, r2[0] * 0.68 * nk, cap * 0.55 * (1.0 + 0.35 * pad)];
        nose_c += fm * (0.12 * pad * cap);
    }
    if let Some(t) = fs.target("nose.width", rnp[0] / r2[0]) {
        rnp[0] = t * r2[0];
    }
    if let Some(t) = fs.target("nose.height", rnp[1] / r2[1]) {
        rnp[1] = t * r2[1];
    }
    if let Some(t) = fs.target("nose.depth", 2.0 * rnp[2] / lmz) {
        rnp[2] = 0.5 * t * lmz;
    }
    let proud = (nose_c - p2).dot(fm) / lmz;
    if let Some(t) = fs.target("nose.protrusion", proud) {
        nose_c += fm * ((t - proud) * lmz);
    }
    let mut nose_axes = [x, um, fm];
    if let Some(t) = fs.target("nose.tilt", 0.0) {
        let a = t.to_radians();
        nose_axes = [x, um * a.cos() - fm * a.sin(), fm * a.cos() + um * a.sin()];
    }
    piece.mass(Mass::new("nose", 1, nose_c, rnp, nose_axes).tissue(Tissue::Pad, "nose").blend(ctx.soft(0.15 * rnp[1])));
    // Where the material paints the nostrils: the front of the nose pad, or its top when raised.
    let nd = normalize_or(fm * (1.0 - rise) + um * rise, fm);
    let depth = lerp(rnp[2], rnp[1], rise);
    let mut nos = nose_c + nd * (0.85 * depth) + x * (0.4 * rnp[0]);
    if let Some(t) = fs.target("nostril.spacing", 0.4) {
        nos += x * ((t - 0.4) * rnp[0]);
    }

    // Cheek tufts sweeping back and down below the eyes, and the cheek ruff of fur clumps (a ruff
    // motif grows them on a dry coat even where the cheek tufts are small).
    let tuft = p.get("tufts");
    let dry = 1.0 - p.get("ear_set");
    let ruffed = (tuft + if ctx.motif == "ruff" { 0.4 * dry } else { 0.0 }).min(1.0);
    let mut fur_k = 1.0f32;
    let mut flow = -f - up * 0.4;
    let mut count = clump_count(ruffed);
    if ruffed > 0.05 {
        let len0 = (1.0 + 1.4 * ruffed) * eye_r0 * kc;
        if let Some(t) = fs.target("ruff.length", len0 / hw) {
            fur_k = t * hw / len0;
        }
        if let Some(t) = fs.target("ruff.lobes", count as f32) {
            count = (t.round() as usize).clamp(2, 9);
        }
        if let Some(t) = fs.target("ruff.direction", 0.4f32.atan().to_degrees()) {
            flow = -f - up * t.to_radians().tan();
        }
    }
    if tuft > 0.05 {
        let (a, b) = cheek_fur(cheek_eye, eye_r0, up, f, w, kc);
        let (a, b) = (a + cheek_shift, b + cheek_shift);
        let (len, th) = ((0.8 + 1.2 * tuft) * eye_r0 * kc, (0.25 + 0.15 * tuft) * eye_r0 * kc);
        let len = if fur_k != 1.0 { len * fur_k } else { len };
        tufts(&mut piece, "cheek.left", 0, a, b, w, flow, len, th, "face", ctx);
        tufts(&mut piece, "cheek.right", 0, mirror_v(a), mirror_v(b), mirror_v(w), mirror_v(flow), len, th, "face", ctx);
    }
    if ruffed > 0.05 {
        let (a, b) = cheek_fur(cheek_eye, eye_r0, up, f, w, kc);
        let (a, b) = (a + cheek_shift, b + cheek_shift);
        let left: Vec<(Vec3, Vec3)> = (0..count).map(|i| (a.lerp(b, i as f32 / (count - 1) as f32), w)).collect();
        let right: Vec<(Vec3, Vec3)> = left.iter().map(|(r, o)| (mirror_v(*r), mirror_v(*o))).collect();
        let len = (1.0 + 1.4 * ruffed) * eye_r0 * kc;
        let row = ClumpRow {
            site: "cheek.left",
            design: "cheek",
            zone: "face",
            segment: 0,
            flow,
            len: if fur_k != 1.0 { len * fur_k } else { len },
            half: (0.3 + 0.2 * ruffed) * eye_r0 * kc,
            clear: 0.012,
        };
        clumps(&mut piece, &row, &left);
        clumps(&mut piece, &ClumpRow { site: "cheek.right", flow: mirror_v(flow), ..row }, &right);
    }

    // Throat: the soft underside where the head meets the neck, spanning the head joint.
    // Under a button muzzle the throat is a small soft fill that runs cleanly into the neck.
    let mut rt = if p.get("button") > 0.5 { [wh * 0.22, hh * 0.17, lh * 0.22] } else { [wh * 0.3, hh * 0.25, lh * 0.3] };
    let mut c_throat = p0 - up * (0.6 * r0[1]) - f * (0.05 * lh);
    if let Some(t) = fs.target("throat.fullness", rt[1] / hr) {
        rt[1] = t * hr;
    }
    if let Some(t) = fs.target("throat.dewlap", 0.0) {
        c_throat -= up * (0.5 * t * rt[1]);
        rt[1] *= 1.0 + 0.5 * t;
    }
    piece.mass(Mass::new("throat", 0, c_throat, rt, [x, up, f]).tissue(Tissue::Soft, "throat").blend(ctx.soft(0.5 * rt[1])).bind_parent(0.5));
    if !has_jaw {
        // Without a jaw bone the lower jaw is part of the head.
        let len = (chin - mouth).length();
        let hj = r1[1] * 0.7;
        let rj = [r1[0] * 0.8, 0.5 * len + 0.1 * hj, hj];
        piece.mass(
            Mass::new("mandible", 1, mouth.lerp(chin, 0.5) - um * (0.7 * hj), rj, basis(chin - mouth, um))
                .tissue(Tissue::Soft, "muzzle")
                .blend(ctx.soft(0.3 * hj)),
        );
    }

    // Landmarks (eyes, ears and chin are refined by their own structures when present).
    let (cp, _, rzp) = skull_at(0.12);
    piece.landmark("poll", cp + up * (0.95 * rzp), 0);
    piece.landmark("nose", nose_c + nd * (0.9 * depth), 1);
    piece.landmark("nostril.left", nos, 1);
    piece.landmark("nostril.right", mirror_v(nos), 1);
    let (_, _, rzf) = muzzle_at(0.9);
    let mut lip_front = bottom(0.9) + um * (0.25 * rzf);
    let philtrum = ((nose_c - um * rnp[1]) - lip_front).dot(um) / lmz;
    if let Some(t) = fs.target("philtrum.length", philtrum) {
        lip_front += um * ((philtrum - t) * lmz);
    }
    let mut corner = mouth + x * (0.8 * r1[0]) + um * (0.25 * r1[1] * mz.root.ventral);
    let smile = p.get("smile");
    if smile > 0.0 {
        // A smile at rest: the corners turned up above the front of the lip line.
        corner += um * (SMILE_RISE * smile * r1[1]);
    }
    if let Some(t) = fs.target("mouth.line.width", 2.0 * corner.dot(x) / hw) {
        corner += x * (0.5 * t * hw - corner.dot(x));
    }
    let lift = (corner - lip_front).dot(up) / hr;
    if let Some(t) = fs.target("mouth.line.corner_lift", lift) {
        corner += up * ((t - lift) * hr);
    }
    if let Some(t) = fs.target("mouth.corner.tuck", 0.0) {
        // Back along the muzzle and in under the cheek.
        corner += (-fm - x * 0.3) * (t * eye_r0);
    }
    piece.landmark("mouth_corner.left", corner, 1);
    piece.landmark("mouth_corner.right", mirror_v(corner), 1);
    piece.landmark("lip_front", lip_front, 1);
    piece.landmark("chin", chin - um * (0.2 * r2[1]), 1);
    piece.landmark("eye.left", eye_c, 0);
    piece.landmark("eye.right", mirror_v(eye_c), 0);
    piece.landmark("ear_base.left", ear_pos, 0);
    piece.landmark("ear_base.right", mirror_v(ear_pos), 0);
    piece
}

/// Where the cheek fur runs, from `a` back to `b`: below and behind the eye over the cheek mass.
/// With a cheek scale `kc` below 1 the run is drawn toward the cheek's centre by the same factor.
fn cheek_fur(eye_c: Vec3, eye_r: f32, up: Vec3, f: Vec3, w: Vec3, kc: f32) -> (Vec3, Vec3) {
    let a = eye_c - up * (1.6 * eye_r) - f * (0.9 * eye_r) + w * (0.2 * eye_r);
    let b = a - f * (0.9 * eye_r) - up * (0.4 * eye_r);
    if kc >= 1.0 {
        return (a, b);
    }
    let cheek = eye_c - up * (1.5 * eye_r) - f * (0.35 * eye_r) + w * (0.05 * eye_r);
    let a = cheek + (a - cheek) * kc;
    (a, a - f * (0.9 * kc * eye_r) - up * (0.4 * kc * eye_r))
}

// ------------------------------------------------------------------ controls

/// True when `p` lies inside the mass's ellipsoid.
pub(crate) fn inside_mass(m: &Mass, p: Vec3) -> bool {
    let d = p - m.center;
    (0..3).map(|k| (d.dot(m.axes[k]) / m.radii[k].max(1e-9)).powi(2)).sum::<f32>() <= 1.0
}

/// Share of the eye's visible front (its disc seen along the gaze, sampled uniformly by
/// area and projected onto the eyeball just outside its surface) that `blocked` leaves free.
/// `axes` are the eye's lateral, gaze and up directions.
pub(crate) fn visible_fraction(c: Vec3, r: f32, axes: [Vec3; 3], blocked: &dyn Fn(Vec3) -> bool) -> f32 {
    const N: i32 = 12;
    let (mut total, mut free) = (0u32, 0u32);
    for i in -N..=N {
        for j in -N..=N {
            let (u, v) = (i as f32 / N as f32, j as f32 / N as f32);
            let q = u * u + v * v;
            if q > 0.98 {
                continue;
            }
            let d = axes[0] * u + axes[1] * (1.0 - q).sqrt() + axes[2] * v;
            total += 1;
            if !blocked(c + d * (1.02 * r)) {
                free += 1;
            }
        }
    }
    free as f32 / total.max(1) as f32
}

/// Add `m` as `<name>.left` and its mirror image as `<name>.right`.
pub(crate) fn pair(piece: &mut Piece, name: &str, m: Mass) {
    let mut r = m.clone();
    r.name = format!("{name}.right");
    r.center = mirror_v(m.center);
    r.axes = [mirror_v(m.axes[0]), mirror_v(m.axes[1]), mirror_v(m.axes[2])];
    piece.mass(Mass { name: format!("{name}.left"), ..m });
    piece.mass(r);
}

/// Head frame at an anchor on the skull: forward and up.
pub(crate) fn head_frame(pg: &ParentGeom) -> (Vec3, Vec3) {
    (pg.y, pg.z)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn jaw(p: &Params, tmj: &Anchor, chin: Option<&Anchor>, mouth: Option<&Anchor>, head_p: &Params, pg: &ParentGeom, ctx: &Ctx) -> Piece {
    let fs = ctx.face;
    let dims = head_dims(head_p, ctx);
    let mz = muzzle_profile(&dims, ctx);
    let (_, up) = head_frame(pg);
    let a = v3(tmj.position);
    let c = chin.map_or(a + v3(tmj.direction) * (0.5 * dims.lh + dims.lm), |c| v3(c.position));
    let m = mouth.map_or(a.lerp(c, 0.3), |m| v3(m.position));
    let mut depth = p.get("depth") / 0.5;
    let mut width = p.get("width") / 0.85;
    let chin_k = p.get("chin");
    let mut jowl = p.get("jowl");
    let mut masseter = p.get("masseter");
    // Under a button muzzle the lower jaw, jowls and masseters are small soft rounds inside the
    // skull ball's outline, not a crop below the face.
    if head_p.get("button") > 0.5 {
        width *= 0.8;
        jowl *= 0.4;
        masseter *= 0.6;
    }
    let along = normalize_or(c - a, pg.y);
    // Local +Z points down so that positive rotation about X opens the mouth.
    let down = -(up - along * up.dot(along));
    let body = normalize_or(c - m, along);
    let um = normalize_or(up - body * up.dot(body), up);
    let x = body.cross(um);
    // Mandible half-height and half-width from the mouth corner (0) to the chin (1), before the
    // jaw's own width and depth.
    let hj0 = |t: f32| lerp(mz.r1[1] * 0.75, mz.r2[1] * 0.8, t);
    let wj0 = |t: f32| lerp(mz.r1[0] * 0.92, mz.r2[0] * 0.9, t);
    if let Some(t) = fs.target("jaw.width", 2.0 * wj0(0.0) * width / dims.hw) {
        width = 0.5 * t * dims.hw / wj0(0.0);
    }
    if let Some(t) = fs.target("jaw.depth", 2.0 * hj0(0.55) * depth / dims.hr) {
        depth = 0.5 * t * dims.hr / hj0(0.55);
    }
    let hj = |t: f32| hj0(t) * depth;
    let wj = |t: f32| wj0(t) * width;
    let soft_k = fs.target("jaw.line_softness", 0.5).map(|t| t / 0.5);
    let soft = |b: f32| match soft_k {
        Some(k) => ctx.soft(b * k),
        None => ctx.soft(b),
    };
    let mut piece = Piece::with_blend(ctx.soft(0.1 * hj(1.0)));
    // A slender bone inside the mandible; the visible lower jaw is its masses, which
    // meet the upper muzzle in a seam rather than blending into it.
    // The hinge opens 35 degrees unless the face sets its widest opening (`jaw.open_max`, read
    // only when set so the graph of a face that does not set it is unchanged).
    let open_max = if fs.is_set("jaw.open_max") { fs.value("jaw.open_max", 35.0) } else { 35.0 };
    piece.seg("jaw", a, c, down, [0.3 * wj(0.0), 0.3 * hj(0.0)], [0.3 * wj(1.0), 0.3 * hj(1.0)], hinge("jaw", 0.0, open_max));
    piece.anchor("chin", c, along, 0);
    let len = (c - m).length();
    let rj = [wj(0.55), 0.5 * len + 0.15 * hj(1.0), hj(0.55)];
    piece.mass(Mass::new("mandible", 0, m.lerp(c, 0.55) - um * (0.75 * hj(0.55)), rj, [x, body, um]).tissue(Tissue::Soft, "muzzle").blend(soft(0.3 * rj[2])));
    let mut back = m - um * (0.6 * hj(0.0));
    if let Some(t) = fs.target("jaw.angle", 0.0) {
        // The jaw corner swings down (+) or up about the hinge.
        let r = t.to_radians();
        let v = back - a;
        let (vb, vu) = (v.dot(body), v.dot(um));
        back = a + x * v.dot(x) + body * (vb * r.cos() + vu * r.sin()) + um * (vu * r.cos() - vb * r.sin());
    }
    let ramus = back - a;
    let rr = [wj(0.0) * 0.8, 0.6 * ramus.length() + 0.3 * hj(0.0), hj(0.0) * 0.9];
    let mx = basis(ramus, um);
    piece.mass(Mass::new("ramus", 0, a.lerp(back, 0.6), rr, mx).tissue(Tissue::Soft, "face").blend(soft(0.35 * rr[2])).bind_parent(0.3));
    let ms = ctx.art.muscle_size();
    // Masseter over the cheek behind the mouth corner, and jowls at the corner.
    let rm = [wj(0.0) * 0.4 * (0.7 + 0.6 * masseter) * ms, ramus.length() * 0.45 + 0.2 * hj(0.0), hj(0.0)];
    let cmm = a.lerp(back, 0.55) + x * (0.85 * wj(0.0)) - um * (0.1 * hj(0.0));
    let rjw = [wj(0.0) * 0.35 * (0.5 + jowl), len * 0.2, hj(0.0) * 0.6 * (0.6 + jowl)];
    let cjw = m + body * (0.12 * len) + x * (0.85 * wj(0.0)) - um * (0.3 * hj(0.0));
    for (side, sx) in [("left", 1.0f32), ("right", -1.0)] {
        let flip = |v: Vec3| if sx > 0.0 { v } else { mirror_v(v) };
        let fl3 = |a: [Vec3; 3]| [flip(a[0]), flip(a[1]), flip(a[2])];
        piece.mass(
            Mass::new(format!("masseter.{side}"), 0, flip(cmm), rm, fl3(mx))
                .tissue(Tissue::Muscle, "face")
                .blend(ctx.soft(0.5 * rm[0]) * ctx.art.muscle_blend())
                .bind_parent(0.5),
        );
        piece.mass(
            Mass::new(format!("jowl.{side}"), 0, flip(cjw), rjw, fl3([x, body, um]))
                .tissue(Tissue::Fat, "face")
                .blend(ctx.soft(0.5 * rjw[0]))
                .bind_parent(0.35),
        );
    }
    let h1 = hj(1.0);
    let mut rc = [wj(1.0) * 0.8 * (0.7 + 0.4 * chin_k), h1 * 0.7, h1 * (0.6 + 0.4 * chin_k)];
    let mut cc = c - um * (0.6 * h1) - body * (0.1 * h1);
    if let Some(t) = fs.target("chin.prominence", rc[2] / dims.hr) {
        rc[2] = t * dims.hr;
    }
    if let Some(t) = fs.target("chin.width", rc[0] / wj(1.0)) {
        rc[0] = t * wj(1.0);
    }
    if let Some(t) = fs.target("chin.recede", 0.0) {
        cc -= body * (t.to_radians().tan() * rc[2]);
    }
    piece.mass(Mass::new("chin", 0, cc, rc, [x, body, um]).tissue(Tissue::Soft, "muzzle").blend(soft(0.4 * rc[2])));
    piece.landmark("chin", cc - um * (0.9 * rc[2]), 0);
    piece
}

/// The soft brow over one eye. `eye` is the eye's centre, the reference of the brow's heights.
pub(crate) fn brow(p: &Params, anchor: &Anchor, eye: Option<Vec3>, head_p: &Params, pg: &ParentGeom, ctx: &Ctx) -> Piece {
    let fs = ctx.face;
    let r = eye_radius(head_p, ctx);
    let b = v3(anchor.position);
    let g = normalize_or(v3(anchor.direction), pg.y);
    let (f, up) = head_frame(pg);
    let strength = p.get("strength") * (0.5 + ctx.art.get("face.brow_strength"));
    let mut arch = p.get("arch");
    if let Some(t) = fs.target("brow.arch", arch) {
        arch = t;
    }
    // The pivot sits inside the forehead, halfway to the skull axis and behind the
    // brow; the bone points down with +Z backward, so positive X swings the brow
    // forward and down over the eye and positive Z raises its inner end (on the
    // left side; the right side is the mirror image).
    let pivot = b.lerp(pg.c, 0.5) - f * (0.6 * r);
    let end = pivot - up * (0.55 * r);
    let mut piece = Piece::with_blend(ctx.soft(0.25 * r));
    let joint = JointDef { role: "brow".to_string(), kind: JointKind::Ball, min_deg: [-25.0, 0.0, -25.0], max_deg: [25.0, 0.0, 25.0] };
    piece.seg("brow", pivot, end, -f, [0.25 * r; 2], [0.2 * r; 2], joint);
    let ax = basis(g, up);
    let mut rb = [r * (1.0 + 0.1 * arch), r * 0.26 * (0.6 + 0.8 * strength), r * 0.42];
    if let Some(t) = fs.target("brow.thickness", rb[1] / r) {
        rb[1] = t * r;
    }
    let mut centre = b + up * (0.1 * arch * r);
    let mut axes = [ax[0], ax[2], ax[1]];
    // Heights of the brow's ends above the eye centre (in eye radii), and its roll.
    let h = eye.map_or(1.15, |e| (centre - e).dot(up) / r);
    let inner = fs.target("brow.inner_height", h);
    let outer = fs.target("brow.outer_height", h);
    let tilt = fs.target("brow.tilt", 0.0);
    if inner.is_some() || outer.is_some() || tilt.is_some() {
        let (hi, ho) = (inner.unwrap_or(h), outer.unwrap_or(h));
        centre += up * ((0.5 * (hi + ho) - h) * r);
        let roll = ((ho - hi) * r).atan2(2.0 * rb[0]) + tilt.unwrap_or(0.0).to_radians();
        // The lateral axis pointing outward (away from the midline) rises with the outer end.
        let out = if ax[0].x >= 0.0 { ax[0] } else { -ax[0] };
        let lift = ax[2];
        axes = [out * roll.cos() + lift * roll.sin(), lift * roll.cos() - out * roll.sin(), ax[1]];
    }
    piece.mass(Mass::new("brow", 0, centre, rb, axes).tissue(Tissue::Soft, "face").blend(ctx.soft(0.3 * rb[1])));
    piece
}

/// The muzzle designs of the archetypes as parameter changes, applied in the archetype solve.
pub(crate) fn apply_design(params: &mut [Option<Params>], i: usize, design: &str) {
    match design {
        "short" => {
            scale(params, i, &["muzzle_length"], 0.65);
            scale(params, i, &["muzzle_width"], 1.15);
        }
        // A button muzzle: barely past the eyes, broad and soft-tipped, under a round skull dome
        // taller than the muzzle is long.
        "button" => {
            scale(params, i, &["muzzle_length"], BUTTON_MUZZLE);
            scale(params, i, &["muzzle_width"], 1.2);
            scale(params, i, &["muzzle_height"], 1.05);
            scale(params, i, &["height"], 1.12);
            crate::design::set(params, i, "cranium", &|v| v.max(0.9));
            crate::design::set(params, i, "button", &|_| 1.0);
        }
        "long" => {
            scale(params, i, &["muzzle_length"], 1.35);
            scale(params, i, &["muzzle_width"], 0.9);
        }
        _ => {}
    }
}

/// The face designs of an archetype as parameter changes: `mouth: smile` (a closed lip line with
/// upturned corners at rest), `nose: pad` (a large rounded pad standing proud of the tip) and
/// `eyes: wide` (eyes set wide, fairly low and a little forward).
pub(crate) fn apply_face(params: &mut [Option<Params>], i: usize, mouth: &str, nose: &str, eyes: &str) {
    use crate::design::set;
    if mouth == "smile" {
        set(params, i, "smile", &|_| 1.0);
    }
    if nose == "pad" {
        set(params, i, "nose_pad", &|_| 1.0);
        set(params, i, "nose", &|v| v.max(0.8));
    }
    if eyes == "wide" {
        set(params, i, "eye_spacing", &|v| v.max(0.88));
        set(params, i, "eye_forward", &|v| v.max(0.7));
    }
}

/// Share of the phenotype's muzzle length a button muzzle keeps.
pub(crate) const BUTTON_MUZZLE: f32 = 0.15;

/// How far a full smile raises the mouth corners, in upper-muzzle half-heights.
pub(crate) const SMILE_RISE: f32 = 0.5;

// ------------------------------------------------------------------ module

/// The cranium: the head's construction (the skull and muzzle bones and every mass on them, built
/// here as one piece), the brows, and the vocabulary of the skull, forehead, stop, brows and
/// temples. The `muzzle`, `mouth`, `cheek`, `eye_socket` and ear modules own the vocabulary of the
/// other face parts this builder places (docs/face-vocabulary.md).
pub(crate) struct Cranium;
pub(crate) static MODULE: Cranium = Cranium;

/// The face articulation set the head cage's rig drives (`thrum-gen-mesh` face morphs), at unit gain.
const FACE_MORPHS: [&str; 12] = ["blink", "squint", "wide", "brow_up", "brow_down", "sneer", "jaw_open", "smile", "frown", "snarl", "pucker", "cheek_puff"];

/// The level of a head mass: the skull and muzzle masses are primary, the face's features
/// secondary, lips, nose pad and fur tertiary.
fn head_level(item: &Item) -> FormLevel {
    match item {
        Item::Blob(n) if ["cranium", "frontal", "occiput", "nasal"].contains(&n.as_str()) => FormLevel::Primary,
        Item::Blob(n) if n == "nose" || n.starts_with("lip.") || n.starts_with("tuft.") => FormLevel::Tertiary,
        Item::Part(n) if n.starts_with("clump.") => FormLevel::Tertiary,
        _ => FormLevel::Secondary,
    }
}

impl Cranium {
    /// The head piece: at the end of the line of action, the nose kept below the poll.
    fn head_piece(&self, st: &PieceStage<'_>) -> Piece {
        let (p, ctx, parent, seg) = (st.params, st.ctx, st.parent, st.segment);
        let pos = v3(st.anchor.position);
        // At the end of the line of action, its axis along the curve (plus the species pitch).
        let (frame_elev, trunk_len) = ctx.frame.get();
        let mut q = p.clone();
        if let (Some(g), true) = (ctx.gesture, trunk_len > 0.0) {
            let d = head_dims(p, ctx);
            let neck = if parent.kind == StructureKind::Neck { parent.chain_length() } else { 0.0 };
            let s_head = crate::design::PELVIS_ARC + 1.0 + (neck + 0.5 * (0.8 * d.lh + d.lm)) / trunk_len;
            // The family carries the head level or down: the muzzle never points above its limit.
            let free = frame_elev + g.tangent_deg(s_head) + p.get("pitch");
            q.set("pitch", free.min(g.nose_up() + muzzle_drop(p, ctx)));
        }
        let neck_r = seg.radii_end[0].min(seg.radii_end[1]);
        let has_jaw = ctx.has_child(&st.structure.id, StructureKind::Jaw);
        let mut piece = head(&q, pos, neck_r, has_jaw, ctx);
        // The nose never rises above the top of the skull: lower the muzzle until it clears.
        let from = q.get("pitch");
        let margin = 0.03 * head_dims(p, ctx).lh;
        let height = |piece: &Piece, name: &str| piece.landmarks.iter().find(|l| l.0 == name).map(|l| l.1.y);
        for _ in 0..25 {
            let (Some(nose), Some(poll)) = (height(&piece, "nose"), height(&piece, "poll")) else { break };
            if nose <= poll - margin {
                break;
            }
            q.set("pitch", q.get("pitch") - 2.0);
            piece = head(&q, pos, neck_r, has_jaw, ctx);
        }
        if q.get("pitch") != from {
            piece.repairs.push(thrum_gen_core::Repair {
                constraint: "anatomy.nose".to_string(),
                structure: st.structure.id.clone(),
                parameter: "pitch".to_string(),
                from,
                to: q.get("pitch"),
            });
        }
        piece
    }
}

impl ConstructionModule for Cranium {
    fn id(&self) -> ModuleId {
        ModuleId::new("cranium").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Head, RegionClass::Face], structures: vec![StructureKind::Head, StructureKind::Brow] }
    }

    /// The parameters of the `head` part itself; the face kinds have their own lists.
    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("length", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "length")),
            spec("width", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "width")),
            spec("height", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "height")),
        ]
    }

    fn part_schemas(&self) -> Vec<PartSchema> {
        crate::library::face::part_schemas("cranium", &|_| Vec::new())
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        let Some(head) = cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Head) else { return out };
        let dims = ["length", "width", "height"].into_iter().map(|d| (d, 1.0, Source::Archetype, structure_binding(&head.structure, d))).collect();
        if let Some(id) = pid("head") {
            out.parts.push(declare_part(&schema, id, FormLevel::Primary, RegionClass::Head, vec![head.id.clone()], true, dims));
        }
        crate::library::face::declare_module_kinds("cranium", cx.graph, &head.id, &["brow"], &mut out);
        if let Some(k) = thrum_gen_design::face::kind("brow") {
            for b in cx.graph.nodes.iter().filter(|n| n.kind == StructureKind::Brow) {
                let side = if b.id.ends_with(".right") { "right" } else { "left" };
                out.parts.extend(crate::library::face::declare_kind(k, side, cx.graph, vec![b.id.clone()], false, Vec::new()));
                out.relations.extend(crate::library::face::parent_relation(k, side));
            }
        }
        let carrier = if cx.graph.nodes.iter().any(|n| n.kind == StructureKind::Neck) { "body/neck" } else { "body/trunk/ribcage" };
        if let (Some(a), Some(b)) = (pid("head"), pid(carrier)) {
            out.relations.push(Relation::new(RelationKind::ContinuesFrom, a, b));
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        let (p, ctx) = (st.params, st.ctx);
        let (piece, level): (Piece, fn(&Item) -> FormLevel) = match st.structure.kind {
            StructureKind::Head => (self.head_piece(st), head_level),
            _ => {
                // Paired brows read the eye of their own side.
                let side = match st.anchor_name.rsplit_once('.') {
                    Some((_, s)) if s == "left" || s == "right" => s,
                    _ => "left",
                };
                let eye = st.parent.anchors.get(&format!("eye.{side}")).map(|a| v3(a.position));
                (brow(p, st.anchor, eye, st.parent_params, st.pg, ctx), |_| FormLevel::Secondary)
            }
        };
        let built = Built::of_piece(&piece, &level);
        st.out = Some(piece);
        Ok(built)
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let node = node_index(graph, part.anatomy.first()?)?;
        let blobs = |names: &'static [&'static str]| PartGeom::of_blobs(graph, node, &|b| names.contains(&b.name.as_str()));
        match part.id.kind() {
            "head" => PartGeom::of_node(graph, node),
            "skull" => crate::library::ear::skull_geom(graph),
            "forehead" | "stop" => blobs(&["frontal"]),
            "brow" => PartGeom::of_node(graph, node),
            _ => None,
        }
    }

    fn validate(&self, _cx: &ValidateCtx<'_>) -> Vec<Finding> {
        Vec::new()
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec { facial: FACE_MORPHS.iter().map(|m| (m.to_string(), 1.0)).collect(), ..DeformationSpec::default() }
    }
}
