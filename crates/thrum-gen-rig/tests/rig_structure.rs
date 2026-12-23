mod common;

use common::cloud;
use thrum_gen_core::fixtures::{biped_graph, quadruped_graph};
use thrum_gen_core::AnatomyGraph;
use thrum_gen_rig::{build_rig, skin_mesh, validate_rig};

#[test]
fn validate_rig_is_clean_for_fixture_rigs() {
    for g in [quadruped_graph(1.0), quadruped_graph(1.4), biped_graph()] {
        let diags = validate_rig(&build_rig(&g).unwrap());
        assert!(diags.is_empty(), "{diags:?}");
    }
}

#[test]
fn build_rig_rejects_degenerate_segments_empty_graphs_and_dangling_parents() {
    let mut g = quadruped_graph(1.0);
    g.nodes[0].segments[0].end = g.nodes[0].segments[0].start;
    let e = build_rig(&g).unwrap_err();
    assert_eq!(e.code, "rig.degenerate_segment");
    assert_eq!(e.subjects, vec!["torso/pelvis".to_string()]);

    let mut g = quadruped_graph(1.0);
    g.nodes[1].parent_segment = Some("torso/missing".to_string());
    assert_eq!(build_rig(&g).unwrap_err().code, "rig.missing_parent_bone");

    let mut g = quadruped_graph(1.0);
    g.nodes[9].segments[0].id = "torso/pelvis".to_string();
    assert_eq!(build_rig(&g).unwrap_err().code, "rig.duplicate_bone");

    let g = AnatomyGraph { nodes: Vec::new(), ..quadruped_graph(1.0) };
    assert_eq!(build_rig(&g).unwrap_err().code, "rig.empty_graph");
}

#[test]
fn rig_and_skin_are_deterministic() {
    let g = quadruped_graph(1.0);
    let (a, b) = (build_rig(&g).unwrap(), build_rig(&g).unwrap());
    assert_eq!(a.rig_hash(), b.rig_hash());

    let mut ma = cloud(&g, &a).mesh;
    let mut mb = cloud(&g, &b).mesh;
    skin_mesh(&mut ma, &a, &g, 4).unwrap();
    skin_mesh(&mut mb, &b, &g, 4).unwrap();
    assert_eq!(ma.joints, mb.joints);
    assert_eq!(ma.weights, mb.weights);
    assert_eq!(ma.geometry_hash(), mb.geometry_hash());
}
