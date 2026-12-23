//! Physics mode (docs/physics.md, section 5) on the generated serpent: the physical state is part
//! of the world state, so recordings replay exactly and snapshots resume exactly, and the Backflip
//! intent plays the creature's learnt `flip` skill (or says that there is none).
use std::path::Path;
use thrum_core::def::{CreatureDef, IntentKind};
use thrum_core::hash::hash_json;
use thrum_core::Vec3;
use thrum_physics::{Achievement, Goal, Skill, SkillCache};
use thrum_sim::{replay_in, World, WorldSnapshot};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const ID: &str = "serpent";

/// The serpent set to realistic physics, generated at low quality with small textures.
fn serpent_def() -> CreatureDef {
    let text = std::fs::read_to_string(Path::new(ROOT).join("creatures/serpent.json")).expect("read serpent");
    let mut v: serde_json::Value = serde_json::from_str(&text).expect("parse serpent");
    v["generator"]["quality"] = "low".into();
    v["generator"]["texture_size"] = 64.into();
    v["motor"]["physicality"] = "realistic".into();
    let def: CreatureDef = serde_json::from_value(v).expect("serpent definition");
    assert!(def.motor.physicality.runs_physical_body(), "the test runs the serpent as a physical body");
    def
}

/// A world with the serpent and an empty skill library (whatever is on disk).
fn world() -> World {
    let mut w = World::new();
    w.set_asset_root(ROOT);
    w.add_creature(serpent_def(), Vec3::ZERO, 0.0).expect("serpent builds");
    let c = w.creature_mut(ID).expect("serpent");
    let ph = c.physics.as_mut().expect("the serpent has a physical body");
    ph.library = SkillCache::default();
    w
}

/// (a) A recording of a physics creature replays with every state hash matching.
#[test]
fn a_physics_recording_replays_exactly() {
    let mut w = world();
    w.start_recording();
    w.advance(300);
    let live = w.state_hash();
    let rec = w.stop_recording().expect("recording");
    let (replayed, report) = replay_in(&rec, &[], Path::new(ROOT)).expect("replay");
    println!("replay: {} ticks, {} checkpoints, diverged at {:?}, notes {:?}", report.ticks, report.checkpoints, report.diverged_at, report.notes);
    assert!(report.notes.is_empty(), "the replay could not carry all state over: {:?}", report.notes);
    assert_eq!(report.diverged_at, None, "the replay diverged");
    assert_eq!(replayed.state_hash(), live, "the replay ended in a different state");
    let c = replayed.creature(ID).expect("serpent");
    assert!(c.physics.is_some(), "the replayed serpent lost its body");
}

/// (b) A snapshot taken mid-run (through JSON) resumes to the same final state.
#[test]
fn a_physics_snapshot_resumes_exactly() {
    let mut w = world();
    w.advance(120);
    let snap = w.snapshot();
    let snap: WorldSnapshot = serde_json::from_str(&serde_json::to_string(&snap).expect("serialize")).expect("deserialize");
    assert!(snap.creatures[0].physics.is_some(), "the snapshot carries no physical state");
    w.advance(120);
    let (mut resumed, notes) = World::from_snapshot_in(&snap, Path::new(ROOT)).expect("restore");
    assert!(notes.is_empty(), "restore notes: {notes:?}");
    resumed.advance(120);
    assert_eq!(resumed.state_hash(), w.state_hash(), "the resumed run ended in a different state");
}

/// Raise the serpent's urge to play until the mind picks the Backflip intent; returns the tick.
fn force_backflip(w: &mut World) -> u64 {
    for _ in 0..240 {
        let c = w.creature_mut(ID).expect("serpent");
        if c.intent.kind == IntentKind::Backflip {
            return w.tick;
        }
        let mut st = c.mind.state().clone();
        st.playfulness = 1.0;
        c.mind.restore(st);
        w.step();
    }
    panic!("the mind never chose the Backflip intent");
}

fn has_event(w: &World, kind: &str) -> bool {
    w.trace.iter().any(|e| e.creature == ID && e.kind == kind)
}

/// (c) Without a skill the Backflip intent reports `physics.no_skill` and does not flip; with a
/// fitting `flip` skill in the library it plays it: `flipping` is true while it plays, then the
/// body is handed back to tracking.
#[test]
fn the_backflip_intent_plays_the_flip_skill_or_reports_none() {
    let mut w = world();
    force_backflip(&mut w);
    w.advance(2);
    assert!(has_event(&w, "physics.no_skill"), "no `physics.no_skill` event without a skill");
    assert!(!w.creature(ID).expect("serpent").feedback.flipping, "flipping without a skill");

    // A short synthetic skill for this body: bend every joint a little and hold.
    let c = w.creature_mut(ID).expect("serpent");
    let desc = c.assets.physics.clone().expect("body description");
    let nj = desc.joints.len();
    let skill = Skill {
        goal: Goal::Flip,
        seed: 1,
        budget: 0,
        evaluations: 0,
        desc_hash: hash_json(&desc),
        keyframes: 2,
        duration: 0.3,
        tail: 0.2,
        settle: 0.0,
        params: Vec::new(),
        score: 1.0,
        achievement: Achievement::default(),
        rest_score: 0.0,
        keys: vec![vec![Vec3::new(0.2, 0.0, 0.0); nj], vec![Vec3::new(0.0, 0.0, 0.2); nj]],
    };
    let ticks = skill.ticks();
    let ph = c.physics.as_mut().expect("body");
    ph.library.insert(skill);
    ph.goal_done = false;
    // The intent is still Backflip (the urge is unspent), so the skill starts on the next tick.
    w.step();
    assert!(has_event(&w, "physics.skill_start"), "the skill did not start");
    let mut flipping_ticks = 0;
    for _ in 0..ticks + 5 {
        if w.creature(ID).expect("serpent").feedback.flipping {
            flipping_ticks += 1;
        }
        w.step();
    }
    assert!(has_event(&w, "physics.skill_end"), "the skill did not finish");
    assert!(flipping_ticks + 2 >= ticks, "flipping was reported for {flipping_ticks} of the skill's {ticks} ticks");
    let c = w.creature(ID).expect("serpent");
    assert!(!c.feedback.flipping, "still flipping after the skill ended");
    assert!(c.physics.as_ref().expect("body").playback.is_none(), "the playback did not hand back control");
    assert!(c.skin_matrices().iter().all(|m| m.to_cols_array().iter().all(|x| x.is_finite())));
}
