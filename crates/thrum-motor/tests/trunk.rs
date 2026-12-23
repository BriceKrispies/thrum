//! The dynamic trunk's rigid body (WG-4834): a push off the centre of mass turns it at torque
//! over inertia, and moves it at force over mass, wherever in the world the trunk is.
use thrum_core::{Quat, Vec3};
use thrum_physics::trunk::{step, Support, TrunkMass, TrunkState};

#[test]
fn an_off_centre_push_turns_the_trunk_at_torque_over_inertia() {
    let m = TrunkMass::estimate(Vec3::new(0.0, 0.3, 0.0), Vec3::new(0.1, 0.1, 0.4));
    let ixx = m.inertia.x_axis.x;
    let far = Vec3::new(5.0, 0.0, 9.0);
    let mut st = TrunkState { pos: far + Vec3::new(0.0, 0.3, 0.0), rot: Quat::IDENTITY, linvel: Vec3::ZERO, angvel: Vec3::ZERO };
    // One upward push of 100 N, 0.2 m ahead of the centre of mass, through a support that lets
    // it through: a torque of -20 N m about x.
    let sp = Support {
        foot: far + Vec3::new(0.0, 0.3, 0.2),
        ankle_off: Vec3::ZERO,
        hip: Vec3::new(0.0, 0.0, 0.2),
        length: 1.0,
        pole: Vec3::Z,
        upper: 0.5,
        lower: 0.5,
        tau: [1e6; 3],
        fold_force: 0.0,
        friction: 1e6,
        normal: Vec3::Y,
    };
    let dt = 1.0 / 60.0;
    let r = step(&m, &mut st, &thrum_core::world::Terrain::Flat, &[sp], dt, |_| vec![Vec3::Y * 100.0]);
    assert!((r.force[0] - Vec3::Y * 100.0).length() < 1e-3, "applied {}", r.force[0]);
    let alpha = st.angvel.x / dt;
    assert!((alpha - -20.0 / ixx).abs() < 0.05 * 20.0 / ixx, "angular acceleration {alpha}, expected {}", -20.0 / ixx);
    let ay = st.linvel.y / dt;
    assert!((ay - (100.0 / m.mass - 9.81)).abs() < 0.05, "vertical acceleration {ay}");
}

use thrum_core::def::{CreatureDef, IntentKind};
use thrum_core::intent::MotorIntent;
use thrum_core::skeleton::Skeleton;
use thrum_core::world::Terrain;
use thrum_motor::{Motor, MotorCtx, MotorOutput};

const TANSY: &str = include_str!("../../../creatures/tansy_parts.json");
const DT: f32 = 1.0 / 60.0;

fn tansy() -> (CreatureDef, Skeleton) {
    let mut def: CreatureDef = serde_json::from_str(TANSY).expect("shipped creature parses");
    def.morphology.cell_size = 0.012;
    let _ = def.set_param("ear.thickness", 0.02);
    let skel = thrum_rig::build_skeleton(&thrum_morph::resolve(&def));
    (def, skel)
}

fn run(motor: &mut Motor, skel: &Skeleton, n: usize, speed: f32, leap_at: Option<usize>) -> Vec<MotorOutput> {
    let target = Vec3::new(0.0, 0.0, 400.0);
    (0..n)
        .map(|i| {
            let intent = MotorIntent {
                kind: IntentKind::Approach,
                intent_id: "approach".into(),
                focus: Some(target),
                move_target: Some(target),
                speed,
                standoff: 0.3,
                leap: Some(i) == leap_at,
                ..Default::default()
            };
            motor.tick(skel, &MotorCtx { dt: DT, intent: &intent, terrain: &Terrain::Flat, obstacles: &[], light: 1.0 })
        })
        .collect()
}

/// A galloping jump on the estimated body, from the request to the hand-back.
fn gallop_jump(scale_tau: f32) -> (Motor, Vec<MotorOutput>) {
    let (def, skel) = tansy();
    let mut motor = Motor::new(&skel, &def.motor, 7, Vec3::ZERO, 0.0).expect("motor");
    if scale_tau != 1.0 {
        let m = motor.trunk_mass().clone();
        let tau: Vec<[f32; 3]> = motor.leg_tau().iter().map(|t| t.map(|v| v * scale_tau)).collect();
        motor.set_body(m, &tau);
    }
    run(&mut motor, &skel, 360, 1.0, None);
    let outs = run(&mut motor, &skel, 90, 1.0, Some(0));
    (motor, outs)
}

fn at(outs: &[MotorOutput], name: &str) -> Option<usize> {
    outs.iter().position(|o| o.diag.events.iter().any(|e| e == name))
}

/// The trunk's motion comes from gravity and the contacts alone: over the whole dynamic span its
/// momentum changes by exactly the feet's and the body's contact impulses plus gravity's; in the
/// flight, with nothing touching, it falls at g and its angular momentum holds.
#[test]
fn the_dynamic_trunk_moves_only_by_gravity_and_its_contacts() {
    let (motor, outs) = gallop_jump(1.0);
    let m = motor.trunk_mass().mass;
    let dynamic: Vec<&thrum_motor::TrunkDiag> = outs.iter().filter_map(|o| o.diag.trunk.as_ref()).collect();
    assert!(dynamic.len() > 10, "the trunk was dynamic for {} ticks", dynamic.len());
    let mut residual = 0.0f32;
    for w in dynamic.windows(2) {
        let j = w[1].impulse.iter().fold(Vec3::ZERO, |a, b| a + *b) + w[1].body_impulse;
        let dp = (w[1].linvel - w[0].linvel) * m;
        residual = residual.max((dp - j - Vec3::new(0.0, -9.81 * m * DT, 0.0)).length());
    }
    assert!(residual < 1e-3 * m, "momentum changed by {residual} N s more than the impulses explain");
    let (take, land) = (at(&outs, "leap:takeoff").expect("takes off"), at(&outs, "leap:landing").expect("lands"));
    assert!(land > take + 3, "the flight lasted {} ticks", land - take);
    for k in take + 1..land {
        let (a, b) = (outs[k - 1].diag.trunk.as_ref().unwrap(), outs[k].diag.trunk.as_ref().unwrap());
        if b.body_impulse.length() > 1e-4 {
            continue;
        }
        assert!(b.force.iter().all(|f| *f == Vec3::ZERO), "a contact force in the flight");
        let ay = (b.linvel.y - a.linvel.y) / DT;
        assert!((ay + 9.81).abs() < 0.05, "vertical acceleration {ay} in the flight");
        assert!((Vec3::new(b.linvel.x, 0.0, b.linvel.z) - Vec3::new(a.linvel.x, 0.0, a.linvel.z)).length() < 1e-4, "horizontal velocity changed in the flight");
        let (la, lb) = (a.angvel, b.angvel);
        assert!((lb - la).length() < 0.05 * la.length().max(0.2), "the spin changed in the flight: {la} to {lb}");
    }
}

/// Every contact force is one the contact can carry: pushing, inside the friction cone.
#[test]
fn contact_forces_only_push_and_never_slip() {
    let (_, outs) = gallop_jump(1.0);
    for o in &outs {
        let Some(t) = &o.diag.trunk else { continue };
        for f in &t.force {
            assert!(f.y >= -1e-3, "a foot pulled: {f}");
            assert!(Vec3::new(f.x, 0.0, f.z).length() <= thrum_motor::motor::PAW_FRICTION * f.y + 1e-2, "a foot slipped: {f}");
        }
    }
}

/// The height is the legs' to deliver, not the controller's to guarantee: the same request on
/// legs with half the muscle torque leaves the ground slower.
#[test]
fn weaker_legs_take_off_slower_for_the_same_request() {
    let vy = |outs: &[MotorOutput]| at(outs, "leap:takeoff").and_then(|i| outs[i].diag.trunk.as_ref()).map(|t| t.linvel.y);
    let (_, strong) = gallop_jump(1.0);
    let (_, weak) = gallop_jump(0.5);
    let (s, w) = (vy(&strong).expect("strong legs take off"), vy(&weak).unwrap_or(f32::NEG_INFINITY));
    assert!(s > 0.3, "strong legs left the ground at {s} m/s");
    assert!(w < s - 0.1, "half-strength legs left at {w} m/s against {s} m/s");
}

/// The dynamic trunk replays exactly.
#[test]
fn the_dynamic_jump_is_deterministic() {
    let (a, oa) = gallop_jump(1.0);
    let (b, ob) = gallop_jump(1.0);
    let (mut ha, mut hb) = (thrum_core::hash::StateHasher::new(), thrum_core::hash::StateHasher::new());
    a.hash(&mut ha);
    b.hash(&mut hb);
    assert_eq!(ha.finish(), hb.finish(), "two runs ended in different states");
    assert_eq!(
        oa.iter().map(|o| o.diag.trunk.as_ref().map(|t| t.com)).collect::<Vec<_>>(),
        ob.iter().map(|o| o.diag.trunk.as_ref().map(|t| t.com)).collect::<Vec<_>>()
    );
}

/// A jump the legs cannot deliver is not forced: with a fifth of the muscle torque the controller
/// either declines it (`leap:infeasible`) or leaves the ground slowly, and whatever happens to
/// the body is accounted for by its contacts and gravity.
#[test]
fn an_infeasible_jump_adapts_instead_of_failing() {
    let (_, outs) = gallop_jump(0.2);
    let declined = at(&outs, "leap:infeasible").is_some();
    let took_off = at(&outs, "leap:takeoff").and_then(|i| outs[i].diag.trunk.as_ref()).map(|t| t.linvel.y);
    assert!(declined || took_off.unwrap_or(0.0) < 0.5, "weak legs launched at {took_off:?} m/s");
    // Legs this weak cannot carry a galloping body at all; if it goes down, it goes down by
    // contacts and gravity alone, and the creature carries on.
    let (motor, _) = gallop_jump(0.2);
    let m = motor.trunk_mass().mass;
    let dynamic: Vec<&thrum_motor::TrunkDiag> = outs.iter().filter_map(|o| o.diag.trunk.as_ref()).collect();
    for w in dynamic.windows(2) {
        let j = w[1].impulse.iter().fold(Vec3::ZERO, |a, b| a + *b) + w[1].body_impulse;
        let r = ((w[1].linvel - w[0].linvel) * m - j - Vec3::new(0.0, -9.81 * m * DT, 0.0)).length();
        assert!(r < 1e-3 * m, "momentum residual {r}");
    }
    assert!(outs.iter().all(|o| o.root.t.is_finite()), "the state went non-finite");
    assert!(outs.last().is_some_and(|o| !o.feedback.leaping), "the jump never ended");
}

/// Hand-over to the dynamic trunk and back keeps the body where it was and moving as it moved:
/// across those ticks the centre of mass moves by its velocity, not by a jump.
#[test]
fn authority_changes_keep_position_and_velocity_continuous() {
    let (_, outs) = gallop_jump(1.0);
    for name in ["leap:gather", "leap:done"] {
        let i = at(&outs, name).unwrap_or_else(|| panic!("no {name}"));
        for k in i.max(1)..(i + 2).min(outs.len()) {
            let (a, b) = (outs[k - 1].diag.com, outs[k].diag.com);
            let step = (b - a).length();
            assert!(step < 6.0 * DT, "the centre of mass jumped {step} m in a tick around {name}");
        }
    }
}

/// The same controller on a different body plan: the biped Quill asked to jump from a run
/// either jumps or declines, and its momentum is accounted for by contacts and gravity alone.
#[test]
fn a_biped_jump_is_handled_by_the_same_controller() {
    const QUILL: &str = include_str!("../../../creatures/quill.json");
    let mut def: CreatureDef = serde_json::from_str(QUILL).expect("quill parses");
    def.morphology.cell_size = 0.012;
    let skel = thrum_rig::build_skeleton(&thrum_morph::resolve(&def));
    let mut motor = Motor::new(&skel, &def.motor, 3, Vec3::ZERO, 0.0).expect("motor");
    run(&mut motor, &skel, 240, 1.0, None);
    let outs = run(&mut motor, &skel, 120, 1.0, Some(0));
    assert!(at(&outs, "leap:gather").is_some(), "the biped never gathered");
    assert!(at(&outs, "leap:takeoff").is_some() || at(&outs, "leap:infeasible").is_some(), "the jump neither happened nor was declined");
    let m = motor.trunk_mass().mass;
    let dynamic: Vec<&thrum_motor::TrunkDiag> = outs.iter().filter_map(|o| o.diag.trunk.as_ref()).collect();
    for w in dynamic.windows(2) {
        let j = w[1].impulse.iter().fold(Vec3::ZERO, |a, b| a + *b) + w[1].body_impulse;
        let r = ((w[1].linvel - w[0].linvel) * m - j - Vec3::new(0.0, -9.81 * m * DT, 0.0)).length();
        assert!(r < 1e-3 * m, "momentum residual {r}");
    }
    assert!(outs.iter().all(|o| o.root.t.is_finite()), "the biped's state went non-finite");
}
