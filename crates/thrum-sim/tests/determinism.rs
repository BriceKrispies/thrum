//! Simulation determinism, record and replay, snapshots, transactional edits, dependency
//! aware rebuilds and undo, all on Tansy at the coarse test resolution.
use thrum_core::def::CreatureDef;
use thrum_core::world::{ObjectKind, StimulusKind, WorldObject};
use thrum_core::Vec3;
use thrum_sim::{compare, replay, Override, World};

const TANSY: &str = include_str!("../../../creatures/tansy_parts.json");

/// Tansy at the coarse test resolution; the shipped ear thickness is too thin for a
/// 0.012 m cell, so it is thickened here.
fn coarse_tansy() -> CreatureDef {
    let mut def: CreatureDef = serde_json::from_str(TANSY).expect("shipped creature parses");
    def.id = "tansy".into();
    def.morphology.cell_size = 0.012;
    def.set_param("ear.thickness", 0.02).expect("ear.thickness in bounds");
    def
}

fn world_with_tansy() -> World {
    let mut w = World::new();
    w.add_creature(coarse_tansy(), Vec3::ZERO, 0.0).expect("creature builds");
    w
}

fn ball_1_7_m_ahead() -> StimulusKind {
    StimulusKind::ObjectAppear {
        object: WorldObject {
            id: "ball".into(),
            kind: ObjectKind::Ball,
            pos: Vec3::new(0.0, 0.0, 1.7),
            vel: Vec3::ZERO,
            radius: 0.05,
            color: [0.2, 0.5, 0.9],
            solid: false,
            target: None,
            speed: 0.0,
        },
    }
}

#[test]
fn identical_worlds_with_identical_stimuli_stay_identical() {
    let mut a = world_with_tansy();
    let mut b = world_with_tansy();
    a.inject_at(60, ball_1_7_m_ahead());
    b.inject_at(60, ball_1_7_m_ahead());
    a.advance(600);
    b.advance(600);
    assert_eq!(a.state_hash(), b.state_hash(), "two identical runs diverged");
}

#[test]
fn recording_replays_to_the_same_final_state() {
    let mut w = world_with_tansy();
    w.start_recording();
    w.inject_at(60, ball_1_7_m_ahead());
    w.advance(600);
    let rec = w.stop_recording().expect("a recording was active");

    let (replayed, report) = replay(&rec, &[]).expect("replay runs");
    assert_eq!(report.diverged_at, None, "replay diverged from the recording");
    assert!(report.checkpoints > 10, "only {} checkpoints recorded", report.checkpoints);
    assert_eq!(replayed.state_hash(), w.state_hash(), "replayed final state differs from the original");
}

#[test]
fn personality_override_changes_the_outcome() {
    let mut w = world_with_tansy();
    w.start_recording();
    w.inject_at(60, ball_1_7_m_ahead());
    w.advance(600);
    let rec = w.stop_recording().expect("a recording was active");

    let overrides = [
        Override { creature: "tansy".into(), path: "personality.caution".into(), value: 0.95 },
        Override { creature: "tansy".into(), path: "personality.confidence".into(), value: 0.05 },
    ];
    let (bold, _) = replay(&rec, &overrides).expect("replay with overrides runs");
    assert_ne!(bold.state_hash(), w.state_hash(), "personality override did not change the final state");
    let diff = compare(&w.history[0], &bold.history[0]);
    assert!(diff.different, "behaviour histories are indistinguishable under a personality change");
}

#[test]
fn snapshot_round_trip_resumes_identically() {
    let mut w = world_with_tansy();
    w.inject_at(60, ball_1_7_m_ahead());
    w.advance(300);

    let json = serde_json::to_string(&w.snapshot()).expect("snapshot serializes");
    let restored: thrum_sim::WorldSnapshot = serde_json::from_str(&json).expect("snapshot parses");
    let (mut resumed, notes) = World::from_snapshot(&restored).expect("snapshot restores");
    assert!(notes.is_empty(), "restore reported notes: {notes:?}");
    assert_eq!(resumed.state_hash(), w.state_hash(), "restored state differs from the original");

    w.advance(200);
    resumed.advance(200);
    assert_eq!(resumed.state_hash(), w.state_hash(), "restored world diverged after 200 more ticks");
}

#[test]
fn rejected_morphology_edit_leaves_the_creature_untouched() {
    let mut w = world_with_tansy();
    let (head_before, verts_before) = {
        let c = w.creature("tansy").expect("tansy");
        (c.revisions.head().id.clone(), c.assets.mesh.vertices.len())
    };

    assert!(w.set_param("tansy", "ear.length", 99.0, "test").is_err(), "ear.length = 99 was accepted");

    // Bypass the bounds check in set_param so the candidate reaches the revision store.
    let mut bad = w.creature("tansy").expect("tansy").def.clone();
    let ear = bad.morphology.parts.iter_mut().find(|p| p.id == "ear").expect("ear part");
    ear.params.insert("length".into(), 99.0);
    assert!(w.apply_def("tansy", bad, "out of bounds", "test", vec!["ear.length".into()]).is_err());

    let c = w.creature("tansy").expect("tansy");
    assert_eq!(c.revisions.head().id, head_before, "a rejected edit moved the head revision");
    assert_eq!(c.assets.mesh.vertices.len(), verts_before, "a rejected edit changed the mesh");
    assert!(c.revisions.rejected().next().is_some(), "the rejected candidate was not kept for inspection");
}

#[test]
fn valid_morphology_edit_rebuilds_geometry_and_keeps_policy() {
    let mut w = world_with_tansy();
    let report = w.set_param("tansy", "ear.length", 0.13, "test").expect("valid edit applies");
    let rebuilt: Vec<&str> = report.rebuilt.iter().map(|(n, _)| n.as_str()).collect();
    assert!(rebuilt.contains(&"surface"), "surface not rebuilt: {rebuilt:?}");
    assert!(rebuilt.contains(&"skeleton"), "skeleton not rebuilt: {rebuilt:?}");
    assert!(report.untouched.iter().any(|n| n == "policy"), "policy was not left untouched: {:?}", report.untouched);
}

#[test]
fn personality_edit_rebuilds_only_the_mind_config() {
    let mut w = world_with_tansy();
    let version = w.creature("tansy").expect("tansy").mesh_version;
    let report = w.set_param("tansy", "personality.caution", 0.7, "test").expect("valid edit applies");
    let rebuilt: Vec<&str> = report.rebuilt.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(rebuilt, vec!["mind_config"], "a personality edit rebuilt more than the mind config");
    assert_eq!(w.creature("tansy").expect("tansy").mesh_version, version, "a personality edit changed the mesh");
}

#[test]
fn material_edit_repaints_without_touching_geometry() {
    let mut w = world_with_tansy();
    let before = w.creature("tansy").expect("tansy").mesh_version;
    let mut def = w.creature("tansy").expect("tansy").def.clone();
    def.materials.eye.iris = [0.1, 0.4, 0.2];
    let report = w.apply_def("tansy", def, "iris colour", "test", vec!["materials.eye.iris".into()]).expect("material edit applies");

    let rebuilt: Vec<&str> = report.rebuilt.iter().map(|(n, _)| n.as_str()).collect();
    for name in ["paint", "look", "gpu_mesh"] {
        assert!(rebuilt.contains(&name), "`{name}` not rebuilt: {rebuilt:?}");
    }
    assert!(!rebuilt.contains(&"surface") && !rebuilt.contains(&"skeleton"), "geometry rebuilt for a colour edit: {rebuilt:?}");
    assert!(w.creature("tansy").expect("tansy").mesh_version > before, "mesh_version not bumped by a colour edit");
}

#[test]
fn morphology_edit_mid_run_does_not_disturb_simulation_state() {
    let mut w = world_with_tansy();
    w.advance(100);
    let (tick, pos, arousal) = {
        let c = w.creature("tansy").expect("tansy");
        (w.tick, c.motor.state().pos, c.mind.state().arousal)
    };

    w.set_param("tansy", "ear.length", 0.13, "test").expect("valid edit applies");

    let c = w.creature("tansy").expect("tansy");
    assert_eq!(w.tick, tick, "the edit advanced the clock");
    assert_eq!(c.motor.state().pos, pos, "the edit moved the creature");
    assert_eq!(c.mind.state().arousal, arousal, "the edit changed arousal");
}

#[test]
fn undo_restores_the_exact_mesh() {
    let mut w = world_with_tansy();
    let c = w.creature_mut("tansy").expect("tansy");
    let before = c.assets.mesh.vertices.clone();
    c.set_param("ear.length", 0.13, "test").expect("valid edit applies");
    assert!(c.assets.mesh.vertices != before, "the edit did not change the mesh");

    c.undo().expect("there is a revision to undo to");
    assert!(c.assets.mesh.vertices == before, "undo did not restore the pre-edit vertex buffer");
}
