//! Implicit surface evaluation and meshing.
//!
//! The body is one smooth-blended signed distance field, sampled on a regular grid and
//! meshed with naive surface nets. Vertices are then projected onto the exact
//! isosurface and take their normals from the field gradient, so shading is continuous
//! across anatomical transitions. Eyes and nose pads are explicit analytic meshes.
use rayon::prelude::*;
use thrum_core::blueprint::{Blueprint, Layer, Prim, Shape};
use thrum_core::mesh::{SkinnedMesh, Vertex, KIND_BODY, KIND_EYE, KIND_GLOSS};
use thrum_core::{Quat, Vec3};

/// Polynomial smooth minimum.
#[inline]
pub fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

#[inline]
fn combine(acc: f32, d: f32, p: &Prim) -> f32 {
    match p.layer {
        Layer::Body => smin(acc, d, p.blend),
        Layer::Carve => -smin(-acc, d, p.blend),
    }
}

/// The creature's signed distance field.
pub struct Field<'a> {
    pub prims: &'a [Prim],
}

/// The primitives that have a say about the surface near a point. The others are so far off that the
/// smooth minimum passes them over, so leaving them out changes no bit of the answer.
struct Near<'a> {
    prims: &'a [Prim],
    boxes: &'a [(Vec3, Vec3)],
    ours: Vec<usize>,
}

impl<'a> Near<'a> {
    /// Boxes that hold every point a primitive matters to, for surfaces no further than `slack` away.
    fn boxes(prims: &[Prim], slack: f32) -> Vec<(Vec3, Vec3)> {
        // Beyond its blend and every other's a distance is only ever compared, and loses.
        let most = prims.iter().map(|p| p.blend).fold(0.0, f32::max);
        let far = most * 1.5 + slack;
        let of = |p: &Prim| match p.shape {
            // The distance to an ellipsoid is an estimate, and short for thin ones: it is at least
            // `least * (|q| / largest - 1)`, so this is how far off it surely reads `far`.
            Shape::Ellipsoid { center, radii, .. } => {
                let r = Vec3::splat(radii.max_element() * (1.0 + far / radii.min_element().max(1e-6)));
                (center - r, center + r)
            }
            Shape::RoundCone { .. } => {
                let (a, b) = p.shape.bounds();
                (a - Vec3::splat(far), b + Vec3::splat(far))
            }
        };
        prims.iter().map(of).collect()
    }

    fn at(&mut self, p: Vec3) {
        self.ours.clear();
        self.ours.extend((0..self.prims.len()).filter(|i| p.cmpge(self.boxes[*i].0).all() && p.cmple(self.boxes[*i].1).all()));
    }

    fn eval(&self, p: Vec3) -> f32 {
        self.ours.iter().map(|i| &self.prims[*i]).fold(1.0e3, |acc, prim| combine(acc, prim.shape.dist(p).0, prim))
    }

    fn gradient(&self, p: Vec3, h: f32) -> Vec3 {
        gradient(|q| self.eval(q), p, h)
    }

    fn owner(&self, p: Vec3) -> (usize, f32) {
        owner(self.ours.iter().map(|i| (*i, &self.prims[*i])), p)
    }
}

/// Tetrahedral differences: four evaluations.
fn gradient(eval: impl Fn(Vec3) -> f32, p: Vec3, h: f32) -> Vec3 {
    let k0 = Vec3::new(1.0, -1.0, -1.0);
    let k1 = Vec3::new(-1.0, -1.0, 1.0);
    let k2 = Vec3::new(-1.0, 1.0, -1.0);
    let k3 = Vec3::new(1.0, 1.0, 1.0);
    k0 * eval(p + k0 * h) + k1 * eval(p + k1 * h) + k2 * eval(p + k2 * h) + k3 * eval(p + k3 * h)
}

fn owner<'p>(prims: impl Iterator<Item = (usize, &'p Prim)>, p: Vec3) -> (usize, f32) {
    let mut best = (0usize, f32::MAX, 0.0f32);
    for (i, prim) in prims {
        if prim.layer != Layer::Body {
            continue;
        }
        let (d, t) = prim.shape.dist(p);
        if d < best.1 {
            best = (i, d, prim.u0 + (prim.u1 - prim.u0) * t);
        }
    }
    (best.0, best.2)
}

impl<'a> Field<'a> {
    pub fn new(bp: &'a Blueprint) -> Self {
        Self { prims: &bp.prims }
    }

    pub fn eval(&self, p: Vec3) -> f32 {
        let mut acc = 1.0e3;
        for prim in self.prims {
            acc = combine(acc, prim.shape.dist(p).0, prim);
        }
        acc
    }

    pub fn gradient(&self, p: Vec3, h: f32) -> Vec3 {
        gradient(|q| self.eval(q), p, h)
    }

    /// The body primitive owning `p`: index of the primitive with the smallest
    /// distance, and the part-axis parameter there.
    pub fn owner(&self, p: Vec3) -> (usize, f32) {
        owner(self.prims.iter().enumerate(), p)
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct MeshStats {
    pub grid: [u32; 3],
    pub cell_size: f32,
    pub vertices: u32,
    pub triangles: u32,
    pub field_ms: f32,
    pub mesh_ms: f32,
}

/// Mesh the blueprint's body surface. Colours and skin weights are left at defaults;
/// `paint` and the rig binder fill them in.
pub fn mesh_body(bp: &Blueprint, cell: f32) -> (SkinnedMesh, MeshStats) {
    let t0 = thrum_core::clock::Instant::now();
    let (lo, hi) = bp.bounds();
    // Smooth blending bulges the surface outwards by up to a quarter of the blend radius.
    let pad = cell * 2.5 + bp.prims.iter().map(|p| p.blend * 0.25).fold(0.0, f32::max);
    let lo = lo - Vec3::splat(pad);
    let hi = hi + Vec3::splat(pad);
    let dims = ((hi - lo) / cell).ceil();
    let (nx, ny, nz) = (dims.x as usize + 1, dims.y as usize + 1, dims.z as usize + 1);
    let at = |i: usize, j: usize, k: usize| lo + Vec3::new(i as f32, j as f32, k as f32) * cell;

    // Sample the field; each primitive only touches the grid cells near it.
    let boxes: Vec<(Vec3, Vec3)> = bp
        .prims
        .iter()
        .map(|p| {
            let (a, b) = p.shape.bounds();
            let m = Vec3::splat(p.blend + cell * 2.0);
            (a - m, b + m)
        })
        .collect();
    let mut grid = vec![1.0f32; nx * ny * nz];
    grid.par_chunks_mut(nx * ny).enumerate().for_each(|(k, slab)| {
        let z = lo.z + k as f32 * cell;
        for (pi, prim) in bp.prims.iter().enumerate() {
            let (a, b) = boxes[pi];
            if z < a.z || z > b.z {
                continue;
            }
            let i0 = (((a.x - lo.x) / cell).floor().max(0.0)) as usize;
            let i1 = ((((b.x - lo.x) / cell).ceil()) as usize).min(nx - 1);
            let j0 = (((a.y - lo.y) / cell).floor().max(0.0)) as usize;
            let j1 = ((((b.y - lo.y) / cell).ceil()) as usize).min(ny - 1);
            for j in j0..=j1 {
                for i in i0..=i1 {
                    let p = Vec3::new(lo.x + i as f32 * cell, lo.y + j as f32 * cell, z);
                    let slot = &mut slab[j * nx + i];
                    *slot = combine(*slot, prim.shape.dist(p).0, prim);
                }
            }
        }
    });
    let field_ms = t0.elapsed().as_secs_f32() * 1e3;
    let t1 = thrum_core::clock::Instant::now();

    // Surface nets: one vertex per cell that straddles the surface.
    let g = |i: usize, j: usize, k: usize| grid[(k * ny + j) * nx + i];
    let (cx, cy, cz) = (nx - 1, ny - 1, nz - 1);
    let mut cell_vert = vec![u32::MAX; cx * cy * cz];
    let mut positions: Vec<Vec3> = Vec::new();
    const CORNERS: [(usize, usize, usize); 8] = [(0, 0, 0), (1, 0, 0), (0, 1, 0), (1, 1, 0), (0, 0, 1), (1, 0, 1), (0, 1, 1), (1, 1, 1)];
    const EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];
    for k in 0..cz {
        for j in 0..cy {
            for i in 0..cx {
                let mut d = [0.0f32; 8];
                let mut mask = 0u8;
                for (c, (di, dj, dk)) in CORNERS.iter().enumerate() {
                    d[c] = g(i + di, j + dj, k + dk);
                    if d[c] < 0.0 {
                        mask |= 1 << c;
                    }
                }
                if mask == 0 || mask == 0xff {
                    continue;
                }
                let mut sum = Vec3::ZERO;
                let mut n = 0.0;
                for (a, b) in EDGES {
                    if (d[a] < 0.0) != (d[b] < 0.0) {
                        let t = d[a] / (d[a] - d[b]);
                        let pa = Vec3::new(CORNERS[a].0 as f32, CORNERS[a].1 as f32, CORNERS[a].2 as f32);
                        let pb = Vec3::new(CORNERS[b].0 as f32, CORNERS[b].1 as f32, CORNERS[b].2 as f32);
                        sum += pa + (pb - pa) * t;
                        n += 1.0;
                    }
                }
                cell_vert[(k * cy + j) * cx + i] = positions.len() as u32;
                positions.push(at(i, j, k) + sum / n * cell);
            }
        }
    }
    let cv = |i: usize, j: usize, k: usize| cell_vert[(k * cy + j) * cx + i];
    let mut indices: Vec<u32> = Vec::new();
    let mut quad = |a: u32, b: u32, c: u32, d: u32, flip: bool| {
        if a == u32::MAX || b == u32::MAX || c == u32::MAX || d == u32::MAX {
            return;
        }
        if flip {
            indices.extend_from_slice(&[a, c, b, a, d, c]);
        } else {
            indices.extend_from_slice(&[a, b, c, a, c, d]);
        }
    };
    for k in 1..cz {
        for j in 1..cy {
            for i in 1..cx {
                let d0 = g(i, j, k);
                let neg = d0 < 0.0;
                if neg != (g(i + 1, j, k) < 0.0) {
                    quad(cv(i, j - 1, k - 1), cv(i, j, k - 1), cv(i, j, k), cv(i, j - 1, k), !neg);
                }
                if neg != (g(i, j + 1, k) < 0.0) {
                    quad(cv(i - 1, j, k - 1), cv(i - 1, j, k), cv(i, j, k), cv(i, j, k - 1), !neg);
                }
                if neg != (g(i, j, k + 1) < 0.0) {
                    quad(cv(i - 1, j - 1, k), cv(i, j - 1, k), cv(i, j, k), cv(i - 1, j, k), !neg);
                }
            }
        }
    }
    drop(grid);

    // Project onto the exact isosurface, take normals from the gradient, label parts.
    let h = cell * 0.35;
    // A vertex starts within a cell of the surface and may move three on its way there.
    let boxes = Near::boxes(&bp.prims, cell * 6.0);
    let verts: Vec<(Vec3, Vec3, usize, f32)> = positions
        .par_iter()
        .map_init(
            || Near { prims: &bp.prims, boxes: &boxes, ours: Vec::new() },
            |near, &p0| {
                near.at(p0);
                let mut p = p0;
                for _ in 0..3 {
                    let d = near.eval(p);
                    let gr = near.gradient(p, h);
                    let l2 = gr.length_squared();
                    if l2 < 1e-12 {
                        break;
                    }
                    // The tetrahedral gradient is scaled by 4h.
                    let step = gr * (d * 4.0 * h / l2);
                    p -= step.clamp_length_max(cell);
                }
                let n = near.gradient(p, h).normalize_or(Vec3::Y);
                let (prim, u) = near.owner(p);
                (p, n, prim, u)
            },
        )
        .collect();

    // Orientation: make triangle winding agree with the outward gradient.
    let mut agree = 0i64;
    for t in indices.chunks_exact(3).step_by(7) {
        let (a, b, c) = (verts[t[0] as usize], verts[t[1] as usize], verts[t[2] as usize]);
        let face = (b.0 - a.0).cross(c.0 - a.0);
        agree += if face.dot(a.1 + b.1 + c.1) >= 0.0 { 1 } else { -1 };
    }
    if agree < 0 {
        for t in indices.chunks_exact_mut(3) {
            t.swap(1, 2);
        }
    }

    // Where two surfaces pass through one cell, single triangles can still face inwards;
    // orient each against the field gradient at its corners.
    for t in indices.chunks_exact_mut(3) {
        let (a, b, c) = (verts[t[0] as usize], verts[t[1] as usize], verts[t[2] as usize]);
        if (b.0 - a.0).cross(c.0 - a.0).dot(a.1 + b.1 + c.1) < 0.0 {
            t.swap(1, 2);
        }
    }

    let mut mesh = SkinnedMesh { parts: bp.parts.iter().map(|p| p.name.clone()).collect(), ..Default::default() };
    mesh.vertices.reserve(verts.len());
    for (p, n, prim, u) in &verts {
        mesh.vertices.push(Vertex {
            pos: p.to_array(),
            normal: n.to_array(),
            color: [0.8, 0.8, 0.8, 0.7],
            weights: [1.0, 0.0, 0.0, 0.0],
            aux: [0.0; 4],
            joints: [0; 4],
            kind: KIND_BODY,
            uv: [0.0; 2],
            tangent: [1.0, 0.0, 0.0, 1.0],
        });
        mesh.vertex_part.push(bp.prims[*prim].part);
        mesh.vertex_u.push(*u);
    }
    mesh.indices = indices;
    let stats = MeshStats {
        grid: [nx as u32, ny as u32, nz as u32],
        cell_size: cell,
        vertices: mesh.vertices.len() as u32,
        triangles: (mesh.indices.len() / 3) as u32,
        field_ms,
        mesh_ms: t1.elapsed().as_secs_f32() * 1e3,
    };
    (mesh, stats)
}

/// A unit UV sphere scaled to an ellipsoid; returns positions and unit-sphere directions.
fn ellipsoid(center: Vec3, rot: Quat, radii: Vec3, segs: usize, rings: usize) -> (Vec<(Vec3, Vec3, Vec3)>, Vec<u32>) {
    let mut verts = Vec::new();
    for r in 0..=rings {
        let phi = std::f32::consts::PI * r as f32 / rings as f32;
        for s in 0..=segs {
            let th = std::f32::consts::TAU * s as f32 / segs as f32;
            let dir = Vec3::new(phi.sin() * th.cos(), phi.cos(), phi.sin() * th.sin());
            let n = (rot * (dir / radii)).normalize();
            verts.push((center + rot * (dir * radii), n, dir));
        }
    }
    let mut idx = Vec::new();
    let w = (segs + 1) as u32;
    for r in 0..rings as u32 {
        for s in 0..segs as u32 {
            let a = r * w + s;
            let b = a + w;
            idx.extend_from_slice(&[a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (verts, idx)
}

/// Explicit eye and nose meshes, rigid to their bones.
pub fn mesh_features(bp: &Blueprint) -> SkinnedMesh {
    let mut mesh = SkinnedMesh { parts: bp.parts.iter().map(|p| p.name.clone()).collect(), ..Default::default() };
    for (ei, e) in bp.eyes.iter().enumerate() {
        // Socket frame: +Z along the resting gaze, +Y up.
        let z = e.forward.normalize();
        let x = e.up.cross(z).normalize_or(Vec3::X);
        let y = z.cross(x);
        let (verts, idx) = ellipsoid(e.center, Quat::IDENTITY, Vec3::splat(e.radius), 28, 18);
        let base = mesh.vertices.len() as u32;
        for (p, n, _) in verts {
            let local = Vec3::new(n.dot(x), n.dot(y), n.dot(z));
            mesh.vertices.push(Vertex {
                pos: p.to_array(),
                normal: n.to_array(),
                color: [1.0, 1.0, 1.0, 0.15],
                weights: [1.0, 0.0, 0.0, 0.0],
                aux: [local.x, local.y, local.z, ei as f32],
                joints: [e.bone, 0, 0, 0],
                kind: KIND_EYE,
                uv: [0.0; 2],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
            mesh.vertex_part.push(e.part);
            mesh.vertex_u.push(0.0);
        }
        mesh.indices.extend(idx.iter().map(|i| i + base));
    }
    for g in &bp.gloss {
        let (verts, idx) = ellipsoid(g.center, g.rot, g.radii, 20, 12);
        let base = mesh.vertices.len() as u32;
        for (p, n, _) in verts {
            mesh.vertices.push(Vertex {
                pos: p.to_array(),
                normal: n.to_array(),
                color: [0.02, 0.02, 0.02, 0.25],
                weights: [1.0, 0.0, 0.0, 0.0],
                aux: [0.0; 4],
                joints: [g.bone, 0, 0, 0],
                kind: KIND_GLOSS,
                uv: [0.0; 2],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
            mesh.vertex_part.push(g.part);
            mesh.vertex_u.push(1.0);
        }
        mesh.indices.extend(idx.iter().map(|i| i + base));
    }
    mesh
}
