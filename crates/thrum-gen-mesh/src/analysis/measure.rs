//! The measurements themselves; see the table in the module documentation.

use super::grid::{triangles_cross, Tri, TriGrid};
use super::{AnalysisOptions, Attachment, Intersection, MeshAnalysis, PartGeometry, SeamMeasure, Thickness, CURVATURE_BINS, SHARP_DEGREES, SLIVER_QUALITY};
use glam::DVec3;
use std::collections::BTreeMap;
use thrum_gen_core::MeshData;

/// Faces smaller than this have no usable normal.
const MIN_AREA: f64 = 1.0e-14;

struct Face {
    w: [u32; 3],
    c: Tri,
    n: DVec3,
    area: f64,
    part: u16,
}

#[derive(Default, Clone)]
struct Acc {
    faces: u32,
    area: f64,
    vol6: f64,
    sliver: u32,
    dsum: f64,
    dcount: u32,
    dmax: f64,
    edge_len: f64,
    sharp_len: f64,
    edges: u32,
    hist: [u32; 7],
    defect_sum: f64,
    saddle: u32,
    interior: u32,
}

#[derive(Default)]
struct SeamAcc {
    edges: u32,
    length: f64,
    weighted: f64,
    max: f64,
}

fn d3(p: [f32; 3]) -> DVec3 {
    DVec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]))
}

fn f3(v: DVec3) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

/// Eigen decomposition of a symmetric 3x3 matrix by Jacobi rotations; values and unit vectors,
/// largest value first.
fn eigen3(m: [[f64; 3]; 3]) -> ([f64; 3], [DVec3; 3]) {
    let mut a = m;
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..40 {
        let (mut p, mut q, mut big) = (0, 1, a[0][1].abs());
        if a[0][2].abs() > big {
            (p, q, big) = (0, 2, a[0][2].abs());
        }
        if a[1][2].abs() > big {
            (p, q, big) = (1, 2, a[1][2].abs());
        }
        if big < 1.0e-30 {
            break;
        }
        let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
        let t = (if theta >= 0.0 { 1.0 } else { -1.0 }) / (theta.abs() + (theta * theta + 1.0).sqrt());
        let c = 1.0 / (t * t + 1.0).sqrt();
        let s = t * c;
        for k in 0..3 {
            let (akp, akq) = (a[k][p], a[k][q]);
            a[k][p] = c * akp - s * akq;
            a[k][q] = s * akp + c * akq;
        }
        for k in 0..3 {
            let (apk, aqk) = (a[p][k], a[q][k]);
            a[p][k] = c * apk - s * aqk;
            a[q][k] = s * apk + c * aqk;
        }
        for k in 0..3 {
            let (vkp, vkq) = (v[k][p], v[k][q]);
            v[k][p] = c * vkp - s * vkq;
            v[k][q] = s * vkp + c * vkq;
        }
    }
    let mut order = [0usize, 1, 2];
    order.sort_by(|&i, &j| a[j][j].total_cmp(&a[i][i]).then(i.cmp(&j)));
    let values = [a[order[0]][order[0]], a[order[1]][order[1]], a[order[2]][order[2]]];
    let vec = |i: usize| DVec3::new(v[0][i], v[1][i], v[2][i]).normalize_or_zero();
    (values, [vec(order[0]), vec(order[1]), vec(order[2])])
}

struct UnionFind(Vec<u32>);

impl UnionFind {
    fn find(&mut self, mut x: u32) -> u32 {
        while self.0[x as usize] != x {
            let p = self.0[x as usize];
            self.0[x as usize] = self.0[p as usize];
            x = self.0[x as usize];
        }
        x
    }
    fn union(&mut self, a: u32, b: u32) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.0[ra.max(rb) as usize] = ra.min(rb);
        }
    }
}

/// Measure `mesh`. Never panics, whatever the input; faces with bad indices or non-finite
/// positions are ignored.
pub fn analyse(mesh: &MeshData, opts: &AnalysisOptions) -> MeshAnalysis {
    let n = mesh.positions.len();
    let has_parts = !mesh.part_ids.is_empty() && mesh.vertex_part.len() == n;
    let names: Vec<String> = if has_parts { mesh.part_ids.clone() } else { vec!["body".to_string()] };
    let np = names.len();
    let vpart: Vec<u16> = if has_parts { mesh.vertex_part.iter().map(|&p| p.min((np - 1) as u16)).collect() } else { vec![0; n] };
    let pos: Vec<DVec3> = mesh.positions.iter().map(|p| d3(*p)).collect();
    let finite: Vec<bool> = pos.iter().map(|p| p.is_finite()).collect();

    let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
    for (p, ok) in pos.iter().zip(&finite) {
        if *ok {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
    }
    if !finite.iter().any(|f| *f) {
        return MeshAnalysis::default();
    }
    let diag = (hi - lo).length();

    // Weld by position.
    let q = (diag * 1.0e-5).max(1.0e-9);
    let mut welds: BTreeMap<[i64; 3], u32> = BTreeMap::new();
    let mut wpos: Vec<DVec3> = Vec::new();
    let mut weld: Vec<u32> = Vec::with_capacity(n);
    for (i, p) in pos.iter().enumerate() {
        if !finite[i] {
            weld.push(u32::MAX);
            continue;
        }
        let key = [(p.x / q).round() as i64, (p.y / q).round() as i64, (p.z / q).round() as i64];
        let next = welds.len() as u32;
        let id = *welds.entry(key).or_insert(next);
        if id == next {
            wpos.push(*p);
        }
        weld.push(id);
    }
    let nw = wpos.len();

    // Which vertices belong to separate analytic components.
    let mut in_analytic = vec![false; n];
    for p in &mesh.parts {
        let (a, b) = (p.first_vertex as usize, (p.first_vertex as usize).saturating_add(p.vertex_count as usize).min(n));
        if a < b {
            in_analytic[a..b].iter_mut().for_each(|x| *x = true);
        }
    }

    // Faces.
    let mut faces: Vec<Face> = Vec::with_capacity(mesh.indices.len() / 3);
    let mut used = vec![false; n];
    for t in mesh.indices.chunks_exact(3) {
        if t.iter().any(|&i| i as usize >= n || !finite[i as usize]) {
            continue;
        }
        let c = [pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]];
        let cr = (c[1] - c[0]).cross(c[2] - c[0]);
        let area = 0.5 * cr.length();
        let normal = if area > MIN_AREA { cr / (2.0 * area) } else { DVec3::ZERO };
        for &i in t {
            used[i as usize] = true;
        }
        faces.push(Face { w: [weld[t[0] as usize], weld[t[1] as usize], weld[t[2] as usize]], c, n: normal, area, part: vpart[t[0] as usize] });
    }
    let solid: Vec<usize> = (0..faces.len()).filter(|&f| faces[f].area > MIN_AREA).collect();

    let mut acc = vec![Acc::default(); np];
    let mut verts = vec![0u32; np];
    let mut analytic_verts = vec![0u32; np];
    for v in 0..n {
        if used[v] {
            verts[vpart[v] as usize] += 1;
            if in_analytic[v] {
                analytic_verts[vpart[v] as usize] += 1;
            }
        }
    }
    let mut wpart = vec![0u16; nw];
    for v in (0..n).rev() {
        if finite[v] {
            wpart[weld[v] as usize] = vpart[v];
        }
    }

    for f in &faces {
        let a = &mut acc[f.part as usize];
        a.faces += 1;
        a.area += f.area;
        a.vol6 += f.c[0].dot(f.c[1].cross(f.c[2]));
        let l2: f64 = (0..3).map(|i| (f.c[(i + 1) % 3] - f.c[i]).length_squared()).sum();
        let quality = if l2 > 0.0 { 4.0 * 3.0f64.sqrt() * f.area / l2 } else { 0.0 };
        if f.area <= MIN_AREA || quality < SLIVER_QUALITY {
            a.sliver += 1;
        }
    }

    // Edges, dihedral angles and seams.
    let mut edges: Vec<(u32, u32, u32)> = Vec::with_capacity(solid.len() * 3);
    let mut angle_sum = vec![0.0f64; nw];
    for &fi in &solid {
        let f = &faces[fi];
        for i in 0..3 {
            let (a, b) = (f.w[i], f.w[(i + 1) % 3]);
            if a != b {
                edges.push((a.min(b), a.max(b), fi as u32));
            }
            let (u, v) = ((f.c[(i + 1) % 3] - f.c[i]).normalize_or_zero(), (f.c[(i + 2) % 3] - f.c[i]).normalize_or_zero());
            angle_sum[f.w[i] as usize] += u.dot(v).clamp(-1.0, 1.0).acos();
        }
    }
    edges.sort_unstable();
    let mut boundary = vec![false; nw];
    let mut seam_acc: BTreeMap<(u16, u16), SeamAcc> = BTreeMap::new();
    let mut total_edges = 0u64;
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == edges[i].0 && edges[j].1 == edges[i].1 {
            j += 1;
        }
        total_edges += 1;
        let (a, b) = (edges[i].0, edges[i].1);
        if j - i != 2 {
            boundary[a as usize] = true;
            boundary[b as usize] = true;
            let mut last = u16::MAX;
            for e in &edges[i..j] {
                let p = faces[e.2 as usize].part;
                if p != last {
                    acc[p as usize].edges += 1;
                    last = p;
                }
            }
        } else {
            let (f1, f2) = (&faces[edges[i].2 as usize], &faces[edges[i + 1].2 as usize]);
            let len = (wpos[a as usize] - wpos[b as usize]).length();
            let angle = f1.n.dot(f2.n).clamp(-1.0, 1.0).acos().to_degrees();
            if f1.part == f2.part {
                let ac = &mut acc[f1.part as usize];
                ac.edges += 1;
                ac.dsum += angle;
                ac.dcount += 1;
                ac.dmax = ac.dmax.max(angle);
                ac.edge_len += len;
                if angle > SHARP_DEGREES {
                    ac.sharp_len += len;
                }
            } else {
                acc[f1.part as usize].edges += 1;
                acc[f2.part as usize].edges += 1;
                let s = seam_acc.entry((f1.part.min(f2.part), f1.part.max(f2.part))).or_default();
                s.edges += 1;
                s.length += len;
                s.weighted += angle * len;
                s.max = s.max.max(angle);
            }
        }
        i = j;
    }

    // Curvature: angle defect of interior vertices.
    for w in 0..nw {
        if boundary[w] || angle_sum[w] <= 0.0 {
            continue;
        }
        let defect = 360.0 - angle_sum[w].to_degrees();
        let a = &mut acc[wpart[w] as usize];
        a.interior += 1;
        a.defect_sum += defect.abs();
        if defect < 0.0 {
            a.saddle += 1;
        }
        let bin = CURVATURE_BINS.iter().position(|&b| defect.abs() < b).unwrap_or(CURVATURE_BINS.len());
        a.hist[bin] += 1;
    }

    // Shape: centroid, principal axes, extents, roundness.
    let mut sum_a = vec![0.0f64; np];
    let mut sum_ac = vec![DVec3::ZERO; np];
    for f in &faces {
        let cf = (f.c[0] + f.c[1] + f.c[2]) / 3.0;
        sum_a[f.part as usize] += f.area;
        sum_ac[f.part as usize] += cf * f.area;
    }
    let mut vsum = vec![DVec3::ZERO; np];
    for v in 0..n {
        if used[v] {
            vsum[vpart[v] as usize] += pos[v];
        }
    }
    let centroid: Vec<DVec3> = (0..np)
        .map(|p| {
            if sum_a[p] > 0.0 {
                sum_ac[p] / sum_a[p]
            } else if verts[p] > 0 {
                vsum[p] / f64::from(verts[p])
            } else {
                DVec3::ZERO
            }
        })
        .collect();
    let mut cov = vec![[[0.0f64; 3]; 3]; np];
    for f in &faces {
        let p = f.part as usize;
        let d = (f.c[0] + f.c[1] + f.c[2]) / 3.0 - centroid[p];
        let d = d.to_array();
        for r in 0..3 {
            for c in 0..3 {
                cov[p][r][c] += f.area * d[r] * d[c];
            }
        }
    }
    let eig: Vec<[DVec3; 3]> = cov.iter().map(|m| eigen3(*m).1).collect();
    let mut bmin = vec![DVec3::splat(f64::INFINITY); np];
    let mut bmax = vec![DVec3::splat(f64::NEG_INFINITY); np];
    let mut pmin = vec![[f64::INFINITY; 3]; np];
    let mut pmax = vec![[f64::NEG_INFINITY; 3]; np];
    let (mut dsum, mut dsq) = (vec![0.0f64; np], vec![0.0f64; np]);
    for v in 0..n {
        if !used[v] {
            continue;
        }
        let p = vpart[v] as usize;
        bmin[p] = bmin[p].min(pos[v]);
        bmax[p] = bmax[p].max(pos[v]);
        let rel = pos[v] - centroid[p];
        for a in 0..3 {
            let t = rel.dot(eig[p][a]);
            pmin[p][a] = pmin[p][a].min(t);
            pmax[p][a] = pmax[p][a].max(t);
        }
        let d = rel.length();
        dsum[p] += d;
        dsq[p] += d * d;
    }
    let (mut rs, mut rsq) = (vec![0.0f64; np], vec![0.0f64; np]);
    for f in &faces {
        let p = f.part as usize;
        let rel = (f.c[0] + f.c[1] + f.c[2]) / 3.0 - centroid[p];
        let along = eig[p][0] * rel.dot(eig[p][0]);
        let r = (rel - along).length();
        rs[p] += f.area * r;
        rsq[p] += f.area * r * r;
    }

    // Thickness.
    let thickness: Vec<Thickness> = (0..np).map(|p| thickness_of(&faces, p as u16, &acc[p], opts, pmax[p][0] - pmin[p][0])).collect();

    // Crossing faces.
    let mut internal = vec![0u32; np];
    let mut external = vec![0u32; np];
    let mut pair_counts: BTreeMap<(u16, u16), u32> = BTreeMap::new();
    let mut tested = 0u64;
    let mut truncated = false;
    {
        let grid = TriGrid::new(solid.iter().map(|&f| faces[f].c).collect());
        grid.for_each_pair(|a, b| {
            let (fa, fb) = (&faces[solid[a as usize]], &faces[solid[b as usize]]);
            if fa.w.iter().any(|w| fb.w.contains(w)) {
                return true;
            }
            if tested >= opts.intersection_budget as u64 {
                truncated = true;
                return false;
            }
            tested += 1;
            if triangles_cross(&fa.c, &fb.c) {
                let (pa, pb) = (fa.part, fb.part);
                *pair_counts.entry((pa.min(pb), pa.max(pb))).or_default() += 1;
                if pa == pb {
                    internal[pa as usize] += 1;
                } else {
                    external[pa as usize] += 1;
                    external[pb as usize] += 1;
                }
            }
            true
        });
    }

    // Components.
    let mut keys: Vec<(u16, u32)> = faces.iter().flat_map(|f| f.w.iter().map(move |&w| (f.part, w))).collect();
    keys.sort_unstable();
    keys.dedup();
    let key_index = |k: (u16, u32)| keys.binary_search(&k).unwrap_or(0) as u32;
    let mut uf = UnionFind((0..keys.len() as u32).collect());
    for f in &faces {
        let k0 = key_index((f.part, f.w[0]));
        uf.union(k0, key_index((f.part, f.w[1])));
        uf.union(k0, key_index((f.part, f.w[2])));
    }
    let mut components = vec![0u32; np];
    for (i, k) in keys.iter().enumerate() {
        if uf.find(i as u32) == i as u32 {
            components[k.0 as usize] += 1;
        }
    }

    // Assemble the parts.
    let total_area: f64 = acc.iter().map(|a| a.area).sum();
    let edge_density = if total_area > 0.0 { total_edges as f64 / total_area } else { 0.0 };
    let mut parts = Vec::with_capacity(np);
    for p in 0..np {
        let a = &acc[p];
        let extents = [pmax[p][0] - pmin[p][0], pmax[p][1] - pmin[p][1], pmax[p][2] - pmin[p][2]].map(|e| if e.is_finite() { e.max(0.0) } else { 0.0 });
        let vcount = f64::from(verts[p]).max(1.0);
        let dmean = dsum[p] / vcount;
        let radial_cv = if dmean > 1.0e-12 { ((dsq[p] / vcount - dmean * dmean).max(0.0)).sqrt() / dmean } else { 0.0 };
        let rmean = if a.area > 0.0 { rs[p] / a.area } else { 0.0 };
        let axial_cv = if rmean > 1.0e-12 { ((rsq[p] / a.area - rmean * rmean).max(0.0)).sqrt() / rmean } else { 0.0 };
        let th = &thickness[p];
        let typical = if th.samples >= 8 { f64::from(th.median) } else { extents[2] };
        let interior = f64::from(a.interior).max(1.0);
        let density = if a.area > 0.0 { f64::from(a.edges) / a.area } else { 0.0 };
        let flat = if extents[0] > 1.0e-12 { extents[2] / extents[0] } else { 0.0 };
        let (mn, mx) = if verts[p] > 0 { (bmin[p], bmax[p]) } else { (DVec3::ZERO, DVec3::ZERO) };
        parts.push(PartGeometry {
            id: names[p].clone(),
            analytic: verts[p] > 0 && analytic_verts[p] * 2 > verts[p],
            vertices: verts[p],
            faces: a.faces,
            area: a.area as f32,
            volume: (a.vol6.abs() / 6.0) as f32,
            bounds_min: f3(mn),
            bounds_max: f3(mx),
            centroid: f3(centroid[p]),
            axes: [f3(eig[p][0]), f3(eig[p][1]), f3(eig[p][2])],
            extents: extents.map(|e| e as f32),
            flatness: flat as f32,
            radial_cv: radial_cv as f32,
            roundness: (1.0 - radial_cv).clamp(0.0, 1.0) as f32,
            axial_radius_cv: axial_cv as f32,
            elongation: (extents[0] / (0.5 * (extents[1] + extents[2])).max(1.0e-12)) as f32,
            thickness: th.clone(),
            thickness_ratio: if extents[0] > 1.0e-12 { (typical / extents[0]) as f32 } else { 0.0 },
            mean_dihedral_deg: if a.dcount > 0 { (a.dsum / f64::from(a.dcount)) as f32 } else { 0.0 },
            max_dihedral_deg: a.dmax as f32,
            sharp_edge_length: a.sharp_len as f32,
            sharp_edge_per_area: if a.area > 0.0 { (a.sharp_len / a.area) as f32 } else { 0.0 },
            sharp_edge_share: if a.edge_len > 0.0 { (a.sharp_len / a.edge_len) as f32 } else { 0.0 },
            curvature_hist: a.hist.map(|h| (f64::from(h) / interior) as f32),
            mean_abs_defect_deg: (a.defect_sum / interior) as f32,
            saddle_share: (f64::from(a.saddle) / interior) as f32,
            sliver_faces: a.sliver,
            components: components[p],
            internal_intersections: internal[p],
            external_intersections: external[p],
            edges: a.edges,
            detail_density: density as f32,
            detail_relative: if edge_density > 0.0 { (density / edge_density) as f32 } else { 0.0 },
        });
    }

    let interior_mean = |p: u16| {
        let a = &acc[p as usize];
        if a.dcount > 0 {
            a.dsum / f64::from(a.dcount)
        } else {
            0.0
        }
    };
    let seams = seam_acc
        .iter()
        .map(|(&(a, b), s)| SeamMeasure {
            a: names[a as usize].clone(),
            b: names[b as usize].clone(),
            edges: s.edges,
            length: s.length as f32,
            mean_angle_deg: if s.length > 0.0 { (s.weighted / s.length) as f32 } else { 0.0 },
            max_angle_deg: s.max as f32,
            interior_mean_deg: (0.5 * (interior_mean(a) + interior_mean(b))) as f32,
            analytic: parts[a as usize].analytic || parts[b as usize].analytic,
        })
        .collect();
    let intersections =
        pair_counts.iter().map(|(&(a, b), &pairs)| Intersection { a: names[a as usize].clone(), b: names[b as usize].clone(), pairs }).collect();

    let attachments = opts
        .attachments
        .iter()
        .filter_map(|(child, parent)| {
            let c = names.iter().position(|n| n == child)?;
            let p = names.iter().position(|n| n == parent)?;
            attachment_of(&faces, &solid, &pos, &used, &vpart, c as u16, p as u16, diag, opts.attachment_samples).map(|(gap, penetration, inside, samples)| {
                Attachment {
                    child: child.clone(),
                    parent: parent.clone(),
                    gap: gap as f32,
                    penetration: penetration as f32,
                    inside_share: inside as f32,
                    samples,
                }
            })
        })
        .collect();

    MeshAnalysis {
        diagonal: diag as f32,
        bounds_min: f3(lo),
        bounds_max: f3(hi),
        total_area: total_area as f32,
        edge_density: edge_density as f32,
        parts,
        seams,
        intersections,
        attachments,
        pairs_tested: tested,
        truncated,
    }
}

/// Wall thickness of part `p`: rays along the inward normal from a fixed low-discrepancy set of
/// points on the part, against the part's own faces.
fn thickness_of(faces: &[Face], p: u16, acc: &Acc, opts: &AnalysisOptions, length: f64) -> Thickness {
    let own: Vec<usize> = (0..faces.len()).filter(|&f| faces[f].part == p && faces[f].area > MIN_AREA).collect();
    if own.len() < 4 || opts.thickness_samples == 0 || acc.area <= 0.0 {
        return Thickness::default();
    }
    let grid = TriGrid::new(own.iter().map(|&f| faces[f].c).collect());
    let mut cumulative = Vec::with_capacity(own.len());
    let mut total = 0.0;
    for &f in &own {
        total += faces[f].area;
        cumulative.push(total);
    }
    let count = opts.thickness_samples.min(own.len() * 2);
    let max_t = length.max(1.0e-9) * 1.05;
    let mut values: Vec<f64> = Vec::new();
    for k in 0..count {
        let kf = (k + 1) as f64;
        let target = (kf * 0.618_033_988_749_894_9).fract() * total;
        let li = cumulative.partition_point(|&c| c < target).min(own.len() - 1);
        let f = &faces[own[li]];
        let (mut u, mut v) = ((kf * 0.754_877_666_246_692_8).fract(), (kf * 0.569_840_290_998_053_2).fract());
        if u + v > 1.0 {
            (u, v) = (1.0 - u, 1.0 - v);
        }
        let point = f.c[0] + (f.c[1] - f.c[0]) * u + (f.c[2] - f.c[0]) * v;
        let dir = -f.n;
        let origin = point + dir * (max_t * 1.0e-6);
        let hit = grid.ray(origin, dir, max_t, |t| t as usize != li && faces[own[t as usize]].n.dot(dir) > 0.1);
        if let Some((t, _)) = hit {
            values.push(t + max_t * 1.0e-6);
        }
    }
    if values.is_empty() {
        return Thickness::default();
    }
    values.sort_by(f64::total_cmp);
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let var = values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / values.len() as f64;
    Thickness {
        samples: values.len() as u32,
        min: values[0] as f32,
        mean: mean as f32,
        p10: percentile(&values, 0.1) as f32,
        median: percentile(&values, 0.5) as f32,
        p90: percentile(&values, 0.9) as f32,
        max: values[values.len() - 1] as f32,
        cv: if mean > 0.0 { (var.sqrt() / mean) as f32 } else { 0.0 },
        spread: {
            let median = percentile(&values, 0.5);
            if median > 0.0 {
                ((percentile(&values, 0.75) - percentile(&values, 0.25)) / median) as f32
            } else {
                0.0
            }
        },
    }
}

/// Gap, penetration depth and inside share of the vertices of part `c` against the faces of part
/// `p`, from the signed distance to the nearest parent face (negative below the parent's outward
/// normal). `None` when either part has no faces or vertices.
#[allow(clippy::too_many_arguments)]
fn attachment_of(
    faces: &[Face],
    solid: &[usize],
    pos: &[DVec3],
    used: &[bool],
    vpart: &[u16],
    c: u16,
    p: u16,
    diag: f64,
    samples: usize,
) -> Option<(f64, f64, f64, u32)> {
    let parent: Vec<usize> = solid.iter().copied().filter(|&f| faces[f].part == p).collect();
    let child: Vec<usize> = (0..pos.len()).filter(|&v| used[v] && vpart[v] == c).collect();
    if parent.is_empty() || child.is_empty() {
        return None;
    }
    let grid = TriGrid::new(parent.iter().map(|&f| faces[f].c).collect());
    let stride = (child.len() / samples.max(1)).max(1);
    let (mut min_signed, mut inside, mut count) = (f64::INFINITY, 0u32, 0u32);
    for &v in child.iter().step_by(stride) {
        let Some((dist, t, q)) = grid.nearest(pos[v], diag.max(1.0e-6) * 2.0) else { continue };
        let signed = if dist < 1.0e-12 { 0.0 } else { dist.copysign((pos[v] - q).dot(faces[parent[t as usize]].n)) };
        count += 1;
        if signed < -1.0e-9 {
            inside += 1;
        }
        min_signed = min_signed.min(signed);
    }
    if count == 0 {
        return None;
    }
    let (gap, penetration) = if min_signed >= 0.0 { (min_signed, 0.0) } else { (0.0, -min_signed) };
    Some((gap, penetration, f64::from(inside) / f64::from(count), count))
}
