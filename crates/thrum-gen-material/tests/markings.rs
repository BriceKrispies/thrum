mod common;

use common::*;
use thrum_gen_core::{AnatomyGraph, Fx, MaterialDescriptor, Tissue};
use thrum_gen_material::{prepare, shade, MaterialContext};

const UP: [f32; 3] = [0.0, 1.0, 0.0];
const DOWN: [f32; 3] = [0.0, -1.0, 0.0];
const SIDE: [f32; 3] = [1.0, 0.0, 0.0];

fn plain() -> MaterialDescriptor {
    let mut d = desc();
    d.countershade = Fx::ZERO;
    d
}

fn marked(program: &str, var: f64) -> MaterialDescriptor {
    let mut d = plain();
    d.region_rules.push(rule(&format!("marking:{program}"), rgb(0.1, 0.8, 0.2), var, 1.0));
    d
}

struct Probe {
    g: AnatomyGraph,
    with: MaterialContext,
    without: MaterialContext,
}

impl Probe {
    fn new(program: &str, var: f64) -> Probe {
        let g = graph();
        let with = prepare(&marked(program, var), &g, &[]);
        let without = prepare(&plain(), &g, &[]);
        Probe { g, with, without }
    }

    /// Colour distance between the marked and the unmarked creature at one surface point.
    fn delta(&self, id: &str, p: [f32; 3], n: [f32; 3], t: f32, zone: &str) -> f32 {
        let nd = node(&self.g, id);
        let s = sample_in(nd, p, n, t, Tissue::Soft, zone);
        dist(shade(&self.with, &s).rgb, shade(&self.without, &s).rgb)
    }
}

const CHANGED: f32 = 0.3;

#[test]
fn dorsal_stripe_follows_the_spine_and_nothing_else() {
    let pr = Probe::new("dorsal_stripe", 0.5);
    assert!(pr.delta("torso", [0.0, 0.465, 0.0], UP, 0.5, "back") > CHANGED);
    assert!(pr.delta("torso", [0.0, 0.468, 0.12], UP, 0.8, "back") > CHANGED);
    assert_eq!(pr.delta("torso", [0.12, 0.33, 0.0], SIDE, 0.5, "flank"), 0.0);
    assert_eq!(pr.delta("torso", [0.0, 0.22, 0.0], DOWN, 0.5, "belly"), 0.0);
    assert_eq!(pr.delta("leg.front.left", [0.088, 0.17, 0.155], SIDE, 0.4, "limb_upper"), 0.0);
}
