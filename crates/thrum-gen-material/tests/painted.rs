mod common;

use common::*;
use thrum_gen_core::{AnatomyGraph, Fx, Landmark, Tissue};
use thrum_gen_material::{prepare, shade, MaterialContext};

const UP: [f32; 3] = [0.0, 1.0, 0.0];
fn add(g: &mut AnatomyGraph, name: &str, node: &str, position: [f32; 3]) {
    g.landmarks.insert(name.to_string(), Landmark { position, node: node.to_string(), segment: 0 });
}

/// The reference graph with the face and foot landmarks the painted details are drawn from.
fn detailed() -> AnatomyGraph {
    let mut g = with_art(graph(), &[("detail.normal_strength", 1.0), ("detail.fur_clump", 0.0)]);
    add(&mut g, "lip_front", "head", [0.0, 0.485, 0.545]);
    add(&mut g, "mouth_corner.left", "head", [0.03, 0.49, 0.47]);
    add(&mut g, "mouth_corner.right", "head", [-0.03, 0.49, 0.47]);
    add(&mut g, "nostril.left", "head", [0.012, 0.51, 0.56]);
    add(&mut g, "nostril.right", "head", [-0.012, 0.51, 0.56]);
    for (i, x) in [0.075f32, 0.09, 0.105].iter().enumerate() {
        add(&mut g, &format!("toe.leg.front.left.{i}"), "leg.front.left", [*x, 0.01, 0.2]);
    }
    g
}

fn bare() -> AnatomyGraph {
    let mut g = detailed();
    for k in ["lip_front", "mouth_corner.left", "mouth_corner.right", "nostril.left", "nostril.right", "ear_base.l", "ear_base.r"] {
        g.landmarks.remove(k);
    }
    g.landmarks.retain(|k, _| !k.starts_with("toe."));
    g
}

struct Pair {
    g: AnatomyGraph,
    with: MaterialContext,
    without: MaterialContext,
}

impl Pair {
    fn new() -> Pair {
        let g = detailed();
        let mut d = desc();
        d.countershade = Fx::ZERO;
        Pair { with: prepare(&d, &g, &[]), without: prepare(&d, &bare(), &[]), g }
    }
    fn at(&self, id: &str, p: [f32; 3], n: [f32; 3], tissue: Tissue, zone: &str) -> (thrum_gen_material::Texel, thrum_gen_material::Texel) {
        let nd = node(&self.g, id);
        let s = sample_in(nd, p, n, 0.5, tissue, zone);
        (shade(&self.with, &s), shade(&self.without, &s))
    }
}

#[test]
fn the_mouth_line_follows_the_landmark_path_and_is_absent_away_from_it() {
    let pr = Pair::new();
    // Half-way along the corner-to-front segment.
    let on = [0.015, 0.4875, 0.5075];
    let (a, b) = pr.at("head", on, UP, Tissue::Soft, "");
    assert!(luma(a.rgb) < 0.7 * luma(b.rgb), "line {} vs coat {}", luma(a.rgb), luma(b.rgb));
    // 1 cm off the path nothing changes in colour or relief.
    let off = [0.015, 0.4875 - 0.012, 0.5075];
    let (a, b) = pr.at("head", off, UP, Tissue::Soft, "");
    assert_eq!(a.rgb, b.rgb);
    assert_eq!(a.normal, b.normal);
    // The line is a crease in the normal map: tilted on its flank, flat far away.
    let flank = [0.015, 0.4875 - 0.0016, 0.5075];
    let (a, _) = pr.at("head", flank, UP, Tissue::Soft, "");
    assert!(a.normal[0].abs() + a.normal[1].abs() > 0.05, "{:?}", a.normal);
    // Both sides are drawn.
    let (a, b) = pr.at("head", [-0.015, 0.4875, 0.5075], UP, Tissue::Soft, "");
    assert!(luma(a.rgb) < 0.7 * luma(b.rgb));
}
