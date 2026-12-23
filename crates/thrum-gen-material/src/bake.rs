//! Rasterise the shading function into UV-space textures.

use crate::fur;
use crate::lines::LineSet;
use crate::occlusion::Occluders;
use crate::parts::PartSampler;
use crate::shade::{detail_frame, shade_in_parts, MaterialContext, SurfaceSample, Texel};
use crate::vmath::*;
use thrum_gen_core::{AnatomyGraph, BakedTextures, MeshData, TextureImage, Tissue};

const NO_ZONE: u16 = u16::MAX;
/// Rounds of neighbour averaging applied to zone membership before shading.
const ZONE_BLUR_ROUNDS: usize = 5;
/// Zones shaded per (node, tissue) group at one texel.
const ZONES_PER_GROUP: usize = 3;
/// Sub-texel samples per axis for texels on an edge (`SUPER * SUPER` samples per texel).
const SUPER: usize = 4;
/// A texel is an edge texel when a colour channel (`0..1`) differs from a neighbour's by more than this.
const EDGE_COLOUR_JUMP: f32 = 0.04;
/// ... or its roughness differs by more than this.
const EDGE_ROUGH_JUMP: f32 = 0.12;
/// Charts grow outward by at least this many texels.
const GUTTER_TEXELS: usize = 6;

/// One shaded surface point.
struct Shaded {
    rgb: V3,
    normal: V3,
    rough: f32,
    metal: f32,
    position: V3,
    unit_n: V3,
    cav: f32,
    /// How much baked occlusion and cavity are eased here: ear zones, and the area around an eye.
    ear: f32,
}

fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn to_byte(v: f32) -> u8 {
    if v.is_nan() {
        return 0;
    }
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn fill(img: &mut TextureImage, px: [u8; 4]) {
    for p in img.rgba.chunks_exact_mut(4) {
        p.copy_from_slice(&px);
    }
}

fn mesh_is_bakeable(mesh: &MeshData, graph: &AnatomyGraph) -> bool {
    let n = mesh.positions.len();
    n > 0
        && !graph.nodes.is_empty()
        && mesh.uvs.len() == n
        && mesh.normals.len() == n
        && mesh.regions.len() == n
        && mesh.region_t.len() == n
        && mesh.indices.len() >= 3
        && mesh.indices.iter().all(|&i| (i as usize) < n)
}

/// The mesh's own tangent and bitangent at a texel, when the mesh carries tangents.
fn mesh_frame(n: V3, tangent: V3, w: f32) -> Option<(V3, V3)> {
    let t = sub3(tangent, scale3(n, dot(tangent, n)));
    let l = length(t);
    if !l.is_finite() || l < 1e-4 {
        return None;
    }
    let t = scale3(t, 1.0 / l);
    Some((t, scale3(cross(n, t), if w < 0.0 { -1.0 } else { 1.0 })))
}

type ZoneW = [(u16, f32); ZONES_PER_GROUP];

/// Add `w * list` into an accumulator keyed by zone.
fn accumulate(acc: &mut Vec<(u16, f32)>, list: &[(u16, f32)], w: f32) {
    for &(z, zw) in list {
        if zw <= 0.0 {
            continue;
        }
        match acc.iter_mut().find(|e| e.0 == z) {
            Some(e) => e.1 += w * zw,
            None => acc.push((z, w * zw)),
        }
    }
}

/// The heaviest entries of an accumulator, deterministically ordered and normalised to sum 1.
fn top_zones(mut acc: Vec<(u16, f32)>) -> ZoneW {
    top_zones_of(&mut acc)
}

fn top_zones_of(acc: &mut [(u16, f32)]) -> ZoneW {
    acc.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut out = [(NO_ZONE, 0.0); ZONES_PER_GROUP];
    let total: f32 = acc.iter().take(ZONES_PER_GROUP).map(|e| e.1).sum();
    if total > 0.0 {
        for (o, e) in out.iter_mut().zip(acc.iter().take(ZONES_PER_GROUP)) {
            *o = (e.0, e.1 / total);
        }
    }
    out
}

/// [`accumulate`] into a fixed buffer: a triangle's three vertices carry at most
/// `3 * ZONES_PER_GROUP` distinct zones.
struct ZoneAcc {
    items: [(u16, f32); 3 * ZONES_PER_GROUP],
    len: usize,
}

impl ZoneAcc {
    fn new() -> Self {
        ZoneAcc { items: [(NO_ZONE, 0.0); 3 * ZONES_PER_GROUP], len: 0 }
    }

    fn add(&mut self, list: &[(u16, f32)], w: f32) {
        for &(z, zw) in list {
            if zw <= 0.0 {
                continue;
            }
            match self.items[..self.len].iter_mut().find(|e| e.0 == z) {
                Some(e) => e.1 += w * zw,
                None => {
                    self.items[self.len] = (z, w * zw);
                    self.len += 1;
                }
            }
        }
    }
}

/// Sorted, de-duplicated neighbours of every vertex.
fn adjacency(mesh: &MeshData) -> Vec<Vec<u32>> {
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); mesh.positions.len()];
    for tri in mesh.indices.chunks_exact(3) {
        for k in 0..3 {
            adj[tri[k] as usize].push(tri[(k + 1) % 3]);
            adj[tri[k] as usize].push(tri[(k + 2) % 3]);
        }
    }
    for a in adj.iter_mut() {
        a.sort_unstable();
        a.dedup();
    }
    adj
}

/// A curvature-like cavity per vertex, `0..1`: how far the vertex sits below the average of its
/// neighbours along its normal (concave), plus how much its normal differs from theirs.
fn cavity(mesh: &MeshData, adj: &[Vec<u32>]) -> Vec<f32> {
    let n = |i: usize| normalize_or(mesh.normals[i], [0.0, 1.0, 0.0]);
    (0..mesh.positions.len())
        .map(|i| {
            if adj[i].is_empty() {
                return 0.0;
            }
            let k = 1.0 / adj[i].len() as f32;
            let (mut pc, mut nc, mut mean_d) = ([0.0f32; 3], [0.0f32; 3], 0.0f32);
            for &j in &adj[i] {
                pc = add3(pc, scale3(mesh.positions[j as usize], k));
                nc = add3(nc, scale3(n(j as usize), k));
                mean_d += k * dist(mesh.positions[j as usize], mesh.positions[i]);
            }
            let ni = n(i);
            let concave = dot(sub3(pc, mesh.positions[i]), ni) / mean_d.max(1e-6);
            let nd = 1.0 - dot(ni, normalize_or(nc, ni));
            let by_position = sat(3.0 * concave);
            let by_normal = if concave > 0.0 { sat(6.0 * nd) } else { 0.0 };
            by_position.max(by_normal)
        })
        .collect()
}

/// Blur each vertex's zone membership over its mesh neighbourhood, so a zone's tint fades out
/// over several triangles instead of stopping at the ragged zone boundary.
fn blur_zones(mesh: &MeshData, zone_of: impl Fn(usize) -> u16) -> Vec<ZoneW> {
    let nv = mesh.positions.len();
    let adj = adjacency(mesh);
    let mut cur: Vec<ZoneW> = (0..nv)
        .map(|i| {
            let mut z = [(NO_ZONE, 0.0); ZONES_PER_GROUP];
            z[0] = (zone_of(i), 1.0);
            z
        })
        .collect();
    for _ in 0..ZONE_BLUR_ROUNDS {
        let next: Vec<ZoneW> = (0..nv)
            .map(|i| {
                let mut acc = Vec::new();
                accumulate(&mut acc, &cur[i], 0.5);
                if !adj[i].is_empty() {
                    let k = 0.5 / adj[i].len() as f32;
                    for &j in &adj[i] {
                        accumulate(&mut acc, &cur[j as usize], k);
                    }
                }
                top_zones(acc)
            })
            .collect();
        cur = next;
    }
    cur
}

/// Chart id of every vertex: vertices connected through triangles share a chart.
pub(crate) fn chart_ids(mesh: &MeshData) -> Vec<u32> {
    let nv = mesh.positions.len();
    let mut parent: Vec<u32> = (0..nv as u32).collect();
    fn find(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    }
    for tri in mesh.indices.chunks_exact(3) {
        let a = find(&mut parent, tri[0]);
        for &v in &tri[1..] {
            let b = find(&mut parent, v);
            if a != b {
                let (lo, hi) = (a.min(b), a.max(b));
                parent[hi as usize] = lo;
            }
        }
    }
    (0..nv as u32).map(|v| find(&mut parent, v)).collect()
}

/// Bake the base-colour, metallic-roughness and normal textures over the mesh's UV layout.
///
/// Each texel centre inside a UV triangle is shaded at the interpolated surface point, once for
/// every distinct (node, tissue) among the triangle's vertices and, inside each, for up to three
/// zones from the blurred zone membership; the results are blended by squared barycentric weight,
/// so colour changes across nodes, tissues and zones follow a smooth gradient instead of the
/// triangle edges. Charts (UV islands) are then grown outward by copying filled texels of the
/// same chart; where two charts meet, a gutter texel takes the chart most of its filled neighbours
/// belong to. Anything still unfilled keeps the descriptor's base colour, base roughness and a flat
/// normal. Meshes whose UVs are missing or mismatched yield such textures throughout.
///
/// Texels where the colour jumps against a neighbour of the same chart (marking, zone and pad
/// edges) are re-decided at 4x4 sub-texel points of their triangle and averaged in linear colour,
/// so edges are crisp but antialiased. Baked occlusion and top light are smoothed over each chart
/// before they multiply the albedo, and charts are dilated by at least six texels.
///
/// Tissue, zone and flow come from the mesh when it carries them, and fall back to soft tissue,
/// no zone and the node's chain direction.
pub fn bake_textures(ctx: &MaterialContext, mesh: &MeshData, graph: &AnatomyGraph, size: u32) -> BakedTextures {
    bake_textures_stats(ctx, mesh, graph, size).0
}

/// World size of one texel in metres: the square root of the mesh's surface area over its UV area in
/// texels, `0` when the mesh has no usable UVs.
pub(crate) fn texel_footprint(mesh: &MeshData, size: u32) -> f32 {
    let (mut area3, mut area_uv) = (0.0f64, 0.0f64);
    for tri in mesh.indices.chunks_exact(3) {
        let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if a.max(b).max(c) >= mesh.positions.len() || a.max(b).max(c) >= mesh.uvs.len() {
            return 0.0;
        }
        let (pa, pb, pc) = (mesh.positions[a], mesh.positions[b], mesh.positions[c]);
        let (u, v) = (sub3(pb, pa), sub3(pc, pa));
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        area3 += 0.5 * f64::from(dot(n, n).sqrt());
        let t = |i: usize| [f64::from(mesh.uvs[i][0]) * f64::from(size), f64::from(mesh.uvs[i][1]) * f64::from(size)];
        let (ta, tb, tc) = (t(a), t(b), t(c));
        area_uv += 0.5 * ((tb[0] - ta[0]) * (tc[1] - ta[1]) - (tb[1] - ta[1]) * (tc[0] - ta[0])).abs();
    }
    if area_uv > 1e-9 && area3.is_finite() {
        (area3 / area_uv).sqrt() as f32
    } else {
        0.0
    }
}

/// Worker threads for a bake: `ONTOGEN_BAKE_THREADS` when set to a positive number, else the
/// machine's parallelism. The output never depends on it.
fn bake_threads() -> usize {
    std::env::var("ONTOGEN_BAKE_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n >= 1)
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

/// `f(0..n)` on up to `threads` threads, results in index order. Work items are handed out through
/// a shared counter, so which thread runs which item varies, but the result vector does not.
fn par_map<R: Send>(n: usize, threads: usize, f: impl Fn(usize) -> R + Sync) -> Vec<R> {
    let threads = threads.min(n).max(1);
    if threads == 1 {
        return (0..n).map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut out: Vec<(usize, R)> = Vec::new();
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= n {
                return out;
            }
            out.push((i, f(i)));
        }
    };
    let parts: Vec<Vec<(usize, R)>> = std::thread::scope(|sc| {
        let handles: Vec<_> = (1..threads).map(|_| sc.spawn(work)).collect();
        let mut parts = vec![work()];
        parts.extend(handles.into_iter().map(|h| h.join().expect("bake worker panicked")));
        parts
    });
    let mut slots: Vec<Option<R>> = (0..n).map(|_| None).collect();
    for (i, r) in parts.into_iter().flatten() {
        slots[i] = Some(r);
    }
    slots.into_iter().map(|r| r.expect("every work item ran")).collect()
}

/// Per-worker work counters, summed into [`BakeStats`] (a sum does not depend on the split).
#[derive(Clone, Copy, Default)]
struct Counts {
    evals: usize,
    queries: usize,
}

impl Counts {
    fn add(&mut self, o: Counts) {
        self.evals += o.evals;
        self.queries += o.queries;
    }
}

/// One horizontal band of the per-texel arrays, owned by whichever worker takes it.
struct Band<'a> {
    y0: usize,
    filled: &'a mut [bool],
    owner: &'a mut [u32],
    tri_of: &'a mut [u32],
    alb: &'a mut [[f32; 3]],
    nrm_t: &'a mut [[f32; 3]],
    rough_t: &'a mut [f32],
    metal_t: &'a mut [f32],
    occ_t: &'a mut [f32],
    has_occ: &'a mut [bool],
    relax_t: &'a mut [f32],
    top_t: &'a mut [f32],
}

/// Rows per band in pass 1 and per row block in pass 2's edge detection.
const BAND_ROWS: usize = 8;
/// Edge texels per work item in pass 2's resample.
const RESAMPLE_CHUNK: usize = 256;

/// What a bake did, for guarding its cost.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BakeStats {
    /// Texels inside a triangle (shaded at their centre).
    pub covered: usize,
    /// Texels flagged as edges by the colour or roughness jump.
    pub flagged: usize,
    /// Flagged texels that needed the full sub-texel grid.
    pub resampled: usize,
    /// Calls of the per-point shading routine (centres and sub-samples).
    pub shade_evals: usize,
    /// Distance queries against the lip or lid lines.
    pub line_queries: usize,
}

/// [`bake_textures`] and the work counts of the bake.
#[doc(hidden)]
pub fn bake_textures_stats(ctx: &MaterialContext, mesh: &MeshData, graph: &AnatomyGraph, size: u32) -> (BakedTextures, BakeStats) {
    bake_textures_threads(ctx, mesh, graph, size, bake_threads())
}

/// [`bake_textures_stats`] on exactly `threads` worker threads (at least one). The textures and the
/// stats are the same for every thread count.
#[doc(hidden)]
pub fn bake_textures_threads(ctx: &MaterialContext, mesh: &MeshData, graph: &AnatomyGraph, size: u32, threads: usize) -> (BakedTextures, BakeStats) {
    let threads = threads.max(1);
    let mut stats = BakeStats::default();
    let mut total = Counts::default();
    let size = size.max(1);
    let su = size as usize;
    let base = ctx.base_color();
    let base_px = [to_byte(base[0]), to_byte(base[1]), to_byte(base[2]), 255];
    let mr_px = [255, to_byte(ctx.base_roughness()), 0, 255];
    let flat_px = [128, 128, 255, 255];

    let mut color = TextureImage::new(size, size);
    let mut mr = TextureImage::new(size, size);
    let mut normal = TextureImage::new(size, size);
    fill(&mut color, base_px);
    fill(&mut mr, mr_px);
    fill(&mut normal, flat_px);
    if !mesh_is_bakeable(mesh, graph) {
        return (BakedTextures { base_color: color, metallic_roughness: mr, normal, ..BakedTextures::default() }, stats);
    }

    // Mouth and lid lines are painted along the head cage's own vertices when it carries its
    // groups; the landmark-based versions are then switched off.
    let z_phase = thrum_gen_core::zone!("bake: setup (zones, cavity, parts, occluders)");
    let lips = LineSet::from_seam(mesh, "lip.upper", "lip.lower", &["lips"], 0.006 * ctx.head_len() + 0.001);
    let lids = LineSet::from_groups(
        mesh,
        &["lid.upper.left", "lid.lower.left", "lid.upper.right", "lid.lower.right"],
        &["eyelid"],
        0.015 * ctx.head_len(),
        0.5 * (0.06 * ctx.eye_radius()).max(0.0006) + 0.001,
    );
    // The bake's own copy of the context: the face lines painted from the cage replace the
    // landmark ones, and fine detail is band-limited to the texel footprint.
    let ctx_baked = {
        let mut c = ctx.clone();
        if lips.is_some() || lids.is_some() {
            c.use_cage_face_lines(lips.is_some(), lids.is_some());
        }
        c.set_texel(texel_footprint(mesh, size));
        c
    };
    let ctx = &ctx_baked;

    let nv = mesh.positions.len();
    let has_tissue = mesh.tissue.len() == nv;
    let has_zone = mesh.zones.len() == nv;
    let has_flow = mesh.flow.len() == nv;
    let has_tan = mesh.tangents.len() == nv;
    // Coat volume bakes with the skin it grows from.
    let tissue_of = |i: usize| match if has_tissue { Tissue::from_index(mesh.tissue[i]) } else { Tissue::Soft } {
        Tissue::Fur => Tissue::Soft,
        t => t,
    };
    let zone_name = |z: u16| if z == NO_ZONE { "" } else { mesh.zone_names.get(z as usize).map(String::as_str).unwrap_or("") };
    let vert_zones: Vec<ZoneW> = if has_zone { blur_zones(mesh, |i| mesh.zones[i]) } else { vec![[(NO_ZONE, 1.0), (NO_ZONE, 0.0), (NO_ZONE, 0.0)]; nv] };
    let charts = chart_ids(mesh);
    let adj = adjacency(mesh);
    let cav_v = cavity(mesh, &adj);
    // The soft membership of the semantic parts, when the mesh carries them: markings, the ears'
    // colour and the fur treatment are placed by it.
    let sampler = PartSampler::new(mesh, ctx.body());
    let occluders = Occluders::new(graph);
    let (occ_k, occ_tint, top_k) = (ctx.paint_occlusion(), ctx.occlusion_tint(), ctx.paint_toplight());

    let sz = size as f64;
    // Shades one surface point of a triangle at barycentric weights `w`: the stylised albedo
    // before baked form shading, roughness, metal and the tangent-space normal. A function of the
    // 3D surface point and the triangle's vertex data only, never of the UV layout, so a marking
    // reads the same on both sides of a chart seam.
    let shade_at = |idx: [usize; 3], w: [f64; 3], full: bool, cnt: &mut Counts| -> Option<Shaded> {
        let _zh = thrum_gen_core::zone_hot!("shade_at");
        cnt.evals += 1;
        let mut pos = [0.0f64; 3];
        let mut nor = [0.0f64; 3];
        let mut tan = [0.0f64; 3];
        let mut cav = 0.0f32;
        for k in 0..3 {
            cav += w[k] as f32 * cav_v[idx[k]];
            for ax in 0..3 {
                pos[ax] += w[k] * mesh.positions[idx[k]][ax] as f64;
                nor[ax] += w[k] * mesh.normals[idx[k]][ax] as f64;
                if has_tan {
                    tan[ax] += w[k] * mesh.tangents[idx[k]][ax] as f64;
                }
            }
        }
        let position = [pos[0] as f32, pos[1] as f32, pos[2] as f32];
        let normal_v = [nor[0] as f32, nor[1] as f32, nor[2] as f32];
        let unit_n = normalize_or(normal_v, [0.0, 1.0, 0.0]);
        let frame = if has_tan {
            let dominant = (0..3).max_by(|&i, &j| w[i].total_cmp(&w[j])).unwrap_or(0);
            mesh_frame(unit_n, [tan[0] as f32, tan[1] as f32, tan[2] as f32], mesh.tangents[idx[dominant]][3])
        } else {
            None
        };

        // A triangle whose vertices differ in node or tissue is shaded once per distinct
        // combination, and each of those once per blurred zone, blended by weight.
        let mut rgb = [0.0f32; 3];
        let mut nrm = [0.0f32; 3];
        let (mut rough, mut metal, mut total) = (0.0f32, 0.0f32, 0.0f32);
        let mut ear = 0.0f32;
        let parts = sampler.as_ref().map(|s| s.field(idx, w));
        for first in 0..3 {
            let key = (mesh.regions[idx[first]], tissue_of(idx[first]));
            if (0..first).any(|k| (mesh.regions[idx[k]], tissue_of(idx[k])) == key) {
                continue;
            }
            let (mut tw, mut tsum) = (0.0f64, 0.0f64);
            let mut fl = [0.0f64; 3];
            let mut zacc = ZoneAcc::new();
            for k in 0..3 {
                if (mesh.regions[idx[k]], tissue_of(idx[k])) == key {
                    tw += w[k];
                    tsum += w[k] * mesh.region_t[idx[k]] as f64;
                    zacc.add(&vert_zones[idx[k]], w[k] as f32);
                    if has_flow {
                        for (f, m) in fl.iter_mut().zip(mesh.flow[idx[k]]) {
                            *f += w[k] * m as f64;
                        }
                    }
                }
            }
            let Some(node) = graph.nodes.get(key.0 as usize) else {
                continue;
            };
            let node_t = if tw > 1e-12 { tsum / tw } else { mesh.region_t[idx[first]] as f64 };
            let flow = normalize_or([fl[0] as f32, fl[1] as f32, fl[2] as f32], chain_axis(node));
            let (tf, bf, nf) = detail_frame(unit_n, flow);
            let zones = top_zones_of(&mut zacc.items[..zacc.len]);
            let mut list = [(NO_ZONE, 0.0f32); ZONES_PER_GROUP];
            let mut n_list = 0;
            for z in zones.iter().filter(|z| z.1 > 0.0) {
                list[n_list] = *z;
                n_list += 1;
            }
            if n_list == 0 {
                list[0] = (NO_ZONE, 1.0);
                n_list = 1;
            }
            let list = &mut list[..n_list];
            // Threshold the interpolated (blurred) membership with a smoothstep, so zone tints have
            // smooth iso-contours instead of triangle steps.
            if n_list > 1 {
                for e in list.iter_mut() {
                    e.1 = smooth(0.2, 0.8, e.1);
                }
                let tot: f32 = list.iter().map(|e| e.1).sum();
                if tot > 0.0 {
                    for e in list.iter_mut() {
                        e.1 /= tot;
                    }
                } else {
                    n_list = 1;
                    list[0].1 = 1.0;
                }
            }
            for &(zone, zfrac) in &list[..n_list] {
                let part: Texel = shade_in_parts(
                    ctx,
                    &SurfaceSample { position, normal: normal_v, node, node_t: node_t as f32, tissue: key.1, zone: zone_name(zone), flow },
                    full,
                    parts.as_ref(),
                );
                // Re-express the flow-frame normal in the mesh's tangent frame.
                let wv = add3(add3(scale3(tf, part.normal[0]), scale3(bf, part.normal[1])), scale3(nf, part.normal[2]));
                let local = match frame {
                    Some((tm, bm)) => [dot(wv, tm), dot(wv, bm), dot(wv, unit_n)],
                    None => part.normal,
                };
                // Smooth the blend so most of the triangle keeps its dominant colour.
                let weight = (tw.max(0.0) as f32).powi(2) * zfrac;
                for (c, v) in rgb.iter_mut().zip(part.rgb) {
                    *c += weight * v;
                }
                for (c, v) in nrm.iter_mut().zip(local) {
                    *c += weight * v;
                }
                rough += weight * part.roughness;
                metal += weight * part.metallic;
                total += weight;
                if zone_name(zone).starts_with("ear") {
                    ear += weight;
                }
            }
        }
        if total <= 0.0 {
            return None;
        }
        let mut rgb = scale3(rgb, 1.0 / total);
        let mut rough = rough / total;
        // Clean painted lines along the cage's vertices: constant width, even edge.
        if let Some(l) = lips.as_ref().filter(|l| l.near_any(idx)) {
            cnt.queries += 1;
            if let Some((d, s)) = l.nearest(position) {
                // Slightly thicker in the middle of the mouth, tapering toward the corners.
                let half = ctx.lip_line_half(s);
                let c = 1.0 - smooth(half - 0.0004, half + 0.0004, d);
                if c > 0.0 {
                    rgb = lerp3(rgb, ctx.lip_line_color(), 0.92 * c);
                    rough = lerpf(rough, 0.5, c);
                }
            }
        }
        if let Some(l) = lids.as_ref().filter(|l| l.near_any(idx)) {
            cnt.queries += 1;
            if let Some((d, _)) = l.nearest(position) {
                // A thin rim: about 0.06 eye radii wide, never under 0.6 mm.
                let half = 0.5 * (0.06 * ctx.eye_radius()).max(0.0006);
                let c = 1.0 - smooth(half - 0.0004, half + 0.0004, d);
                if c > 0.0 && ctx.faces_out_of_eye(position, unit_n) {
                    rgb = lerp3(rgb, ctx.lid_line_color(ctx.above_eye(position)), 0.9 * c);
                }
            }
        }
        Some(Shaded {
            rgb,
            normal: normalize_or(scale3(nrm, 1.0 / total), [0.0, 0.0, 1.0]),
            rough,
            metal: metal / total,
            position,
            unit_n,
            cav,
            ear: (0.8 * ear / total).max(ctx.eye_relax(position)),
        })
    };

    // Per-texel results before they are written out, so edges can be refined and the baked form
    // shading smoothed in float.
    let mut filled = vec![false; su * su];
    let mut owner = vec![u32::MAX; su * su];
    let mut tri_of = vec![u32::MAX; su * su];
    let mut alb = vec![[0.0f32; 3]; su * su];
    let mut nrm_t = vec![[0.0f32, 0.0, 1.0]; su * su];
    let mut rough_t = vec![0.0f32; su * su];
    let mut metal_t = vec![0.0f32; su * su];
    let mut form = vec![[1.0f32; 3]; su * su];
    let mut occ_t = vec![0.0f32; su * su];
    let mut has_occ = vec![false; su * su];
    let mut relax_t = vec![0.0f32; su * su];
    let mut top_t = vec![1.0f32; su * su];

    let nt = mesh.indices.len() / 3;
    type TriUv = ([usize; 3], [[f64; 2]; 3], f64);
    // Every triangle's vertices, UVs in texels and signed UV area, computed once.
    let tris: Vec<Option<TriUv>> = (0..nt)
        .map(|t| {
            let idx = [mesh.indices[3 * t] as usize, mesh.indices[3 * t + 1] as usize, mesh.indices[3 * t + 2] as usize];
            let uv = [0, 1, 2].map(|k| [mesh.uvs[idx[k]][0] as f64 * sz, mesh.uvs[idx[k]][1] as f64 * sz]);
            if uv.iter().any(|u| !u[0].is_finite() || !u[1].is_finite()) {
                return None;
            }
            let area = (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1]) - (uv[1][1] - uv[0][1]) * (uv[2][0] - uv[0][0]);
            (area.abs() >= 1e-12).then_some((idx, uv, area))
        })
        .collect();
    let tri_uv = |t: usize| -> Option<TriUv> { tris[t] };
    let bary = |uv: &[[f64; 2]; 3], area: f64, px: f64, py: f64| -> [f64; 3] {
        let w0 = ((uv[1][0] - px) * (uv[2][1] - py) - (uv[1][1] - py) * (uv[2][0] - px)) / area;
        let w1 = ((uv[2][0] - px) * (uv[0][1] - py) - (uv[2][1] - py) * (uv[0][0] - px)) / area;
        [w0, w1, 1.0 - w0 - w1]
    };

    drop(z_phase);
    let z_phase = thrum_gen_core::zone!("bake: pass 1 shade texel centres");
    // Pass 1: shade every texel centre inside a triangle. The texel rows are cut into bands; each
    // band visits all triangles in mesh order but only its own rows, so where two triangles cover a
    // texel the later one wins exactly as in a single sequential sweep.
    {
        let bs = BAND_ROWS * su;
        let n_bands = su.div_ceil(BAND_ROWS);
        let mut it = (
            filled.chunks_mut(bs),
            owner.chunks_mut(bs),
            tri_of.chunks_mut(bs),
            alb.chunks_mut(bs),
            nrm_t.chunks_mut(bs),
            rough_t.chunks_mut(bs),
            metal_t.chunks_mut(bs),
            occ_t.chunks_mut(bs),
            has_occ.chunks_mut(bs),
            relax_t.chunks_mut(bs),
            top_t.chunks_mut(bs),
        );
        let bands: Vec<std::sync::Mutex<Option<Band>>> = (0..n_bands)
            .map(|b| {
                std::sync::Mutex::new(Some(Band {
                    y0: b * BAND_ROWS,
                    filled: it.0.next().unwrap(),
                    owner: it.1.next().unwrap(),
                    tri_of: it.2.next().unwrap(),
                    alb: it.3.next().unwrap(),
                    nrm_t: it.4.next().unwrap(),
                    rough_t: it.5.next().unwrap(),
                    metal_t: it.6.next().unwrap(),
                    occ_t: it.7.next().unwrap(),
                    has_occ: it.8.next().unwrap(),
                    relax_t: it.9.next().unwrap(),
                    top_t: it.10.next().unwrap(),
                }))
            })
            .collect();
        let counts = par_map(n_bands, threads, |bi| {
            let mut cnt = Counts::default();
            let band = bands[bi].lock().expect("band lock").take().expect("band taken once");
            let Band { y0, filled, owner, tri_of, alb, nrm_t, rough_t, metal_t, occ_t, has_occ, relax_t, top_t } = band;
            let y_end = (y0 + BAND_ROWS).min(su);
            for (t, tri) in tris.iter().enumerate() {
                let Some((idx, uv, area)) = *tri else {
                    continue;
                };
                let chart = charts[idx[0]];
                let (a, b, c) = (uv[0], uv[1], uv[2]);
                let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
                let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
                let max_x = (a[0].max(b[0]).max(c[0]).ceil().max(0.0) as usize).min(su - 1);
                let max_y = (a[1].max(b[1]).max(c[1]).ceil().max(0.0) as usize).min(su - 1);
                for y in min_y.max(y0)..=max_y.min(y_end - 1) {
                    for x in min_x..=max_x {
                        let w = bary(&uv, area, x as f64 + 0.5, y as f64 + 0.5);
                        let eps = -1e-9;
                        if w[0] < eps || w[1] < eps || w[2] < eps {
                            continue;
                        }
                        let Some(s) = shade_at(idx, w, true, &mut cnt) else {
                            continue;
                        };
                        let o = (y - y0) * su + x;
                        // Painted form shading: baked occlusion (anatomy volumes and mesh cavity)
                        // tinted with the scheme's cooler shade, never darker than 60 %, plus a soft
                        // top light. Occlusion is a smooth field that is smoothed again below, so it
                        // is traced at every other texel in each direction and interpolated between.
                        if occ_k > 0.0 && x % 2 == 0 && y % 2 == 0 {
                            let _zo = thrum_gen_core::zone_hot!("occlusion trace");
                            occ_t[o] = sat(occluders.occlusion(s.position, s.unit_n) + 0.5 * s.cav);
                            has_occ[o] = true;
                        } else {
                            has_occ[o] = false;
                        }
                        relax_t[o] = s.ear;
                        let up = s.unit_n[1];
                        top_t[o] = 1.0 + top_k * if up > 0.0 { 0.06 * up } else { 0.08 * up };
                        alb[o] = s.rgb;
                        nrm_t[o] = s.normal;
                        rough_t[o] = s.rough;
                        metal_t[o] = s.metal;
                        filled[o] = true;
                        owner[o] = chart;
                        tri_of[o] = t as u32;
                    }
                }
            }
            cnt
        });
        for c in counts {
            total.add(c);
        }
    }

    drop(z_phase);
    let z_phase = thrum_gen_core::zone!("bake: occlusion fill");
    // Occlusion at the texels that were not traced: the mean of the traced texels of the same chart
    // around them (a wider window when there are none next to them).
    if occ_k > 0.0 {
        for y in 0..su {
            for x in 0..su {
                let o = y * su + x;
                if !filled[o] || has_occ[o] {
                    continue;
                }
                for reach in [1isize, 2] {
                    let (mut acc, mut cnt) = (0.0f32, 0.0f32);
                    for dy in -reach..=reach {
                        for dx in -reach..=reach {
                            let (nx, ny) = (x as isize + dx, y as isize + dy);
                            if nx < 0 || ny < 0 || nx >= su as isize || ny >= su as isize {
                                continue;
                            }
                            let q = ny as usize * su + nx as usize;
                            if has_occ[q] && owner[q] == owner[o] {
                                acc += occ_t[q];
                                cnt += 1.0;
                            }
                        }
                    }
                    if cnt > 0.0 {
                        occ_t[o] = acc / cnt;
                        break;
                    }
                }
            }
        }
        for o in 0..su * su {
            if filled[o] {
                let mut f = [1.0f32; 3];
                for (fc, tc) in f.iter_mut().zip(occ_tint) {
                    *fc = lerpf(1.0, tc, occ_k * occ_t[o] * (1.0 - relax_t[o])).max(0.6);
                }
                form[o] = [f[0] * top_t[o], f[1] * top_t[o], f[2] * top_t[o]];
            }
        }
    } else {
        for o in 0..su * su {
            if filled[o] {
                form[o] = [top_t[o]; 3];
            }
        }
    }

    drop(z_phase);
    let z_phase = thrum_gen_core::zone!("bake: pass 2 edge detect and resample");
    // Pass 2: a texel whose colour or roughness jumps against a neighbour of its own chart sits on
    // an edge (a marking, a zone, a pad). It is decided again at a 4x4 grid of sub-texel points
    // of its triangle and the results are averaged in linear colour, which turns the texel-scale
    // staircase into coverage. Everything else keeps its single centre sample.
    const NEIGH: [(isize, isize); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
    let edge_blocks = par_map(su.div_ceil(BAND_ROWS), threads, |bi| {
        let mut found: Vec<usize> = Vec::new();
        for y in bi * BAND_ROWS..((bi + 1) * BAND_ROWS).min(su) {
            for x in 0..su {
                let o = y * su + x;
                if !filled[o] {
                    continue;
                }
                let jumps = NEIGH.iter().any(|&(dx, dy)| {
                    let (nx, ny) = (x as isize + dx, y as isize + dy);
                    if nx < 0 || ny < 0 || nx >= su as isize || ny >= su as isize {
                        return false;
                    }
                    let q = ny as usize * su + nx as usize;
                    filled[q]
                        && owner[q] == owner[o]
                        && ((0..3).any(|k| (alb[q][k] - alb[o][k]).abs() > EDGE_COLOUR_JUMP) || (rough_t[q] - rough_t[o]).abs() > EDGE_ROUGH_JUMP)
                });
                if jumps {
                    found.push(o);
                }
            }
        }
        found
    });
    let edge_texels: Vec<usize> = edge_blocks.into_iter().flatten().collect();
    // Triangles binned by UV so a sub-texel point can find the triangle of its chart that covers it.
    // A bin edge is `BIN / sub` texels, `sub` a power of two, so every old bin boundary stays a
    // boundary and a bin keeps its triangles in mesh order: the first covering triangle is the same
    // as with the coarse bins. Small textures cover many triangles per texel, so they get finer bins.
    const BIN: usize = 8;
    let mut sub = 1usize;
    while sub < 64 && (su.div_ceil(BIN) * sub).pow(2) < nt {
        sub *= 2;
    }
    let bin_scale = sub as f64 / BIN as f64;
    let nb = su.div_ceil(BIN) * sub;
    let mut bins: Vec<Vec<u32>> = vec![Vec::new(); nb * nb];
    if !edge_texels.is_empty() {
        for t in 0..nt {
            let Some((_, uv, _)) = tri_uv(t) else {
                continue;
            };
            let lo = |k: usize| (uv.iter().map(|u| u[k]).fold(f64::MAX, f64::min).max(0.0) * bin_scale) as usize;
            let hi = |k: usize| ((uv.iter().map(|u| u[k]).fold(f64::MIN, f64::max).max(0.0) * bin_scale) as usize).min(nb - 1);
            for by in lo(1)..=hi(1) {
                for bx in lo(0)..=hi(0) {
                    bins[by * nb + bx].push(t as u32);
                }
            }
        }
    }
    stats.flagged = edge_texels.len();
    stats.covered = filled.iter().filter(|f| **f).count();
    // The triangle of a texel's chart that covers a UV point (the surface function is continuous,
    // so the footprint is decided on both sides of a triangle edge); only when none does, the own
    // triangle with clamped weights.
    let locate = |px: f64, py: f64, chart: u32, own: &([usize; 3], [[f64; 2]; 3], f64)| -> ([usize; 3], [f64; 3]) {
        let (bx, by) = (((px * bin_scale) as usize).min(nb - 1), ((py * bin_scale) as usize).min(nb - 1));
        for &t in &bins[by * nb + bx] {
            let Some((idx, uv, area)) = tri_uv(t as usize) else {
                continue;
            };
            if chart != charts[idx[0]] {
                continue;
            }
            let w = bary(&uv, area, px, py);
            if w.iter().all(|v| *v >= -1e-9) {
                return (idx, w);
            }
        }
        let mut w = bary(&own.1, own.2, px, py).map(|v| v.max(0.0));
        let s: f64 = w.iter().sum();
        if s > 0.0 {
            w = w.map(|v| v / s);
        } else {
            w = [1.0 / 3.0; 3];
        }
        (own.0, w)
    };
    // Each flagged texel reads only its own centre values and the read-only mesh data, so chunks
    // of them are resampled independently; the new values are written back after, in chunk order.
    type Update = (usize, [f32; 3], f32, f32);
    let chunks = par_map(edge_texels.len().div_ceil(RESAMPLE_CHUNK), threads, |ci| {
        let mut cnt = Counts::default();
        let mut resampled = 0usize;
        let mut updates: Vec<Update> = Vec::new();
        for &o in &edge_texels[ci * RESAMPLE_CHUNK..((ci + 1) * RESAMPLE_CHUNK).min(edge_texels.len())] {
            let Some((own_idx, own_uv, own_area)) = tri_uv(tri_of[o] as usize) else {
                continue;
            };
            let (x, y) = ((o % su) as f64, (o / su) as f64);
            let own = (own_idx, own_uv, own_area);
            // A flagged texel whose four footprint corners all agree with its centre is a smooth
            // gradient, not an edge (an edge that crosses the texel separates at least one corner
            // from the centre): it keeps its centre value and skips the full grid.
            let smooth_here = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].iter().all(|&(ox, oy)| {
                let (idx, w) = locate(x + ox, y + oy, owner[o], &own);
                match shade_at(idx, w, false, &mut cnt) {
                    Some(s) => (0..3).all(|k| (s.rgb[k] - alb[o][k]).abs() <= 0.02) && (s.rough - rough_t[o]).abs() <= 0.06,
                    None => true,
                }
            });
            if smooth_here {
                continue;
            }
            resampled += 1;
            let (mut lin, mut rsum, mut msum, mut count) = ([0.0f32; 3], 0.0f32, 0.0f32, 0.0f32);
            for j in 0..SUPER {
                for i in 0..SUPER {
                    let (px, py) = (x + (i as f64 + 0.5) / SUPER as f64, y + (j as f64 + 0.5) / SUPER as f64);
                    let (idx, w) = locate(px, py, owner[o], &own);
                    let Some(s) = shade_at(idx, w, false, &mut cnt) else {
                        continue;
                    };
                    for (l, c) in lin.iter_mut().zip(s.rgb) {
                        *l += srgb_to_linear(c);
                    }
                    rsum += s.rough;
                    msum += s.metal;
                    count += 1.0;
                }
            }
            // The tangent normal is not a marking decision and keeps its centre value.
            if count > 0.0 {
                updates.push((o, [0, 1, 2].map(|k| linear_to_srgb(lin[k] / count)), rsum / count, msum / count));
            }
        }
        (cnt, resampled, updates)
    });
    for (cnt, resampled, updates) in chunks {
        total.add(cnt);
        stats.resampled += resampled;
        for (o, a, r, m) in updates {
            alb[o] = a;
            rough_t[o] = r;
            metal_t[o] = m;
        }
    }

    drop(z_phase);
    let z_phase = thrum_gen_core::zone!("bake: pass 3 smooth form shading and write");
    // Pass 3: the baked form shading (occlusion and top light) comes from analytic rays against a
    // handful of volumes, so its bands carry texel noise. Smooth it over each chart (two binomial
    // passes, about four texels across) before it multiplies the albedo.
    // (Nothing to smooth when neither is baked.)
    let smooth_passes = if occ_k > 0.0 || top_k != 0.0 { 2 } else { 0 };
    for _ in 0..smooth_passes {
        let src = form.clone();
        for y in 0..su {
            for x in 0..su {
                let o = y * su + x;
                if !filled[o] {
                    continue;
                }
                let (mut acc, mut wsum) = ([0.0f32; 3], 0.0f32);
                for dy in -1isize..=1 {
                    for dx in -1isize..=1 {
                        let (nx, ny) = (x as isize + dx, y as isize + dy);
                        if nx < 0 || ny < 0 || nx >= su as isize || ny >= su as isize {
                            continue;
                        }
                        let q = ny as usize * su + nx as usize;
                        if !filled[q] || owner[q] != owner[o] {
                            continue;
                        }
                        let wt = (2 - dx.abs()) as f32 * (2 - dy.abs()) as f32;
                        for k in 0..3 {
                            acc[k] += wt * src[q][k];
                        }
                        wsum += wt;
                    }
                }
                form[o] = [acc[0] / wsum, acc[1] / wsum, acc[2] / wsum];
            }
        }
    }

    for o in 0..su * su {
        if !filled[o] {
            continue;
        }
        let p = o * 4;
        color.rgba[p..p + 4].copy_from_slice(&[to_byte(alb[o][0] * form[o][0]), to_byte(alb[o][1] * form[o][1]), to_byte(alb[o][2] * form[o][2]), 255]);
        mr.rgba[p..p + 4].copy_from_slice(&[255, to_byte(rough_t[o]), to_byte(metal_t[o]), 255]);
        normal.rgba[p..p + 4].copy_from_slice(&[to_byte(nrm_t[o][0] * 0.5 + 0.5), to_byte(nrm_t[o][1] * 0.5 + 0.5), to_byte(nrm_t[o][2] * 0.5 + 0.5), 255]);
    }

    drop(z_phase);
    let z_phase = thrum_gen_core::zone!("bake: dilate");
    dilate(&mut [&mut color, &mut mr, &mut normal], &mut filled, &mut owner, su);
    drop(z_phase);
    let _z_fur = thrum_gen_core::zone!("bake: fur map");
    stats.shade_evals = total.evals;
    stats.line_queries = total.queries;
    // The fur map: lengths by semantic part and facing, over the same UV layout.
    let settings = fur::fur_settings(graph, fur::mesh_height(mesh), ctx.is_furred());
    let (fur_map, fur_params) = fur::bake_fur(mesh, ctx.body(), &settings, fur::fur_map_size(size));
    let baked = BakedTextures { base_color: color, metallic_roughness: mr, normal, fur: fur_map, fur_params };
    if std::env::var_os("ONTOGEN_BAKE_STATS").is_some() {
        eprintln!("bake hashes {}", texture_hashes(&baked));
    }
    (baked, stats)
}

/// FNV-1a hashes of the four baked images, for checking that a change to the baker keeps its bytes.
#[doc(hidden)]
pub fn texture_hashes(t: &BakedTextures) -> String {
    let h = |img: &TextureImage| {
        let mut x = 0xcbf29ce484222325u64;
        for b in img.rgba.iter().chain(img.width.to_le_bytes().iter()).chain(img.height.to_le_bytes().iter()) {
            x = (x ^ u64::from(*b)).wrapping_mul(0x100000001b3);
        }
        x
    };
    format!("color={:016x} mr={:016x} normal={:016x} fur={:016x}", h(&t.base_color), h(&t.metallic_roughness), h(&t.normal), h(&t.fur))
}

/// Grow filled charts outward so filtering and mips never sample the background. A texel only
/// ever copies from a texel of one chart, the chart most of its filled neighbours belong to, so
/// a colour never crosses into a chart it does not belong to except in the shared gutter.
pub(crate) fn dilate(images: &mut [&mut TextureImage], filled: &mut [bool], owner: &mut [u32], su: usize) {
    const NEIGHBOURS: [(isize, isize); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
    let passes = (4 * su).div_ceil(1024).max(GUTTER_TEXELS);
    for _ in 0..passes {
        let snapshot = filled.to_vec();
        let owners = owner.to_vec();
        let mut changed = false;
        for y in 0..su {
            for x in 0..su {
                if snapshot[y * su + x] {
                    continue;
                }
                let mut cands = [(0usize, 0u32); 8];
                let mut count = 0usize;
                for (dx, dy) in NEIGHBOURS {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx < 0 || ny < 0 || nx >= su as isize || ny >= su as isize {
                        continue;
                    }
                    let src = ny as usize * su + nx as usize;
                    if snapshot[src] {
                        cands[count] = (src, owners[src]);
                        count += 1;
                    }
                }
                // The chart with the most filled neighbours wins; ties go to the first found.
                let mut best: Option<(usize, usize, u32)> = None;
                for c in &cands[..count] {
                    let n = cands[..count].iter().filter(|o| o.1 == c.1).count();
                    if best.is_none_or(|b| n > b.0) {
                        best = Some((n, c.0, c.1));
                    }
                }
                let Some((_, src, chart)) = best else {
                    continue;
                };
                let dst = y * su + x;
                let (s4, d4) = (src * 4, dst * 4);
                for img in images.iter_mut() {
                    let px: [u8; 4] = [img.rgba[s4], img.rgba[s4 + 1], img.rgba[s4 + 2], img.rgba[s4 + 3]];
                    img.rgba[d4..d4 + 4].copy_from_slice(&px);
                }
                filled[dst] = true;
                owner[dst] = chart;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}
