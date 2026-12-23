//! Torso (a spine of shaped sections with its masses and limb sockets) and neck.

use crate::form::*;
use crate::geom::*;
use crate::library::biped_trunk::BIPED;
use crate::library::clump::{clump_count, clumps, tufts, ClumpRow};
use crate::library::{
    declare_part, form_binding, measured, module_finding, node_index, pid, spec, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec, Item,
    PartGeom, Stage, ValidateCtx,
};
use crate::overrides::SCALING_CONTROLS;
use crate::piece::{ball, Ctx, Mass, ParentGeom, Piece};
use crate::spec::Params;
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, FormChain, FormSection, Result, SectionShape, StructureKind, Tissue};
use thrum_gen_design::{
    Category, Continuity, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, Part, RegionClass, Relation, RelationKind, RevisionOp, Source, Unit,
};

/// Standing heights of the front and hind supports, when known.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SupportHeights {
    pub front: Option<f32>,
    pub hind: Option<f32>,
}

/// Segment index and parameter of spine position `t` (0 pelvis … 1 chest front).
pub(crate) fn spine_at(n: usize, t: f32) -> (usize, f32) {
    let f = clamp01(t) * n as f32;
    let i = (f.floor() as usize).min(n - 1);
    (i, f - i as f32)
}

/// A segment index next to `i` (the following one, or the previous one at the end).
pub(crate) fn adjacent(i: usize, n: usize) -> usize {
    if i + 1 < n {
        i + 1
    } else {
        i.saturating_sub(1)
    }
}

/// Spine from the pelvis (at the origin) to the chest, at elevation `elev`.
/// The anchor layout follows the *parameter* pitch so the shape is rigid
/// under the extra support pitch.
pub(crate) fn torso(p: &Params, elev: f32, ctx: &Ctx, sup: SupportHeights) -> Piece {
    let n = p.count("segments").max(2);
    let len = p.get("length") * ctx.shape.body_length();
    let arch = p.get("arch");
    let pitch = p.get("pitch");
    let q = clamp01(pitch / 90.0);
    let d = sag(elev);
    let u = sag(elev + 90.0);
    let pr = pitch.to_radians();
    let world_up = d * pr.sin() + u * pr.cos();
    let world_fwd = d * pr.cos() - u * pr.sin();

    let g = ctx.shape.trunk_girth();
    let (hw, hd) = (p.get("hip_width") * g, p.get("hip_depth") * g);
    let (bw, bd) = (p.get("belly_width") * g, p.get("belly_depth") * g);
    let (cw, cd) = (p.get("chest_width") * g, p.get("chest_depth") * g);
    let withers = p.get("withers");
    let croup = p.get("croup");
    let rib = p.get("rib_spring");
    let tuck = (p.get("tuck") + 0.4 * (ctx.shape.taper - 0.5)).clamp(0.0, 1.0);
    let keel = p.get("keel");
    let fat = p.get("fat");
    let muscle = p.get("muscle");
    let sagp = p.get("sag");
    let sq0 = ctx.shape.square();

    let profile = |t: f32| -> ([f32; 2], SectionShape) {
        let w = keyed(
            &[(0.0, hw * 0.9), (0.16, hw * 1.04), (0.45, bw * (0.86 + 0.22 * fat)), (0.74, cw * (0.98 + 0.14 * rib)), (0.9, cw * 0.95), (1.0, cw * 0.84)],
            t,
        );
        let h = keyed(&[(0.0, hd * 0.92), (0.16, hd), (0.45, bd * (0.9 + 0.12 * fat)), (0.74, cd * 0.97), (1.0, cd * 0.9)], t);
        let dorsal = 1.0 + 0.16 * croup * bump(t, 0.1, 0.14) - (0.05 + 0.08 * sagp) * bump(t, 0.45, 0.2) + 0.36 * withers * bump(t, 0.88, 0.16);
        let ventral = keyed(
            &[
                (0.0, 0.85),
                (0.16, 0.92),
                (0.45, 0.88 - 0.3 * tuck + 0.35 * fat),
                (0.72, 1.2 + 0.2 * keel),
                (0.86, 1.3 + 0.25 * keel),
                (1.0, 1.12 + 0.15 * keel),
            ],
            t,
        );
        let square = (sq0 + 0.25 * rib * bump(t, 0.68, 0.2) + 0.1 * muscle * bump(t, 0.12, 0.15) - 0.1 * fat).clamp(0.0, 0.8);
        let pinch_top = ((0.12 + 0.45 * withers * bump(t, 0.9, 0.16) + 0.12 * (1.0 - 0.5 * croup) * bump(t, 0.1, 0.14)) * (1.0 - 0.6 * fat)).clamp(0.0, 0.9);
        let pinch_bottom = (0.3 * bump(t, 0.05, 0.15) + 0.55 * keel * bump(t, 0.84, 0.18) + 0.35 * tuck * bump(t, 0.4, 0.15) - 0.2 * fat).clamp(0.0, 0.9);
        ([w * 0.5, h / (dorsal + ventral)], SectionShape { dorsal, ventral, square, pinch_top, pinch_bottom })
    };

    let mut pts = Vec::with_capacity(n + 1);
    let mut keys = Vec::with_capacity(n + 1);
    // The spine follows the archetype's line of action when there is one.
    let origin = ctx.gesture.map(|g| g.at(crate::design::PELVIS_ARC).0);
    for i in 0..=n {
        let t = i as f32 / n as f32;
        match (ctx.gesture, origin) {
            (Some(g), Some(o)) => {
                let (q, _) = g.at(crate::design::PELVIS_ARC + t);
                pts.push(d * ((q[0] - o[0]) * len) + u * ((q[1] - o[1]) * len));
            }
            _ => {
                let bow = arch * len * (std::f32::consts::PI * t).sin();
                pts.push(d * (len * t) + u * bow);
            }
        }
        keys.push(profile(t));
    }
    ctx.frame.set((elev, len));

    let min_r = keys.iter().flat_map(|k| k.0).fold(f32::MAX, f32::min);
    let mut piece = Piece::with_blend(ctx.soft(0.4 * min_r));
    for i in 0..n {
        let name = if i == 0 {
            "pelvis".to_string()
        } else if i == n - 1 {
            "chest".to_string()
        } else {
            format!("spine{i}")
        };
        let joint = if i == 0 { ball("root", [30.0, 30.0, 30.0]) } else { ball("spine", [25.0, 20.0, 20.0]) };
        piece.seg_shaped(&name, pts[i], pts[i + 1], u, keys[i].0, keys[i + 1].0, joint, keys[i].1, keys[i + 1].1);
    }

    // Radius of the end-capped tube treated as an ellipsoid in the sagittal plane.
    let shell = |k: usize, v: Vec3| {
        let (r, sh) = keys[k];
        let a = v.dot(d) / r[1];
        let up = v.dot(u);
        let b = up / (r[1] * if up >= 0.0 { sh.dorsal } else { sh.ventral });
        let c = v.x / r[0];
        1.0 / (a * a + b * b + c * c).sqrt().max(1e-6)
    };

    // Neck root inside the front top of the chest; tail root inside the rump.
    let a = (40.0 * (1.0 - q)).to_radians();
    let mut v = d * a.cos() + u * a.sin();
    let b = (p.get("tail_lift") + 70.0 * q).to_radians();
    let mut tail_dir = -d * b.cos() + u * b.sin();
    if let Some(g) = ctx.gesture {
        // The neck leaves along the line of action; the tail continues it backward.
        let (_, tn) = g.at(crate::design::PELVIS_ARC + 1.0);
        let (_, t0) = g.at(0.0);
        v = normalize_or(d * tn[0] + u * tn[1], v);
        tail_dir = normalize_or(-(d * t0[0] + u * t0[1]), tail_dir);
    }
    piece.anchor("neck", pts[n] + v * (0.6 * shell(n, v)), v, n - 1);
    piece.anchor("tail", pts[0] + tail_dir * (0.6 * shell(0, tail_dir)), tail_dir, 0);

    let (i, s) = spine_at(n, 0.5);
    piece.anchor("back", piece.surface(i, s, 0.0, 1.0, 0.85), u, i);
    piece.anchor("belly", piece.surface(i, s, 0.0, -1.0, 1.0), -u, i);

    let tc = lerp(1.0, 0.82, q);
    let vc = normalize_or(world_fwd - world_up * (0.5 * (1.0 - q)), world_fwd);
    let (ci, cs) = spine_at(n, tc);
    let cc = pts[ci].lerp(pts[ci + 1], cs);
    let kc = if cs < 0.5 { ci } else { ci + 1 };
    piece.anchor("chest", cc + vc * (0.95 * shell(kc, vc)), world_fwd, ci);

    // Limb sockets low on the body wall, so the limbs emerge from under the trunk.
    let down = -world_up;
    let mut sockets = vec![
        ("shoulder", lerp(0.86, 0.88, q), lerp(0.72, 0.92, q), lerp(0.35, 0.05, q), sup.front),
        ("hip", lerp(0.12, 0.0, q), lerp(0.7, 0.68, q), lerp(0.25, 0.55, q), sup.hind),
    ];
    // A middle limb pair's socket, halfway between the two, only when a structure uses it.
    if ctx.plan.flank {
        let mid = match (sup.front, sup.hind) {
            (Some(f), Some(h)) => Some(f.min(h)),
            (f, h) => f.or(h),
        };
        sockets.push(("flank", lerp(0.68, 0.55, q), lerp(0.71, 0.8, q), lerp(0.3, 0.3, q), mid));
    }
    for (name, t, fx, base, height) in sockets {
        let (i, s) = spine_at(n, t);
        let seg = &piece.segments[i];
        let fr = segment_frame(seg);
        let r = radii_at(seg, s);
        let sh = shape_at(seg, s);
        let c = v3(seg.start).lerp(v3(seg.end), s);
        let reach = r[1] * sh.ventral;
        let mut fd = base * reach;
        if let Some(h) = height {
            if q < 0.5 {
                fd = fd.max(reach - 0.8 * h).min(0.85 * reach);
            }
        }
        let z_loc = down.dot(fr.z) * fd;
        let xs = fx * section_half_width(r, &sh, z_loc);
        // The bone frame's X may point to either side; sockets go on the creature's left (+X).
        let lat = if fr.x.x >= 0.0 { fr.x } else { -fr.x };
        let off = lat * xs + down * fd;
        let dir = normalize_or(off, lat);
        piece.anchor(&format!("{name}.left"), c + off, dir, i);
        piece.anchor(&format!("{name}.right"), mirror_v(c + off), mirror_v(dir), i);
    }

    // Masses. A long trunk of many bones keeps their length in step with the bones, not the trunk.
    let mlen = len * (5.0 / n as f32).min(1.0);
    let bulk = p.get("masses");
    let ms = ctx.art.muscle_size();
    let mb = ctx.art.muscle_blend();
    let frame_at = |piece: &Piece, i: usize, s: f32| {
        let seg = &piece.segments[i];
        (segment_frame(seg), radii_at(seg, s), shape_at(seg, s), v3(seg.start).lerp(v3(seg.end), s))
    };

    // Long back muscles either side of the spine, spanning two vertebral bones.
    let (i, s) = spine_at(n, 0.35);
    let j = spine_at(n, 0.55).0;
    let j = if j.abs_diff(i) == 1 { j } else { adjacent(i, n) };
    let (fr, r, _, _) = frame_at(&piece, i, s);
    let k = (0.6 + 0.6 * muscle) * ms;
    let lx = if fr.x.x >= 0.0 { 1.0 } else { -1.0 };
    for (side, sx) in [("left", lx), ("right", -lx)] {
        let c = piece.surface(i, s, 0.38 * sx, 0.92, 0.72);
        let radii = [r[0] * 0.3 * k, mlen * 0.2, r[1] * 0.28 * k];
        let radii = radii.map(|r| r * bulk);
        piece.mass(
            Mass::new(format!("loin.{side}"), i, c, radii, [fr.x, fr.y, fr.z])
                .tissue(Tissue::Muscle, "back")
                .blend(ctx.soft(0.6 * radii[2]) * mb)
                .bind_self(j, 0.4),
        );
    }

    // Sprung ribs: a barrel under the skin of the rib cage.
    let (i, s) = spine_at(n, 0.66);
    let (fr, r, _, c) = frame_at(&piece, i, s);
    for (side, sx) in [("left", 1.0f32), ("right", -1.0)] {
        let center = c + Vec3::X * (0.18 * r[0] * sx) - fr.z * (0.08 * r[1]);
        let radii = [r[0] * 0.82 * (0.9 + 0.2 * rib), mlen * 0.17, r[1] * 0.8];
        let radii = radii.map(|r| r * bulk);
        piece.mass(
            Mass::new(format!("ribs.{side}"), i, center, radii, [fr.x, fr.y, fr.z])
                .tissue(Tissue::Soft, "flank")
                .blend(ctx.soft(0.5 * radii[0]))
                .bind_self(adjacent(i, n), 0.3),
        );
    }

    // Rump fat over the pelvis.
    let (i, s) = spine_at(n, 0.06);
    let (fr, r, _, _) = frame_at(&piece, i, s);
    let c = piece.surface(i, s, 0.0, 1.0, 0.5) + fr.y * (0.04 * mlen);
    let radii = [r[0] * (0.7 + 0.2 * fat), mlen * (0.1 + 0.04 * fat), r[1] * (0.45 + 0.2 * fat)];
    let radii = radii.map(|r| r * bulk);
    piece.mass(Mass::new("rump", i, c, radii, [fr.x, fr.y, fr.z]).tissue(Tissue::Fat, "back").blend(ctx.soft(0.5 * radii[2])).bind_self(adjacent(i, n), 0.3));

    // Belly fat, sagging with age.
    let (i, s) = spine_at(n, 0.45);
    let (fr, r, sh, _) = frame_at(&piece, i, s);
    let c = piece.surface(i, s, 0.0, -1.0, 0.5);
    let radii = [r[0] * (0.55 + 0.3 * fat), mlen * (0.14 + 0.08 * fat), r[1] * sh.ventral * (0.32 + 0.35 * fat + 0.15 * sagp)];
    let radii = radii.map(|r| r * bulk);
    piece
        .mass(Mass::new("belly", i, c, radii, [fr.x, fr.y, fr.z]).tissue(Tissue::Fat, "belly").blend(ctx.soft(0.5 * radii[2])).bind_self(adjacent(i, n), 0.35));

    // Brisket: the muscled front of the keel.
    let (i, s) = spine_at(n, 0.95);
    let (fr, r, sh, _) = frame_at(&piece, i, s);
    let c = piece.surface(i, s, 0.0, -1.0, 0.55) + fr.y * (0.04 * mlen);
    let kk = (0.8 + 0.4 * keel) * ms;
    let radii = [r[0] * 0.42 * kk, mlen * 0.07, r[1] * sh.ventral * 0.35 * kk];
    let radii = radii.map(|r| r * bulk);
    piece.mass(
        Mass::new("brisket", i, c, radii, [fr.x, fr.y, fr.z])
            .tissue(Tissue::Muscle, "chest")
            .blend(ctx.soft(0.5 * radii[2]) * mb)
            .bind_self(adjacent(i, n), 0.3),
    );

    // Landmarks.
    for (name, t, cz, depth) in [("withers", 0.88, 1.0, 0.97), ("croup", 0.1, 1.0, 0.97), ("sternum", 0.97, -1.0, 0.95), ("navel", 0.45, -1.0, 0.97)] {
        let (i, s) = spine_at(n, t);
        let pos = piece.surface(i, s, 0.0, cz, depth);
        piece.landmark(name, pos, i);
    }
    let (i, s) = spine_at(n, 0.1);
    let pelvis = piece.surface(i, s, 0.0, -1.0, 0.2);
    piece.landmark("pelvis", pelvis, i);
    piece
}

/// Shrink torso masses that would reach below `floor` (after the torso is placed).
pub(crate) fn keep_masses_above(piece: &mut Piece, floor: f32) {
    for b in &mut piece.blobs {
        if b.subtract {
            continue;
        }
        let drop = crate::geom::ellipsoid_low([0.0; 3], &b.axes, b.radii).abs();
        let low = b.center[1] - drop;
        if low < floor && drop > 1e-6 {
            let k = ((b.center[1] - floor) / drop).clamp(0.3, 1.0);
            for r in &mut b.radii {
                *r *= k;
            }
        }
    }
}

// ------------------------------------------------------------------ neck

/// The plain neck's width at the poll over its width (the `poll` parameter's default).
pub(crate) const PLAIN_POLL: f32 = 0.75;

pub(crate) fn neck(p: &Params, root: Vec3, parent_elev: f32, pg: Option<&ParentGeom>, ctx: &Ctx) -> Piece {
    let n = p.count("segments");
    let len = p.get("length") * ctx.shape.neck_length();
    let girth = ctx.art.prop("neck_girth") * ctx.shape.neck_girth();
    let w = p.get("width") * girth;
    let dep = p.get("depth") * girth;
    let pitch = p.get("pitch");
    let muscle = p.get("muscle");
    let crest = p.get("crest");
    let mane = p.get("mane");
    let ruff = p.get("ruff");
    let fusion = p.get("fusion");
    let q = clamp01(parent_elev / 90.0);
    let bend = 12.0 * (1.0 - q) + 2.0;
    let step = len / n as f32;

    let mut pts = vec![root];
    let mut elevs = Vec::with_capacity(n);
    let (frame_elev, trunk_len) = ctx.frame.get();
    for i in 0..n {
        let k = if n > 1 { 1.0 - 2.0 * i as f32 / (n - 1) as f32 } else { 0.0 };
        // Along the line of action when there is one, otherwise from the species pitch.
        let e = match ctx.gesture {
            // The family keeps the neck between its carriage limits.
            Some(g) if trunk_len > 0.0 => {
                let (lo, hi) = g.neck_range();
                (frame_elev + g.tangent_deg(crate::design::PELVIS_ARC + 1.0 + (i as f32 + 0.5) * step / trunk_len)).clamp(lo, hi)
            }
            _ => parent_elev + pitch + bend * k,
        };
        elevs.push(e);
        pts.push(pts[i] + sag(e) * step);
    }
    // A fused neck takes the girth of the chest at its root (streamlined neck-trunk line).
    // A strongly tapered neck: deep where it leaves the withers and chest, narrow at the poll.
    let mut r_root = [w * 0.5 * 1.3, dep * 0.5 * 1.25];
    if let Some(pg) = pg {
        // Every neck widens into the chest; a fused one fully.
        let k = 0.6 + 0.4 * fusion;
        r_root = [lerp(r_root[0], pg.r[0] * 0.9, k).max(r_root[0]), lerp(r_root[1], pg.r[1] * 0.8, k).max(r_root[1])];
    }
    // The poll: the neck narrows to the skull base by the archetype's taper; a fused neck keeps
    // the plain taper (it stays thick toward the head).
    let poll = lerp(p.get("poll"), PLAIN_POLL, fusion).max(0.2);
    let r_tip = [w * 0.5 * poll, dep * 0.5 * 0.8 * poll / PLAIN_POLL];
    let rad: Vec<[f32; 2]> = (0..=n)
        .map(|i| {
            // A fused neck stays thick for longer before narrowing to the head; a neck narrowing
            // to a slimmer poll than the plain one starts narrowing sooner, so it is slim below the
            // skull and not only at it.
            let t = (i as f32 / n as f32).powf((1.3 + 1.2 * fusion) * (poll / PLAIN_POLL).min(1.0));
            [lerp(r_root[0], r_tip[0], t), lerp(r_root[1], r_tip[1], t)]
        })
        .collect();
    let sq = ctx.shape.square() * 0.6;
    let shape = |t: f32| SectionShape {
        // The crest line arches: a convex top line, strongest at mid-neck.
        dorsal: 1.0 + (0.15 + 0.25 * crest) * bump(t, 0.45, 0.6),
        ventral: 1.05,
        square: sq,
        pinch_top: (0.2 * crest * muscle).clamp(0.0, 0.9),
        pinch_bottom: 0.0,
    };

    let mut piece = Piece::with_blend(ctx.soft(0.45 * rad[0][0].min(rad[0][1])));
    for i in 0..n {
        let (t0, t1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
        piece.seg_shaped(&i.to_string(), pts[i], pts[i + 1], sag(elevs[i] + 90.0), rad[i], rad[i + 1], ball("neck", [40.0, 35.0, 25.0]), shape(t0), shape(t1));
    }
    piece.anchor("head", pts[n], sag(elevs[n - 1]), n - 1);

    let ms = ctx.art.muscle_size();
    let mb = ctx.art.muscle_blend();
    let x = Vec3::X;
    let d0 = sag(elevs[0]);
    let u0 = sag(elevs[0] + 90.0);
    let r0 = rad[0];
    let mid = n / 2;
    let (dm, um) = (sag(elevs[mid]), sag(elevs[mid] + 90.0));
    let pm = pts[mid].lerp(pts[mid + 1], 0.5);
    let rm = [lerp(rad[mid][0], rad[mid + 1][0], 0.5), lerp(rad[mid][1], rad[mid + 1][1], 0.5)];

    // Trapezius: the neck base spreading back over the withers (a bridge to the chest).
    let k = (0.7 + 0.5 * muscle) * ms;
    let c = root - d0 * (0.15 * len) + u0 * (0.55 * r0[1]);
    let radii = [r0[0] * 0.75 * k, len * 0.4 + 0.25 * r0[1], r0[1] * 0.35 * k];
    piece.mass(Mass::new("trapezius", 0, c, radii, [x, d0, u0]).tissue(Tissue::Muscle, "neck").blend(ctx.soft(1.0 * radii[2]) * mb).bind_parent(0.5));

    // Nuchal crest and the base of the mane along the top of the neck.
    // A long low ridge on the top line; it carries the mane zone only when there is a mane.
    let zone = if mane > 0.5 { "mane" } else { "neck" };
    let c = pm + um * (rm[1] * 0.7);
    let radii = [rm[0] * (0.42 + 0.2 * mane), 0.5 * len + 0.3 * rm[1], rm[1] * (0.25 + 0.3 * crest + 0.4 * mane)];
    let nuchal = Mass::new("nuchal", mid, c, radii, [x, dm, um]).tissue(Tissue::Soft, zone).blend(ctx.soft(1.0 * radii[2]));
    piece.mass(if n > 1 { nuchal.bind_self(adjacent(mid, n), 0.35) } else { nuchal.bind_parent(0.3) });

    // Ruff: a collar of long coat around the neck base and the front of the chest. A lobed ruff
    // is its lobes on the designed surface: its masses stay at their smallest.
    let kr = if p.get("ruff_lobes") > 0.5 { 0.25 } else { 0.25 + 0.75 * ruff };
    for (side, sx) in [("left", 1.0f32), ("right", -1.0)] {
        let c = root + x * (0.55 * r0[0] * sx) - u0 * (0.3 * r0[1]) + d0 * (0.15 * len);
        let radii = [r0[0] * 0.55 * kr, len * 0.35 * kr + 0.15 * r0[1], r0[1] * 0.7 * kr];
        piece.mass(Mass::new(format!("ruff.{side}"), 0, c, radii, [x, d0, u0]).tissue(Tissue::Soft, "neck").blend(ctx.soft(1.2 * radii[0])).bind_parent(0.5));
    }
    let c = root - u0 * (0.7 * r0[1]) + d0 * (0.2 * len);
    let radii = [r0[0] * 0.55 * kr, len * 0.3 * kr + 0.1 * r0[1], r0[1] * 0.45 * kr];
    piece.mass(Mass::new("ruff.front", 0, c, radii, [x, d0, u0]).tissue(Tissue::Soft, "throat").blend(ctx.soft(1.2 * radii[0])).bind_parent(0.5));

    // Tufts: a mane along the crest and a ruff across the front of the chest.
    let last = n - 1;
    if mane > 0.3 {
        let a = piece.surface(0, 0.15, 0.0, 1.0, 0.85);
        let b = piece.surface(last, 0.85, 0.0, 1.0, 0.85);
        let tl = (0.25 + 0.35 * mane) * len + 0.3 * rm[1];
        tufts(&mut piece, "mane", mid, a, b, um, -dm, tl, rm[1] * (0.12 + 0.12 * mane), "mane", ctx);
    }
    // A lobed ruff is laid on the designed surface after the body form (`fur::ruff_lobes`).
    let lobed = p.get("ruff_lobes") > 0.5;
    // (The tuft masses stay with a lobed ruff: they shape the field surface, not the designed one.)
    if ruff > 0.3 {
        let a = root - u0 * (0.75 * r0[1]) + x * (0.55 * r0[0]) + d0 * (0.15 * len);
        let b = root - u0 * (0.75 * r0[1]) - x * (0.55 * r0[0]) + d0 * (0.15 * len);
        let tl = (0.3 + 0.4 * ruff) * r0[1] * 1.6;
        tufts(&mut piece, "ruff", 0, a, b, -u0, d0 * 0.2 - u0 * 0.5, tl, r0[1] * (0.12 + 0.1 * ruff), "mane", ctx);
    }

    // Fur clumps (three to seven per site): a chest ruff across the front of the chest and a
    // fringe down the underside of the neck, hanging with the coat and clear of the ground.
    if ruff > 0.3 && !lobed {
        let strength = ((ruff - 0.3) / 0.7).clamp(0.0, 1.0);
        let count = clump_count(strength);
        let chest: Vec<(Vec3, Vec3)> = (0..count)
            .map(|i| {
                let t = 2.0 * i as f32 / (count - 1) as f32 - 1.0;
                let at = root - u0 * (0.8 * r0[1] + 0.1 * r0[1] * (1.0 - t * t)) + x * (0.55 * r0[0] * t) + d0 * (0.1 * len);
                (at, -u0 + x * (0.4 * t))
            })
            .collect();
        let row = ClumpRow {
            site: "chest",
            design: "chest",
            zone: "mane",
            segment: 0,
            flow: d0 * 0.2 - u0 * 0.5,
            // Short broad locks lying on the chest, not hanging spikes.
            len: (0.3 + 0.3 * ruff) * r0[1],
            half: r0[1] * (0.14 + 0.1 * ruff),
            clear: 0.012,
        };
        clumps(&mut piece, &row, &chest);
        let throat: Vec<(Vec3, Vec3)> = (0..count)
            .map(|k| {
                let f = (k as f32 + 0.5) / count as f32 * n as f32;
                let i = (f.floor() as usize).min(n - 1);
                (piece.surface(i, f - i as f32, 0.0, -1.0, 0.95), -sag(elevs[i] + 90.0))
            })
            .collect();
        let row = ClumpRow {
            site: "throat",
            design: "throat",
            zone: "throat",
            segment: mid,
            flow: -d0 * 0.5 - u0 * 0.5,
            len: (0.3 + 0.3 * ruff) * rm[1],
            half: rm[1] * (0.14 + 0.08 * ruff),
            clear: 0.012,
        };
        clumps(&mut piece, &row, &throat);
    }

    // Throat landmark: the underside of the neck just behind the head.
    let throat = piece.surface(last, 0.85, 0.0, -1.0, 0.95);
    piece.landmark("throat", throat, last);
    piece
}

/// Trunk station defaults: `(station, region, position along the torso (negative: the rear end),
/// [width, top, bottom, round_top, round_bottom, taper_top, taper_bottom, plane])`. Width, top and
/// bottom multiply the solved extents at the station.
pub(crate) type StationDef = (&'static str, &'static str, f32, [f32; 8]);

/// Quadruped: a rounded rump, broad haunches, a tucked waist, a sprung ribcage, a deep keeled
/// chest and a narrower, higher ridge at the withers.
pub(crate) const QUADRUPED: [StationDef; 6] = [
    ("rump", "rump", -1.0, [0.60, 0.62, 0.55, 2.2, 2.2, 0.90, 0.90, 0.10]),
    ("haunch", "haunch", 0.14, [1.12, 1.04, 0.98, 2.5, 2.3, 0.80, 0.80, 0.35]),
    ("waist", "waist", 0.45, [0.90, 0.95, 0.80, 2.6, 2.3, 0.85, 0.85, 0.30]),
    ("ribcage", "ribcage", 0.68, [1.06, 1.00, 1.06, 2.5, 2.0, 0.80, 0.70, 0.35]),
    ("chest", "chest", 0.86, [1.00, 1.00, 1.16, 2.6, 1.7, 0.80, 0.50, 0.40]),
    ("withers", "withers", 1.00, [0.88, 1.10, 0.94, 2.8, 1.9, 0.60, 0.55, 0.40]),
];

/// A body with no weight-bearing limbs rests on its ventral sole. Every station has a flat
/// underside (`round_bottom` near the superellipse's square end, no taper toward the belly) with a
/// crease where the sole turns into the flank; the sole itself is laid on the ground after the
/// sections are placed ([`ground_sole`]).
pub(crate) const SOLE: [StationDef; 5] = [
    ("sole_end", "sole_end", -1.0, [0.55, 0.50, 0.60, 2.2, 3.6, 0.90, 1.00, 0.30]),
    ("sole_rear", "sole_rear", 0.2, [0.90, 0.85, 1.00, 2.4, 3.6, 0.90, 1.00, 0.45]),
    ("mantle", "mantle", 0.55, [1.05, 1.05, 1.00, 2.3, 3.6, 0.85, 1.00, 0.45]),
    ("sole_front", "sole_front", 0.85, [1.05, 1.10, 1.00, 2.3, 3.4, 0.85, 1.00, 0.40]),
    ("collar", "collar", 1.00, [0.95, 1.00, 1.00, 2.3, 3.0, 0.85, 1.00, 0.30]),
];

/// How a trunk is carried, from the body plan's weight-bearing limb structures (never from a
/// family or species name): the shared definition of `thrum_gen_core::body_plan`.
pub(crate) use thrum_gen_core::body_plan::TrunkPlan;

/// The station table and region names of each trunk plan.
pub(crate) trait TrunkTable {
    fn table(self) -> &'static [StationDef];
    /// The station between the hips and the chest.
    fn waist(self) -> &'static str;
}

impl TrunkTable for TrunkPlan {
    fn table(self) -> &'static [StationDef] {
        match self {
            TrunkPlan::Horizontal => &QUADRUPED,
            TrunkPlan::Upright => &BIPED,
            TrunkPlan::Sole => &SOLE,
        }
    }

    fn waist(self) -> &'static str {
        match self {
            TrunkPlan::Horizontal => "waist",
            TrunkPlan::Upright => "belly",
            TrunkPlan::Sole => "mantle",
        }
    }
}

/// Lay the sole on the ground: every trunk section whose dorsal axis points up reaches down
/// along it exactly to `y = 0` (at most three times its top extent, at least `MIN_EXTENT`), so the
/// whole underside rests on the ground instead of touching it at one point.
pub(crate) fn ground_sole(sections: &mut [FormSection]) {
    for s in sections {
        let up = normalize_or(Vec3::from_array(s.up), Vec3::Y);
        if up.y > 0.25 && s.center[1] > 0.0 {
            s.bottom = (s.center[1] / up.y).clamp(MIN_EXTENT, 3.0 * s.top.max(MIN_EXTENT));
        }
    }
}

/// Neck stations: `(station, position along the neck, defaults)`; the head joint is exact.
pub(crate) const NECK: [(&str, f32, [f32; 8]); 2] =
    [("neck_base", 0.0, [1.00, 1.00, 1.05, 2.4, 2.2, 0.85, 0.80, 0.20]), ("neck", 0.5, [0.90, 1.02, 0.95, 2.3, 2.0, 0.85, 0.85, 0.15])];

/// Depth of the chest over the waist and width of the haunch over the waist.
pub(crate) const CHEST_OVER_WAIST: f32 = 1.25;

pub(crate) const HAUNCH_OVER_WAIST: f32 = 1.1;

pub(crate) struct Station {
    pub(crate) name: &'static str,
    pub(crate) arc: f32,
    pub(crate) prof: Prof,
}

/// A station's defaults with only its masses: plain rounded sections, no taper or plane break.
fn primary_def(d: [f32; 8]) -> [f32; 8] {
    [d[0], d[1], d[2], PRIMARY_EXPONENT, PRIMARY_EXPONENT, 1.0, 1.0, 0.0]
}

/// The superellipse exponent of a primary section.
pub(crate) const PRIMARY_EXPONENT: f32 = 2.2;

/// Only the controls that size the masses (width, top, bottom, depth, volume) and place them (`at`).
fn masses_only(c: Option<&Controls>) -> Option<Controls> {
    c.map(|c| c.iter().filter(|(k, _)| SCALING_CONTROLS.contains(&k.as_str()) || k.as_str() == "at").map(|(k, v)| (k.clone(), *v)).collect())
}

/// The structural relations of the trunk: a waist at least 20 % shallower than the chest, a
/// haunch wider than the waist, a keel under the chest.
pub(crate) fn enforce(stations: &mut [Station], plan: TrunkPlan) {
    // A sole has no keel and no tucked waist: its underside is the flat foot it rests on.
    if plan == TrunkPlan::Sole {
        return;
    }
    let find = |name: &str, s: &[Station]| s.iter().position(|x| x.name == name);
    let (waist, haunch) = if plan == TrunkPlan::Upright { ("belly", "pelvis") } else { ("waist", "haunch") };
    if let (Some(w), Some(c)) = (find(waist, stations), find("chest", stations)) {
        let chest_depth = stations[c].prof.top + stations[c].prof.bottom;
        let waist_depth = stations[w].prof.top + stations[w].prof.bottom;
        if waist_depth * CHEST_OVER_WAIST > chest_depth {
            let f = (chest_depth / (CHEST_OVER_WAIST * waist_depth)).max(0.55);
            stations[w].prof.top *= f;
            stations[w].prof.bottom *= f;
            let waist_depth = stations[w].prof.top + stations[w].prof.bottom;
            if waist_depth * CHEST_OVER_WAIST > chest_depth {
                let g = CHEST_OVER_WAIST * waist_depth / chest_depth;
                stations[c].prof.top *= g;
                stations[c].prof.bottom *= g;
            }
        }
    }
    if let (Some(h), Some(w)) = (find(haunch, stations), find(waist, stations)) {
        let need = HAUNCH_OVER_WAIST * stations[w].prof.w;
        if stations[h].prof.w < need {
            stations[h].prof.w = need;
        }
    }
    if let Some(c) = find("chest", stations) {
        stations[c].prof.rb = stations[c].prof.rb.min(1.95);
    }
}

/// The trunk chain: the rear end of the rump, the torso bones, the neck bones, the head joint.
/// With `secondary` off (a primary-only level mask) every station keeps its mass (widths and
/// depths) but takes a plain rounded section, and the keel, tuck and haunch relations of
/// [`enforce`] are left out: those are secondary modulations of the primary sections.
pub(crate) fn trunk(torso: &AnatomyNode, neck: Option<&AnatomyNode>, plan: TrunkPlan, forms: &Forms, secondary: bool) -> FormChain {
    let n = torso.segments.len();
    let first = &torso.segments[0];

    // Centre line: the rear end of the rump, the torso joints, then the neck joints.
    let first_dir = normalize_or(v3(first.end) - v3(first.start), Vec3::Z);
    let d0 = dims(first, 0.0);
    let rear = v3(first.start) - first_dir * (0.9 * 0.5 * (d0[1] + d0[2]));
    let mut pts = vec![rear, v3(first.start)];
    pts.extend(torso.segments.iter().map(|s| v3(s.end)));
    let mut base_dims = vec![d0, d0];
    for s in &torso.segments {
        base_dims.push(dims(s, 1.0));
    }
    if let Some(nk) = neck {
        pts.push(v3(nk.segments[0].start));
        base_dims.push(dims(&nk.segments[0], 0.0));
        for s in &nk.segments {
            pts.push(v3(s.end));
            base_dims.push(dims(s, 1.0));
        }
    }
    let path = Path::new(pts);
    let total = path.total();
    let base: Vec<(f32, [f32; 4])> = path.cum.iter().copied().zip(base_dims).collect();

    // Station arcs: along the torso by bone index, along the neck by length.
    let torso_arc = |t: f32| {
        let f = clamp01(t) * n as f32;
        let i = (f.floor() as usize).min(n - 1);
        path.cum[1 + i] + (f - i as f32) * (path.cum[2 + i] - path.cum[1 + i])
    };
    let table: &[StationDef] = plan.table();
    // (name, region, arc, defaults, position of the square gain)
    let mut spec: Vec<(&'static str, &'static str, f32, [f32; 8])> =
        table.iter().map(|&(name, region, t, d)| (name, region, if t < 0.0 { 0.0 } else { torso_arc(t) }, d)).collect();
    if neck.is_some() {
        let (a0, a1) = (path.cum[n + 2], total);
        for (name, t, d) in NECK {
            spec.push((name, name, lerp(a0, a1, t), d));
        }
    }
    // The archetype may move a station along the chain (a fraction of its length). The rear end
    // stays at the start; without a neck the last station stays at the end.
    let count = spec.len();
    for (i, s) in spec.iter_mut().enumerate() {
        if i > 0 && (neck.is_some() || i + 1 < count) {
            if let Some(a) = at_of(forms, s.1) {
                s.2 = a * total;
            }
        }
    }
    let gap = 0.004 * total;
    for i in 1..count {
        spec[i].2 = spec[i].2.max(spec[i - 1].2 + gap);
    }
    // The head joint (after the neck station) and the end of the chain are fixed; the rest stays before them.
    let limit = if neck.is_some() { total - gap } else { total };
    spec[count - 1].2 = spec[count - 1].2.min(limit);
    for i in (0..count - 1).rev() {
        spec[i].2 = spec[i].2.min(spec[i + 1].2 - gap);
    }
    spec[0].2 = 0.0;
    let mut stations: Vec<Station> = spec
        .iter()
        .map(|&(name, region, arc, d)| {
            let prof = if secondary {
                Prof::from_def(base_at(&base, arc), d, 2.0).controlled(forms.get(region))
            } else {
                Prof::from_def(base_at(&base, arc), primary_def(d), 0.0).controlled(masses_only(forms.get(region)).as_ref())
            };
            Station { name, arc, prof }
        })
        .collect();
    if secondary {
        enforce(&mut stations, plan);
    }

    // The head joint: the neck's own end radii, round, exactly where the head cage starts.
    let mut head_end = None;
    if let Some(nk) = neck {
        let last = &nk.segments[nk.segments.len() - 1];
        let (w, h) = (last.radii_end[0].max(MIN_EXTENT), last.radii_end[1].max(MIN_EXTENT));
        let prof = Prof { w, top: h, bottom: h, rt: 2.0, rb: 2.0, tt: 1.0, tb: 1.0, plane: 0.0 };
        head_end = Some(prof);
        stations.push(Station { name: "head_joint", arc: total, prof });
    } else if let Some(s) = stations.last_mut() {
        s.arc = total;
    }

    let keys = Keys { items: stations.iter().map(|s| (s.arc, s.prof)).collect(), base: Some(base) };
    let (arcs, mut sections) = lay_out(&path, &keys, None, v3(first.up), &|_| Vec3::ZERO);
    if plan == TrunkPlan::Sole {
        // The torso's sections only: a neck (when there is one) rises off the sole.
        let torso_end = path.cum[n + 1];
        let k = arcs.iter().position(|a| *a > torso_end + 1e-6).unwrap_or(arcs.len());
        ground_sole(&mut sections[..k]);
    }
    if let (Some(p), Some(last)) = (head_end, sections.last_mut()) {
        last.half_width = p.w;
        last.top = p.top;
        last.bottom = p.bottom;
        last.round_top = 2.0;
        last.round_bottom = 2.0;
        last.taper_top = 1.0;
        last.taper_bottom = 1.0;
        last.plane = 0.0;
        if let Some(nk) = neck {
            if let Some(seg) = nk.segments.last() {
                last.center = seg.end;
            }
        }
    }
    let mut named = BTreeMap::new();
    for s in stations.iter().filter(|s| !s.name.is_empty()) {
        if let Some(i) = index_of(&arcs, s.arc) {
            named.insert(s.name.to_string(), i);
        }
    }
    let mut nodes = vec![torso.id.clone()];
    nodes.extend(neck.map(|n| n.id.clone()));
    FormChain { id: "trunk".to_string(), nodes, sections, parent: None, joins_at: 0.0, stations: named, continues: false }
}

// ------------------------------------------------------------------ module

/// The trunk (torso and neck) of a body plan: the spine of shaped sections with its masses, the
/// neck, and the trunk form chain. `quadruped_trunk` and `biped_trunk` share the construction and
/// differ in their station table.
pub(crate) struct Trunk {
    id: &'static str,
    plan: TrunkPlan,
}

pub(crate) static MODULE: Trunk = Trunk::new("quadruped_trunk", TrunkPlan::Horizontal);

/// Which trunk part each station's sections belong to (the mesh labels vertices the same way).
fn part_of_station(station: &str) -> Option<&'static str> {
    Some(match station {
        "rump" | "haunch" | "pelvis" | "sole_end" | "sole_rear" => "body/trunk/pelvis",
        "waist" | "belly" | "mantle" => "body/trunk/waist",
        "ribcage" | "chest" | "withers" | "shoulders" | "sole_front" | "collar" => "body/trunk/ribcage",
        "neck_base" | "neck" | "head_joint" => "body/neck",
        _ => return None,
    })
}

/// The sections of `chain` that belong to trunk part `part`: each section goes to the nearest
/// named station before or at it.
pub(crate) fn trunk_sections(chain: &FormChain, part: &str) -> Vec<FormSection> {
    let mut named: Vec<(u32, &'static str)> = chain.stations.iter().filter_map(|(name, i)| part_of_station(name).map(|p| (*i, p))).collect();
    named.sort();
    let owner = |i: u32| named.iter().rev().find(|(k, _)| *k <= i).or(named.first()).map(|(_, p)| *p);
    let whole = part == "body/trunk";
    chain
        .sections
        .iter()
        .enumerate()
        .filter(|(i, _)| match owner(*i as u32) {
            Some(p) if whole => p != "body/neck",
            Some(p) => p == part,
            None => whole,
        })
        .map(|(_, s)| *s)
        .collect()
}

impl Trunk {
    pub(crate) const fn new(id: &'static str, plan: TrunkPlan) -> Trunk {
        Trunk { id, plan }
    }

    fn table(&self) -> &'static [StationDef] {
        self.plan.table()
    }

    /// `(part, form region)` of the trunk parts; `*` is every region of the chain.
    fn parts(&self) -> [(&'static str, &'static str); 5] {
        if self.plan == TrunkPlan::Sole {
            [
                ("body/trunk", "*"),
                ("body/trunk/pelvis", "sole_rear"),
                ("body/trunk/waist", "mantle"),
                ("body/trunk/ribcage", "sole_front"),
                ("body/neck", "neck"),
            ]
        } else if self.plan == TrunkPlan::Upright {
            [("body/trunk", "*"), ("body/trunk/pelvis", "pelvis"), ("body/trunk/waist", "belly"), ("body/trunk/ribcage", "chest"), ("body/neck", "neck")]
        } else {
            [("body/trunk", "*"), ("body/trunk/pelvis", "rump"), ("body/trunk/waist", "waist"), ("body/trunk/ribcage", "ribcage"), ("body/neck", "neck")]
        }
    }

    /// Every form region of the trunk chain.
    pub(crate) fn form_regions(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = self.table().iter().map(|s| s.1).collect();
        out.extend(NECK.iter().map(|n| n.0));
        out.dedup();
        out
    }

    /// The torso masses by level: the big volumes are primary, the transitions secondary.
    pub(crate) fn torso_levels(&self, piece: &Piece) -> Built {
        Built::of_piece(piece, &|item| match item {
            Item::Blob(name) if name == "rump" || name == "belly" || name.starts_with("ribs.") => FormLevel::Primary,
            Item::Blob(name) if name.starts_with("tuft.") => FormLevel::Tertiary,
            Item::Part(name) if name.starts_with("clump.") => FormLevel::Tertiary,
            _ => FormLevel::Secondary,
        })
    }
}

impl ConstructionModule for Trunk {
    fn id(&self) -> ModuleId {
        ModuleId::new(self.id).expect("trunk module ids are well formed")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Trunk, RegionClass::Neck], structures: vec![StructureKind::Torso, StructureKind::Neck] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("width", Ratio, (0.2, 5.0), 1.0, form_binding("trunk", "{leaf}", "width")),
            spec("top", Ratio, (0.2, 5.0), 1.0, form_binding("trunk", "{leaf}", "top")),
            spec("bottom", Ratio, (0.2, 5.0), 1.0, form_binding("trunk", "{leaf}", "bottom")),
            spec("round_top", Exponent, (1.2, 4.0), 2.4, form_binding("trunk", "{leaf}", "round_top")),
            spec("round_bottom", Exponent, (1.2, 4.0), 2.2, form_binding("trunk", "{leaf}", "round_bottom")),
            spec("plane", Fraction, (0.0, 1.0), 0.3, form_binding("trunk", "{leaf}", "plane")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        let Some(torso) = cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Torso && n.parent.is_none()) else { return out };
        let neck = cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Neck && n.parent.as_deref() == Some(torso.id.as_str()));
        let chain = cx.chain("trunk");
        for (part, region) in self.parts() {
            let Some(id) = pid(part) else { continue };
            let node = if part == "body/neck" { neck } else { Some(torso) };
            let Some(node) = node else { continue };
            // The realized sections of the part's region, for the shape controls the archetype leaves open.
            let realized: Vec<FormSection> = match (chain, region) {
                (Some(c), "*") => trunk_sections(c, "body/trunk"),
                (Some(c), r) => c.stations.get(r).and_then(|i| c.sections.get(*i as usize)).copied().into_iter().collect(),
                (None, _) => Vec::new(),
            };
            let mean = |f: fn(&FormSection) -> f32| (!realized.is_empty()).then(|| realized.iter().map(f).sum::<f32>() / realized.len() as f32);
            let value = |control: &str| -> (f32, Source) {
                let spec = schema.iter().find(|s| s.name == control).expect("a schema parameter");
                if let Some(v) = cx.forms.get(region).and_then(|c| c.get(control)) {
                    return (spec.range.clamp(*v), Source::Archetype);
                }
                let shape = match control {
                    "round_top" => mean(|s| s.round_top),
                    "round_bottom" => mean(|s| s.round_bottom),
                    "plane" => mean(|s| s.plane),
                    _ => None,
                };
                (shape.map_or(spec.default, |v| spec.range.clamp(v)), Source::Species)
            };
            let values = ["width", "top", "bottom", "round_top", "round_bottom", "plane"]
                .into_iter()
                .map(|c| {
                    let (v, src) = value(c);
                    (c, v, src, form_binding("trunk", region, c))
                })
                .collect();
            let class = if part == "body/neck" { RegionClass::Neck } else { RegionClass::Trunk };
            out.parts.push(declare_part(&schema, id, FormLevel::Primary, class, vec![node.id.clone()], false, values));
        }
        let have = |p: &str| out.parts.iter().any(|d| d.id.as_str() == p);
        let rel = |kind: RelationKind, a: &str, b: &str| Some(Relation::new(kind, pid(a)?, pid(b)?));
        let mut relations = vec![rel(RelationKind::EmergesFrom { region: "core".into() }, "body/trunk", "body")];
        for (part, region) in &self.parts()[1..4] {
            relations.push(rel(RelationKind::EmergesFrom { region: region.to_string() }, part, "body/trunk"));
        }
        let g1 = || RelationKind::FlowsInto { continuity: Continuity::G1 };
        relations.push(rel(g1(), "body/trunk/pelvis", "body/trunk/waist"));
        relations.push(rel(g1(), "body/trunk/waist", "body/trunk/ribcage"));
        if have("body/neck") {
            relations.push(rel(RelationKind::ContinuesFrom, "body/neck", "body/trunk/ribcage"));
            relations.push(rel(g1(), "body/trunk/ribcage", "body/neck"));
            if cx.graph.nodes.iter().any(|n| n.kind == StructureKind::Head) {
                relations.push(rel(g1(), "body/neck", "head"));
            }
        }
        out.relations.extend(relations.into_iter().flatten());
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        match stage {
            Stage::Piece(st) => {
                let elev = crate::build::chain_axis_elevation(st.parent);
                let piece = neck(st.params, Vec3::from_array(st.anchor.position), elev, Some(st.pg), st.ctx);
                let built = Built::of_piece(&piece, &|item| match item {
                    Item::Blob(name) if name.starts_with("ruff.") || name.starts_with("tuft.") => FormLevel::Tertiary,
                    Item::Part(name) if name.starts_with("clump.") => FormLevel::Tertiary,
                    _ => FormLevel::Secondary,
                });
                st.out = Some(piece);
                Ok(built)
            }
            Stage::Form(st) => {
                let torso = st.torso;
                let neck =
                    st.graph.nodes.iter().find(|n| n.kind == StructureKind::Neck && n.parent.as_deref() == Some(torso.id.as_str()) && !n.segments.is_empty());
                st.out.push(trunk(torso, neck, self.plan, st.forms, st.applied.mask.includes(FormLevel::Secondary)));
                Ok(Built::none())
            }
            Stage::Parts(_) => Ok(Built::none()),
        }
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let node = node_index(graph, part.anatomy.first()?)?;
        match graph.form.as_ref().and_then(|f| f.chains.iter().find(|c| c.id == "trunk")) {
            Some(c) => PartGeom::of_sections(&trunk_sections(c, part.id.as_str()), Some(node)),
            None => PartGeom::of_node(graph, node),
        }
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        let Some(chain) = cx.graph.form.as_ref().and_then(|f| f.chains.iter().find(|c| c.id == "trunk")) else { return out };
        let at = |name: &str| chain.stations.get(name).and_then(|i| chain.sections.get(*i as usize));
        let waist_name = self.plan.waist();
        let (Some(waist_id), Some(chest_id)) = (pid("body/trunk/waist"), pid("body/trunk/ribcage")) else { return out };
        if let (Some(w), Some(c), false) = (at(waist_name), at("chest"), self.plan == TrunkPlan::Sole) {
            // The waist is at least 20 % shallower than the chest.
            let ratio = (c.top + c.bottom) / (w.top + w.bottom).max(1e-6);
            if ratio < CHEST_OVER_WAIST - 0.02 {
                out.push(
                    module_finding(&cx.module, "waist_tuck", &waist_id, Category::Form, "the waist is not tucked under the chest".into())
                        .evidence(measured("chest depth / waist depth", ratio, (CHEST_OVER_WAIST, f32::MAX)))
                        .recommend(vec![RevisionOp::ScaleParam { part: waist_id.clone(), param: "bottom".into(), factor: ratio / CHEST_OVER_WAIST }]),
                );
            }
            // The chest keels: its belly exponent stays below 2.
            if c.round_bottom > 1.95 + 1e-4 {
                out.push(module_finding(&cx.module, "keel", &chest_id, Category::Form, "the chest has no keel".into()).evidence(measured(
                    "chest round_bottom",
                    c.round_bottom,
                    (1.2, 1.95),
                )));
            }
        }
        for (i, s) in chain.sections.iter().enumerate() {
            if ![s.half_width, s.top, s.bottom].iter().all(|v| v.is_finite() && *v > 0.0) {
                out.push(module_finding(&cx.module, "section", &chest_id, Category::Form, format!("trunk section {i} is degenerate")).evidence(measured(
                    "section half-width (m)",
                    s.half_width,
                    (1.0e-3, f32::MAX),
                )));
            }
        }
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
