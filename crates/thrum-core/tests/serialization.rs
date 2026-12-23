//! Core data model: definition round trips and validation, stimulus serialization,
//! terrain continuity, deterministic randomness and state hashing.
use proptest::prelude::*;
use thrum_core::def::CreatureDef;
use thrum_core::hash::StateHasher;
use thrum_core::rng::Rng;
use thrum_core::world::{ObjectKind, Stimulus, StimulusKind, Terrain, WorldObject};
use thrum_core::Vec3;

const TANSY: &str = include_str!("../../../creatures/tansy_parts.json");

fn shipped() -> CreatureDef {
    serde_json::from_str(TANSY).expect("shipped creature parses")
}

fn messages(errs: &[thrum_core::CoreError]) -> String {
    errs.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("; ")
}

#[test]
fn creature_definition_round_trips_through_json() {
    let def = shipped();
    let json = serde_json::to_string(&def).expect("serializes");
    let back: CreatureDef = serde_json::from_str(&json).expect("parses");
    assert_eq!(back, def, "JSON round trip changed the definition");
}

#[test]
fn shipped_definition_is_valid() {
    if let Err(errs) = shipped().validate() {
        panic!("shipped creature fails validation: {}", messages(&errs));
    }
}

#[test]
fn unknown_parameter_name_is_rejected() {
    let mut def = shipped();
    let ear = def.morphology.parts.iter_mut().find(|p| p.id == "ear").expect("ear");
    ear.params.insert("bogus".into(), 1.0);
    let errs = def.validate().expect_err("unknown parameter accepted");
    assert!(messages(&errs).contains("bogus"), "message does not name the parameter: {}", messages(&errs));
}

#[test]
fn duplicate_part_id_is_rejected() {
    let mut def = shipped();
    let leg = def.morphology.parts.iter().find(|p| p.id == "leg_front").cloned().expect("leg_front");
    def.morphology.parts.push(leg);
    let errs = def.validate().expect_err("duplicate part id accepted");
    assert!(messages(&errs).contains("leg_front"), "message does not name the part: {}", messages(&errs));
}

#[test]
fn part_with_missing_parent_is_rejected() {
    let mut def = shipped();
    let leg = def.morphology.parts.iter_mut().find(|p| p.id == "leg_front").expect("leg_front");
    leg.parent = Some("ghost".into());
    let errs = def.validate().expect_err("missing parent accepted");
    assert!(messages(&errs).contains("ghost"), "message does not name the parent: {}", messages(&errs));
}

#[test]
fn personality_trait_out_of_range_is_rejected() {
    let mut def = shipped();
    def.personality.caution = 1.5;
    let errs = def.validate().expect_err("personality 1.5 accepted");
    assert!(messages(&errs).contains("personality.caution"), "message does not name the trait: {}", messages(&errs));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn set_param_then_get_param_returns_the_value(fractions in prop::collection::vec(0.0f32..=1.0, 256)) {
        let base = shipped();
        for (info, f) in base.morph_params().into_iter().zip(fractions.iter().cycle()) {
            let value = (info.min + (info.max - info.min) * f).clamp(info.min, info.max);
            let mut def = base.clone();
            def.set_param(&info.path, value).expect("in-bounds value is accepted");
            let read = def.get_param(&info.path).expect("parameter readable");
            prop_assert_eq!(read, value, "{} read back differently", info.path);
            let listed = def.morph_params().into_iter().find(|p| p.path == info.path).expect("path is listed");
            prop_assert_eq!(listed.value, value, "{} listed with the wrong value", info.path);
        }
    }
}

#[test]
fn every_stimulus_kind_round_trips() {
    let object = WorldObject {
        id: "ball".into(),
        kind: ObjectKind::Ball,
        pos: Vec3::new(0.0, 0.0, 1.7),
        vel: Vec3::ZERO,
        radius: 0.05,
        color: [0.2, 0.5, 0.9],
        solid: false,
        target: None,
        speed: 0.0,
    };
    let cases: Vec<(StimulusKind, &str)> = vec![
        (StimulusKind::ObjectAppear { object }, "object_appear"),
        (StimulusKind::ObjectMove { id: "ball".into(), to: Vec3::X, speed: 0.4 }, "object_move"),
        (StimulusKind::ObjectRemove { id: "ball".into() }, "object_remove"),
        (StimulusKind::Sound { pos: Vec3::Z, loudness: 0.8, label: "bell".into() }, "sound"),
        (StimulusKind::Touch { creature: "tansy".into(), part: "head".into(), intensity: 0.5, gentle: true }, "touch"),
        (StimulusKind::Startle { pos: Vec3::Y, intensity: 0.9 }, "startle"),
        (StimulusKind::SetEnv { key: "light".into(), value: 0.3 }, "set_env"),
    ];
    for (kind, tag) in cases {
        let s = Stimulus { tick: 42, kind };
        let json = serde_json::to_string(&s).expect("serializes");
        assert!(json.contains(tag), "`{tag}` missing from {json}");
        let back: Stimulus = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, s, "stimulus changed through JSON: {json}");
    }
}

#[test]
fn hills_terrain_is_continuous_and_deterministic() {
    let t = Terrain::Hills { amplitude: 0.05, scale: 0.9, seed: 11 };
    for i in 0..200 {
        let x = i as f32 * 0.37;
        let z = (i as f32 * 0.21).sin() * 5.0;
        let h = t.height(x, z);
        let near = t.height(x + 0.001, z);
        assert!((h - near).abs() < 1e-3, "height jumps by {} over 1 mm at ({x}, {z})", (h - near).abs());
        assert_eq!(h.to_bits(), t.height(x, z).to_bits(), "terrain height is not deterministic");
    }
}

#[test]
fn rng_is_reproducible_forks_differ_and_state_survives_json() {
    let mut a = Rng::new(1234);
    let mut b = Rng::new(1234);
    let xs: Vec<u32> = (0..100).map(|_| a.next_u32()).collect();
    let ys: Vec<u32> = (0..100).map(|_| b.next_u32()).collect();
    assert_eq!(xs, ys, "same seed gave different streams");

    let mut fa = Rng::fork(9, "alpha");
    let mut fb = Rng::fork(9, "beta");
    let fas: Vec<u32> = (0..10).map(|_| fa.next_u32()).collect();
    let fbs: Vec<u32> = (0..10).map(|_| fb.next_u32()).collect();
    assert_ne!(fas, fbs, "different fork labels gave the same stream");

    let mut mid = Rng::new(5);
    for _ in 0..37 {
        mid.next_u32();
    }
    let json = serde_json::to_string(&mid).expect("serializes");
    let mut resumed: Rng = serde_json::from_str(&json).expect("parses");
    let from_original: Vec<u32> = (0..50).map(|_| mid.next_u32()).collect();
    let from_json: Vec<u32> = (0..50).map(|_| resumed.next_u32()).collect();
    assert_eq!(from_original, from_json, "restored RNG did not continue the same stream");
}

#[test]
fn state_hasher_distinguishes_negative_zero_and_is_repeatable() {
    let zero = StateHasher::new().f32(0.0).finish();
    let neg_zero = StateHasher::new().f32(-0.0).finish();
    assert_ne!(zero, neg_zero, "0.0 and -0.0 hash the same");

    let run = || {
        let mut s = StateHasher::new();
        s.u32(7).f32(1.5).str("abc").vec3(Vec3::ONE);
        s.finish()
    };
    assert_eq!(run(), run(), "the same sequence hashed differently");
}
