mod common;

use common::{cloud, quat, quat_close, Cloud};
use glam::Quat;
use thrum_gen_core::fixtures::{biped_graph, quadruped_graph};
use thrum_gen_core::AnatomyGraph;
use thrum_gen_rig::{bind_pose, build_rig, clamp_pose, skin_mesh};

struct Setup {
    cloud: Cloud,
}

fn setup(graph: AnatomyGraph) -> Setup {
    let rig = build_rig(&graph).unwrap();
    let mut cloud = cloud(&graph, &rig);
    skin_mesh(&mut cloud.mesh, &rig, &graph, 4).unwrap();
    Setup { cloud }
}

#[test]
fn weights_are_normalised_non_negative_sorted_and_padded_with_zero() {
    for g in [quadruped_graph(1.0), biped_graph()] {
        let s = setup(g);
        let m = &s.cloud.mesh;
        assert_eq!(m.joints.len(), m.positions.len());
        assert_eq!(m.weights.len(), m.positions.len());
        for v in 0..m.positions.len() {
            let w = m.weights[v];
            assert!(w.iter().all(|x| *x >= 0.0), "vertex {v}: {w:?}");
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5, "vertex {v}: {w:?}");
            assert!(w.windows(2).all(|p| p[0] >= p[1]), "vertex {v} not sorted: {w:?}");
            for (k, x) in w.iter().enumerate() {
                if *x == 0.0 {
                    assert_eq!(m.joints[v][k], 0, "vertex {v}: unused slot must be joint 0");
                }
            }
            let used: Vec<u16> = (0..4).filter(|&k| w[k] > 0.0).map(|k| m.joints[v][k]).collect();
            assert!(used.iter().enumerate().all(|(i, j)| !used[..i].contains(j)), "vertex {v} repeats a bone");
        }
    }
}

#[test]
fn clamp_count_equals_the_bones_changed() {
    let rig = build_rig(&quadruped_graph(1.0)).unwrap();
    let idx = |id: &str| rig.bone_index(id).unwrap();
    let bq = |i: usize| quat(rig.bones[i].bind_local.rotation);
    let mut pose = bind_pose(&rig);
    let (elbow, tail, muzzle, shoulder) = (idx("leg.front.left/lower"), idx("tail/0"), idx("head/muzzle"), idx("leg.front.left/upper"));
    pose.locals[elbow].rotation = (bq(elbow) * Quat::from_rotation_x(170f32.to_radians())).to_array();
    pose.locals[tail].rotation = (bq(tail) * Quat::from_rotation_x(80f32.to_radians())).to_array();
    pose.locals[muzzle].rotation = (bq(muzzle) * Quat::from_rotation_x(10f32.to_radians())).to_array();
    let within = bq(shoulder) * Quat::from_rotation_x(10f32.to_radians());
    pose.locals[shoulder].rotation = within.to_array();

    assert_eq!(clamp_pose(&rig, &mut pose), 3);
    assert!(quat_close(pose.locals[tail].rotation, bq(tail) * Quat::from_rotation_x(45f32.to_radians())));
    assert!(quat_close(pose.locals[muzzle].rotation, bq(muzzle)));
    assert!(quat_close(pose.locals[shoulder].rotation, within));
}

#[test]
fn skin_mesh_rejects_bad_inputs_with_stable_codes() {
    let g = quadruped_graph(1.0);
    let rig = build_rig(&g).unwrap();
    let base = cloud(&g, &rig).mesh;

    for limit in [0usize, 5] {
        let mut m = base.clone();
        assert_eq!(skin_mesh(&mut m, &rig, &g, limit).unwrap_err().code, "skin.bad_influence_limit");
    }

    let mut m = base.clone();
    m.regions[7] = g.nodes.len() as u16;
    let e = skin_mesh(&mut m, &rig, &g, 4).unwrap_err();
    assert_eq!(e.code, "skin.region_out_of_range");
    assert!(e.message.contains("vertex 7"));

    let mut m = base.clone();
    m.region_t.pop();
    assert_eq!(skin_mesh(&mut m, &rig, &g, 4).unwrap_err().code, "skin.attribute_length");
}
