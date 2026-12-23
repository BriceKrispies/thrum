//! Drives in the mind: a sprint ramps and holds, a startle preempts a drive and the drive
//! resumes, a timed drive expires, and an approach moves towards the named object.
use std::collections::BTreeMap;
use thrum_core::def::{CreatureDef, IntentKind, Materials, Morphology, PerceptionDef, Personality, SurfaceMaterial};
use thrum_core::directive::{Drive, Until};
use thrum_core::intent::{BodyFeedback, MotorIntent, OtherCreature, SenseEvent};
use thrum_core::trace::TraceEvent;
use thrum_core::world::{Environment, ObjectKind, WorldObject};
use thrum_core::Vec3;
use thrum_mind::directive::translate;
use thrum_mind::{default_behavior, Mind, MindCtx};

const DT: f32 = 1.0 / 60.0;

fn personality() -> Personality {
    Personality { curiosity: 0.5, caution: 0.3, sociability: 0.5, energy: 0.5, confidence: 0.5, excitability: 0.5 }
}

fn def() -> CreatureDef {
    let mut surfaces = BTreeMap::new();
    surfaces.insert("body".to_string(), SurfaceMaterial { color: [0.5, 0.5, 0.5], roughness: 0.7 });
    CreatureDef {
        format_version: 1,
        id: "test".into(),
        name: "Test".into(),
        description: String::new(),
        seed: 42,
        generator: None,
        morphology: Morphology { cell_size: 0.006, parts: Vec::new() },
        materials: Materials { surfaces, layers: Vec::new(), eye: Default::default(), nose_color: [0.1; 3], decals: Vec::new(), style: None },
        personality: personality(),
        perception: PerceptionDef::default(),
        behavior: default_behavior(),
        motor: Default::default(),
    }
}

struct Frame {
    body: BodyFeedback,
    objects: Vec<WorldObject>,
    others: Vec<OtherCreature>,
    events: Vec<SenseEvent>,
    env: Environment,
}

impl Frame {
    fn new() -> Frame {
        Frame { body: BodyFeedback::default(), objects: Vec::new(), others: Vec::new(), events: Vec::new(), env: Environment::default() }
    }
}

fn step(mind: &mut Mind, tick: u64, f: &Frame) -> (MotorIntent, Vec<TraceEvent>) {
    let ctx = MindCtx { tick, dt: DT, creature_id: "test", body: &f.body, objects: &f.objects, others: &f.others, events: &f.events, env: &f.env };
    let mut ev = Vec::new();
    let mi = mind.tick(&ctx, &mut ev);
    (mi, ev)
}

fn drive(text: &str, id: &str) -> Drive {
    let mut d = translate(text).expect("translates").drive;
    d.id = id.into();
    d
}

fn install(mind: &mut Mind, d: Drive, tick: u64) -> Vec<TraceEvent> {
    let mut ev = Vec::new();
    mind.direct("test", Some(d), tick, &mut ev).expect("drive installs");
    ev
}

#[test]
fn sprint_ramps_monotonically_and_holds_at_full_speed() {
    let mut mind = Mind::new(&def()).expect("mind");
    let f = Frame::new();
    install(&mut mind, drive("pick up speed until you're in a full sprint", "sprint"), 0);
    let mut speeds = Vec::new();
    let mut last = None;
    for tick in 0..420u64 {
        let (mi, _) = step(&mut mind, tick, &f);
        speeds.push(mi.speed);
        last = Some(mi);
    }
    for w in speeds.windows(2) {
        assert!(w[1] >= w[0] - 1e-6, "speed fell from {} to {}", w[0], w[1]);
    }
    assert!(speeds[0] < 0.5, "the sprint starts from a walk, got {}", speeds[0]);
    assert_eq!(*speeds.last().expect("ran"), 1.0, "the sprint holds at full speed");
    let last = last.expect("ran");
    assert_eq!(last.kind, IntentKind::Travel, "a travel drive moves with the Travel kind");
    assert!(last.move_target.is_some(), "travel sets a target ahead");
}

#[test]
fn startle_preempts_the_drive_and_the_drive_resumes() {
    let mut mind = Mind::new(&def()).expect("mind");
    let mut f = Frame::new();
    let mut d = drive("trot", "trot");
    d.priority = 0.3;
    install(&mut mind, d, 0);
    for tick in 0..60u64 {
        step(&mut mind, tick, &f);
    }
    assert_eq!(step(&mut mind, 60, &f).0.kind, IntentKind::Travel, "the drive is in force before the startle");

    f.events.push(SenseEvent::Startle { pos: Vec3::new(0.0, 0.0, 1.0), intensity: 1.0 });
    let (mi, ev) = step(&mut mind, 61, &f);
    assert!(ev.iter().any(|e| e.kind == "drive.preempted"), "the startle pauses the drive");
    assert_ne!(mi.kind, IntentKind::Travel, "the reflex takes the body, not the drive");
    assert!(mind.state().drive_preempted);
    f.events.clear();

    let mut resumed = false;
    for tick in 62..600u64 {
        let (mi, ev) = step(&mut mind, tick, &f);
        if ev.iter().any(|e| e.kind == "drive.resumed") {
            assert_eq!(mi.kind, IntentKind::Travel, "the drive is back in force once it resumes");
            resumed = true;
            break;
        }
    }
    assert!(resumed, "the drive resumes after the startle passes");
    assert!(!mind.state().drive_preempted);
    assert_eq!(mind.state().drives.len(), 1, "the drive was never dropped");
}

#[test]
fn a_timed_drive_expires_after_its_seconds() {
    let mut mind = Mind::new(&def()).expect("mind");
    let f = Frame::new();
    let mut d = drive("trot for 2 seconds", "timed");
    d.until = Until::Seconds(2.0);
    install(&mut mind, d, 0);
    let mut expired_at = None;
    for tick in 0..240u64 {
        let (_, ev) = step(&mut mind, tick, &f);
        if let Some(e) = ev.iter().find(|e| e.kind == "drive.expired") {
            expired_at = Some(e.tick);
            break;
        }
    }
    let at = expired_at.expect("the drive expires");
    assert!((115..=130).contains(&at), "two seconds is about 120 ticks, expired at {at}");
    assert!(mind.state().drives.is_empty(), "the expired drive is gone");
}

#[test]
fn an_approach_moves_towards_the_named_object() {
    let mut mind = Mind::new(&def()).expect("mind");
    let mut f = Frame::new();
    f.objects.push(WorldObject {
        id: "ball".into(),
        kind: ObjectKind::Ball,
        pos: Vec3::new(0.0, 0.05, 2.0),
        vel: Vec3::ZERO,
        radius: 0.05,
        color: [1.0, 0.0, 0.0],
        solid: false,
        target: None,
        speed: 0.0,
    });
    install(&mut mind, drive("sneak up on the ball", "stalk"), 0);
    let (mi, _) = step(&mut mind, 0, &f);
    assert_eq!(mi.kind, IntentKind::Approach);
    let target = mi.move_target.expect("approach sets a target");
    assert!((target.z - 2.0).abs() < 1e-4, "the target is the ball, got {target:?}");
    assert!(mi.speed > 0.0 && mi.speed <= 0.2 + 1e-6, "sneaking is slow: {}", mi.speed);
    assert!(mi.stealth > 0.8, "sneaking is quiet: {}", mi.stealth);
}

#[test]
fn a_drive_on_a_missing_target_ends_and_says_why() {
    let mut mind = Mind::new(&def()).expect("mind");
    let f = Frame::new();
    install(&mut mind, drive("chase the ball", "chase"), 0);
    let (_, ev) = step(&mut mind, 0, &f);
    let done = ev.iter().find(|e| e.kind == "drive.done").expect("the drive ends");
    assert_eq!(done.data["reason"], "target_gone");
    assert!(mind.state().drives.is_empty());
}

#[test]
fn clearing_drives_says_so_and_empties_the_state() {
    let mut mind = Mind::new(&def()).expect("mind");
    install(&mut mind, drive("trot", "a"), 0);
    install(&mut mind, drive("calm down", "b"), 0);
    assert_eq!(mind.state().drives.len(), 2);
    let mut ev = Vec::new();
    mind.direct("test", None, 5, &mut ev).expect("clears");
    assert!(mind.state().drives.is_empty());
    assert_eq!(ev.iter().filter(|e| e.kind == "drive.done" && e.data["reason"] == "cleared").count(), 2);
}

#[test]
fn an_invalid_drive_is_refused_and_changes_nothing() {
    let mut mind = Mind::new(&def()).expect("mind");
    let mut bad = drive("trot", "bad");
    bad.priority = 3.0;
    let mut ev = Vec::new();
    assert!(mind.direct("test", Some(bad), 0, &mut ev).is_err());
    assert!(mind.state().drives.is_empty());
    assert!(ev.is_empty());
}
