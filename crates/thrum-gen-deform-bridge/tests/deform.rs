//! Deformation of a generated quadruped through the vendored library. Written, not run: the
//! coordinator runs the suite on the stack.

use std::collections::BTreeMap;

use glam::{Quat, Vec3};
use thrum_core::skeleton::{BoneRole, Pose};
use thrum_gen::{GenSpec, Generator, MeshQuality, SpeciesRef};
use thrum_gen_bridge::{bridge, Bridged};
use thrum_gen_deform_bridge::{Deformed, Deformer};

const ASSET_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn build() -> (thrum_gen::Generated, Bridged) {
    let spec = GenSpec {
        species: SpeciesRef::Path("assets/gen/species/quadruped.json".into()),
        seed: 42,
        events: Vec::new(),
        art: None,
        profile: None,
        quality: MeshQuality::Low,
        texture_size: 256,
        overrides: BTreeMap::new(),
        document: None,
    };
    let mut generator = Generator::new(ASSET_ROOT);
    let generated = generator.generate(&spec).expect("generate the quadruped");
    let bridged = bridge(&generated.graph, &generated.mesh, &generated.rig).expect("bridge the quadruped");
    (generated, bridged)
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    Vec3::from_array(a).distance(Vec3::from_array(b))
}

#[test]
fn rest_pose_matches_rest_mesh_and_linear_blend() {
    let (generated, bridged) = build();
    let deformer = Deformer::new(&generated, &bridged).expect("build the deformer");
    let rest = bridged.skeleton.rest_pose();

    let mut out = Deformed::default();
    deformer.deform(&rest, &mut out).expect("deform the rest pose");
    assert_eq!(out.positions.len(), generated.mesh.positions.len());
    for (got, want) in out.positions.iter().zip(&generated.mesh.positions) {
        assert!(distance(*got, *want) <= 1e-4, "rest position {got:?} differs from {want:?}");
    }

    let mut linear = Deformed::default();
    deformer.skin_linear(&rest, &mut linear);
    for (got, want) in out.positions.iter().zip(&linear.positions) {
        assert!(distance(*got, *want) <= 1e-4, "rest deform {got:?} differs from linear blend {want:?}");
    }
}

#[test]
fn bent_knee_differs_from_linear_blend_only_near_the_joint() {
    let (generated, bridged) = build();
    let deformer = Deformer::new(&generated, &bridged).expect("build the deformer");

    let bone = bridged.skeleton.bones.iter().position(|b| b.role == BoneRole::LowerLeg).expect("a lower-leg bone");
    let knee = bridged.skeleton.rest_world[bone].t;
    let length = bridged.skeleton.bones[bone].length;

    let mut pose: Pose = bridged.skeleton.rest_pose();
    pose.local[bone].r = pose.local[bone].r * Quat::from_rotation_x(1.2);

    let mut deformed = Deformed::default();
    deformer.deform(&pose, &mut deformed).expect("deform the bent pose");
    let mut linear = Deformed::default();
    deformer.skin_linear(&pose, &mut linear);

    let mut any_differs = false;
    for (v, (d, l)) in deformed.positions.iter().zip(&linear.positions).enumerate() {
        let gap = distance(*d, *l);
        if gap > 1e-4 {
            any_differs = true;
        }
        if gap > 1e-3 {
            let rest = generated.mesh.positions[v];
            assert!(
                distance(rest, knee.to_array()) <= 2.5 * length,
                "vertex {v} moved by {gap} but lies {} m from the knee (limit {} m)",
                distance(rest, knee.to_array()),
                2.5 * length
            );
        }
    }
    assert!(any_differs, "the library surface equals linear blend under a 1.2 rad knee bend");
}

#[test]
fn bent_pose_is_finite_and_deterministic() {
    let (generated, bridged) = build();
    let deformer = Deformer::new(&generated, &bridged).expect("build the deformer");
    let bone = bridged.skeleton.bones.iter().position(|b| b.role == BoneRole::LowerLeg).expect("a lower-leg bone");

    let mut pose: Pose = bridged.skeleton.rest_pose();
    pose.local[bone].r = pose.local[bone].r * Quat::from_rotation_x(1.2);

    let mut first = Deformed::default();
    let mut second = Deformed::default();
    deformer.deform(&pose, &mut first).expect("first evaluation");
    deformer.deform(&pose, &mut second).expect("second evaluation");
    assert!(first.positions.iter().chain(&first.normals).flatten().all(|x| x.is_finite()));
    assert_eq!(first, second);
}

#[test]
fn stats_report_set_up_data() {
    let (generated, bridged) = build();
    let deformer = Deformer::new(&generated, &bridged).expect("build the deformer");
    let stats = deformer.stats();
    assert!(stats.elements > 0, "the recommended spec has no elements");
    assert!(stats.helper_bones + stats.correctives > 0, "no helper bones and no correctives were set up");
}
