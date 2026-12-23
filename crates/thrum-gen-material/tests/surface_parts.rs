//! Part-anchored surface design: elements follow the mesh's semantic parts, the round archetype's
//! look reaches the dog target, and the fur treatment follows the flow.

mod common;

use common::*;
use thrum_gen_core::{Fx, MeshData};
use thrum_gen_material::{bake_textures, prepare};

const SIZE: u32 = 512;

/// Two forelegs of different length (0.30 m and 0.18 m), each labelled with the same part layout.
fn leg_mesh() -> MeshData {
    let mut m = MeshData::default();
    for (x, h, uv_x, side) in [(0.09f32, 0.30f32, 0.05f32, "left"), (-0.09, 0.18, 0.4, "right")] {
        let id = |s: &str| format!("limb.fore.{side}/{s}");
        let names = [id("paw"), id("wrist"), id("lower"), id("elbow"), id("upper"), id("shoulder")];
        let limits = [0.12, 0.2, 0.45, 0.55, 0.88, 1.01];
        let parts: Vec<(&str, f32)> = names.iter().map(|n| n.as_str()).zip(limits).collect();
        push_tube(&mut m, &Tube { a: [x, 0.0, 0.185], b: [x, h, 0.185], radius: 0.03, rings: 30, around: 12, uv: [uv_x, 0.1, 0.3, 0.8], parts });
    }
    m
}

/// Luma of the texel at `s` (0 at the start of a tube, 1 at its end) in the middle column of a
/// chart `[x0, y0, w, h]`.
fn column_luma(img: &thrum_gen_core::TextureImage, chart: [f32; 4], s: f32) -> f32 {
    luma(at_uv(img, chart[0] + 0.5 * chart[2], chart[1] + chart[3] * s))
}

/// Where along a leg (share of the tube) the colour drops from the sock to the coat.
fn sock_top(img: &thrum_gen_core::TextureImage, chart: [f32; 4]) -> f32 {
    let (sock, coat) = (column_luma(img, chart, 0.03), column_luma(img, chart, 0.97));
    assert!(sock > coat + 0.15, "no sock: {sock} vs {coat}");
    let mid = 0.5 * (sock + coat);
    (0..400).map(|i| 0.03 + 0.94 * i as f32 / 399.0).find(|s| column_luma(img, chart, *s) < mid).expect("the sock ends somewhere on the leg")
}

/// With a part channel the sock follows each limb's own arc: legs of different lengths carry the
/// same proportion of sock, not the same height above the ground.
#[test]
fn socks_follow_the_limb_part_not_a_world_height() {
    let g = dog_graph(&[("detail.pattern_irregularity", 0.0)]);
    let mut d = dog_desc();
    d.countershade = Fx::ZERO;
    let ctx = prepare(&d, &g, &[]);
    let tex = bake_textures(&ctx, &leg_mesh(), &g, SIZE);
    let img = &tex.base_color;
    let long = sock_top(img, [0.05, 0.1, 0.3, 0.8]);
    let short = sock_top(img, [0.4, 0.1, 0.3, 0.8]);
    assert!((0.3..0.95).contains(&long) && (0.3..0.95).contains(&short), "sock tops at {long} and {short} of the leg");
    // The legs are 0.30 m and 0.18 m: a world-height cut would put the tops 0.40 of the tube apart.
    assert!((long - short).abs() < 0.06, "sock top at {long} of the long leg and {short} of the short one");
}
