//! Times the secondary-motion layer per tick on Tansy (release: `cargo run --release -p thrum-sim
//! --example bench_secondary`). The body is pushed back and forth so the springs work.
use std::time::Instant;
use thrum_core::def::CreatureDef;
use thrum_core::math::Xf;
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_sim::World;

fn main() {
    let root_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let text = std::fs::read_to_string(format!("{root_dir}/creatures/tansy.json")).expect("read tansy");
    let mut v: serde_json::Value = serde_json::from_str(&text).expect("parse");
    v["generator"]["quality"] = "low".into();
    v["generator"]["texture_size"] = 64.into();
    let def: CreatureDef = serde_json::from_value(v).expect("definition");
    let mut w = World::new();
    w.set_asset_root(root_dir);
    w.add_creature(def, Vec3::ZERO, 0.0).expect("build");
    let c = w.creature("tansy").expect("tansy");
    let mut sec = c.secondary.clone();
    let skel = &c.assets.skeleton;
    let rest = skel.rest_pose();
    let n = 20_000;
    let mut sink = 0.0f32;
    let t0 = Instant::now();
    for i in 0..n {
        let x = (i as f32 / 60.0 * 3.0).sin() * 0.5;
        let root = Xf::new(Vec3::new(x, 0.0, 0.0), Quat::IDENTITY);
        let mut pose = rest.clone();
        sec.apply(skel, &root, &mut pose, &Terrain::Flat);
        sink += pose.local[0].t.x;
    }
    let us = t0.elapsed().as_secs_f64() * 1e6 / n as f64;
    println!("{} soft bones, {} bones: {us:.2} us per tick (includes the pose clone) [{sink}]", sec.soft_bones().len(), skel.bones.len());
}
