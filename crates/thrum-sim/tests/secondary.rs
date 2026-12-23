//! Physicality setting and the secondary-motion layer of animated creatures: loading and
//! migration, lag behind an accelerating body and settling, determinism, snapshots and replay.
use std::path::Path;
use thrum_core::def::{CreatureDef, Physicality};
use thrum_core::math::Xf;
use thrum_core::skeleton::Pose;
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_sim::secondary::{Secondary, SoftKind};
use thrum_sim::{replay_in, World, WorldSnapshot};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const TANSY: &str = include_str!("../../../creatures/tansy.json");
const QUILL: &str = include_str!("../../../creatures/quill.json");
const SERPENT: &str = include_str!("../../../creatures/serpent.json");
const ID: &str = "tansy";

/// Tansy with a cheap generator quality.
fn tansy_def() -> CreatureDef {
    let mut v: serde_json::Value = serde_json::from_str(TANSY).expect("tansy parses");
    v["generator"]["quality"] = "low".into();
    v["generator"]["texture_size"] = 64.into();
    serde_json::from_value(v).expect("tansy definition")
}

fn world() -> World {
    let mut w = World::new();
    w.set_asset_root(ROOT);
    w.add_creature(tansy_def(), Vec3::ZERO, 0.0).expect("tansy builds");
    w
}

#[test]
fn shipped_creatures_load_animated() {
    for (name, text) in [("tansy", TANSY), ("quill", QUILL), ("serpent", SERPENT)] {
        let def: CreatureDef = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(def.motor.physicality, Physicality::Animated, "{name}");
    }
}

#[test]
fn old_physics_flag_loads_as_realistic_and_animated_files_stay_unchanged() {
    let mut v: serde_json::Value = serde_json::from_str(TANSY).expect("parse");
    v["motor"]["physics"] = true.into();
    let def: CreatureDef = serde_json::from_value(v).expect("old file parses");
    assert_eq!(def.motor.physicality, Physicality::Realistic);
    let back = serde_json::to_value(&def).expect("serialise");
    assert_eq!(back["motor"]["physicality"], "realistic");
    assert!(back["motor"].get("physics").is_none());

    let animated: CreatureDef = serde_json::from_str(TANSY).expect("parse");
    let out = serde_json::to_value(&animated).expect("serialise");
    assert!(out["motor"].get("physicality").is_none(), "animated is omitted");
    assert!(out["motor"].get("secondary").is_none(), "default secondary tuning is omitted");

    let mut v: serde_json::Value = serde_json::from_str(TANSY).expect("parse");
    v["motor"] = serde_json::json!({"physics": true, "physicality": "animated"});
    let def: CreatureDef = serde_json::from_value(v).expect("parse");
    assert_eq!(def.motor.physicality, Physicality::Animated, "an explicit physicality wins over the old flag");
}

/// World-space tip and rotation of every soft bone for `pose` under `root`.
fn tips(sec: &Secondary, c: &thrum_sim::Creature, root: &Xf, pose: &Pose) -> Vec<(Vec3, Quat)> {
    let world = pose.world(&c.assets.skeleton);
    sec.soft_bones()
        .iter()
        .map(|s| {
            let w = root.mul(&world[s.bone]);
            (w.point(Vec3::new(0.0, s.length, 0.0)), w.r)
        })
        .collect()
}

#[test]
fn soft_parts_lag_a_sideways_push_then_settle() {
    let w = world();
    let c = w.creature(ID).expect("tansy");
    let skel = &c.assets.skeleton;
    let mut sec = c.secondary.clone();
    let kinds: Vec<SoftKind> = sec.soft_bones().iter().map(|s| s.kind).collect();
    assert!(kinds.contains(&SoftKind::Ear) && kinds.contains(&SoftKind::Tail), "tansy has soft ears and a tail: {kinds:?}");
    let rest = skel.rest_pose();
    // The animated pose is the rest pose, held. The body is pushed sideways at 6 m/s^2 for 0.3 s
    // and braked for 0.3 s.
    let dt = 1.0 / 60.0;
    let (mut x, mut v) = (0.0f32, 0.0f32);
    let n = sec.soft_bones().len();
    let mut peak = vec![0.0f32; n];
    let mut last = vec![0.0f32; n];
    for tick in 0..(60 * 3) {
        let t = tick as f32 * dt;
        let a = if t < 0.3 {
            6.0
        } else if t < 0.6 {
            -6.0
        } else {
            0.0
        };
        v += a * dt;
        x += v * dt;
        let root = Xf::new(Vec3::new(x, 0.0, 0.0), Quat::IDENTITY);
        let mut pose = rest.clone();
        sec.apply(skel, &root, &mut pose, &Terrain::Flat);
        let kin = tips(&sec, c, &root, &rest);
        let act = tips(&sec, c, &root, &pose);
        for (i, (k, a)) in kin.iter().zip(&act).enumerate() {
            let lag = k.1.angle_between(a.1);
            assert!(a.0.y >= -1e-3, "a soft tip went below the ground: {:?}", a.0);
            peak[i] = peak[i].max(lag);
            last[i] = lag;
        }
    }
    for i in 0..n {
        let kind = sec.soft_bones()[i].kind;
        println!("{kind:?} bone {i}: peak lag {:.3} rad, after 2.4 s of rest {:.4} rad", peak[i], last[i]);
        assert!(peak[i] > 0.01, "{kind:?} bone {i} did not lag: {}", peak[i]);
        assert!(last[i] < 0.02, "{kind:?} bone {i} did not settle: {}", last[i]);
    }
}

#[test]
fn a_creature_at_rest_gets_no_secondary_motion() {
    let w = world();
    let c = w.creature(ID).expect("tansy");
    let mut sec = c.secondary.clone();
    let rest = c.assets.skeleton.rest_pose();
    let root = Xf::new(Vec3::new(1.0, 0.0, 2.0), Quat::IDENTITY);
    for _ in 0..120 {
        let mut pose = rest.clone();
        sec.apply(&c.assets.skeleton, &root, &mut pose, &Terrain::Flat);
        for (a, b) in pose.local.iter().zip(&rest.local) {
            assert!(a.r.angle_between(b.r) < 1e-3, "an unmoved creature's soft part drifted");
        }
    }
}

#[test]
fn secondary_state_is_deterministic_and_replays() {
    let mut a = world();
    let mut b = world();
    a.start_recording();
    a.advance(300);
    b.advance(300);
    assert_eq!(a.state_hash(), b.state_hash(), "two worlds disagree");
    let snap = a.snapshot();
    assert!(snap.creatures[0].secondary.is_some(), "the snapshot carries the secondary state");
    let snap: WorldSnapshot = serde_json::from_str(&serde_json::to_string(&snap).expect("serialise")).expect("parse");
    let (mut resumed, notes) = World::from_snapshot_in(&snap, Path::new(ROOT)).expect("restore");
    assert!(notes.is_empty(), "restore notes: {notes:?}");
    assert_eq!(resumed.state_hash(), a.state_hash(), "restored state differs");
    a.advance(300);
    b.advance(300);
    resumed.advance(300);
    assert_eq!(a.state_hash(), b.state_hash());
    assert_eq!(resumed.state_hash(), a.state_hash(), "the resumed world diverged");
    let rec = a.stop_recording().expect("recording");
    let (replayed, report) = replay_in(&rec, &[], Path::new(ROOT)).expect("replay");
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(report.diverged_at, None, "the replay diverged");
    assert_eq!(replayed.state_hash(), a.state_hash());
}
