//! Anatomy resolution: turn a [`CreatureDef`] into a placed [`Blueprint`].
//!
//! Parts are placed relative to their parents, so an edit moves only what anatomically
//! depends on it: widening the torso moves leg attachments but leaves the face alone;
//! scaling the head carries ears, eyes and muzzle with it.
use thrum_core::blueprint::*;
use thrum_core::def::{CreatureDef, PartDef, PartKind};
use thrum_core::math::{two_bone_mid, Xf};
use thrum_core::skeleton::{BoneRole, ChainKind, JointLimit, Side};
use thrum_core::{Quat, Vec3};

struct B<'a> {
    def: &'a CreatureDef,
    bp: Blueprint,
}

impl<'a> B<'a> {
    fn part(&mut self, d: &PartDef, side: Side, frame: Xf, radii: Vec3, scale: f32, parent: Option<u16>, bone: u16) -> u16 {
        let material = d.material.clone().or_else(|| parent.map(|p| self.bp.parts[p as usize].material.clone())).unwrap_or_else(|| "body".to_string());
        self.bp.parts.push(PartInstance {
            name: format!("{}{}", d.id, side.suffix()),
            def_id: d.id.clone(),
            kind: d.kind,
            side,
            frame,
            radii,
            material,
            scale,
            parent,
            bone,
        });
        (self.bp.parts.len() - 1) as u16
    }
    #[allow(clippy::too_many_arguments)]
    fn bone(&mut self, name: String, parent: Option<u16>, head: Vec3, tail: Vec3, role: BoneRole, side: Side, limit: JointLimit, part: u16) -> u16 {
        self.bp.bones.push(BonePlan { name, parent, head, tail, role, side, limit, part });
        (self.bp.bones.len() - 1) as u16
    }
    fn cone(&mut self, part: u16, bone: u16, a: Vec3, b: Vec3, ra: f32, rb: f32, blend: f32, u0: f32, u1: f32) {
        self.bp.prims.push(Prim { part, bone, shape: Shape::RoundCone { a, b, ra, rb }, layer: Layer::Body, blend, u0, u1 });
    }
    #[allow(clippy::too_many_arguments)]
    fn ell(&mut self, part: u16, bone: u16, center: Vec3, rot: Quat, radii: Vec3, blend: f32, u0: f32, u1: f32) {
        self.bp.prims.push(Prim { part, bone, shape: Shape::Ellipsoid { center, rot, radii }, layer: Layer::Body, blend, u0, u1 });
    }
    fn issue(&mut self, severity: Severity, code: &str, part: &str, message: String) {
        self.bp.issues.push(Issue { severity, code: code.to_string(), part: part.to_string(), message });
    }
    fn children(&self, parent: &str, kind: PartKind) -> Vec<&'a PartDef> {
        self.def.morphology.parts.iter().filter(|p| p.kind == kind && p.parent.as_deref() == Some(parent)).collect()
    }
}

fn sides(d: &PartDef) -> &'static [Side] {
    if d.mirror {
        &[Side::Left, Side::Right]
    } else {
        &[Side::Center]
    }
}

/// Lateral sign for a part instance: mirrored parts use their side, unmirrored ones
/// sit on the centre line unless their own lateral parameter moves them.
fn lat(side: Side) -> f32 {
    match side {
        Side::Center => 1.0,
        s => s.sign(),
    }
}

/// Rotation whose local +Y maps to `y` and local +Z is as close to `z_hint` as possible.
fn basis(y: Vec3, z_hint: Vec3) -> Quat {
    let y = y.normalize_or(Vec3::Y);
    let mut x = y.cross(z_hint);
    if x.length_squared() < 1e-8 {
        x = y.cross(Vec3::X);
    }
    let x = x.normalize();
    let z = x.cross(y);
    Quat::from_mat3(&thrum_core::glam::Mat3::from_cols(x, y, z)).normalize()
}

/// Resolve the anatomy. Never fails: problems are reported in [`Blueprint::issues`],
/// and `Error` severity means the result must not replace a valid revision.
pub fn resolve(def: &CreatureDef) -> Blueprint {
    let mut b = B { def, bp: Blueprint::default() };
    let Some(torso) = def.morphology.parts.iter().find(|p| p.kind == PartKind::Torso) else {
        b.issue(Severity::Error, "torso.missing", "", "the creature has no torso".into());
        return b.bp;
    };
    let cell = def.morphology.cell_size;

    // ---- torso -------------------------------------------------------------
    let len = torso.get("length");
    let hw = torso.get("width") * 0.5;
    let hh = torso.get("height") * 0.5;
    let pitch = torso.get("pitch_deg").to_radians();
    let tb = torso.get("blend");
    let dir = Vec3::new(0.0, pitch.sin(), pitch.cos());
    let dorsal = Vec3::new(0.0, pitch.cos(), -pitch.sin());
    let trot = Quat::from_rotation_x(-pitch);
    let hip_c = -dir * len * 0.5;
    let chest_c = dir * len * 0.5;
    let (g_hip, g_belly, g_chest) = (torso.get("hip"), torso.get("belly"), torso.get("chest"));
    let girth = |u: f32| g_hip + (g_chest - g_hip) * u;

    let t_part = b.part(torso, Side::Center, Xf::new(Vec3::ZERO, trot), Vec3::new(hw, hh, len * 0.5 + hh * 0.6), 1.0, None, 0);
    let free = JointLimit::FREE;
    let root = b.bone("root".into(), None, Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, -0.95, 0.0), BoneRole::Root, Side::Center, free, t_part);
    let hips = b.bone("hips".into(), Some(root), hip_c, Vec3::ZERO, BoneRole::Hips, Side::Center, JointLimit::deg(35.0, 25.0), t_part);
    let spine = b.bone("spine".into(), Some(hips), Vec3::ZERO, chest_c, BoneRole::Spine, Side::Center, JointLimit::deg(25.0, 20.0), t_part);
    let chest = b.bone("chest".into(), Some(spine), chest_c, chest_c + dir * len * 0.3, BoneRole::Chest, Side::Center, JointLimit::deg(25.0, 20.0), t_part);
    b.bp.parts[t_part as usize].bone = spine;

    let zr = len * 0.34 + hh * 0.35;
    b.ell(t_part, hips, hip_c, trot, Vec3::new(hw * g_hip, hh * g_hip, zr), tb, 0.0, 0.3);
    b.ell(t_part, spine, -dorsal * torso.get("belly_sag") * hh, trot, Vec3::new(hw * g_belly, hh * g_belly, len * 0.42 + hh * 0.3), tb, 0.3, 0.7);
    b.ell(t_part, chest, chest_c, trot, Vec3::new(hw * g_chest, hh * g_chest, zr), tb, 0.7, 1.0);
    b.bp.attachments.push(AttachPlan { name: "body_center".into(), bone: spine, pos: Vec3::ZERO });

    // ---- legs --------------------------------------------------------------
    struct LegPlan<'d> {
        d: &'d PartDef,
        side: Side,
        attach: Vec3,
        parent_bone: u16,
    }
    let mut legs: Vec<LegPlan> = Vec::new();
    for d in b.children(&torso.id, PartKind::Leg) {
        for &side in sides(d) {
            let u = d.get("at_u");
            let s = if side == Side::Center { 0.0 } else { side.sign() };
            let attach = hip_c + dir * (u * len) + Vec3::X * (s * d.get("at_side") * hw * girth(u)) - dorsal * (d.get("at_drop") * hh * girth(u));
            legs.push(LegPlan { d, side, attach, parent_bone: if u < 0.5 { hips } else { chest } });
        }
    }
    let stance = torso.get("stance");
    let mut ground = f32::MIN;
    for l in &legs {
        let total = l.d.get("upper") + l.d.get("lower");
        ground = ground.max(l.attach.y - stance * total - l.d.get("paw") * 0.95);
    }
    if legs.is_empty() {
        ground = -hh * g_belly.max(g_hip).max(g_chest) - torso.get("belly_sag") * hh;
        b.issue(Severity::Warning, "legs.none", &torso.id, "no legs: the body rests on the ground".into());
    }
    let mut contacts: Vec<Vec3> = Vec::new();
    for l in &legs {
        let d = l.d;
        let (l1, l2) = (d.get("upper"), d.get("lower"));
        let total = l1 + l2;
        let paw = d.get("paw");
        let foot = d.get("foot");
        let th = d.get("thickness");
        let taper = d.get("taper");
        let blend = d.get("blend");
        let s = if l.side == Side::Center { 0.0 } else { l.side.sign() };
        let name = format!("{}{}", d.id, l.side.suffix());
        let contact = Vec3::new(l.attach.x + s * d.get("stance_side") * hw, ground, l.attach.z + d.get("stance_fore") * total);
        let ankle = Vec3::new(contact.x, ground + paw * 0.95, contact.z - foot * 0.25);
        let bend = if d.get("knee") >= 0.0 { 1.0 } else { -1.0 };
        let pole = Vec3::new(s * 0.12, 0.0, bend);
        let (knee, reachable) = two_bone_mid(l.attach, ankle, l1, l2, pole);
        if !reachable {
            b.issue(Severity::Error, "leg.unreachable", &name, format!("leg of length {total:.3} m cannot reach the ground from its attachment"));
        }
        let ext = (ankle - l.attach).length() / total;
        if ext < 0.45 {
            b.issue(Severity::Warning, "leg.overbent", &name, format!("leg is folded to {:.0}% of its length at rest", ext * 100.0));
        }
        if th * taper < cell * 1.3 {
            b.issue(Severity::Error, "part.too_thin", &name, format!("ankle radius {:.4} m is too thin for the {:.4} m mesh cell", th * taper, cell));
        }
        let frame = Xf::new((l.attach + ankle) * 0.5, Quat::IDENTITY);
        let part = b.part(d, l.side, frame, Vec3::new(th, total * 0.5, th), 1.0, Some(t_part), 0);
        let upper = b.bone(format!("{name}.upper"), Some(l.parent_bone), l.attach, knee, BoneRole::UpperLeg, l.side, JointLimit::deg(85.0, 25.0), part);
        let lower = b.bone(format!("{name}.lower"), Some(upper), knee, ankle, BoneRole::LowerLeg, l.side, JointLimit::deg(140.0, 8.0), part);
        let toe = Vec3::new(ankle.x, ground + paw * 0.62, ankle.z + foot);
        let footb = b.bone(format!("{name}.foot"), Some(lower), ankle, toe, BoneRole::Foot, l.side, JointLimit::deg(70.0, 20.0), part);
        b.bp.parts[part as usize].bone = upper;
        let mid_r = th * (1.0 + (taper - 1.0) * 0.55);
        // A limb reads as a limb when it has a muscular root, a slimmer shank and a
        // distinct, flat foot; the lower leg blends less so the joints stay legible.
        let muscle = d.get("muscle");
        let knee_r = th * (0.62 + 0.2 * taper);
        let _ = mid_r;
        b.ell(
            part,
            upper,
            l.attach + (knee - l.attach) * 0.2,
            Quat::IDENTITY,
            Vec3::new(th * (1.05 + 0.5 * muscle), th * (1.3 + 0.7 * muscle), th * (1.25 + 0.9 * muscle)),
            blend * 1.4,
            0.0,
            0.1,
        );
        b.cone(part, upper, l.attach, knee, th * (0.95 + 0.25 * muscle), knee_r, blend, 0.0, 0.5);
        b.cone(part, lower, knee, ankle, knee_r, th * taper, blend * 0.55, 0.5, 0.85);
        let paw_c = Vec3::new(ankle.x, ground + paw * 0.6, ankle.z + foot * 0.42);
        b.ell(part, footb, paw_c, Quat::IDENTITY, Vec3::new(paw * 0.92, paw * 0.62, foot * 0.55 + paw * 0.35), blend * 0.45, 0.85, 1.0);
        let toes = d.get("toes");
        if toes > 0.02 {
            for i in -1..=1 {
                let c = toe + Vec3::new(i as f32 * paw * 0.52, -paw * 0.2, paw * (0.34 - 0.12 * (i as f32).abs()));
                let r = paw * (0.3 + 0.12 * toes);
                b.cone(part, footb, c, c, r, r, paw * 0.18, 1.0, 1.0);
            }
        }
        let nails = d.get("nails");
        if nails > 0.02 {
            for i in -1..=1 {
                let c = toe + Vec3::new(i as f32 * paw * 0.52, -paw * 0.3, paw * (0.62 - 0.14 * (i as f32).abs()));
                b.bp.gloss.push(GlossPlan {
                    part,
                    bone: footb,
                    center: c,
                    rot: Quat::IDENTITY,
                    radii: Vec3::new(paw * 0.16, paw * 0.2, paw * 0.22) * (0.5 + 0.7 * nails),
                });
            }
        }
        b.bp.chains.push(ChainPlan {
            id: name.clone(),
            kind: ChainKind::Leg,
            side: l.side,
            bones: vec![upper, lower, footb],
            contact,
            end_radius: ankle.y - ground,
            bend,
        });
        contacts.push(contact);
    }

    // ---- arms --------------------------------------------------------------
    for d in b.children(&torso.id, PartKind::Arm) {
        for &side in sides(d) {
            let u = d.get("at_u");
            let s = if side == Side::Center { 0.0 } else { side.sign() };
            let attach = hip_c + dir * (u * len) + Vec3::X * (s * d.get("at_side") * hw * girth(u)) - dorsal * (d.get("at_drop") * hh * girth(u));
            let name = format!("{}{}", d.id, side.suffix());
            let (l1, l2) = (d.get("upper"), d.get("lower"));
            let th = d.get("thickness");
            let taper = d.get("taper");
            let blend = d.get("blend");
            let hang = d.get("hang_deg").to_radians();
            let fore = d.get("fore_deg").to_radians();
            let d1 = Vec3::new(s * hang.sin(), -hang.cos() * fore.cos(), fore.sin() * hang.cos()).normalize();
            let elbow = attach + d1 * l1;
            let bend = Quat::from_axis_angle(Vec3::X, -d.get("elbow_deg").to_radians());
            let d2 = (bend * d1).normalize();
            let wrist = elbow + d2 * l2;
            let hand = d.get("hand");
            let tip = wrist + d2 * hand * 1.2;
            let parent_bone = if u < 0.5 { hips } else { chest };
            let part = b.part(d, side, Xf::new((attach + wrist) * 0.5, Quat::IDENTITY), Vec3::new(th, (l1 + l2) * 0.5, th), 1.0, Some(t_part), 0);
            let ub = b.bone(format!("{name}.upper"), Some(parent_bone), attach, elbow, BoneRole::UpperArm, side, JointLimit::deg(110.0, 60.0), part);
            let lb = b.bone(format!("{name}.lower"), Some(ub), elbow, wrist, BoneRole::LowerArm, side, JointLimit::deg(130.0, 30.0), part);
            let hb = b.bone(format!("{name}.hand"), Some(lb), wrist, tip, BoneRole::Hand, side, JointLimit::deg(60.0, 30.0), part);
            b.bp.parts[part as usize].bone = ub;
            let mid_r = th * (1.0 + (taper - 1.0) * 0.5);
            b.cone(part, ub, attach, elbow, th, mid_r, blend, 0.0, 0.45);
            b.cone(part, lb, elbow, wrist, mid_r, th * taper, blend, 0.45, 0.85);
            b.cone(part, hb, wrist + d2 * hand * 0.35, wrist + d2 * hand * 0.75, hand, hand * 0.85, blend * 0.7, 0.85, 1.0);
            if th * taper < cell * 1.3 {
                b.issue(Severity::Error, "part.too_thin", &name, format!("wrist radius {:.4} m is too thin for the mesh cell", th * taper));
            }
            b.bp.chains.push(ChainPlan { id: name, kind: ChainKind::Arm, side, bones: vec![ub, lb, hb], contact: tip, end_radius: hand, bend: 1.0 });
        }
    }

    // ---- tail --------------------------------------------------------------
    for d in b.children(&torso.id, PartKind::Tail) {
        let n = 4;
        let length = d.get("length");
        let (r0, r1) = (d.get("base"), d.get("tip"));
        let blend = d.get("blend");
        let lift = d.get("lift_deg").to_radians();
        let curl = d.get("curl_deg").to_radians() / n as f32;
        let base = hip_c - dir * (zr * 0.72) - dorsal * (d.get("at_drop") * hh * g_hip);
        let mut seg_dir = Vec3::new(0.0, lift.sin(), -lift.cos());
        let part = b.part(d, Side::Center, Xf::new(base, Quat::IDENTITY), Vec3::new(r0, length * 0.5, r0), 1.0, Some(t_part), 0);
        let mut prev_bone = hips;
        let mut p0 = base;
        let mut bones = Vec::new();
        for i in 0..n {
            let p1 = p0 + seg_dir * (length / n as f32);
            let (u0, u1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
            let bone = b.bone(format!("{}.{}", d.id, i), Some(prev_bone), p0, p1, BoneRole::Tail, Side::Center, JointLimit::deg(50.0, 25.0), part);
            b.cone(part, bone, p0, p1, r0 + (r1 - r0) * u0, r0 + (r1 - r0) * u1, blend, u0, u1);
            bones.push(bone);
            prev_bone = bone;
            p0 = p1;
            // Positive curl bends the tail further up and over the back.
            seg_dir = Quat::from_axis_angle(Vec3::X, curl) * seg_dir;
        }
        let tuft = d.get("tuft");
        if tuft > 0.001 {
            b.ell(part, prev_bone, p0, Quat::IDENTITY, Vec3::splat(tuft), blend.min(tuft), 1.0, 1.0);
        }
        if r1 < cell * 1.3 {
            b.issue(Severity::Error, "part.too_thin", &d.id, format!("tail tip radius {r1:.4} m is too thin for the mesh cell"));
        }
        b.bp.parts[part as usize].bone = bones[0];
        b.bp.attachments.push(AttachPlan { name: format!("{}_tip", d.id), bone: prev_bone, pos: p0 });
        b.bp.chains.push(ChainPlan { id: d.id.clone(), kind: ChainKind::Tail, side: Side::Center, bones, contact: p0, end_radius: r1, bend: 0.0 });
    }

    // ---- torso tufts ---------------------------------------------------------
    tufts(&mut b, torso, t_part, |n| {
        if n.z < -0.33 {
            hips
        } else if n.z > 0.33 {
            chest
        } else {
            spine
        }
    });

    // ---- neck and head -----------------------------------------------------
    let neck_def = b.children(&torso.id, PartKind::Neck).into_iter().next();
    let (fore, rise, npitch, nlen, nrad, ntaper, nblend) = match neck_def {
        Some(n) => (n.get("fore"), n.get("rise"), n.get("pitch_deg").to_radians(), n.get("length"), n.get("radius"), n.get("taper"), n.get("blend")),
        None => (0.55, 0.35, pitch.max(0.6), 0.0, hw * 0.6, 1.0, 0.04),
    };
    let n0 = chest_c + dir * (zr * 0.8 * fore) + dorsal * (rise * hh * g_chest);
    let nd = Vec3::new(0.0, npitch.sin(), npitch.cos());
    let n1 = n0 + nd * nlen;
    let mut head_parent_bone = chest;
    let mut head_parent_part = t_part;
    if let Some(n) = neck_def {
        let part = b.part(n, Side::Center, Xf::new((n0 + n1) * 0.5, basis(nd, Vec3::Z)), Vec3::new(nrad, nlen * 0.5 + nrad, nrad), 1.0, Some(t_part), 0);
        let nb = b.bone(n.id.clone(), Some(chest), n0, n1 + nd * 0.001, BoneRole::Neck, Side::Center, JointLimit::deg(45.0, 35.0), part);
        b.bp.parts[part as usize].bone = nb;
        b.cone(part, nb, n0 - nd * nrad * 0.4, n1, nrad, nrad * ntaper, nblend, 0.0, 1.0);
        head_parent_bone = nb;
        head_parent_part = part;
    }
    let head_parent_id = neck_def.map(|n| n.id.as_str()).unwrap_or(torso.id.as_str());
    let head_def = b.children(head_parent_id, PartKind::Head).into_iter().next();
    if let Some(h) = head_def {
        head(&mut b, h, n1, nd, head_parent_bone, head_parent_part, cell);
    } else {
        b.issue(Severity::Warning, "head.missing", "", "the creature has no head".into());
    }

    // ---- ground and balance ------------------------------------------------
    let shift = Vec3::new(0.0, -ground, 0.0);
    for p in &mut b.bp.parts {
        p.frame.t += shift;
    }
    for bone in &mut b.bp.bones {
        bone.head += shift;
        bone.tail += shift;
    }
    b.bp.bones[root as usize].head = Vec3::ZERO;
    b.bp.bones[root as usize].tail = Vec3::new(0.0, 0.05, 0.0);
    for p in &mut b.bp.prims {
        match &mut p.shape {
            Shape::RoundCone { a, b, .. } => {
                *a += shift;
                *b += shift;
            }
            Shape::Ellipsoid { center, .. } => *center += shift,
        }
    }
    for c in &mut b.bp.chains {
        c.contact += shift;
    }
    for e in &mut b.bp.eyes {
        e.center += shift;
    }
    for g in &mut b.bp.gloss {
        g.center += shift;
    }
    for a in &mut b.bp.attachments {
        a.pos += shift;
    }

    if contacts.len() >= 2 {
        // Volume-weighted centre of the body masses against the support area.
        let (mut com, mut vol) = (Vec3::ZERO, 0.0f32);
        for p in &b.bp.prims {
            let (c, v) = match p.shape {
                Shape::RoundCone { a, b, ra, rb } => ((a + b) * 0.5, ((a - b).length() + ra + rb) * (ra + rb) * (ra + rb) * 0.8),
                Shape::Ellipsoid { center, radii, .. } => (center, 4.19 * radii.x * radii.y * radii.z),
            };
            com += c * v;
            vol += v;
        }
        com /= vol.max(1e-9);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for c in &contacts {
            lo = lo.min(*c);
            hi = hi.max(*c);
        }
        let margin = 0.35 * hw + 0.02;
        if com.z > hi.z + margin || com.z < lo.z - margin {
            b.issue(
                Severity::Warning,
                "balance.com_outside_support",
                &torso.id,
                format!("centre of mass z={:.3} lies outside the foot support range [{:.3}, {:.3}]", com.z, lo.z, hi.z),
            );
        }
        b.bp.attachments.push(AttachPlan { name: "com".into(), bone: spine, pos: com + shift });
    }
    b.bp
}

fn tufts(b: &mut B, parent: &PartDef, parent_part: u16, bone_for: impl Fn(Vec3) -> u16) {
    let pf = b.bp.parts[parent_part as usize].clone();
    for d in b.children(&parent.id, PartKind::Tuft) {
        for &side in sides(d) {
            let n = Vec3::new(lat(side) * d.get("at_x"), d.get("at_y"), d.get("at_z"));
            let center = pf.point(n);
            let radii = Vec3::new(d.get("rx"), d.get("ry"), d.get("rz")) * pf.scale;
            let bone = bone_for(n);
            let part = b.part(d, side, Xf::new(center, pf.frame.r), radii, pf.scale, Some(parent_part), bone);
            b.ell(part, bone, center, pf.frame.r, radii, d.get("blend"), 0.0, 1.0);
        }
    }
}

fn head(b: &mut B, h: &PartDef, n1: Vec3, nd: Vec3, parent_bone: u16, parent_part: u16, cell: f32) {
    let s = h.get("scale");
    let size = h.get("size") * s;
    let radii = Vec3::new(size * h.get("width"), size * h.get("height"), size * h.get("depth"));
    let rot = Quat::from_rotation_x(-h.get("tilt_deg").to_radians());
    let center = n1 + nd * (size * 0.55);
    let (fx, fy, fz) = (rot * Vec3::X, rot * Vec3::Y, rot * Vec3::Z);
    let blend = h.get("blend") * s;
    let part = b.part(h, Side::Center, Xf::new(center, rot), radii, s, Some(parent_part), 0);
    let hb = b.bone(h.id.clone(), Some(parent_bone), n1, n1 + fy * size * 1.2, BoneRole::Head, Side::Center, JointLimit::deg(60.0, 55.0), part);
    b.bp.parts[part as usize].bone = hb;
    b.ell(part, hb, center, rot, radii, blend, 0.0, 1.0);
    let cheek = h.get("cheek");
    if cheek > 0.01 {
        for sx in [-1.0f32, 1.0] {
            let c = center + fx * (sx * radii.x * 0.5) - fy * (radii.y * 0.38) + fz * (radii.z * 0.22);
            b.ell(part, hb, c, rot, Vec3::splat(size * (0.34 + 0.34 * cheek)), blend, 0.0, 1.0);
        }
    }
    let brow = h.get("brow");
    if brow > 0.01 {
        let c = center + fy * (radii.y * 0.42) + fz * (radii.z * 0.48);
        b.ell(part, hb, c, rot, Vec3::new(radii.x * 0.72, radii.y * (0.2 + 0.3 * brow), radii.z * 0.42), blend, 0.0, 1.0);
    }
    b.bp.attachments.push(AttachPlan { name: "head_center".into(), bone: hb, pos: center });
    b.bp.attachments.push(AttachPlan { name: "crown".into(), bone: hb, pos: center + fy * radii.y });
    let mut nose_tip = center + fz * radii.z;

    // Muzzle and jaw.
    if let Some(sn) = b.children(&h.id, PartKind::Snout).into_iter().next() {
        let sw = radii.x * sn.get("width");
        let sh = radii.y * sn.get("height");
        let taper = sn.get("taper");
        let sblend = sn.get("blend") * s;
        let s0 = center - fy * (sn.get("drop") * radii.y) + fz * (radii.z * 0.4);
        let lm = radii.z * 0.6 + sn.get("length") * s;
        let s1 = s0 + fz * lm;
        let sp = b.part(sn, Side::Center, Xf::new((s0 + s1) * 0.5, rot), Vec3::new(sw, sh, lm * 0.5), s, Some(part), hb);
        b.ell(sp, hb, s0.lerp(s1, 0.4), rot, Vec3::new(sw, sh, lm * 0.5), sblend, 0.0, 0.6);
        b.ell(sp, hb, s0.lerp(s1, 0.76), rot, Vec3::new(sw * taper * 0.82, sh * taper * 0.86, lm * 0.28), sblend, 0.6, 1.0);
        nose_tip = s0.lerp(s1, 1.03);
        let nose = sn.get("nose") * s;
        if nose > 0.0005 {
            b.bp.gloss.push(GlossPlan {
                part: sp,
                bone: hb,
                center: s0.lerp(s1, 1.0) + fy * (sh * taper * 0.42),
                rot,
                radii: Vec3::new(nose * 1.3, nose * 0.9, nose * 0.85),
            });
        }
        if let Some(j) = b.children(&sn.id, PartKind::Jaw).into_iter().next() {
            let jl = j.get("length");
            let hinge = center - fy * (radii.y * 0.5) + fz * (radii.z * 0.1);
            let jc = s0.lerp(s1, 0.42 * jl) - fy * (sh * j.get("drop"));
            let jr = Vec3::new(sw * j.get("width"), sh * j.get("depth"), lm * 0.5 * jl);
            let jtip = jc + fz * jr.z;
            let jp = b.part(j, Side::Center, Xf::new(jc, rot), jr, s, Some(sp), 0);
            let jb = b.bone(j.id.clone(), Some(hb), hinge, jtip, BoneRole::Jaw, Side::Center, JointLimit::deg(35.0, 5.0), jp);
            b.bp.parts[jp as usize].bone = jb;
            b.ell(jp, jb, jc, rot, jr, j.get("blend") * s, 0.0, 1.0);
        }
    }
    b.bp.attachments.push(AttachPlan { name: "nose_tip".into(), bone: hb, pos: nose_tip });

    // Eyes.
    for e in b.children(&h.id, PartKind::Eye) {
        let r = e.get("size") * s;
        let mut centers = Vec::new();
        for &side in sides(e) {
            let sx = if side == Side::Center { 0.0 } else { side.sign() };
            let x = sx * e.get("spacing");
            let y = e.get("height");
            let z = (1.0 - x * x - y * y).max(0.04).sqrt();
            let surf = center + rot * (Vec3::new(x, y, z) * radii);
            let n = (rot * Vec3::new(x / radii.x, y / radii.y, z / radii.z)).normalize();
            let c = surf + n * r * (e.get("bulge") - 0.82);
            let forward = (n * 0.45 + fz).normalize();
            let ep = b.part(e, side, Xf::new(c, rot), Vec3::splat(r), s, Some(part), hb);
            b.bp.eyes.push(EyePlan {
                name: format!("{}{}", e.id, side.suffix()),
                part: ep,
                bone: hb,
                side,
                center: c,
                forward,
                up: fy,
                radius: r,
                iris: e.get("iris"),
                pupil: e.get("pupil"),
                lid: e.get("lid"),
            });
            centers.push(c);
        }
        let min_r = radii.min_element();
        if r > min_r * 0.75 {
            b.issue(Severity::Error, "eye.too_large", &e.id, format!("eye radius {r:.3} m exceeds 75% of the skull radius {min_r:.3} m"));
        } else if r > min_r * 0.55 {
            b.issue(Severity::Warning, "eye.large", &e.id, "eyes are more than half the skull radius".into());
        }
        if centers.len() == 2 && (centers[0] - centers[1]).length() < r * 1.7 {
            b.issue(Severity::Warning, "eye.overlap", &e.id, "the eyes overlap each other".into());
        }
    }

    // Ears.
    for d in b.children(&h.id, PartKind::Ear) {
        for &side in sides(d) {
            let sx = lat(side);
            let mut v = Vec3::new(sx * d.get("side"), d.get("up"), -d.get("back"));
            if v.length() > 0.92 {
                v = v.normalize() * 0.92;
            }
            let base = center + rot * (v * radii);
            let splay = d.get("splay_deg").to_radians();
            let back = d.get("back_deg").to_radians();
            let e = rot * Vec3::new(sx * splay.sin() * back.cos(), splay.cos() * back.cos(), -back.sin());
            let length = d.get("length") * s;
            let width = d.get("width") * s * 0.5;
            let thick = d.get("thickness") * s;
            let face = (fz * 0.85 + fx * (sx * 0.5)).normalize();
            let er = basis(e, face);
            let name = format!("{}{}", d.id, side.suffix());
            let ep = b.part(d, side, Xf::new(base + e * length * 0.5, er), Vec3::new(width, length * 0.5, thick), s, Some(part), 0);
            let mid = base + e * length * 0.5;
            let tip = base + e * length;
            let b0 = b.bone(format!("{name}.0"), Some(hb), base, mid, BoneRole::Ear, side, JointLimit::deg(50.0, 40.0), ep);
            let b1 = b.bone(format!("{name}.1"), Some(b0), mid, tip, BoneRole::Ear, side, JointLimit::deg(50.0, 20.0), ep);
            b.bp.parts[ep as usize].bone = b0;
            let eb = d.get("blend") * s;
            b.ell(ep, b0, base + e * length * 0.3, er, Vec3::new(width, length * 0.4, thick), eb, 0.0, 0.55);
            b.ell(ep, b1, base + e * length * 0.68, er, Vec3::new(width * (1.0 + (d.get("tip") - 1.0) * 0.7), length * 0.36, thick * 0.85), eb, 0.45, 1.0);
            if thick < cell * 1.25 {
                b.issue(Severity::Error, "part.too_thin", &name, format!("ear thickness {thick:.4} m is too thin for the {cell:.4} m mesh cell"));
            }
            b.bp.chains.push(ChainPlan { id: name, kind: ChainKind::Ear, side, bones: vec![b0, b1], contact: tip, end_radius: thick, bend: 0.0 });
        }
    }

    // Horns.
    for d in b.children(&h.id, PartKind::Horn) {
        for &side in sides(d) {
            let sx = lat(side);
            let mut v = Vec3::new(sx * d.get("side"), d.get("up"), -d.get("back"));
            if v.length() > 0.95 {
                v = v.normalize() * 0.95;
            }
            let base = center + rot * (v * radii);
            let splay = d.get("splay_deg").to_radians();
            let back = d.get("back_deg").to_radians();
            let e = rot * Vec3::new(sx * splay.sin() * back.cos(), splay.cos() * back.cos(), -back.sin());
            let length = d.get("length") * s;
            let r = d.get("radius") * s;
            let hp = b.part(d, side, Xf::new(base + e * length * 0.5, basis(e, fz)), Vec3::new(r, length * 0.5, r), s, Some(part), hb);
            b.cone(hp, hb, base, base + e * length, r, (r * 0.3).max(cell * 0.9), r * 0.35, 0.0, 1.0);
        }
    }

    tufts(b, h, part, |_| hb);
}
