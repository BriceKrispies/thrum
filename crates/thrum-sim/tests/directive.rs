//! Directives in the simulation: a drive installed by a stimulus shapes the creature, survives
//! a snapshot taken mid-drive with the same state hash, and reproduces on replay. Tansy at the
//! coarse test resolution, as in the determinism tests.
use thrum_core::def::CreatureDef;
use thrum_core::directive::Drive;
use thrum_core::world::StimulusKind;
use thrum_core::Vec3;
use thrum_mind::directive::translate;
use thrum_sim::{replay, World};

const TANSY: &str = include_str!("../../../creatures/tansy_parts.json");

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

fn trot() -> Drive {
    let mut d = translate("trot").expect("trot translates").drive;
    d.id = "trot".into();
    d
}

fn direct(creature: &str, drive: Option<Drive>) -> StimulusKind {
    StimulusKind::Direct { creature: creature.into(), drive }
}

fn drives_of(w: &World) -> usize {
    w.creature("tansy").expect("tansy is loaded").mind.state().drives.len()
}

#[test]
fn a_directive_is_applied_at_the_next_tick() {
    let mut w = world_with_tansy();
    w.inject(direct("tansy", Some(trot())));
    assert_eq!(drives_of(&w), 0, "nothing changes until a tick runs");
    w.step();
    assert_eq!(drives_of(&w), 1);
    assert!(w.trace.iter().any(|e| e.kind == "drive.start" && e.creature == "tansy"));
    assert!(w.trace.iter().any(|e| e.kind == "stimulus.direct"));
}

#[test]
fn a_directive_for_an_unknown_creature_is_refused_and_traced() {
    let mut w = world_with_tansy();
    let before = w.state_hash();
    w.inject(direct("nobody", Some(trot())));
    w.step();
    assert!(w.trace.iter().any(|e| e.kind == "stimulus.direct_rejected"));
    assert_eq!(drives_of(&w), 0);
    assert_ne!(w.state_hash(), before, "the tick still advanced");
}

#[test]
fn a_snapshot_taken_mid_drive_restores_to_the_same_hash() {
    let mut w = world_with_tansy();
    w.inject(direct("tansy", Some(trot())));
    w.advance(120);
    assert_eq!(drives_of(&w), 1, "the drive is in force when the snapshot is taken");
    let snap = w.snapshot();
    assert_eq!(snap.creatures[0].mind.drives.len(), 1, "the drive is in the snapshot");
    let (mut back, _notes) = World::from_snapshot(&snap).expect("restores");
    assert_eq!(back.state_hash(), w.state_hash(), "the restored world has the same hash");
    w.advance(60);
    back.advance(60);
    assert_eq!(back.state_hash(), w.state_hash(), "and the two stay identical");
}

#[test]
fn a_recording_with_directives_replays_to_the_same_hashes() {
    let mut w = world_with_tansy();
    w.start_recording();
    w.inject_at(30, direct("tansy", Some(trot())));
    w.advance(120);
    w.inject(direct("tansy", None));
    w.advance(60);
    let rec = w.stop_recording().expect("a recording was active");
    let (_, report) = replay(&rec, &[]).expect("replays");
    assert_eq!(report.diverged_at, None, "the drive replays exactly");
}

#[test]
fn clearing_drives_returns_the_creature_to_its_own_mind() {
    let mut w = world_with_tansy();
    w.inject(direct("tansy", Some(trot())));
    w.advance(30);
    w.inject(direct("tansy", None));
    w.advance(2);
    assert_eq!(drives_of(&w), 0);
    assert!(w.trace.iter().any(|e| e.kind == "drive.done" && e.data["reason"] == "cleared"));
}

#[test]
fn steering_still_overrides_a_drive() {
    let mut w = world_with_tansy();
    w.inject(direct("tansy", Some(trot())));
    w.inject(StimulusKind::Steer { creature: "tansy".into(), to: Some(Vec3::new(0.0, 0.0, 1.0)), speed: 0.3 });
    w.advance(5);
    let c = w.creature("tansy").expect("tansy is loaded");
    assert_eq!(c.intent.move_target, Some(Vec3::new(0.0, 0.0, 1.0)), "the steer target wins over the drive");
    assert!((c.intent.speed - 0.3).abs() < 1e-6, "and its pace: {}", c.intent.speed);
}
