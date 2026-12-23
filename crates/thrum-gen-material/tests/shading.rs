mod common;

use common::*;
use thrum_gen_core::fixtures::quadruped_graph;
use thrum_gen_core::{fx, AnchorCoord, AnchorStatus, FeatureAnchor, Fx};
use thrum_gen_material::{prepare, shade};

fn scar(size: f64) -> FeatureAnchor {
    FeatureAnchor {
        id: "scar1".to_string(),
        kind: "scar".to_string(),
        node: "torso".to_string(),
        coord: AnchorCoord::default(),
        size: fx(size),
        strength: Fx::ONE,
        color: String::new(),
        created_tick: 0,
        status: AnchorStatus::Active,
    }
}

#[test]
fn scar_marks_affect_only_nearby_samples_on_their_node() {
    let g = quadruped_graph(1.0);
    let torso = node(&g, "torso");
    let d = desc();
    let at: [f32; 3] = [0.0, 0.47, 0.0];
    let with = prepare(&d, &g, &[(scar(0.05), at)]);
    let without = prepare(&d, &g, &[]);
    let n = [0.0, 1.0, 0.0];
    let a = shade(&with, &sample(torso, at, n, 0.5));
    let b = shade(&without, &sample(torso, at, n, 0.5));
    assert!(dist(a.rgb, b.rgb) > 0.05, "scar should be visible");
    assert!(a.roughness < b.roughness, "a scar is smoother than the matte coat");
    let far = [0.0, 0.47, 0.2];
    assert_eq!(shade(&with, &sample(torso, far, n, 0.5)), shade(&without, &sample(torso, far, n, 0.5)));
    // Same position on another node is untouched.
    let neck = node(&g, "neck");
    assert_eq!(shade(&with, &sample(neck, at, n, 0.5)), shade(&without, &sample(neck, at, n, 0.5)));
}

// ------------------------------------------------------------- tissue response

// ------------------------------------------------------------- zones

// ------------------------------------------------------------- palette discipline
