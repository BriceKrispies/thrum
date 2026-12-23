//! Scripted scenarios and the built-in library.
//!
//! Conventions: +Y up, +Z forward (a creature at yaw 0 faces +Z), +X is its left,
//! metres. All stimulus positions are absolute world positions, computed here from the
//! actors' start positions.
use serde::{Deserialize, Serialize};
use thrum_core::world::{Environment, ObjectKind, Stimulus, StimulusKind, Terrain, WorldObject};
use thrum_core::Vec3;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scenario {
    pub id: String,
    pub title: String,
    pub description: String,
    /// Seconds.
    pub duration: f32,
    pub env: Environment,
    pub actors: Vec<Actor>,
    /// Tick-stamped stimuli, sorted by tick.
    pub stimuli: Vec<Stimulus>,
    pub expect: Vec<Expectation>,
}

/// A creature placed in the scenario. Its id is `<def.id><id_suffix>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Actor {
    pub id_suffix: String,
    pub pos: [f32; 3],
    pub yaw: f32,
    /// Parameter paths such as `personality.caution`, applied after placement.
    pub overrides: Vec<(String, f32)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Expectation {
    /// The named actor (by id suffix) must spend at least `min_seconds` in any of the listed intent ids.
    TimeIn { actor: String, intents: Vec<String>, min_seconds: f32 },
    /// The actor must never enter any of these intents.
    Never { actor: String, intents: Vec<String> },
    /// The actor must end within a distance of a world point (measured on the ground plane).
    EndsWithin { actor: String, point: [f32; 3], distance: f32 },
    /// The actor must end beyond a distance of a world point (ground plane).
    EndsBeyond { actor: String, point: [f32; 3], distance: f32 },
    /// Two actors must behave differently (`thrum_sim::compare(..).different`).
    Differs { a: String, b: String },
    /// A motion metric (see `MotionMetrics::get`) must stay at or below a bound for every actor.
    MetricAtMost { metric: String, max: f32 },
}

impl Scenario {
    /// Number of simulation ticks the scenario runs for.
    pub fn ticks(&self) -> u64 {
        (self.duration.max(0.0) * thrum_sim::TICKS_PER_SECOND as f32).round() as u64
    }
}

fn tick(seconds: f32) -> u64 {
    (seconds * thrum_sim::TICKS_PER_SECOND as f32).round() as u64
}

fn object(id: &str, kind: ObjectKind, x: f32, z: f32, radius: f32) -> WorldObject {
    let color = match kind {
        ObjectKind::Ball => [0.85, 0.35, 0.25],
        ObjectKind::Box => [0.55, 0.5, 0.45],
        ObjectKind::Food => [0.35, 0.7, 0.3],
        ObjectKind::Critter => [0.45, 0.35, 0.6],
    };
    // y stays 0: the world places the object on the ground when it appears.
    WorldObject { id: id.into(), kind, pos: Vec3::new(x, 0.0, z), vel: Vec3::ZERO, radius, color, solid: false, target: None, speed: 0.0 }
}

fn appear(t: f32, o: WorldObject) -> Stimulus {
    Stimulus { tick: tick(t), kind: StimulusKind::ObjectAppear { object: o } }
}

fn move_to(t: f32, id: &str, x: f32, z: f32, speed: f32) -> Stimulus {
    Stimulus { tick: tick(t), kind: StimulusKind::ObjectMove { id: id.into(), to: Vec3::new(x, 0.0, z), speed } }
}

fn sound(t: f32, x: f32, z: f32, loudness: f32, label: &str) -> Stimulus {
    Stimulus { tick: tick(t), kind: StimulusKind::Sound { pos: Vec3::new(x, 0.1, z), loudness, label: label.into() } }
}

/// Retarget an object along a list of waypoints, one `ObjectMove` per leg, scheduled so
/// each leg starts when the previous one should have finished. Returns the stimuli and
/// the time the last leg ends.
fn path(start: f32, id: &str, from: (f32, f32), waypoints: &[(f32, f32)], speed: f32) -> (Vec<Stimulus>, f32) {
    let mut out = Vec::new();
    let (mut t, mut at) = (start, from);
    for &(x, z) in waypoints {
        out.push(move_to(t, id, x, z, speed));
        let d = ((x - at.0).powi(2) + (z - at.1).powi(2)).sqrt();
        t += d / speed;
        at = (x, z);
    }
    (out, t)
}

fn actor(suffix: &str, x: f32, z: f32, overrides: &[(&str, f32)]) -> Actor {
    Actor { id_suffix: suffix.into(), pos: [x, 0.0, z], yaw: 0.0, overrides: overrides.iter().map(|(k, v)| (k.to_string(), *v)).collect() }
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn time_in(actor: &str, intents: &[&str], min_seconds: f32) -> Expectation {
    Expectation::TimeIn { actor: actor.into(), intents: names(intents), min_seconds }
}

fn at_most(metric: &str, max: f32) -> Expectation {
    Expectation::MetricAtMost { metric: metric.into(), max }
}

fn scenario(id: &str, title: &str, description: &str, duration: f32, actors: Vec<Actor>, mut stimuli: Vec<Stimulus>, expect: Vec<Expectation>) -> Scenario {
    stimuli.sort_by_key(|s| s.tick);
    Scenario { id: id.into(), title: title.into(), description: description.into(), duration, env: Environment::default(), actors, stimuli, expect }
}

/// Drive the actor with id suffix `actor` along `heading` (rad, 0 faces +Z) at `speed` (a fraction
/// of its top speed) from `t` seconds on.
fn run_along(t: f32, actor: &str, heading: f32, speed: f32) -> Stimulus {
    use thrum_core::directive::{Drive, DriveGoal, SpeedProfile, Until};
    let drive = Drive {
        id: "run".into(),
        goal: DriveGoal::Travel { to: None, heading: Some(heading), toward: None },
        speed: if speed >= 1.0 { SpeedProfile::Max } else { SpeedProfile::Fixed(speed) },
        manner: Default::default(),
        until: Until::Forever,
        priority: 0.95,
    };
    Stimulus { tick: tick(t), kind: StimulusKind::Direct { creature: actor.into(), drive: Some(drive) } }
}

/// Ask the actor with id suffix `actor` to jump at `t` seconds.
fn leap(t: f32, actor: &str) -> Stimulus {
    Stimulus { tick: tick(t), kind: StimulusKind::Act { creature: actor.into(), action: thrum_core::directive::Action::Leap } }
}

/// What every locomotion scenario holds the motion to (WG-4964): the body never touches the
/// ground, planted feet neither hang nor slide, and the stride follows the motion-capture
/// reference in its period, steadiness, bounce and pitch.
fn locomotion_expectations() -> Vec<Expectation> {
    vec![
        at_most("body_contact_ticks", 0.0),
        at_most("hanging_fraction", 0.02),
        at_most("foot_slide_max", 0.01),
        at_most("stride_period_error", 0.15),
        at_most("stride_period_cv", 0.05),
        at_most("bounce_error", 0.3),
        at_most("pitch_error", 0.3),
    ]
}

/// Intents that show attention to something in the world.
const ATTENTIVE: [&str; 3] = ["observe", "approach", "investigate"];

/// The built-in library. Every scenario works with any creature definition.
pub fn library() -> Vec<Scenario> {
    let mut v = Vec::new();

    v.push(scenario(
        "idle_empty",
        "Idle in an empty world",
        "Nothing happens for twenty seconds. The creature should stay calm, never flee or retreat, and its idle motion should be neither frozen nor a mechanical loop.",
        20.0,
        vec![actor("", 0.0, 0.0, &[])],
        vec![],
        vec![
            Expectation::Never { actor: "".into(), intents: names(&["flee", "retreat"]) },
            at_most("idle_com_speed_rms", 0.05),
            at_most("idle_repetition", 0.9),
            at_most("foot_slide_max", 0.005),
        ],
    ));

    v.push(scenario(
        "stimulus_side",
        "Ball appears off to the side",
        "A ball appears 1.2 m to the creature's left and 0.4 m ahead of its root at 2 s: inside the field of view of a long-bodied creature whose eyes sit well ahead of its root, but well off axis. The creature should notice and attend.",
        10.0,
        vec![actor("", 0.0, 0.0, &[])],
        vec![appear(2.0, object("ball", ObjectKind::Ball, 1.2, 0.4, 0.08))],
        vec![time_in("", &ATTENTIVE, 1.0)],
    ));

    v.push(scenario(
        "object_approach",
        "Unfamiliar ball rolls up",
        "An unfamiliar ball appears 3 m ahead at 2 s and rolls towards the creature at 0.5 m/s, stopping 0.35 m short.",
        14.0,
        vec![actor("", 0.0, 0.0, &[])],
        vec![appear(2.0, object("ball", ObjectKind::Ball, 0.0, 3.0, 0.08)), move_to(2.0, "ball", 0.0, 0.35, 0.5)],
        vec![time_in("", &["observe", "approach", "investigate", "retreat", "flee"], 1.0)],
    ));

    {
        // Starts behind-left (about 3.5 m away, outside the view cone), swings out to the
        // left, then crosses 1.5 m in front of the creature.
        let waypoints = [(2.2, 0.0), (0.0, 1.5), (-1.6, 1.5)];
        let (mut moves, _end) = path(2.0, "critter", (1.5, -3.2), &waypoints, 0.6);
        let mut stimuli = vec![appear(2.0, object("critter", ObjectKind::Critter, 1.5, -3.2, 0.1))];
        stimuli.append(&mut moves);
        v.push(scenario(
            "creature_enters_view",
            "Something alive walks into view",
            "A critter object appears 3.5 m away behind-left, outside the view cone, and walks an arc into view passing 1.5 m in front. A second real creature is exercised by personality_contrast.",
            20.0,
            vec![actor("", 0.0, 0.0, &[])],
            stimuli,
            vec![time_in("", &ATTENTIVE, 1.0)],
        ));
    }

    // Locomotion benchmark (WG-4964): a sprint, slowing down, a turn at speed, and jumps
    // commanded at three points in the stride. The first second is standing.
    {
        let mut e = locomotion_expectations();
        e.push(at_most("speed_error_mean", 0.2));
        v.push(scenario(
            "locomotion_sprint",
            "Sprint in a straight line",
            "From standing, a drive to run straight ahead at full speed from 1 s. The gallop must follow the motion-capture reference without the body touching the ground or feet hanging or sliding, at the wanted speed.",
            10.0,
            vec![actor("", 0.0, 0.0, &[])],
            vec![run_along(1.0, "", 0.0, 1.0)],
            e,
        ));
    }
    v.push(scenario(
        "locomotion_slow_down",
        "Sprint, then slow to a trot",
        "Full speed from 1 s, then at 6 s the drive asks for a third of top speed. The gait must come down through the canter to a trot without stumbling.",
        10.0,
        vec![actor("", 0.0, 0.0, &[])],
        vec![run_along(1.0, "", 0.0, 1.0), run_along(6.0, "", 0.0, 0.35)],
        locomotion_expectations(),
    ));
    v.push(scenario(
        "locomotion_turn",
        "Turn while galloping",
        "Full speed from 1 s; at 5 s the heading the drive asks for swings 70 degrees to the left. The body must carry the turn at speed.",
        10.0,
        vec![actor("", 0.0, 0.0, &[])],
        vec![run_along(1.0, "", 0.0, 1.0), run_along(5.0, "", 1.2, 1.0)],
        locomotion_expectations(),
    ));
    for (id, t) in [("leap_from_gallop_a", 5.0f32), ("leap_from_gallop_b", 5.12), ("leap_from_gallop_c", 5.24)] {
        v.push(scenario(
            id,
            "Jump from a gallop",
            "Full speed from 1 s, and a jump asked for at a point in the stride (the three scenarios differ by about a third of a stride). The jump must take off, fly and land without the body touching the ground, and the gallop must carry on.",
            8.0,
            vec![actor("", 0.0, 0.0, &[])],
            vec![run_along(1.0, "", 0.0, 1.0), leap(t, "")],
            vec![at_most("body_contact_ticks", 0.0), at_most("hanging_fraction", 0.02)],
        ));
    }

    v.push(scenario(
        "cautious_approach",
        "Cautious but curious approach",
        "A small food item sits 1.6 m ahead from 1 s. The creature is both cautious (0.8) and highly curious (0.85): it should still approach and end up near the item.",
        24.0,
        vec![actor("", 0.0, 0.0, &[("personality.caution", 0.8), ("personality.curiosity", 0.85)])],
        vec![appear(1.0, object("food", ObjectKind::Food, 0.0, 1.6, 0.04))],
        vec![time_in("", &["approach"], 1.0), Expectation::EndsWithin { actor: "".into(), point: [0.0, 0.0, 1.6], distance: 0.8 }],
    ));

    {
        let mut s = scenario(
            "uneven_terrain_walk",
            "Walk across uneven ground",
            "Gentle hills; a food item 2.5 m ahead draws the creature across the ground. Penetration and foot slide must stay bounded.",
            24.0,
            vec![actor("", 0.0, 0.0, &[])],
            vec![appear(1.0, object("food", ObjectKind::Food, 0.0, 2.5, 0.04))],
            vec![at_most("penetration_max", 0.01), at_most("foot_slide_max", 0.01)],
        );
        s.env.terrain = Terrain::Hills { amplitude: 0.05, scale: 0.9, seed: 7 };
        v.push(s);
    }

    v.push(scenario(
        "walk_to_attention",
        "Walking, then something grabs attention",
        "The creature walks towards food 2.5 m ahead. At 5 s a loud sound (0.9) occurs about 1.5 m to its side and a new ball appears there. Tests the transition from walking to stationary attention; joint acceleration must stay continuous.",
        16.0,
        vec![actor("", 0.0, 0.0, &[])],
        vec![
            appear(1.0, object("food", ObjectKind::Food, 0.0, 2.5, 0.04)),
            sound(5.0, 1.5, 1.0, 0.9, "clatter"),
            appear(5.0, object("ball", ObjectKind::Ball, 1.5, 1.0, 0.08)),
        ],
        vec![at_most("joint_accel_p99", 2500.0), at_most("discontinuities", 12.0)],
    ));

    v.push(scenario(
        "curiosity_to_avoidance",
        "Curiosity turns to avoidance",
        "A ball appears 2.8 m ahead at 1 s and sits still, letting curiosity build. At 8 s it charges at the creature at 1.2 m/s to 0.25 m. The creature should be drawn to it first and retreat or flee afterwards.",
        16.0,
        vec![actor("", 0.0, 0.0, &[])],
        vec![appear(1.0, object("ball", ObjectKind::Ball, 0.0, 2.8, 0.08)), move_to(8.0, "ball", 0.0, 0.25, 1.2)],
        vec![time_in("", &ATTENTIVE, 1.0), time_in("", &["retreat", "flee"], 0.5)],
    ));

    {
        let mut stimuli = vec![Stimulus { tick: 0, kind: StimulusKind::SetEnv { key: "noise".into(), value: Environment::default().noise } }];
        for t in [2.0, 6.0, 10.0, 14.0, 18.0] {
            stimuli.push(sound(t, 0.0, 2.0, 0.7, "tap"));
        }
        v.push(scenario(
            "repeated_stimuli",
            "The same sound, five times",
            "The same sound (0.7, 2 m ahead) at 2, 6, 10, 14 and 18 s with background noise unchanged. Habituation should lower the reaction; this is reported, not asserted.",
            24.0,
            vec![actor("", 0.0, 0.0, &[])],
            stimuli,
            vec![],
        ));
    }

    {
        let bold = actor(
            ".bold",
            -20.0,
            0.0,
            &[("personality.curiosity", 0.85), ("personality.caution", 0.2), ("personality.confidence", 0.85), ("personality.excitability", 0.6)],
        );
        let timid = actor(
            ".timid",
            20.0,
            0.0,
            &[("personality.curiosity", 0.4), ("personality.caution", 0.9), ("personality.confidence", 0.15), ("personality.excitability", 0.7)],
        );
        let mut stimuli = Vec::new();
        for (name, x) in [("bold", -20.0f32), ("timid", 20.0)] {
            let id = format!("ball.{name}");
            stimuli.push(appear(2.0, object(&id, ObjectKind::Ball, x, 2.5, 0.08)));
            stimuli.push(move_to(2.0, &id, x, 0.4, 0.45));
        }
        v.push(scenario(
            "personality_contrast",
            "Bold and timid, same ball",
            "Two actors of the same definition 40 m apart, so they cannot perceive each other, each get an identical ball 2.5 m ahead that approaches at 0.45 m/s to 0.4 m. A bold and a timid personality should behave differently.",
            16.0,
            vec![bold, timid],
            stimuli,
            vec![Expectation::Differs { a: ".bold".into(), b: ".timid".into() }],
        ));
    }

    v
}

pub fn by_id(id: &str) -> Option<Scenario> {
    library().into_iter().find(|s| s.id == id)
}
