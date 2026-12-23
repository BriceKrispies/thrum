//! Paws and hands: pads, toes, the furred foot cage, fingers.

use crate::geom::*;
use crate::library::hand;
use crate::library::hoof;
use crate::library::vertebrate_limb::{is_support, joint_leaf, FootForm, LimbForm};
use crate::library::{
    declare_part, dims_override, limb_part, measured, mirror_relations, module_finding, node_index, part_binding, pid, spec, structure_binding, Built,
    ConstructionModule, DeclareCtx, Declared, DeformationSpec, Item, PartGeom, PartsPass, Stage, ValidateCtx,
};
use crate::piece::{Ctx, Mass, Piece};
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Part, PartKind, Result, Side, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, RegionClass, Relation, RelationKind, Source, Unit};

/// Name prefix of a toe lobe's foot cage (`foot_cage.toe.<i>`, part `<limb>/paw/toe.<i>`).
pub(crate) const TOE_CAGE: &str = "foot_cage.toe.";
/// Design of a toe lobe's cage.
pub(crate) const TOE_DESIGN: &str = "toe";
/// Parameters of a toe cage that stands apart (`params[2] = 1`); a lobed paw's toe cages have 0.
pub(crate) const TOE_APART: [f32; 4] = [0.0, 0.0, 1.0, 0.0];
/// Length of a toe standing apart over a paw toe's.
pub(crate) const TOE_APART_LENGTH: f32 = 2.2;
/// Toes of a lobed paw.
const LOBED_TOES: usize = 3;
/// Height over length of a lobed paw's cage.
const PAW_HEIGHT: f32 = 0.55;
/// Angle (radians) between neighbouring lobed toes across the front of the paw.
const TOE_LOBE_SPREAD: f32 = 0.45;
/// A nail's half width, half length and half height over its toe's half width: short and blunt
/// (length over width 1.3).
pub(crate) const NAIL_WIDTH: f32 = 0.34;
pub(crate) const NAIL_LENGTH: f32 = 0.44;
pub(crate) const NAIL_HEIGHT: f32 = 0.24;

pub(crate) struct FootSpec {
    pub(crate) form: LimbForm,
    pub(crate) shape: FootForm,
    /// Start of the foot bone (wrist, hock, ankle).
    pub(crate) heel: Vec3,
    /// End of the foot bone.
    pub(crate) e: Vec3,
    pub(crate) dir: Vec3,
    pub(crate) front: Vec3,
    /// Foot width before load scaling (sets thicknesses).
    pub(crate) fw: f32,
    /// Breadth of the contact surface (grows with the load share).
    pub(crate) breadth: f32,
    pub(crate) n: usize,
    pub(crate) dewclaw: f32,
    pub(crate) claw: f32,
    pub(crate) web: f32,
    /// Nail design: 0 pointed claws, 1 small blunt oval nails.
    pub(crate) nail: f32,
    /// 1: rounded toe lobes standing on the paw, divided by grooves.
    pub(crate) toe_lobes: f32,
    /// Size of a rear toe (a bird's hallux) pointing back from under the end of the foot bone,
    /// with a claw of its own; `0` none.
    pub(crate) hallux: f32,
    /// 1: long slender toes standing apart, each its own surface (a bird's foot): the foot's
    /// envelope shrinks to the ball under the end of the foot bone.
    pub(crate) toes_apart: f32,
    pub(crate) r2: [f32; 2],
    /// End radii of the foot bone.
    pub(crate) r3: [f32; 2],
}

/// Build the extremity on segment 2 and return its contact point (on the ground for supports).
pub(crate) fn foot(piece: &mut Piece, f: &FootSpec, ctx: &Ctx) -> Vec3 {
    let up = Vec3::Y;
    let fwd = Vec3::Z;
    let lat = Vec3::X;
    let ground = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
    let pad_th = 0.06 * f.fw;
    let web = f.web * f.shape.paddle;
    let sh = ctx.shape;
    let first_new = (piece.blobs.len(), piece.parts.len());

    let contact = match f.form {
        LimbForm::Arm => hand::hand(piece, f, ctx),
        _ if f.shape.hoof >= 0.5 => hoof::hoof_foot(piece, f, ctx, pad_th),
        _ => {
            let b = f.breadth;
            let e = ground(f.e);
            // Sole: a main pad under the end of the foot bone, or a whole sole for plantigrade feet.
            let (pad_c, toes_from) = if f.form == LimbForm::Leg {
                let heel = ground(f.heel);
                let mid = heel.lerp(e, 0.5);
                let run = (e - heel).length();
                piece.mass(
                    Mass::new("pad.sole", 2, mid + up * pad_th, [0.42 * b, pad_th, 0.5 * run + 0.1 * f.fw], [lat, up, fwd])
                        .tissue(Tissue::Pad, "pad")
                        .blend(ctx.soft(0.5 * pad_th)),
                );
                piece.mass(
                    Mass::new("pad.heel", 2, heel - fwd * (0.05 * f.fw) + up * pad_th, [0.3 * b, pad_th, 0.22 * f.fw], [lat, up, fwd])
                        .tissue(Tissue::Pad, "pad")
                        .blend(ctx.soft(0.5 * pad_th)),
                );
                let rb = [0.45 * b, 0.2 * f.fw, 0.5 * run + 0.15 * f.fw];
                piece.mass(Mass::new("sole", 2, mid + up * (pad_th + rb[1]), rb, [lat, up, fwd]).tissue(Tissue::Soft, "foot").blend(ctx.soft(0.5 * rb[1])));
                (mid, e + fwd * (0.05 * f.fw))
            } else {
                piece.mass(
                    Mass::new("pad.main", 2, e + up * pad_th, [0.32 * b, pad_th, 0.24 * b], [lat, up, fwd])
                        .tissue(Tissue::Pad, "pad")
                        .blend(ctx.soft(0.5 * pad_th)),
                );
                let rb = [0.5 * b, 0.27 * f.fw, 0.42 * b];
                piece.mass(
                    Mass::new("paw", 2, e + up * (pad_th + rb[1]) + fwd * (0.12 * b), rb, [lat, up, fwd])
                        .tissue(Tissue::Soft, "foot")
                        .blend(ctx.soft(0.5 * rb[1])),
                );
                (e, e + fwd * (0.06 * f.fw))
            };
            let n = if f.shape.hoof > 0.0 { (lerp(f.n as f32, 2.0, 2.0 * f.shape.hoof).round() as usize).clamp(2, 5) } else { f.n };
            // Lobed toes fan across the whole front of the paw, each a rounded lobe of its own
            // (neighbours overlap only a little, so a groove divides them); nails are short and blunt.
            let apart = f.toes_apart > 0.5 && f.shape.hoof <= 0.0 && web <= 0.02;
            let lobed = f.toe_lobes > 0.5 && f.shape.hoof <= 0.0 && web <= 0.02 && !apart;
            let nails = f.nail > 0.5;
            let mut spread = 0.75 + 0.6 * web + 0.15 * (1.0 - sh.heft) - 0.3 * f.shape.hoof;
            let reach = 0.48 * b * (1.0 + 0.5 * web) * if f.form == LimbForm::Leg { 0.6 } else { 1.0 };
            let mut toe_len = 0.21 * b * (1.0 + 0.8 * web + 0.4 * f.shape.hoof);
            let mut toe_w = 0.16 * b * (1.0 - 0.25 * web) * (1.0 - 0.3 * f.shape.hoof);
            let mut toe_h = 0.15 * f.fw * (1.0 + 0.2 * sh.round) * (1.0 - 0.4 * web);
            // Lobed toes are three soft bumps along the front edge of a round paw.
            let n = if lobed { LOBED_TOES } else { n };
            if lobed {
                spread = (TOE_LOBE_SPREAD * (n.max(2) - 1) as f32).min(1.6);
                // Half the spacing of neighbouring toes, plus the overlap that makes the groove.
                let spacing = 2.0 * reach * (0.5 * spread / (n.max(2) - 1) as f32).sin();
                toe_w = 0.62 * spacing;
                toe_len = 0.13 * b;
                toe_h = 0.16 * f.fw;
            }
            if apart {
                // Slender toes fanned wide: about twice as long and half as thick as a paw's.
                spread = (0.55 * (n.max(2) - 1) as f32).min(1.5);
                toe_len *= TOE_APART_LENGTH;
                toe_w *= 0.5;
                toe_h *= 0.6;
            }
            let mut centres = Vec::with_capacity(n);
            for i in 0..n {
                let a = if n > 1 { spread * (i as f32 / (n - 1) as f32 - 0.5) } else { 0.0 };
                let dir = fwd * a.cos() + lat * a.sin();
                let base = toes_from + dir * reach;
                let ax = basis(dir, up);
                let toe = base + up * (pad_th + toe_h + if lobed { 0.02 * f.fw } else { 0.0 });
                centres.push(toe);
                piece.landmark(&format!("toe.{i}"), toe + dir * (0.8 * toe_len), 2);
                piece.mass(Mass::new(format!("toe.{i}"), 2, toe, [toe_w, toe_len, toe_h], ax).tissue(Tissue::Soft, "foot").blend(ctx.soft(0.2 * toe_w)));
                piece.mass(
                    Mass::new(format!("pad.{i}"), 2, base - dir * (0.15 * toe_len) + up * pad_th, [0.55 * toe_w, 0.45 * toe_len, pad_th], ax)
                        .tissue(Tissue::Pad, "pad")
                        .blend(ctx.soft(0.5 * pad_th)),
                );
                if apart {
                    piece.part(&format!("{TOE_CAGE}{i}"), PartKind::FootCage, 2, toe, ax, [toe_w, toe_len, toe_h], Tissue::Soft, "foot", TOE_APART);
                    if let Some(p) = piece.parts.last_mut() {
                        p.design = TOE_DESIGN.to_string();
                    }
                }
                if lobed {
                    // The toe as its own rounded lobe on the paw (a furred cage of its own).
                    piece.part(
                        &format!("{TOE_CAGE}{i}"),
                        PartKind::FootCage,
                        2,
                        toe,
                        ax,
                        [toe_w * 1.04, toe_len * 1.08, toe_h * 1.1],
                        Tissue::Soft,
                        "foot",
                        [0.0; 4],
                    );
                    if let Some(p) = piece.parts.last_mut() {
                        p.design = TOE_DESIGN.to_string();
                    }
                }
                if nails {
                    // A small dark blunt oval nail at the front of the toe, tipped down to the ground.
                    let along = normalize_or(dir - up * 0.55, dir);
                    let c = toe + dir * (0.9 * toe_len) - up * (0.3 * toe_h);
                    piece.part(
                        &format!("nail.{i}"),
                        PartKind::Claw,
                        2,
                        c,
                        basis(along, up),
                        [NAIL_WIDTH * toe_w, NAIL_LENGTH * toe_w, NAIL_HEIGHT * toe_w],
                        Tissue::Keratin,
                        "claw",
                        [0.0, 1.0, 0.0, 0.0],
                    );
                    continue;
                }
                // Short claws on the toe tips: about 0.4 of the toe at the usual claw length.
                let cl = f.claw * 0.55 * toe_len * (1.0 - 0.4 * web) * (1.0 + f.shape.hoof);
                if cl > 0.002 {
                    let tip = toe + dir * (0.85 * toe_len);
                    let sin_t = (25f32.to_radians().sin()).min(((tip.y - 0.002) / cl).max(0.0));
                    let along = normalize_or(dir * (1.0 - sin_t * sin_t).sqrt() - up * sin_t, dir);
                    let thick = 0.28 * toe_w * (1.0 + f.shape.hoof);
                    let curve = (0.5 + 0.4 * sh.angular - 0.2 * sh.round).max(0.0);
                    piece.part(
                        &format!("claw.{i}"),
                        PartKind::Claw,
                        2,
                        tip + along * (0.5 * cl),
                        basis(along, up),
                        [thick, 0.5 * cl, thick],
                        Tissue::Keratin,
                        "claw",
                        [curve, 0.0, 0.0, 0.0],
                    );
                }
            }
            // A rear toe opposing the forward ones, its claw (a talon) curving down at its tip.
            if f.hallux > 0.05 && !lobed {
                let k = f.hallux.min(1.0);
                let dir = normalize_or(-fwd - lat * 0.15, -fwd);
                let len = toe_len * (0.7 + 0.5 * k);
                let base = toes_from - fwd * (0.06 * f.fw) + dir * (0.6 * reach);
                let ax = basis(dir, up);
                let toe = base + up * (pad_th + toe_h);
                piece.landmark(&format!("toe.{n}"), toe + dir * (0.8 * len), 2);
                piece.mass(Mass::new("toe.hallux", 2, toe, [toe_w, len, toe_h], ax).tissue(Tissue::Soft, "foot").blend(ctx.soft(0.2 * toe_w)));
                if apart {
                    piece.part(&format!("{TOE_CAGE}hallux"), PartKind::FootCage, 2, toe, ax, [toe_w, len, toe_h], Tissue::Soft, "foot", TOE_APART);
                    if let Some(p) = piece.parts.last_mut() {
                        p.design = TOE_DESIGN.to_string();
                    }
                }
                piece.mass(
                    Mass::new("pad.hallux", 2, base + up * pad_th, [0.55 * toe_w, 0.45 * len, pad_th], ax)
                        .tissue(Tissue::Pad, "pad")
                        .blend(ctx.soft(0.5 * pad_th)),
                );
                let cl = f.claw * 0.55 * len;
                if cl > 0.002 {
                    let tip = toe + dir * (0.85 * len);
                    let sin_t = (25f32.to_radians().sin()).min(((tip.y - 0.002) / cl).max(0.0));
                    let along = normalize_or(dir * (1.0 - sin_t * sin_t).sqrt() - up * sin_t, dir);
                    let thick = 0.28 * toe_w;
                    piece.part(
                        "claw.hallux",
                        PartKind::Claw,
                        2,
                        tip + along * (0.5 * cl),
                        basis(along, up),
                        [thick, 0.5 * cl, thick],
                        Tissue::Keratin,
                        "claw",
                        [(0.5 + 0.4 * sh.angular - 0.2 * sh.round).max(0.0), 0.0, 0.0, 0.0],
                    );
                }
            }
            if web > 0.02 && n > 1 {
                let (first, last) = (centres[0], centres[n - 1]);
                let mid = Vec3::new(0.5 * (first.x + last.x), pad_th + 0.5 * toe_h, 0.5 * (first.z + last.z)) + fwd * (0.15 * toe_len);
                let span = Vec3::new(last.x - first.x, 0.0, last.z - first.z).length();
                let radii = [0.5 * span + 0.6 * toe_w, (0.6 + 0.4 * web) * toe_len, 0.5 * toe_h + 0.04 * f.fw];
                piece.mass(Mass::new("web.blade", 2, mid, radii, [lat, fwd, up]).tissue(Tissue::Membrane, "web").blend(ctx.soft(0.6 * radii[2])));
            }
            // (A paw with nails shows no dewclaw.)
            if f.dewclaw > 0.05 && f.form == LimbForm::Front && !nails {
                let ks = 0.6 + 0.6 * f.dewclaw;
                let c = f.heel.lerp(f.e, 0.45) - lat * (0.9 * f.r2[0]) - f.front * (0.2 * f.r2[1]);
                let rd = [0.07 * f.fw * ks, 0.09 * f.fw * ks, 0.07 * f.fw * ks];
                piece.mass(Mass::new("dewclaw", 2, c, rd, [lat, up, fwd]).tissue(Tissue::Soft, "foot").blend(ctx.soft(0.4 * rd[0])));
                let cl = (f.claw * 0.15 * f.fw).max(0.004);
                let along = normalize_or(-up * 0.7 + fwd * 0.3 - lat * 0.3, -up);
                piece.part(
                    "claw.dew",
                    PartKind::Claw,
                    2,
                    c + along * (rd[1] + 0.5 * cl),
                    basis(along, fwd),
                    [0.035 * f.fw, 0.5 * cl, 0.035 * f.fw],
                    Tissue::Keratin,
                    "claw",
                    [0.6, 0.0, 0.0, 0.0],
                );
            }
            ground(pad_c)
        }
    };

    // Nothing but the contact surface may reach the ground.
    if f.form != LimbForm::Arm {
        for b in &mut piece.blobs[first_new.0..] {
            if b.tissue == Tissue::Pad {
                continue;
            }
            let low = ellipsoid_low(b.center, &b.axes, b.radii);
            if low < 0.0 {
                b.center[1] -= low;
            }
        }
        for part in &mut piece.parts[first_new.1..] {
            if part.kind == PartKind::FootCage {
                continue;
            }
            let low = ellipsoid_low(part.center, &part.axes, part.size);
            if low < 0.001 {
                part.center[1] += 0.001 - low;
            }
        }
    }
    contact
}

/// `FootCage` parts of the supporting feet (docs/organism.md, section 12.6).
///
/// - `axes`: `[lateral X, forward Z, up Y]` (the part convention: X lateral, Y forward, Z up), the
///   lateral axis mirrored on right feet.
/// - `size`: semi-extents `[half breadth, half length, half height]`; `center.y == size[2]`, so
///   the cage's lowest point is on y = 0.
/// - `path`: five points from heel to toe tip along the cage's length at mid-height, root
///   first; `sections[j] = [half breadth, half height]` there.
///
/// One cage per foot is made here, named `foot_cage`:
///
/// - `paddle` (a webbed foot): a flat fan over that foot's own toes only. Its breadth is the
///   breadth of the toes, its length 1.3 breadths reaching back from the toe tips, its thickness
///   0.35 breadths (a plantigrade paw is about 0.4 of its length high). `params = [digit count, 1, 0, 0]`.
/// - `paw` (a padded foot): the furred body the toes and pads sit on. `params = [digit count, 0, 0,
///   plantigrade 0/1]`.
///
/// A hoof is made with its foot (`foot_cage.hoof.<i>`, design `hoof`, one cage per hoof) and left
/// alone here. The cage encloses the foot's pads, toes, webbing and claws; the field masses stay.
pub(crate) fn add_foot_cages(nodes: &mut [AnatomyNode]) {
    use thrum_gen_core::{Part, PartKind, Tissue};
    for n in nodes.iter_mut() {
        n.parts.retain(|p| !(p.kind == PartKind::FootCage && p.name == "foot_cage"));
    }
    for n in nodes.iter_mut().filter(|n| n.kind == StructureKind::Limb && crate::library::vertebrate_limb::is_support(&n.role)) {
        if n.segments.is_empty() || n.parts.iter().any(|p| p.kind == PartKind::FootCage && p.design == "hoof") {
            continue;
        }
        let last = (n.segments.len() - 1) as u32;
        let paddle = n.blobs.iter().any(|b| b.segment == last && b.name == "web.blade");
        let plantigrade = n.blobs.iter().any(|b| b.segment == last && b.name == "pad.sole");
        let toes = n.blobs.iter().filter(|b| b.segment == last && b.name.starts_with("toe.")).count();
        // Toes standing apart are surfaces of their own: the envelope is only the ball of the foot.
        let apart = n.parts.iter().any(|p| p.name.starts_with(TOE_CAGE) && p.params[2] > 0.5);
        // Footprint (X, Z) and top (Y) of the foot's own geometry.
        let (mut lo, mut hi, mut top) = ([f32::MAX; 2], [f32::MIN; 2], 0.0f32);
        let mut grow = |c: [f32; 3], axes: &[[f32; 3]; 3], r: [f32; 3]| {
            for (k, a) in [0usize, 2].into_iter().enumerate() {
                let reach = (0..3).map(|j| (axes[j][a] * r[j]).powi(2)).sum::<f32>().sqrt();
                lo[k] = lo[k].min(c[a] - reach);
                hi[k] = hi[k].max(c[a] + reach);
            }
            let up = (0..3).map(|j| (axes[j][1] * r[j]).powi(2)).sum::<f32>().sqrt();
            top = top.max(c[1] + up);
        };
        if paddle {
            // This foot's toes only.
            for b in n.blobs.iter().filter(|b| b.segment == last && !b.subtract && b.name.starts_with("toe.")) {
                grow(b.center, &b.axes, b.radii);
            }
        } else {
            for b in n.blobs.iter().filter(|b| b.segment == last && !b.subtract) {
                let ball = ["pad.main", "pad.sole", "pad.heel", "paw", "sole"].contains(&b.name.as_str());
                if (apart && ball) || (!apart && ["pad", "toe.", "paw", "sole", "web.", "coronet"].iter().any(|p| b.name.starts_with(p))) {
                    grow(b.center, &b.axes, b.radii);
                }
            }
            for p in n.parts.iter().filter(|p| !apart && p.segment == last && p.name.starts_with("claw.")) {
                if p.name != "claw.dew" {
                    grow(p.center, &p.axes, p.size);
                }
            }
        }
        if lo[0] > hi[0] || lo[1] > hi[1] {
            continue;
        }
        let lat = if n.side == Side::Right { [-1.0, 0.0, 0.0] } else { [1.0, 0.0, 0.0] };
        if paddle {
            // The toes' span, kept on this foot's own side of the midline: at most 0.9 of the
            // distance of the foot's centre from the midline, so a pair of paddles never meet.
            let mid_x = 0.5 * (lo[0] + hi[0]);
            let width = (hi[0] - lo[0]).min(0.9 * mid_x.abs()).max(2e-3);
            let (length, thick) = (1.3 * width, 0.35 * width);
            let half = [0.5 * width, 0.5 * length, 0.5 * thick];
            let tip = hi[1];
            // A fan: narrow at the ankle, widest across the toes.
            const FAN: [f32; 5] = [0.4, 0.65, 0.85, 1.0, 0.9];
            let path: Vec<[f32; 3]> = (0..5).map(|j| [mid_x, half[2], tip - length + length * j as f32 / 4.0]).collect();
            let sections: Vec<[f32; 2]> = FAN.iter().map(|w| [half[0] * w, half[2]]).collect();
            n.parts.push(Part {
                name: "foot_cage".to_string(),
                kind: PartKind::FootCage,
                segment: last,
                center: [mid_x, half[2], tip - half[1]],
                axes: [lat, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
                size: half,
                tissue: Tissue::Pad,
                zone: "pad".to_string(),
                params: [toes as f32, 1.0, 0.0, 0.0],
                design: "paddle".to_string(),
                path,
                sections,
                profile: Vec::new(),
            });
            continue;
        }
        // A paw's cage is the furred body of the foot: it sits inside the toes and pads so
        // they still read, and fore and hind feet stay apart in the silhouette.
        let mut half = [(0.5 * (hi[0] - lo[0])).max(1e-3), (0.5 * (hi[1] - lo[1])).max(1e-3), (0.5 * top).max(2e-3)];
        let mid = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])];
        half = [0.82 * half[0], 0.72 * half[1], 0.8 * half[2]];
        if apart {
            // The ball of a foot whose toes stand apart: small, so the toes read on their own.
            half = [0.6 * half[0], 0.6 * half[1], 0.75 * half[2]];
        }
        if n.parts.iter().any(|p| p.name.starts_with(TOE_CAGE)) {
            // A lobed paw is round and high: its height at least 0.55 of its length.
            half[2] = half[2].max(PAW_HEIGHT * half[1]);
        }
        if plantigrade {
            // A plantigrade foot is a real foot: about 40 % as high as it is long, as high as the
            // ankle above it allows, so the leg chain meets it.
            let ankle = n.segments[last as usize].start[1];
            let room = (ankle - 0.004).max(2.0 * half[2]);
            half[2] = half[2].max(0.5 * (0.4 * 2.0 * half[1]).min(room));
        }
        lo[1] = mid[1] - half[1];
        hi[1] = mid[1] + half[1];
        const STATION: [(f32, f32); 5] = [(0.7, 0.9), (0.95, 1.0), (1.0, 1.0), (0.9, 0.85), (0.55, 0.55)];
        let path: Vec<[f32; 3]> = (0..5).map(|j| [mid[0], half[2], lo[1] + (hi[1] - lo[1]) * j as f32 / 4.0]).collect();
        let sections: Vec<[f32; 2]> = STATION.iter().map(|(w, h)| [half[0] * w, half[2] * h]).collect();
        n.parts.push(Part {
            name: "foot_cage".to_string(),
            kind: PartKind::FootCage,
            segment: last,
            center: [mid[0], half[2], mid[1]],
            axes: [lat, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
            size: half,
            tissue: Tissue::Soft,
            zone: "foot".to_string(),
            params: [toes as f32, 0.0, 0.0, if plantigrade { 1.0 } else { 0.0 }],
            design: "paw".to_string(),
            path,
            sections,
            profile: Vec::new(),
        });
    }
}

/// Final grounding of every supporting foot (the construction of `Supports`). Radius floors, mass
/// insets and the like are applied after the standing height was solved and can leave foot
/// geometry a few millimetres below the ground; whatever reaches below y = 0 (the end of the foot
/// bone, masses and parts) is lifted by exactly its deficit, so the lowest foot geometry rests on
/// the ground.
pub(crate) fn ground_feet(nodes: &mut [AnatomyNode]) {
    for n in nodes.iter_mut().filter(|n| n.kind == StructureKind::Limb && is_support(&n.role)) {
        if let Some(seg) = n.segments.last_mut() {
            let low = seg.end[1] - section_drop(seg, 1.0);
            if low < 0.0 {
                seg.end[1] -= low;
            }
        }
        for b in n.blobs.iter_mut().filter(|b| !b.subtract) {
            let low = ellipsoid_low(b.center, &b.axes, b.radii);
            if low < 0.0 {
                b.center[1] -= low;
            }
        }
        for p in &mut n.parts {
            let low = ellipsoid_low(p.center, &p.axes, p.size);
            if low < 0.0 {
                p.center[1] -= low;
            }
        }
    }
}

/// Scale an analytic part (claw, hoof dewclaw) by `[breadth, length, height]` about its root: the
/// end it grows from stays where it is.
pub(crate) fn scale_part(part: &mut Part, k: [f32; 3]) {
    let ax = v3(part.axes[1]);
    let root = v3(part.center) - ax * part.size[1];
    part.size = [part.size[0] * k[0], part.size[1] * k[1], part.size[2] * k[2]];
    part.center = (root + ax * part.size[1]).to_array();
}

/// Scale a foot cage by `[breadth, length, height]` about its centre line, standing on the ground.
pub(crate) fn scale_cage(part: &mut Part, k: [f32; 3]) {
    let c = v3(part.center);
    let ax = [v3(part.axes[0]), v3(part.axes[1]), v3(part.axes[2])];
    let low = c.y - part.size[2];
    part.size = [part.size[0] * k[0], part.size[1] * k[1], part.size[2] * k[2]];
    let c2 = Vec3::new(c.x, low + part.size[2], c.z);
    for q in &mut part.path {
        let o = v3(*q) - c;
        *q = (c2 + ax[0] * (o.dot(ax[0]) * k[0]) + ax[1] * (o.dot(ax[1]) * k[1]) + ax[2] * (o.dot(ax[2]) * k[2])).to_array();
    }
    for s in &mut part.sections {
        *s = [s[0] * k[0], s[1] * k[2]];
    }
    part.center = c2.to_array();
}

/// Which extremity module realizes the foot of limb node `n`.
/// A wing has none (an empty name).
pub(crate) fn extremity(n: &AnatomyNode) -> &'static str {
    if LimbForm::of(&n.role) == LimbForm::Wing {
        ""
    } else if LimbForm::of(&n.role) == LimbForm::Arm {
        "hand"
    } else if n.parts.iter().any(|p| p.kind == PartKind::FootCage && p.design == "hoof") {
        "hoof"
    } else {
        "paw"
    }
}

/// A structure-bound parameter of an extremity's parts beyond their dimensions: `(name, value, binding)`.
pub(crate) type Extra = (&'static str, f32, thrum_gen_design::Binding);

/// The extremity part, its detail parts (`(part name, kind)` of the node) and their relations,
/// declared for module `module` with schema `schema`, for every limb whose extremity it realizes.
/// `fields(node, part name)` gives the `Binding::Part` target of a part's three dimensions.
pub(crate) fn declare_extremities(
    cx: &DeclareCtx<'_>,
    module: &str,
    schema: &[ParamSpec],
    detail: &dyn Fn(&Part) -> bool,
    extra: &dyn Fn(&AnatomyNode) -> Vec<Extra>,
    extremity_field: &str,
) -> Declared {
    let mut out = Declared::default();
    for n in cx.graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb && extremity(n) == module) {
        let form = LimbForm::of(&n.role);
        let base = limb_part(&n.id);
        let Some(paw) = pid(&format!("{base}/paw")) else { continue };
        let dims = |part: &str| -> Vec<(&'static str, f32, Source, thrum_gen_design::Binding)> {
            let mut v: Vec<_> = ["breadth", "length", "height"].into_iter().map(|d| (d, 1.0, Source::Species, part_binding(&n.id, part, d))).collect();
            for (name, value, binding) in extra(n) {
                v.push((name, value, Source::Species, binding));
            }
            v
        };
        out.parts.push(declare_part(schema, paw.clone(), FormLevel::Secondary, RegionClass::Extremity, vec![n.id.clone()], false, dims(extremity_field)));
        if let Some(wrist) = pid(&format!("{base}/{}", joint_leaf(form, 2))) {
            out.relations.push(Relation::new(RelationKind::ContinuesFrom, paw.clone(), wrist));
        }
        if is_support(&n.role) {
            if let Some(trunk) = pid("body/trunk") {
                out.relations.push(Relation::new(RelationKind::Supports, paw.clone(), trunk));
            }
        }
        for p in n.parts.iter().filter(|p| detail(p)) {
            let leaf = p.name.strip_prefix("foot_cage.").unwrap_or(&p.name);
            let Some(id) = paw.child(leaf).ok() else { continue };
            out.parts.push(declare_part(schema, id.clone(), FormLevel::Tertiary, RegionClass::Extremity, vec![n.id.clone()], false, dims(&p.name)));
            out.relations.push(Relation::new(RelationKind::EmergesFrom { region: "toe".into() }, id, paw.clone()));
        }
    }
    out.relations.extend(mirror_relations(&out.parts));
    out
}

/// The realized geometry of an extremity part: a named part of the node, or the foot's own
/// masses (`masses`) for the extremity itself.
pub(crate) fn realize_extremity(part: &thrum_gen_design::Part, graph: &AnatomyGraph, whole: &dyn Fn(&Part) -> bool, masses: &[&str]) -> Option<PartGeom> {
    let i = node_index(graph, part.anatomy.first()?)?;
    let n = &graph.nodes[i];
    let leaf = part.id.leaf();
    let last = n.segments.len().saturating_sub(1) as u32;
    let foot: Vec<usize> = n.blobs.iter().enumerate().filter(|(_, b)| b.segment == last && !b.subtract).map(|(k, _)| k).collect();
    let pick: Vec<&Part> = if leaf == "paw" {
        n.parts.iter().filter(|p| whole(p)).collect()
    } else {
        n.parts.iter().filter(|p| p.name == leaf || p.name == format!("foot_cage.{leaf}")).collect()
    };
    if let Some(p) = pick.first() {
        let ax = v3(p.axes[1]);
        let c = v3(p.center);
        let mut g = PartGeom::of_blobs(graph, i, &|b| masses.contains(&b.name.as_str())).unwrap_or(PartGeom {
            root: c,
            tip: c,
            dir: ax,
            size: 0.0,
            node: Some(i),
            segments: Some(Vec::new()),
            blobs: Some(Vec::new()),
            sections: Vec::new(),
            head_form: false,
        });
        // The extremity starts at its top, where the limb meets it.
        g.root = if leaf == "paw" { Vec3::new(c.x, c.y + p.size[2], c.z) } else { c - ax * p.size[1] };
        g.tip = c + ax * p.size[1];
        g.dir = ax;
        g.size = p.size[0].max(p.size[2]);
        g.segments = Some(n.segments.len().checked_sub(1).into_iter().collect());
        g.blobs = Some(foot.clone());
        return Some(g);
    }
    // No part realizes it (a hand, or a foot without its cage): its masses, rooted at the first,
    // with every mass of the foot (fingers, toes) and its last bone as its volume.
    let mut g = PartGeom::of_blobs(graph, i, &|b| masses.contains(&b.name.as_str()))?;
    g.segments = Some(n.segments.len().checked_sub(1).into_iter().collect());
    g.blobs = Some(foot);
    Some(g)
}

/// Lowest point of a foot: its cages, masses and the end of its last bone.
pub(crate) fn foot_low(n: &AnatomyNode) -> f32 {
    let mut low = n.segments.last().map_or(f32::MAX, |s| s.end[1] - section_drop(s, 1.0));
    let last = n.segments.len().saturating_sub(1) as u32;
    for b in n.blobs.iter().filter(|b| b.segment == last && !b.subtract) {
        low = low.min(ellipsoid_low(b.center, &b.axes, b.radii));
    }
    for p in n.parts.iter().filter(|p| p.segment == last) {
        low = low.min(ellipsoid_low(p.center, &p.axes, p.size));
    }
    low
}

/// The `Supports` check of a module's extremities: the foot rests on the ground.
pub(crate) fn grounded(cx: &ValidateCtx<'_>, out: &mut Vec<Finding>) {
    for part in cx.parts().filter(|p| p.id.leaf() == "paw") {
        let Some(n) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)).map(|i| &cx.graph.nodes[i]) else { continue };
        if !is_support(&n.role) {
            continue;
        }
        let low = foot_low(n);
        let band = (-1.0e-4, 5.0e-3);
        if !(band.0..=band.1).contains(&low) {
            out.push(
                module_finding(&cx.module, "on_ground", &part.id, Category::Anatomy, format!("`{}` does not rest on the ground", part.id)).evidence(measured(
                    "lowest foot point (m)",
                    low,
                    band,
                )),
            );
        }
    }
}

// ------------------------------------------------------------------ module

/// A padded paw (or webbed paddle): sole and toe pads, toes, claws and the furred foot cage the
/// toes sit in, set on the ground.
pub(crate) struct Paw;
pub(crate) static MODULE: Paw = Paw;

impl ConstructionModule for Paw {
    fn id(&self) -> ModuleId {
        ModuleId::new("paw").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Extremity], structures: vec![StructureKind::Limb] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        extremity_schema()
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let extra = |n: &AnatomyNode| extremity_extras(cx, n);
        let detail = |p: &Part| p.kind == PartKind::Claw || (p.kind == PartKind::FootCage && p.name.starts_with(TOE_CAGE));
        declare_extremities(cx, "paw", &self.schema(), &detail, &extra, "foot_cage")
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        match stage {
            // Refines the limb piece: revised claw dimensions.
            Stage::Piece(st) => {
                let Some(piece) = st.out.as_mut() else { return Ok(Built::none()) };
                if piece.parts.iter().any(|p| p.kind == PartKind::FootCage && p.design == "hoof") || LimbForm::of(&st.structure.role) == LimbForm::Arm {
                    return Ok(Built::none());
                }
                for p in piece.parts.iter_mut().filter(|p| p.kind == PartKind::Claw || p.name.starts_with(TOE_CAGE)) {
                    if let Some(k) = dims_override(st.ctx.applied, st.node, &p.name) {
                        scale_part(p, [k[0], k[1], k[2]]);
                    }
                }
                Ok(Built::none())
            }
            Stage::Parts(st) => {
                match st.pass {
                    PartsPass::FootCages => {
                        add_foot_cages(st.nodes);
                        for n in st.nodes.iter_mut() {
                            let k = dims_override(st.applied, &n.id, "foot_cage");
                            let mut any = false;
                            for p in n.parts.iter_mut().filter(|p| p.kind == PartKind::FootCage && p.name == "foot_cage") {
                                if let Some(k) = k {
                                    scale_cage(p, [k[0], k[1], k[2]]);
                                }
                                any = true;
                            }
                            if any {
                                st.levels.tags.insert((n.structure.clone(), Item::Part("foot_cage".into())), FormLevel::Secondary);
                            }
                        }
                    }
                    PartsPass::Ground => ground_feet(st.nodes),
                    _ => {}
                }
                Ok(Built::none())
            }
            Stage::Form(_) => Ok(Built::none()),
        }
    }

    fn realize(&self, part: &thrum_gen_design::Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        realize_extremity(part, graph, &|p| p.name == "foot_cage", &["paw", "sole", "pad.main", "pad.sole"])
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

/// The schema every extremity module shares, so `SetModule` swaps a paw for a hoof keeping its
/// parameters: the extremity's (or detail part's) breadth, length and height, and the dewclaw.
pub(crate) fn extremity_schema() -> Vec<ParamSpec> {
    use Unit::*;
    vec![
        spec("breadth", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "breadth")),
        spec("length", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "length")),
        spec("height", Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "height")),
        spec("dewclaw", Fraction, (0.0, 1.0), 0.0, structure_binding("{node}", "dewclaw")),
        // The nail design: 0 pointed claws, 1 small blunt oval nails.
        spec("nail", Fraction, (0.0, 1.0), 0.0, structure_binding("{node}", "nail")),
    ]
}

/// The structure-bound parameters of a paw's or hoof's parts beyond their dimensions.
pub(crate) fn extremity_extras(cx: &DeclareCtx<'_>, n: &AnatomyNode) -> Vec<Extra> {
    let get = |name: &str| cx.params_of(&n.structure).map_or(0.0, |p| p.get(name)).clamp(0.0, 1.0);
    vec![("dewclaw", get("dewclaw"), structure_binding(&n.structure, "dewclaw")), ("nail", get("nail"), structure_binding(&n.structure, "nail"))]
}
