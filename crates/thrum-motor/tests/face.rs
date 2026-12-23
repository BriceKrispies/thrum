//! Face, eye and multi-bone spine and neck behaviour of the motor controller on a
//! hand-built skeleton: spines and necks are split bones, eyes and lids are bones, brows
//! and a muzzle move. Plus a skeleton without face bones.
use std::f32::consts::FRAC_PI_2;
use std::f32::consts::PI;
use thrum_core::def::{CreatureDef, IntentKind, MotorDef};
use thrum_core::intent::MotorIntent;
use thrum_core::skeleton::{Bone, BoneRole, Chain, ChainKind, EyeSocket, JointLimit, Side, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::{math::Xf, Quat, Vec3};
use thrum_motor::{Motor, MotorCtx, MotorOutput, MotorRig};

const TANSY: &str = include_str!("../../../creatures/tansy.json");
const DT: f32 = 1.0 / 60.0;

fn motor_def() -> MotorDef {
    serde_json::from_str::<CreatureDef>(TANSY).expect("shipped creature parses").motor
}

/// Accumulates bones given by their model-space origins. Every rest rotation is
/// expressed with identity parents, so the local rotation equals the given one.
struct Builder {
    bones: Vec<Bone>,
    origins: Vec<Vec3>,
}

impl Builder {
    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, name: &str, role: BoneRole, side: Side, parent: Option<usize>, origin: Vec3, rot: Quat, length: f32, limit: JointLimit) -> usize {
        let parent_origin = parent.map(|p| self.origins[p]).unwrap_or(Vec3::ZERO);
        let idx = self.bones.len();
        self.bones.push(Bone {
            name: name.to_string(),
            parent: parent.map(|p| p as u16),
            rest: Xf::new(origin - parent_origin, rot),
            length,
            role,
            side,
            limit,
            part: "synthetic".to_string(),
        });
        self.origins.push(origin);
        idx
    }
}

/// A quadruped with three spine bones, two neck bones, a head with a muzzle and a jaw,
/// four three-bone legs and, when `face` is set, per side an eye with its socket, an upper
/// and a lower lid and a brow.
fn skeleton(face: bool) -> Skeleton {
    let mut b = Builder { bones: Vec::new(), origins: Vec::new() };
    let id = Quat::IDENTITY;
    let spine = JointLimit::deg(45.0, 45.0);
    let neck = JointLimit::deg(30.0, 30.0);
    let head_l = JointLimit::deg(60.0, 60.0);
    let eye_l = JointLimit::deg(40.0, 40.0);
    let root = b.add("root", BoneRole::Root, Side::Center, None, Vec3::ZERO, id, 0.05, JointLimit::FREE);
    let hips = b.add("hips", BoneRole::Hips, Side::Center, Some(root), Vec3::new(0.0, 0.5, 0.0), id, 0.1, JointLimit::FREE);
    let s1 = b.add("spine.1", BoneRole::Spine, Side::Center, Some(hips), Vec3::new(0.0, 0.52, 0.08), id, 0.08, spine);
    let s2 = b.add("spine.2", BoneRole::Spine, Side::Center, Some(s1), Vec3::new(0.0, 0.54, 0.16), id, 0.08, spine);
    let s3 = b.add("spine.3", BoneRole::Spine, Side::Center, Some(s2), Vec3::new(0.0, 0.56, 0.24), id, 0.08, spine);
    let chest = b.add("chest", BoneRole::Chest, Side::Center, Some(s3), Vec3::new(0.0, 0.58, 0.32), id, 0.1, spine);
    let n1 = b.add("neck.1", BoneRole::Neck, Side::Center, Some(chest), Vec3::new(0.0, 0.62, 0.40), id, 0.08, neck);
    let n2 = b.add("neck.2", BoneRole::Neck, Side::Center, Some(n1), Vec3::new(0.0, 0.66, 0.46), id, 0.08, neck);
    let head = b.add("head", BoneRole::Head, Side::Center, Some(n2), Vec3::new(0.0, 0.72, 0.52), id, 0.12, head_l);
    b.add("jaw", BoneRole::Jaw, Side::Center, Some(head), Vec3::new(0.0, 0.67, 0.56), id, 0.05, neck);
    let mut eyes = Vec::new();
    if face {
        b.add("muzzle", BoneRole::Muzzle, Side::Center, Some(head), Vec3::new(0.0, 0.72, 0.64), id, 0.08, neck);
        for (side, sx, tag) in [(Side::Left, 0.035f32, "l"), (Side::Right, -0.035f32, "r")] {
            let c = Vec3::new(sx, 0.76, 0.56);
            let eye = b.add(&format!("eye.{tag}"), BoneRole::Eye, side, Some(head), c, id, 0.02, eye_l);
            eyes.push(EyeSocket {
                name: format!("eye.{tag}"),
                bone: eye as u16,
                side,
                center: c,
                forward: Vec3::Z,
                up: Vec3::Y,
                radius: 0.02,
                iris: 0.5,
                pupil: 0.3,
                lid: 0.1,
            });
            // Upper lid: hinge above the eye, bone pointing down to the lid margin.
            b.add(&format!("lid.upper.{tag}"), BoneRole::Lid, side, Some(head), c + Vec3::new(0.0, 0.05, 0.0), Quat::from_rotation_z(PI), 0.03, eye_l);
            // Lower lid: hinge below the eye, bone pointing up to the lid margin.
            b.add(&format!("lid.lower.{tag}"), BoneRole::Lid, side, Some(head), c + Vec3::new(0.0, -0.05, 0.0), id, 0.03, eye_l);
            // Brow: hinge above and behind the eye, bone pointing forward.
            b.add(&format!("brow.{tag}"), BoneRole::Brow, side, Some(head), c + Vec3::new(0.0, 0.09, -0.02), Quat::from_rotation_x(FRAC_PI_2), 0.03, eye_l);
        }
    }
    let leg_l = JointLimit::deg(120.0, 90.0);
    let mut chains = Vec::new();
    for (name, sx, z) in [("leg_front.l", 0.1f32, 0.2f32), ("leg_front.r", -0.1, 0.2), ("leg_back.l", 0.1, -0.2), ("leg_back.r", -0.1, -0.2)] {
        let side = if sx > 0.0 { Side::Left } else { Side::Right };
        let up = b.add(&format!("{name}.upper"), BoneRole::UpperLeg, side, Some(hips), Vec3::new(sx, 0.5, z), id, 0.25, leg_l);
        let lo = b.add(&format!("{name}.lower"), BoneRole::LowerLeg, side, Some(up), Vec3::new(sx, 0.25, z), id, 0.2, leg_l);
        let foot = b.add(&format!("{name}.foot"), BoneRole::Foot, side, Some(lo), Vec3::new(sx, 0.05, z), Quat::from_rotation_x(FRAC_PI_2), 0.05, leg_l);
        chains.push(Chain {
            id: name.to_string(),
            kind: ChainKind::Leg,
            side,
            bones: vec![up as u16, lo as u16, foot as u16],
            contact: Vec3::new(sx, 0.0, z),
            end_radius: 0.02,
            bend: 1.0,
        });
    }
    let mut skel = Skeleton { bones: b.bones, chains, eyes, attachments: Vec::new(), proxies: Vec::new(), rest_world: Vec::new() };
    skel.refresh_rest_world();
    skel
}

fn idx(skel: &Skeleton, name: &str) -> usize {
    skel.bone_index(name).expect("bone exists in the synthetic skeleton")
}

/// Angle of the rotation of local `r` away from the bone's rest rotation.
fn away(pose: &MotorOutput, skel: &Skeleton, bone: usize) -> f32 {
    pose.pose.local[bone].r.angle_between(skel.bones[bone].rest.r)
}

fn run(skel: &Skeleton, motor: &mut Motor, ticks: usize, intent: &MotorIntent) -> Vec<MotorOutput> {
    let terrain = Terrain::Flat;
    (0..ticks).map(|_| motor.tick(skel, &MotorCtx { dt: DT, intent, terrain: &terrain, obstacles: &[], light: 1.0 })).collect()
}

fn look_at(target: Vec3) -> MotorIntent {
    MotorIntent { focus: Some(target), focus_id: Some("target".into()), attention: 1.0, ..Default::default() }
}

#[test]
fn rig_finds_spines_necks_muzzle_and_both_eyes_with_lids_and_brows() {
    let skel = skeleton(true);
    let rig = MotorRig::new(&skel).expect("rig builds");
    assert_eq!(rig.spines.len(), 3, "spine bones");
    assert_eq!(rig.necks.len(), 2, "neck bones");
    assert_eq!(rig.spine, Some(idx(&skel, "spine.1")), "first spine kept for simple code paths");
    assert!(rig.muzzle.is_some(), "muzzle found");
    assert_eq!(rig.face.len(), 2, "one face entry per side");
    for face in &rig.face {
        let eye = face.eye_bone.expect("eye bone");
        let eye_index = face.eye_index.expect("eye socket");
        assert_eq!(skel.eyes[eye_index].bone as usize, eye, "socket belongs to the eye bone");
        let upper = face.upper_lid.expect("upper lid");
        let lower = face.lower_lid.expect("lower lid");
        assert!(face.brow.is_some(), "brow found");
        let tip_y = |b: usize| skel.rest_world[b].point(Vec3::Y * skel.bones[b].length).y;
        assert!(tip_y(upper) > tip_y(lower), "upper lid tip must rest above the lower lid tip");
        assert_eq!(skel.bones[upper].side, face.side);
        assert_eq!(skel.bones[lower].side, face.side);
    }
}

#[test]
fn both_upper_lids_close_during_a_blink_and_reopen_after_it() {
    let skel = skeleton(true);
    let mut motor = Motor::new(&skel, &motor_def(), 7, Vec3::ZERO, 0.0).expect("motor builds");
    let uppers: Vec<usize> = motor.rig.face.iter().map(|f| f.upper_lid.expect("upper lid")).collect();
    let outs = run(&skel, &mut motor, 1800, &MotorIntent::default());

    let closed = outs.iter().any(|o| uppers.iter().all(|&u| away(o, &skel, u) > 0.5));
    assert!(closed, "both upper lids never rotated more than 0.5 rad at the same time");

    let last_blink = outs.iter().enumerate().filter(|(_, o)| o.diag.events.iter().any(|e| e == "blink")).map(|(i, _)| i).last();
    let last_blink = last_blink.expect("at least one blink in 30 s");
    assert!(last_blink + 30 < outs.len(), "last blink too close to the end of the run");
    for &u in &uppers {
        let a = away(&outs[last_blink + 30], &skel, u);
        assert!(a < 0.25, "upper lid still {a} rad from rest 30 ticks after the last blink");
    }
}

#[test]
fn eyes_turn_towards_a_focus_on_the_left() {
    let skel = skeleton(true);
    let mut motor = Motor::new(&skel, &motor_def(), 7, Vec3::ZERO, 0.0).expect("motor builds");
    let eyes: Vec<usize> = motor.rig.face.iter().map(|f| f.eye_bone.expect("eye bone")).collect();
    let outs = run(&skel, &mut motor, 240, &look_at(Vec3::new(0.8, 0.76, 1.0)));
    let last = outs.last().expect("frames");
    let world = last.pose.world(&skel);
    for &e in &eyes {
        let a = away(last, &skel, e);
        assert!((0.02..=0.36).contains(&a), "eye bone {e} rotated {a} rad from rest");
        let gaze = world[e].r * Vec3::Z;
        let rest_gaze = skel.rest_world[e].r * Vec3::Z;
        assert!((gaze - rest_gaze).x > 0.0, "eye bone {e} did not turn left: gaze {gaze:?}, rest {rest_gaze:?}");
    }
}

#[test]
fn a_far_focus_splits_the_neck_turn_across_both_neck_bones() {
    let skel = skeleton(true);
    let mut motor = Motor::new(&skel, &motor_def(), 7, Vec3::ZERO, 0.0).expect("motor builds");
    let necks = motor.rig.necks.clone();
    let outs = run(&skel, &mut motor, 300, &look_at(Vec3::new(2.0, 0.76, 0.3)));
    let last = outs.last().expect("frames");
    for &n in &necks {
        let excess = thrum_rig::limit_excess(&skel.bones[n], last.pose.local[n].r);
        assert_eq!(excess, 0.0, "neck bone {n} exceeds its joint limit");
    }
    let (a, b) = (away(last, &skel, necks[0]), away(last, &skel, necks[1]));
    assert!((a - b).abs() <= 0.3 * a.max(b), "neck bones turned {a} and {b} rad: not split evenly");
}

#[test]
fn spine_bones_share_the_walking_rotation_equally() {
    let skel = skeleton(true);
    let mut motor = Motor::new(&skel, &motor_def(), 7, Vec3::ZERO, 0.0).expect("motor builds");
    let spines = motor.rig.spines.clone();
    let walk = MotorIntent {
        kind: IntentKind::Approach,
        intent_id: "approach".into(),
        focus: Some(Vec3::new(0.0, 0.0, 2.0)),
        move_target: Some(Vec3::new(0.0, 0.0, 2.0)),
        speed: 0.8,
        standoff: 0.3,
        ..Default::default()
    };
    let outs = run(&skel, &mut motor, 200, &walk);
    for (t, o) in outs.iter().enumerate() {
        let first = away(o, &skel, spines[0]);
        for &sp in &spines[1..] {
            let a = away(o, &skel, sp);
            assert!((a - first).abs() < 1e-3, "tick {t}: spine {sp} rotated {a} rad, first spine {first} rad");
        }
    }
}

#[test]
fn face_rig_motion_is_deterministic() {
    let skel = skeleton(true);
    let def = motor_def();
    let mut a = Motor::new(&skel, &def, 99, Vec3::ZERO, 0.0).expect("motor builds");
    let mut b = Motor::new(&skel, &def, 99, Vec3::ZERO, 0.0).expect("motor builds");
    let intent = look_at(Vec3::new(0.5, 0.76, 1.5));
    let oa = run(&skel, &mut a, 600, &intent);
    let ob = run(&skel, &mut b, 600, &intent);
    let (la, lb) = (oa.last().expect("frames"), ob.last().expect("frames"));
    for i in 0..skel.bones.len() {
        assert_eq!(la.pose.local[i].r, lb.pose.local[i].r, "bone {i} differs between identical motors");
    }
}

#[test]
fn skeleton_without_face_bones_has_no_face_rig() {
    let skel = skeleton(false);
    let mut motor = Motor::new(&skel, &motor_def(), 7, Vec3::ZERO, 0.0).expect("motor builds");
    assert!(motor.rig.face.is_empty(), "face entries on a skeleton without face bones");
    assert!(motor.rig.muzzle.is_none());
    let outs = run(&skel, &mut motor, 200, &look_at(Vec3::new(0.8, 0.76, 1.0)));
    assert_eq!(outs.len(), 200);
    assert!(outs.iter().all(|o| o.eyes.is_empty()), "eye poses without eye sockets");
}
