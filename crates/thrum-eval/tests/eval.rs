use proptest::prelude::*;
use std::collections::BTreeSet;
use thrum_core::def::CreatureDef;
use thrum_core::intent::MotorIntent;
use thrum_core::rng::Rng;
use thrum_core::world::StimulusKind;
use thrum_core::Vec3;
use thrum_eval::*;
use thrum_motor::motor::{Contact, MotorDiag};
use thrum_sim::World;

fn test_def() -> CreatureDef {
    let mut def: CreatureDef = serde_json::from_str(include_str!("../../../creatures/tansy.json")).unwrap();
    def.morphology.cell_size = 0.008;
    def
}

#[test]
fn library_is_well_formed() {
    let def = test_def();
    let lib = library();
    let expected = [
        "idle_empty",
        "stimulus_side",
        "object_approach",
        "creature_enters_view",
        "cautious_approach",
        "uneven_terrain_walk",
        "walk_to_attention",
        "curiosity_to_avoidance",
        "repeated_stimuli",
        "personality_contrast",
        "locomotion_sprint",
        "locomotion_slow_down",
        "locomotion_turn",
        "leap_from_gallop_a",
        "leap_from_gallop_b",
        "leap_from_gallop_c",
    ];
    let ids: BTreeSet<&str> = lib.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids.len(), lib.len(), "scenario ids must be unique");
    assert_eq!(ids, expected.iter().copied().collect::<BTreeSet<_>>());
    for s in &lib {
        assert!(s.duration > 0.0, "{}", s.id);
        assert!(s.stimuli.windows(2).all(|w| w[0].tick <= w[1].tick), "{} stimuli not sorted", s.id);
        let mut objects = BTreeSet::new();
        for st in &s.stimuli {
            if let StimulusKind::ObjectAppear { object } = &st.kind {
                assert!(objects.insert(object.id.clone()), "{}: duplicate object id {}", s.id, object.id);
            }
        }
        setup(s, &def).unwrap_or_else(|e| panic!("{}: {e}", s.id));
        assert_eq!(by_id(&s.id).as_ref(), Some(s));
    }
    assert!(by_id("nope").is_none());
}

#[test]
fn idle_empty_is_deterministic() {
    let out = run_checked(&by_id("idle_empty").unwrap(), &test_def()).unwrap();
    assert_eq!(out.result.deterministic, Some(true));
    assert_eq!(out.result.ticks, 1200);
}

fn diag(f: impl FnOnce(&mut MotorDiag)) -> MotorDiag {
    let mut d = MotorDiag::default();
    f(&mut d);
    d
}

#[test]
fn accumulator_statistics() {
    let mut acc = MetricsAccumulator::new();
    let intent = MotorIntent::default();
    for i in 1..=100u32 {
        let d = diag(|d| {
            d.max_joint_accel = i as f32 * 50.0;
            d.max_joint_speed = i as f32;
            d.limit_excess = 0.1;
            d.balance_margin = if i <= 10 { -0.01 } else { 0.02 };
            d.contacts = vec![Contact {
                leg: "a".into(),
                planted: true,
                pos: Vec3::ZERO,
                slide: i as f32 * 1e-4,
                penetration: 0.0,
                extension: 0.5,
                reached: i > 20,
                clearance: 0.0,
            }];
            d.speed = 0.2;
        });
        acc.push(&d, &intent);
    }
    let m = acc.finish();
    assert_eq!(m.ticks, 100);
    assert_eq!(m.joint_accel_max, 5000.0);
    assert_eq!(m.joint_accel_p99, 4950.0);
    assert_eq!(m.joint_speed_p99, 99.0);
    assert_eq!(m.discontinuities, 50);
    assert!((m.limit_excess_mean - 0.1).abs() < 1e-6);
    assert!((m.unbalanced_fraction - 0.1).abs() < 1e-6);
    assert!((m.balance_margin_min + 0.01).abs() < 1e-6);
    assert!((m.foot_slide_max - 0.01).abs() < 1e-6);
    assert!((m.foot_slide_mean - 0.00505).abs() < 1e-6);
    assert!((m.unreached_fraction - 0.2).abs() < 1e-6);
    assert!((m.speed_mean - 0.2).abs() < 1e-6);
    assert_eq!(m.get("discontinuities"), Some(50.0));
    assert_eq!(m.get("no_such_metric"), None);
    for n in MotionMetrics::names() {
        if *n != "gaze_error_mean" {
            assert!(m.get(n).is_some(), "{n}");
        }
    }
}

fn idle_run(mut sway: impl FnMut(usize) -> f32) -> MotionMetrics {
    let mut acc = MetricsAccumulator::new();
    let intent = MotorIntent::default();
    for i in 0..1500 {
        let x = sway(i);
        acc.push(&diag(|d| d.com = Vec3::new(x, 0.1, 0.0)), &intent);
    }
    acc.finish()
}

#[test]
fn idle_repetition_separates_loops_from_noise() {
    // Period 72 ticks (1.2 s) is one of the tested lags.
    let sine = idle_run(|i| 0.01 * (std::f32::consts::TAU * i as f32 / 72.0).sin());
    assert!(sine.idle_repetition > 0.9, "sine: {}", sine.idle_repetition);
    let mut rng = Rng::new(5);
    let noise = idle_run(|_| rng.f32() * 0.01);
    assert!(noise.idle_repetition < 0.5, "noise: {}", noise.idle_repetition);
    assert_eq!(sine.idle_ticks, 1500);
}

fn synthetic(id: &str, slide: f32, passed: bool) -> ScenarioResult {
    let metrics = MotionMetrics { ticks: 600, foot_slide_max: slide, ..Default::default() };
    let scores = score(&metrics, 1.0, true);
    ScenarioResult {
        format_version: 1,
        scenario: id.into(),
        creature: "tansy".into(),
        ticks: 600,
        final_hash: "00ff".into(),
        deterministic: Some(true),
        actors: vec![ActorResult {
            id: "tansy".into(),
            revision: "r1".into(),
            metrics,
            behavior: serde_json::json!({"timeline": [[0, "idle"], [120, "observe"]]}),
            scores,
        }],
        expectations: vec![ExpectationResult {
            expectation: Expectation::Never { actor: "".into(), intents: vec!["flee".into()] },
            passed,
            detail: "never fled".into(),
        }],
        passed,
        differences: vec![],
    }
}

#[test]
fn baseline_comparison() {
    let tol = Tolerances::default();
    let base = synthetic("s", 0.004, true);
    assert!(compare_to_baseline(&base, &base, &tol).clean);

    let worse = compare_to_baseline(&base, &synthetic("s", 0.008, true), &tol);
    assert!(!worse.clean);
    assert_eq!(worse.regressions.len(), 1);
    assert_eq!(worse.regressions[0].metric, "foot_slide_max");
    assert!(worse.regressions[0].worse);

    let better = compare_to_baseline(&base, &synthetic("s", 0.002, true), &tol);
    assert!(better.clean);
    assert_eq!(better.improvements.len(), 1);

    let flipped = compare_to_baseline(&base, &synthetic("s", 0.004, false), &tol);
    assert!(!flipped.clean);
    assert_eq!(flipped.expectation_regressions.len(), 1);
}

#[test]
fn store_round_trip() {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("thrum-eval-store-{}-{nanos}", std::process::id()));
    let store = Store::new(&root);
    assert!(store.load_baseline("tansy", "s").unwrap().is_none());
    assert!(store.history("tansy", "s").unwrap().is_empty());

    let result = synthetic("s", 0.004, true);
    let out = RunOutput { result: result.clone(), trace: vec![], world: World::new() };
    store.save_result(&out, "first").unwrap();
    store.save_result(&out, "second").unwrap();
    assert_eq!(store.load_result("tansy", "s").unwrap(), result);

    store.set_baseline(&result).unwrap();
    assert_eq!(store.load_baseline("tansy", "s").unwrap(), Some(result));

    let h = store.history("tansy", "s").unwrap();
    assert_eq!(h.len(), 2);
    assert_eq!(h[1]["note"], "second");
    assert!(store.load_result("../x", "s").is_err());
    let _ = std::fs::remove_dir_all(&root);
}

proptest! {
    #[test]
    fn scores_stay_in_range(
        slide in any::<f32>(),
        pen in any::<f32>(),
        rep in any::<f32>(),
        rms in any::<f32>(),
        idle in 0u64..5000,
        disc in 0u32..1000,
        passed in 0.0f32..=1.0,
        det in any::<bool>(),
    ) {
        let m = MotionMetrics { ticks: 600, foot_slide_max: slide, penetration_max: pen, idle_repetition: rep, idle_com_speed_rms: rms, idle_ticks: idle, discontinuities: disc, ..Default::default() };
        let s = score(&m, passed, det);
        for v in [s.locomotion_stability, s.contact_quality, s.animation_continuity, s.behavioral_consistency, s.idle_liveliness, s.overall] {
            prop_assert!((0.0..=100.0).contains(&v), "{v}");
        }
        prop_assert!(!s.disclaimer.is_empty());
    }
}

#[test]
fn markdown_contains_scenarios_and_review_section() {
    let a = synthetic("alpha_scenario", 0.001, true);
    let b = synthetic("beta_scenario", 0.001, false);
    let comps = vec![compare_to_baseline(&a, &a, &Tolerances::default())];
    let text = markdown(&[a, b], &comps);
    assert!(text.contains("alpha_scenario"));
    assert!(text.contains("beta_scenario"));
    assert!(text.contains("Human review"));
    assert!(text.contains("idle"));
}
