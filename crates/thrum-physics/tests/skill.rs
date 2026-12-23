//! Goals and skills (docs/physics.md, layer 3) on the generated serpent: learning is
//! deterministic, a learnt flip beats lying still, and playing a skill is only servo torques
//! within the muscles.
use std::path::PathBuf;
use std::sync::OnceLock;
use thrum_core::def::CreatureDef;
use thrum_core::skeleton::Skeleton;
use thrum_gen::{CreatureDocument, GenSpec, Generator, MeshQuality};
use thrum_physics::{learn, settled_body, BuildOptions, Goal, LearnConfig, PhysicalBodyDesc, Skill, SkillCache, SkillLearner, SkinClass, TissueInput};

fn root_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The generated serpent's coarse body and skeleton.
fn serpent() -> &'static (PhysicalBodyDesc, Skeleton) {
    static C: OnceLock<(PhysicalBodyDesc, Skeleton)> = OnceLock::new();
    C.get_or_init(|| {
        let text = std::fs::read_to_string(root_dir().join("creatures/serpent.json")).expect("read serpent");
        let def: CreatureDef = serde_json::from_str(&text).expect("parse serpent");
        let g = def.generator.expect("generated creature");
        let mut value = serde_json::to_value(&g).expect("generator definition");
        if let Some(obj) = value.as_object_mut() {
            obj.retain(|k, v| k != "document" && !v.is_null());
        }
        let mut spec: GenSpec = serde_json::from_value(value).expect("gen spec");
        if let Some(doc) = &g.document {
            let text = std::fs::read_to_string(root_dir().join(doc)).expect("read creature document");
            spec.document = Some(Box::new(serde_json::from_str::<CreatureDocument>(&text).expect("parse creature document")));
        }
        spec.quality = MeshQuality::Low;
        spec.texture_size = 16;
        let made = Generator::new(root_dir()).generate(&spec).expect("generate");
        let bridged = thrum_gen_bridge::bridge(&made.graph, &made.mesh, &made.rig).expect("bridge");
        let tissue = if made.mesh.tissue.len() == bridged.mesh.vertices.len() {
            TissueInput::from_generated(&made.mesh.tissue, &made.mesh.zones, &made.mesh.zone_names, SkinClass::Scales)
        } else {
            TissueInput::uniform(1000.0, SkinClass::Scales)
        };
        let opts = BuildOptions { cells_along_longest: 16, ..BuildOptions::default() };
        let desc = PhysicalBodyDesc::build_with(&bridged.skeleton, &bridged.mesh, &tissue, &opts).expect("physical body");
        (desc, bridged.skeleton)
    })
}

/// A small search, short enough for the test suite: 3 keyframes over 1 s, half a second of
/// landing, 4 candidates per generation, 9 rollouts.
fn small(seed: u64) -> LearnConfig {
    LearnConfig { keyframes: 3, duration: 1.0, tail: 0.5, settle: 0.25, budget: 9, population: 4, sigma: 0.6, seed }
}

/// The determinism check needs only the search machinery, not a good skill: one generation of
/// four candidates over half a second.
fn tiny(seed: u64) -> LearnConfig {
    LearnConfig { keyframes: 3, duration: 0.5, tail: 0.25, settle: 0.25, budget: 4, population: 4, sigma: 0.6, seed }
}

fn flip_skill() -> &'static Skill {
    static C: OnceLock<Skill> = OnceLock::new();
    C.get_or_init(|| {
        let (desc, skel) = serpent();
        learn(desc, skel, &Goal::Flip, &small(7)).expect("learn flip")
    })
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// (a) The same seed and budget give a bit-identical skill; another seed gives another one.
#[test]
fn learning_is_deterministic_per_seed() {
    let (desc, skel) = serpent();
    let first = learn(desc, skel, &Goal::Flip, &tiny(7)).expect("learn flip");
    let again = learn(desc, skel, &Goal::Flip, &tiny(7)).expect("learn flip again");
    let other = learn(desc, skel, &Goal::Flip, &tiny(8)).expect("learn flip, other seed");
    println!(
        "seed 7: score {:.4} ({} rollouts) {}\nseed 7 again: score {:.4}\nseed 8: score {:.4} {}",
        first.score, first.evaluations, first.achievement.summary, again.score, other.score, other.achievement.summary
    );
    assert_eq!(bits(&first.params), bits(&again.params), "the same seed gave different parameters");
    assert_eq!(first.score.to_bits(), again.score.to_bits(), "the same seed gave a different score");
    assert_eq!(first.keys, again.keys, "the same seed gave different keyframes");
    assert_ne!(bits(&first.params), bits(&other.params), "a different seed gave the same parameters");
}

/// (b) A small flip search beats lying still, and the achievement reports rotation in degrees,
/// inversion and apex height. The skill survives the cache's JSON round trip.
#[test]
fn a_learnt_flip_beats_doing_nothing_and_says_what_it_did() {
    let (desc, skel) = serpent();
    let skill = flip_skill();
    let mut learner = SkillLearner::new(desc, skel, &Goal::Flip, &small(7)).expect("learner");
    let (rest, rest_ach) = learner.evaluate(&vec![0.0; learner.dims()]).expect("rest rollout");
    let a = &skill.achievement;
    println!("{} parameters; flip skill score {:.4}: {}\nrest score {:.4}: {}", learner.dims(), skill.score, a.summary, rest, rest_ach.summary);
    assert_eq!(rest.to_bits(), skill.rest_score.to_bits(), "the rest rollout is not reproducible");
    assert!(skill.score > rest, "the learnt flip ({:.4}) should score above lying still ({rest:.4}): {}", skill.score, a.summary);
    assert!(a.rotation_deg.is_finite() && a.rotation_deg >= 0.0 && a.apex_m.is_finite());
    assert!(
        a.summary.contains('°') && a.summary.contains("COM rose") && (a.summary.contains("inverted for") || a.summary.contains("never inverted")),
        "{}",
        a.summary
    );
    assert!(a.summary.contains("airborne") && a.summary.contains("peak power"), "{}", a.summary);

    let mut cache = SkillCache::default();
    cache.insert(skill.clone());
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("serpent-skills.json");
    cache.save(&path).expect("save cache");
    let loaded = SkillCache::load(&path).expect("load cache");
    assert_eq!(loaded.get(desc, &Goal::Flip), Some(skill), "the cached skill did not survive the round trip");
    assert!(skill.fits(desc));
}

/// (c) Playing the learnt skill through the servos applies no external force and stays within
/// every muscle's peak torque and power, every tick; replaying it scores what it was learnt with.
#[test]
fn playing_a_skill_uses_only_the_muscles() {
    let (desc, skel) = serpent();
    let skill = flip_skill();
    let mut body = settled_body(desc, skill.settle);
    let mut worst = (0.0f32, String::new());
    for tick in 0..skill.ticks() {
        body.set_targets(&skill.targets_at(tick as f32 / 60.0)).expect("targets");
        body.step_tick();
        let d = body.diagnostics();
        assert_eq!(d.servo_external_forces, 0, "external force at tick {tick}");
        for (ji, j) in desc.joints.iter().enumerate() {
            let m = j.muscle;
            let ratio = d.joint_torque_peak[ji] / m.tau_max.max(1e-9);
            if ratio > worst.0 {
                worst = (ratio, j.name.clone());
            }
            assert!(
                d.joint_torque_peak[ji] <= m.tau_max * 1.0001 + 1e-6,
                "tick {tick}: `{}` torque {} over tau_max {}",
                j.name,
                d.joint_torque_peak[ji],
                m.tau_max
            );
            assert!(d.joint_power_peak[ji] <= m.p_max * 1.001 + 1e-6, "tick {tick}: `{}` power {} over p_max {}", j.name, d.joint_power_peak[ji], m.p_max);
        }
    }
    println!("playback of {} ticks: largest torque {:.0}% of tau_max at `{}`", skill.ticks(), 100.0 * worst.0, worst.1);
    let mut learner = SkillLearner::new(desc, skel, &Goal::Flip, &small(7)).expect("learner");
    let (score, _) = learner.replay(skill).expect("replay");
    assert_eq!(score.to_bits(), skill.score.to_bits(), "replaying the skill scored {score}, it was learnt with {}", skill.score);
}
