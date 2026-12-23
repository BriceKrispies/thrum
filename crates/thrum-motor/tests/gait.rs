//! Gait model on the real rigs (WG-4807): the speed ramp passes walk, trot, canter and gallop
//! in order; a gallop has an all-feet-airborne span every stride; top speed reaches 8 leg
//! lengths per second on a Tansy-sized quadruped; stance feet hold; the spine and head move
//! with the stride; and the biped Quill still walks and runs.
use thrum_core::def::{CreatureDef, IntentKind};
use thrum_core::intent::MotorIntent;
use thrum_core::skeleton::Skeleton;
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_morph::resolve;
use thrum_motor::{Motor, MotorCtx, MotorOutput};
use thrum_rig::build_skeleton;

const TANSY: &str = include_str!("../../../creatures/tansy_parts.json");
const QUILL: &str = include_str!("../../../creatures/quill.json");
const DT: f32 = 1.0 / 60.0;

/// The creature at the coarse test resolution. Tansy's ears are thickened as in motion.rs;
/// the parameter is absent from other creatures, so its error is ignored.
fn creature(json: &str) -> CreatureDef {
    let mut def: CreatureDef = serde_json::from_str(json).expect("shipped creature parses");
    def.morphology.cell_size = 0.012;
    let _ = def.set_param("ear.thickness", 0.02);
    def
}

fn tansy() -> (CreatureDef, Skeleton) {
    let def = creature(TANSY);
    let skel = build_skeleton(&resolve(&def));
    (def, skel)
}

/// Drive the motor for `secs` with a speed fraction rising linearly from `from` to `to`,
/// heading for a point far ahead so the creature keeps travelling.
fn ramp(skel: &Skeleton, motor: &mut Motor, secs: f32, from: f32, to: f32) -> Vec<MotorOutput> {
    let terrain = Terrain::Flat;
    let target = Vec3::new(0.0, 0.0, 400.0);
    let n = (secs / DT).round() as usize;
    (0..n)
        .map(|i| {
            let u = i as f32 / n.max(1) as f32;
            let intent = MotorIntent {
                kind: IntentKind::Approach,
                intent_id: "approach".into(),
                focus: Some(target),
                move_target: Some(target),
                speed: from + (to - from) * u,
                standoff: 0.3,
                ..Default::default()
            };
            motor.tick(skel, &MotorCtx { dt: DT, intent: &intent, terrain: &terrain, obstacles: &[], light: 1.0 })
        })
        .collect()
}

/// Angle between two rotations.
fn angle(a: Quat, b: Quat) -> f32 {
    2.0 * a.dot(b).abs().min(1.0).acos()
}

/// Largest rotation between any two of the given poses.
fn spread(poses: &[Quat]) -> f32 {
    let mut best = 0.0f32;
    for (i, a) in poses.iter().enumerate() {
        for b in &poses[i + 1..] {
            best = best.max(angle(*a, *b));
        }
    }
    best
}

fn count_events(outs: &[MotorOutput], pred: impl Fn(&str) -> bool) -> usize {
    outs.iter().map(|o| o.diag.events.iter().filter(|e| pred(e)).count()).sum()
}

/// Distinct gaits in the order they first appear, ignoring rest.
fn gait_sequence(outs: &[MotorOutput]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for o in outs {
        let g = &o.diag.gait;
        if g != "stand" && seen.last() != Some(g) {
            seen.push(g.clone());
        }
    }
    seen
}

#[test]
fn speed_ramp_passes_walk_trot_canter_gallop_in_order() {
    let (_, skel) = tansy();
    let mut motor = Motor::new(&skel, &creature(TANSY).motor, 7, Vec3::ZERO, 0.0).expect("motor builds");
    let outs = ramp(&skel, &mut motor, 10.0, 0.05, 1.0);
    let seen = gait_sequence(&outs);
    let mut rest = seen.iter();
    for want in ["walk", "trot", "canter", "gallop"] {
        assert!(rest.any(|g| g == want), "{want} missing or out of order; gaits seen: {seen:?}");
    }
}

#[test]
fn a_gallop_has_an_all_feet_airborne_span_every_stride() {
    let (_, skel) = tansy();
    let mut motor = Motor::new(&skel, &creature(TANSY).motor, 7, Vec3::ZERO, 0.0).expect("motor builds");
    ramp(&skel, &mut motor, 3.0, 0.5, 1.0);
    let outs = ramp(&skel, &mut motor, 2.0, 1.0, 1.0);
    let spans = outs.windows(2).filter(|w| !w[0].diag.airborne && w[1].diag.airborne).count();
    let steps = count_events(&outs, |e| e.starts_with("step:"));
    let strides = steps as f32 / 4.0;
    assert!(spans >= 4, "only {spans} airborne spans in 2 s at full speed");
    assert!(spans as f32 >= 0.8 * strides, "{spans} airborne spans for about {strides} strides");
    assert!(outs.iter().any(|o| o.diag.gait == "gallop"), "full speed did not gallop");
}

#[test]
fn top_speed_is_at_least_eight_leg_lengths_per_second() {
    let (_, skel) = tansy();
    let mut motor = Motor::new(&skel, &creature(TANSY).motor, 7, Vec3::ZERO, 0.0).expect("motor builds");
    let leg = motor.rig.leg_length;
    let outs = ramp(&skel, &mut motor, 6.0, 0.5, 1.0);
    let top = outs.last().expect("frames").feedback.top_speed;
    assert!(top / leg >= 8.0, "top speed {top} m/s is {} leg lengths per second", top / leg);
    let reached = outs.iter().map(|o| o.diag.speed).fold(0.0f32, f32::max);
    assert!(reached / leg >= 8.0, "reached only {} leg lengths per second", reached / leg);
    // Derived from the body: v_max = sqrt(Fr_max g L) with Fr_max = 4 by default, capped by
    // the readable cadence (a gallop at max_stride_hz with a full stance sweep).
    let expected = thrum_motor::gait::top_speed(4.0, leg, 1.0, 3.2);
    assert!((top - expected).abs() < 1e-3, "top speed {top} is not the body's limit {expected}");
    assert!(expected <= (4.0f32 * 9.81 * leg).sqrt() + 1e-4, "the cadence limit may only lower the Froude limit");
}

#[test]
fn stance_feet_do_not_slide_more_than_two_percent_of_leg_length() {
    let (_, skel) = tansy();
    let mut motor = Motor::new(&skel, &creature(TANSY).motor, 7, Vec3::ZERO, 0.0).expect("motor builds");
    let leg = motor.rig.leg_length;
    let outs = ramp(&skel, &mut motor, 8.0, 0.05, 1.0);
    let slide = outs.iter().map(|o| o.diag.foot_slide).fold(0.0f32, f32::max);
    assert!(slide < 0.02 * leg, "stance foot slid {slide} m, more than 2% of the {leg} m leg");
}

#[test]
fn spine_flexes_and_the_head_counter_moves_through_the_gallop_stride() {
    let (_, skel) = tansy();
    let mut motor = Motor::new(&skel, &creature(TANSY).motor, 7, Vec3::ZERO, 0.0).expect("motor builds");
    ramp(&skel, &mut motor, 3.0, 0.5, 1.0);
    let outs = ramp(&skel, &mut motor, 2.0, 1.0, 1.0);
    let spine_poses: Vec<Quat> = outs.iter().map(|o| o.pose.local[motor.rig.spines[0]].r).collect();
    assert!(spread(&spine_poses) > 0.1, "spine barely moves through the gallop stride ({} rad)", spread(&spine_poses));
    if let Some(head) = motor.rig.head {
        let head_poses: Vec<Quat> = outs.iter().map(|o| o.pose.local[head].r).collect();
        assert!(spread(&head_poses) > 0.02, "head does not move ({} rad)", spread(&head_poses));
    }
}

#[test]
fn gait_changes_blend_without_pops() {
    let (_, skel) = tansy();
    let mut motor = Motor::new(&skel, &creature(TANSY).motor, 7, Vec3::ZERO, 0.0).expect("motor builds");
    let outs = ramp(&skel, &mut motor, 10.0, 0.05, 1.0);
    for w in outs.windows(2) {
        let jump = (w[1].diag.duty - w[0].diag.duty).abs();
        assert!(jump < 0.03, "duty factor jumped {jump} in one tick");
    }
}

#[test]
fn biped_quill_walks_then_runs() {
    let def = creature(QUILL);
    let skel = build_skeleton(&resolve(&def));
    let mut motor = Motor::new(&skel, &def.motor, 7, Vec3::ZERO, 0.0).expect("motor builds");
    let leg = motor.rig.leg_length;
    let walk = ramp(&skel, &mut motor, 6.0, 0.05, 0.25);
    assert!(walk.iter().any(|o| o.diag.gait == "walk"), "Quill never walked");
    let run = ramp(&skel, &mut motor, 6.0, 1.0, 1.0);
    assert!(run.iter().any(|o| o.diag.gait == "run"), "Quill never ran");
    let all: Vec<MotorOutput> = walk.into_iter().chain(run).collect();
    let slide = all.iter().map(|o| o.diag.foot_slide).fold(0.0f32, f32::max);
    assert!(slide < 0.02 * leg, "Quill's stance foot slid {slide} m");
    assert!(all.iter().all(|o| o.diag.gait != "canter" && o.diag.gait != "gallop"), "a biped took a quadruped gait");
}
