//! The deterministic lexicon: plain-language directives become drives with the expected goal,
//! speed profile, end condition and manner. Targets come back as the words used.
use thrum_core::directive::{Drive, DriveGoal, SpeedProfile, Until};
use thrum_mind::directive::translate;

fn drive_of(text: &str) -> Drive {
    translate(text).unwrap_or_else(|e| panic!("`{text}` did not translate: {e}")).drive
}

fn forward() -> DriveGoal {
    DriveGoal::Travel { to: None, heading: None, toward: None }
}

fn toward(name: &str) -> DriveGoal {
    DriveGoal::Travel { to: None, heading: None, toward: Some(name.into()) }
}

fn fixed(v: f32) -> SpeedProfile {
    SpeedProfile::Fixed(v)
}

/// Fixed speeds are compared with a tolerance: a halved literal is not bit-equal to the literal.
fn assert_speed(got: SpeedProfile, want: SpeedProfile, text: &str) {
    match (got, want) {
        (SpeedProfile::Fixed(a), SpeedProfile::Fixed(b)) => {
            assert!((a - b).abs() < 1e-6, "`{text}`: speed {a} but expected {b}");
        }
        _ => assert_eq!(got, want, "`{text}`"),
    }
}

#[test]
fn lexicon_table_maps_phrases_to_drives() {
    // (text, goal, speed)
    let table: Vec<(&str, DriveGoal, SpeedProfile)> = vec![
        ("sneak up on the ball", DriveGoal::Approach { target: "ball".into() }, fixed(0.2)),
        ("wander and sniff around", DriveGoal::Explore { radius: 4.0 }, fixed(0.35)),
        ("come here", DriveGoal::Approach { target: "here".into() }, fixed(0.45)),
        ("calm down", DriveGoal::Rest, fixed(0.0)),
        ("play with the ball", DriveGoal::Play { target: "ball".into() }, fixed(0.6)),
        ("stop", DriveGoal::Stay, fixed(0.0)),
        ("run to the ball", toward("ball"), fixed(0.75)),
        ("go to the box for 5 seconds", toward("box"), fixed(0.5)),
        ("trot", forward(), fixed(0.55)),
        ("walk slowly", forward(), fixed(0.175)),
        ("run away from the critter", DriveGoal::Avoid { target: "critter".into() }, fixed(0.8)),
        ("chase the ball", DriveGoal::Play { target: "ball".into() }, fixed(0.9)),
        ("sit", DriveGoal::Stay, fixed(0.0)),
        ("go to the box flat out", toward("box"), SpeedProfile::Max),
        ("sneak", forward(), fixed(0.2)),
        ("stalk the box until tired", DriveGoal::Approach { target: "box".into() }, fixed(0.2)),
        ("go towards the critter gently", toward("critter"), fixed(0.25)),
        ("explore", DriveGoal::Explore { radius: 4.0 }, fixed(0.35)),
        ("avoid the box", DriveGoal::Avoid { target: "box".into() }, fixed(0.8)),
        ("fetch the ball", DriveGoal::Play { target: "ball".into() }, fixed(0.6)),
        ("wander", DriveGoal::Explore { radius: 4.0 }, fixed(0.35)),
        ("rest", DriveGoal::Rest, fixed(0.0)),
    ];
    assert!(table.len() >= 15);
    for (text, goal, speed) in table {
        let d = drive_of(text);
        assert_eq!(d.goal, goal, "`{text}`: goal");
        assert_speed(d.speed, speed, text);
    }
}

#[test]
fn full_sprint_ramps_to_full_speed_then_holds() {
    let d = drive_of("pick up speed until you're in a full sprint");
    assert_eq!(d.goal, forward());
    assert_eq!(d.speed, SpeedProfile::Ramp { from: 0.05, to: 1.0, seconds: 4.0 });
    assert_eq!(d.until, Until::Forever, "the ramp holds; the drive does not end at full speed");
}

#[test]
fn slow_down_ramps_down_to_a_walk() {
    let d = drive_of("slow down");
    assert_eq!(d.goal, forward());
    assert_eq!(d.speed, SpeedProfile::Ramp { from: 0.7, to: 0.2, seconds: 3.0 });
}

#[test]
fn accelerate_is_a_ramp_up() {
    let d = drive_of("accelerate");
    assert_eq!(d.speed, SpeedProfile::Ramp { from: 0.05, to: 0.8, seconds: 4.0 });
}

#[test]
fn stealthy_approach_sets_stealth_manner() {
    let d = drive_of("sneak up on the ball quietly");
    assert_eq!(d.goal, DriveGoal::Approach { target: "ball".into() });
    assert_eq!(d.manner.get("stealth").copied(), Some(0.8), "`quietly` overrides the default 0.9");
}

#[test]
fn play_is_playful() {
    let d = drive_of("play with the ball");
    assert_eq!(d.manner.get("playfulness").copied(), Some(0.8));
}

#[test]
fn durations_and_until_clauses_set_the_end_condition() {
    assert_eq!(drive_of("go to the box for 5 seconds").until, Until::Seconds(5.0));
    assert_eq!(drive_of("trot for 2.5 seconds").until, Until::Seconds(2.5));
    assert_eq!(drive_of("stalk the box until tired").until, Until::Tired(0.8));
    assert_eq!(drive_of("go to the box until you get there").until, Until::Arrived);
    assert_eq!(drive_of("trot").until, Until::Forever);
}

#[test]
fn understood_and_ignored_words_are_reported() {
    let t = translate("play with the ball and dance").expect("play is understood");
    assert_eq!(t.drive.goal, DriveGoal::Play { target: "ball".into() });
    assert!(t.understood.iter().any(|u| u.starts_with("play with")), "understood: {:?}", t.understood);
    assert_eq!(t.ignored, vec!["dance".to_string()]);
}

#[test]
fn wandering_and_sniffing_are_one_exploration() {
    let t = translate("wander and sniff around").expect("understood");
    assert!(t.ignored.is_empty(), "nothing is ignored: {:?}", t.ignored);
    assert_eq!(t.drive.goal, DriveGoal::Explore { radius: 4.0 });
}

#[test]
fn a_text_with_nothing_understood_is_refused() {
    let err = translate("dance the macarena").expect_err("no lexicon entry");
    assert!(err.contains("no part of the directive was understood"), "{err}");
}

#[test]
fn a_goal_verb_without_its_target_is_refused() {
    let err = translate("go to").expect_err("go to needs a target");
    assert!(err.contains("needs a target"), "{err}");
    assert!(translate("avoid").is_err());
}

#[test]
fn translated_drives_are_valid_and_serialize_round_trip() {
    for text in ["pick up speed until you're in a full sprint", "sneak up on the ball", "come here", "stalk the box until tired"] {
        let d = drive_of(text);
        d.validate().unwrap_or_else(|e| panic!("`{text}` produced an invalid drive: {e}"));
        let json = serde_json::to_string(&d).expect("serializes");
        let back: Drive = serde_json::from_str(&json).expect("parses back");
        assert_eq!(back, d, "`{text}` round trips");
    }
}

#[test]
fn jump_is_an_action_on_top_of_the_drive() {
    let t = translate("jump!").expect("jump is understood");
    assert_eq!(t.actions, vec![thrum_core::directive::Action::Leap]);
    assert!(!t.sets_drive, "a bare jump leaves the drives in force");
    let t = translate("sprint and leap").expect("understood");
    assert_eq!(t.actions, vec![thrum_core::directive::Action::Leap]);
    assert!(t.sets_drive, "sprint sets a pace");
}
