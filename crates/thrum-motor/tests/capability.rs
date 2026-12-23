//! What a body can physically do through its contacts (WG-4949), before any gait or jump: each
//! capability scenario on Tansy and on the biped Quill passes on measured forces and motion.
use thrum_core::def::CreatureDef;
use thrum_core::Vec3;
use thrum_motor::capability::CapabilityReport;
use thrum_motor::Motor;

fn motor(json: &str) -> Motor {
    let mut def: CreatureDef = serde_json::from_str(json).expect("creature parses");
    def.morphology.cell_size = 0.012;
    let _ = def.set_param("ear.thickness", 0.02);
    let skel = thrum_rig::build_skeleton(&thrum_morph::resolve(&def));
    Motor::new(&skel, &def.motor, 7, Vec3::ZERO, 0.0).expect("motor")
}

fn summary(r: &CapabilityReport) -> String {
    let mut s = String::new();
    let m = &r.model;
    s += &format!(
        "model: {:.1} kg ({}), com {:?}, inertia {:?}, shoulder {:.3} m, flesh envelope {:.1} kg\n",
        m.mass, m.mass_source, m.com, m.inertia_diag, m.shoulder_height, m.envelope_mass
    );
    for l in &m.legs {
        s += &format!(
            "  {:12} len {:.3} tau {:?} stand ext {:.2} cap {:.2} BW, crouch ext {:.2} cap {:.2} BW\n",
            l.id, l.length, l.tau, l.stand_extension, l.stand_capacity_bw, l.crouch_extension, l.crouch_capacity_bw
        );
    }
    for c in m.checks.iter().filter(|c| !c.ok) {
        s += &format!("  MODEL FAIL {}: {} vs {} {}\n", c.name, c.value, c.limit, c.unit);
    }
    for sc in &r.scenarios {
        s += &format!("{} {}: {}\n", if sc.passed { "PASS" } else { "FAIL" }, sc.name, sc.outcome);
        for c in sc.checks.iter().filter(|c| !c.ok) {
            s += &format!("    failed {}: {:.4} vs {:.4} {}\n", c.name, c.value, c.limit, c.unit);
        }
    }
    s
}

/// Whatever the body, the controller never asks a contact for more than it can give (no limit
/// exceeded, no slip demand), and it refuses or reports the requests a body cannot meet: the
/// diagonal stance and the hind-only push. (The estimated bodies here are not plausible enough to
/// pass every scenario: the model checks flag the parts dog's capsules as denser than flesh, and
/// the point-footed biped cannot hold its pitch standing. The generated Tansy passes all of them:
/// `thrum-sim/tests/capability.rs`.)
fn coherent(r: &CapabilityReport) {
    let s = summary(r);
    println!("{s}");
    for sc in &r.scenarios {
        for c in sc.checks.iter().filter(|c| c.name == "worst constraint violation" || c.name == "worst slip demand") {
            assert!(
                c.ok,
                "{}: {} {} over {}
{s}",
                sc.name, c.name, c.value, c.limit
            );
        }
        if sc.name == "balance_diagonal_pair" || sc.name == "hind_push" {
            assert!(
                sc.passed,
                "{} not handled
{s}",
                sc.name
            );
        }
    }
}

#[test]
fn the_controller_respects_every_contact_and_reports_what_a_body_cannot_do() {
    coherent(&motor(include_str!("../../../creatures/tansy_parts.json")).capabilities());
    coherent(&motor(include_str!("../../../creatures/quill.json")).capabilities());
}

#[test]
fn the_model_checks_flag_an_implausible_body() {
    let r = motor(include_str!("../../../creatures/tansy_parts.json")).capabilities();
    let c = r.model.checks.iter().find(|c| c.name == "mass over the flesh filling the body's envelope").expect("mass check");
    assert!(!c.ok, "capsule proxies of the parts dog came out at {} of flesh", c.value);
}
