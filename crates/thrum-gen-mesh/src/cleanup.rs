//! Surface cleanup and fairing: short-edge collapse and edge flips that keep
//! the mesh a closed 2-manifold, projection onto the isosurface, tangential
//! Taubin smoothing, degenerate-triangle removal, removal of inverted
//! components (a safety net behind the exterior flood fill), outward
//! orientation and position uniqueness.

use crate::field::MeshField;
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::Result;

#[derive(Clone, Debug, Default)]
pub(crate) struct CleanStats {
    pub collapsed_edges: u32,
    pub flipped_edges: u32,
    pub dropped_components: u32,
    /// Small outward-facing islands not connected to the body, removed (their volume is under
    /// [`ISLAND_CELLS`] grid cells), and the triangles they held.
    pub detached_pieces: u32,
    pub detached_triangles: u32,
    pub dropped_triangles: u32,
}

fn tri_normal(a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    (b - a).cross(c - a)
}

/// Vertex → incident triangles, as offsets and a flat list.
fn vertex_tris(nv: usize, tris: &[[u32; 3]], alive: &[bool]) -> (Vec<usize>, Vec<u32>) {
    let mut off = vec![0usize; nv + 1];
    for (t, tri) in tris.iter().enumerate() {
        if alive[t] {
            for &v in tri {
                off[v as usize + 1] += 1;
            }
        }
    }
    for i in 0..nv {
        off[i + 1] += off[i];
    }
    let mut fill = off.clone();
    let mut list = vec![0u32; off[nv]];
    for (t, tri) in tris.iter().enumerate() {
        if alive[t] {
            for &v in tri {
                list[fill[v as usize]] = t as u32;
                fill[v as usize] += 1;
            }
        }
    }
    (off, list)
}

fn neighbours(v: usize, around: &[u32], tris: &[[u32; 3]], out: &mut Vec<u32>) {
    out.clear();
    for &t in around {
        for &u in &tris[t as usize] {
            if u as usize != v {
                out.push(u);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
}

/// Collapse the candidate edges `(key, a, b)` in key order. A collapse is
/// applied only when the edge is shared by exactly two triangles and the link
/// condition holds (the two endpoints share exactly the two opposite
/// vertices), which keeps a closed manifold closed and manifold. When
/// `strict` is set it is also refused if any surviving triangle would flip
/// or become degenerate.
fn collapse_edges(pos: &mut [Vec3], tris: &mut [[u32; 3]], alive: &mut [bool], mut cands: Vec<(f32, u32, u32)>, strict: bool) -> u32 {
    cands.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    cands.dedup_by(|x, y| x.1 == y.1 && x.2 == y.2);
    let nv = pos.len();
    let (off, list) = vertex_tris(nv, tris, alive);
    let mut locked = vec![false; nv];
    let mut done = 0;
    let mut na = Vec::new();
    let mut nb = Vec::new();
    let min_cross = 4.0e-12;
    for &(_, a, b) in &cands {
        let (a, b) = (a as usize, b as usize);
        if a == b || locked[a] || locked[b] {
            continue;
        }
        let ta: Vec<u32> = list[off[a]..off[a + 1]].iter().copied().filter(|&t| alive[t as usize]).collect();
        let tb: Vec<u32> = list[off[b]..off[b + 1]].iter().copied().filter(|&t| alive[t as usize]).collect();
        let shared: Vec<u32> = ta.iter().copied().filter(|&t| tris[t as usize].contains(&(b as u32))).collect();
        if shared.len() != 2 {
            continue;
        }
        neighbours(a, &ta, tris, &mut na);
        neighbours(b, &tb, tris, &mut nb);
        if na.len() + nb.len() < 7 {
            continue;
        }
        let common: Vec<u32> = na.iter().copied().filter(|x| nb.binary_search(x).is_ok()).collect();
        let mut opp: Vec<u32> = shared.iter().filter_map(|&t| tris[t as usize].iter().copied().find(|&u| u as usize != a && u as usize != b)).collect();
        opp.sort_unstable();
        if common != opp {
            continue;
        }
        let m = (pos[a] + pos[b]) * 0.5;
        let mut ok = true;
        for &t in ta.iter().chain(tb.iter()) {
            if shared.contains(&t) {
                continue;
            }
            let tri = tris[t as usize];
            let p = |v: u32| if v as usize == a || v as usize == b { m } else { pos[v as usize] };
            let n_old = tri_normal(pos[tri[0] as usize], pos[tri[1] as usize], pos[tri[2] as usize]);
            let n_new = tri_normal(p(tri[0]), p(tri[1]), p(tri[2]));
            let ln = n_new.length();
            if !(ln > min_cross) {
                ok = false;
                break;
            }
            let lo = n_old.length();
            if lo > 1.0e-14 {
                let c = n_old.dot(n_new) / (lo * ln);
                if c < if strict { 0.2 } else { -0.2 } {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        for &t in &shared {
            alive[t as usize] = false;
        }
        for &t in &tb {
            if alive[t as usize] {
                for v in tris[t as usize].iter_mut() {
                    if *v as usize == b {
                        *v = a as u32;
                    }
                }
            }
        }
        pos[a] = m;
        locked[a] = true;
        locked[b] = true;
        for &u in na.iter().chain(nb.iter()) {
            locked[u as usize] = true;
        }
        done += 1;
    }
    done
}

fn short_edges(pos: &[Vec3], tris: &[[u32; 3]], alive: &[bool], limit: f32) -> Vec<(f32, u32, u32)> {
    let mut out = Vec::new();
    for (t, tri) in tris.iter().enumerate() {
        if !alive[t] {
            continue;
        }
        for e in 0..3 {
            let (a, b) = (tri[e], tri[(e + 1) % 3]);
            if a < b {
                let l = (pos[a as usize] - pos[b as usize]).length();
                if l < limit {
                    out.push((l, a, b));
                }
            }
        }
    }
    out
}

fn degenerate_edges(pos: &[Vec3], tris: &[[u32; 3]], alive: &[bool]) -> Vec<(f32, u32, u32)> {
    let mut out = Vec::new();
    for (t, tri) in tris.iter().enumerate() {
        if !alive[t] {
            continue;
        }
        let p = [pos[tri[0] as usize], pos[tri[1] as usize], pos[tri[2] as usize]];
        if tri_normal(p[0], p[1], p[2]).length() * 0.5 >= 1.0e-11 {
            continue;
        }
        let mut best = (f32::INFINITY, 0, 0);
        for e in 0..3 {
            let l = (p[e] - p[(e + 1) % 3]).length();
            if l < best.0 {
                let (a, b) = (tri[e], tri[(e + 1) % 3]);
                best = (l, a.min(b), a.max(b));
            }
        }
        out.push(best);
    }
    out
}

fn angle(at: Vec3, p: Vec3, q: Vec3) -> f32 {
    let u = (p - at).normalize_or_zero();
    let v = (q - at).normalize_or_zero();
    u.dot(v).clamp(-1.0, 1.0).acos()
}

/// Delaunay-style edge flips that never fold the surface or duplicate an edge.
fn flip_edges(pos: &[Vec3], tris: &mut [[u32; 3]], alive: &[bool]) -> u32 {
    let nv = pos.len();
    let (off, list) = vertex_tris(nv, tris, alive);
    let mut edges: Vec<(u32, u32, u32)> = Vec::new();
    for (t, tri) in tris.iter().enumerate() {
        if alive[t] {
            for e in 0..3 {
                let (a, b) = (tri[e], tri[(e + 1) % 3]);
                edges.push((a.min(b), a.max(b), t as u32));
            }
        }
    }
    edges.sort_unstable();
    let mut locked = vec![false; nv];
    let mut done = 0;
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == edges[i].0 && edges[j].1 == edges[i].1 {
            j += 1;
        }
        let group = i;
        i = j;
        if j - group != 2 {
            continue;
        }
        let (ea, eb) = (edges[group].0, edges[group].1);
        let (t1, t2) = (edges[group].2 as usize, edges[group + 1].2 as usize);
        let tri1 = tris[t1];
        let Some(e) = (0..3).find(|&e| {
            let (x, y) = (tri1[e], tri1[(e + 1) % 3]);
            x.min(y) == ea && x.max(y) == eb
        }) else {
            continue;
        };
        let (a, b, c) = (tri1[e], tri1[(e + 1) % 3], tri1[(e + 2) % 3]);
        let tri2 = tris[t2];
        let Some(e2) = (0..3).find(|&e| tri2[e] == b && tri2[(e + 1) % 3] == a) else { continue };
        let d = tri2[(e2 + 2) % 3];
        let (ua, ub, uc, ud) = (a as usize, b as usize, c as usize, d as usize);
        if c == d || locked[ua] || locked[ub] || locked[uc] || locked[ud] {
            continue;
        }
        if off[ua + 1] - off[ua] < 4 || off[ub + 1] - off[ub] < 4 {
            continue;
        }
        let cd_exists = list[off[uc]..off[uc + 1]].iter().any(|&t| alive[t as usize] && tris[t as usize].contains(&d));
        if cd_exists {
            continue;
        }
        let (pa, pb, pc, pd) = (pos[ua], pos[ub], pos[uc], pos[ud]);
        if angle(pc, pa, pb) + angle(pd, pa, pb) <= std::f32::consts::PI + 1.0e-3 {
            continue;
        }
        let n_old = tri_normal(pa, pb, pc).normalize_or_zero() + tri_normal(pb, pa, pd).normalize_or_zero();
        let n1 = tri_normal(pa, pd, pc);
        let n2 = tri_normal(pd, pb, pc);
        let (l1, l2) = (n1.length(), n2.length());
        if !(l1 > 4.0e-12 && l2 > 4.0e-12) {
            continue;
        }
        if n1.dot(n2) / (l1 * l2) < 0.5 || n1.dot(n_old) <= 0.0 || n2.dot(n_old) <= 0.0 {
            continue;
        }
        tris[t1] = [a, d, c];
        tris[t2] = [d, b, c];
        for v in [ua, ub, uc, ud] {
            locked[v] = true;
        }
        done += 1;
    }
    done
}

/// Drop dead triangles and unreferenced vertices, keeping order.
fn compact(pos: &mut Vec<Vec3>, tris: &mut Vec<[u32; 3]>, alive: &[bool]) {
    let kept: Vec<[u32; 3]> = tris.iter().zip(alive.iter()).filter(|(_, a)| **a).map(|(t, _)| *t).collect();
    let mut remap = vec![u32::MAX; pos.len()];
    let mut new_pos = Vec::with_capacity(pos.len());
    let mut new_tris = Vec::with_capacity(kept.len());
    for t in &kept {
        let mut nt = [0u32; 3];
        for (k, &v) in t.iter().enumerate() {
            if remap[v as usize] == u32::MAX {
                remap[v as usize] = new_pos.len() as u32;
                new_pos.push(pos[v as usize]);
            }
            nt[k] = remap[v as usize];
        }
        new_tris.push(nt);
    }
    *pos = new_pos;
    *tris = new_tris;
}

/// Newton steps along the field gradient towards the zero set.
pub(crate) fn project(field: &MeshField, mut p: Vec3, iterations: usize, own: &mut [f32]) -> Vec3 {
    let h = field.cell_size();
    let eps = 0.005 * h;
    let max_step = 0.5 * h;
    for _ in 0..iterations {
        let f = field.eval(p, own);
        if !f.is_finite() || f.abs() < 1.0e-6 {
            break;
        }
        let g = field.gradient(p, f, eps, own);
        let g2 = g.length_squared();
        if !(g2 > 1.0e-12) || !g2.is_finite() {
            break;
        }
        let mut step = g * (f / g2);
        let sl = step.length();
        if sl > max_step {
            step *= max_step / sl;
        }
        p -= step;
    }
    p
}

fn face_normals_per_vertex(pos: &[Vec3], tris: &[[u32; 3]]) -> Vec<Vec3> {
    let mut n = vec![Vec3::ZERO; pos.len()];
    for t in tris {
        let fn_ = tri_normal(pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
        for &v in t {
            n[v as usize] += fn_;
        }
    }
    n.iter().map(|v| v.normalize_or_zero()).collect()
}

/// Area-weighted vertex normals (fallback where the field gradient is unusable).
pub(crate) fn vertex_face_normals(pos: &[Vec3], tris: &[[u32; 3]]) -> Vec<Vec3> {
    face_normals_per_vertex(pos, tris)
}

fn vertex_neighbours(nv: usize, tris: &[[u32; 3]]) -> (Vec<usize>, Vec<u32>) {
    let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(tris.len() * 6);
    for t in tris {
        for e in 0..3 {
            let (a, b) = (t[e], t[(e + 1) % 3]);
            pairs.push((a, b));
            pairs.push((b, a));
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    let mut off = vec![0usize; nv + 1];
    for &(a, _) in &pairs {
        off[a as usize + 1] += 1;
    }
    for i in 0..nv {
        off[i + 1] += off[i];
    }
    (off, pairs.into_iter().map(|(_, b)| b).collect())
}

/// Volume-preserving tangential Taubin smoothing, re-projected after each pass.
fn taubin(field: &MeshField, pos: &mut Vec<Vec3>, tris: &[[u32; 3]], iterations: usize, own: &mut [f32]) {
    let (off, list) = vertex_neighbours(pos.len(), tris);
    for _ in 0..iterations {
        for factor in [0.5f32, -0.53] {
            let normals = face_normals_per_vertex(pos, tris);
            let mut next = pos.clone();
            for v in 0..pos.len() {
                let nb = &list[off[v]..off[v + 1]];
                if nb.is_empty() {
                    continue;
                }
                let mut c = Vec3::ZERO;
                for &u in nb {
                    c += pos[u as usize];
                }
                c /= nb.len() as f32;
                let l = c - pos[v];
                let n = normals[v];
                next[v] = pos[v] + (l - n * n.dot(l)) * factor;
            }
            *pos = next;
        }
        for p in pos.iter_mut() {
            *p = project(field, *p, 1, own);
        }
    }
}

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        let g = parent[parent[x as usize] as usize];
        parent[x as usize] = g;
        x = g;
    }
    x
}

/// Islands enclosing less than this many grid cells of volume are slivers of the sampling,
/// not anatomy, and are removed.
pub(crate) const ISLAND_CELLS: f64 = 8.0;

/// Remove inverted components (enclosed cavities, which the exterior flood fill already
/// prevents; this is a safety net) and tiny outward islands: an outward-wound component under
/// 1% of the largest one's area and under [`ISLAND_CELLS`] cells of volume is a sliver where
/// the field barely crosses zero. Larger detached pieces are kept, so validation reports them.
fn drop_small_components(pos: &mut Vec<Vec3>, tris: &mut Vec<[u32; 3]>, h: f32, stats: &mut CleanStats) -> Result<()> {
    let mut parent: Vec<u32> = (0..pos.len() as u32).collect();
    for t in tris.iter() {
        let mut r0 = find(&mut parent, t[0]);
        for &v in &t[1..] {
            let r = find(&mut parent, v);
            if r != r0 {
                let (lo, hi) = (r.min(r0), r.max(r0));
                parent[hi as usize] = lo;
                r0 = lo;
            }
        }
    }
    let roots: Vec<u32> = tris.iter().map(|t| find(&mut parent, t[0])).collect();
    let mut area: BTreeMap<u32, f64> = BTreeMap::new();
    for (t, r) in tris.iter().zip(roots.iter()) {
        let a = tri_normal(pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]).length() as f64 * 0.5;
        *area.entry(*r).or_insert(0.0) += a;
    }
    let max = area.values().fold(0.0f64, |m, a| m.max(*a));
    // Signed volume per component: an enclosed interior pocket (where blended parts leave a void)
    // is wound opposite to the outer surface. Such cavities are never visible and are removed
    // whatever their size.
    let mut volume: BTreeMap<u32, f64> = BTreeMap::new();
    for (t, r) in tris.iter().zip(roots.iter()) {
        let (a, b, c) = (pos[t[0] as usize].as_dvec3(), pos[t[1] as usize].as_dvec3(), pos[t[2] as usize].as_dvec3());
        *volume.entry(*r).or_insert(0.0) += a.dot(b.cross(c)) / 6.0;
    }
    let outer = area.iter().find(|(_, a)| **a == max).map(|(r, _)| *r).unwrap_or(0);
    let outer_sign = volume.get(&outer).copied().unwrap_or(1.0) >= 0.0;
    let same_sign = |r: &u32| (volume.get(r).copied().unwrap_or(0.0) >= 0.0) == outer_sign;
    let cell = (h.max(0.0) as f64).powi(3);
    let island = |r: &u32, a: f64| r != &outer && a < 0.01 * max && volume.get(r).copied().unwrap_or(0.0).abs() < ISLAND_CELLS * cell;
    let islands: BTreeSet<u32> = area.iter().filter(|(r, a)| same_sign(r) && island(r, **a)).map(|(r, _)| *r).collect();
    let keep: BTreeSet<u32> = area.iter().filter(|(r, _)| same_sign(r) && !islands.contains(r)).map(|(r, _)| *r).collect();
    stats.detached_pieces += islands.len() as u32;
    stats.detached_triangles += roots.iter().filter(|r| islands.contains(r)).count() as u32;
    stats.dropped_components += (area.len() - keep.len() - islands.len()) as u32;
    let alive: Vec<bool> = roots.iter().map(|r| keep.contains(r)).collect();
    stats.dropped_triangles += roots.iter().filter(|r| !keep.contains(r) && !islands.contains(r)).count() as u32;
    compact(pos, tris, &alive);
    Ok(())
}

fn signed_volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f64 {
    tris.iter()
        .map(|t| {
            let (a, b, c) = (pos[t[0] as usize].as_dvec3(), pos[t[1] as usize].as_dvec3(), pos[t[2] as usize].as_dvec3());
            a.dot(b.cross(c)) / 6.0
        })
        .sum()
}

fn next_up(x: f32) -> f32 {
    if !x.is_finite() {
        return x;
    }
    if x == 0.0 {
        return f32::from_bits(1);
    }
    let b = x.to_bits();
    if x > 0.0 {
        f32::from_bits(b + 1)
    } else {
        f32::from_bits(b - 1)
    }
}

fn position_key(p: Vec3) -> [u32; 3] {
    let k = |v: f32| if v == 0.0 { 0u32 } else { v.to_bits() };
    [k(p.x), k(p.y), k(p.z)]
}

/// Make sure distinct vertices never share a bit-identical position, so that
/// welding by position (as validation does) recovers exactly this topology.
fn unique_positions(pos: &mut [Vec3]) {
    let mut seen: BTreeSet<[u32; 3]> = BTreeSet::new();
    for p in pos.iter_mut() {
        let mut key = position_key(*p);
        let mut guard = 0;
        while seen.contains(&key) && guard < 64 {
            p.x = next_up(p.x);
            key = position_key(*p);
            guard += 1;
        }
        seen.insert(key);
    }
}

/// Run the whole cleanup on an extracted surface.
pub(crate) fn clean(field: &MeshField, pos: &mut Vec<Vec3>, tris: &mut Vec<[u32; 3]>) -> Result<CleanStats> {
    let mut stats = CleanStats::default();
    let h = field.cell_size();
    let mut own = vec![0.0f32; field.node_count()];

    let mut alive = vec![true; tris.len()];
    for _ in 0..6 {
        let cands = short_edges(pos, tris, &alive, 0.3 * h);
        if cands.is_empty() {
            break;
        }
        let n = collapse_edges(pos, tris, &mut alive, cands, true);
        stats.collapsed_edges += n;
        if n == 0 {
            break;
        }
    }
    for _ in 0..3 {
        let n = flip_edges(pos, tris, &alive);
        stats.flipped_edges += n;
        if n == 0 {
            break;
        }
    }
    compact(pos, tris, &alive);

    for p in pos.iter_mut() {
        *p = project(field, *p, 3, &mut own);
    }
    taubin(field, pos, tris, 2, &mut own);

    let mut alive = vec![true; tris.len()];
    for _ in 0..4 {
        let cands = degenerate_edges(pos, tris, &alive);
        if cands.is_empty() {
            break;
        }
        let n = collapse_edges(pos, tris, &mut alive, cands, false);
        stats.collapsed_edges += n;
        if n == 0 {
            break;
        }
    }
    compact(pos, tris, &alive);
    for p in pos.iter_mut() {
        *p = project(field, *p, 4, &mut own);
    }

    drop_small_components(pos, tris, h, &mut stats)?;
    if signed_volume(pos, tris) < 0.0 {
        for t in tris.iter_mut() {
            t.swap(1, 2);
        }
    }
    unique_positions(pos);
    Ok(stats)
}
