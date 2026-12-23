//! Ambient occlusion from the anatomy's own volumes: the swept segments and the masses are
//! tested analytically along a fixed fan of directions, so armpits, under the jaw, between toes
//! and the roots of limbs and ears darken without any lighting. Deterministic: no randomness.

use crate::vmath::*;
use thrum_gen_core::AnatomyGraph;

/// Directions in the hemisphere around a surface normal.
const DIRECTIONS: usize = 14;
/// How far a ray looks for an occluder, in metres.
const REACH: f32 = 0.08;
/// Offset of the ray origin along the normal, so the surface does not occlude itself.
const START: f32 = 0.006;

#[derive(Clone, Debug)]
enum Volume {
    Capsule { a: V3, b: V3, ra: f32, rb: f32 },
    Ellipsoid { c: V3, axes: [V3; 3], r: [f32; 3] },
}

#[derive(Clone, Debug)]
struct Bounded {
    volume: Volume,
    centre: V3,
    radius: f32,
}

/// The occluding volumes of one anatomy graph.
#[derive(Clone, Debug, Default)]
pub struct Occluders {
    volumes: Vec<Bounded>,
}

/// Closest approach between segments `p1 q1` and `p2 q2`: `(s, t, distance)` with the points at
/// `p1 + s (q1 - p1)` and `p2 + t (q2 - p2)`.
fn segment_segment(p1: V3, q1: V3, p2: V3, q2: V3) -> (f32, f32, f32) {
    let (d1, d2, r) = (sub3(q1, p1), sub3(q2, p2), sub3(p1, p2));
    let (a, e, f) = (dot(d1, d1), dot(d2, d2), dot(d2, r));
    let (s, t);
    if a <= 1e-12 && e <= 1e-12 {
        (s, t) = (0.0, 0.0);
    } else if a <= 1e-12 {
        (s, t) = (0.0, clampf(f / e, 0.0, 1.0));
    } else {
        let c = dot(d1, r);
        if e <= 1e-12 {
            (s, t) = (clampf(-c / a, 0.0, 1.0), 0.0);
        } else {
            let bb = dot(d1, d2);
            let denom = a * e - bb * bb;
            let mut ss = if denom > 1e-12 { clampf((bb * f - c * e) / denom, 0.0, 1.0) } else { 0.0 };
            let mut tt = (bb * ss + f) / e;
            if tt < 0.0 {
                tt = 0.0;
                ss = clampf(-c / a, 0.0, 1.0);
            } else if tt > 1.0 {
                tt = 1.0;
                ss = clampf((bb - c) / a, 0.0, 1.0);
            }
            (s, t) = (ss, tt);
        }
    }
    let c1 = add3(p1, scale3(d1, s));
    let c2 = add3(p2, scale3(d2, t));
    (s, t, dist(c1, c2))
}

impl Volume {
    /// Whether the ray `o + t d`, `0 < t < reach`, enters the volume. A ray that starts inside a
    /// volume does not count: the point already belongs to it.
    fn hit(&self, o: V3, d: V3, reach: f32) -> bool {
        match self {
            Volume::Capsule { a, b, ra, rb } => {
                let ab = sub3(*b, *a);
                let l2 = dot(ab, ab).max(1e-12);
                let t0 = clampf(dot(sub3(o, *a), ab) / l2, 0.0, 1.0);
                if dist(o, add3(*a, scale3(ab, t0))) < lerpf(*ra, *rb, t0) {
                    return false;
                }
                let end = add3(o, scale3(d, reach));
                let (_, t, dd) = segment_segment(o, end, *a, *b);
                dd < lerpf(*ra, *rb, t)
            }
            Volume::Ellipsoid { c, axes, r } => {
                let local = |v: V3| [dot(v, axes[0]) / r[0].max(1e-6), dot(v, axes[1]) / r[1].max(1e-6), dot(v, axes[2]) / r[2].max(1e-6)];
                let lo = local(sub3(o, *c));
                if dot(lo, lo) < 1.0 {
                    return false;
                }
                let ld = local(d);
                let (qa, qb, qc) = (dot(ld, ld), 2.0 * dot(lo, ld), dot(lo, lo) - 1.0);
                let disc = qb * qb - 4.0 * qa * qc;
                if disc < 0.0 || qa < 1e-12 {
                    return false;
                }
                let t = (-qb - disc.sqrt()) / (2.0 * qa);
                t > 0.0 && t < reach
            }
        }
    }
}

impl Occluders {
    /// The swept segments (capsules of the mean section radius) and the additive masses
    /// (ellipsoids) of a graph.
    pub fn new(graph: &AnatomyGraph) -> Occluders {
        let mut volumes = Vec::new();
        for node in &graph.nodes {
            for s in &node.segments {
                let (ra, rb) = (0.5 * (s.radii_start[0] + s.radii_start[1]), 0.5 * (s.radii_end[0] + s.radii_end[1]));
                volumes.push(Bounded {
                    volume: Volume::Capsule { a: s.start, b: s.end, ra, rb },
                    centre: scale3(add3(s.start, s.end), 0.5),
                    radius: 0.5 * dist(s.start, s.end) + ra.max(rb),
                });
            }
            for bl in node.blobs.iter().filter(|b| !b.subtract) {
                volumes.push(Bounded {
                    volume: Volume::Ellipsoid { c: bl.center, axes: bl.axes, r: bl.radii },
                    centre: bl.center,
                    radius: bl.radii[0].max(bl.radii[1]).max(bl.radii[2]),
                });
            }
        }
        Occluders { volumes }
    }

    /// Share of the hemisphere above `p` (normal `n`) that is blocked within 8 cm, weighted
    /// toward the normal: `0` on an exposed surface, up toward `1` deep in a crease.
    pub fn occlusion(&self, p: V3, n: V3) -> f32 {
        let near: Vec<&Bounded> = self.volumes.iter().filter(|v| dist(p, v.centre) < v.radius + REACH + START).collect();
        if near.is_empty() {
            return 0.0;
        }
        let n = normalize_or(n, [0.0, 1.0, 0.0]);
        let helper = if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let t = normalize_or(cross(helper, n), [1.0, 0.0, 0.0]);
        let b = cross(n, t);
        let origin = add3(p, scale3(n, START));
        let (mut total, mut blocked) = (0.0f32, 0.0f32);
        for i in 0..DIRECTIONS {
            let cz = (i as f32 + 0.5) / DIRECTIONS as f32;
            let sz = (1.0 - cz * cz).sqrt();
            let phi = i as f32 * 2.399_963;
            let d = add3(add3(scale3(t, sz * phi.cos()), scale3(b, sz * phi.sin())), scale3(n, cz));
            total += cz;
            if near.iter().any(|v| v.volume.hit(origin, d, REACH)) {
                blocked += cz;
            }
        }
        blocked / total
    }
}

/// Ambient occlusion of the anatomy at a surface point, `0..1` (see [`Occluders`]).
pub fn ambient_occlusion(graph: &AnatomyGraph, position: [f32; 3], normal: [f32; 3]) -> f32 {
    Occluders::new(graph).occlusion(position, normal)
}
