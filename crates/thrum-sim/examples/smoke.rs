//! Smoke run: embed the default policy if asked, then simulate and print a summary.
use thrum_core::def::CreatureDef;
use thrum_core::world::{ObjectKind, StimulusKind, WorldObject};
use thrum_core::Vec3;
use thrum_sim::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut def: CreatureDef = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    if args.get(2).map(|s| s == "--embed-default-policy").unwrap_or(false) {
        def.behavior = thrum_mind::default_behavior();
        std::fs::write(&args[1], serde_json::to_string_pretty(&def).unwrap()).unwrap();
        println!("embedded");
        return;
    }
    let mut w = World::new();
    w.add_creature(def, Vec3::ZERO, 0.0).unwrap();
    w.start_recording();
    w.inject_at(
        120,
        StimulusKind::ObjectAppear {
            object: WorldObject {
                id: "ball".into(),
                kind: ObjectKind::Ball,
                pos: Vec3::new(0.6, 0.0, 1.8),
                vel: Vec3::ZERO,
                radius: 0.06,
                color: [0.9, 0.3, 0.2],
                solid: false,
                target: None,
                speed: 0.0,
            },
        },
    );
    let (mut slide, mut pen, mut exc, mut acc) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for _ in 0..900 {
        w.step();
        let d = &w.creatures[0].frame.diag;
        slide = slide.max(d.foot_slide);
        pen = pen.max(d.penetration);
        exc = exc.max(d.limit_excess);
        acc = acc.max(d.max_joint_accel);
    }
    let rec = w.stop_recording().unwrap();
    let s = summarize(&w.history[0]);
    println!("timeline {:?}", s.timeline);
    println!("travel {:.2} m, max fear {:.2}, min focus dist {:?}, final pos {:?}", s.distance_travelled, s.max_fear, s.min_focus_distance, s.final_pos);
    println!("max slide {slide:.5} pen {pen:.5} limit excess {exc:.3} joint accel {acc:.0}");
    let mut kinds = std::collections::BTreeMap::new();
    for e in &w.trace {
        *kinds.entry(e.kind.clone()).or_insert(0u32) += 1;
    }
    println!("trace kinds {kinds:?}");
    let (_, rep) = replay(&rec, &[]).unwrap();
    println!("replay: checkpoints {} diverged_at {:?}", rep.checkpoints, rep.diverged_at);
    let (w2, _) = replay(
        &rec,
        &[
            Override { creature: "tansy".into(), path: "personality.caution".into(), value: 0.95 },
            Override { creature: "tansy".into(), path: "personality.confidence".into(), value: 0.1 },
        ],
    )
    .unwrap();
    println!("override diff: {}", compare(&w.history[0], &w2.history[0]).summary);
}
