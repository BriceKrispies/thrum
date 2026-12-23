//! Limbs: three bones, the girdle and muscle masses that make them emerge from
//! under the trunk, and the extremity system (paws, hooves, paddles, hands).

use crate::form::*;
use crate::geom::*;
use crate::library::clump::{clump_count, clumps, tufts, ClumpRow};
use crate::library::paw::{foot, FootSpec};
use crate::library::{
    declare_part, form_binding, hand, haunch, hoof, joint_deformation, limb_part, measured, mirror_relations, module_finding, node_index, paw, pid,
    sections_distance, shoulder_transition, spec, structure_binding, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec, Item, PartGeom, Stage,
    ValidateCtx,
};
use crate::overrides::Applied;
use crate::piece::{ball, hinge, Ctx, Mass, ParentGeom, Piece};
use crate::spec::Params;
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, FormChain, Part, PartKind, Result, SectionShape, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, PartId, RegionClass, Relation, RelationKind, Source, Unit};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LimbForm {
    Front,
    Hind,
    Leg,
    Arm,
    /// A wing (role `flight.*`), built by the wing module: no foot, no girdle masses.
    Wing,
}

impl LimbForm {
    pub fn of(role: &str) -> LimbForm {
        if role.starts_with("locomotion.hind") {
            LimbForm::Hind
        } else if role.starts_with("locomotion.leg") {
            LimbForm::Leg
        } else if role.starts_with("locomotion.") {
            LimbForm::Front
        } else if crate::library::wing::is_wing(role) {
            LimbForm::Wing
        } else {
            LimbForm::Arm
        }
    }
}

pub(crate) fn is_support(role: &str) -> bool {
    thrum_gen_core::body_plan::is_weight_bearing(StructureKind::Limb, role)
}

/// A tail (or other non-limb structure) whose role starts `support.` rests on the ground and
/// carries weight with the feet: a kangaroo's tail.
pub(crate) fn is_resting_support(role: &str) -> bool {
    role.starts_with("support.")
}

/// Weights of the three extremity archetypes from `foot_form`
/// (`0` padded paw … `1` cloven hoof … `2` webbed paddle).
#[derive(Clone, Copy, Debug)]
pub(crate) struct FootForm {
    pub hoof: f32,
    pub paddle: f32,
}

impl FootForm {
    pub fn of(p: &Params, form: LimbForm) -> FootForm {
        let f = p.get("foot_form");
        let hoof = if matches!(form, LimbForm::Front | LimbForm::Hind) { clamp01(1.0 - (f - 1.0).abs()) } else { 0.0 };
        FootForm { hoof, paddle: clamp01(f - 1.0) }
    }
}

pub(crate) struct LimbLayout {
    pub(crate) form: LimbForm,
    /// Segment angles from straight down toward +Z, degrees.
    pub(crate) theta: [f32; 3],
    pub(crate) lens: [f32; 3],
    pub(crate) radii: [[f32; 2]; 4],
    /// Outward lean, radians.
    pub(crate) splay: f32,
    pub(crate) square: f32,
}

pub(crate) fn limb_layout(p: &Params, role: &str, ctx: &Ctx) -> LimbLayout {
    let form = LimbForm::of(role);
    let hoof = FootForm::of(p, form).hoof;
    let theta = match form {
        LimbForm::Front => [-28.0, -3.0, lerp(28.0, 14.0, hoof)],
        LimbForm::Hind => [30.0, -50.0, lerp(12.0, 6.0, hoof)],
        LimbForm::Leg => [12.0, -10.0, 80.0],
        LimbForm::Arm | LimbForm::Wing => [10.0, 35.0, 25.0],
    };
    // Species-set bone angles replace the role's own stance where they are given.
    let theta = {
        let mut t = theta;
        for (k, name) in ["upper_angle", "lower_angle", "foot_angle"].iter().enumerate() {
            let v = p.get(name);
            if p.has(name) && v.is_finite() {
                t[k] = v;
            }
        }
        t
    };
    // An upright stance stands the leg as a column, its foot under its root.
    let upright = p.get("upright").clamp(0.0, 1.0);
    let theta = if upright > 0.0 {
        let column = match form {
            LimbForm::Front => [-12.0, 4.0, 6.0],
            LimbForm::Hind => [15.0, -20.0, 6.0],
            _ => theta,
        };
        std::array::from_fn(|i| lerp(theta[i], column[i], upright))
    } else {
        theta
    };
    let girth = ctx.art.prop("limb_girth") * ctx.shape.girth();
    let stretch = ctx.shape.leg_length();
    let uw = p.get("upper_width") * girth;
    let lw = p.get("lower_width") * girth;
    let end = match form {
        LimbForm::Leg => [uw * 0.33, uw * 0.28],
        LimbForm::Arm | LimbForm::Wing => [uw * 0.27, uw * 0.23],
        // Slim cannons: half the forearm or gaskin or less.
        LimbForm::Front => [uw * 0.2, uw * 0.19],
        LimbForm::Hind => [uw * 0.17, uw * 0.16],
    };
    // Forearm / gaskin full at the top, narrowing to a carpus / hock 0.57 of it.
    let radii = [[uw * 0.5, uw * 0.56], [lw * 0.7, lw * 0.72], [lw * 0.4, lw * 0.41], end];
    let mut lens = [p.get("upper_length") * stretch, p.get("lower_length") * stretch, p.get("foot_length") * stretch];
    // A short, thick limb (a young one) keeps its carpus or hock off the ground: the foot bone is
    // at least as long as the joint is thick.
    if matches!(form, LimbForm::Front | LimbForm::Hind) {
        lens[2] = lens[2].max(1.45 * radii[2][0].max(radii[2][1]));
    }
    LimbLayout {
        form,
        theta,
        lens,
        radii,
        splay: p.get("splay").to_radians() * (1.0 - p.get("upright").clamp(0.0, 1.0)),
        square: (0.05 + 0.3 * ctx.shape.angular - 0.12 * ctx.shape.round + 0.1 * ctx.shape.heft).clamp(0.0, 0.5),
    }
}

/// Lean a sagittal vector outward (toward +X) by `s` radians.
pub(crate) fn splay_rot(v: Vec3, s: f32) -> Vec3 {
    let (sn, cs) = s.sin_cos();
    Vec3::new(v.x * cs - v.y * sn, v.x * sn + v.y * cs, v.z)
}

pub(crate) fn limb_dir(theta: f32) -> Vec3 {
    let t = theta.to_radians();
    Vec3::new(0.0, -t.cos(), t.sin())
}

pub(crate) fn limb_front(theta: f32) -> Vec3 {
    let t = theta.to_radians();
    Vec3::new(0.0, t.sin(), t.cos())
}

/// How far the lowest point of the last (round) cross-section lies below its centre.
pub(crate) fn foot_drop(l: &LimbLayout) -> f32 {
    let r = l.radii[3];
    let a = r[0] * l.splay.sin();
    let b = r[1] * l.theta[2].to_radians().sin() * l.splay.cos();
    (a * a + b * b).sqrt()
}

/// Root height at which this limb's foot rests on the ground.
pub(crate) fn limb_height(p: &Params, role: &str, ctx: &Ctx) -> f32 {
    let l = limb_layout(p, role, ctx);
    let mut h = 0.0;
    for i in 0..3 {
        h += l.lens[i] * l.theta[i].to_radians().cos() * l.splay.cos();
    }
    h + foot_drop(&l)
}

pub(crate) fn limb(p: &Params, role: &str, root: Vec3, pg: Option<&ParentGeom>, load: f32, ctx: &Ctx) -> Piece {
    let l = limb_layout(p, role, ctx);
    let s = l.splay;
    let dirs: Vec<Vec3> = l.theta.iter().map(|t| splay_rot(limb_dir(*t), s)).collect();
    let fronts: Vec<Vec3> = l.theta.iter().map(|t| splay_rot(limb_front(*t), s)).collect();
    let mut pts = vec![root];
    for i in 0..3 {
        pts.push(pts[i] + dirs[i] * l.lens[i]);
    }
    let r = l.radii;
    let (j0, j1, j2) = match l.form {
        LimbForm::Front => (ball("shoulder", [60.0, 20.0, 25.0]), hinge("elbow", -10.0, 150.0), hinge("wrist", -110.0, 100.0)),
        LimbForm::Hind => (ball("hip", [70.0, 25.0, 30.0]), hinge("knee", -150.0, 15.0), hinge("ankle", -15.0, 110.0)),
        LimbForm::Leg => (ball("hip", [80.0, 30.0, 35.0]), hinge("knee", -140.0, 5.0), hinge("ankle", -40.0, 40.0)),
        LimbForm::Arm | LimbForm::Wing => (ball("shoulder", [90.0, 60.0, 80.0]), hinge("elbow", -10.0, 140.0), hinge("wrist", -60.0, 60.0)),
    };
    let sq = SectionShape { square: l.square, ..SectionShape::default() };
    let thigh = SectionShape { square: l.square, dorsal: 1.05, ventral: 1.12, ..SectionShape::default() };
    let round = SectionShape::default();
    let mut piece = Piece::with_blend(ctx.soft(0.4 * r[0][0]));
    piece.seg_shaped("upper", pts[0], pts[1], fronts[0], r[0], r[1], j0, thigh, sq);
    piece.seg_shaped("lower", pts[1], pts[2], fronts[1], r[1], r[2], j1, sq, sq);
    piece.seg_shaped("foot", pts[2], pts[3], fronts[2], r[2], r[3], j2, sq, round);

    let knee_dir = normalize_or(dirs[0] - dirs[1], fronts[1]);
    piece.anchor("knee", pts[1] + knee_dir * r[1][1], knee_dir, 1);

    muscles(&mut piece, p, &l, &pts, &dirs, &fronts, pg, ctx);

    let fw = p.get("foot_width") * ctx.art.prop("foot") * ctx.shape.foot_breadth();
    let foot_spec = FootSpec {
        form: l.form,
        shape: FootForm::of(p, l.form),
        heel: pts[2],
        e: pts[3],
        dir: dirs[2],
        front: fronts[2],
        fw,
        breadth: fw * load,
        n: p.count("digits").clamp(2, 5),
        dewclaw: p.get("dewclaw"),
        claw: p.get("claw_length"),
        web: p.get("webbing"),
        nail: p.get("nail"),
        toe_lobes: p.get("toe_lobes"),
        hallux: p.get("hallux"),
        toes_apart: p.get("toes_apart"),
        r2: r[2],
        r3: r[3],
    };
    let contact = foot(&mut piece, &foot_spec, ctx);
    piece.anchor("foot", contact, if l.form == LimbForm::Arm { dirs[2] } else { Vec3::NEG_Y }, 2);

    // Landmarks at the joints.
    let (a, b) = match l.form {
        LimbForm::Front | LimbForm::Arm | LimbForm::Wing => ("shoulder", "elbow"),
        LimbForm::Hind | LimbForm::Leg => ("hip", "stifle"),
    };
    piece.landmark(a, pts[0], 0);
    piece.landmark(b, pts[1], 1);
    if matches!(l.form, LimbForm::Hind | LimbForm::Leg) {
        piece.landmark("hock", pts[2], 2);
    }
    piece.landmark("foot", contact, 2);

    // Long coats feather behind the elbow (forelimbs and arms) or the hock (hind limbs and legs).
    let feather = p.get("feather");
    if feather > 0.05 {
        let (k, at) = match l.form {
            LimbForm::Front | LimbForm::Arm | LimbForm::Wing => (1, pts[1].lerp(pts[2], 0.15)),
            LimbForm::Hind | LimbForm::Leg => (2, pts[2].lerp(pts[3], 0.1)),
        };
        let rr = r[k];
        let back = -fronts[k];
        let a = at + back * (0.75 * rr[1]);
        let b = a + dirs[k] * (0.6 * l.lens[k]);
        let first = piece.blobs.len();
        tufts(&mut piece, "feather", k, a, b, back, dirs[k], (0.5 + 1.0 * feather) * rr[1] * 2.0, rr[0] * 0.3, "limb_lower", ctx);
        // Feathering hangs clear of the ground: a tuft that reaches too low is shortened
        // (down to its own thickness), and left out only if even that is too low.
        let clear = (0.3 * pts[2].y).max(0.01);
        let mut kept = 0;
        let mut i = first;
        while i < piece.blobs.len() {
            let fits = |b: &thrum_gen_core::Blob| crate::geom::ellipsoid_low(b.center, &b.axes, b.radii) >= clear;
            let mut b = piece.blobs[i].clone();
            // Shortened from the free end: the end sunk in the leg stays where it is.
            let along = Vec3::from_array(b.axes[1]);
            let inner = Vec3::from_array(b.center) - along * b.radii[1];
            while !fits(&b) && b.radii[1] * 0.8 >= b.radii[0] {
                b.radii[1] *= 0.8;
                b.center = (inner + along * b.radii[1]).to_array();
            }
            if fits(&b) {
                piece.blobs[i] = b;
            }
            if !fits(&piece.blobs[i]) {
                piece.blobs.remove(i);
            } else {
                piece.blobs[i].name = format!("tuft.feather.{kept}");
                kept += 1;
                i += 1;
            }
        }
        // The same feathering as fur clumps: three to seven, hanging with the coat, clear of the ground.
        let count = clump_count((feather - 0.05) / 0.95);
        let roots: Vec<(Vec3, Vec3)> = (0..count).map(|i| (a.lerp(b, i as f32 / (count - 1) as f32), back)).collect();
        let site = if k == 1 { "elbow" } else { "hock" };
        let row = ClumpRow {
            site,
            design: site,
            zone: "limb_lower",
            segment: k,
            flow: dirs[k] * 0.8 + back * 0.3,
            len: (0.6 + 1.2 * feather) * rr[1] * 2.0,
            half: rr[0] * 0.5,
            clear,
        };
        clumps(&mut piece, &row, &roots);
    }
    piece
}

/// What the masses of a limb are placed from: its layout, joints, directions and the trunk
/// section it hangs from.
pub(crate) struct LimbFrame<'a> {
    pub(crate) l: &'a LimbLayout,
    pub(crate) pts: &'a [Vec3],
    pub(crate) dirs: &'a [Vec3],
    pub(crate) fronts: &'a [Vec3],
    /// Muscle development `0..1`.
    pub(crate) m: f32,
    /// The limb's outward axis.
    pub(crate) xo: Vec3,
    /// Points on the trunk the girdle reaches toward: up the body wall, and under it.
    pub(crate) top: Vec3,
    pub(crate) under: Vec3,
    /// The trunk's axis at the root.
    pub(crate) trunk_y: Vec3,
}

/// A muscle mass, sized and blended by the art direction's muscle rules.
pub(crate) fn muscle(ctx: &Ctx, name: &str, seg: usize, c: Vec3, radii: [f32; 3], axes: [Vec3; 3], zone: &'static str) -> Mass {
    let (ms, mb) = (ctx.art.muscle_size(), ctx.art.muscle_blend());
    let radii = [radii[0] * ms, radii[1], radii[2] * ms];
    Mass::new(name, seg, c, radii, axes).tissue(Tissue::Muscle, zone).blend(ctx.soft(0.6 * radii[0].min(radii[2])) * mb)
}

/// The named musculoskeletal masses of a limb, from its joints and the trunk section it hangs
/// from. The girdle masses (scapula and pectoral, haunch) and the joint masses (elbow, carpus,
/// hock) are made by their own modules, in this order.
#[allow(clippy::too_many_arguments)]
pub(crate) fn muscles(piece: &mut Piece, p: &Params, l: &LimbLayout, pts: &[Vec3], dirs: &[Vec3], fronts: &[Vec3], pg: Option<&ParentGeom>, ctx: &Ctx) {
    let m = p.get("muscle");
    let r = l.radii;
    let xo = splay_rot(Vec3::X, l.splay);
    let (d0, f0, len0) = (dirs[0], fronts[0], l.lens[0]);
    let (d1, f1, len1) = (dirs[1], fronts[1], l.lens[1]);
    let top = pg.map_or(pts[0] + Vec3::Y * (2.0 * r[0][1]), |g| g.surface(0.55 * g.left(), 0.83, 0.82));
    let under = pg.map_or(pts[0] - Vec3::Y * r[0][1], |g| g.surface(0.15 * g.left(), -1.0, 0.85));
    let trunk_y = pg.map_or(Vec3::Z, |g| g.y);
    let fr = LimbFrame { l, pts, dirs, fronts, m, xo, top, under, trunk_y };

    match l.form {
        LimbForm::Front | LimbForm::Arm | LimbForm::Wing => {
            piece.mass(shoulder_transition::scapula(&fr, ctx));
            // Triceps behind the upper arm.
            let c = pts[0].lerp(pts[1], 0.55) - f0 * (0.55 * r[0][1]) + xo * (0.2 * r[0][0]);
            let radii = [r[0][0] * (0.75 + 0.35 * m), len0 * (0.32 + 0.08 * m), r[0][1] * (0.6 + 0.35 * m)];
            piece.mass(muscle(ctx, "triceps", 0, c, radii, [xo, d0, f0], "limb_upper").bind_parent(0.3));
            piece.mass(shoulder_transition::pectoral(&fr, ctx));
            // Forearm muscles below the elbow.
            let c = pts[1].lerp(pts[2], 0.3) + f1 * (0.15 * r[1][1]) + xo * (0.15 * r[1][0]);
            let radii = [r[1][0] * (0.85 + 0.3 * m), len1 * 0.3, r[1][1] * (0.85 + 0.3 * m)];
            piece.mass(muscle(ctx, "forearm", 1, c, radii, [xo, d1, f1], "limb_lower").bind_self(0, 0.3));
            piece.mass(joint_deformation::elbow_mass(&fr, ctx));
            piece.mass(joint_deformation::carpus_mass(&fr, ctx));
        }
        LimbForm::Hind | LimbForm::Leg => {
            piece.mass(haunch::haunch_mass(&fr, ctx));
            // Thigh (quadriceps and biceps femoris) over the femur.
            let c = pts[0].lerp(pts[1], 0.45) + f0 * (0.2 * r[0][1]) + xo * (0.25 * r[0][0]);
            let radii = [r[0][0] * (1.05 + 0.45 * m), len0 * (0.5 + 0.1 * m), r[0][1] * (1.2 + 0.45 * m)];
            piece.mass(muscle(ctx, "thigh", 0, c, radii, [xo, d0, f0], "limb_upper").bind_parent(0.25));
            // Hamstrings behind the thigh, spanning the stifle.
            let c = pts[0].lerp(pts[1], 0.6) - f0 * (0.7 * r[0][1]);
            let radii = [r[0][0] * (0.7 + 0.3 * m), len0 * 0.38, r[0][1] * (0.55 + 0.3 * m)];
            piece.mass(muscle(ctx, "hamstring", 0, c, radii, [xo, d0, f0], "limb_upper").bind_self(1, 0.3));
            // Gaskin (calf) below the stifle.
            let c = pts[1].lerp(pts[2], 0.3) - f1 * (0.35 * r[1][1]);
            let radii = [r[1][0] * (0.8 + 0.35 * m), len1 * 0.3, r[1][1] * (0.8 + 0.35 * m)];
            piece.mass(muscle(ctx, "gaskin", 1, c, radii, [xo, d1, f1], "limb_lower").bind_self(0, 0.25));
            piece.mass(joint_deformation::hock_mass(&fr, ctx));
        }
    }
}

/// Limb region ids and station names by limb form, per bone.
pub(crate) fn limb_names(form: LimbForm) -> ([&'static str; 3], [&'static str; 3]) {
    match form {
        LimbForm::Front => (["shoulder", "elbow", "wrist"], ["upper_arm", "forearm", "cannon_front"]),
        LimbForm::Hind => (["hip", "knee", "hock"], ["thigh", "shank", "cannon_hind"]),
        LimbForm::Leg => (["hip", "knee", "ankle"], ["thigh", "shank", ""]),
        LimbForm::Arm | LimbForm::Wing => (["shoulder", "elbow", "wrist"], ["upper_arm", "forearm", ""]),
    }
}

/// The key profiles along a limb: the root inside the trunk, the girdle, the muscle of each bone,
/// a narrowing above each joint and a small bulge at it.
pub(crate) struct LimbKey {
    pub(crate) arc: f32,
    pub(crate) prof: Prof,
    /// Station index (0 root, 1 second joint, 2 third joint) when the key is a named joint.
    pub(crate) station: Option<usize>,
    pub(crate) above: bool,
    pub(crate) joint: bool,
}

/// Where a supporting limb's foot cages begin: their top, the footprint to land on and, for
/// hooves, the length of one hoof.
pub(crate) struct FootTarget {
    pub(crate) top: f32,
    pub(crate) x: (f32, f32),
    pub(crate) z: (f32, f32),
    pub(crate) hoof: Option<f32>,
}

pub(crate) fn foot_target(node: &AnatomyNode) -> Option<FootTarget> {
    // The toe lobes stand on the paw's cage; the leg comes down onto the cage itself.
    let cages: Vec<&Part> = node.parts.iter().filter(|p| p.kind == PartKind::FootCage && p.design != crate::library::paw::TOE_DESIGN).collect();
    if cages.is_empty() {
        return None;
    }
    let top = cages.iter().map(|p| p.center[1] + p.size[2]).fold(f32::MIN, f32::max);
    let (mut x0, mut x1, mut z0, mut z1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for p in &cages {
        x0 = x0.min(p.center[0] - p.size[0]);
        x1 = x1.max(p.center[0] + p.size[0]);
        z0 = z0.min(p.center[2] - p.size[1]);
        z1 = z1.max(p.center[2] + p.size[1]);
    }
    let hoof = cages.iter().find(|p| p.design == "hoof").map(|p| 2.0 * p.size[1]);
    if hoof.is_some() {
        // On the hoof pair: between the two walls, at the middle of their length.
        let n = cages.len() as f32;
        let cx = cages.iter().map(|p| p.center[0]).sum::<f32>() / n;
        let cz = cages.iter().map(|p| p.center[2]).sum::<f32>() / n;
        return Some(FootTarget { top, x: (cx, cx), z: (cz, cz), hoof });
    }
    let (w, l) = (x1 - x0, z1 - z0);
    Some(FootTarget { top, x: (x0 + 0.25 * w, x1 - 0.25 * w), z: (z0 + 0.1 * l, z0 + 0.55 * l), hoof })
}

/// The palm centre, the end of the fingers and the hand's width scale of an arm that ends in a hand.
pub(crate) fn hand_target(node: &AnatomyNode) -> Option<(Vec3, Vec3, f32)> {
    let palm = node.blobs.iter().find(|b| b.name == "palm")?;
    let fingers: Vec<Vec3> = node.blobs.iter().filter(|b| b.name.starts_with("finger.")).map(|b| v3(b.center)).collect();
    if fingers.is_empty() {
        return None;
    }
    let wh = palm.radii[0] / 0.55;
    let c = v3(palm.center);
    let f = fingers.iter().fold(Vec3::ZERO, |a, p| a + *p) / fingers.len() as f32;
    let along = normalize_or(f - c, Vec3::NEG_Y);
    Some((c, f + along * (0.12 * wh), wh))
}

/// With a primary-only level mask the chain keeps the bones' own sections at the root, the bone
/// ends and the tip: no girdle swell, muscle bellies, narrowing above joints or joint bulges.
pub(crate) fn limb_chain(node: &AnatomyNode, probe: &Probe, forms: &Forms, applied: &Applied) -> Option<FormChain> {
    let secondary = applied.mask.includes(FormLevel::Secondary);
    let form = LimbForm::of(&node.role);
    let quad = matches!(form, LimbForm::Front | LimbForm::Hind);
    let (stn, reg) = limb_names(form);
    // Quadrupeds run on to the end of the cannon; the others end at the wrist or ankle.
    let mut used = node.segments.len().min(if quad { 3 } else { 2 });
    if used == 0 {
        return None;
    }
    let segs = &node.segments[..used];
    let p0 = v3(segs[0].start);
    let len0 = (v3(segs[0].end) - p0).length();
    if len0 < 1e-5 {
        return None;
    }
    let d0 = (v3(segs[0].end) - p0) / len0;

    // The root: on the first bone's axis, carried up into the trunk until it is neither below its
    // floor nor above its back, then brought to at most 0.45 of the local half-width from the axis.
    let mut virt = p0 - d0 * (0.25 * len0);
    for k in 0..=12 {
        virt = p0 - d0 * (len0 * (0.25 + 0.45 * k as f32 / 12.0));
        let c = probe.cut(probe.project(virt));
        let v = (virt - c.center).dot(c.up);
        if v >= -0.4 * c.bottom && v <= 0.3 * c.top {
            break;
        }
    }
    let mut root = virt;
    for _ in 0..6 {
        let c = probe.cut(probe.project(root));
        let off = root - c.center;
        let (lat, v) = (off.dot(c.side), off.dot(c.up));
        let along = off - c.side * lat - c.up * v;
        root = c.center + along + c.side * lat.clamp(-0.45 * c.w, 0.45 * c.w) + c.up * v.clamp(-0.4 * c.bottom, 0.3 * c.top);
    }
    let joins_at = probe.project(root);
    let shift_root = root - virt;

    let mut pts = vec![virt, p0];
    pts.extend(segs.iter().map(|s| v3(s.end)));
    // The chain reaches its foot: it ends on the top of the foot cages (cut short where it runs
    // past that height, carried down to it where it stops above), and an arm runs on through the
    // palm to the end of the fingers.
    let support = crate::library::vertebrate_limb::is_support(&node.role);
    let foot = if support { foot_target(node) } else { None };
    let hand = if support { None } else { hand_target(node) };
    let mut last_frac = 1.0f32;
    let mut extension: Vec<Vec3> = Vec::new();
    if let Some(f) = &foot {
        let target = f.top - 0.003;
        let n = pts.len();
        let tip = pts[n - 1];
        if tip.y > target + 1e-4 {
            extension.push(Vec3::new(tip.x.clamp(f.x.0, f.x.1), target, tip.z.clamp(f.z.0, f.z.1)));
        } else if tip.y < target - 1e-4 {
            // The chain runs down into the foot: cut it where it crosses the cage top.
            if let Some(k) = (1..n - 1).find(|&k| pts[k].y > target && pts[k + 1].y <= target) {
                let (a, b) = (pts[k], pts[k + 1]);
                let t = (a.y - target) / (a.y - b.y).max(1e-9);
                let mut cut = a.lerp(b, t);
                if f.hoof.is_some() {
                    cut = Vec3::new(f.x.0, cut.y, f.z.0);
                }
                pts.truncate(k + 1);
                pts.push(cut);
                used = k;
                last_frac = t;
            }
        }
    }
    if let Some((palm, tip, _)) = &hand {
        extension.extend([*palm, *tip]);
    }
    pts.extend(extension.iter().copied());
    let path = Path::new(pts);
    let arc_at = |b: usize, s: f32| path.cum[b + 1] + s * (path.cum[b + 2] - path.cum[b + 1]);

    // Defaults per bone: round exponent, taper (front, back), plane.
    let bone_def = |b: usize| match b {
        0 => (2.4f32, 0.90f32, 0.85f32, 0.20f32),
        1 => (2.6, 0.85, 0.80, 0.35),
        _ => (2.4, 0.90, 0.90, 0.15),
    };
    let prof = |b: usize, s: f32, m: [f32; 3], joint: bool| {
        let d = dims(&segs[b], s * if b + 1 == used { last_frac } else { 1.0 });
        let (e, tt, tb, plane) = if joint { (2.2, 0.95, 0.95, 0.10) } else { bone_def(b) };
        let e = (e + 2.0 * (d[3] - 0.15)).clamp(1.2, 4.0);
        Prof { w: d[0] * m[0], top: d[1] * m[1], bottom: d[2] * m[2], rt: e, rb: e, tt, tb, plane }
    };
    let ctl = |b: usize| if reg[b].is_empty() { None } else { forms.get(reg[b]) };

    // The key sections at one level: with `secondary` off, only the bones' own sections at the
    // root, the bone ends and the tip.
    let build_keys = |secondary: bool| -> Vec<LimbKey> {
        // The root inside the trunk and the girdle swell where the limb leaves it (`EmergesFrom`),
        // sized by the girdle's module (shoulder transition, or the hip joint).
        let girdle = girdle_factor(form, &node.id, applied);
        let (root_m, girdle_m) = if secondary { (mul3([1.1; 3], girdle), mul3([1.12; 3], girdle)) } else { ([1.0; 3], [1.0; 3]) };
        let mut keys: Vec<LimbKey> = Vec::new();
        keys.push(LimbKey { arc: 0.0, prof: prof(0, 0.0, root_m, false).controlled(ctl(0)), station: Some(0), above: false, joint: false });
        keys.push(LimbKey { arc: arc_at(0, 0.0), prof: prof(0, 0.0, girdle_m, false).controlled(ctl(0)), station: None, above: false, joint: false });
        for (b, &region) in reg.iter().enumerate().take(used) {
            if path.cum[b + 2] - path.cum[b + 1] < 1e-5 {
                continue;
            }
            let last = b + 1 == used;
            let belly = at_of(forms, region).unwrap_or(0.3).clamp(0.12, 0.6);
            let bulge = if b == 0 { 1.12 } else { 1.06 };
            if secondary {
                keys.push(LimbKey {
                    arc: arc_at(b, belly),
                    prof: prof(b, belly, [bulge; 3], false).controlled(ctl(b)),
                    station: None,
                    above: false,
                    joint: false,
                });
            }
            // The end of the bone is a joint, except the end of a quadruped's cannon.
            let joint_end = !last || !quad;
            if secondary && joint_end {
                keys.push(LimbKey {
                    arc: arc_at(b, 0.88),
                    prof: prof(b, 0.88, [0.84, 0.9, 0.9], false).controlled(ctl(b)),
                    station: None,
                    above: true,
                    joint: false,
                });
            }
            let nb = b + 1;
            if !last {
                // The joint bulge is the joint's own module's (`joint_deformation`).
                let m = if secondary { mul3(joint_deformation::bulge(form, nb), joint_factor(form, nb, &node.id, applied)) } else { [1.0; 3] };
                keys.push(LimbKey {
                    arc: arc_at(b, 1.0),
                    prof: prof(nb, 0.0, m, secondary).controlled(ctl(nb)),
                    station: Some(nb),
                    above: false,
                    joint: secondary,
                });
            } else {
                // The chain ends here: at the wrist or ankle (a named joint) or at the end of the cannon.
                let station = (!quad && nb <= 2).then_some(nb);
                keys.push(LimbKey {
                    arc: arc_at(b, 1.0),
                    prof: prof(b, 1.0, [1.0; 3], station.is_some()).controlled(ctl(b)),
                    station,
                    above: false,
                    joint: station.is_some(),
                });
            }
        }
        // The tip is slimmer than the root; a narrowing above a joint is narrower than the joint.
        // A coat skirt (the `skirt` control of the last region) lets the bottom of the leg widen
        // again above the foot.
        let root_w = keys[0].prof.w;
        let skirt = ctl(used - 1).and_then(|c| c.get("skirt")).copied().filter(|v| v.is_finite()).map_or(0.0, |v| v.clamp(0.0, 1.0));
        if let Some(k) = keys.last_mut() {
            let cap = if skirt > 0.0 { 0.6 + 0.35 * skirt } else { 0.6 };
            k.prof.w = k.prof.w.min(cap * root_w).max(MIN_EXTENT);
        }
        for i in 1..keys.len() {
            if keys[i].joint && keys[i - 1].above {
                let cap = 0.92 * keys[i].prof.w;
                keys[i - 1].prof.w = keys[i - 1].prof.w.min(cap).max(MIN_EXTENT);
            }
        }

        // The foot: an ankle-shaped heel carried down to the cage, flaring to the hoof pair's width.
        if let Some(f) = &foot {
            let end = keys[keys.len() - 1].prof;
            if !extension.is_empty() {
                let mut heel = Prof { bottom: end.bottom * 1.2, rt: 2.2, rb: 2.2, ..end }.clamped();
                if skirt > 0.0 {
                    // The skirt flares out over the top of the paw.
                    heel.w *= 1.0 + 0.25 * skirt;
                    heel.top *= 1.0 + 0.15 * skirt;
                }
                keys.push(LimbKey { arc: path.total(), prof: heel, station: None, above: false, joint: false });
            }
            if let (Some(len), Some(k)) = (f.hoof, keys.last_mut()) {
                k.prof.w = k.prof.w.max(0.5 * len).min(0.9 * root_w);
            }
        }
        // The hand: a flattened palm, narrowing to the end of the fingers.
        if let Some((_, _, wh)) = &hand {
            let hand_prof = |w: f32, t: f32| Prof { w, top: t, bottom: t, rt: 2.4, rb: 2.4, tt: 0.9, tb: 0.9, plane: 0.2 }.clamped();
            keys.push(LimbKey { arc: path.cum[used + 2], prof: hand_prof(0.55 * wh, 0.32 * wh), station: None, above: false, joint: false });
            keys.push(LimbKey { arc: path.total(), prof: hand_prof(0.42 * wh, 0.2 * wh), station: None, above: false, joint: false });
        }
        keys
    };
    let keys = build_keys(secondary);
    // A primary chain is spaced as the full design is: the plain sections are thinner and would
    // otherwise be subdivided more finely than the chain they simplify.
    let full = (!secondary).then(|| build_keys(true));
    let spacing = full.as_ref().map(|k| Keys { items: k.iter().map(|k| (k.arc, k.prof)).collect(), base: None });
    let table = Keys { items: keys.iter().map(|k| (k.arc, k.prof)).collect(), base: None };
    let fade = path.cum[1].max(1e-6);
    let shift = |a: f32| shift_root * (1.0 - smooth(a / fade));
    let (arcs, sections) = lay_out(&path, &table, spacing.as_ref(), v3(segs[0].up), &shift);
    let mut stations = BTreeMap::new();
    for k in &keys {
        if let (Some(s), Some(i)) = (k.station, index_of(&arcs, k.arc)) {
            stations.insert(stn[s].to_string(), i);
        }
    }
    Some(FormChain { id: node.id.clone(), nodes: vec![node.id.clone()], sections, parent: Some("trunk".to_string()), joins_at, stations, continues: false })
}

fn mul3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

/// The design part leaf of joint `nb` (1 the middle joint, 2 the distal one) of a limb form.
pub(crate) fn joint_leaf(form: LimbForm, nb: usize) -> &'static str {
    match (form, nb) {
        (LimbForm::Front | LimbForm::Arm | LimbForm::Wing, 1) => "elbow",
        (LimbForm::Front | LimbForm::Arm | LimbForm::Wing, _) => "wrist",
        (LimbForm::Hind | LimbForm::Leg, 1) => "knee",
        (LimbForm::Hind | LimbForm::Leg, _) => "ankle",
    }
}

/// `[width, front, back]` factors of a joint's bulge from its `width` and `depth` overrides.
fn joint_factor(form: LimbForm, nb: usize, node: &str, applied: &Applied) -> [f32; 3] {
    let leaf = joint_leaf(form, nb);
    let w = applied.part(node, leaf, "width").map_or(1.0, |a| a.factor());
    let d = applied.part(node, leaf, "depth").map_or(1.0, |a| a.factor());
    [w, d, d]
}

/// Factors on the root and girdle sections of a limb: the shoulder transition's `girdle` size for
/// fore limbs and arms, the hip joint's `width` and `depth` for hind limbs and legs.
fn girdle_factor(form: LimbForm, node: &str, applied: &Applied) -> [f32; 3] {
    match form {
        LimbForm::Front | LimbForm::Arm | LimbForm::Wing => [applied.part(node, "girdle", "size").map_or(1.0, |a| a.factor()); 3],
        LimbForm::Hind | LimbForm::Leg => {
            let w = applied.part(node, "hip", "width").map_or(1.0, |a| a.factor());
            let d = applied.part(node, "hip", "depth").map_or(1.0, |a| a.factor());
            [w, d, d]
        }
    }
}

/// Structure parameters a limb parameter group scales.
pub(crate) fn param_group(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "length" => Some(&["upper_length", "lower_length", "foot_length"]),
        "girth" => Some(&["upper_width", "lower_width"]),
        _ => None,
    }
}

/// Form regions of a limb chain.
pub(crate) fn regions(node: &AnatomyNode) -> Vec<&'static str> {
    limb_names(LimbForm::of(&node.role)).1.into_iter().filter(|r| !r.is_empty()).collect()
}

/// The girdle part of a limb (`shoulder` for fore limbs and arms, `hip` for hind limbs and legs).
pub(crate) fn girdle_leaf(form: LimbForm) -> &'static str {
    match form {
        LimbForm::Front | LimbForm::Arm | LimbForm::Wing => "shoulder",
        LimbForm::Hind | LimbForm::Leg => "hip",
    }
}

/// The trunk part a limb emerges from.
pub(crate) fn trunk_part(form: LimbForm) -> &'static str {
    match form {
        LimbForm::Front | LimbForm::Arm | LimbForm::Wing => "body/trunk/ribcage",
        LimbForm::Hind | LimbForm::Leg => "body/trunk/pelvis",
    }
}

/// The level of a limb mass or part: major muscles primary; girdle, joint and paw masses
/// secondary; toes, pads, claws, feathering and fur tertiary.
fn limb_level(item: &Item) -> FormLevel {
    match item {
        Item::Blob(n) if ["triceps", "forearm", "thigh", "hamstring", "gaskin"].contains(&n.as_str()) => FormLevel::Primary,
        Item::Blob(n) if n == "palm" || n == "paw" || n == "coronet" || n == "sole" => FormLevel::Secondary,
        Item::Blob(n)
            if n.starts_with("toe.")
                || n.starts_with("pad.")
                || n.starts_with("finger.")
                || n.starts_with("tuft.")
                || n.starts_with("web.")
                || n == "dewclaw" =>
        {
            FormLevel::Tertiary
        }
        Item::Part(n) if n.starts_with("foot_cage.hoof") => FormLevel::Secondary,
        Item::Part(_) => FormLevel::Tertiary,
        _ => FormLevel::Secondary,
    }
}

// ------------------------------------------------------------------ module

/// A vertebrate limb: the bone chain (upper, lower, foot), its major muscles, the limb form chain
/// emerging from the trunk, and the extremity. The girdle masses, joints and extremity parts are
/// refined by their own modules (`shoulder_transition`, `haunch`, `joint_deformation`, `paw`,
/// `hoof`, `hand`) on the piece this module builds.
pub(crate) struct VertebrateLimb;
pub(crate) static MODULE: VertebrateLimb = VertebrateLimb;

/// The modules that refine a limb piece after it is built, in order.
fn refiners() -> [&'static dyn ConstructionModule; 6] {
    [&shoulder_transition::MODULE, &haunch::MODULE, &joint_deformation::MODULE, &paw::MODULE, &hoof::MODULE, &hand::MODULE]
}

impl ConstructionModule for VertebrateLimb {
    fn id(&self) -> ModuleId {
        ModuleId::new("vertebrate_limb").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Limb], structures: vec![StructureKind::Limb] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("length", Ratio, (0.2, 5.0), 1.0, structure_binding("{node}", "length")),
            spec("girth", Ratio, (0.2, 5.0), 1.0, structure_binding("{node}", "girth")),
            spec("depth", Ratio, (0.2, 5.0), 1.0, form_binding("{node}", "*", "depth")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in cx.nodes_of(self) {
            let form = LimbForm::of(&n.role);
            let base = limb_part(&n.id);
            let (Some(limb), Some(upper), Some(lower)) = (pid(&base), pid(&format!("{base}/upper")), pid(&format!("{base}/lower"))) else {
                continue;
            };
            let (s, c) = (n.structure.as_str(), n.id.as_str());
            let reg = limb_names(form).1;
            let mut add = |id: &PartId, values| {
                out.parts.push(declare_part(&schema, id.clone(), FormLevel::Primary, RegionClass::Limb, vec![n.id.clone()], false, values));
            };
            add(
                &limb,
                vec![
                    ("length", 1.0, Source::Archetype, structure_binding(s, "length")),
                    ("girth", 1.0, Source::Archetype, structure_binding(s, "girth")),
                    ("depth", 1.0, Source::Species, form_binding(c, "*", "depth")),
                ],
            );
            for (id, bone, region) in [(&upper, "upper_length", reg[0]), (&lower, "lower_length", reg[1])] {
                add(
                    id,
                    vec![
                        ("length", 1.0, Source::Archetype, structure_binding(s, bone)),
                        ("girth", 1.0, Source::Species, form_binding(c, region, "width")),
                        ("depth", 1.0, Source::Species, form_binding(c, region, "depth")),
                    ],
                );
            }
            let (girdle, joint) = (format!("{base}/{}", girdle_leaf(form)), format!("{base}/{}", joint_leaf(form, 1)));
            let rel = |kind: RelationKind, a: &PartId, b: &str| pid(b).map(|b| Relation::new(kind, a.clone(), b));
            let region = girdle_leaf(form).to_string();
            out.relations.extend(rel(RelationKind::EmergesFrom { region }, &limb, trunk_part(form)));
            out.relations.extend(rel(RelationKind::ContinuesFrom, &upper, &girdle));
            out.relations.extend(rel(RelationKind::ContinuesFrom, &lower, &joint));
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        match stage {
            Stage::Piece(st) => {
                let load = st.ctx.load.get(&st.structure.id).copied().unwrap_or(1.0);
                let piece = limb(st.params, &st.structure.role, Vec3::from_array(st.anchor.position), Some(st.pg), load, st.ctx);
                let mut built = Built::of_piece(&piece, &limb_level);
                st.out = Some(piece);
                for m in refiners() {
                    built.tags.extend(m.build(Stage::Piece(&mut *st))?.tags);
                }
                Ok(built)
            }
            Stage::Form(st) => {
                if let Some(probe) = st.probe {
                    st.out.extend(limb_chain(st.node, probe, st.forms, st.applied));
                }
                Ok(Built::none())
            }
            Stage::Parts(_) => Ok(Built::none()),
        }
    }

    fn realize(&self, part: &thrum_gen_design::Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let node = part.anatomy.first()?;
        let i = node_index(graph, node)?;
        match part.id.leaf() {
            "upper" => PartGeom::of_segment(graph, i, 0),
            "lower" => PartGeom::of_segment(graph, i, 1),
            _ => match graph.form.as_ref().and_then(|f| f.chains.iter().find(|c| &c.id == node)) {
                Some(c) => PartGeom::of_sections(&c.sections, Some(i)),
                None => PartGeom::of_node(graph, i),
            },
        }
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        let trunk = cx.graph.form.as_ref().and_then(|f| f.chains.iter().find(|c| c.id == "trunk"));
        let torso = cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Torso);
        for part in cx.parts().filter(|p| p.level == FormLevel::Primary && !p.id.as_str().contains('/')) {
            let Some(i) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)) else { continue };
            let n = &cx.graph.nodes[i];
            // The limb root lies inside its girdle: the first bone starts in the trunk's volume,
            // and the limb's form chain starts inside the trunk's sections.
            if let (Some(t), Some(s)) = (torso, n.segments.first()) {
                let d = crate::geom::volume_distance(&t.segments, &t.blobs, None, v3(s.start));
                if d > 0.0 {
                    out.push(
                        module_finding(&cx.module, "root_in_girdle", &part.id, Category::Anatomy, format!("`{}` starts outside the trunk", part.id))
                            .evidence(measured("root distance outside the trunk (m)", d, (f32::MIN, 0.0))),
                    );
                }
            }
            let chain = cx.graph.form.as_ref().and_then(|f| f.chains.iter().find(|c| c.id == n.id));
            if let (Some(c), Some(t)) = (chain, trunk) {
                if let Some(first) = c.sections.first() {
                    let d = sections_distance(&t.sections, v3(first.center));
                    if d > 0.0 {
                        out.push(
                            module_finding(
                                &cx.module,
                                "chain_root",
                                &part.id,
                                Category::Form,
                                format!("the form of `{}` starts outside the trunk form", part.id),
                            )
                            .evidence(measured("chain root outside the trunk sections (m)", d, (f32::MIN, 0.0))),
                        );
                    }
                }
            }
        }
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
