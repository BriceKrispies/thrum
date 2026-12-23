//! Behavioural tests of the mind. Written for the stacked test run.
use std::collections::{BTreeMap, BTreeSet};
use thrum_core::def::{CreatureDef, IntentKind, Materials, Morphology, PerceptionDef, Personality, SurfaceMaterial};
use thrum_core::graph::{Arg, Node};
use thrum_core::hash::StateHasher;
use thrum_core::intent::{BodyFeedback, MotorIntent, OtherCreature, SenseEvent};
use thrum_core::trace::TraceEvent;
use thrum_core::world::{Environment, ObjectKind, WorldObject};
use thrum_core::Vec3;
use thrum_mind::{default_behavior, validate_policy, Mind, MindCtx, MindState, INPUTS};

const DT: f32 = 1.0 / 60.0;

fn personality(curiosity: f32, caution: f32, confidence: f32) -> Personality {
    Personality { curiosity, caution, sociability: 0.5, energy: 0.5, confidence, excitability: 0.5 }
}

fn def(p: Personality) -> CreatureDef {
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
        personality: p,
        perception: PerceptionDef::default(),
        behavior: default_behavior(),
        motor: Default::default(),
    }
}

fn obj(id: &str, pos: Vec3, radius: f32, solid: bool) -> WorldObject {
    WorldObject { id: id.into(), kind: ObjectKind::Ball, pos, vel: Vec3::ZERO, radius, color: [1.0, 0.0, 0.0], solid, target: None, speed: 0.0 }
}

struct Frame {
    body: BodyFeedback,
    objects: Vec<WorldObject>,
    others: Vec<OtherCreature>,
    events: Vec<SenseEvent>,
    env: Environment,
}

impl Frame {
    fn new(objects: Vec<WorldObject>) -> Frame {
        Frame { body: BodyFeedback::default(), objects, others: Vec::new(), events: Vec::new(), env: Environment::default() }
    }
}

fn step(mind: &mut Mind, tick: u64, f: &Frame) -> (MotorIntent, Vec<TraceEvent>) {
    let ctx = MindCtx { tick, dt: DT, creature_id: "test", body: &f.body, objects: &f.objects, others: &f.others, events: &f.events, env: &f.env };
    let mut ev = Vec::new();
    let mi = mind.tick(&ctx, &mut ev);
    (mi, ev)
}

fn scripted(t: u64) -> Frame {
    let tf = t as f32;
    let mut f = Frame::new(vec![obj("ball", Vec3::new(0.2, 0.1, 2.0 + (tf * 0.02).sin() * 1.2), 0.1, false)]);
    f.others.push(OtherCreature { id: "other".into(), pos: Vec3::new((tf * 0.01).sin() * 2.0, 0.1, 1.5), vel: Vec3::ZERO, radius: 0.15 });
    f.body.arrived = t % 97 < 5;
    f.body.blocked = t % 211 < 3;
    f.body.exertion = 0.5;
    match t {
        100 => f.events.push(SenseEvent::Sound { pos: Vec3::new(1.0, 0.0, 2.0), loudness: 0.6, label: "clack".into() }),
        250 => f.events.push(SenseEvent::Startle { pos: Vec3::new(0.0, 0.0, 1.0), intensity: 0.9 }),
        400 => f.events.push(SenseEvent::Touch { part: "flank".into(), intensity: 0.7, gentle: false }),
        450 => f.events.push(SenseEvent::Touch { part: "flank".into(), intensity: 0.5, gentle: true }),
        _ => {}
    }
    f
}

fn state_hash(m: &Mind) -> u64 {
    let mut h = StateHasher::new();
    m.hash(&mut h);
    h.finish()
}

#[test]
fn deterministic_and_restorable() {
    let d = def(personality(0.7, 0.4, 0.5));
    let mut a = Mind::new(&d).unwrap();
    let mut b = Mind::new(&d).unwrap();
    let mut seq = Vec::new();
    let mut snapshot: Option<String> = None;
    for t in 0..600u64 {
        let f = scripted(t);
        let (ia, ea) = step(&mut a, t, &f);
        let (ib, eb) = step(&mut b, t, &f);
        assert_eq!(ia, ib, "tick {t}");
        assert_eq!(ea, eb, "tick {t}");
        assert_eq!(state_hash(&a), state_hash(&b), "tick {t}");
        if t == 299 {
            snapshot = Some(serde_json::to_string(a.state()).unwrap());
        }
        seq.push((ia, state_hash(&a)));
    }
    let state: MindState = serde_json::from_str(&snapshot.unwrap()).unwrap();
    let mut c = Mind::new(&d).unwrap();
    c.restore(state);
    for t in 300..600u64 {
        let f = scripted(t);
        let (ic, _) = step(&mut c, t, &f);
        assert_eq!(ic, seq[t as usize].0, "tick {t}");
        assert_eq!(state_hash(&c), seq[t as usize].1, "tick {t}");
    }
}

fn perceived(m: &Mind, id: &str) -> bool {
    m.state().percepts.get(id).is_some_and(|p| p.visible)
}

#[test]
fn perception_limits() {
    let d = def(personality(0.5, 0.5, 0.5));
    let cases: Vec<(&str, Vec<WorldObject>, bool)> = vec![
        ("behind", vec![obj("x", Vec3::new(0.0, 0.1, -1.0), 0.1, false)], false),
        ("too far", vec![obj("x", Vec3::new(0.0, 0.1, 5.0), 0.1, false)], false),
        ("occluded", vec![obj("wall", Vec3::new(0.0, 0.1, 1.0), 0.2, true), obj("x", Vec3::new(0.0, 0.1, 2.0), 0.1, false)], false),
        ("in cone", vec![obj("x", Vec3::new(0.0, 0.1, 2.0), 0.1, false)], true),
        ("near behind", vec![obj("x", Vec3::new(0.0, 0.1, -0.2), 0.05, false)], true),
    ];
    for (name, objects, expect) in cases {
        let mut m = Mind::new(&d).unwrap();
        let f = Frame::new(objects);
        step(&mut m, 0, &f);
        assert_eq!(perceived(&m, "x"), expect, "{name}");
    }
    // The occluder itself is seen.
    let mut m = Mind::new(&d).unwrap();
    let f = Frame::new(vec![obj("wall", Vec3::new(0.0, 0.1, 1.0), 0.2, true), obj("x", Vec3::new(0.0, 0.1, 2.0), 0.1, false)]);
    step(&mut m, 0, &f);
    assert!(perceived(&m, "wall"));

    // Sounds: audible out to loudness * hearing_range (3 m here).
    let mut far = Frame::new(Vec::new());
    far.events.push(SenseEvent::Sound { pos: Vec3::new(0.0, 0.0, 4.0), loudness: 0.5, label: "tick".into() });
    let mut m = Mind::new(&d).unwrap();
    step(&mut m, 0, &far);
    assert!(!m.state().percepts.contains_key("sound:tick"));
    let mut near = Frame::new(Vec::new());
    near.events.push(SenseEvent::Sound { pos: Vec3::new(0.0, 0.0, -2.0), loudness: 0.5, label: "tick".into() });
    let mut m = Mind::new(&d).unwrap();
    step(&mut m, 0, &near);
    assert!(perceived(&m, "sound:tick"));
}

fn approach_sequence(p: Personality) -> Vec<String> {
    let mut m = Mind::new(&def(p)).unwrap();
    let mut seq = Vec::new();
    let mut t = 0u64;
    loop {
        let secs = t as f32 * DT;
        let z = (3.0 - 0.25 * secs).max(0.4);
        let f = Frame::new(vec![{
            let mut o = obj("thing", Vec3::new(0.0, 0.1, z), 0.1, false);
            o.vel = Vec3::new(0.0, 0.0, -0.25);
            o
        }]);
        let (mi, _) = step(&mut m, t, &f);
        if seq.last() != Some(&mi.intent_id) {
            seq.push(mi.intent_id);
        }
        t += 1;
        if secs > 16.0 {
            break;
        }
    }
    seq
}

#[test]
fn personalities_diverge() {
    let bold = approach_sequence(personality(0.9, 0.2, 0.9));
    let shy = approach_sequence(personality(0.2, 0.9, 0.2));
    assert_ne!(bold, shy);
    assert!(bold.iter().any(|i| i == "approach" || i == "investigate"), "bold: {bold:?}");
    assert!(shy.iter().any(|i| i == "retreat" || i == "flee"), "shy: {shy:?}");
}

#[test]
fn invalid_policies_are_rejected_and_ignored() {
    let d = def(personality(0.8, 0.3, 0.7));
    let mut bad_cycle = default_behavior();
    bad_cycle.graph.nodes.insert("cyc_a".into(), Node::Neg { a: Arg::Ref("cyc_b".into()) });
    bad_cycle.graph.nodes.insert("cyc_b".into(), Node::Neg { a: Arg::Ref("cyc_a".into()) });
    let mut bad_input = default_behavior();
    bad_input.graph.nodes.insert("n".into(), Node::Neg { a: Arg::Ref("no.such.input".into()) });
    let mut bad_param = default_behavior();
    bad_param.intents[0].params.insert("bogus".into(), Arg::Num(1.0));
    for bad in [&bad_cycle, &bad_input, &bad_param] {
        assert!(validate_policy(bad).is_err());
    }

    let mut a = Mind::new(&d).unwrap();
    let mut b = Mind::new(&d).unwrap();
    for t in 0..120u64 {
        let f = scripted(t);
        step(&mut a, t, &f);
        step(&mut b, t, &f);
    }
    let before = a.state().clone();
    for bad in [&bad_cycle, &bad_input, &bad_param] {
        assert!(a.set_policy(bad).is_err());
        assert_eq!(a.state(), &before);
    }
    for t in 120..300u64 {
        let f = scripted(t);
        let (ia, _) = step(&mut a, t, &f);
        let (ib, _) = step(&mut b, t, &f);
        assert_eq!(ia, ib, "tick {t}");
    }
}

#[test]
fn default_policy_is_valid_and_complete() {
    let b = default_behavior();
    validate_policy(&b).unwrap();
    let kinds: BTreeSet<IntentKind> = b.intents.iter().map(|i| i.kind).collect();
    let all = [
        IntentKind::Idle,
        IntentKind::Observe,
        IntentKind::Approach,
        IntentKind::Investigate,
        IntentKind::Retreat,
        IntentKind::Flee,
        IntentKind::Rest,
        IntentKind::Wander,
        IntentKind::Backflip,
    ];
    for k in all {
        assert!(kinds.contains(&k), "missing {k:?}");
    }
    assert_eq!(INPUTS.len(), 31);
}

#[test]
fn familiarity_lowers_threat_and_interest() {
    let mut m = Mind::new(&def(personality(0.6, 0.6, 0.5))).unwrap();
    let f = Frame::new(vec![obj("thing", Vec3::new(0.0, 0.1, 1.0), 0.1, false)]);
    step(&mut m, 0, &f);
    let first = m.state().percepts["thing"].clone();
    for t in 1..=1200u64 {
        step(&mut m, t, &f);
    }
    let last = m.state().percepts["thing"].clone();
    assert!(last.familiarity > first.familiarity + 0.5);
    assert!(last.threat < first.threat);
    assert!(last.interest < first.interest);
}

#[test]
fn idle_gaze_drifts_without_stimuli() {
    let mut m = Mind::new(&def(personality(0.5, 0.5, 0.5))).unwrap();
    let f = Frame::new(Vec::new());
    let mut shifts = 0;
    for t in 0..1800u64 {
        let (_, ev) = step(&mut m, t, &f);
        shifts += ev.iter().filter(|e| e.kind == "attention.shift").count();
    }
    assert!(shifts > 0);
}

#[test]
fn petting_builds_an_urge_that_a_backflip_spends() {
    let mut mind = Mind::new(&def(personality(0.8, 0.55, 0.45))).unwrap();
    let mut f = Frame::new(Vec::new());
    let mut tick = 0;
    let mut run = |mind: &mut Mind, f: &Frame, n: u64| {
        let mut last = MotorIntent::default();
        for _ in 0..n {
            last = step(mind, tick, f).0;
            tick += 1;
        }
        last
    };
    // Left alone for a few seconds it does not want to flip.
    assert_ne!(run(&mut mind, &f, 180).kind, IntentKind::Backflip);
    assert!(mind.state().playfulness < 0.2);
    // Two pats make it want to.
    for _ in 0..2 {
        f.events = vec![SenseEvent::Touch { part: "head".into(), intensity: 1.0, gentle: true }];
        run(&mut mind, &f, 1);
        f.events.clear();
        run(&mut mind, &f, 40);
    }
    assert!(mind.state().playfulness > 0.72, "playfulness {}", mind.state().playfulness);
    assert_eq!(run(&mut mind, &f, 60).kind, IntentKind::Backflip);
    // The body reports the flip; the intent holds through it, and landing spends the urge.
    f.body.flipping = true;
    assert_eq!(run(&mut mind, &f, 90).kind, IntentKind::Backflip);
    f.body.flipping = false;
    run(&mut mind, &f, 1);
    assert!(mind.state().playfulness < 0.01);
    assert!(mind.state().experiences.iter().any(|e| e.kind == "backflip"));
    assert_ne!(run(&mut mind, &f, 120).kind, IntentKind::Backflip);
}
