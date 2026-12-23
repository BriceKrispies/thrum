use proptest::prelude::*;
use thrum_gen_core::{
    content_hash, fx, AnchorCoord, DevelopmentState, EventEnvelope, EventKind, EventSource, Fx, Genome, InjuryKind, SpeciesDefinition, EVENT_SCHEMA,
};
use thrum_gen_development::{apply_event, initial_state, replay, truncate_log, validate_event};

// ------------------------------------------------------------------ helpers

fn species() -> SpeciesDefinition {
    serde_json::from_str(include_str!("../../../assets/gen/species/quadruped.json")).expect("species parses")
}

/// Every trait at the middle of its range, then `overrides`.
fn genome(sp: &SpeciesDefinition, overrides: &[(&str, f64)]) -> Genome {
    let mut g = Genome::default();
    for (id, def) in &sp.traits {
        g.traits.insert(id.clone(), Fx::lerp(def.min, def.max, Fx::HALF));
    }
    for (id, v) in overrides {
        g.traits.insert((*id).to_string(), fx(*v));
    }
    g
}

fn ev(id: &str, tick: u64, kind: EventKind) -> EventEnvelope {
    EventEnvelope { schema: EVENT_SCHEMA.to_string(), id: id.to_string(), creature_id: String::new(), tick, seq: 0, kind, source: EventSource::default() }
}

fn advance(id: &str, tick: u64, ticks: u64) -> EventEnvelope {
    ev(id, tick, EventKind::TimeAdvance { ticks })
}

fn activity(id: &str, tick: u64, name: &str, intensity: f64, duration: u32) -> EventEnvelope {
    ev(id, tick, EventKind::Activity { activity: name.to_string(), intensity: fx(intensity), duration })
}

fn swim(id: &str, tick: u64, intensity: f64, duration: u32) -> EventEnvelope {
    activity(id, tick, "swimming", intensity, duration)
}

fn environment(id: &str, tick: u64, factor: &str, intensity: f64, duration: u32) -> EventEnvelope {
    ev(id, tick, EventKind::Environment { factor: factor.to_string(), intensity: fx(intensity), duration })
}

fn nutrition(id: &str, tick: u64, quality: f64, duration: u32) -> EventEnvelope {
    ev(id, tick, EventKind::Nutrition { quality: fx(quality), duration })
}

fn injury(id: &str, tick: u64, target: &str, kind: InjuryKind, severity: f64, at: Option<AnchorCoord>) -> EventEnvelope {
    ev(id, tick, EventKind::Injury { target: target.to_string(), injury: kind, severity: fx(severity), at })
}

fn recovery(id: &str, tick: u64, injury_id: &str, amount: f64) -> EventEnvelope {
    ev(id, tick, EventKind::Recovery { injury_id: injury_id.to_string(), amount: fx(amount) })
}

fn coord(t: f64) -> AnchorCoord {
    AnchorCoord { t: fx(t), angle: fx(0.25), depth: Fx::ONE }
}

fn apply_all(sp: &SpeciesDefinition, g: &Genome, events: &[EventEnvelope]) -> DevelopmentState {
    let mut state = initial_state(sp, g).expect("initial state");
    for e in events {
        apply_event(sp, g, &mut state, e).unwrap_or_else(|err| panic!("event {} failed: {err}", e.id));
    }
    state
}

fn adapt(state: &DevelopmentState, name: &str) -> Fx {
    state.adaptations.get(name).copied().unwrap_or(Fx::ZERO)
}

fn code<T: std::fmt::Debug>(r: Result<T, thrum_gen_core::OntogenError>) -> String {
    r.expect_err("expected an error").code
}

/// An append-only log touching every kind of state.
fn mixed_log() -> Vec<EventEnvelope> {
    vec![
        swim("ev-01", 0, 0.8, 40),
        advance("ev-02", 0, 50),
        environment("ev-03", 50, "cold", 0.9, 30),
        nutrition("ev-04", 60, 0.5, 20),
        injury("ev-05", 70, "torso", InjuryKind::Scar, 0.5, None),
        injury("ev-06", 90, "leg.front.left", InjuryKind::Fracture, 0.4, None),
        ev("ev-07", 95, EventKind::Conditioning { behavior: "bold".to_string(), strength: fx(0.5) }),
        advance("ev-08", 100, 100),
        swim("ev-09", 200, 1.0, 30),
        advance("ev-10", 200, 60),
    ]
}

// ------------------------------------------------------------------ adaptation

#[test]
fn inherited_responsiveness_scales_adaptation() {
    let sp = species();
    let log = [swim("s", 0, 0.8, 40), advance("t", 0, 200)];
    let keen = apply_all(&sp, &genome(&sp, &[("aquatic_response", 1.6)]), &log);
    let dull = apply_all(&sp, &genome(&sp, &[("aquatic_response", 0.4)]), &log);
    assert!(adapt(&keen, "aquatic") > adapt(&dull, "aquatic"));
    assert!(adapt(&dull, "aquatic") > Fx::ZERO);
}

// ------------------------------------------------------------------ validation

#[test]
fn parameter_bounds_are_enforced() {
    let sp = species();
    let g = genome(&sp, &[]);
    let state = initial_state(&sp, &g).unwrap();
    let cosmetic = |size: f64, color: &str, at: Option<AnchorCoord>| {
        ev("c", 0, EventKind::Cosmetic { target: "torso".to_string(), cosmetic: "marking".to_string(), color: color.to_string(), at, size: fx(size) })
    };
    let bad = [
        advance("x", 0, 0),
        advance("x", 0, 100_001),
        ev("x", 0, EventKind::Growth { amount: fx(0.3) }),
        nutrition("x", 0, 2.5, 10),
        nutrition("x", 0, 1.0, 0),
        activity("x", 0, "swimming", 1.5, 10),
        activity("x", 0, "swimming", 1.0, 10_001),
        activity("x", 0, "", 1.0, 10),
        injury("x", 0, "torso", InjuryKind::Scar, 0.0, None),
        injury("x", 0, "torso", InjuryKind::Scar, 1.5, None),
        recovery("x", 0, "i", 0.0),
        ev("x", 0, EventKind::Conditioning { behavior: "bold".to_string(), strength: fx(1.5) }),
        ev("x", 0, EventKind::Conditioning { behavior: String::new(), strength: fx(0.5) }),
        cosmetic(0.6, "#336699", None),
        cosmetic(0.1, "red", None),
        cosmetic(0.1, "#336699", Some(AnchorCoord { t: fx(1.5), angle: Fx::ZERO, depth: Fx::ONE })),
    ];
    for e in &bad {
        assert_eq!(code(validate_event(&sp, &state, e)), "event.invalid_params", "{:?}", e.kind);
    }
    let edges = [advance("x", 0, 100_000), ev("x", 0, EventKind::Growth { amount: fx(-0.2) }), nutrition("x", 0, 2.0, 10_000), cosmetic(0.5, "#336699", None)];
    for e in &edges {
        validate_event(&sp, &state, e).unwrap();
    }

    let mut wrong_schema = advance("x", 0, 1);
    wrong_schema.schema = "ontogen.event/0".to_string();
    assert_eq!(code(validate_event(&sp, &state, &wrong_schema)), "event.schema");
    assert_eq!(code(validate_event(&sp, &state, &advance("", 0, 1))), "event.id_empty");
}

// ------------------------------------------------------------------ atomicity

#[test]
fn a_failing_event_leaves_the_state_untouched() {
    let mut sp = species();
    sp.features.push(thrum_gen_core::species::FeatureDef {
        id: "broken".to_string(),
        min_stage: None,
        condition: Some("trait.no_such_trait".to_string()),
        rare: false,
        milestone: false,
        description: String::new(),
    });
    let g = genome(&sp, &[]);
    let mut state = initial_state(&sp, &g).unwrap();
    let before = state.clone();
    // The first tick runs and mutates the working copy before the feature condition fails.
    let err = apply_event(&sp, &g, &mut state, &advance("t", 0, 5)).unwrap_err();
    assert_eq!(err.code, "expr.unknown_variable");
    assert_eq!(state, before);
}

// ------------------------------------------------------------------ rewind

#[test]
fn replay_until_a_tick_equals_replaying_the_truncated_log() {
    let sp = species();
    let g = genome(&sp, &[]);
    let log = mixed_log();
    let rewound = replay(&sp, &g, &log, Some(150)).unwrap();
    let truncated = truncate_log(&log, 150);
    assert_eq!(truncated.len(), 8);
    assert_eq!(truncated[7].kind, EventKind::TimeAdvance { ticks: 50 });
    assert_eq!(rewound.tick, 150);
    assert_eq!(rewound, replay(&sp, &g, &truncated, None).unwrap());
    // The rewound state is a prefix of the full history.
    assert!(!rewound.applied.contains(&"ev-09".to_string()));
}

// ------------------------------------------------------------------ round trip

#[test]
fn states_round_trip_through_json_with_the_same_hash() {
    let sp = species();
    let g = genome(&sp, &[]);
    let mut events = mixed_log();
    events.push(injury("ev-11", 260, "horn.left", InjuryKind::Truncate, 0.6, Some(coord(0.7))));
    let state = apply_all(&sp, &g, &events);
    assert!(!state.ledger.is_empty() && !state.anchors.is_empty());
    let text = serde_json::to_string(&state).unwrap();
    let back: DevelopmentState = serde_json::from_str(&text).unwrap();
    assert_eq!(back, state);
    assert_eq!(content_hash(&back).unwrap(), content_hash(&state).unwrap());
}

// ------------------------------------------------------------------ property test

const NODES: [&str; 8] = ["torso", "leg.front.left", "leg.hind.right", "tail", "ear.left", "head", "neck", "horn.right"];
const TRUNCATABLE: [&str; 3] = ["horn.left", "tail", "ear.right"];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn random_append_only_logs_stay_bounded_and_replay_matches(
        ops in prop::collection::vec((0u8..13, 0usize..8, 0i32..=1000, 1u32..=60, 0u64..=40, 1u64..=80), 1..25)
    ) {
        let sp = species();
        let g = genome(&sp, &[]);
        let mut cursor = 0u64;
        let mut injuries: Vec<String> = Vec::new();
        let mut log = Vec::new();
        for (n, (kind, pick, mag, dur, dt, adv)) in ops.iter().enumerate() {
            let tick = cursor + dt;
            let id = format!("ev-{n:04}");
            let unit = if *mag == 0 { Fx::from_raw(1) } else { fx(f64::from(*mag) / 1000.0) };
            let signed = (f64::from(*mag) - 500.0) / 500.0;
            let kind = match kind {
                0 => EventKind::TimeAdvance { ticks: *adv },
                1 => EventKind::Growth { amount: fx(signed * 0.2) },
                2 => EventKind::Nutrition { quality: fx(f64::from(*mag) / 500.0), duration: *dur },
                3 | 4 => {
                    let rule = &sp.responses[*pick % sp.responses.len()];
                    if rule.event == "environment" {
                        EventKind::Environment { factor: rule.key.clone(), intensity: unit, duration: *dur }
                    } else {
                        EventKind::Activity { activity: rule.key.clone(), intensity: unit, duration: *dur }
                    }
                }
                5 => EventKind::Injury {
                    target: NODES[*pick % NODES.len()].to_string(),
                    injury: if *dur % 2 == 0 { InjuryKind::Scar } else { InjuryKind::Fracture },
                    severity: unit,
                    at: None,
                },
                6 => {
                    let truncate = *pick % 2 == 0;
                    EventKind::Injury {
                        target: if truncate { TRUNCATABLE[(*pick / 2) % 3].to_string() } else { "horn.left".to_string() },
                        injury: if truncate { InjuryKind::Truncate } else { InjuryKind::Loss },
                        severity: unit,
                        at: None,
                    }
                }
                7 if !injuries.is_empty() => {
                    EventKind::Recovery { injury_id: injuries[*pick % injuries.len()].clone(), amount: unit }
                }
                9 => EventKind::Cosmetic {
                    target: NODES[*pick % NODES.len()].to_string(),
                    cosmetic: "marking".to_string(),
                    color: "#336699".to_string(),
                    at: None,
                    size: fx(0.01 + f64::from(*mag) / 2100.0),
                },
                10 if tick >= 150 => EventKind::RareActivation { feature: "crest".to_string() },
                11 => EventKind::Social { kind: ["handled", "play", "isolation"][*pick % 3].to_string(), valence: fx(signed), intensity: unit },
                12 => EventKind::Learning { skill: ["fetch", "climb"][*pick % 2].to_string(), amount: unit },
                _ => EventKind::Conditioning {
                    behavior: ["bold", "alert", "calm"][*pick % 3].to_string(),
                    strength: fx(signed),
                },
            };
            cursor = match &kind {
                EventKind::TimeAdvance { ticks } => tick + ticks,
                _ => tick,
            };
            if matches!(kind, EventKind::Injury { .. }) {
                injuries.push(id.clone());
            }
            log.push(ev(&id, tick, kind));
        }

        let mut incremental = initial_state(&sp, &g).unwrap();
        for e in &log {
            prop_assert!(apply_event(&sp, &g, &mut incremental, e).is_ok(), "event {} rejected", e.id);
        }
        let replayed = replay(&sp, &g, &log, None).unwrap();

        for s in [&incremental] {
            prop_assert!(s.maturation >= Fx::ZERO && s.maturation <= Fx::ONE);
            prop_assert!(s.growth >= Fx::ZERO && s.growth <= Fx::ONE);
            prop_assert!(s.elder >= Fx::ZERO && s.elder <= Fx::ONE);
            for rule in &sp.responses {
                let a = adapt(s, &rule.target);
                prop_assert!(a >= Fx::ZERO && a <= rule.saturation);
            }
            for c in s.conditioning.values().chain(s.social.values()) {
                prop_assert!(*c >= -Fx::ONE && *c <= Fx::ONE);
            }
            for k in s.skills.values() {
                prop_assert!(*k >= Fx::ZERO && *k <= Fx::ONE);
            }
        }
        prop_assert_eq!(incremental, replayed);
    }
}
