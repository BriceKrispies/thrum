mod common;

use thrum_gen_core::{AnatomyGraph, Design, Fx, Tissue};
use thrum_gen_material::{prepare, shade};

fn designed(archetype: &str, extra: &[(&str, f32)]) -> AnatomyGraph {
    let mut g = common::with_art(common::graph(), extra);
    g.design = Some(Design { archetype: archetype.to_string(), ..Default::default() });
    g
}

fn desc_seed(seed: u64) -> thrum_gen_core::MaterialDescriptor {
    let mut d = common::desc();
    d.countershade = Fx::ZERO;
    d.pattern.seed = seed;
    d
}

fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A mask covers both eyes and leaves the nose pad alone. (The round archetype's look has cheek
/// spots instead of a mask, so the legacy mask is drawn on a sturdy creature.)
#[test]
fn the_mask_covers_both_eyes_and_not_the_nose_pad() {
    let dark = common::rgb(0.05, 0.03, 0.02);
    for seed in 0..12u64 {
        let g = designed("sturdy", &[("paint.occlusion", 0.0), ("paint.marking_rim", 0.0)]);
        let mut d = desc_seed(seed);
        d.region_rules.push(common::rule("marking:mask", dark, 0.5, 1.0));
        let ctx = prepare(&d, &g, &[]);
        // The reference has no design at all: a designed creature carries its own scheme mask, and
        // comparing against that would hide the legacy colour this test looks for.
        let undesigned = common::with_art(common::graph(), &[("paint.occlusion", 0.0), ("paint.marking_rim", 0.0)]);
        let plain = prepare(&desc_seed(seed), &undesigned, &[]);
        let head = common::node(&g, "head");
        let n = [0.0, 0.2, 0.95];
        for side in [1.0f32, -1.0] {
            let eye = [0.06 * side, 0.545, 0.43];
            // Some point near the eye lies on the mask whatever its variant (a ring has a hole).
            let hit = [0.01f32, 0.015, 0.02, 0.025, 0.03].iter().any(|r| {
                [[0.0, 1.0], [0.0, -1.0], [1.0, 0.0], [-1.0, 0.0], [0.7, 0.7], [-0.7, 0.7], [0.7, -0.7], [-0.7, -0.7]].iter().any(|dir| {
                    let p = [eye[0], eye[1] + r * dir[0], eye[2] + r * dir[1]];
                    let a = shade(&ctx, &common::sample_in(head, p, n, 0.5, Tissue::Soft, "face")).rgb;
                    let b = shade(&plain, &common::sample_in(head, p, n, 0.5, Tissue::Soft, "face")).rgb;
                    // The accent is held within the art direction's contrast of the coat, so the
                    // test is "clearly another colour", not "nearly black".
                    dist3(a, b) > 0.1
                })
            });
            assert!(hit, "seed {seed}: the mask does not reach the eye at side {side}");
        }
        let nose = [0.0, 0.50, 0.56];
        let a = shade(&ctx, &common::sample_in(head, nose, [0.0, 0.0, 1.0], 0.9, Tissue::Pad, "nose")).rgb;
        let b = shade(&plain, &common::sample_in(head, nose, [0.0, 0.0, 1.0], 0.9, Tissue::Pad, "nose")).rgb;
        assert!(dist3(a, b) < 1e-4, "seed {seed}: the mask is on the nose pad");
    }
}
