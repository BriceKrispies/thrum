//! `thrum-gen-mesh`: procedural surface synthesis.
//!
//! Turns an [`AnatomyGraph`] into one closed, connected, organic triangle mesh
//! followed by its analytic parts:
//!
//! 1. an implicit field built from one smooth swept volume with shaped
//!    sections per anatomy node and the masses bound to it, composed along the
//!    anatomy hierarchy ([`MeshField`]);
//! 2. an exterior flood fill of the sampling grid, so no enclosed cavity can
//!    form, then marching tetrahedra, which yields a closed 2-manifold with
//!    edge-welded vertices;
//! 3. cleanup and fairing (edge collapse and flips under the link condition,
//!    projection onto the isosurface, tangential Taubin smoothing);
//! 4. attributes: field-gradient normals, anatomical regions, tissue,
//!    material zone and surface flow from the dominant primitive;
//! 5. analytic parts (eyes, lids, claws, hooves, teeth), each a closed
//!    component appended after the surface;
//! 6. a UV atlas with one cylindrical chart per node plus planar cap charts and
//!    one chart per part;
//! 7. tangents from UV derivatives.
//!
//! A head with landmarks is instead built from a fixed-topology quad cage
//! (`head.v1`, [`head_cage`]): loops snapped to the landmarks, other vertices
//! projected onto the head field, two levels of Catmull-Clark subdivision
//! ([`subdiv`]) and a strip stitching it to the body's grid surface at the neck.
//!
//! A graph with a designed body form (`AnatomyGraph.form`, docs/organism.md
//! section 13) is instead built as one fixed-topology quad cage (`body.v1`,
//! [`body_cage`]) joined ring to ring with the head cage and subdivided with it;
//! no field is extracted. A graph without a form keeps the field path above and
//! notes `mesh.body_form_missing`.
//!
//! Everything runs on one thread with fixed iteration orders, so the same
//! graph always yields a bit-identical mesh.

// Negated comparisons are used on purpose: they also reject NaN.
#![allow(clippy::needless_range_loop, clippy::too_many_arguments, clippy::type_complexity, clippy::neg_cmp_op_on_partial_ord)]

pub mod analysis;
mod body;
mod body_mesh;
mod cage;
mod cleanup;
mod extract;
mod face_cage;
mod field;
mod head;
mod loft;
mod morph;
mod mouth;
mod partid;
mod parts;
mod sculpt;
pub mod subdiv;
mod uv;
mod validate;

pub use body::{
    BodyCage, BodyChainCage, BodyJunction, BODY_ID, END_DOME_RINGS, LIMB_COLUMNS, LIMB_PATCH, LIMB_PATCH_ALT, LIMB_RINGS, REAR_RINGS, TAIL_COLUMNS, TAIL_RINGS,
    TRUNK_COLUMNS, TRUNK_RINGS,
};
pub use body_mesh::BodyCageResult;
pub use cage::{HeadFrame, CAGE_ID, COLS as CAGE_COLUMNS, RINGS as CAGE_RINGS};
pub use field::{cell_size, smooth_min, MeshField, THIN_FEATURE_CELLS};
pub use head::{HeadCage, HeadCageResult};
pub use morph::morph_names;
pub use parts::{eyelid_closing_angle, EYELID_INNER, EYELID_THICKNESS};
pub use uv::{ChartKind, UvChart, UV_GUTTER};
pub use validate::{surface_intersections, validate_mesh, SELF_INTERSECTION_PAIR_BUDGET, THIN_TEST_BUDGET, THIN_THRESHOLD};

use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{AnatomyGraph, Diagnostic, MeshData, MeshPart, MeshQuality, MorphTarget, OntogenError, Result, Severity};

/// What happened while synthesising a mesh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MeshStats {
    pub quality: MeshQuality,
    /// Grid cell size in metres.
    pub cell_size: f32,
    /// Grid vertex counts along x, y, z.
    pub grid_dims: [u32; 3],
    /// Nodes whose sections (or blobs) were thickened to the stability minimum.
    pub thickened_nodes: Vec<String>,
    /// Triangles produced by the extractor, before cleanup.
    pub extracted_triangles: u32,
    /// Grid samples inside enclosed pockets that the exterior flood fill turned inside.
    pub filled_pocket_samples: u32,
    pub collapsed_edges: u32,
    pub flipped_edges: u32,
    /// Inverted components (enclosed cavities) removed, and the triangles they held. The
    /// exterior flood fill prevents them, so this stays zero unless cleanup creates one.
    pub dropped_components: u32,
    pub dropped_triangles: u32,
    /// Tiny detached islands of the grid surface (under a few cells of volume) that cleanup
    /// removed, and the triangles they held.
    #[serde(default)]
    pub dropped_islands: u32,
    #[serde(default)]
    pub dropped_island_triangles: u32,
    /// UV charts in atlas order.
    pub charts: Vec<UvChart>,
    /// Chart index of every output vertex, parts included.
    pub vertex_chart: Vec<u32>,
    /// Notes and warnings about how the mesh was made (`mesh.body_form_missing`,
    /// `mesh.body_cage_fallback`, `mesh.head_cage_fallback`).
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// Synthesize the bind-pose mesh of an anatomy graph.
pub fn synthesize_mesh(graph: &AnatomyGraph, quality: MeshQuality) -> Result<MeshData> {
    synthesize_mesh_with_stats(graph, quality).map(|(m, _)| m)
}

/// Signed distance-like value of the graph's composed field at `p`, negative
/// inside. This is the field without thin-feature stabilisation; see
/// [`MeshField::new`] for the field a given quality level meshes.
pub fn field_distance(graph: &AnatomyGraph, p: [f32; 3]) -> f32 {
    MeshField::exact(graph).distance(p)
}

fn check_graph(graph: &AnatomyGraph) -> Result<()> {
    if graph.nodes.is_empty() {
        return Err(OntogenError::new("mesh.empty_graph", "the anatomy graph has no nodes").hint("compile the anatomy first"));
    }
    if graph.nodes.len() > u16::MAX as usize {
        return Err(OntogenError::new("mesh.too_many_nodes", format!("{} nodes exceed the 65535 region limit", graph.nodes.len())));
    }
    let finite = |v: &[f32]| v.iter().all(|x| x.is_finite());
    for n in &graph.nodes {
        if n.segments.is_empty() {
            return Err(OntogenError::new("mesh.invalid_node", format!("node `{}` has no segments", n.id))
                .subject(n.id.clone())
                .hint("every anatomy node needs a chain of at least one segment"));
        }
        for s in &n.segments {
            let ok = finite(&s.start) && finite(&s.end) && finite(&s.up) && finite(&s.radii_start) && finite(&s.radii_end);
            if !ok {
                return Err(OntogenError::new("mesh.non_finite_input", format!("segment `{}` has non-finite values", s.id))
                    .subjects([n.id.clone(), s.id.clone()])
                    .hint("check the anatomy compilation for NaN or infinite dimensions"));
            }
            if s.radii_start.iter().chain(s.radii_end.iter()).any(|r| *r <= 0.0) {
                return Err(OntogenError::new("mesh.invalid_radius", format!("segment `{}` has a non-positive radius", s.id))
                    .subjects([n.id.clone(), s.id.clone()])
                    .hint("segment radii must be positive"));
            }
        }
        for b in &n.blobs {
            let ok = finite(&b.center) && finite(&b.radii) && b.axes.iter().all(|a| finite(a)) && b.blend.is_finite();
            if !ok || b.radii.iter().any(|r| *r <= 0.0) {
                return Err(OntogenError::new("mesh.invalid_blob", format!("blob `{}` of node `{}` is malformed", b.name, n.id))
                    .subject(n.id.clone())
                    .hint("blob radii must be positive and all values finite"));
            }
            if let Some(m) = &b.bind2 {
                let bound = graph.node(&m.node).is_some_and(|o| (m.segment as usize) < o.segments.len());
                if !bound {
                    return Err(OntogenError::new(
                        "mesh.invalid_blob",
                        format!("mass `{}` of node `{}` is bound to missing bone {}#{}", b.name, n.id, m.node, m.segment),
                    )
                    .subjects([n.id.clone(), m.node.clone()])
                    .hint("a second binding must name a node of the same graph and one of its segments"));
                }
            }
        }
        let mut names = BTreeSet::new();
        for part in &n.parts {
            parts::check_part(&n.id, n.segments.len(), part)?;
            if !names.insert(part.name.as_str()) {
                return Err(OntogenError::new("mesh.invalid_part", format!("node `{}` has two parts named `{}`", n.id, part.name))
                    .subjects([n.id.clone(), format!("{}:{}", n.id, part.name)])
                    .hint("part names must be unique within their node"));
            }
        }
        if !n.blend.is_finite() || n.blend < 0.0 {
            return Err(OntogenError::new("mesh.invalid_blend", format!("node `{}` has an invalid blend radius", n.id))
                .subject(n.id.clone())
                .hint("blend must be a finite, non-negative length"));
        }
        if let Some(p) = &n.parent {
            if graph.node_index(p).is_none() {
                return Err(OntogenError::new("mesh.unknown_parent", format!("node `{}` names unknown parent `{p}`", n.id))
                    .subjects([n.id.clone(), p.clone()])
                    .hint("parents must be nodes of the same graph"));
            }
        }
    }
    Ok(())
}

/// Like [`synthesize_mesh`], also returning statistics and the UV chart layout.
///
/// When the graph has a head with landmarks, the head is built from the fixed-topology cage
/// ([`head_cage`]) and stitched to the grid surface of the body. If that fails any internal
/// check, the all-implicit path is used and `MeshStats::diagnostics` carries the warning
/// `mesh.head_cage_fallback`.
pub fn synthesize_mesh_with_stats(graph: &AnatomyGraph, quality: MeshQuality) -> Result<(MeshData, MeshStats)> {
    check_graph(graph)?;
    let note = match graph.form.as_ref() {
        Some(form) => match body_mesh::synthesize(graph, quality, form) {
            Ok(r) => return Ok(r),
            Err(e) => {
                Diagnostic::warning("mesh.body_cage_fallback", format!("the body was meshed from the mass field instead of its designed form: {}", e.message))
                    .subject("body")
                    .hint("check the body form's chains and sections")
            }
        },
        None => Diagnostic::info("mesh.body_form_missing", "the graph has no designed body form; the body was meshed from the mass field")
            .subject("body")
            .hint("declare archetype forms in the species so anatomy emits a body form"),
    };
    let (mesh, mut stats) = synthesize_field_body(graph, quality)?;
    stats.diagnostics.push(note);
    Ok((mesh, stats))
}

/// The body cage of a graph with a designed body form (`body.v1`, joined to the head cage when
/// the head is caged) and its two-level subdivision. `Ok(None)` when the graph has no form; an
/// error when the form cannot be caged (synthesis then falls back to the field).
pub fn body_cage(graph: &AnatomyGraph, quality: MeshQuality) -> Result<Option<BodyCageResult>> {
    check_graph(graph)?;
    body_mesh::body_cage(graph, quality)
}

/// The field path: the body extracted from the mass field, the head caged when possible.
fn synthesize_field_body(graph: &AnatomyGraph, quality: MeshQuality) -> Result<(MeshData, MeshStats)> {
    let field = MeshField::new(graph, quality);
    let frame = extract::frame_for(&field)?;
    let mut cache: Option<head::SampleCache> = None;
    let attempt = match cage::inputs(graph) {
        Ok(None) => return synthesize_implicit(graph, quality, &field, frame, None),
        Ok(Some(inputs)) => synthesize_with_head(graph, quality, inputs, &field, frame, &mut cache),
        Err(e) => Err(e),
    };
    match attempt {
        Ok(r) => Ok(r),
        Err(e) => {
            // The body was already sampled: only the head region and the neck are sampled again.
            let reuse = cache.as_ref().map(|c| extract::Reuse { samples: &c.samples, differ: &c.differ });
            let (mesh, mut stats) = synthesize_implicit(graph, quality, &field, frame, reuse)?;
            stats.diagnostics.push(
                Diagnostic::warning("mesh.head_cage_fallback", format!("the head was meshed from the field instead of the cage: {}", e.message))
                    .subject("head")
                    .hint("check the head landmarks and the eyeball part"),
            );
            Ok((mesh, stats))
        }
    }
}

/// The fixed-topology head cage of a graph and its two-level subdivision, for packages that
/// compute deltas on the cage (face blend shapes). `Ok(None)` when the graph has no head or
/// no landmarks; an error when the head cannot be caged (synthesis then falls back).
pub fn head_cage(graph: &AnatomyGraph, quality: MeshQuality) -> Result<Option<HeadCageResult>> {
    check_graph(graph)?;
    let Some(inputs) = cage::inputs(graph)? else { return Ok(None) };
    let prep = head::prepare(graph, quality, inputs)?;
    Ok(Some(head::public_result(&prep)))
}

/// The sculpt stack a head is built with (the archetype's default stack with the graph's
/// sculpt edits applied), the cage groups its operators can address, and the edits that were
/// skipped. `Ok(None)` when the head has no face cage (`head.v1` heads have no stack).
pub fn head_sculpt(graph: &AnatomyGraph, quality: MeshQuality) -> Result<Option<HeadSculpt>> {
    check_graph(graph)?;
    let Some(inputs) = cage::inputs(graph)? else { return Ok(None) };
    if !face_cage::selected(graph) {
        return Ok(None);
    }
    let base = head::prepare_base(graph, quality, inputs)?;
    let topology = base.cage.id.to_string();
    let groups = base.cage.groups.keys().cloned().collect();
    Ok(base.cage.sculpt.map(|run| HeadSculpt {
        topology,
        stack: run.stack,
        groups,
        landmarks: run.landmarks.keys().cloned().collect(),
        head_width: run.hw,
        skipped: run.notes,
    }))
}

/// A head's sculpt stack as [`head_sculpt`] reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeadSculpt {
    pub topology: String,
    pub stack: thrum_gen_core::sculpt::SculptStack,
    /// Cage groups an operator's region can name (sided groups end in `.left`/`.right`).
    pub groups: Vec<String>,
    /// Landmarks an operator's region can name.
    pub landmarks: Vec<String>,
    /// Metres per head width (the unit of every length in the stack).
    pub head_width: f32,
    /// Edits that addressed no operator or were malformed.
    pub skipped: Vec<String>,
}

fn synthesize_implicit(
    graph: &AnatomyGraph,
    quality: MeshQuality,
    field: &MeshField,
    frame: extract::GridFrame,
    reuse: Option<extract::Reuse>,
) -> Result<(MeshData, MeshStats)> {
    let ex = extract::polygonize(&extract::sample(field, frame, reuse));
    let extracted = ex.triangles.len() as u32;
    let mut pos = ex.positions;
    let mut tris = ex.triangles;
    let clean = cleanup::clean(field, &mut pos, &mut tris)?;
    if tris.is_empty() {
        return Err(OntogenError::new("mesh.empty_surface", "the field produced no surface").hint("the anatomy graph's volumes may be degenerate"));
    }
    let parts = parts::build_parts(graph, quality, false)?;
    assemble(Assembly {
        graph,
        quality,
        attr: field,
        pos,
        tris,
        attachments: Vec::new(),
        parts,
        head: None,
        dims: ex.dims,
        filled_pockets: ex.filled_pockets,
        extracted,
        clean,
    })
}

fn synthesize_with_head(
    graph: &AnatomyGraph,
    quality: MeshQuality,
    inputs: cage::HeadInputs,
    field: &MeshField,
    frame: extract::GridFrame,
    cache: &mut Option<head::SampleCache>,
) -> Result<(MeshData, MeshStats)> {
    let prep = head::prepare(graph, quality, inputs)?;
    let adjusted = prep.cage.adjusted;
    // The open mouth's tongue and teeth, posed with the jaw.
    let mouth_parts = match prep.sub.jaw.as_ref() {
        Some(jaw) => {
            let nh = prep.cage.positions.len() as u32;
            let st = &prep.sub.stencils;
            let is_head = |k: usize| st[k].iter().all(|&(v, _)| v < nh);
            mouth::build_parts(graph, &prep.cage, jaw, &prep.sub.faces, &is_head, (prep.inputs.head, prep.inputs.jaw), quality)
        }
        None => Vec::new(),
    };
    let run = head::run(graph, quality, prep, field, frame, cache)?;
    let mut parts = parts::build_parts(graph, quality, true)?;
    parts.extend(mouth_parts);
    let strays = run.body.strays;
    let head::HeadRun { body, chart, attr } = run;
    let attachments = body
        .attachments
        .iter()
        .map(|(n, r)| {
            let node = &graph.nodes[*n];
            (format!("{}:surface", node.id), node.segments.first().map(|s| s.id.clone()).unwrap_or_default(), r.clone())
        })
        .collect();
    let (mesh, stats) = assemble(Assembly {
        graph,
        quality,
        attr: &attr,
        pos: body.pos,
        tris: body.tris,
        attachments,
        parts: parts.clone(),
        head: Some(chart),
        dims: body.dims,
        filled_pockets: body.filled_pockets,
        extracted: body.extracted,
        clean: body.clean,
    })?;
    let mut mesh = mesh;
    mouth::extend_morphs(&mut mesh, &parts);
    let mut stats = stats;
    if adjusted {
        stats.diagnostics.push(
            Diagnostic::info(
                "mesh.head_landmarks_adjusted",
                "the eye, mouth and nose landmarks crowd the head's tip; the head cage's rings were pulled in to fit",
            )
            .subject("head"),
        );
    }
    // Accept the stitched mesh only when it is a clean closed surface.
    let r = validate::validate_topology(&mesh);
    let expected = 1 + mesh.parts.len() + strays;
    let bad = r.boundary_edges
        + r.non_manifold_edges
        + r.non_manifold_vertices
        + r.inconsistent_winding
        + r.degenerate_triangles
        + r.invalid_normals
        + r.invalid_uvs
        + r.non_finite_attributes;
    if bad > 0 || r.connected_components as usize != expected {
        let codes: Vec<String> = r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| d.code.clone()).collect();
        return Err(OntogenError::new(
            "mesh.head_cage",
            format!("the stitched mesh failed validation ({}; {} components, expected {expected})", codes.join(", "), r.connected_components),
        ));
    }
    Ok((mesh, stats))
}

/// Inputs of the final assembly shared by both paths.
struct Assembly<'a> {
    graph: &'a AnatomyGraph,
    quality: MeshQuality,
    /// Field for normals, regions, tissue, zones and UV charts of the grid surface.
    attr: &'a MeshField,
    pos: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
    /// Grid components registered as parts: name, bone and triangle range.
    attachments: Vec<(String, String, std::ops::Range<usize>)>,
    parts: Vec<parts::BuiltPart>,
    head: Option<head::HeadChart>,
    dims: [u32; 3],
    filled_pockets: u32,
    extracted: u32,
    clean: cleanup::CleanStats,
}

fn assemble(a: Assembly) -> Result<(MeshData, MeshStats)> {
    let Assembly { graph, quality, attr: field, pos, tris, attachments, parts, head, dims, filled_pockets, extracted, clean: cs } = a;
    // Normals from the field gradient; region, tissue, zone and flow from the dominant primitive.
    let h = field.cell_size();
    let mut own = vec![0.0f32; field.node_count()];
    let fallback = cleanup::vertex_face_normals(&pos, &tris);
    let mut zone_table: BTreeMap<String, u16> = BTreeMap::new();
    let mut normals = Vec::with_capacity(pos.len());
    let mut regions = Vec::with_capacity(pos.len());
    let mut region_t = Vec::with_capacity(pos.len());
    let mut tissue = Vec::with_capacity(pos.len());
    let mut zone_of: Vec<String> = Vec::with_capacity(pos.len());
    let mut flow = Vec::with_capacity(pos.len());
    for (v, p) in pos.iter().enumerate() {
        let g = field.gradient_central(*p, 0.01 * h, &mut own).as_dvec3();
        let mut n = if g.is_finite() { g.normalize_or_zero() } else { glam::DVec3::ZERO };
        let f = fallback[v].as_dvec3();
        if n == glam::DVec3::ZERO || (f != glam::DVec3::ZERO && n.dot(f) < -0.5) {
            n = if f != glam::DVec3::ZERO { f.normalize() } else { glam::DVec3::Y };
        }
        let nf = [n.x as f32, n.y as f32, n.z as f32];
        normals.push(nf);
        let d = field.dominant(*p);
        regions.push(d.node as u16);
        region_t.push(d.t);
        tissue.push(field.tissue_of(&d).index());
        let z = field.zone_of(&d);
        zone_table.entry(z.clone()).or_insert(0);
        zone_of.push(z);
        flow.push(flow_direction(Vec3::from_array(nf), d.tangent, d.up));
    }
    for part in &parts {
        for z in &part.zones {
            zone_table.entry(z.clone()).or_insert(0);
        }
    }
    if let Some(hc) = &head {
        for z in &hc.zones {
            zone_table.entry(z.to_string()).or_insert(0);
        }
    }
    if zone_table.len() > u16::MAX as usize {
        return Err(OntogenError::new("mesh.too_many_zones", format!("{} material zones exceed the 65535 limit", zone_table.len())));
    }
    for (k, v) in zone_table.values_mut().enumerate() {
        *v = k as u16;
    }
    let zone_names: Vec<String> = zone_table.keys().cloned().collect();
    let zone_index = |z: &str| zone_table.get(z).copied().unwrap_or(0);

    let mut extra: Vec<uv::ExtraChart> = Vec::new();
    if let Some(hc) = &head {
        extra.push(uv::ExtraChart { node: hc.node, kind: ChartKind::Cage, uvs: &hc.uvs, tris: hc.tris.len() });
    }
    for p in &parts {
        extra.push(uv::ExtraChart { node: p.node, kind: ChartKind::Part, uvs: &p.uvs, tris: p.tris.len() });
    }
    let atlas = uv::build_atlas(field, &pos, &tris, &regions, &extra)?;
    let src = &atlas.source;
    // Semantic parts: grid surface vertices by their anatomy region, the head cage by its groups.
    let node_part_ids = partid::node_parts(graph);
    let mut interner = partid::Interner::default();
    let mut declared: BTreeSet<String> = BTreeSet::new();
    let surface_tag: Vec<u32> = regions
        .iter()
        .map(|&r| {
            let id = node_part_ids.get(r as usize).map_or("body", String::as_str);
            interner.id(id)
        })
        .collect();
    let mut tags: Vec<u32> = src.iter().map(|&v| surface_tag[v as usize]).collect();
    let mut positions: Vec<[f32; 3]> = src.iter().map(|&v| pos[v as usize].to_array()).collect();
    let mut out_normals: Vec<[f32; 3]> = src.iter().map(|&v| normals[v as usize]).collect();
    let mut out_regions: Vec<u16> = src.iter().map(|&v| regions[v as usize]).collect();
    let mut out_t: Vec<f32> = src.iter().map(|&v| region_t[v as usize]).collect();
    let mut out_tissue: Vec<u8> = src.iter().map(|&v| tissue[v as usize]).collect();
    let mut out_zones: Vec<u16> = src.iter().map(|&v| zone_index(&zone_of[v as usize])).collect();
    let mut out_flow: Vec<[f32; 3]> = src.iter().map(|&v| flow[v as usize]).collect();
    let mut uvs = atlas.uvs;
    let mut vertex_chart = atlas.vertex_chart;
    let mut tri_list: Vec<[u32; 3]> = atlas.triangles;

    // Grid components registered as parts (attachments): their atlas ranges are contiguous.
    let mut mesh_parts = Vec::with_capacity(parts.len() + attachments.len());
    for (name, bone, range) in &attachments {
        let idx = &tri_list[range.clone()];
        let lo = idx.iter().flatten().copied().min().unwrap_or(0);
        let hi = idx.iter().flatten().copied().max().map_or(0, |m| m + 1);
        mesh_parts.push(MeshPart {
            name: name.clone(),
            bone: bone.clone(),
            first_vertex: lo,
            vertex_count: hi - lo,
            first_index: (range.start * 3) as u32,
            index_count: (range.len() * 3) as u32,
        });
    }

    // The head chart: cage vertices, then copies of the body's seam loop.
    let mut groups: BTreeMap<String, Vec<(u32, f32)>> = BTreeMap::new();
    let mut topology = None;
    let mut morphs: Vec<MorphTarget> = Vec::new();
    let mut next_extra = 0usize;
    if let Some(hc) = &head {
        let base = positions.len() as u32;
        let nh = hc.positions.len();
        let weights = partid::HeadWeights::new(&hc.groups, nh);
        declared.extend(partid::head_ids());
        for v in 0..nh {
            tags.push(interner.id(weights.part(hc.zones[v], v)));
        }
        for &b in &hc.copies {
            tags.push(surface_tag[b as usize]);
        }
        for v in 0..nh {
            positions.push(hc.positions[v].to_array());
            out_normals.push(hc.normals[v].to_array());
            out_regions.push(hc.regions[v]);
            out_t.push(hc.region_t[v]);
            out_tissue.push(hc.tissue[v]);
            out_zones.push(zone_index(hc.zones[v]));
            out_flow.push(flow_direction(hc.normals[v], hc.flow[v], Vec3::Y));
        }
        for &b in &hc.copies {
            let b = b as usize;
            positions.push(pos[b].to_array());
            out_normals.push(normals[b]);
            out_regions.push(regions[b]);
            out_t.push(region_t[b]);
            out_tissue.push(tissue[b]);
            out_zones.push(zone_index(&zone_of[b]));
            out_flow.push(flow[b]);
        }
        uvs.extend(atlas.extra_uvs[0].iter().copied());
        vertex_chart.extend(std::iter::repeat_n(atlas.extra_charts[0], nh + hc.copies.len()));
        tri_list.extend(hc.tris.iter().map(|t| [t[0] + base, t[1] + base, t[2] + base]));
        for (name, list) in &hc.groups {
            groups.insert(name.clone(), list.iter().map(|&(v, w)| (v + base, w)).collect());
        }
        for m in &hc.morphs {
            morphs.push(MorphTarget {
                name: m.name.clone(),
                indices: m.indices.iter().map(|&v| v + base).collect(),
                d_pos: m.d_pos.clone(),
                d_nrm: m.d_nrm.clone(),
            });
        }
        topology = Some(hc.topology.to_string());
        next_extra = 1;
    }

    // Parts follow, each as its own component.
    for (k, part) in parts.iter().enumerate() {
        let first_vertex = positions.len() as u32;
        let first_index = (tri_list.len() * 3) as u32;
        let t = field.chain_t(part.node, part.center);
        let part_name = part.name.split_once(':').map_or(part.name.as_str(), |x| x.1);
        let id = part.id.clone().unwrap_or_else(|| partid::analytic_part(graph, part.node, part_name));
        let part_tag = interner.id(&id);
        // An ear's loft carries the ear's sub-parts (root, base, leather, rim, tip) per vertex.
        if partid::ear_part(graph, part.node, Vec3::ZERO).is_some() && part_name == "loft" {
            for p in &part.positions {
                let sub = partid::ear_part(graph, part.node, *p).unwrap_or("leather");
                let sid = format!("{id}/{sub}");
                tags.push(interner.id(&sid));
                declared.insert(sid);
            }
        } else {
            tags.extend(std::iter::repeat_n(part_tag, part.positions.len()));
        }
        declared.insert(id);
        for (v, p) in part.positions.iter().enumerate() {
            positions.push(p.to_array());
            out_normals.push(part.normals[v].to_array());
            out_regions.push(part.node as u16);
            out_t.push(t);
            out_tissue.push(part.tissue.index());
            out_zones.push(zone_index(&part.zones[v]));
            out_flow.push(flow_direction(part.normals[v], part.flow_axis, part.flow_fallback));
            uvs.push(atlas.extra_uvs[next_extra + k][v]);
            vertex_chart.push(atlas.extra_charts[next_extra + k]);
        }
        tri_list.extend(part.tris.iter().map(|t| [t[0] + first_vertex, t[1] + first_vertex, t[2] + first_vertex]));
        mesh_parts.push(MeshPart {
            name: part.name.clone(),
            bone: part.bone.clone(),
            first_vertex,
            vertex_count: part.positions.len() as u32,
            first_index,
            index_count: (part.tris.len() * 3) as u32,
        });
    }
    let indices: Vec<u32> = tri_list.iter().flat_map(|t| t.iter().copied()).collect();
    let tangents = uv::tangents(&positions, &out_normals, &uvs, &tri_list);
    let (part_ids, vertex_part) = interner.finish(&tags, &declared);

    let mesh = MeshData {
        part_ids,
        vertex_part,
        groups,
        topology,
        morphs,
        quality,
        positions,
        normals: out_normals,
        tangents,
        uvs,
        regions: out_regions,
        region_t: out_t,
        region_names: graph.nodes.iter().map(|n| n.id.clone()).collect(),
        indices,
        joints: Vec::new(),
        weights: Vec::new(),
        tissue: out_tissue,
        zones: out_zones,
        zone_names,
        flow: out_flow,
        parts: mesh_parts,
    };
    let stats = MeshStats {
        quality,
        cell_size: h,
        grid_dims: dims,
        thickened_nodes: field.thickened_nodes(),
        extracted_triangles: extracted,
        filled_pocket_samples: filled_pockets,
        collapsed_edges: cs.collapsed_edges,
        flipped_edges: cs.flipped_edges,
        dropped_components: cs.dropped_components,
        dropped_triangles: cs.dropped_triangles,
        dropped_islands: cs.detached_pieces,
        dropped_island_triangles: cs.detached_triangles,
        charts: atlas.charts,
        vertex_chart,
        diagnostics: Vec::new(),
    };
    Ok((mesh, stats))
}

/// Unit surface flow: `dir` projected onto the plane of `normal`, falling back to `up`
/// (and then to any tangent) where `dir` is nearly normal to the surface.
pub(crate) fn flow_direction(normal: Vec3, dir: Vec3, up: Vec3) -> [f32; 3] {
    let n = normal.try_normalize().unwrap_or(Vec3::Y);
    for d in [dir, up] {
        let t = d - n * d.dot(n);
        if t.length() > 0.05 * d.length().max(1.0e-12) {
            if let Some(t) = t.try_normalize() {
                return t.to_array();
            }
        }
    }
    field::any_perpendicular(n).to_array()
}

/// Unit outward normal of the field at `p` (central differences), for callers
/// that need the same normals the synthesiser uses.
pub fn field_normal(field: &MeshField, p: [f32; 3]) -> [f32; 3] {
    let mut own = vec![0.0f32; field.node_count()];
    let eps = if field.cell_size() > 0.0 { 0.01 * field.cell_size() } else { 1.0e-4 };
    field.gradient_central(Vec3::from_array(p), eps, &mut own).normalize_or_zero().to_array()
}
