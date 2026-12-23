//! Behaviour of the generated-creature performer, built from the Ontogen quadruped.

use glam::Vec3;
use thrum_core::def::IntentKind;
use thrum_core::intent::MotorIntent;
use thrum_core::skeleton::{BoneRole, Pose};
use thrum_gen_perform_bridge::{PerformState, Performer};

fn flat(_: f32, _: f32) -> f32 {
    0.0
}

struct Fixture {
    generated: thrum_gen::Generated,
    bridged: thrum_gen_bridge::Bridged,
}

fn fixture() -> Fixture {
    let spec: thrum_gen::GenSpec = serde_json::from_value(serde_json::json!({
        "species": "assets/gen/species/quadruped.json",
        "seed": 42,
        "quality": "low",
        "texture_size": 256,
    }))
    .expect("spec");
    let mut generator = thrum_gen::Generator::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let generated = generator.generate(&spec).expect("generate");
    let bridged = thrum_gen_bridge::bridge(&generated.graph, &generated.mesh, &generated.rig).expect("bridge");
    Fixture { generated, bridged }
}

fn performer(f: &Fixture) -> Performer {
    Performer::new(&f.generated, &f.bridged, 42).expect("performer")
}

fn idle() -> MotorIntent {
    MotorIntent::default()
}

fn walk_to(target: Vec3) -> MotorIntent {
    MotorIntent { kind: IntentKind::Approach, intent_id: "walk".into(), move_target: Some(target), speed: 0.5, standoff: 0.3, ..MotorIntent::default() }
}

fn look_left() -> MotorIntent {
    MotorIntent { focus: Some(Vec3::new(1.0, 0.25, 0.0)), attention: 1.0, ..MotorIntent::default() }
}

fn finite_pose(pose: &Pose) -> bool {
    pose.local.iter().all(|x| x.t.is_finite() && x.r.is_finite())
}

#[test]
fn idle_is_finite_and_covers_every_bone() {
    let f = fixture();
    let mut p = performer(&f);
    let bones = f.bridged.skeleton.bones.len();
    let mut last = None;
    for _ in 0..300 {
        let frame = p.step(&idle(), &flat);
        assert!(finite_pose(&frame.pose));
        assert_eq!(frame.pose.local.len(), bones);
        last = Some(frame);
    }
    assert!(last.is_some());
}

#[test]
fn walk_moves_forward_and_arrives() {
    let f = fixture();
    let mut p = performer(&f);
    let intent = walk_to(Vec3::new(0.0, 0.0, 2.0));
    let start_z = p.step(&intent, &flat).feedback.pos.z;
    let mut arrived = false;
    let mut z = start_z;
    for _ in 0..1200 {
        let frame = p.step(&intent, &flat);
        z = frame.root.t.z;
        if frame.feedback.arrived {
            arrived = true;
            break;
        }
    }
    assert!(z > start_z, "root z did not increase: {start_z} -> {z}");
    assert!(arrived, "no arrival within 1200 ticks");
}

#[test]
#[ignore = "WG-4765: the look intention produces no head yaw through the bridge"]
fn focus_to_the_left_turns_the_head_towards_plus_x() {
    let f = fixture();
    let head = f.bridged.skeleton.find_role(BoneRole::Head).expect("head bone");
    let mut p = performer(&f);
    let rest_frame = p.step(&idle(), &flat);
    let forward_at = |frame: &thrum_gen_perform_bridge::PerformFrame| {
        let world = frame.pose.world(&f.bridged.skeleton);
        let xf = world[head];
        xf.r * Vec3::Z
    };
    let before = forward_at(&rest_frame);
    let mut after = before;
    let mut notes = Vec::new();
    let mut gait = String::new();
    let mut moved = 0usize;
    for _ in 0..240 {
        let fr = p.step(&look_left(), &flat);
        after = forward_at(&fr);
        moved = fr.pose.local.iter().zip(&rest_frame.pose.local).filter(|(a, b)| a.r.angle_between(b.r) > 1e-4).count();
        gait = fr.gait.clone();
        for n in fr.notes {
            if !notes.contains(&n) {
                notes.push(n);
            }
        }
    }
    assert!(after.x > before.x, "head forward {before:?} -> {after:?}; gait {gait}; {moved} bones moved; notes {notes:#?}");
}

#[test]
fn same_seed_and_inputs_give_identical_hashes() {
    let f = fixture();
    let mut a = performer(&f);
    let mut b = performer(&f);
    let intent = walk_to(Vec3::new(1.0, 0.0, 1.5));
    for tick in 0..600 {
        a.step(&intent, &flat);
        b.step(&intent, &flat);
        if tick % 60 == 59 {
            assert_eq!(a.hash(), b.hash(), "hashes diverge at tick {tick}");
        }
    }
}

#[test]
fn restored_state_continues_identically() {
    let f = fixture();
    let intent = walk_to(Vec3::new(0.0, 0.0, 2.0));
    let mut original = performer(&f);
    for _ in 0..300 {
        original.step(&intent, &flat);
    }
    let json = serde_json::to_string(&original.state()).expect("serialise");
    let state: PerformState = serde_json::from_str(&json).expect("deserialise");

    let mut restored = performer(&f);
    restored.restore(&state).expect("restore");
    assert_eq!(restored.hash(), original.hash());
    for tick in 0..300 {
        original.step(&intent, &flat);
        restored.step(&intent, &flat);
        if tick % 60 == 59 {
            assert_eq!(original.hash(), restored.hash(), "hashes diverge {tick} ticks after restore");
        }
    }
}
