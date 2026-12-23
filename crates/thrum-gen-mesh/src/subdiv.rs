//! Catmull-Clark subdivision with semi-sharp creases and boundaries, expressed
//! as explicit linear stencils.
//!
//! Every subdivided vertex is a fixed linear combination of the vertices of
//! the level above it, so positions, UVs, group weights and morph deltas all
//! subdivide with the same weights. Stencils of several levels compose into
//! one stencil per output vertex in terms of the cage.
//!
//! Rules (DeRose, Kass and Truong, "Subdivision surfaces in character
//! animation"): a face point is the face's centroid; an edge point is
//! `(a + b + f₁ + f₂) / 4` on smooth edges and the midpoint on boundary edges
//! and on creases of sharpness `>= 1` (blended linearly for sharpness in
//! `0..1`); a vertex with fewer than two sharp edges moves by the smooth rule
//! `(Q + 2R + (n - 3) v) / n`, one with exactly two by the crease rule
//! `(6 v + a + b) / 8`, and one with more stays put. Boundary edges count as
//! infinitely sharp. Child edges of a crease have its sharpness minus one.
//!
//! Output vertices are ordered: vertex points (same index as their parent
//! vertex), then edge points in order of first appearance while walking the
//! faces, then face points in face order. Each `n`-gon becomes `n` quads.

use glam::DVec3;
use std::collections::BTreeMap;

/// A linear combination of the vertices of the previous level: `(vertex, weight)`, sorted by vertex.
pub type Stencil = Vec<(u32, f32)>;

/// Polygon mesh with crease sharpness on some edges (keyed by `(min, max)` vertex pair).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PolyMesh {
    pub vertex_count: usize,
    pub faces: Vec<Vec<u32>>,
    pub creases: BTreeMap<(u32, u32), f32>,
}

/// One level of subdivision: the finer mesh and how each of its vertices is made from the coarser one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Level {
    pub mesh: PolyMesh,
    pub stencils: Vec<Stencil>,
}

fn key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

fn finish(acc: BTreeMap<u32, f64>) -> Stencil {
    acc.into_iter().filter(|(_, w)| *w != 0.0).map(|(v, w)| (v, w as f32)).collect()
}

fn add_scaled(acc: &mut BTreeMap<u32, f64>, s: &[(u32, f64)], k: f64) {
    for &(v, w) in s {
        *acc.entry(v).or_insert(0.0) += w * k;
    }
}

/// Subdivide once.
pub fn subdivide(mesh: &PolyMesh) -> Level {
    let nv = mesh.vertex_count;
    // Edges in order of first appearance, with their faces.
    let mut edge_index: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    let mut edges: Vec<(u32, u32)> = Vec::new();
    let mut edge_faces: Vec<Vec<usize>> = Vec::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        for i in 0..f.len() {
            let k = key(f[i], f[(i + 1) % f.len()]);
            let e = *edge_index.entry(k).or_insert_with(|| {
                edges.push(k);
                edge_faces.push(Vec::new());
                edges.len() - 1
            });
            edge_faces[e].push(fi);
        }
    }
    let ne = edges.len();
    let sharpness = |e: usize| -> f64 {
        if edge_faces[e].len() != 2 {
            f64::INFINITY
        } else {
            mesh.creases.get(&edges[e]).copied().unwrap_or(0.0).max(0.0) as f64
        }
    };

    // Face points.
    let face_pts: Vec<Vec<(u32, f64)>> = mesh.faces.iter().map(|f| f.iter().map(|&v| (v, 1.0 / f.len() as f64)).collect()).collect();

    // Edge points.
    let mut edge_pts: Vec<Vec<(u32, f64)>> = Vec::with_capacity(ne);
    for e in 0..ne {
        let (a, b) = edges[e];
        let s = sharpness(e);
        let mut acc: BTreeMap<u32, f64> = BTreeMap::new();
        if s >= 1.0 {
            add_scaled(&mut acc, &[(a, 0.5), (b, 0.5)], 1.0);
        } else {
            let smooth_w = 1.0 - s;
            add_scaled(&mut acc, &[(a, 0.25), (b, 0.25)], smooth_w);
            for &fi in &edge_faces[e] {
                add_scaled(&mut acc, &face_pts[fi], 0.25 * smooth_w);
            }
            add_scaled(&mut acc, &[(a, 0.5), (b, 0.5)], s);
        }
        edge_pts.push(acc.into_iter().collect());
    }

    // Vertex points.
    let mut vert_edges: Vec<Vec<usize>> = vec![Vec::new(); nv];
    for (e, &(a, b)) in edges.iter().enumerate() {
        vert_edges[a as usize].push(e);
        vert_edges[b as usize].push(e);
    }
    let mut vert_faces: Vec<Vec<usize>> = vec![Vec::new(); nv];
    for (fi, f) in mesh.faces.iter().enumerate() {
        for &v in f {
            vert_faces[v as usize].push(fi);
        }
    }
    let mut stencils: Vec<Stencil> = Vec::with_capacity(nv + ne + mesh.faces.len());
    for v in 0..nv {
        let ve = &vert_edges[v];
        if ve.is_empty() {
            stencils.push(vec![(v as u32, 1.0)]);
            continue;
        }
        let other = |e: usize| if edges[e].0 as usize == v { edges[e].1 } else { edges[e].0 };
        let sharp: Vec<usize> = ve.iter().copied().filter(|&e| sharpness(e) > 0.0).collect();
        let n = ve.len() as f64;
        // Smooth rule.
        let mut smooth: BTreeMap<u32, f64> = BTreeMap::new();
        let vf = &vert_faces[v];
        if !vf.is_empty() && vf.len() == ve.len() {
            for &fi in vf {
                add_scaled(&mut smooth, &face_pts[fi], 1.0 / (vf.len() as f64 * n));
            }
            for &e in ve {
                add_scaled(&mut smooth, &[(v as u32, 0.5), (other(e), 0.5)], 2.0 / (n * n));
            }
            *smooth.entry(v as u32).or_insert(0.0) += (n - 3.0) / n;
        } else {
            smooth.insert(v as u32, 1.0);
        }
        let mut acc: BTreeMap<u32, f64> = BTreeMap::new();
        if sharp.len() < 2 {
            acc = smooth;
        } else {
            let mut sharp_rule: BTreeMap<u32, f64> = BTreeMap::new();
            if sharp.len() == 2 {
                sharp_rule.insert(v as u32, 0.75);
                add_scaled(&mut sharp_rule, &[(other(sharp[0]), 0.125), (other(sharp[1]), 0.125)], 1.0);
            } else {
                sharp_rule.insert(v as u32, 1.0);
            }
            let sigma = sharp.iter().map(|&e| sharpness(e).min(1.0)).sum::<f64>() / sharp.len() as f64;
            let sigma = sigma.clamp(0.0, 1.0);
            add_scaled(&mut acc, &sharp_rule.into_iter().collect::<Vec<_>>(), sigma);
            add_scaled(&mut acc, &smooth.into_iter().collect::<Vec<_>>(), 1.0 - sigma);
        }
        stencils.push(finish(acc));
    }
    for e in edge_pts {
        stencils.push(finish(e.into_iter().collect()));
    }
    for f in &face_pts {
        stencils.push(finish(f.iter().copied().collect()));
    }

    // Topology and creases of the finer level.
    let mut faces = Vec::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        let fp = (nv + ne + fi) as u32;
        let n = f.len();
        for i in 0..n {
            let prev = f[(i + n - 1) % n];
            let next = f[(i + 1) % n];
            let e_next = (nv + edge_index[&key(f[i], next)]) as u32;
            let e_prev = (nv + edge_index[&key(prev, f[i])]) as u32;
            faces.push(vec![f[i], e_next, fp, e_prev]);
        }
    }
    let mut creases = BTreeMap::new();
    for (e, &(a, b)) in edges.iter().enumerate() {
        if edge_faces[e].len() != 2 {
            continue;
        }
        let s = mesh.creases.get(&(a, b)).copied().unwrap_or(0.0);
        if s > 1.0 {
            let ep = (nv + e) as u32;
            creases.insert(key(a, ep), s - 1.0);
            creases.insert(key(ep, b), s - 1.0);
        }
    }
    Level { mesh: PolyMesh { vertex_count: nv + ne + mesh.faces.len(), faces, creases }, stencils }
}

/// Express `outer` (in terms of a middle level) in terms of the level below `inner`.
pub fn compose(outer: &[Stencil], inner: &[Stencil]) -> Vec<Stencil> {
    outer
        .iter()
        .map(|s| {
            let mut acc: BTreeMap<u32, f64> = BTreeMap::new();
            for &(m, w) in s {
                if let Some(si) = inner.get(m as usize) {
                    for &(c, wc) in si {
                        *acc.entry(c).or_insert(0.0) += w as f64 * wc as f64;
                    }
                }
            }
            finish(acc)
        })
        .collect()
}

/// Apply stencils to per-vertex values (positions, UVs, weights) of the coarser level.
pub fn apply(stencils: &[Stencil], values: &[DVec3]) -> Vec<DVec3> {
    stencils.iter().map(|s| s.iter().fold(DVec3::ZERO, |acc, &(v, w)| acc + values[v as usize] * w as f64)).collect()
}
