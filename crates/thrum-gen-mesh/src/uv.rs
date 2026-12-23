//! UV atlas and tangents.
//!
//! Each anatomy node gets one cylindrical chart: `u` is the angle about the
//! node's spine (scaled by the node's mean radius), `v` the arc length. The
//! seam (angle ±π) starts on the node's least visible side at the root and is
//! parallel-transported along the spine, so it never jumps. Triangles that a
//! cylindrical map would distort, fold or wrap (end caps, poles, steep
//! junction fillets, very thin tips) go to small planar charts grown with a
//! normal-cone limit and projected along the cone axis, which keeps every UV
//! triangle non-degenerate and counter-clockwise. Vertices are split wherever
//! a triangle crosses the seam or two charts meet. Every analytic part brings
//! its own chart. Charts are packed with a deterministic shelf packer into the
//! unit square with a gutter around each.

use crate::field::{any_perpendicular, MeshField};
use glam::{DVec3, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use thrum_gen_core::{OntogenError, Result};

/// Gutter around each chart, in UV units: 8 texels of a 1024 texture, so
/// neighbouring charts are at least 16 texels apart. The texture baker dilates
/// by at least 4 texels, which this leaves room for down to 512 px.
pub const UV_GUTTER: f32 = 8.0 / 1024.0;

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    /// Angle about the node's spine × arc length.
    Cylindrical,
    /// Planar projection of a patch whose normals lie within a cone.
    Planar,
    /// The chart of an analytic part (its patches laid out side by side).
    Part,
    /// The fixed layout of the head cage (one disc for the whole head).
    Cage,
}

/// A chart laid out by its producer (a part, the head cage): metric UVs per vertex.
pub(crate) struct ExtraChart<'a> {
    pub node: usize,
    pub kind: ChartKind,
    pub uvs: &'a [[f64; 2]],
    pub tris: usize,
}

/// One chart of the atlas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UvChart {
    /// Anatomy node index the chart belongs to.
    pub node: u16,
    pub kind: ChartKind,
    /// Occupied UV rectangle `[u0, v0, u1, v1]` (the gutter lies outside it).
    pub rect: [f32; 4],
    pub triangles: u32,
}

pub(crate) struct Atlas {
    /// Source (unsplit) vertex of each output vertex.
    pub source: Vec<u32>,
    pub uvs: Vec<[f32; 2]>,
    pub triangles: Vec<[u32; 3]>,
    pub vertex_chart: Vec<u32>,
    pub charts: Vec<UvChart>,
    /// Final UVs of every part's vertices, in part order.
    pub extra_uvs: Vec<Vec<[f32; 2]>>,
    /// Chart index of every part.
    pub extra_charts: Vec<u32>,
}

struct ChartBuild {
    node: usize,
    kind: ChartKind,
    min: [f64; 2],
    max: [f64; 2],
    rotate: bool,
    tris: u32,
}

fn cross2(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
}

/// Majority region of a triangle's vertices; ties go to the lowest index.
fn majority(r: [u16; 3]) -> u16 {
    if r[0] == r[1] || r[0] == r[2] {
        r[0]
    } else if r[1] == r[2] {
        r[1]
    } else {
        r[0].min(r[1]).min(r[2])
    }
}

/// Shelf packing in a fixed order. Returns the footprint origin of each chart.
fn pack(sizes: &[[f64; 2]], order: &[usize], scale: f64, gutter: f64) -> Option<Vec<[f64; 2]>> {
    let mut origins = vec![[0.0f64; 2]; sizes.len()];
    let (mut x, mut y, mut row) = (0.0f64, 0.0f64, 0.0f64);
    for &c in order {
        let fw = sizes[c][0] * scale + 2.0 * gutter;
        let fh = sizes[c][1] * scale + 2.0 * gutter;
        if fw > 1.0 || fh > 1.0 {
            return None;
        }
        if x + fw > 1.0 {
            y += row;
            x = 0.0;
            row = 0.0;
        }
        origins[c] = [x, y];
        x += fw;
        row = row.max(fh);
    }
    if y + row > 1.0 {
        return None;
    }
    Some(origins)
}

pub(crate) fn build_atlas(field: &MeshField, pos: &[Vec3], tris: &[[u32; 3]], regions: &[u16], extra: &[ExtraChart]) -> Result<Atlas> {
    let nt = tris.len();
    let nodes = field.node_count();
    let tri_node: Vec<usize> = tris.iter().map(|t| majority([regions[t[0] as usize], regions[t[1] as usize], regions[t[2] as usize]]) as usize).collect();
    let normals: Vec<DVec3> = tris
        .iter()
        .map(|t| {
            let (a, b, c) = (pos[t[0] as usize].as_dvec3(), pos[t[1] as usize].as_dvec3(), pos[t[2] as usize].as_dvec3());
            (b - a).cross(c - a)
        })
        .collect();

    // Cylindrical coordinates per triangle corner (metric u, v and seam wrap flag).
    let mut cyl: Vec<Option<[[f64; 3]; 3]>> = vec![None; nt];
    for (t, tri) in tris.iter().enumerate() {
        let Some(Some(node)) = field.nodes.get(tri_node[t]) else { continue };
        let area = normals[t].length() * 0.5;
        if !(area > 0.0) {
            continue;
        }
        let r = node.mean_radius.max(1.0e-4) as f64;
        let mut c = [[0.0f64; 3]; 3];
        let mut ok = true;
        for k in 0..3 {
            let cc = node.cylinder(pos[tri[k] as usize]);
            if cc.beyond_end || !(cc.rho > 0.3 * cc.r_local) {
                ok = false;
                break;
            }
            c[k] = [cc.phi as f64, cc.s as f64, 0.0];
        }
        if !ok {
            continue;
        }
        let pmin = c.iter().map(|x| x[0]).fold(f64::INFINITY, f64::min);
        let pmax = c.iter().map(|x| x[0]).fold(f64::NEG_INFINITY, f64::max);
        if pmax - pmin > std::f64::consts::PI {
            for x in c.iter_mut() {
                if x[0] < 0.0 {
                    x[0] += 2.0 * std::f64::consts::PI;
                    x[2] = 1.0;
                }
            }
        }
        let pmin = c.iter().map(|x| x[0]).fold(f64::INFINITY, f64::min);
        let pmax = c.iter().map(|x| x[0]).fold(f64::NEG_INFINITY, f64::max);
        if pmax - pmin > 1.2 {
            continue;
        }
        for x in c.iter_mut() {
            x[0] *= r;
        }
        let uv_area = 0.5 * cross2([c[0][0], c[0][1]], [c[1][0], c[1][1]], [c[2][0], c[2][1]]);
        let ratio = uv_area / area;
        if (0.2..=5.0).contains(&ratio) {
            cyl[t] = Some(c);
        }
    }

    // Triangle adjacency across manifold edges.
    let mut edges: Vec<(u32, u32, u32)> = Vec::with_capacity(nt * 3);
    for (t, tri) in tris.iter().enumerate() {
        for e in 0..3 {
            let (a, b) = (tri[e], tri[(e + 1) % 3]);
            edges.push((a.min(b), a.max(b), t as u32));
        }
    }
    edges.sort_unstable();
    let mut adj = vec![[NONE; 3]; nt];
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == edges[i].0 && edges[j].1 == edges[i].1 {
            j += 1;
        }
        if j - i == 2 {
            let (t1, t2) = (edges[i].2 as usize, edges[i + 1].2 as usize);
            for (ta, tb) in [(t1, t2), (t2, t1)] {
                if let Some(slot) = adj[ta].iter_mut().find(|s| **s == NONE) {
                    *slot = tb as u32;
                }
            }
        }
        i = j;
    }

    // Charts: per node, the cylindrical chart, then planar patches in seed order.
    let mut node_tris: Vec<Vec<u32>> = vec![Vec::new(); nodes];
    for (t, &n) in tri_node.iter().enumerate() {
        if n < nodes {
            node_tris[n].push(t as u32);
        }
    }
    let mut charts: Vec<ChartBuild> = Vec::new();
    let mut tri_chart = vec![NONE; nt];
    let mut patch_basis: Vec<Option<(DVec3, DVec3)>> = Vec::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    for n in 0..nodes {
        if node_tris[n].iter().any(|&t| cyl[t as usize].is_some()) {
            let id = charts.len() as u32;
            charts.push(ChartBuild { node: n, kind: ChartKind::Cylindrical, min: [f64::INFINITY; 2], max: [f64::NEG_INFINITY; 2], rotate: false, tris: 0 });
            patch_basis.push(None);
            for &t in &node_tris[n] {
                if cyl[t as usize].is_some() {
                    tri_chart[t as usize] = id;
                }
            }
        }
        for &seed in &node_tris[n] {
            if tri_chart[seed as usize] != NONE {
                continue;
            }
            let ns = normals[seed as usize].normalize_or_zero();
            let ns = if ns == DVec3::ZERO { DVec3::Z } else { ns };
            let id = charts.len() as u32;
            charts.push(ChartBuild { node: n, kind: ChartKind::Planar, min: [f64::INFINITY; 2], max: [f64::NEG_INFINITY; 2], rotate: false, tris: 0 });
            let p = any_perpendicular(ns.as_vec3()).as_dvec3();
            let p = (p - ns * p.dot(ns)).normalize_or_zero();
            let q = ns.cross(p);
            patch_basis.push(Some((p, q)));
            tri_chart[seed as usize] = id;
            queue.clear();
            queue.push_back(seed);
            while let Some(t) = queue.pop_front() {
                for &nb in &adj[t as usize] {
                    if nb == NONE {
                        continue;
                    }
                    let nbu = nb as usize;
                    if tri_chart[nbu] != NONE || tri_node[nbu] != n || cyl[nbu].is_some() {
                        continue;
                    }
                    if normals[nbu].normalize_or_zero().dot(ns) > 0.5 {
                        tri_chart[nbu] = id;
                        queue.push_back(nb);
                    }
                }
            }
        }
    }
    // One chart per part, after the surface charts.
    let surface_charts = charts.len();
    for part in extra {
        let mut ch = ChartBuild { node: part.node, kind: part.kind, min: [f64::INFINITY; 2], max: [f64::NEG_INFINITY; 2], rotate: false, tris: 0 };
        for uv in part.uvs {
            for a in 0..2 {
                ch.min[a] = ch.min[a].min(uv[a]);
                ch.max[a] = ch.max[a].max(uv[a]);
            }
        }
        if !(ch.min[0].is_finite() && ch.max[0].is_finite()) {
            ch.min = [0.0; 2];
            ch.max = [0.0; 2];
        }
        ch.tris = part.tris as u32;
        charts.push(ch);
        patch_basis.push(None);
    }
    if tri_chart.contains(&NONE) {
        return Err(OntogenError::new("mesh.uv_assignment", "a triangle was left without a UV chart")
            .hint("the triangle's dominant region is not a valid anatomy node"));
    }

    // Metric UV of every corner.
    let mut corner_uv: Vec<[[f64; 2]; 3]> = vec![[[0.0; 2]; 3]; nt];
    let mut corner_wrap: Vec<[u8; 3]> = vec![[0; 3]; nt];
    for t in 0..nt {
        let c = tri_chart[t] as usize;
        match (&cyl[t], patch_basis[c]) {
            (Some(cc), None) => {
                for k in 0..3 {
                    corner_uv[t][k] = [cc[k][0], cc[k][1]];
                    corner_wrap[t][k] = cc[k][2] as u8;
                }
            }
            (_, Some((p, q))) => {
                for k in 0..3 {
                    let x = pos[tris[t][k] as usize].as_dvec3();
                    corner_uv[t][k] = [x.dot(p), x.dot(q)];
                }
            }
            (None, None) => {}
        }
        let ch = &mut charts[c];
        ch.tris += 1;
        for k in 0..3 {
            for a in 0..2 {
                ch.min[a] = ch.min[a].min(corner_uv[t][k][a]);
                ch.max[a] = ch.max[a].max(corner_uv[t][k][a]);
            }
        }
    }

    // Lay charts flat (wider than tall) and pack them.
    let mut sizes: Vec<[f64; 2]> = Vec::with_capacity(charts.len());
    for ch in charts.iter_mut() {
        let w = (ch.max[0] - ch.min[0]).max(0.0);
        let h = (ch.max[1] - ch.min[1]).max(0.0);
        ch.rotate = h > w;
        sizes.push(if ch.rotate { [h, w] } else { [w, h] });
    }
    let mut order: Vec<usize> = (0..charts.len()).collect();
    order.sort_by(|&a, &b| sizes[b][1].total_cmp(&sizes[a][1]).then(a.cmp(&b)));
    let gutter = UV_GUTTER as f64;
    let largest = sizes.iter().map(|s| s[0].max(s[1])).fold(0.0f64, f64::max).max(1.0e-9);
    let mut lo = 0.0f64;
    let mut hi = 1.0 / largest;
    let mut best: Option<(f64, Vec<[f64; 2]>)> = None;
    if let Some(o) = pack(&sizes, &order, hi, gutter) {
        best = Some((hi, o));
    } else {
        for _ in 0..48 {
            let mid = 0.5 * (lo + hi);
            match pack(&sizes, &order, mid, gutter) {
                Some(o) => {
                    lo = mid;
                    best = Some((mid, o));
                }
                None => hi = mid,
            }
        }
    }
    let Some((scale, origins)) = best else {
        return Err(OntogenError::new("mesh.uv_atlas", format!("{} UV charts do not fit the atlas", charts.len()))
            .hint("the surface is fragmented into too many charts; check the anatomy graph for degenerate nodes"));
    };

    // Final per-chart transform.
    let to_uv = |c: usize, m: [f64; 2]| -> [f32; 2] {
        let ch = &charts[c];
        let (u, v, umin, vmin) = if ch.rotate { (-m[1], m[0], -ch.max[1], ch.min[0]) } else { (m[0], m[1], ch.min[0], ch.min[1]) };
        let o = origins[c];
        let x = o[0] + gutter + (u - umin) * scale;
        let y = o[1] + gutter + (v - vmin) * scale;
        [x.clamp(0.0, 1.0) as f32, y.clamp(0.0, 1.0) as f32]
    };

    let mut map: BTreeMap<(u32, u32, u8), u32> = BTreeMap::new();
    let mut source = Vec::new();
    let mut uvs = Vec::new();
    let mut vertex_chart = Vec::new();
    let mut out_tris = Vec::with_capacity(nt);
    for t in 0..nt {
        let c = tri_chart[t];
        let mut nt3 = [0u32; 3];
        for k in 0..3 {
            let v = tris[t][k];
            let key = (v, c, corner_wrap[t][k]);
            let idx = match map.get(&key) {
                Some(&i) => i,
                None => {
                    let i = source.len() as u32;
                    source.push(v);
                    uvs.push(to_uv(c as usize, corner_uv[t][k]));
                    vertex_chart.push(c);
                    map.insert(key, i);
                    i
                }
            };
            nt3[k] = idx;
        }
        out_tris.push(nt3);
    }
    let extra_uvs: Vec<Vec<[f32; 2]>> = extra.iter().enumerate().map(|(k, part)| part.uvs.iter().map(|m| to_uv(surface_charts + k, *m)).collect()).collect();
    let extra_charts: Vec<u32> = (0..extra.len()).map(|k| (surface_charts + k) as u32).collect();
    let out_charts = charts
        .iter()
        .enumerate()
        .map(|(c, ch)| {
            let o = origins[c];
            let s = sizes[c];
            UvChart {
                node: ch.node as u16,
                kind: ch.kind,
                rect: [(o[0] + gutter) as f32, (o[1] + gutter) as f32, (o[0] + gutter + s[0] * scale) as f32, (o[1] + gutter + s[1] * scale) as f32],
                triangles: ch.tris,
            }
        })
        .collect();
    Ok(Atlas { source, uvs, triangles: out_tris, vertex_chart, charts: out_charts, extra_uvs, extra_charts })
}

/// Per-vertex tangents from UV derivatives, accumulated over incident
/// triangles, orthonormalised against the normal; handedness in `w`.
pub(crate) fn tangents(pos: &[[f32; 3]], nrm: &[[f32; 3]], uvs: &[[f32; 2]], tris: &[[u32; 3]]) -> Vec<[f32; 4]> {
    let n = pos.len();
    let mut tan = vec![DVec3::ZERO; n];
    let mut bit = vec![DVec3::ZERO; n];
    let d3 = |a: [f32; 3]| DVec3::new(a[0] as f64, a[1] as f64, a[2] as f64);
    for t in tris {
        let (i0, i1, i2) = (t[0] as usize, t[1] as usize, t[2] as usize);
        let e1 = d3(pos[i1]) - d3(pos[i0]);
        let e2 = d3(pos[i2]) - d3(pos[i0]);
        let du1 = [(uvs[i1][0] - uvs[i0][0]) as f64, (uvs[i1][1] - uvs[i0][1]) as f64];
        let du2 = [(uvs[i2][0] - uvs[i0][0]) as f64, (uvs[i2][1] - uvs[i0][1]) as f64];
        let r = du1[0] * du2[1] - du2[0] * du1[1];
        if !(r.abs() > 1.0e-20) {
            continue;
        }
        let tv = (e1 * du2[1] - e2 * du1[1]) / r;
        let bv = (e2 * du1[0] - e1 * du2[0]) / r;
        if !(tv.is_finite() && bv.is_finite()) {
            continue;
        }
        // Weight by the corner angle, as MikkTSpace does.
        let corners = [(i0, i1, i2), (i1, i2, i0), (i2, i0, i1)];
        for (a, b, c) in corners {
            let u = (d3(pos[b]) - d3(pos[a])).normalize_or_zero();
            let v = (d3(pos[c]) - d3(pos[a])).normalize_or_zero();
            let w = u.dot(v).clamp(-1.0, 1.0).acos();
            tan[a] += tv.normalize_or_zero() * w;
            // glTF's bitangent points toward texture-up. UV (0,0) is the top-left corner, so that is
            // the direction of decreasing v: the negated dP/dv.
            bit[a] -= bv.normalize_or_zero() * w;
        }
    }
    (0..n)
        .map(|v| {
            let nv = d3(nrm[v]).normalize_or_zero();
            let nv = if nv == DVec3::ZERO { DVec3::Y } else { nv };
            let mut t = tan[v] - nv * nv.dot(tan[v]);
            if !(t.length() > 1.0e-12) {
                let axis = if nv.y.abs() < 0.9 { DVec3::Y } else { DVec3::X };
                t = nv.cross(axis);
            }
            let t = t.normalize();
            let w = if nv.cross(t).dot(bit[v]) < 0.0 { -1.0 } else { 1.0 };
            [t.x as f32, t.y as f32, t.z as f32, w]
        })
        .collect()
}
