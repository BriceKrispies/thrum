//! Put every animal through proportions at their limits in all it does, and let it loose with a ball.
//!
//!     cargo run --release -p thrum-beast --example check -- out/animals
use std::collections::BTreeMap;
use thrum_beast::{About, Ball, Beast, Leader, Mind, Mover, Shape, Wish};
use thrum_core::glam::{Mat4, Vec2};
use thrum_core::Vec3;
use thrum_stage::{Description, World};

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("the folder of animals"));
    let list: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(dir.join("list.json")).unwrap()).unwrap();
    let scene: Description = serde_json::from_str(include_str!("../../thrum-stage/scenes/meadow.json")).unwrap();
    let world = World::new(&scene).unwrap();
    let yard: Description = serde_json::from_str(include_str!("../../thrum-stage/scenes/yard.json")).unwrap();
    let yard = World::new(&yard).unwrap();
    let d = Shape::default();
    let shapes = [
        ("own", d),
        ("tall", Shape { legs: 1.35, neck: 1.35, ..d }),
        ("squat", Shape { legs: 0.8, girth: 1.3, head: 1.3, ..d }),
        ("big head", Shape { head: 1.4, neck: 0.8, ears: 1.7, tail: 1.5, horns: 1.7, ..d }),
        ("small", Shape { size: 0.6, legs: 0.8, tail: 0.6, girth: 0.85, ..d }),
    ];
    let mut bad = 0;
    for a in &list {
        let id = a["id"].as_str().unwrap();
        let about: About = serde_json::from_value(a.clone()).unwrap();
        let beast = Beast::read(&std::fs::read(dir.join(format!("{id}.glb"))).unwrap(), about).unwrap();
        print!("{id:16}");
        let mut own = (0.0, 0.0);
        for (name, s) in &shapes {
            let b = beast.body(s);
            let (tear, sink) = strain(&b);
            if *name == "own" {
                own = (tear, sink);
            }
            // In shares of its height, over and above what the artist's own has. The claws of the two
            // that run on their hind legs may brush the ground when those are at their shortest.
            let odd = tear > own.0 + 0.03 || sink > own.1 + 0.08;
            bad += usize::from(odd);
            print!(" {name}: gap {:.0} sink {:.0} mm{} |", tear * b.height * 1000.0, sink * b.height * 1000.0, if odd { " !!" } else { "" });
        }
        println!();
        let b = beast.body(&d);
        let (mut m, mut mover) = (Mind::new(Vec2::new(2.0, 1.0), 5), Mover::default());
        m.ball = Some(Ball { pos: Vec3::new(-4.0, 1.0, 3.0), vel: Vec3::ZERO, radius: 0.16 });
        m.wish = Wish::Play;
        let (mut hits, mut was, mut far, mut quickest) = (0, false, 0.0f32, 0.0f32);
        for _ in 0..60 * 120 {
            m.step(&b, &world, 1.0 / 60.0);
            mover.pose(&b, m.speed, m.doing.as_ref().map(|(n, t)| (n.as_str(), *t)), 1.0 / 60.0);
            hits += usize::from(m.doing.is_some() && !was);
            was = m.doing.is_some();
            far = far.max(m.at.abs().max_element());
            quickest = quickest.max(m.speed);
        }
        let lost = hits < 5 || far > scene.land.half;
        bad += usize::from(lost);
        println!("    two minutes of ball: {hits} hits, {quickest:.1} m/s at most, {far:.0} m out{}", if lost { " !!" } else { "" });
        // Round every spot in the yard at a run, with a rest at each.
        let (mut m, mut leader) = (Mind::new(Vec2::new(0.5, 0.5), 9), Vec2::ZERO);
        m.wish = Wish::Heel;
        let (mut late, mut farthest, mut stuck, mut facing, mut hides) = (0, 0.0f32, 0, 0.0f32, 0);
        for s in yard.spots.iter().cycle().take(yard.spots.len() * 2) {
            let mut way = yard.path(leader, s.from).unwrap_or_default();
            let mut rest = 0;
            while rest < 240 {
                let goal = way.first().copied();
                let step = goal.map_or(Vec2::ZERO, |g| (g - leader).clamp_length_max(5.0 / 60.0));
                leader += step;
                if step != Vec2::ZERO {
                    facing = step.x.atan2(step.y);
                }
                if goal.is_some_and(|g| g.distance(leader) < 0.05) {
                    way.remove(0);
                }
                rest += i32::from(way.is_empty());
                m.leader = Some(Leader { at: leader, yaw: facing, speed: step.length() * 60.0, deed: None });
                m.step(&b, &yard, 1.0 / 60.0);
                farthest = farthest.max(m.at.distance(leader));
            }
            // Seen from behind them, is it in the way?
            let back = leader - Vec2::new(facing.sin(), facing.cos()) * 2.3;
            hides += usize::from((0..=8).any(|k| m.at.distance(leader.lerp(back, k as f32 / 8.0)) < 0.5));
            // Four seconds after they stop it ought to be there.
            let gap = m.at.distance(leader);
            late += usize::from(gap > 2.2 + b.long * 0.6);
            stuck += usize::from(!yard.clear(m.at, m.at));
        }
        bad += usize::from(late > 0);
        println!(
            "    at heel: {farthest:.1} m behind at most, late {late} times, in a tight place {stuck}, in the way {hides} of {}{}",
            yard.spots.len() * 2,
            if late > 0 { " !!" } else { "" }
        );
    }
    println!("{bad} things wrong");
    std::process::exit(i32::from(bad > 0));
}

/// The widest any seam opens, and the deepest anything goes under the ground, as shares of its height.
fn strain(b: &thrum_beast::Body) -> (f32, f32) {
    let mut same: BTreeMap<[i32; 3], Vec<usize>> = BTreeMap::new();
    for (i, v) in b.mesh.vertices.iter().enumerate() {
        same.entry(v.pos.map(|x| (x * 5000.0).round() as i32)).or_default().push(i);
    }
    let (mut tear, mut sink, mut worst) = (0.0f32, 0.0f32, String::new());
    for (name, c) in b.clips.iter().filter(|(n, _)| *n != "die") {
        for pose in c.poses.iter().step_by(3) {
            let m = pose.skin_matrices(&b.skel, &Mat4::IDENTITY);
            let p: Vec<Vec3> =
                b.mesh.vertices.iter().map(|v| (0..4).map(|k| m[v.joints[k] as usize].transform_point3(Vec3::from(v.pos)) * v.weights[k]).sum()).collect();
            for (v, q) in b.mesh.vertices.iter().zip(&p) {
                if -q.y > sink {
                    (sink, worst) = (-q.y, format!("{name}/{}", b.skel.bones[v.joints[0] as usize].name));
                }
            }
            for g in same.values() {
                tear = g.iter().fold(tear, |t, i| t.max(p[*i].distance(p[g[0]])));
            }
        }
    }
    if sink > 0.06 * b.height {
        print!(" [{worst}]");
    }
    (tear / b.height, sink / b.height)
}
