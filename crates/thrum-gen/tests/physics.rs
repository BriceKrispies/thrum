//! Physical body of generated creatures (docs/physics.md, section 4): the body matches the mesh,
//! the checks are reported on request, and the serpent's trunk rests on its belly. Low mesh quality
//! and a 16 texture keep these cheap; physics does not read textures. The dog is generated once per
//! test binary and each test works on a clone, so the physics checks, which are cached with the
//! body, run once for the default dog.
mod common;

use std::sync::OnceLock;
use thrum_gen::{CreatureDocument, Diagnostic, GenSpec, Generated, Generator, MeshQuality, Severity};
use thrum_gen_bridge::bridge;

/// The generator section of a creature file under `creatures/`, with its saved document loaded, at
/// low quality and a 16 texture. Mirrors how `thrum-sim` reads a generator definition.
fn creature_spec(file: &str) -> GenSpec {
    let root = common::asset_root();
    let text = std::fs::read_to_string(root.join("creatures").join(file)).expect("read creature file");
    let value: serde_json::Value = serde_json::from_str(&text).expect("parse creature file");
    let mut generator = value["generator"].clone();
    let document = generator.get("document").and_then(|d| d.as_str()).map(str::to_string);
    if let Some(obj) = generator.as_object_mut() {
        obj.remove("document");
    }
    let mut spec: GenSpec = serde_json::from_value(generator).expect("generator section");
    if let Some(path) = document {
        let text = std::fs::read_to_string(root.join(&path)).expect("read creature document");
        spec.document = Some(Box::new(serde_json::from_str::<CreatureDocument>(&text).expect("parse creature document")));
    }
    spec.quality = MeshQuality::Low;
    spec.texture_size = 16;
    spec
}

fn generate(spec: &GenSpec) -> Generated {
    Generator::new(common::asset_root()).generate(spec).expect("generate")
}

/// The default dog, generated once for this test binary.
fn dog() -> Generated {
    static DOG: OnceLock<Generated> = OnceLock::new();
    DOG.get_or_init(|| generate(&creature_spec("tansy.json"))).clone()
}

/// Volume enclosed by a closed mesh (divergence theorem), as in the body tests.
fn signed_volume(mesh: &thrum_core::mesh::SkinnedMesh) -> f32 {
    let mut v = 0.0f64;
    for t in mesh.indices.chunks_exact(3) {
        let p = |i: u32| {
            let q = mesh.vertices[i as usize].pos;
            [q[0] as f64, q[1] as f64, q[2] as f64]
        };
        let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
        v += a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]);
    }
    (v / 6.0).abs() as f32
}

fn physics_diagnostics(g: &Generated) -> Vec<&Diagnostic> {
    g.diagnostics.iter().filter(|d| d.code.starts_with("physics.")).collect()
}

fn strength_warnings(g: &Generated) -> Vec<&Diagnostic> {
    physics_diagnostics(g).into_iter().filter(|d| d.code == "physics.strength" && d.severity == Severity::Warning).collect()
}

fn has_digit(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_digit())
}

#[test]
fn generated_dog_has_a_physical_body_that_matches_its_mesh() {
    let g = dog();
    let desc = g.physics.as_ref().expect("the dog carries a physical body");
    desc.validate().expect("every segment and joint of the dog's body is valid");
    assert!(desc.segments.len() >= 2, "a dog is more than one segment");
    for s in &desc.segments {
        assert!(s.mass > 0.0 && s.mass.is_finite(), "segment `{}` has mass {}", s.name, s.mass);
        assert!(s.inertia_positive_definite(), "segment `{}` inertia is not positive definite", s.name);
        assert!(s.hull.len() >= 4 && s.hull.len() <= 48, "segment `{}` has {} collider points", s.name, s.hull.len());
    }

    let bridged = bridge(&g.graph, &g.mesh, &g.rig).expect("bridge the dog");
    let enclosed = signed_volume(&bridged.mesh);
    let volume: f32 = desc.segments.iter().map(|s| s.volume).sum();
    let metrics_kg = thrum_gen_anatomy::body_metrics(&g.graph).mass_kg;
    println!(
        "dog: physical volume {volume:.5} m3 vs mesh signed volume {enclosed:.5} m3 (ratio {:.3}); physical mass {:.3} kg, BodyMetrics::mass_kg {metrics_kg:.3} kg (comparison only)",
        volume / enclosed,
        desc.total_mass()
    );
    assert!((volume / enclosed - 1.0).abs() <= 0.10, "physical volume {volume:.5} m3 is not within 10% of the mesh's enclosed volume {enclosed:.5} m3");

    let mut g = g;
    assert!(g.physics_report().is_some(), "the dog's checks run on request");
    let codes: Vec<&str> = physics_diagnostics(&g).iter().map(|d| d.code.as_str()).collect();
    assert!(codes.contains(&"physics.settle"), "settle diagnostic missing after the report: {codes:?}");
    assert!(codes.contains(&"physics.strength"), "strength diagnostic missing after the report: {codes:?}");
    for d in physics_diagnostics(&g) {
        assert!(has_digit(&d.message), "`{}` carries no numbers: {}", d.code, d.message);
    }
}

#[test]
fn the_checks_are_lazy_and_append_their_diagnostics_once() {
    let mut g = dog();
    let before = physics_diagnostics(&g).len();
    assert!(g.physics_report().is_some());
    let after_first = physics_diagnostics(&g).len();
    assert!(after_first > before, "the first request appends the physics diagnostics");
    assert!(g.physics_report().is_some());
    assert_eq!(physics_diagnostics(&g).len(), after_first, "a second request appends nothing");
}

#[test]
fn default_dog_has_no_strength_warning_and_the_girth_probe_is_reported() {
    let base = creature_spec("tansy.json");
    let mut default = dog();
    let default_worst = worst_leg_fraction(default.physics_report().expect("default report"));
    assert!(strength_warnings(&default).is_empty(), "the default dog has a strength warning");

    // Probe only: the `girth` genome trait is the one that thins the legs (`leg_width`); there is
    // no leg-only trait. The worst leg-joint margin is printed for both creatures.
    let min = Generator::new(common::asset_root()).params(&base).expect("params").into_iter().find(|p| p.path == "genome.girth").expect("girth trait").min;
    let mut thin_spec = base.clone();
    thin_spec.overrides.insert("genome.girth".to_string(), min);
    let mut thin = generate(&thin_spec);
    let thin_worst = worst_leg_fraction(thin.physics_report().expect("thin report"));
    println!("worst leg-joint need as a share of tau_max: default girth {:.1}%, girth {min} {:.1}%", 100.0 * default_worst, 100.0 * thin_worst);
    // `girth` also slims the barrel, so the body loses weight faster than the legs lose muscle:
    // measured, the minimum-girth dog's legs carry it with more margin. Reported, not asserted.
    assert!(thin_worst.is_finite() && thin_worst > 0.0 && strength_warnings(&thin).is_empty(), "the minimum-girth dog: {thin_worst}");
}

fn worst_leg_fraction(report: &thrum_physics::PhysicsReport) -> f32 {
    report.strength.joints.iter().map(|j| j.fraction()).fold(0.0, f32::max)
}

#[test]
fn serpent_trunk_rests_on_its_belly_and_the_profile_is_printed() {
    let mut g = generate(&creature_spec("serpent.json"));
    assert!(g.physics.is_some(), "the serpent carries a physical body");
    let report = g.physics_report().expect("the serpent's report").clone();
    let settle = &report.settle;
    println!("serpent settle: tipped {}, at rest {}, max tilt {:.1} deg, sag {:.3}", settle.tipped, settle.at_rest, settle.max_tilt_deg, settle.sag_ratio);
    for (name, h) in &settle.spine {
        println!("  {name:<24} {:>8.1} mm", 1000.0 * h);
    }
    assert!(!settle.tipped, "the serpent tipped (max tilt {:.1} deg)", settle.max_tilt_deg);
    assert!(!settle.touching.is_empty(), "no segment of the serpent touches the ground");

    let torso: Vec<&(String, f32)> = settle.spine.iter().filter(|(n, _)| n.starts_with("torso/")).collect();
    assert!(!torso.is_empty(), "the serpent has no torso segments: {:?}", settle.spine.iter().map(|(n, _)| n).collect::<Vec<_>>());
    let near = torso.iter().filter(|(_, h)| h.abs() <= 0.01).count();
    assert!(4 * near >= 3 * torso.len(), "only {near} of {} torso segments are within 1 cm of the ground", torso.len());
    let d = physics_diagnostics(&g).into_iter().find(|d| d.code == "physics.settle").expect("settle diagnostic");
    println!("serpent settle message: {}", d.message);
    assert!(report.strength.joints.is_empty(), "a legless body has no supporting leg joints");
}
