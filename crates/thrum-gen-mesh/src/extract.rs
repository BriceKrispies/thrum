//! Isosurface extraction: marching tetrahedra on the Kuhn (Freudenthal)
//! decomposition of a uniform grid.
//!
//! Every cube is split into six tetrahedra along its main diagonal. All cubes
//! use the same split, so neighbouring cubes agree on every face diagonal and
//! the tetrahedra form a valid triangulation of the whole grid. Each grid
//! vertex has exactly one sampled value and is classified strictly (inside
//! means `< 0`), and the outer layer of the grid is forced outside. Outside
//! samples that the exterior flood fill cannot reach from the boundary are
//! enclosed pockets and are set inside, so no cavity is ever extracted. The
//! piecewise-linear level set of such a triangulation is a closed 2-manifold;
//! triangle orientation is derived combinatorially from the tetrahedron's
//! orientation, so winding is consistent by construction. Surface vertices are
//! keyed by grid edge, so shared vertices are welded without any distance test.

use crate::field::MeshField;
use glam::{DVec3, Vec3};
use std::collections::HashMap;
use thrum_gen_core::{OntogenError, Result};

const BLOCK: usize = 4;
const MAX_GRID_VERTICES: usize = 24_000_000;

/// Six positively oriented tetrahedra of the unit cube (corner bit 0 = x, 1 = y, 2 = z).
const TETS: [[usize; 4]; 6] = [[0, 1, 3, 7], [0, 1, 7, 5], [0, 2, 7, 3], [0, 2, 6, 7], [0, 4, 5, 7], [0, 4, 7, 6]];
/// Outward-oriented face opposite each vertex of a positively oriented tetrahedron.
const FACE_OPP: [[usize; 3]; 4] = [[1, 2, 3], [0, 3, 2], [0, 1, 3], [0, 2, 1]];

pub(crate) struct Extraction {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    pub dims: [u32; 3],
    /// Enclosed outside samples turned inside by the exterior flood fill.
    pub filled_pockets: u32,
}

struct Builder {
    map: HashMap<u64, u32>,
    positions: Vec<Vec3>,
}

impl Builder {
    /// Surface vertex on the grid edge between cube corners `ca` and `cb`.
    fn vertex(&mut self, ca: usize, cb: usize, gi: &[usize; 8], pc: &[DVec3; 8], fv: &[f64; 8]) -> u32 {
        let base = ca & cb;
        let bits = ca ^ cb;
        let key = gi[base] as u64 * 8 + bits as u64;
        if let Some(&v) = self.map.get(&key) {
            return v;
        }
        let (cin, cout) = if fv[ca] < 0.0 { (ca, cb) } else { (cb, ca) };
        let t = (fv[cin] / (fv[cin] - fv[cout])).clamp(0.01, 0.99);
        let p = pc[cin] + (pc[cout] - pc[cin]) * t;
        let idx = self.positions.len() as u32;
        self.positions.push(p.as_vec3());
        self.map.insert(key, idx);
        idx
    }
}

/// The sampling lattice: origin, cell size and vertex counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GridFrame {
    pub origin: Vec3,
    pub h: f32,
    pub dims: [usize; 3],
}

/// Field samples on a lattice, after the exterior flood fill.
#[derive(Clone, Debug)]
pub(crate) struct Samples {
    pub frame: GridFrame,
    pub vals: Vec<f32>,
    pub filled_pockets: u32,
}

/// The lattice covering a field's bounds with a three-cell margin.
pub(crate) fn frame_for(field: &MeshField) -> Result<GridFrame> {
    let h = field.cell_size();
    if !(h > 0.0 && h.is_finite()) {
        return Err(OntogenError::new("mesh.grid", "the field has no grid cell size").hint("build the field with MeshField::new"));
    }
    let (lo, hi) = field.bounds_v();
    if !(lo.is_finite() && hi.is_finite()) || (hi - lo).max_element() <= 0.0 {
        return Err(OntogenError::new("mesh.empty_field", "the anatomy graph has no usable geometry")
            .hint("every node needs at least one segment with finite coordinates"));
    }
    let pad = 3.0 * h;
    let origin = lo - Vec3::splat(pad);
    let size = hi - lo + Vec3::splat(2.0 * pad);
    let dims = [(size.x / h).ceil() as usize + 1, (size.y / h).ceil() as usize + 1, (size.z / h).ceil() as usize + 1];
    let total = dims[0].saturating_mul(dims[1]).saturating_mul(dims[2]);
    if total > MAX_GRID_VERTICES {
        return Err(OntogenError::new("mesh.grid_budget", format!("the sampling grid would need {total} vertices"))
            .hint("the anatomy graph is too large for its own bounds; check for stray coordinates"));
    }
    Ok(GridFrame { origin, h, dims })
}

/// Samples taken earlier of another field on the same lattice, and the boxes outside of
/// which the two fields agree bit for bit.
pub(crate) struct Reuse<'a> {
    pub samples: &'a Samples,
    pub differ: &'a [(Vec3, Vec3)],
}

/// Sample `field` on `frame`. With `reuse`, blocks that touch none of the `differ` boxes copy
/// the earlier samples instead of evaluating the field. The result equals sampling from
/// scratch when the two fields agree outside those boxes and every enclosed pocket of the
/// earlier field is also enclosed in this one.
pub(crate) fn sample(field: &MeshField, frame: GridFrame, reuse: Option<Reuse>) -> Samples {
    let GridFrame { origin, h, dims } = frame;
    let total = dims[0] * dims[1] * dims[2];
    let [nx, ny, nz] = dims;
    let idx = |i: usize, j: usize, k: usize| i + nx * (j + ny * k);
    let hd = h as f64;
    let od = origin.as_dvec3();
    let world = |i: usize, j: usize, k: usize| od + DVec3::new(i as f64, j as f64, k as f64) * hd;

    let mut own = vec![0.0f32; field.node_count()];
    let mut vals = vec![f32::NAN; total];
    let big = 4.0 * h;
    let nb = [(nx - 1).div_ceil(BLOCK), (ny - 1).div_ceil(BLOCK), (nz - 1).div_ceil(BLOCK)];
    let range = |b: usize, n: usize| (b * BLOCK, (b * BLOCK + BLOCK).min(n - 1));
    let reuse = reuse.filter(|r| r.samples.frame == frame && r.samples.vals.len() == total);

    // Coarse pass: blocks whose centre is far from the surface keep one sign. Blocks copied
    // from earlier samples are marked 2.
    let mut block_sign: Vec<i8> = Vec::with_capacity(nb[0] * nb[1] * nb[2]);
    for bz in 0..nb[2] {
        for by in 0..nb[1] {
            for bx in 0..nb[0] {
                let (i0, i1) = range(bx, nx);
                let (j0, j1) = range(by, ny);
                let (k0, k1) = range(bz, nz);
                let (blo, bhi) = (world(i0, j0, k0), world(i1, j1, k1));
                if let Some(r) = &reuse {
                    let (lo32, hi32) = (blo.as_vec3(), bhi.as_vec3());
                    if !r.differ.iter().any(|(lo, hi)| lo.cmple(hi32).all() && lo32.cmple(*hi).all()) {
                        block_sign.push(2);
                        continue;
                    }
                }
                let c = (blo + bhi) * 0.5;
                let half = DVec3::new((i1 - i0) as f64, (j1 - j0) as f64, (k1 - k0) as f64).length() * 0.5 * hd;
                let fc = field.eval(c.as_vec3(), &mut own);
                let limit = (1.5 * half + hd) as f32;
                let s = if !fc.is_finite() || fc > limit {
                    1
                } else if fc < -limit {
                    -1
                } else {
                    0
                };
                block_sign.push(s);
            }
        }
    }
    let block_index = |bx: usize, by: usize, bz: usize| bx + nb[0] * (by + nb[1] * bz);
    for bz in 0..nb[2] {
        for by in 0..nb[1] {
            for bx in 0..nb[0] {
                if block_sign[block_index(bx, by, bz)] != 0 {
                    continue;
                }
                let (i0, i1) = range(bx, nx);
                let (j0, j1) = range(by, ny);
                let (k0, k1) = range(bz, nz);
                for k in k0..=k1 {
                    for j in j0..=j1 {
                        for i in i0..=i1 {
                            let id = idx(i, j, k);
                            if vals[id].is_nan() {
                                let v = field.eval(world(i, j, k).as_vec3(), &mut own);
                                vals[id] = if v.is_finite() { v } else { big };
                            }
                        }
                    }
                }
            }
        }
    }
    for bz in 0..nb[2] {
        for by in 0..nb[1] {
            for bx in 0..nb[0] {
                let s = block_sign[block_index(bx, by, bz)];
                if s == 0 {
                    continue;
                }
                let fill = if s < 0 { -big } else { big };
                let (i0, i1) = range(bx, nx);
                let (j0, j1) = range(by, ny);
                let (k0, k1) = range(bz, nz);
                for k in k0..=k1 {
                    for j in j0..=j1 {
                        for i in i0..=i1 {
                            let id = idx(i, j, k);
                            if vals[id].is_nan() {
                                vals[id] = match (&reuse, s) {
                                    (Some(r), 2) => r.samples.vals[id],
                                    _ => fill,
                                };
                            }
                        }
                    }
                }
            }
        }
    }
    // The outer layer is always outside, so the surface is closed.
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                let border = i == 0 || j == 0 || k == 0 || i == nx - 1 || j == ny - 1 || k == nz - 1;
                let id = idx(i, j, k);
                if border || !vals[id].is_finite() {
                    vals[id] = big;
                }
            }
        }
    }
    let filled_pockets = fill_pockets(&mut vals, dims, big);
    Samples { frame, vals, filled_pockets }
}

/// Marching tetrahedra over sampled values.
pub(crate) fn polygonize(samples: &Samples) -> Extraction {
    let GridFrame { origin, h, dims } = samples.frame;
    let [nx, ny, nz] = dims;
    let vals = &samples.vals;
    let idx = |i: usize, j: usize, k: usize| i + nx * (j + ny * k);
    let hd = h as f64;
    let od = origin.as_dvec3();
    let world = |i: usize, j: usize, k: usize| od + DVec3::new(i as f64, j as f64, k as f64) * hd;
    let filled_pockets = samples.filled_pockets;

    let mut b = Builder { map: HashMap::new(), positions: Vec::new() };
    let mut tris: Vec<[u32; 3]> = Vec::new();
    for k in 0..nz - 1 {
        for j in 0..ny - 1 {
            for i in 0..nx - 1 {
                let mut gi = [0usize; 8];
                let mut fv = [0.0f64; 8];
                let mut inside = 0u32;
                for c in 0..8 {
                    let g = idx(i + (c & 1), j + ((c >> 1) & 1), k + ((c >> 2) & 1));
                    gi[c] = g;
                    fv[c] = vals[g] as f64;
                    if fv[c] < 0.0 {
                        inside += 1;
                    }
                }
                if inside == 0 || inside == 8 {
                    continue;
                }
                let mut pc = [DVec3::ZERO; 8];
                for c in 0..8 {
                    pc[c] = world(i + (c & 1), j + ((c >> 1) & 1), k + ((c >> 2) & 1));
                }
                for tet in &TETS {
                    let ins = [fv[tet[0]] < 0.0, fv[tet[1]] < 0.0, fv[tet[2]] < 0.0, fv[tet[3]] < 0.0];
                    let nin = ins.iter().filter(|x| **x).count();
                    match nin {
                        1 => {
                            let v = ins.iter().position(|x| *x).unwrap_or(0);
                            let [a, bb, c] = FACE_OPP[v];
                            let t0 = b.vertex(tet[v], tet[a], &gi, &pc, &fv);
                            let t1 = b.vertex(tet[v], tet[bb], &gi, &pc, &fv);
                            let t2 = b.vertex(tet[v], tet[c], &gi, &pc, &fv);
                            tris.push([t0, t1, t2]);
                        }
                        3 => {
                            let v = ins.iter().position(|x| !*x).unwrap_or(0);
                            let [a, bb, c] = FACE_OPP[v];
                            let t0 = b.vertex(tet[v], tet[c], &gi, &pc, &fv);
                            let t1 = b.vertex(tet[v], tet[bb], &gi, &pc, &fv);
                            let t2 = b.vertex(tet[v], tet[a], &gi, &pc, &fv);
                            tris.push([t0, t1, t2]);
                        }
                        2 => {
                            let mut inn = [0usize; 2];
                            let mut out = [0usize; 2];
                            let (mut ni, mut no) = (0, 0);
                            for (q, is_in) in ins.iter().enumerate() {
                                if *is_in {
                                    inn[ni] = q;
                                    ni += 1;
                                } else {
                                    out[no] = q;
                                    no += 1;
                                }
                            }
                            // (in0, in1, out0, out1) must be an even permutation of (0, 1, 2, 3).
                            if (inn[0] == 0 && inn[1] == 2) || (inn[0] == 1 && inn[1] == 3) {
                                out.swap(0, 1);
                            }
                            let q0 = b.vertex(tet[inn[0]], tet[out[0]], &gi, &pc, &fv);
                            let q1 = b.vertex(tet[inn[0]], tet[out[1]], &gi, &pc, &fv);
                            let q2 = b.vertex(tet[inn[1]], tet[out[1]], &gi, &pc, &fv);
                            let q3 = b.vertex(tet[inn[1]], tet[out[0]], &gi, &pc, &fv);
                            let pos = &b.positions;
                            let d02 = (pos[q0 as usize] - pos[q2 as usize]).length_squared();
                            let d13 = (pos[q1 as usize] - pos[q3 as usize]).length_squared();
                            if d02 <= d13 {
                                tris.push([q0, q1, q2]);
                                tris.push([q0, q2, q3]);
                            } else {
                                tris.push([q0, q1, q3]);
                                tris.push([q1, q2, q3]);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    Extraction { positions: b.positions, triangles: tris, dims: [nx as u32, ny as u32, nz as u32], filled_pockets }
}

/// Exterior flood fill: every outside sample (`>= 0`) that cannot be reached from the grid
/// boundary through outside samples is an enclosed pocket and is turned inside, so the
/// extracted surface never has an interior cavity. Connectivity is that of the Kuhn
/// triangulation (the 14 neighbours along cube edges, the split face diagonals and the main
/// diagonal), so a sample counts as reachable exactly when the piecewise-linear level set
/// does not separate it from the outside. Returns the number of samples turned inside.
fn fill_pockets(vals: &mut [f32], dims: [usize; 3], big: f32) -> u32 {
    let [nx, ny, nz] = dims;
    let total = nx * ny * nz;
    let mut reached = vec![false; total];
    let mut stack: Vec<usize> = Vec::new();
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                if i == 0 || j == 0 || k == 0 || i == nx - 1 || j == ny - 1 || k == nz - 1 {
                    let id = i + nx * (j + ny * k);
                    if vals[id] >= 0.0 && !reached[id] {
                        reached[id] = true;
                        stack.push(id);
                    }
                }
            }
        }
    }
    const OFFSETS: [[i64; 3]; 7] = [[1, 0, 0], [0, 1, 0], [0, 0, 1], [1, 1, 0], [1, 0, 1], [0, 1, 1], [1, 1, 1]];
    while let Some(id) = stack.pop() {
        let i = (id % nx) as i64;
        let j = ((id / nx) % ny) as i64;
        let k = (id / (nx * ny)) as i64;
        for o in OFFSETS {
            for s in [1i64, -1] {
                let (a, b, c) = (i + s * o[0], j + s * o[1], k + s * o[2]);
                if a < 0 || b < 0 || c < 0 || a >= nx as i64 || b >= ny as i64 || c >= nz as i64 {
                    continue;
                }
                let n = a as usize + nx * (b as usize + ny * c as usize);
                if !reached[n] && vals[n] >= 0.0 {
                    reached[n] = true;
                    stack.push(n);
                }
            }
        }
    }
    let mut filled = 0u32;
    for id in 0..total {
        if !reached[id] && vals[id] >= 0.0 {
            vals[id] = -big;
            filled += 1;
        }
    }
    filled
}
