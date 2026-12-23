//! Voxelisation of a closed skinned mesh: which cells of a regular grid lie inside the
//! surface, which bone owns each one and what density it has.
//!
//! Inside test: the mesh is rasterised along the X axis. Every triangle that a scan line
//! crosses adds a signed crossing (the sign is the facing of the triangle), the crossings are
//! sorted along the line and the winding number is accumulated. Cells whose centre lies in a
//! span with positive winding number are inside. This is exact for closed meshes, handles
//! several overlapping closed components (winding number 2 in the overlap) and is robust to a
//! missing crossing, because a span that is never closed again is discarded.
use crate::desc::TissueInput;
use thrum_core::mesh::SkinnedMesh;
use thrum_core::Vec3;

/// One inside cell.
#[derive(Clone, Copy, Debug)]
pub struct VoxelSample {
    pub centre: Vec3,
    /// Bone with the largest skin weight at the vertex nearest to the cell centre.
    pub bone: u16,
    pub density: f32,
    /// Index of that nearest vertex.
    pub vertex: u32,
}

/// Result of voxelising a mesh.
#[derive(Clone, Debug)]
pub struct Voxels {
    pub cell: f32,
    pub samples: Vec<VoxelSample>,
    /// Mesh bounds.
    pub lo: Vec3,
    pub hi: Vec3,
}

/// The bone that dominates a vertex: the influence with the largest weight (first on ties).
pub fn dominant_bone(joints: [u16; 4], weights: [f32; 4]) -> u16 {
    let mut best = 0;
    for k in 1..4 {
        if weights[k] > weights[best] {
            best = k;
        }
    }
    joints[best]
}

/// Voxelise `mesh`, with a cell of at most `1 / cells_along_longest` of the longest extent.
pub fn voxelise(mesh: &SkinnedMesh, tissue: &TissueInput, cells_along_longest: u32) -> Result<Voxels, String> {
    if mesh.vertices.is_empty() || mesh.indices.len() < 3 {
        return Err("mesh has no triangles".into());
    }
    if mesh.vertices.iter().any(|v| !v.pos.iter().all(|c| c.is_finite())) {
        return Err("mesh has non-finite vertices".into());
    }
    let (lo, hi) = mesh.bounds();
    let ext = hi - lo;
    let longest = ext.max_element();
    if longest <= 1e-6 {
        return Err("mesh has zero extent".into());
    }
    let cell = longest / cells_along_longest.max(4) as f32;
    let cell64 = cell as f64;
    let origin = [lo.x as f64 - 0.5 * cell64, lo.y as f64 - 0.5 * cell64, lo.z as f64 - 0.5 * cell64];
    let dims = [((ext.x / cell).ceil() as usize + 1).max(1), ((ext.y / cell).ceil() as usize + 1).max(1), ((ext.z / cell).ceil() as usize + 1).max(1)];

    let pos: Vec<[f64; 3]> = mesh.vertices.iter().map(|v| [v.pos[0] as f64, v.pos[1] as f64, v.pos[2] as f64]).collect();
    let tri_count = mesh.indices.len() / 3;

    // Signed volume decides the orientation of the surface.
    let mut signed = 0.0f64;
    for t in 0..tri_count {
        let (a, b, c) = (pos[mesh.indices[3 * t] as usize], pos[mesh.indices[3 * t + 1] as usize], pos[mesh.indices[3 * t + 2] as usize]);
        signed += a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]);
    }
    let flip = signed < 0.0;

    // Scan lines run along X through the cell centres in (y, z), nudged off the lattice so that
    // a line never passes exactly through a vertex or an edge of a grid-aligned mesh.
    let jitter = [0.0, 0.01234567 * cell64, 0.00765432 * cell64];
    let line_y = |j: usize| origin[1] + (j as f64 + 0.5) * cell64 + jitter[1];
    let line_z = |k: usize| origin[2] + (k as f64 + 0.5) * cell64 + jitter[2];
    let mut lines: Vec<Vec<(f64, i8)>> = vec![Vec::new(); dims[1] * dims[2]];

    for t in 0..tri_count {
        let ia = mesh.indices[3 * t] as usize;
        let ib = mesh.indices[3 * t + 1] as usize;
        let ic = mesh.indices[3 * t + 2] as usize;
        if ia >= pos.len() || ib >= pos.len() || ic >= pos.len() {
            return Err(format!("triangle {t} indexes outside the vertex list"));
        }
        let (a, b, c) = (pos[ia], pos[ib], pos[ic]);
        // Normal X component = signed area of the (y, z) projection.
        let area2 = (b[1] - a[1]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[1] - a[1]);
        if area2.abs() < 1e-18 {
            continue;
        }
        let ymin = a[1].min(b[1]).min(c[1]);
        let ymax = a[1].max(b[1]).max(c[1]);
        let zmin = a[2].min(b[2]).min(c[2]);
        let zmax = a[2].max(b[2]).max(c[2]);
        let j0 = (((ymin - jitter[1] - origin[1]) / cell64 - 0.5).floor().max(0.0)) as usize;
        let j1 = ((((ymax - jitter[1] - origin[1]) / cell64 - 0.5).ceil()).max(0.0) as usize).min(dims[1] - 1);
        let k0 = (((zmin - jitter[2] - origin[2]) / cell64 - 0.5).floor().max(0.0)) as usize;
        let k1 = ((((zmax - jitter[2] - origin[2]) / cell64 - 0.5).ceil()).max(0.0) as usize).min(dims[2] - 1);
        // Entering an outward-facing surface along +X means the normal points to -X.
        let mut sign: i8 = if area2 < 0.0 { 1 } else { -1 };
        if flip {
            sign = -sign;
        }
        for j in j0..=j1 {
            let py = line_y(j);
            for k in k0..=k1 {
                let pz = line_z(k);
                let la = ((b[1] - py) * (c[2] - pz) - (b[2] - pz) * (c[1] - py)) / area2;
                let lb = ((c[1] - py) * (a[2] - pz) - (c[2] - pz) * (a[1] - py)) / area2;
                let lc = 1.0 - la - lb;
                if la >= 0.0 && lb >= 0.0 && lc >= 0.0 {
                    let x = la * a[0] + lb * b[0] + lc * c[0];
                    lines[j * dims[2] + k].push((x, sign));
                }
            }
        }
    }

    // Inside cells, in a fixed (j, k, i) order.
    let mut inside: Vec<[usize; 3]> = Vec::new();
    for j in 0..dims[1] {
        for k in 0..dims[2] {
            let line = &mut lines[j * dims[2] + k];
            if line.len() < 2 {
                continue;
            }
            line.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.cmp(&q.1)));
            let mut spans: Vec<(f64, f64)> = Vec::new();
            let mut w = 0i32;
            let mut start = 0.0;
            for &(x, s) in line.iter() {
                let before = w;
                w += s as i32;
                if before <= 0 && w > 0 {
                    start = x;
                } else if before > 0 && w <= 0 {
                    spans.push((start, x));
                }
            }
            for (x0, x1) in spans {
                let i0 = (((x0 - origin[0]) / cell64 - 0.5).ceil().max(0.0)) as usize;
                let mut i = i0;
                while i < dims[0] {
                    let cx = origin[0] + (i as f64 + 0.5) * cell64;
                    if cx >= x1 {
                        break;
                    }
                    if cx >= x0 {
                        inside.push([i, j, k]);
                    }
                    i += 1;
                }
            }
        }
    }

    // Nearest-vertex lookup on a bucket grid.
    let bucket = cell * 1.5;
    let bdims = [((ext.x / bucket).ceil() as usize + 1).max(1), ((ext.y / bucket).ceil() as usize + 1).max(1), ((ext.z / bucket).ceil() as usize + 1).max(1)];
    let bidx = |p: Vec3| -> [usize; 3] {
        let q = (p - lo) / bucket;
        [(q.x.max(0.0) as usize).min(bdims[0] - 1), (q.y.max(0.0) as usize).min(bdims[1] - 1), (q.z.max(0.0) as usize).min(bdims[2] - 1)]
    };
    let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); bdims[0] * bdims[1] * bdims[2]];
    for (n, v) in mesh.vertices.iter().enumerate() {
        let b = bidx(Vec3::from(v.pos));
        buckets[(b[2] * bdims[1] + b[1]) * bdims[0] + b[0]].push(n as u32);
    }
    let max_ring = bdims[0].max(bdims[1]).max(bdims[2]);

    let mut samples = Vec::with_capacity(inside.len());
    for [i, j, k] in inside {
        let centre = Vec3::new(
            (origin[0] + (i as f64 + 0.5) * cell64) as f32,
            (origin[1] + (j as f64 + 0.5) * cell64) as f32,
            (origin[2] + (k as f64 + 0.5) * cell64) as f32,
        );
        let b = bidx(centre);
        let mut best = (f32::INFINITY, u32::MAX);
        for ring in 0..=max_ring {
            let r = ring as i64;
            for dz in -r..=r {
                for dy in -r..=r {
                    for dx in -r..=r {
                        if dx.abs().max(dy.abs()).max(dz.abs()) != r {
                            continue;
                        }
                        let (x, y, z) = (b[0] as i64 + dx, b[1] as i64 + dy, b[2] as i64 + dz);
                        if x < 0 || y < 0 || z < 0 || x >= bdims[0] as i64 || y >= bdims[1] as i64 || z >= bdims[2] as i64 {
                            continue;
                        }
                        for &vi in &buckets[((z as usize) * bdims[1] + y as usize) * bdims[0] + x as usize] {
                            let d2 = (Vec3::from(mesh.vertices[vi as usize].pos) - centre).length_squared();
                            if d2 < best.0 {
                                best = (d2, vi);
                            }
                        }
                    }
                }
            }
            if best.1 != u32::MAX && best.0.sqrt() <= ring as f32 * bucket {
                break;
            }
        }
        if best.1 == u32::MAX {
            continue;
        }
        let v = &mesh.vertices[best.1 as usize];
        samples.push(VoxelSample { centre, bone: dominant_bone(v.joints, v.weights), density: tissue.density_at(best.1 as usize), vertex: best.1 });
    }
    if samples.is_empty() {
        return Err("the mesh encloses no volume at this resolution (is it closed?)".into());
    }
    Ok(Voxels { cell, samples, lo, hi })
}
