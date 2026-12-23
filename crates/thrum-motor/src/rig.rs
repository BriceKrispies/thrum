//! The functional view of a skeleton that motor control drives: which bones are the
//! spine, which chains are legs, where the eyes are. Derived from bone roles and
//! chains, never from bone indices or names, so any body plan with the same roles works.
use serde::Serialize;
use thrum_core::skeleton::{BoneRole, ChainKind, Side, Skeleton};
use thrum_core::{Quat, Vec3};

#[derive(Clone, Debug, Serialize)]
pub struct LegRig {
    pub chain: usize,
    pub id: String,
    pub bones: [usize; 3],
    pub parent: usize,
    pub side: Side,
    pub bend: f32,
    /// Rest foot contact in model space.
    pub home: Vec3,
    /// Rest ankle position minus contact (model space).
    pub ankle_off: Vec3,
    /// Rest hip joint position (model space).
    pub hip: Vec3,
    /// Upper + lower bone length, and the upper bone's (hip to knee).
    pub length: f32,
    pub upper: f32,
    /// Resting direction of the foot bone (model space).
    pub foot_dir: Vec3,
    /// Legs that must be planted for this one to lift (same end or same side).
    pub partners: Vec<usize>,
    /// Girdle index along the body: 0 for the rearmost pair, 1 for the next, ...
    pub girdle: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct ArmRig {
    pub bones: [usize; 3],
    pub side: Side,
}

#[derive(Clone, Debug, Serialize)]
pub struct EarRig {
    pub bones: Vec<usize>,
    pub side: Side,
}

#[derive(Clone, Debug, Serialize)]
pub struct EyeRig {
    pub bone: usize,
    /// Socket axes in model space at rest (x, y, z = gaze).
    pub axes: [Vec3; 3],
    pub center: Vec3,
    pub rest_lid: f32,
}

/// Bones that drive one side of the face: an eyeball, its lids and a brow. Signs are
/// fixed from rest geometry so that closing, raising and pinching turn the right way.
#[derive(Clone, Debug, Serialize)]
pub struct FaceRig {
    pub side: Side,
    pub eye_bone: Option<usize>,
    pub upper_lid: Option<usize>,
    pub lower_lid: Option<usize>,
    pub brow: Option<usize>,
    /// Index into `skel.eyes` and `MotorRig::eyes` of the socket on the eye bone.
    pub eye_index: Option<usize>,
    /// Rotation sign (about the socket's lateral axis) that closes the upper lid: the lid
    /// tip moves towards the socket's forward axis.
    pub upper_sign: f32,
    /// Opposite of `upper_sign` when both lids exist.
    pub lower_sign: f32,
    /// Rotation sign (about the lateral axis) that raises the brow, away from the eye.
    pub brow_sign: f32,
    /// Rotation sign (about the head's forward axis) that pinches the brow inwards.
    pub pinch_sign: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct MotorRig {
    pub hips: usize,
    /// First spine, chest, neck and head bone (kept for simple rigs).
    pub spine: Option<usize>,
    pub chest: Option<usize>,
    pub neck: Option<usize>,
    pub head: Option<usize>,
    pub jaw: Option<usize>,
    /// Every spine bone in hierarchy order.
    pub spines: Vec<usize>,
    /// Every neck bone in hierarchy order.
    pub necks: Vec<usize>,
    pub muzzle: Option<usize>,
    /// One entry per side that has face bones.
    pub face: Vec<FaceRig>,
    pub legs: Vec<LegRig>,
    pub arms: Vec<ArmRig>,
    pub ears: Vec<EarRig>,
    pub tail: Vec<usize>,
    pub eyes: Vec<EyeRig>,
    /// Rest centre of the body (model space).
    pub body_center: Vec3,
    /// Rest position between the eyes (model space), or the head joint.
    pub eye_center: Vec3,
    pub leg_length: f32,
    pub body_radius: f32,
    /// Fore-aft spread of the feet; 0 for a biped.
    pub stance_length: f32,
    pub stance_width: f32,
    /// Bones not driven by leg IK, in hierarchy order.
    pub fk_bones: Vec<usize>,
}

impl MotorRig {
    pub fn new(skel: &Skeleton) -> Result<MotorRig, String> {
        let hips = skel.find_role(BoneRole::Hips).ok_or("skeleton has no hips bone")?;
        let mut legs: Vec<LegRig> = Vec::new();
        for (ci, c) in skel.chains.iter().enumerate() {
            if c.kind != ChainKind::Leg || c.bones.len() != 3 {
                continue;
            }
            let b = [c.bones[0] as usize, c.bones[1] as usize, c.bones[2] as usize];
            let parent = skel.bones[b[0]].parent.ok_or("leg has no parent bone")? as usize;
            let ankle = skel.rest_world[b[2]].t;
            legs.push(LegRig {
                chain: ci,
                id: c.id.clone(),
                bones: b,
                parent,
                side: c.side,
                bend: c.bend,
                home: c.contact,
                ankle_off: ankle - c.contact,
                hip: skel.rest_world[b[0]].t,
                length: skel.bones[b[0]].length + skel.bones[b[1]].length,
                upper: skel.bones[b[0]].length,
                foot_dir: skel.rest_world[b[2]].r * Vec3::Y,
                partners: Vec::new(),
                girdle: 0,
            });
        }
        let leg_length = if legs.is_empty() { 0.1 } else { legs.iter().map(|l| l.length).sum::<f32>() / legs.len() as f32 };
        // Group legs into girdles from the rear forwards.
        let mut zs: Vec<f32> = legs.iter().map(|l| l.home.z).collect();
        zs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        zs.dedup_by(|a, b| (*a - *b).abs() < leg_length * 0.5);
        for l in &mut legs {
            l.girdle = zs.iter().position(|z| (l.home.z - z).abs() < leg_length * 0.5).unwrap_or(0);
        }
        let n = legs.len();
        for i in 0..n {
            for j in 0..n {
                if i == j {
                    continue;
                }
                let same_end = (legs[i].home.z - legs[j].home.z).abs() < leg_length * 0.6;
                let same_side = legs[i].home.x.signum() == legs[j].home.x.signum() && legs[i].home.x.abs() > 1e-4;
                if same_end || same_side {
                    legs[i].partners.push(j);
                }
            }
        }
        let arms = skel
            .chains
            .iter()
            .filter(|c| c.kind == ChainKind::Arm && c.bones.len() == 3)
            .map(|c| ArmRig { bones: [c.bones[0] as usize, c.bones[1] as usize, c.bones[2] as usize], side: c.side })
            .collect();
        let ears = skel
            .chains
            .iter()
            .filter(|c| c.kind == ChainKind::Ear)
            .map(|c| EarRig { bones: c.bones.iter().map(|b| *b as usize).collect(), side: c.side })
            .collect();
        let tail = skel.chains.iter().find(|c| c.kind == ChainKind::Tail).map(|c| c.bones.iter().map(|b| *b as usize).collect()).unwrap_or_default();
        let head = skel.find_role(BoneRole::Head);
        let eyes: Vec<EyeRig> = skel
            .eyes
            .iter()
            .map(|e| {
                let z = e.forward.normalize_or(Vec3::Z);
                let x = e.up.cross(z).normalize_or(Vec3::X);
                let y = z.cross(x);
                EyeRig { bone: e.bone as usize, axes: [x, y, z], center: e.center, rest_lid: e.lid }
            })
            .collect();
        let body_center = skel.attachment("body_center").map(|a| skel.rest_world[a.bone as usize].point(a.offset)).unwrap_or(skel.rest_world[hips].t);
        let eye_center = if eyes.is_empty() {
            head.map(|h| skel.rest_world[h].t).unwrap_or(body_center)
        } else {
            eyes.iter().map(|e| e.center).sum::<Vec3>() / eyes.len() as f32
        };
        let face = face_rig(skel, &eyes, head);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for l in &legs {
            lo = lo.min(l.home);
            hi = hi.max(l.home);
        }
        let (stance_length, stance_width) = if legs.is_empty() { (0.0, 0.1) } else { (hi.z - lo.z, hi.x - lo.x) };
        let body_radius = skel
            .proxies
            .iter()
            .map(|p| {
                let w = skel.rest_world[p.bone as usize];
                let a = w.point(p.a);
                Vec3::new(a.x, 0.0, a.z).length() + p.radius
            })
            .fold(0.08f32, f32::max)
            .min(0.6);
        let leg_bones: Vec<usize> = legs.iter().flat_map(|l| l.bones).collect();
        let fk_bones = (0..skel.bones.len()).filter(|i| !leg_bones.contains(i)).collect();
        Ok(MotorRig {
            hips,
            spine: skel.find_role(BoneRole::Spine),
            chest: skel.find_role(BoneRole::Chest),
            neck: skel.find_role(BoneRole::Neck),
            head,
            jaw: skel.find_role(BoneRole::Jaw),
            spines: bones_with_role(skel, BoneRole::Spine),
            necks: bones_with_role(skel, BoneRole::Neck),
            muzzle: skel.find_role(BoneRole::Muzzle),
            face,
            legs,
            arms,
            ears,
            tail,
            eyes,
            body_center,
            eye_center,
            leg_length,
            body_radius,
            stance_length,
            stance_width,
            fk_bones,
        })
    }

    pub fn is_biped(&self) -> bool {
        self.legs.len() == 2
    }
}

fn bones_with_role(skel: &Skeleton, role: BoneRole) -> Vec<usize> {
    skel.bones.iter().enumerate().filter(|(_, b)| b.role == role).map(|(i, _)| i).collect()
}

/// Find each side's eye, lids and brow by role and side. The upper lid is the one whose
/// tip rests higher; the rest of the sign rules are described on [`FaceRig`].
fn face_rig(skel: &Skeleton, eyes: &[EyeRig], head: Option<usize>) -> Vec<FaceRig> {
    let tip = |b: usize| skel.rest_world[b].point(Vec3::Y * skel.bones[b].length);
    let dir = |b: usize| skel.rest_world[b].r * Vec3::Y;
    let head_fwd = head.map(|h| skel.rest_world[h].r * Vec3::Z).unwrap_or(Vec3::Z);
    let head_lat = head.map(|h| skel.rest_world[h].r * Vec3::X).unwrap_or(Vec3::X);
    // +1 when `motion` already points along `towards`, otherwise -1.
    let sign = |motion: Vec3, towards: Vec3| -> f32 {
        if motion.dot(towards) < 0.0 {
            -1.0
        } else {
            1.0
        }
    };
    let mut out = Vec::new();
    for side in [Side::Left, Side::Right, Side::Center] {
        let of = |role: BoneRole| -> Vec<usize> { skel.bones.iter().enumerate().filter(|(_, b)| b.role == role && b.side == side).map(|(i, _)| i).collect() };
        let (eye_list, mut lids, brows) = (of(BoneRole::Eye), of(BoneRole::Lid), of(BoneRole::Brow));
        if eye_list.is_empty() && lids.is_empty() && brows.is_empty() {
            continue;
        }
        let eye_bone = eye_list.first().copied();
        let eye_index = eye_bone.and_then(|e| skel.eyes.iter().position(|s| s.bone as usize == e));
        let eye_c = eye_index
            .map(|k| skel.eyes[k].center)
            .or_else(|| eye_bone.map(|e| skel.rest_world[e].t))
            .or_else(|| head.map(|h| skel.rest_world[h].t))
            .unwrap_or(Vec3::ZERO);
        lids.sort_by(|a, b| tip(*b).y.partial_cmp(&tip(*a).y).unwrap_or(std::cmp::Ordering::Equal));
        let (upper_lid, lower_lid) = match lids.as_slice() {
            [] => (None, None),
            [only] => {
                if tip(*only).y >= eye_c.y {
                    (Some(*only), None)
                } else {
                    (None, Some(*only))
                }
            }
            [hi, lo, ..] => (Some(*hi), Some(*lo)),
        };
        let lat = eye_index.map(|k| eyes[k].axes[0]).unwrap_or(head_lat);
        let fwd = eye_index.map(|k| eyes[k].axes[2]).unwrap_or(head_fwd);
        let upper_sign = upper_lid.map(|u| sign(lat.cross(dir(u)), fwd)).unwrap_or(1.0);
        let lower_sign = match (upper_lid, lower_lid) {
            (Some(_), Some(_)) => -upper_sign,
            (None, Some(l)) => sign(lat.cross(dir(l)), fwd),
            _ => 1.0,
        };
        let brow = brows.first().copied();
        // Raising moves the brow tip away from the eye centre.
        let brow_sign = brow.map(|b| sign(lat.cross(dir(b)), tip(b) - eye_c)).unwrap_or(1.0);
        // Pinching moves the brow tip towards the midline.
        let pinch_sign = brow.map(|b| sign(head_fwd.cross(dir(b)), Vec3::new(-side.sign(), 0.0, 0.0))).unwrap_or(1.0);
        out.push(FaceRig { side, eye_bone, upper_lid, lower_lid, brow, eye_index, upper_sign, lower_sign, brow_sign, pinch_sign });
    }
    out
}

/// Rotation by yaw (about +Y), then pitch (about +X, positive looks up), then roll
/// (about +Z), in model axes.
pub fn ypr(yaw: f32, pitch: f32, roll: f32) -> Quat {
    Quat::from_rotation_y(yaw) * Quat::from_rotation_x(-pitch) * Quat::from_rotation_z(roll)
}
