//! Category E (surface) validators as pure functions returning critique findings.
//!
//! [`surface_findings`] looks at a baked surface the way the critique layer does: it evaluates
//! the marking elements over the mesh's triangles (placed by the mesh's semantic parts, as the
//! bake did) and reads the baked textures, then reports:
//!
//! * `surface.decal_cut.<element>`: a marking boundary that runs along a part boundary over a long
//!   stretch, so the marking reads as a decal cut at the part's edge;
//! * `surface.fragmented.<element>`: an element meant to be one shape whose coverage splits into
//!   disconnected islands on one part;
//! * `surface.seam`: a colour discontinuity across UV seams;
//! * `surface.roughness.<tissue>`: baked roughness outside the profile's convention for a tissue;
//! * `surface.contrast.<element>`: a marking whose value contrast against the coat is outside the
//!   profile's marking contrast range.
//!
//! Each finding's id is `IssueId::of(validator, subject)` with the part as the subject, its evidence
//! carries the measured values, and a `SetSurface` revision is recommended where the fix is obvious.

use crate::marking::MarkingF;
use crate::parts::{weld, PartSampler};
use crate::shade::MaterialContext;
use crate::vmath::*;
use std::collections::BTreeMap;
use thrum_gen_core::{BakedTextures, MeshData, Severity, TextureImage, Tissue};
use thrum_gen_design::{ArtProfile, Band, Category, Evidence, Finding, PartId, RevisionOp, Subject};

/// The conventions the surface is checked against, and the thresholds of the measurements.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceChecks {
    /// Allowed roughness by tissue (the profile's material conventions).
    pub roughness: BTreeMap<Tissue, Band>,
    /// Allowed value contrast between a marking and the base coat.
    pub contrast: Band,
    /// True when marking edges should follow part boundaries; the decal check is off then.
    pub follow_part_boundaries: bool,
    /// A marking boundary along a part boundary shorter than this (metres) is not a decal cut.
    pub decal_min_length: f32,
    /// ... nor is one that makes up less than this share of the marking's boundary.
    pub decal_min_fraction: f32,
    /// A UV seam shows when this share of its samples differs by more than `seam_jump`.
    pub seam_share: f32,
    /// Largest colour difference (a channel, `0..1`) across a seam that still reads as continuous.
    pub seam_jump: f32,
    /// An island smaller than this many triangles is not counted as a fragment.
    pub island_min_triangles: usize,
}

impl Default for SurfaceChecks {
    /// The storybook profile's conventions.
    fn default() -> SurfaceChecks {
        let mut roughness = BTreeMap::new();
        for t in [Tissue::Soft, Tissue::Muscle, Tissue::Fat, Tissue::Fur] {
            roughness.insert(t, Band(0.6, 0.9));
        }
        roughness.insert(Tissue::Pad, Band(0.45, 0.8));
        roughness.insert(Tissue::Keratin, Band(0.3, 0.6));
        roughness.insert(Tissue::Cartilage, Band(0.5, 0.85));
        roughness.insert(Tissue::Membrane, Band(0.4, 0.8));
        roughness.insert(Tissue::Eye, Band(0.0, 0.15));
        SurfaceChecks {
            roughness,
            contrast: Band(0.15, 0.6),
            follow_part_boundaries: false,
            decal_min_length: 0.06,
            decal_min_fraction: 0.6,
            seam_share: 0.4,
            seam_jump: 0.08,
            island_min_triangles: 6,
        }
    }
}

impl SurfaceChecks {
    /// The conventions of an art-direction profile, with the default thresholds.
    pub fn from_profile(profile: &ArtProfile) -> SurfaceChecks {
        SurfaceChecks {
            roughness: profile.materials.roughness.clone(),
            contrast: profile.markings.contrast,
            follow_part_boundaries: profile.markings.follow_part_boundaries,
            ..SurfaceChecks::default()
        }
    }
}

/// Category E findings for a baked surface under the default (storybook) conventions.
pub fn surface_findings(ctx: &MaterialContext, mesh: &MeshData, baked: &BakedTextures) -> Vec<Finding> {
    surface_findings_with(ctx, mesh, baked, &SurfaceChecks::default())
}

/// Category E findings for a baked surface under `checks`. Pure and deterministic; findings are
/// ordered by id.
pub fn surface_findings_with(ctx: &MaterialContext, mesh: &MeshData, baked: &BakedTextures, checks: &SurfaceChecks) -> Vec<Finding> {
    let n = mesh.positions.len();
    if n == 0 || mesh.indices.len() < 3 || mesh.indices.iter().any(|&i| i as usize >= n) {
        return Vec::new();
    }
    let sampler = PartSampler::new(mesh, ctx.body());
    let has_parts = sampler.is_some();
    let tris = triangles(mesh);
    let graph = Mesh { mesh, tris: &tris };
    let mut out = Vec::new();
    let covers = element_covers(ctx, &graph, sampler.as_ref());
    let edges = Edges::new(mesh);
    for (k, cover) in covers.iter().enumerate() {
        let m = &ctx.markings()[k];
        if cover.iter().all(|c| *c <= 0.5) {
            continue;
        }
        if !checks.follow_part_boundaries && has_parts {
            decal_cut(&graph, &edges, m, cover, checks, &mut out);
        }
        if !m.multi && has_parts {
            fragmented(&graph, &edges, m, cover, checks, &mut out);
        }
        contrast(ctx, &graph, k, cover, checks, &mut out);
    }
    seams(&graph, &edges, baked, checks, &mut out);
    roughness(&graph, baked, checks, &mut out);
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

// ---------------------------------------------------------------- mesh helpers

struct Tri {
    idx: [usize; 3],
    centroid: V3,
    normal: V3,
    /// The part most of the triangle's vertices belong to, when the mesh has a part channel.
    part: Option<u16>,
    tissue: Tissue,
}

fn triangles(mesh: &MeshData) -> Vec<Tri> {
    let has_parts = crate::parts::has_part_channel(mesh);
    let has_normals = mesh.normals.len() == mesh.positions.len();
    let has_tissue = mesh.tissue.len() == mesh.positions.len();
    mesh.indices
        .chunks_exact(3)
        .map(|t| {
            let idx = [t[0] as usize, t[1] as usize, t[2] as usize];
            let p = idx.map(|i| mesh.positions[i]);
            let centroid = scale3(add3(add3(p[0], p[1]), p[2]), 1.0 / 3.0);
            let normal = if has_normals {
                normalize_or(add3(add3(mesh.normals[idx[0]], mesh.normals[idx[1]]), mesh.normals[idx[2]]), [0.0, 1.0, 0.0])
            } else {
                normalize_or(cross(sub3(p[1], p[0]), sub3(p[2], p[0])), [0.0, 1.0, 0.0])
            };
            let part = has_parts.then(|| {
                let v = idx.map(|i| mesh.vertex_part[i]);
                if v[1] == v[2] {
                    v[1]
                } else {
                    v[0]
                }
            });
            let tissue = if has_tissue { Tissue::from_index(mesh.tissue[idx[0]]) } else { Tissue::Soft };
            Tri { idx, centroid, normal, part, tissue }
        })
        .collect()
}

struct Mesh<'a> {
    mesh: &'a MeshData,
    tris: &'a [Tri],
}

impl Mesh<'_> {
    fn subject(&self, part: Option<u16>) -> Subject {
        part.and_then(|p| self.mesh.part_ids.get(p as usize)).and_then(|s| PartId::new(s.clone()).ok()).map_or(Subject::Design, Subject::Part)
    }
    fn part_id(&self, part: u16) -> &str {
        self.mesh.part_ids.get(part as usize).map(String::as_str).unwrap_or("")
    }
    /// Parts at natural material breaks (eyes, nose, mouth, claws) where a colour change is the
    /// feature itself.
    fn is_feature(&self, part: u16) -> bool {
        let id = self.part_id(part);
        ["eye", "nose", "mouth", "claw", "hoof", "tooth", "lid"].iter().any(|k| id.contains(k))
    }
}

/// An edge's length and the `(triangle, local edge)` entries on it.
type EdgeUse = (f32, Vec<(u32, u8)>);

/// Welded edges with the triangles on them.
struct Edges {
    /// Keyed by `(welded a, welded b)` with `a < b`.
    map: BTreeMap<(u32, u32), EdgeUse>,
}

impl Edges {
    fn new(mesh: &MeshData) -> Edges {
        let (canon, _) = weld(&mesh.positions);
        let mut map: BTreeMap<(u32, u32), EdgeUse> = BTreeMap::new();
        for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
            for e in 0..3 {
                let (a, b) = (tri[e] as usize, tri[(e + 1) % 3] as usize);
                let (ca, cb) = (canon[a], canon[b]);
                if ca == cb {
                    continue;
                }
                let key = (ca.min(cb), ca.max(cb));
                let len = dist(mesh.positions[a], mesh.positions[b]);
                map.entry(key).or_insert_with(|| (len, Vec::new())).1.push((t as u32, e as u8));
            }
        }
        Edges { map }
    }

    /// Edges shared by exactly two triangles.
    fn pairs(&self) -> impl Iterator<Item = (f32, usize, usize)> + '_ {
        self.map.values().filter(|(_, l)| l.len() == 2).map(|(len, l)| (*len, l[0].0 as usize, l[1].0 as usize))
    }
}

/// Coverage `0..1` of every marking element at every triangle's centroid.
fn element_covers(ctx: &MaterialContext, g: &Mesh, sampler: Option<&PartSampler>) -> Vec<Vec<f32>> {
    let k = ctx.markings().len();
    let mut out = vec![Vec::with_capacity(g.tris.len()); k];
    for t in g.tris {
        let pf = sampler.map(|s| s.field(t.idx, [1.0 / 3.0; 3]));
        for (j, col) in out.iter_mut().enumerate() {
            col.push(ctx.marking_cover(j, t.centroid, t.normal, pf.as_ref()));
        }
    }
    out
}

fn recommend_surface(m: &MarkingF, key_tail: &str, value: f32) -> Vec<RevisionOp> {
    vec![RevisionOp::SetSurface { key: format!("marking.{}.{key_tail}", m.program.name()), value: serde_json::json!(value) }]
}

fn describe(m: &MarkingF) -> &'static str {
    m.program.name()
}

// ---------------------------------------------------------------- decal cut

/// A marking boundary that coincides with a part boundary over a long stretch.
fn decal_cut(g: &Mesh, edges: &Edges, m: &MarkingF, cover: &[f32], checks: &SurfaceChecks, out: &mut Vec<Finding>) {
    let (mut total, mut along) = (0.0f32, 0.0f32);
    // Length along part boundaries by the part on the covered side.
    let mut by_part: BTreeMap<u16, f32> = BTreeMap::new();
    for (len, a, b) in edges.pairs() {
        let (ca, cb) = (cover[a] > 0.5, cover[b] > 0.5);
        if ca == cb {
            continue;
        }
        total += len;
        let (Some(pa), Some(pb)) = (g.tris[a].part, g.tris[b].part) else { continue };
        if pa == pb || g.is_feature(pa) || g.is_feature(pb) {
            continue;
        }
        along += len;
        *by_part.entry(if ca { pa } else { pb }).or_insert(0.0) += len;
    }
    if total <= 0.0 {
        return;
    }
    let share = along / total;
    if along < checks.decal_min_length || share < checks.decal_min_fraction {
        return;
    }
    let Some((&part, _)) = by_part.iter().max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0))) else { return };
    let name = describe(m);
    let validator = format!("surface.decal_cut.{name}");
    let subject = g.subject(Some(part));
    let mut f = Finding::deterministic(&validator, subject, Category::Surface, Severity::Warning)
        .summary(format!(
            "The {name} marking ends exactly at the boundary of {}: {:.0}% of its edge ({:.2} m) runs along part boundaries, so it reads as a decal cut.",
            g.part_id(part),
            100.0 * share,
            along
        ))
        .evidence(Evidence::measured("marking_edge_on_part_boundary_share", share, Band(0.0, checks.decal_min_fraction)))
        .evidence(Evidence::measured("marking_edge_on_part_boundary_length_m", along, Band(0.0, checks.decal_min_length)))
        .violating("surface.marking_edges_inside_parts");
    if let Subject::Part(p) = &f.subject {
        let p = p.clone();
        f = f.scope_part(&p);
    }
    if m.program == crate::marking::Program::Ears {
        f = f.recommend(recommend_surface(m, "fade", 0.14));
    }
    out.push(f);
}

// ---------------------------------------------------------------- fragmented elements

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        parent[x as usize] = parent[parent[x as usize] as usize];
        x = parent[x as usize];
    }
    x
}

/// An element meant to be one shape that splits into disconnected islands on one part.
fn fragmented(g: &Mesh, edges: &Edges, m: &MarkingF, cover: &[f32], checks: &SurfaceChecks, out: &mut Vec<Finding>) {
    let nt = g.tris.len();
    let mut parent: Vec<u32> = (0..nt as u32).collect();
    for (_, a, b) in edges.pairs() {
        if cover[a] > 0.5 && cover[b] > 0.5 && g.tris[a].part == g.tris[b].part {
            let (ra, rb) = (find(&mut parent, a as u32), find(&mut parent, b as u32));
            if ra != rb {
                parent[ra.max(rb) as usize] = ra.min(rb);
            }
        }
    }
    // Island sizes per part.
    let mut sizes: BTreeMap<u32, (u16, usize)> = BTreeMap::new();
    for (t, c) in cover.iter().enumerate().take(nt) {
        if *c > 0.5 {
            let Some(part) = g.tris[t].part else { continue };
            let r = find(&mut parent, t as u32);
            sizes.entry(r).or_insert((part, 0)).1 += 1;
        }
    }
    let mut per_part: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for (part, size) in sizes.values() {
        per_part.entry(*part).or_default().push(*size);
    }
    let name = describe(m);
    for (part, mut list) in per_part {
        list.sort_unstable_by(|a, b| b.cmp(a));
        let largest = list[0];
        let floor = checks.island_min_triangles.max((0.08 * largest as f32).ceil() as usize);
        let islands: Vec<usize> = list.iter().copied().filter(|s| *s >= floor).collect();
        if islands.len() < 2 || g.is_feature(part) {
            continue;
        }
        let validator = format!("surface.fragmented.{name}");
        let share = islands[1] as f32 / largest as f32;
        let mut f = Finding::deterministic(&validator, g.subject(Some(part)), Category::Surface, Severity::Warning)
            .summary(format!("The {name} marking is meant to be one shape but covers {} separate islands on {}.", islands.len(), g.part_id(part)))
            .evidence(Evidence::measured("islands", islands.len() as f32, Band(1.0, 1.0)))
            .evidence(Evidence::measured("second_island_share_of_largest", share, Band(0.0, 0.08)))
            .evidence(Evidence::note(format!("island sizes in triangles: {islands:?}")))
            .violating("surface.marking_is_one_shape");
        if let Subject::Part(p) = &f.subject {
            let p = p.clone();
            f = f.scope_part(&p);
        }
        f = f.recommend(recommend_surface(m, "strength", (m.strength + 0.1).min(1.0)));
        out.push(f);
    }
}

// ---------------------------------------------------------------- contrast

/// A marking whose value contrast against the coat is outside the profile's range.
fn contrast(ctx: &MaterialContext, g: &Mesh, k: usize, cover: &[f32], checks: &SurfaceChecks, out: &mut Vec<Finding>) {
    let m = &ctx.markings()[k];
    let base = ctx.base_color();
    let paint = ctx.marking_colour_over_base(k);
    let value = (luma(paint) - luma(base)).abs();
    let Band(lo, hi) = checks.contrast;
    if value >= lo - 0.005 && value <= hi + 0.005 {
        return;
    }
    // The part the element covers most.
    let mut by_part: BTreeMap<u16, usize> = BTreeMap::new();
    for (t, c) in g.tris.iter().zip(cover) {
        if *c > 0.5 {
            if let Some(p) = t.part {
                *by_part.entry(p).or_insert(0) += 1;
            }
        }
    }
    let anchor = by_part.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map(|(p, _)| *p);
    let name = describe(m);
    let validator = format!("surface.contrast.{name}");
    let mut f = Finding::deterministic(&validator, g.subject(anchor), Category::Surface, Severity::Warning)
        .summary(format!("The {name} marking has a value contrast of {value:.2} against the coat, outside the profile's range {lo:.2} to {hi:.2}."))
        .evidence(Evidence::measured("marking_value_contrast", value, checks.contrast))
        .violating("surface.marking_contrast");
    if let Subject::Part(p) = &f.subject {
        let p = p.clone();
        f = f.scope_part(&p);
    }
    if value > hi {
        f = f.recommend(vec![RevisionOp::SetSurface { key: "color.accent_contrast".to_string(), value: serde_json::json!(hi) }]);
    }
    out.push(f);
}

// ---------------------------------------------------------------- UV seams

fn texel(img: &TextureImage, uv: [f32; 2]) -> Option<[f32; 3]> {
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || !uv[0].is_finite() || !uv[1].is_finite() {
        return None;
    }
    // Bilinear at the exact point: both sides of a seam are one place on the surface.
    let (fx, fy) = ((uv[0] * w as f32 - 0.5).max(0.0), (uv[1] * h as f32 - 0.5).max(0.0));
    let (x0, y0) = ((fx.floor() as usize).min(w - 1), (fy.floor() as usize).min(h - 1));
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    if (y1 * w + x1) * 4 + 2 >= img.rgba.len() {
        return None;
    }
    let at = |x: usize, y: usize, c: usize| img.rgba[(y * w + x) * 4 + c] as f32 / 255.0;
    Some([0, 1, 2].map(|c| {
        let top = at(x0, y0, c) * (1.0 - tx) + at(x1, y0, c) * tx;
        let bot = at(x0, y1, c) * (1.0 - tx) + at(x1, y1, c) * tx;
        top * (1.0 - ty) + bot * ty
    }))
}

/// Colour discontinuities across UV seams: the two sides of a seam edge are one place on the
/// surface, so the baked colour just inside each side must agree.
fn seams(g: &Mesh, edges: &Edges, baked: &BakedTextures, checks: &SurfaceChecks, out: &mut Vec<Finding>) {
    let mesh = g.mesh;
    if mesh.uvs.len() != mesh.positions.len() || baked.base_color.width == 0 {
        return;
    }
    // Per part: samples, samples over the jump, summed jump, largest jump.
    let mut acc: BTreeMap<Option<u16>, (usize, usize, f32, f32)> = BTreeMap::new();
    let (canon, _) = weld(&mesh.positions);
    for (_, list) in edges.map.values().filter(|(_, l)| l.len() == 2) {
        // Both entries must name the same welded edge through different vertex indices.
        let side = |(t, e): (u32, u8)| -> ([usize; 2], usize) {
            let tri = &g.tris[t as usize];
            ([tri.idx[e as usize], tri.idx[(e as usize + 1) % 3]], tri.idx[(e as usize + 2) % 3])
        };
        let ((a, _), (b, _)) = (side(list[0]), side(list[1]));
        let same_indices = (a[0] == b[0] && a[1] == b[1]) || (a[0] == b[1] && a[1] == b[0]);
        if same_indices {
            continue;
        }
        // Order side b so that its ends correspond to side a's.
        let b = if canon[a[0]] == canon[b[0]] { b } else { [b[1], b[0]] };
        let entry = acc.entry(g.tris[list[0].0 as usize].part).or_insert((0, 0, 0.0, 0.0));
        for s in [0.15f32, 0.35, 0.5, 0.65, 0.85] {
            let at = |e: [usize; 2]| {
                let (u0, u1) = (mesh.uvs[e[0]], mesh.uvs[e[1]]);
                [u0[0] + (u1[0] - u0[0]) * s, u0[1] + (u1[1] - u0[1]) * s]
            };
            let (uva, uvb) = (at(a), at(b));
            let (Some(ca), Some(cb)) = (texel(&baked.base_color, uva), texel(&baked.base_color, uvb)) else { continue };
            let jump = (0..3).map(|c| (ca[c] - cb[c]).abs()).fold(0.0f32, f32::max);
            // Texture finer than a texel differs between two samples a texel apart on either side
            // of a seam without being a discontinuity: a seam shows when the jump clearly exceeds
            // the colour's own texel-to-texel variation there.
            let texel_step = |uv: [f32; 2], c: [f32; 3]| -> f32 {
                let d = 1.0 / baked.base_color.width.max(1) as f32;
                [[d, 0.0], [-d, 0.0], [0.0, d], [0.0, -d]]
                    .iter()
                    .filter_map(|o| texel(&baked.base_color, [uv[0] + o[0], uv[1] + o[1]]))
                    .map(|n| (0..3).map(|k| (n[k] - c[k]).abs()).fold(0.0f32, f32::max))
                    .fold(0.0f32, f32::max)
            };
            let floor = texel_step(uva, ca).max(texel_step(uvb, cb));
            entry.0 += 1;
            entry.1 += (jump > checks.seam_jump && jump > 1.5 * floor) as usize;
            entry.2 += jump;
            entry.3 = entry.3.max(jump);
        }
    }
    for (part, (n, over, sum, worst)) in acc {
        if n < 8 {
            continue;
        }
        let share = over as f32 / n as f32;
        if share < checks.seam_share {
            continue;
        }
        let mut f = Finding::deterministic("surface.seam", g.subject(part), Category::Surface, Severity::Warning)
            .summary(format!(
                "Colour jumps across UV seams on {}: {:.0}% of {n} samples differ by more than {:.2}.",
                part.map_or("the mesh", |p| g.part_id(p)),
                100.0 * share,
                checks.seam_jump
            ))
            .evidence(Evidence::measured("seam_samples_over_jump_share", share, Band(0.0, checks.seam_share)))
            .evidence(Evidence::measured("seam_mean_jump", sum / n as f32, Band(0.0, checks.seam_jump)))
            .evidence(Evidence::measured("seam_max_jump", worst, Band(0.0, checks.seam_jump)))
            .violating("surface.no_seam_discontinuity");
        if let Subject::Part(p) = &f.subject {
            let p = p.clone();
            f = f.scope_part(&p);
        }
        out.push(f);
    }
}

// ---------------------------------------------------------------- roughness

fn tissue_name(t: Tissue) -> String {
    format!("{t:?}").to_lowercase()
}

fn roughness_key(t: Tissue) -> Option<&'static str> {
    match t {
        Tissue::Soft | Tissue::Muscle | Tissue::Fat | Tissue::Bone | Tissue::Fur => Some("material.coat_roughness"),
        Tissue::Keratin => Some("material.keratin_roughness"),
        Tissue::Pad => Some("material.pad_roughness"),
        Tissue::Cartilage => Some("material.cartilage_roughness"),
        Tissue::Membrane => Some("material.membrane_roughness"),
        _ => None,
    }
}

/// Baked roughness outside the profile's convention per tissue.
fn roughness(g: &Mesh, baked: &BakedTextures, checks: &SurfaceChecks, out: &mut Vec<Finding>) {
    let mesh = g.mesh;
    let img = &baked.metallic_roughness;
    if mesh.uvs.len() != mesh.positions.len() || img.width == 0 || checks.roughness.is_empty() {
        return;
    }
    let su = img.width as usize;
    let sz = su as f64;
    // Per tissue: texels, sum, texels outside the band (beyond a small tolerance) and the same per part.
    struct Acc {
        n: usize,
        sum: f64,
        outside: usize,
        by_part: BTreeMap<Option<u16>, usize>,
    }
    let mut acc: BTreeMap<Tissue, Acc> = BTreeMap::new();
    for tri in g.tris {
        let Some(&Band(lo, hi)) = checks.roughness.get(&tri.tissue) else { continue };
        let uv = tri.idx.map(|i| [mesh.uvs[i][0] as f64 * sz, mesh.uvs[i][1] as f64 * sz]);
        if uv.iter().any(|u| !u[0].is_finite() || !u[1].is_finite()) {
            continue;
        }
        let area = (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1]) - (uv[1][1] - uv[0][1]) * (uv[2][0] - uv[0][0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let lo_x = uv.iter().map(|u| u[0]).fold(f64::MAX, f64::min).floor().max(0.0) as usize;
        let hi_x = (uv.iter().map(|u| u[0]).fold(f64::MIN, f64::max).ceil().max(0.0) as usize).min(su - 1);
        let lo_y = uv.iter().map(|u| u[1]).fold(f64::MAX, f64::min).floor().max(0.0) as usize;
        let hi_y = (uv.iter().map(|u| u[1]).fold(f64::MIN, f64::max).ceil().max(0.0) as usize).min(img.height as usize - 1);
        let entry = acc.entry(tri.tissue).or_insert_with(|| Acc { n: 0, sum: 0.0, outside: 0, by_part: BTreeMap::new() });
        for y in lo_y..=hi_y {
            for x in lo_x..=hi_x {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let w0 = ((uv[1][0] - px) * (uv[2][1] - py) - (uv[1][1] - py) * (uv[2][0] - px)) / area;
                let w1 = ((uv[2][0] - px) * (uv[0][1] - py) - (uv[2][1] - py) * (uv[0][0] - px)) / area;
                if w0 < 0.0 || w1 < 0.0 || w0 + w1 > 1.0 {
                    continue;
                }
                let o = (y * su + x) * 4;
                let r = img.rgba[o + 1] as f32 / 255.0;
                entry.n += 1;
                entry.sum += r as f64;
                if r < lo - 0.05 || r > hi + 0.05 {
                    entry.outside += 1;
                    *entry.by_part.entry(tri.part).or_insert(0) += 1;
                }
            }
        }
    }
    for (tissue, a) in acc {
        if a.n < 16 {
            continue;
        }
        let Band(lo, hi) = checks.roughness[&tissue];
        let mean = (a.sum / a.n as f64) as f32;
        let share = a.outside as f32 / a.n as f32;
        if (mean >= lo - 0.02 && mean <= hi + 0.02) && share <= 0.2 {
            continue;
        }
        let part = a.by_part.iter().max_by(|x, y| x.1.cmp(y.1).then(y.0.cmp(x.0))).map(|(p, _)| *p).unwrap_or(None);
        let name = tissue_name(tissue);
        let mut f = Finding::deterministic(&format!("surface.roughness.{name}"), g.subject(part), Category::Surface, Severity::Warning)
            .summary(format!("Baked {name} roughness averages {mean:.2} with {:.0}% of texels outside the profile's {lo:.2} to {hi:.2}.", 100.0 * share))
            .evidence(Evidence::measured("mean_roughness", mean, Band(lo, hi)))
            .evidence(Evidence::measured("texels_outside_band_share", share, Band(0.0, 0.2)))
            .violating("surface.roughness_convention");
        if let Subject::Part(p) = &f.subject {
            let p = p.clone();
            f = f.scope_part(&p);
        }
        if let Some(key) = roughness_key(tissue) {
            f = f.recommend(vec![RevisionOp::SetSurface { key: key.to_string(), value: serde_json::json!(0.5 * (lo + hi)) }]);
        }
        out.push(f);
    }
}
