//! Calibration fixtures and perturbations.
//!
//! [`disconnected_head`] is a head made of merely placed parts, with the names a head cage gives
//! its regions and landmarks so every measure runs on it: a skull ellipsoid, two eyeballs pressed
//! half into it with no lids or socket, a muzzle ellipsoid pushed into its front and a nose ball
//! on the muzzle. Each part is a closed, consistently wound, manifold shell (subdivided
//! icosahedra), so the geometry is valid; it is the *assembly* that is incoherent. Each eye sits
//! in a spherical socket pressed into the skull (skin pushed in along the skull's normal onto a
//! sphere of 1.03 eye radii), the
//! "balls in a skull" of docs/sculptural-anatomy.md 8.10; the socket's lip is declared a crease.
//!
//! [`scale_eyes`] and [`push_region`] perturb any input for the harness's own tests: an eyeball
//! grown without touching the skin, and a region moved as a block.

use super::{add, junctions::default_junctions, scale, sub, EvalInput, Eye};
use std::collections::BTreeMap;

/// An icosphere: unit positions and outward-wound triangles.
pub fn icosphere(level: u32) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
    let t = (1.0 + 5f64.sqrt()) / 2.0;
    let mut p: Vec<[f64; 3]> = vec![
        [-1.0, t, 0.0],
        [1.0, t, 0.0],
        [-1.0, -t, 0.0],
        [1.0, -t, 0.0],
        [0.0, -1.0, t],
        [0.0, 1.0, t],
        [0.0, -1.0, -t],
        [0.0, 1.0, -t],
        [t, 0.0, -1.0],
        [t, 0.0, 1.0],
        [-t, 0.0, -1.0],
        [-t, 0.0, 1.0],
    ];
    let mut f: Vec<[u32; 3]> = vec![
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];
    let norm = |v: [f64; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        [v[0] / l, v[1] / l, v[2] / l]
    };
    for v in p.iter_mut() {
        *v = norm(*v);
    }
    for _ in 0..level {
        let mut mid: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        let mut next = Vec::with_capacity(f.len() * 4);
        for tri in &f {
            let mut m = [0u32; 3];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let key = (a.min(b), a.max(b));
                m[k] = *mid.entry(key).or_insert_with(|| {
                    let (pa, pb) = (p[a as usize], p[b as usize]);
                    p.push(norm([pa[0] + pb[0], pa[1] + pb[1], pa[2] + pb[2]]));
                    (p.len() - 1) as u32
                });
            }
            next.push([tri[0], m[0], m[2]]);
            next.push([tri[1], m[1], m[0]]);
            next.push([tri[2], m[2], m[1]]);
            next.push([m[0], m[1], m[2]]);
        }
        f = next;
    }
    (p, f)
}

/// Appends an ellipsoid (centre, radii) to the mesh: its vertex range and triangles.
fn ellipsoid(pos: &mut Vec<[f64; 3]>, c: [f64; 3], r: [f64; 3], level: u32) -> (std::ops::Range<u32>, Vec<[u32; 3]>) {
    let (p, f) = icosphere(level);
    let base = pos.len() as u32;
    pos.extend(p.iter().map(|v| [c[0] + v[0] * r[0], c[1] + v[1] * r[1], c[2] + v[2] * r[2]]));
    (base..pos.len() as u32, f.iter().map(|t| t.map(|v| v + base)).collect())
}

/// The point where the ray from `c` along `d` leaves the ellipsoid `(c, r)`, and the surface normal there.
fn on_ellipsoid(c: [f64; 3], r: [f64; 3], d: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let k = 1.0 / ((d[0] / r[0]).powi(2) + (d[1] / r[1]).powi(2) + (d[2] / r[2]).powi(2)).sqrt();
    let p = add(c, scale(d, k));
    let q = sub(p, c);
    let n = [q[0] / (r[0] * r[0]), q[1] / (r[1] * r[1]), q[2] / (r[2] * r[2])];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    (p, scale(n, 1.0 / l))
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub(a, b);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// The disconnected-components head (see the module notes). Model axes: +X left, +Y up, +Z forward.
pub fn disconnected_head() -> EvalInput {
    let mut pos: Vec<[f64; 3]> = Vec::new();
    let skull_c = [0.0, 0.5, 0.0];
    let skull_r = [0.06, 0.056, 0.064];
    let (skull_v, skull_t) = ellipsoid(&mut pos, skull_c, skull_r, 5);
    let muzzle_c = [0.0, 0.474, 0.076];
    let muzzle_r = [0.034, 0.03, 0.046];
    let (muzzle_v, muzzle_t) = ellipsoid(&mut pos, muzzle_c, muzzle_r, 4);
    let nose_c = [0.0, 0.489, 0.119];
    let nose_r = 0.011;
    let (nose_v, nose_t) = ellipsoid(&mut pos, nose_c, [nose_r; 3], 3);
    let re = 0.016;
    let mut eyes = Vec::new();
    let mut landmarks: BTreeMap<String, [f64; 3]> = BTreeMap::new();
    let mut groups: BTreeMap<String, Vec<(u32, f32)>> = BTreeMap::new();
    let mut eye_centres = Vec::new();
    for (side, sx) in [("left", 1.0), ("right", -1.0)] {
        let (c, n) = on_ellipsoid(skull_c, skull_r, [0.5 * sx, 0.2, 0.84]);
        let (_, tris) = ellipsoid(&mut pos, c, [re; 3], 3);
        eyes.push(Eye { side: side.into(), centre: c, radius: re, gaze: Some(n), triangles: tris });
        landmarks.insert(format!("eye.{side}.centre"), c);
        landmarks.insert(format!("brow.{side}.peak"), add(c, [0.0, 0.021, 0.0]));
        landmarks.insert(format!("cheek.{side}.peak"), add(c, [0.004 * sx, -0.026, 0.004]));
        eye_centres.push((side, sx, c));
    }
    // Each eye sits in a spherical socket just larger than the ball (1.03 radii): the skull's
    // vertices inside it are pushed out onto the socket, so no skin passes through the ball.
    let mut pushed = std::collections::BTreeSet::new();
    for e in &eyes {
        for v in skull_v.clone() {
            let d = sub(pos[v as usize], e.centre);
            let r = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if r < 1.03 * re {
                // Push inward along the skull's normal onto the socket sphere: a height field, so
                // the bowl has no folded faces.
                let q = sub(pos[v as usize], skull_c);
                let nn = [q[0] / (skull_r[0] * skull_r[0]), q[1] / (skull_r[1] * skull_r[1]), q[2] / (skull_r[2] * skull_r[2])];
                let l = (nn[0] * nn[0] + nn[1] * nn[1] + nn[2] * nn[2]).sqrt();
                let n = scale(nn, 1.0 / l);
                let dn = d[0] * n[0] + d[1] * n[1] + d[2] * n[2];
                let big = 1.03 * re;
                let t = dn + (dn * dn - r * r + big * big).sqrt();
                pos[v as usize] = sub(pos[v as usize], scale(n, t));
                pushed.insert(v);
            }
        }
    }
    // The socket's lip is a constructed edge, declared a crease as a cage declares its lid rims:
    // the ends of every skull edge joining a pushed vertex to one left in place.
    let mut crease = std::collections::BTreeSet::new();
    for t in &skull_t {
        for (i, j) in [(0, 1), (1, 2), (2, 0)] {
            if pushed.contains(&t[i]) != pushed.contains(&t[j]) {
                crease.insert(t[i]);
                crease.insert(t[j]);
            }
        }
    }
    let skull = |v: u32| skull_v.contains(&v);
    let muzzle = |v: u32| muzzle_v.contains(&v);
    let mut put = |name: String, ids: Vec<u32>| {
        if !ids.is_empty() {
            groups.insert(name, ids.into_iter().map(|v| (v, 1.0)).collect());
        }
    };
    let all: Vec<u32> = (0..pos.len() as u32).collect();
    put(
        "forehead".into(),
        all.iter().copied().filter(|&v| skull(v) && pos[v as usize][2] > 0.02 && pos[v as usize][1] > 0.525 && pos[v as usize][0].abs() < 0.03).collect(),
    );
    put(
        "throat".into(),
        all.iter()
            .copied()
            .filter(|&v| skull(v) && pos[v as usize][1] < 0.456 && pos[v as usize][2] > -0.02 && pos[v as usize][2] < 0.04 && pos[v as usize][0].abs() < 0.025)
            .collect(),
    );
    put("bridge".into(), all.iter().copied().filter(|&v| muzzle(v) && pos[v as usize][1] > 0.496 && pos[v as usize][0].abs() < 0.015).collect());
    put("jaw".into(), all.iter().copied().filter(|&v| muzzle(v) && pos[v as usize][1] < 0.456).collect());
    put("nose".into(), nose_v.clone().collect());
    put("muzzle".into(), muzzle_v.clone().chain(nose_v.clone()).collect());
    for (side, sx, c) in &eye_centres {
        let p = |v: u32| pos[v as usize];
        put(
            format!("brow.{side}"),
            all.iter().copied().filter(|&v| skull(v) && dist(p(v), add(*c, [0.0, 0.021, 0.0])) < 0.014 && dist(p(v), *c) > re).collect(),
        );
        put(format!("socket.{side}"), all.iter().copied().filter(|&v| skull(v) && dist(p(v), *c) > re && dist(p(v), *c) < 1.4 * re).collect());
        put(
            format!("cheek.{side}"),
            all.iter().copied().filter(|&v| skull(v) && dist(p(v), add(*c, [0.004 * sx, -0.026, 0.004])) < 0.016 && dist(p(v), *c) > re).collect(),
        );
        put(format!("muzzle_side.{side}"), all.iter().copied().filter(|&v| muzzle(v) && p(v)[0] * sx > 0.02 && p(v)[1] > 0.458 && p(v)[1] < 0.494).collect());
        put(format!("whisker_pad.{side}"), all.iter().copied().filter(|&v| muzzle(v) && p(v)[0] * sx > 0.012 && p(v)[2] > 0.098).collect());
    }
    landmarks.insert("occiput".into(), [0.0, 0.5, -0.064]);
    landmarks.insert("crown".into(), [0.0, 0.556, 0.0]);
    landmarks.insert("stop".into(), [0.0, 0.506, 0.058]);
    landmarks.insert("muzzle.root".into(), [0.0, 0.49, 0.06]);
    landmarks.insert("nose.tip".into(), [0.0, nose_c[1], nose_c[2] + nose_r]);
    landmarks.insert("lip.front".into(), [0.0, 0.458, 0.112]);
    landmarks.insert("chin".into(), [0.0, 0.447, 0.092]);
    landmarks.insert("throat".into(), [0.0, 0.445, 0.0]);
    let mut skin = skull_t;
    skin.extend(muzzle_t);
    skin.extend(nose_t);
    let figure_crossings = Some(super::defects::crossings(&pos, &skin).len());
    EvalInput {
        label: "disconnected components (calibration fixture)".into(),
        positions: pos,
        skin,
        eyes,
        groups,
        landmarks,
        junctions: default_junctions(),
        crease,
        figure_crossings,
        ..Default::default()
    }
}

/// Scales each eyeball about its centre by `k`, leaving the skin as it is.
pub fn scale_eyes(input: &EvalInput, k: f64) -> EvalInput {
    let mut out = input.clone();
    for e in out.eyes.iter_mut() {
        let verts: std::collections::BTreeSet<u32> = e.triangles.iter().flatten().copied().collect();
        for v in verts {
            let p = out.positions[v as usize];
            out.positions[v as usize] = add(e.centre, scale(sub(p, e.centre), k));
        }
        e.radius *= k;
    }
    out
}

/// Moves the vertices of the named groups by `d` (model space, metres) times their largest weight
/// among the groups: the groups' cores move as one block, their fringes partly.
pub fn push_region(input: &EvalInput, groups: &[&str], d: [f64; 3]) -> EvalInput {
    let mut out = input.clone();
    let mut w: BTreeMap<u32, f64> = BTreeMap::new();
    for g in groups {
        if let Some(list) = input.groups.get(*g) {
            for &(v, x) in list {
                let e = w.entry(v).or_insert(0.0);
                *e = e.max(f64::from(x));
            }
        }
    }
    // Every position at the same point moves alike (UV seams).
    let moved: BTreeMap<[u64; 3], f64> = w.iter().map(|(v, x)| (input.positions[*v as usize].map(f64::to_bits), *x)).collect();
    for p in out.positions.iter_mut() {
        if let Some(x) = moved.get(&p.map(f64::to_bits)) {
            *p = add(*p, scale(d, *x));
        }
    }
    out
}
