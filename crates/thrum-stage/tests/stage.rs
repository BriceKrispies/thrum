//! What must hold in the scene the page plays, whoever is in it.
use std::collections::BTreeSet;
use thrum_core::glam::Vec2;
use thrum_core::Vec3;
use thrum_stage::{Deed, Doing, Kit, Stage, RADIUS, STEP};

fn yard() -> Stage {
    let d = serde_json::from_str(include_str!("../scenes/yard.json")).expect("the yard reads");
    Stage::new(&d).expect("the yard is set")
}

fn alone() -> Stage {
    let mut s = yard();
    s.actors.truncate(1);
    s
}

fn put(s: &mut Stage, who: usize, at: Vec2) {
    s.actors[who].pos = Vec3::new(at.x, s.world.ground(at), at.y);
}

fn run(s: &mut Stage, seconds: f32) {
    for _ in 0..(seconds / STEP) as usize {
        s.step();
    }
}

#[test]
fn nobody_walks_into_things_from_any_side() {
    let mut s = alone();
    for k in 0..s.world.solids.len() {
        for side in 0..12 {
            let at = s.world.solids[k].at;
            // From as far out as is still in the clear.
            let start = at + Vec2::from_angle(side as f32 * std::f32::consts::TAU / 12.0) * 2.6;
            let start = s.world.push_out(start, s.world.ground(start), 1.75, RADIUS);
            put(&mut s, 0, start);
            for _ in 0..150 {
                s.input.go = (at - s.actors[0].flat()).normalize_or_zero();
                s.step();
                let a = &s.actors[0];
                for (i, o) in s.world.solids.iter().enumerate() {
                    let over = a.pos.y + 0.31 >= o.top;
                    assert!(over || o.clearance(a.flat()).0 > RADIUS - 0.02, "inside solid {i} walking at solid {k} from side {side}: {:?}", a.pos);
                }
            }
        }
    }
}

#[test]
fn a_dash_stops_at_a_tree() {
    let mut s = alone();
    let dash = Deed { seconds: 0.4, travel: vec![24.0], ..Default::default() };
    s.set_kit(0, Kit { deeds: [("dash".to_string(), dash)].into(), ..Default::default() });
    let tree = *s.world.solids.iter().find(|o| o.top - o.base == 4.0).unwrap();
    for i in 0..20 {
        put(&mut s, 0, tree.at - Vec2::X * (1.5 + i as f32 * 0.02));
        s.actors[0].yaw = std::f32::consts::FRAC_PI_2;
        s.input.deed = Some("dash".into());
        run(&mut s, 0.6);
        assert!(s.actors[0].pos.x < tree.at.x, "went through from {i}");
    }
}

#[test]
fn feet_follow_the_hills_and_the_fence_holds() {
    let mut s = alone();
    let (mut lowest, mut highest) = (f32::MAX, f32::MIN);
    for way in 0..16 {
        s.input.go = Vec2::from_angle(way as f32 * 2.4);
        for _ in 0..200 {
            s.step();
            let a = &s.actors[0];
            if a.doing == Doing::Free {
                let g = s.world.ground(a.flat());
                assert!((a.pos.y - s.world.support(a.flat(), a.pos.y)).abs() < 1e-3, "off the ground at {:?}", a.pos);
                (lowest, highest) = (lowest.min(g), highest.max(g));
            }
            assert!(a.flat().abs().max_element() <= s.world.land.half);
        }
    }
    assert!(highest - lowest > 0.4, "the walk never left the level: {lowest}..{highest}");
}

#[test]
fn a_jump_gets_onto_the_bench_but_a_walk_does_not() {
    for jump in [false, true] {
        let mut s = alone();
        put(&mut s, 0, Vec2::new(0.0, 1.45));
        s.input.go = Vec2::Y;
        let mut top = 0f32;
        for i in 0..90 {
            s.input.jump = jump && i == 13;
            s.step();
            if s.actors[0].doing == Doing::Free {
                top = top.max(s.actors[0].pos.y);
            }
        }
        assert_eq!(jump, (top - 0.52).abs() < 0.02, "jump {jump}: stood at {top}");
    }
}

#[test]
fn rounds_reach_every_stop() {
    let mut s = yard();
    // Out of their way, so nobody stops for a chat.
    put(&mut s, 0, Vec2::splat(13.0));
    let mut seen = [BTreeSet::new(), BTreeSet::new()];
    for _ in 0..(150.0 / STEP) as usize {
        s.step();
        for (k, a) in s.actors[1..].iter().enumerate() {
            seen[k].extend(a.spot().map(|spot| s.world.spots[spot].id.clone()));
        }
    }
    let names = |list: &[&str]| list.iter().map(|x| x.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(seen[0], names(&["stall", "tree", "whetstone", "bench"]));
    assert_eq!(seen[1], names(&["dummy", "south", "east", "west"]));
}

#[test]
fn a_companion_catches_up_around_the_obstacles() {
    let mut s = yard();
    let mara = s.index("mara").unwrap();
    s.set_role(mara, "companion").unwrap();
    put(&mut s, 0, Vec2::new(-3.6, -6.4)); // behind the stall
    run(&mut s, 12.0);
    assert!(s.actors[mara].flat().distance(s.actors[0].flat()) < 2.8, "left behind at {:?}", s.actors[mara].pos);
}

#[test]
fn taking_over_an_actor_swaps_the_roles_and_moves_nobody() {
    let mut s = yard();
    run(&mut s, 3.0);
    let before: Vec<_> = s.actors.iter().map(|a| a.pos).collect();
    let bram = s.index("bram").unwrap();
    s.set_role(bram, "player").unwrap();
    assert_eq!(s.actors.iter().map(|a| a.pos).collect::<Vec<_>>(), before);
    assert_eq!((s.player(), s.actors[0].role.as_str()), (Some(bram), "guard"));
    // The thumb now moves Bram, and the old self goes about Bram's rounds.
    s.input.go = Vec2::X;
    run(&mut s, 3.0);
    assert!(s.actors[bram].pos.x > before[bram].x + 1.0);
    assert!(s.actors[0].pos.distance(before[0]) > 1.0);
}

/// Press `attack` (or another deed) at these moments, and list the deeds that begin.
fn swings(presses: &[(f32, &str)], walk_from: f32) -> Vec<String> {
    let mut s = alone();
    let swing = |next: Option<&str>| Deed { seconds: 1.4, open: Some(0.5), next: next.map(str::to_string), ..Default::default() };
    let deeds = [("attack", swing(Some("attack 2"))), ("attack 2", swing(Some("attack 3"))), ("attack 3", swing(None)), ("roll", swing(None))];
    s.set_kit(0, Kit { deeds: deeds.map(|(n, d)| (n.to_string(), d)).into(), ..Default::default() });
    let (mut out, mut before) = (Vec::new(), None);
    for i in 0..(6.0 / STEP) as usize {
        let now = i as f32 * STEP;
        s.input.deed = presses.iter().find(|(t, _)| (*t / STEP) as usize == i).map(|(_, d)| d.to_string());
        s.input.go = if now >= walk_from { Vec2::X } else { Vec2::ZERO };
        s.step();
        let doing = match &s.actors[0].doing {
            Doing::Once { deed, t, .. } => Some((deed.clone(), *t)),
            _ => None,
        };
        if let Some((deed, t)) = &doing {
            if before.as_ref().is_none_or(|(d, was)| d != deed || t < was) {
                out.push(deed.clone());
            }
        }
        before = doing;
    }
    out
}

#[test]
fn an_attack_pressed_again_in_time_goes_on_to_the_next_swing() {
    let a = "attack";
    assert_eq!(swings(&[(0.1, a)], 9.0), ["attack"]);
    assert_eq!(swings(&[(0.1, a), (0.3, a)], 9.0), ["attack", "attack 2"]);
    // Three taps at once are remembered, and so are three in time with the swings.
    assert_eq!(swings(&[(0.1, a), (0.2, a), (0.3, a)], 9.0), ["attack", "attack 2", "attack 3"]);
    assert_eq!(swings(&[(0.1, a), (0.5, a), (1.0, a)], 9.0), ["attack", "attack 2", "attack 3"]);
    // During the recovery is still in time; long after it is a new attack.
    assert_eq!(swings(&[(0.1, a), (1.3, a)], 9.0), ["attack", "attack 2"]);
    assert_eq!(swings(&[(0.1, a), (2.5, a)], 9.0), ["attack", "attack"]);
    // Mashing does not run over into another round by itself.
    assert_eq!(swings(&[(0.1, a), (0.2, a), (0.3, a), (0.4, a), (0.5, a)], 9.0), ["attack", "attack 2", "attack 3"]);
}

#[test]
fn a_roll_waits_for_the_blow_and_replaces_further_swings() {
    assert_eq!(swings(&[(0.1, "attack"), (0.2, "attack"), (0.3, "roll")], 9.0), ["attack", "roll"]);
    // Walking off cuts the recovery short, and the next press soon after still goes on.
    assert_eq!(swings(&[(0.1, "attack"), (0.8, "attack")], 0.2), ["attack", "attack 2"]);
}

#[test]
fn the_thumb_is_obeyed_at_once() {
    let mut s = alone();
    s.input.go = Vec2::X;
    s.step();
    assert_eq!(s.actors[0].vel.length(), s.actors[0].kit.top, "at top speed in one step");
    run(&mut s, 0.2);
    assert!(s.actors[0].ahead().dot(Vec2::X) > 0.98, "and facing that way soon after");
    s.input.go = -Vec2::X;
    s.step();
    assert!(s.actors[0].vel.x < -4.9, "straight back the other way");
    s.input.go = Vec2::ZERO;
    s.step();
    assert_eq!(s.actors[0].vel.length(), 0.0, "and standing still in one step");
}
