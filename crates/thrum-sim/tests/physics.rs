//! The physics checks of part-based creatures (docs/physics.md, section 4): the strength check
//! names legs too weak to hold the body, and the checks run only when requested.
use std::collections::BTreeMap;
use thrum_core::def::CreatureDef;
use thrum_sim::CreatureAssets;

fn load_def(name: &str) -> CreatureDef {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let text = std::fs::read_to_string(std::path::Path::new(root).join("creatures").join(name)).expect("read creature definition");
    serde_json::from_str(&text).expect("parse creature definition")
}

/// Quill's assets at the cell size the physics tests use, falling back to the file's own cell size.
fn quill() -> CreatureAssets {
    let mut def = load_def("quill.json");
    let mut timings = BTreeMap::new();
    let original = def.morphology.cell_size;
    def.morphology.cell_size = 0.01;
    let assets = CreatureAssets::build(&def, &mut timings).or_else(|_| {
        def.morphology.cell_size = original;
        CreatureAssets::build(&def, &mut timings)
    });
    assets.expect("build quill")
}

/// The strength check names the joints that cannot hold their share of the weight. Quill as
/// designed holds its rest pose (its knees fail only once it has crouched, which is a balance
/// matter, WG-4783), so the check is proven on Quill with its leg muscles cut to a fifth: then the
/// lower legs must be reported, with their percentage.
#[test]
fn the_strength_check_names_legs_too_weak_to_hold_the_body() {
    let mut assets = quill();
    assert!(assets.physics.is_some(), "Quill carries a physical body");
    assert!(!assets.gen_diagnostics.iter().any(|d| d.code.starts_with("physics.")), "the checks do not run until they are requested");
    let report = assets.physics_report().expect("Quill's report").clone();
    println!("quill as designed, leg joints (need as a share of tau_max):");
    for j in &report.strength.joints {
        println!("  {:<24} {:>6.1}%", j.name, 100.0 * j.fraction());
    }

    let mut weak = assets.physics.clone().expect("Quill's body");
    for j in weak.joints.iter_mut().filter(|j| j.name.starts_with("leg.")) {
        j.muscle.tau_max *= 0.2;
        j.muscle.p_max *= 0.2;
    }
    let weak_report = thrum_physics::inspect(&weak, &assets.skeleton).expect("weakened Quill's report");
    println!("quill with leg muscles at a fifth:");
    for j in &weak_report.strength.joints {
        println!("  {:<24} {:>6.1}%", j.name, 100.0 * j.fraction());
    }
    let diags = weak_report.diagnostics();
    let warning = diags
        .iter()
        .find(|d| d.code == "physics.strength" && d.severity == thrum_gen_core::Severity::Warning)
        .unwrap_or_else(|| panic!("no strength warning for legs at a fifth of their muscle: {:?}", diags.iter().map(|d| &d.message).collect::<Vec<_>>()));
    assert!(
        warning.subjects.iter().any(|s| s.starts_with("leg.")),
        "the warning names no leg joint: subjects {:?}, message {}",
        warning.subjects,
        warning.message
    );
    assert!(warning.message.contains('%'), "the warning gives the percentage: {}", warning.message);
}

#[test]
fn quill_checks_run_once() {
    let mut assets = quill();
    assert!(assets.physics_report().is_some());
    let after_first = assets.gen_diagnostics.iter().filter(|d| d.code.starts_with("physics.")).count();
    assert!(assets.physics_report().is_some());
    let after_second = assets.gen_diagnostics.iter().filter(|d| d.code.starts_with("physics.")).count();
    assert_eq!(after_first, after_second, "a second request appends nothing");
}
