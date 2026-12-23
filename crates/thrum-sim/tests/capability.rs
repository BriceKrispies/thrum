//! The generated Tansy, with her physical body, can do what locomotion is built on (WG-4949):
//! every check of her physical model passes, and she stands, balances on three feet, crouches,
//! extends upward and lands a drop on her feet, on measured forces and motion; the requests her
//! body cannot meet (a diagonal stance, a hind-only push) are refused or reported.
use thrum_core::def::CreatureDef;
use thrum_core::Vec3;
use thrum_sim::World;

const TANSY: &str = include_str!("../../../creatures/tansy.json");
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

#[test]
fn generated_tansy_has_the_physical_capabilities_locomotion_needs() {
    let def: CreatureDef = serde_json::from_str(TANSY).expect("shipped creature parses");
    let id = def.id.clone();
    let mut w = World::new();
    w.set_asset_root(ROOT);
    w.add_creature(def, Vec3::ZERO, 0.0).expect("tansy builds");
    let r = w.creature(&id).expect("tansy").motor.capabilities();
    assert_eq!(r.model.mass_source, "body", "the capabilities ran on an estimate, not her physical body");
    let mut s = String::new();
    for c in r.model.checks.iter().filter(|c| !c.ok) {
        s += &format!("model check failed: {} {} vs {}\n", c.name, c.value, c.limit);
    }
    for sc in &r.scenarios {
        s += &format!("{} {}: {}\n", if sc.passed { "PASS" } else { "FAIL" }, sc.name, sc.outcome);
        for c in sc.checks.iter().filter(|c| !c.ok) {
            s += &format!("    failed {}: {} vs {} {}\n", c.name, c.value, c.limit, c.unit);
        }
    }
    println!("{s}");
    assert!(r.passed(), "{s}");
}
