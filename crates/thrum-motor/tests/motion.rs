//! Motion constraints of the procedural motor system on Tansy: planted feet, joint
//! limits, life signs, locomotion, gaze, continuity, speed, determinism and motor
//! program validation.
use std::collections::BTreeMap;
use thrum_core::def::{CreatureDef, IntentKind, MotorDef};
use thrum_core::graph::{Arg, GraphDoc, Node};
use thrum_core::intent::MotorIntent;
use thrum_core::skeleton::{BoneRole, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_morph::resolve;
use thrum_motor::{Motor, MotorCtx, MotorOutput, Program, SPECS};
use thrum_rig::build_skeleton;

const TANSY: &str = include_str!("../../../creatures/tansy_parts.json");
const DT: f32 = 1.0 / 60.0;

/// Tansy at the coarse test resolution; the shipped ear thickness is too thin for a
/// 0.012 m cell, so it is thickened here.
fn coarse_tansy() -> CreatureDef {
    let mut def: CreatureDef = serde_json::from_str(TANSY).expect("shipped creature parses");
    def.morphology.cell_size = 0.012;
    def.set_param("ear.thickness", 0.02).expect("ear.thickness in bounds");
    def
}

fn skeleton_for(def: &CreatureDef) -> Skeleton {
    build_skeleton(&resolve(def))
}

fn motor_for(skel: &Skeleton, def: &MotorDef, seed: u64) -> Motor {
    Motor::new(skel, def, seed, Vec3::ZERO, 0.0).expect("motor builds")
}

/// Run `ticks` frames with a fixed intent, returning every output in order.
fn run(skel: &Skeleton, motor: &mut Motor, ticks: usize, intent: &MotorIntent) -> Vec<MotorOutput> {
    let terrain = Terrain::Flat;
    (0..ticks).map(|_| motor.tick(skel, &MotorCtx { dt: DT, intent, terrain: &terrain, obstacles: &[], light: 1.0 })).collect()
}

fn walk_to(target: Vec3, speed: f32) -> MotorIntent {
    MotorIntent {
        kind: IntentKind::Approach,
        intent_id: "approach".into(),
        focus: Some(target),
        move_target: Some(target),
        speed,
        standoff: 0.3,
        ..Default::default()
    }
}

fn angle(a: Quat, b: Quat) -> f32 {
    2.0 * a.dot(b).abs().min(1.0).acos()
}

fn count_events(outs: &[MotorOutput], pred: impl Fn(&str) -> bool) -> usize {
    outs.iter().map(|o| o.diag.events.iter().filter(|e| pred(e)).count()).sum()
}

#[test]
fn standing_still_keeps_feet_planted_and_joints_in_limits() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let mut motor = motor_for(&skel, &def.motor, 7);
    let outs = run(&skel, &mut motor, 600, &MotorIntent::default());

    let max = |f: fn(&MotorOutput) -> f32| outs.iter().map(f).fold(0.0f32, f32::max);
    assert!(max(|o| o.diag.foot_slide) < 1e-4, "feet slide while idle");
    assert!(max(|o| o.diag.penetration) < 1e-4, "feet penetrate the ground while idle");
    assert!(max(|o| o.diag.limit_excess) < 0.02, "joints exceed their limits while idle");
    for o in &outs {
        let horizontal = (o.feedback.pos.x.powi(2) + o.feedback.pos.z.powi(2)).sqrt();
        assert!(horizontal < 0.02, "body drifted {horizontal} m while idle");
    }
}

#[test]
fn idle_creature_blinks_breathes_and_moves_its_head() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let mut motor = motor_for(&skel, &def.motor, 7);
    let outs = run(&skel, &mut motor, 1800, &MotorIntent::default());

    let blinks = count_events(&outs, |e| e == "blink");
    assert!(blinks >= 3, "only {blinks} blinks in 30 s");
    let breath_min = outs.iter().map(|o| o.diag.breath).fold(f32::MAX, f32::min);
    let breath_max = outs.iter().map(|o| o.diag.breath).fold(f32::MIN, f32::max);
    assert!(breath_min < 0.1 && breath_max > 0.5, "breath range [{breath_min}, {breath_max}] is too narrow");

    let head = skel.find_role(BoneRole::Head).expect("head bone");
    let first = outs[0].pose.local[head].r;
    let max_change = outs.iter().map(|o| angle(first, o.pose.local[head].r)).fold(0.0f32, f32::max);
    assert!(max_change > 1e-3, "head rotation never changes while idle ({max_change} rad)");
}

#[test]
fn walking_to_a_target_arrives_with_planted_feet() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let mut motor = motor_for(&skel, &def.motor, 7);
    let target = Vec3::new(0.0, 0.0, 2.0);
    // A walking fraction of the Froude top speed (a fraction of 0.8 is a gallop now).
    let outs = run(&skel, &mut motor, 900, &walk_to(target, 0.25));

    let last = outs.last().expect("frames");
    let d = Vec3::new(last.feedback.pos.x - target.x, 0.0, last.feedback.pos.z - target.z).length();
    assert!(d < 0.45, "creature stopped {d} m from the target");
    assert!(last.feedback.arrived, "feedback does not report arrival");
    assert!(last.feedback.speed < 0.02, "creature still moving at {} m/s on arrival", last.feedback.speed);

    let moving: Vec<&MotorOutput> = outs.iter().filter(|o| o.diag.speed > 0.05).collect();
    assert!(!moving.is_empty(), "creature never moved");
    let slide = moving.iter().map(|o| o.diag.foot_slide).fold(0.0f32, f32::max);
    let pen = moving.iter().map(|o| o.diag.penetration).fold(0.0f32, f32::max);
    assert!(slide < 2e-3, "planted feet slid {slide} m while walking");
    assert!(pen < 2e-3, "feet penetrated {pen} m while walking");

    let steps = count_events(&outs, |e| e.starts_with("step:"));
    assert!(steps >= 8, "only {steps} steps on the way to a target 2 m away");
    assert!(outs.iter().all(|o| o.diag.swinging <= 2), "all four feet were swinging at once");
}

#[test]
fn switching_intention_mid_walk_does_not_stop_or_jerk() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let mut motor = motor_for(&skel, &def.motor, 7);
    let mut outs = run(&skel, &mut motor, 150, &walk_to(Vec3::new(0.0, 0.0, 2.0), 0.25));
    let observe =
        MotorIntent { kind: IntentKind::Observe, intent_id: "observe".into(), focus: Some(Vec3::new(1.5, 0.1, 0.0)), attention: 1.0, ..Default::default() };
    outs.extend(run(&skel, &mut motor, 120, &observe));

    let jerk = outs.iter().map(|o| o.diag.max_joint_accel).fold(0.0f32, f32::max);
    assert!(jerk < 4000.0, "joint acceleration peaked at {jerk} rad/s^2 across the switch");

    let before = outs[149].diag.speed;
    let after = outs[150].diag.speed;
    assert!(after >= 0.6 * before, "speed fell from {before} to {after} in one tick at the switch");

    for i in 150..269 {
        let (a, b) = (outs[i].diag.speed, outs[i + 1].diag.speed);
        assert!(b <= a * 1.05 + 1e-4, "speed rose from {a} to {b} after the switch at tick {i}");
    }
}

#[test]
fn head_tracks_a_focus_on_the_left() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let mut motor = motor_for(&skel, &def.motor, 7);
    let look =
        MotorIntent { kind: IntentKind::Observe, intent_id: "observe".into(), focus: Some(Vec3::new(0.8, 0.1, 1.0)), attention: 1.0, ..Default::default() };
    let outs = run(&skel, &mut motor, 180, &look);
    let last = outs.last().expect("frames");
    let err = last.diag.gaze_error.unwrap_or(f32::INFINITY);
    assert!(err < 0.5, "gaze error {err} rad after 3 s of attention");
    assert!(last.feedback.head_dir.x > 0.0, "head faces {:?}, not left", last.feedback.head_dir);
}

#[test]
fn speed_never_exceeds_top_speed() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let mut motor = motor_for(&skel, &def.motor, 7);
    let outs = run(&skel, &mut motor, 600, &walk_to(Vec3::new(0.0, 0.0, 5.0), 1.0));
    for (i, o) in outs.iter().enumerate() {
        assert!(o.diag.speed <= o.feedback.top_speed * 1.05 + 1e-4, "frame {i}: speed {} exceeds top speed {}", o.diag.speed, o.feedback.top_speed);
    }
}

#[test]
fn same_seed_gives_identical_poses_and_different_seed_differs() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let intent = walk_to(Vec3::new(0.0, 0.0, 2.0), 0.25);
    let a = run(&skel, &mut motor_for(&skel, &def.motor, 7), 400, &intent);
    let b = run(&skel, &mut motor_for(&skel, &def.motor, 7), 400, &intent);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        let same = x.pose.local.iter().zip(&y.pose.local).all(|(p, q)| p.r.to_array().map(f32::to_bits) == q.r.to_array().map(f32::to_bits));
        assert!(same, "same seed produced different poses at frame {i}");
    }

    let first_blink = |outs: &[MotorOutput]| outs.iter().position(|o| o.diag.events.iter().any(|e| e == "blink"));
    let idle = MotorIntent::default();
    let s7 = run(&skel, &mut motor_for(&skel, &def.motor, 7), 1800, &idle);
    let s8 = run(&skel, &mut motor_for(&skel, &def.motor, 8), 1800, &idle);
    let poses_differ = s7.last().map(|o| &o.pose) != s8.last().map(|o| &o.pose);
    assert!(first_blink(&s7) != first_blink(&s8) || poses_differ, "different seeds produced the same blink schedule and pose");
}

#[test]
fn motor_program_validation_and_graph_override() {
    let mut unknown = MotorDef::default();
    unknown.params.insert("nope".into(), 1.0);
    assert!(Program::compile(&unknown).is_err(), "unknown parameter name was accepted");

    let mut out_of_range = MotorDef::default();
    out_of_range.params.insert("top_speed".into(), 99.0);
    assert!(Program::compile(&out_of_range).is_err(), "out-of-range top_speed was accepted");

    let max_step = SPECS.iter().find(|s| s.name == "step_height").expect("step_height spec").max;
    let mut nodes = BTreeMap::new();
    nodes.insert("step_height".to_string(), Node::Add { a: Arg::Num(max_step), b: Arg::Num(0.0) });
    let overridden = MotorDef { params: BTreeMap::new(), graph: GraphDoc { nodes }, ..Default::default() };
    let mut program = Program::compile(&overridden).expect("graph node named step_height compiles");
    let value = program.eval(&[0.0; 7]).get("step_height");
    assert!((value - max_step).abs() < 1e-5, "graph node did not override step_height: got {value}");

    // Walking with the overriding program lifts the feet higher than the default one.
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let intent = walk_to(Vec3::new(0.0, 0.0, 2.0), 0.25);
    let peak = |outs: &[MotorOutput]| outs.iter().flat_map(|o| o.diag.contacts.iter().map(|c| c.pos.y)).fold(f32::MIN, f32::max);
    let default_peak = peak(&run(&skel, &mut motor_for(&skel, &def.motor, 7), 400, &intent));
    let high_peak = peak(&run(&skel, &mut motor_for(&skel, &overridden, 7), 400, &intent));
    assert!(high_peak > default_peak + 0.01, "step_height override did not lift the feet: {default_peak} vs {high_peak}");
}

#[test]
fn irises_stay_within_the_visible_part_of_the_eye() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let mut motor = motor_for(&skel, &def.motor, 7);
    // Things to look at beside, above and directly behind the creature.
    for focus in [Vec3::new(2.0, 0.1, 0.0), Vec3::new(-1.0, 0.0, -2.0), Vec3::new(0.0, 3.0, 0.2), Vec3::new(0.0, 0.1, -3.0)] {
        let look = MotorIntent { kind: IntentKind::Idle, focus: Some(focus), attention: 0.3, ..Default::default() };
        for out in run(&skel, &mut motor, 240, &look) {
            for eye in &out.eyes {
                let angle = eye.gaze.normalize().z.clamp(-1.0, 1.0).acos();
                assert!(angle <= 0.36, "an iris rotated {angle} rad away from the socket axis while looking at {focus:?}");
            }
        }
    }
}

#[test]
fn a_backflip_turns_over_once_and_lands_on_planted_feet() {
    let def = coarse_tansy();
    let skel = skeleton_for(&def);
    let mut motor = motor_for(&skel, &def.motor, 7);
    run(&skel, &mut motor, 60, &MotorIntent::default());
    let flip = MotorIntent { kind: IntentKind::Backflip, intent_id: "backflip".into(), ..Default::default() };
    // Long enough for the flip and for a second one, if the request were not spent.
    let outs = run(&skel, &mut motor, 360, &flip);
    for name in ["backflip:windup", "backflip:takeoff", "backflip:landing", "backflip:done"] {
        assert_eq!(count_events(&outs, |e| e == name), 1, "{name}");
    }
    let upright = outs[0].root.r;
    let air: Vec<&MotorOutput> = outs.iter().filter(|o| o.feedback.flipping && o.diag.contacts.iter().all(|c| !c.planted)).collect();
    assert!(air.len() > 10, "airborne for {} ticks", air.len());
    // It passes through upside down, nose rising first, well clear of the ground.
    let most = air.iter().map(|o| angle(o.root.r, upright)).fold(0.0f32, f32::max);
    assert!(most > 3.0, "largest turn {most}");
    assert!((air[2].root.r * Vec3::Z).y > 0.0, "the nose goes up first");
    let peak = air.iter().map(|o| o.diag.com.y).fold(0.0f32, f32::max);
    assert!(peak > outs[0].diag.com.y + 0.5 * motor.rig.leg_length, "peak {peak}");
    for o in &outs {
        assert!(o.pose.local.iter().all(|x| x.t.is_finite() && x.r.is_finite()) && o.root.t.is_finite());
        assert!(o.diag.penetration < 0.01 * motor.rig.leg_length.max(1.0), "penetration {}", o.diag.penetration);
    }
    // Afterwards it stands as before, with every foot down and not flipping.
    let end = outs.last().unwrap();
    assert!(!end.feedback.flipping);
    assert!(angle(end.root.r, upright) < 1e-3);
    assert!(end.diag.contacts.iter().all(|c| c.planted));
    // Asking again after the request has been withdrawn gives another flip.
    run(&skel, &mut motor, 30, &MotorIntent::default());
    let again = run(&skel, &mut motor, 200, &flip);
    assert_eq!(count_events(&again, |e| e == "backflip:done"), 1);
}
