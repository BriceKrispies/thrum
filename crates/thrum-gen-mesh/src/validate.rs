//! Mesh validation. Topology is evaluated on positions: vertices are first
//! welded by exact position (bit pattern, with `-0.0 == 0.0`), so UV seams,
//! which duplicate vertices, do not count as boundaries. A mesh is expected to
//! have one connected component for the continuous surface plus one per
//! analytic part listed in `MeshData::parts`.

use glam::DVec3;
use thrum_gen_core::{Diagnostic, MeshData, MeshReport, Tissue};

/// Maximum number of triangle pairs tested for self-intersection.
pub const SELF_INTERSECTION_PAIR_BUDGET: usize = 200_000;
/// Maximum number of ray/triangle tests for the thickness check.
pub const THIN_TEST_BUDGET: usize = 2_000_000;
/// Inward rays shorter than this fraction of the median edge length mark a vertex thin.
pub const THIN_THRESHOLD: f64 = 0.6;

fn key(p: [f32; 3]) -> [u32; 3] {
    let k = |v: f32| if v == 0.0 { 0u32 } else { v.to_bits() };
    [k(p[0]), k(p[1]), k(p[2])]
}

fn d3(p: [f32; 3]) -> DVec3 {
    DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)
}

fn finite_all(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        let g = parent[parent[x as usize] as usize];
        parent[x as usize] = g;
        x = g;
    }
    x
}

/// Segment `p`→`q` against triangle `(a, b, c)` (Möller–Trumbore), interior hits only.
fn segment_hits_triangle(p: DVec3, q: DVec3, a: DVec3, b: DVec3, c: DVec3) -> bool {
    let d = q - p;
    let e1 = b - a;
    let e2 = c - a;
    let h = d.cross(e2);
    let det = e1.dot(h);
    let scale = e1.length() * e2.length() * d.length();
    if !(det.abs() > 1.0e-12 * scale) {
        return false;
    }
    let inv = 1.0 / det;
    let s = p - a;
    let u = s.dot(h) * inv;
    if !(1.0e-9..=1.0 - 1.0e-9).contains(&u) {
        return false;
    }
    let qv = s.cross(e1);
    let v = d.dot(qv) * inv;
    if v < 1.0e-9 || u + v > 1.0 - 1.0e-9 {
        return false;
    }
    let t = e2.dot(qv) * inv;
    t > 1.0e-9 && t < 1.0 - 1.0e-9
}

fn triangles_intersect(t: [DVec3; 3], o: [DVec3; 3]) -> bool {
    for e in 0..3 {
        if segment_hits_triangle(t[e], t[(e + 1) % 3], o[0], o[1], o[2]) {
            return true;
        }
        if segment_hits_triangle(o[e], o[(e + 1) % 3], t[0], t[1], t[2]) {
            return true;
        }
    }
    false
}

/// Uniform spatial hash over triangle bounding boxes, stored as sorted (cell, triangle) pairs.
struct TriangleGrid {
    origin: DVec3,
    cell: f64,
    dims: [i64; 3],
    pairs: Vec<(u64, u32)>,
}

impl TriangleGrid {
    fn new(lo: DVec3, hi: DVec3, cell: f64, boxes: &[(DVec3, DVec3, u32)]) -> TriangleGrid {
        let size = (hi - lo).max(DVec3::splat(1.0e-9));
        let mut cell = cell.max(1.0e-9);
        // At most 256 cells per axis.
        let longest = size.max_element();
        if longest / cell > 256.0 {
            cell = longest / 256.0;
        }
        let dims = [((size.x / cell).floor() as i64 + 1).max(1), ((size.y / cell).floor() as i64 + 1).max(1), ((size.z / cell).floor() as i64 + 1).max(1)];
        let mut g = TriangleGrid { origin: lo, cell, dims, pairs: Vec::new() };
        for &(bl, bh, t) in boxes {
            let (a, b) = (g.cell_of(bl), g.cell_of(bh));
            let count = (b[0] - a[0] + 1) * (b[1] - a[1] + 1) * (b[2] - a[2] + 1);
            if count > 4096 {
                continue;
            }
            for z in a[2]..=b[2] {
                for y in a[1]..=b[1] {
                    for x in a[0]..=b[0] {
                        g.pairs.push((g.id([x, y, z]), t));
                    }
                }
            }
        }
        g.pairs.sort_unstable();
        g
    }
    fn cell_of(&self, p: DVec3) -> [i64; 3] {
        let r = (p - self.origin) / self.cell;
        [(r.x.floor() as i64).clamp(0, self.dims[0] - 1), (r.y.floor() as i64).clamp(0, self.dims[1] - 1), (r.z.floor() as i64).clamp(0, self.dims[2] - 1)]
    }
    fn id(&self, c: [i64; 3]) -> u64 {
        (c[0] + self.dims[0] * (c[1] + self.dims[1] * c[2])) as u64
    }
    fn cell_range(&self, id: u64) -> &[(u64, u32)] {
        let s = self.pairs.partition_point(|p| p.0 < id);
        let e = self.pairs.partition_point(|p| p.0 <= id);
        &self.pairs[s..e]
    }
}

/// Validate a mesh. Never panics, whatever the input.
pub fn validate_mesh(mesh: &MeshData) -> MeshReport {
    validate(mesh, true)
}

/// Topology, attributes and parts only, without the self-intersection and thickness tests
/// (the synthesiser's acceptance check of a stitched mesh).
pub(crate) fn validate_topology(mesh: &MeshData) -> MeshReport {
    validate(mesh, false)
}

fn validate(mesh: &MeshData, geometric: bool) -> MeshReport {
    let n = mesh.positions.len();
    let mut r = MeshReport { vertices: n as u32, triangles: (mesh.indices.len() / 3) as u32, ..Default::default() };
    let mut attr: Vec<String> = Vec::new();

    if mesh.indices.len() % 3 != 0 {
        attr.push(format!("index count {} is not a multiple of 3", mesh.indices.len()));
    }
    let check_len = |name: &str, len: usize, optional: bool, attr: &mut Vec<String>| {
        if len != n && !(optional && len == 0) {
            attr.push(format!("{name} has {len} entries for {n} vertices"));
        }
    };
    check_len("normals", mesh.normals.len(), true, &mut attr);
    check_len("uvs", mesh.uvs.len(), true, &mut attr);
    check_len("tangents", mesh.tangents.len(), true, &mut attr);
    check_len("regions", mesh.regions.len(), true, &mut attr);
    check_len("region_t", mesh.region_t.len(), true, &mut attr);
    check_len("joints", mesh.joints.len(), true, &mut attr);
    check_len("weights", mesh.weights.len(), true, &mut attr);
    check_len("flow", mesh.flow.len(), true, &mut attr);
    if mesh.joints.len() != mesh.weights.len() {
        attr.push(format!("{} joint rows but {} weight rows", mesh.joints.len(), mesh.weights.len()));
    }
    let bad_regions = mesh.regions.iter().filter(|&&g| g as usize >= mesh.region_names.len()).count();
    if bad_regions > 0 {
        attr.push(format!("{bad_regions} region indices exceed the {} region names", mesh.region_names.len()));
    }
    let mut zone_problems: Vec<String> = Vec::new();
    if !mesh.zones.is_empty() && mesh.zones.len() != n {
        zone_problems.push(format!("zones has {} entries for {n} vertices", mesh.zones.len()));
    }
    if !mesh.tissue.is_empty() && mesh.tissue.len() != n {
        zone_problems.push(format!("tissue has {} entries for {n} vertices", mesh.tissue.len()));
    }
    let bad_zones = mesh.zones.iter().filter(|&&z| z as usize >= mesh.zone_names.len()).count();
    if bad_zones > 0 {
        zone_problems.push(format!("{bad_zones} zone indices exceed the {} zone names", mesh.zone_names.len()));
    }
    let bad_tissue = mesh.tissue.iter().filter(|&&t| t as usize >= Tissue::ALL.len()).count();
    if bad_tissue > 0 {
        zone_problems.push(format!("{bad_tissue} tissue indices are not tissues"));
    }

    // Per-vertex attribute checks.
    for v in 0..n {
        let mut finite = finite_all(&mesh.positions[v]);
        match mesh.normals.get(v) {
            Some(nv) => {
                let ok = finite_all(nv);
                finite &= ok;
                let len = (nv[0] * nv[0] + nv[1] * nv[1] + nv[2] * nv[2]).sqrt();
                if !ok || !(0.99..=1.01).contains(&len) {
                    r.invalid_normals += 1;
                }
            }
            None => r.invalid_normals += 1,
        }
        if mesh.uvs.len() == n {
            let uv = mesh.uvs[v];
            let ok = finite_all(&uv);
            finite &= ok;
            if !ok || !(0.0..=1.0).contains(&uv[0]) || !(0.0..=1.0).contains(&uv[1]) {
                r.invalid_uvs += 1;
            }
        } else {
            r.invalid_uvs += 1;
            if let Some(uv) = mesh.uvs.get(v) {
                finite &= finite_all(uv);
            }
        }
        if let Some(t) = mesh.tangents.get(v) {
            finite &= finite_all(t);
        }
        if let Some(t) = mesh.region_t.get(v) {
            finite &= t.is_finite();
        }
        if let Some(w) = mesh.weights.get(v) {
            finite &= finite_all(w);
        }
        if let Some(f) = mesh.flow.get(v) {
            finite &= finite_all(f);
        }
        if !finite {
            r.non_finite_attributes += 1;
        }
    }

    // Weld by exact position.
    let mut order: Vec<u32> = (0..n as u32).collect();
    order.sort_by_key(|&i| (key(mesh.positions[i as usize]), i));
    let mut weld = vec![0u32; n];
    let mut nw = 0u32;
    for (k, &i) in order.iter().enumerate() {
        if k > 0 && key(mesh.positions[order[k - 1] as usize]) != key(mesh.positions[i as usize]) {
            nw += 1;
        }
        weld[i as usize] = nw;
    }
    let nw = if n == 0 { 0 } else { nw as usize + 1 };

    // Triangles.
    let mut out_of_range = 0usize;
    let mut topo: Vec<[u32; 3]> = Vec::new();
    let mut topo_src: Vec<[u32; 3]> = Vec::new();
    let mut area = 0.0f64;
    let mut volume = 0.0f64;
    let mut uv_area = 0.0f64;
    for tri in mesh.indices.chunks_exact(3) {
        let t = [tri[0], tri[1], tri[2]];
        if t.iter().any(|&i| i as usize >= n) {
            out_of_range += 1;
            continue;
        }
        let p = [d3(mesh.positions[t[0] as usize]), d3(mesh.positions[t[1] as usize]), d3(mesh.positions[t[2] as usize])];
        let cr = (p[1] - p[0]).cross(p[2] - p[0]);
        let a = cr.length() * 0.5;
        let repeated = t[0] == t[1] || t[1] == t[2] || t[0] == t[2];
        let w = [weld[t[0] as usize], weld[t[1] as usize], weld[t[2] as usize]];
        let welded_repeat = w[0] == w[1] || w[1] == w[2] || w[0] == w[2];
        if repeated || welded_repeat || !(a >= 1.0e-12) {
            r.degenerate_triangles += 1;
        }
        if a.is_finite() {
            area += a;
            volume += p[0].dot(p[1].cross(p[2])) / 6.0;
        }
        if mesh.uvs.len() == n {
            let uv = [mesh.uvs[t[0] as usize], mesh.uvs[t[1] as usize], mesh.uvs[t[2] as usize]];
            let ua = 0.5 * (((uv[1][0] - uv[0][0]) as f64) * ((uv[2][1] - uv[0][1]) as f64) - ((uv[2][0] - uv[0][0]) as f64) * ((uv[1][1] - uv[0][1]) as f64));
            if ua.is_finite() {
                uv_area += ua.abs();
            }
        }
        if !welded_repeat {
            topo.push(w);
            topo_src.push(t);
        }
    }
    if out_of_range > 0 {
        attr.push(format!("{out_of_range} triangles reference vertices out of range"));
    }
    r.surface_area = area as f32;
    r.volume = volume as f32;
    r.uv_coverage = uv_area as f32;

    // Edges on welded topology.
    let mut edges: Vec<(u32, u32, bool)> = Vec::with_capacity(topo.len() * 3);
    for t in &topo {
        for e in 0..3 {
            let (a, b) = (t[e], t[(e + 1) % 3]);
            edges.push((a.min(b), a.max(b), a < b));
        }
    }
    edges.sort_unstable();
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == edges[i].0 && edges[j].1 == edges[i].1 {
            j += 1;
        }
        match j - i {
            1 => {
                r.boundary_edges += 1;
                r.non_manifold_edges += 1;
            }
            2 => {
                if edges[i].2 == edges[i + 1].2 {
                    r.inconsistent_winding += 1;
                }
            }
            _ => r.non_manifold_edges += 1,
        }
        i = j;
    }

    // Vertex fans: the link of every welded vertex must be one closed cycle.
    let mut off = vec![0usize; nw + 1];
    for t in &topo {
        for &v in t {
            off[v as usize + 1] += 1;
        }
    }
    for k in 0..nw {
        off[k + 1] += off[k];
    }
    let mut fill = off.clone();
    let mut inc = vec![0u32; off[nw]];
    for (ti, t) in topo.iter().enumerate() {
        for &v in t {
            inc[fill[v as usize]] = ti as u32;
            fill[v as usize] += 1;
        }
    }
    let mut link: Vec<(u32, u32)> = Vec::new();
    for v in 0..nw {
        let fan = &inc[off[v]..off[v + 1]];
        if fan.is_empty() {
            continue;
        }
        link.clear();
        for &ti in fan {
            let t = topo[ti as usize];
            let k = t.iter().position(|&x| x as usize == v).unwrap_or(0);
            link.push((t[(k + 1) % 3], t[(k + 2) % 3]));
        }
        if !is_single_cycle(&link) {
            r.non_manifold_vertices += 1;
        }
    }

    // Connected components over welded vertices used by triangles.
    let mut parent: Vec<u32> = (0..nw as u32).collect();
    for t in &topo {
        let mut r0 = find(&mut parent, t[0]);
        for &v in &t[1..] {
            let rv = find(&mut parent, v);
            if rv != r0 {
                let (lo, hi) = (rv.min(r0), rv.max(r0));
                parent[hi as usize] = lo;
                r0 = lo;
            }
        }
    }
    let mut roots: Vec<u32> = Vec::new();
    for v in 0..nw {
        if off[v + 1] > off[v] {
            roots.push(find(&mut parent, v as u32));
        }
    }
    roots.sort_unstable();
    roots.dedup();
    r.connected_components = roots.len() as u32;

    // Bounds.
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in mesh.positions.iter().filter(|p| finite_all(&p[..])) {
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    if lo[0].is_finite() {
        r.bounds_min = lo;
        r.bounds_max = hi;
    }

    let mut surface_hits = 0usize;
    let partial = if geometric { geometric_checks(mesh, &topo, &topo_src, &weld, &mut r, &mut surface_hits) } else { None };
    let part_problems = check_parts(mesh, &weld);

    // Diagnostics.
    let mut d = Vec::new();
    if r.degenerate_triangles > 0 {
        d.push(Diagnostic::error("mesh.degenerate", format!("{} degenerate triangles", r.degenerate_triangles)));
    }
    if r.non_manifold_edges > 0 || r.non_manifold_vertices > 0 {
        d.push(Diagnostic::error(
            "mesh.non_manifold",
            format!("{} non-manifold edges, {} non-manifold vertices", r.non_manifold_edges, r.non_manifold_vertices),
        ));
    }
    if r.boundary_edges > 0 {
        d.push(Diagnostic::error("mesh.boundary", format!("{} boundary edges: the surface is not closed", r.boundary_edges)));
    }
    if r.inconsistent_winding > 0 {
        d.push(Diagnostic::error("mesh.winding", format!("{} edges traversed in the same direction by both triangles", r.inconsistent_winding)));
    }
    let expected = mesh.parts.len() as u32 + 1;
    if r.connected_components != expected {
        d.push(Diagnostic::error(
            "mesh.components",
            format!("{} connected components, expected exactly {expected} (the surface and {} parts)", r.connected_components, mesh.parts.len()),
        ));
    }
    if !part_problems.is_empty() {
        let mut diag = Diagnostic::error("mesh.part", part_problems.join("; "));
        for p in part_problems {
            diag = diag.subject(p);
        }
        d.push(diag);
    }
    if !zone_problems.is_empty() {
        let mut diag = Diagnostic::error("mesh.zones", zone_problems.join("; "));
        for p in zone_problems {
            diag = diag.subject(p);
        }
        d.push(diag);
    }
    if r.invalid_normals > 0 {
        d.push(Diagnostic::error("mesh.normals", format!("{} vertices with missing, non-finite or non-unit normals", r.invalid_normals)));
    }
    if r.invalid_uvs > 0 {
        d.push(Diagnostic::error("mesh.uvs", format!("{} vertices with missing, non-finite or out-of-range UVs", r.invalid_uvs)));
    }
    if r.non_finite_attributes > 0 {
        d.push(Diagnostic::error("mesh.non_finite", format!("{} vertices with non-finite attributes", r.non_finite_attributes)));
    }
    if !attr.is_empty() {
        let mut diag = Diagnostic::error("mesh.attribute_length", attr.join("; "));
        for a in attr {
            diag = diag.subject(a);
        }
        d.push(diag);
    }
    if r.self_intersections > 0 {
        d.push(Diagnostic::warning(
            "mesh.self_intersection",
            format!("{} intersecting triangle pairs found, {surface_hits} of them on the continuous surface", r.self_intersections),
        ));
    }
    // Parts (claws, clumps, lofts) are sunk into the surface on purpose; whether the continuous
    // surface crosses itself is reported on its own.
    if surface_hits > 0 {
        d.push(Diagnostic::warning(
            "mesh.self_intersection_surface",
            format!("{surface_hits} intersecting triangle pairs lie both on the continuous surface (not parts)"),
        ));
    }
    if let Some(tested) = partial {
        d.push(Diagnostic::warning(
            "mesh.self_intersection_partial",
            format!("the self-intersection test stopped after {tested} triangle pairs; the count covers a sample of the mesh"),
        ));
    }
    if r.thin_vertices > 0 {
        d.push(Diagnostic::warning("mesh.thin", format!("{} vertices where the surface is thinner than the stability threshold", r.thin_vertices)));
    }
    r.diagnostics = d;
    r
}

/// Problems with the part ranges: out of bounds or overlapping ranges, triangles that use
/// vertices outside their part, and parts that are not closed (on welded topology).
fn check_parts(mesh: &MeshData, weld: &[u32]) -> Vec<String> {
    let n = mesh.positions.len();
    let ni = mesh.indices.len();
    let mut out = Vec::new();
    let mut ranges: Vec<(usize, usize, usize, usize, &str)> = Vec::new();
    for part in &mesh.parts {
        let (v0, vc) = (part.first_vertex as usize, part.vertex_count as usize);
        let (i0, ic) = (part.first_index as usize, part.index_count as usize);
        if v0.checked_add(vc).is_none_or(|e| e > n) || i0.checked_add(ic).is_none_or(|e| e > ni) || i0 % 3 != 0 || ic % 3 != 0 {
            out.push(format!("part `{}` has ranges outside the mesh", part.name));
            continue;
        }
        ranges.push((v0, vc, i0, ic, part.name.as_str()));
        let idx = &mesh.indices[i0..i0 + ic];
        if idx.iter().any(|&i| (i as usize) < v0 || i as usize >= v0 + vc) {
            out.push(format!("part `{}` has triangles using vertices outside its range", part.name));
            continue;
        }
        let mut edges: Vec<(u32, u32)> = Vec::with_capacity(ic);
        for t in idx.chunks_exact(3) {
            for e in 0..3 {
                let (a, b) = (weld[t[e] as usize], weld[t[(e + 1) % 3] as usize]);
                edges.push((a.min(b), a.max(b)));
            }
        }
        edges.sort_unstable();
        let mut open = 0usize;
        let mut i = 0;
        while i < edges.len() {
            let mut j = i + 1;
            while j < edges.len() && edges[j] == edges[i] {
                j += 1;
            }
            if j - i != 2 {
                open += 1;
            }
            i = j;
        }
        if ic == 0 || open > 0 {
            out.push(format!("part `{}` is not closed ({open} edges not shared by exactly two triangles)", part.name));
        }
    }
    ranges.sort_unstable();
    for w in ranges.windows(2) {
        if w[0].0 + w[0].1 > w[1].0 {
            out.push(format!("parts `{}` and `{}` share vertices", w[0].4, w[1].4));
        }
    }
    let mut by_index: Vec<(usize, usize, &str)> = ranges.iter().map(|r| (r.2, r.3, r.4)).collect();
    by_index.sort_unstable();
    for w in by_index.windows(2) {
        if w[0].0 + w[0].1 > w[1].0 {
            out.push(format!("parts `{}` and `{}` share triangles", w[0].2, w[1].2));
        }
    }
    out
}

/// True when the link edges form exactly one closed cycle.
fn is_single_cycle(link: &[(u32, u32)]) -> bool {
    if link.len() < 3 {
        return false;
    }
    let mut verts: Vec<u32> = link.iter().flat_map(|&(a, b)| [a, b]).collect();
    verts.sort_unstable();
    // Every link vertex must appear exactly twice.
    let mut i = 0;
    let mut distinct = 0;
    while i < verts.len() {
        let mut j = i + 1;
        while j < verts.len() && verts[j] == verts[i] {
            j += 1;
        }
        if j - i != 2 {
            return false;
        }
        distinct += 1;
        i = j;
    }
    if distinct != link.len() {
        return false;
    }
    // Walk the cycle from the first edge.
    let mut visited = vec![false; link.len()];
    visited[0] = true;
    let start = link[0].0;
    let mut cur = link[0].1;
    let mut steps = 1;
    while cur != start {
        let Some(k) = (0..link.len()).find(|&k| !visited[k] && (link[k].0 == cur || link[k].1 == cur)) else {
            return false;
        };
        visited[k] = true;
        cur = if link[k].0 == cur { link[k].1 } else { link[k].0 };
        steps += 1;
    }
    steps == link.len()
}

/// Self-intersection and thickness checks over a spatial hash.
///
/// Returns `Some(pairs tested)` when the self-intersection pair budget ran out.
fn geometric_checks(mesh: &MeshData, topo: &[[u32; 3]], src: &[[u32; 3]], weld: &[u32], r: &mut MeshReport, surface_hits: &mut usize) -> Option<usize> {
    // Vertices of parts; a triangle is on the continuous surface when its first vertex is not.
    let mut in_part = vec![false; mesh.positions.len()];
    for p in &mesh.parts {
        let (a, b) = (p.first_vertex as usize, (p.first_vertex as usize).saturating_add(p.vertex_count as usize).min(in_part.len()));
        if a < b {
            in_part[a..b].iter_mut().for_each(|x| *x = true);
        }
    }
    let on_surface = |t: usize| !in_part.get(src[t][0] as usize).copied().unwrap_or(true);
    if topo.is_empty() {
        return None;
    }
    let pos = |i: u32| d3(mesh.positions[i as usize]);
    let mut lengths: Vec<f64> = Vec::with_capacity(src.len() * 3);
    let mut boxes: Vec<(DVec3, DVec3, u32)> = Vec::with_capacity(src.len());
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for (ti, t) in src.iter().enumerate() {
        let p = [pos(t[0]), pos(t[1]), pos(t[2])];
        if !p.iter().all(|x| x.is_finite()) {
            continue;
        }
        for e in 0..3 {
            lengths.push((p[e] - p[(e + 1) % 3]).length());
        }
        let bl = p[0].min(p[1]).min(p[2]);
        let bh = p[0].max(p[1]).max(p[2]);
        lo = lo.min(bl);
        hi = hi.max(bh);
        boxes.push((bl, bh, ti as u32));
    }
    if boxes.is_empty() {
        return None;
    }
    lengths.sort_by(f64::total_cmp);
    let median = lengths[lengths.len() / 2];
    if !(median > 0.0) {
        return None;
    }
    let grid = TriangleGrid::new(lo, hi, 2.0 * median, &boxes);
    let mut tri_box: Vec<Option<([i64; 3], [i64; 3])>> = vec![None; src.len()];
    for &(bl, bh, t) in &boxes {
        tri_box[t as usize] = Some((grid.cell_of(bl), grid.cell_of(bh)));
    }
    let shares = |a: usize, b: usize| topo[a].iter().any(|x| topo[b].contains(x));
    let corners = |t: usize| [pos(src[t][0]), pos(src[t][1]), pos(src[t][2])];

    // Self-intersections: each pair is tested once, in the first cell both boxes share.
    // Cells are visited in an interleaved order so a spent budget covers the whole mesh.
    let mut cells: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < grid.pairs.len() {
        let mut j = i + 1;
        while j < grid.pairs.len() && grid.pairs[j].0 == grid.pairs[i].0 {
            j += 1;
        }
        cells.push((i, j));
        i = j;
    }
    let mut tests = 0usize;
    let mut exhausted = false;
    'cells: for k in interleaved_order(cells.len()) {
        let (i, j) = cells[k];
        let cell = grid.pairs[i].0;
        for x in i..j {
            for y in x + 1..j {
                let (a, b) = (grid.pairs[x].1 as usize, grid.pairs[y].1 as usize);
                let (Some(ba), Some(bb)) = (tri_box[a], tri_box[b]) else { continue };
                let first = [ba.0[0].max(bb.0[0]), ba.0[1].max(bb.0[1]), ba.0[2].max(bb.0[2])];
                if grid.id(first) != cell || shares(a, b) {
                    continue;
                }
                if tests >= SELF_INTERSECTION_PAIR_BUDGET {
                    exhausted = true;
                    break 'cells;
                }
                tests += 1;
                if triangles_intersect(corners(a), corners(b)) {
                    r.self_intersections += 1;
                    if on_surface(a) && on_surface(b) {
                        *surface_hits += 1;
                    }
                }
            }
        }
    }
    let partial = exhausted.then_some(tests);

    // Thickness: an inward ray from each vertex must not leave the mesh too soon.
    let thr = THIN_THRESHOLD * median;
    let mut stamp = vec![u32::MAX; src.len()];
    let mut ray_tests = 0usize;
    let mut done_weld = vec![false; weld.iter().map(|&w| w as usize + 1).max().unwrap_or(0)];
    for v in 0..mesh.positions.len() {
        let w = weld[v] as usize;
        if done_weld[w] {
            continue;
        }
        done_weld[w] = true;
        let Some(nv) = mesh.normals.get(v) else { continue };
        let nd = d3(*nv);
        let p = d3(mesh.positions[v]);
        if !(nd.is_finite() && p.is_finite() && nd.length() > 0.5) {
            continue;
        }
        let nd = nd.normalize();
        let q = p - nd * thr;
        let (a, b) = (grid.cell_of(p.min(q)), grid.cell_of(p.max(q)));
        let mut thin = false;
        'ray: for z in a[2]..=b[2] {
            for y in a[1]..=b[1] {
                for x in a[0]..=b[0] {
                    for &(_, t) in grid.cell_range(grid.id([x, y, z])) {
                        let t = t as usize;
                        if stamp[t] == v as u32 || topo[t].contains(&(w as u32)) {
                            continue;
                        }
                        stamp[t] = v as u32;
                        if ray_tests >= THIN_TEST_BUDGET {
                            break 'ray;
                        }
                        ray_tests += 1;
                        let c = corners(t);
                        if segment_hits_triangle(p, q, c[0], c[1], c[2]) {
                            thin = true;
                            break 'ray;
                        }
                    }
                }
            }
        }
        if thin {
            r.thin_vertices += 1;
        }
    }
    partial
}

/// Up to `max` pairs of intersecting triangles of the continuous surface (parts excluded), as
/// triangle indices (`indices[3 t..3 t + 3]`), in a fixed order, for locating where a surface
/// crosses itself. Triangles sharing a vertex (by position) are not tested against each other.
pub fn surface_intersections(mesh: &MeshData, max: usize) -> Vec<(u32, u32)> {
    let n = mesh.positions.len();
    let mut in_part = vec![false; n];
    for p in &mesh.parts {
        let (a, b) = (p.first_vertex as usize, (p.first_vertex as usize).saturating_add(p.vertex_count as usize).min(n));
        if a < b {
            in_part[a..b].iter_mut().for_each(|x| *x = true);
        }
    }
    let mut welds: std::collections::BTreeMap<[u32; 3], u32> = std::collections::BTreeMap::new();
    let weld: Vec<u32> = mesh
        .positions
        .iter()
        .map(|p| {
            let k = key(*p);
            let next = welds.len() as u32;
            *welds.entry(k).or_insert(next)
        })
        .collect();
    let mut tris: Vec<(u32, [u32; 3], [DVec3; 3])> = Vec::new();
    for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
        if tri.iter().any(|&i| i as usize >= n) || in_part[tri[0] as usize] {
            continue;
        }
        let c = [d3(mesh.positions[tri[0] as usize]), d3(mesh.positions[tri[1] as usize]), d3(mesh.positions[tri[2] as usize])];
        if !c.iter().all(|x| x.is_finite()) {
            continue;
        }
        tris.push((t as u32, [weld[tri[0] as usize], weld[tri[1] as usize], weld[tri[2] as usize]], c));
    }
    if tris.is_empty() {
        return Vec::new();
    }
    let mut lengths: Vec<f64> = tris.iter().flat_map(|(_, _, c)| (0..3).map(move |e| (c[e] - c[(e + 1) % 3]).length())).collect();
    lengths.sort_by(f64::total_cmp);
    let median = lengths[lengths.len() / 2].max(1.0e-9);
    let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
    let boxes: Vec<(DVec3, DVec3, u32)> = tris
        .iter()
        .enumerate()
        .map(|(i, (_, _, c))| {
            let (bl, bh) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
            lo = lo.min(bl);
            hi = hi.max(bh);
            (bl, bh, i as u32)
        })
        .collect();
    let grid = TriangleGrid::new(lo, hi, 2.0 * median, &boxes);
    let cells: Vec<([i64; 3], [i64; 3])> = boxes.iter().map(|&(bl, bh, _)| (grid.cell_of(bl), grid.cell_of(bh))).collect();
    let mut out = Vec::new();
    let mut tests = 0usize;
    let mut i = 0;
    while i < grid.pairs.len() && out.len() < max && tests < 4 * SELF_INTERSECTION_PAIR_BUDGET {
        let mut j = i + 1;
        while j < grid.pairs.len() && grid.pairs[j].0 == grid.pairs[i].0 {
            j += 1;
        }
        let cell = grid.pairs[i].0;
        for x in i..j {
            for y in x + 1..j {
                let (a, b) = (grid.pairs[x].1 as usize, grid.pairs[y].1 as usize);
                let (ba, bb) = (cells[a], cells[b]);
                let first = [ba.0[0].max(bb.0[0]), ba.0[1].max(bb.0[1]), ba.0[2].max(bb.0[2])];
                if grid.id(first) != cell || tris[a].1.iter().any(|v| tris[b].1.contains(v)) {
                    continue;
                }
                tests += 1;
                if triangles_intersect(tris[a].2, tris[b].2) && out.len() < max {
                    out.push((tris[a].0.min(tris[b].0), tris[a].0.max(tris[b].0)));
                }
            }
        }
        i = j;
    }
    out
}

/// Every index of `0..n` exactly once, in an order that jumps by a stride coprime to `n`
/// (about the golden fraction of `n`), so any prefix is spread evenly over the whole range.
fn interleaved_order(n: usize) -> impl Iterator<Item = usize> {
    let mut stride = ((n as f64 * 0.618_033_988_749_894_9).round() as usize).max(1);
    while n > 1 && gcd(stride, n) != 1 {
        stride += 1;
    }
    (0..n).map(move |k| ((k as u128 * stride as u128) % n.max(1) as u128) as usize)
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

#[cfg(test)]
mod tests {
    use super::interleaved_order;

    #[test]
    fn interleaved_order_is_a_permutation_whose_prefixes_are_spread() {
        let order: Vec<usize> = interleaved_order(1000).collect();
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..1000).collect::<Vec<_>>());

        // The first ten cells leave no gap wider than 20 % of the range (grid order leaves 99 %).
        let mut first: Vec<usize> = order[..10].to_vec();
        first.sort_unstable();
        let widest = first.windows(2).map(|w| w[1] - w[0]).chain([1000 - first[9] + first[0]]).max().unwrap_or(1000);
        assert!(widest <= 200, "widest gap {widest}");
    }
}
