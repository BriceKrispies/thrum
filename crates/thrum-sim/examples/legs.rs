//! Debug: report planted-foot slide events during an idle run.
use thrum_core::def::CreatureDef;
use thrum_core::Vec3;
use thrum_sim::*;

fn main() {
    let def: CreatureDef = serde_json::from_str(&std::fs::read_to_string("creatures/tansy.json").unwrap()).unwrap();
    let mut w = World::new();
    w.add_creature(def, Vec3::ZERO, 0.0).unwrap();
    for t in 0..1200 {
        w.step();
        let c = &w.creatures[0];
        let d = &c.frame.diag;
        if d.foot_slide > 0.002 {
            let s = c.motor.state();
            let legs: Vec<String> = d
                .contacts
                .iter()
                .map(|k| format!("{}:{}{:.4} ext{:.2} r{}", &k.leg[4..], if k.planted { "p" } else { "s" }, k.slide, k.extension, k.reached as u8))
                .collect();
            println!("t{t} {} v={:.3} yr={:.2} by={:.3} {}", c.intent.intent_id, d.speed, s.yaw_rate, s.body_y.x, legs.join(" "));
        }
    }
}
