//! The mesh of a designed body (docs/organism.md, section 13.3): the body cage
//! (`body.v1`, see [`crate::body`]) joined ring to ring with the head cage
//! (`head.v1`), subdivided twice as one cage, with fixed per-chain charts,
//! regions, zones, groups and face blend shapes; parts are appended as on the
//! field path. No mass field is extracted.

use crate::body::{self, BodyCage, Built, Chain, ChainKind, HeadJoin, HEAD_CHAIN, HEAD_CHART};
use crate::cage;
use crate::field::{default_zone, MeshField};
use crate::head::{self, HeadBase, Subdivided};
use crate::morph;
use crate::partid::{self, ChainParts, HeadWeights, Interner};
use crate::parts;
use crate::subdiv::{self, PolyMesh};
use crate::uv::{self, ChartKind};
use crate::validate;
use crate::{flow_direction, MeshStats};
use glam::{DVec3, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{AnatomyGraph, BodyForm, Diagnostic, MeshData, MeshPart, MeshQuality, MorphTarget, OntogenError, Result, Severity, StructureKind, Tissue};

fn fail(m: impl Into<String>) -> OntogenError {
    OntogenError::new("mesh.body_cage", m.into())
}

/// The body cage of a graph and its two-level subdivision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyCageResult {
    pub cage: BodyCage,
    /// Level-2 (final) vertex positions, before UV seams split them.
    pub positions: Vec<[f32; 3]>,
    /// Level-2 quads.
    pub faces: Vec<[u32; 4]>,
    /// Level-2 vertex `k` as a linear combination of cage vertices.
    pub stencils: Vec<Vec<(u32, f32)>>,
}

struct Joined {
    built: Built,
    head: Option<HeadBase>,
    sub: Subdivided,
}

fn build_joined(graph: &AnatomyGraph, quality: MeshQuality, form: &BodyForm) -> Result<Joined> {
    let mut head = match cage::inputs(graph)? {
        Some(inp) => Some(head::prepare_base(graph, quality, inp)?),
        None => {
            if graph.node_index("head").is_some() {
                return Err(fail("the head has no landmarks for its cage"));
            }
            None
        }
    };
    let built = body::build(graph, form, head.as_mut().map(|h| HeadJoin { cage: &mut h.cage }))?;
    let sub = match &head {
        Some(h) => head::subdivide_joined(&h.cage, &built.positions, &built.faces, &built.creases, &built.class, &built.mirror, &h.proj),
        None => {
            let m0 = PolyMesh { vertex_count: built.positions.len(), faces: built.faces.clone(), creases: built.creases.clone() };
            let l1 = subdiv::subdivide(&m0);
            let l2 = subdiv::subdivide(&l1.mesh);
            let stencils = subdiv::compose(&l2.stencils, &l1.stencils);
            let positions = subdiv::apply(&stencils, &cage::as_dvec(&built.positions)).iter().map(|v| v.as_vec3()).collect();
            Subdivided { positions, faces: l2.mesh.faces, stencils, jaw: None }
        }
    };
    // Untangle folded quads around the junctions at the final level too.
    let mut sub = sub;
    let movable: Vec<bool> = sub.stencils.iter().map(|s| s.iter().filter(|&&(v, _)| built.junction[v as usize]).map(|&(_, w)| w).sum::<f32>() >= 0.5).collect();
    body::untangle_folds(&mut sub.positions, &sub.faces, &movable);
    if sub.positions.iter().any(|p| !p.is_finite()) {
        return Err(fail("the subdivided body has non-finite positions"));
    }
    Ok(Joined { built, head, sub })
}

/// The body cage of a graph with a designed form and its subdivision; `Ok(None)` without a form.
pub(crate) fn body_cage(graph: &AnatomyGraph, quality: MeshQuality) -> Result<Option<BodyCageResult>> {
    let Some(form) = graph.form.as_ref() else { return Ok(None) };
    let j = build_joined(graph, quality, form)?;
    Ok(Some(BodyCageResult {
        cage: j.built.public.clone(),
        positions: j.sub.positions.iter().map(|p| p.to_array()).collect(),
        faces: j.sub.faces.iter().map(|f| [f[0], f[1], f[2], f[3]]).collect(),
        stencils: j.sub.stencils.clone(),
    }))
}

/// Closest point of a set of nodes' bone chains: the node and the arc fraction along it.
fn closest_on_nodes(graph: &AnatomyGraph, nodes: &[usize], p: Vec3) -> Option<(usize, f32)> {
    let mut best: Option<(f32, usize, f32)> = None;
    for &ni in nodes {
        let node = &graph.nodes[ni];
        let total = node.chain_length().max(1.0e-9);
        let mut acc = 0.0f32;
        for s in &node.segments {
            let (a, b) = (Vec3::from_array(s.start), Vec3::from_array(s.end));
            let ab = b - a;
            let l = ab.length();
            let t = if l > 0.0 { ((p - a).dot(ab) / (l * l)).clamp(0.0, 1.0) } else { 0.0 };
            let d = (a + ab * t - p).length_squared();
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, ni, ((acc + t * l) / total).clamp(0.0, 1.0)));
            }
            acc += l;
        }
    }
    best.map(|(_, n, t)| (n, t))
}

/// Material zone of a body vertex of `chain` on node `node` at arc fraction `t`.
fn body_zone(graph: &AnatomyGraph, chain: &Chain, node: usize, t: f32, arc: f32, p: Vec3) -> String {
    let n = &graph.nodes[node];
    match chain.kind {
        ChainKind::Trunk => {
            let sec = chain.tube.at(arc.clamp(0.0, chain.ends[1]));
            let a = sec.angle_of(p).abs();
            let (dorsal, ventral) = (55.0f32.to_radians(), 120.0f32.to_radians());
            match n.kind {
                StructureKind::Neck => {
                    if a > ventral {
                        "throat"
                    } else {
                        "neck"
                    }
                }
                StructureKind::Torso => {
                    if a < dorsal {
                        "back"
                    } else if a > ventral {
                        if t > 0.6 {
                            "chest"
                        } else {
                            "belly"
                        }
                    } else {
                        "flank"
                    }
                }
                k => default_zone(k, t),
            }
            .to_string()
        }
        _ => {
            if n.zone.is_empty() {
                default_zone(n.kind, t).to_string()
            } else {
                n.zone.clone()
            }
        }
    }
}

/// Weights over a cage face's corners of every corner of each of its level-2 faces, in level-2
/// face order: corners, edge midpoints and centres of the midpoint subdivision.
fn corner_weights(n0: usize) -> Vec<[Vec<f64>; 4]> {
    let unit = |i: usize| {
        let mut w = vec![0.0f64; n0];
        w[i] = 1.0;
        w
    };
    let avg = |ws: &[&Vec<f64>]| -> Vec<f64> { (0..n0).map(|k| ws.iter().map(|w| w[k]).sum::<f64>() / ws.len() as f64).collect() };
    let corners: Vec<Vec<f64>> = (0..n0).map(unit).collect();
    let centre = avg(&corners.iter().collect::<Vec<_>>());
    let mut out = Vec::with_capacity(4 * n0);
    for i in 0..n0 {
        let prev = (i + n0 - 1) % n0;
        let next = (i + 1) % n0;
        let l1 = [corners[i].clone(), avg(&[&corners[i], &corners[next]]), centre.clone(), avg(&[&corners[prev], &corners[i]])];
        let c1 = avg(&l1.iter().collect::<Vec<_>>());
        for i2 in 0..4 {
            let (p2, n2) = ((i2 + 3) % 4, (i2 + 1) % 4);
            out.push([l1[i2].clone(), avg(&[&l1[i2], &l1[n2]]), c1.clone(), avg(&[&l1[p2], &l1[i2]])]);
        }
    }
    out
}

/// Synthesize the mesh of a graph with a designed body form.
pub(crate) fn synthesize(graph: &AnatomyGraph, quality: MeshQuality, form: &BodyForm) -> Result<(MeshData, MeshStats)> {
    let Joined { built, head, sub } = build_joined(graph, quality, form)?;
    let n2 = sub.positions.len();
    let ncage = built.positions.len();
    let st = &sub.stencils;
    let pos = &sub.positions;

    // Level-2 faces back to their cage faces and the corners' layout weights.
    let mut face_of: Vec<(usize, usize)> = Vec::with_capacity(sub.faces.len());
    for (f0, f) in built.faces.iter().enumerate() {
        for k in 0..4 * f.len() {
            face_of.push((f0, k));
        }
    }
    if face_of.len() != sub.faces.len() {
        return Err(fail("the subdivided faces do not match the cage"));
    }
    let mut weight_cache: BTreeMap<usize, Vec<[Vec<f64>; 4]>> = BTreeMap::new();
    for f in &built.faces {
        weight_cache.entry(f.len()).or_insert_with(|| corner_weights(f.len()));
    }

    // Triangles on level-2 vertices (quads split along the shorter diagonal).
    let mut tris2: Vec<[u32; 3]> = Vec::with_capacity(sub.faces.len() * 2);
    for f in sub.faces.iter() {
        let p = |k: usize| pos[f[k] as usize];
        if (p(0) - p(2)).length_squared() <= (p(1) - p(3)).length_squared() {
            tris2.push([f[0], f[1], f[2]]);
            tris2.push([f[0], f[2], f[3]]);
        } else {
            tris2.push([f[0], f[1], f[3]]);
            tris2.push([f[1], f[2], f[3]]);
        }
    }
    let normals2 = morph::head_normals(pos, &[], &tris2, Vec3::ZERO);

    // Per level-2 vertex: chain (largest stencil share), arc parameter along it, flow.
    let nchains = built.chains.len();
    let mut chain_w: Vec<Vec<(u16, f32)>> = Vec::with_capacity(n2);
    let mut chain_of = vec![HEAD_CHAIN; n2];
    let mut arc_of = vec![0.0f32; n2];
    let mut flow2 = vec![Vec3::ZERO; n2];
    for (k, s) in st.iter().enumerate() {
        let mut acc: Vec<(u16, f32)> = Vec::new();
        let mut fl = DVec3::ZERO;
        for &(v, w) in s {
            let c = built.vchain[v as usize];
            match acc.iter_mut().find(|x| x.0 == c) {
                Some(x) => x.1 += w,
                None => acc.push((c, w)),
            }
            fl += built.flow[v as usize].as_dvec3() * w as f64;
        }
        acc.sort_by_key(|x| x.0);
        let best = acc.iter().fold((HEAD_CHAIN, f32::MIN), |b, x| if x.1 > b.1 { *x } else { b });
        chain_of[k] = best.0;
        if best.0 != HEAD_CHAIN {
            let (mut a, mut wsum) = (0.0f32, 0.0f32);
            for &(v, w) in s {
                if built.vchain[v as usize] == best.0 {
                    a += built.arc[v as usize] * w;
                    wsum += w;
                }
            }
            arc_of[k] = if wsum > 0.0 { a / wsum } else { 0.0 };
        }
        flow2[k] = fl.as_vec3();
        chain_w.push(acc);
    }

    // Head attributes through the stencils.
    let mut head_zones: Vec<&'static str> = vec!["neck"; ncage];
    let mut groups2: BTreeMap<String, Vec<(u32, f32)>> = BTreeMap::new();
    let mut morphs2: Vec<morph::HeadMorph> = Vec::new();
    if let Some(h) = &head {
        let c = &h.cage;
        for (v, z) in c.zones.iter().enumerate() {
            head_zones[v] = z;
        }
        for (name, list) in &c.groups {
            let mut dense = vec![0.0f32; ncage];
            for &(v, w) in list {
                dense[v as usize] = w;
            }
            let mut out = Vec::new();
            for (k, s) in st.iter().enumerate() {
                let v: f32 = s.iter().map(|&(c, ws)| ws * dense[c as usize]).sum();
                if v > 1.0e-3 {
                    out.push((k as u32, v.min(1.0)));
                }
            }
            if !out.is_empty() {
                groups2.insert(name.clone(), out);
            }
        }
        // A mouth corner group peaks at exactly one vertex, the corner itself.
        for side in ["left", "right"] {
            let name = format!("mouth_corner.{side}");
            let Some(corner) = c.groups.get(&name).and_then(|g| g.iter().copied().find(|&(_, w)| w >= 1.0)).map(|(v, _)| v) else {
                continue;
            };
            if let Some(list) = groups2.get_mut(&name) {
                for (v, w) in list.iter_mut() {
                    *w = if *v == corner { 1.0 } else { w.min(0.95) };
                }
                if !list.iter().any(|&(v, _)| v == corner) {
                    list.push((corner, 1.0));
                    list.sort_by_key(|x| x.0);
                }
            }
        }
        morphs2 = morph::face_morphs(c, st, pos, &normals2, &[], &tris2, sub.jaw.as_ref());
        // The head form's regions and junction bands on the head's vertices (a face cage's head
        // is built on the form).
        if c.id == crate::face_cage::FACE_ID {
            let head_v: Vec<usize> = (0..n2).filter(|&k| chain_of[k] == HEAD_CHAIN).collect();
            let pts: Vec<Vec3> = head_v.iter().map(|&k| pos[k]).collect();
            for (name, list) in crate::face_cage::form_groups(graph, &pts) {
                groups2.entry(name).or_insert_with(|| list.into_iter().map(|(i, w)| (head_v[i as usize] as u32, w)).collect());
            }
        }
    }
    // Chain groups (soft at the junctions) and station groups.
    for (ci, ch) in built.chains.iter().enumerate() {
        let mut out = Vec::new();
        for (k, acc) in chain_w.iter().enumerate() {
            if let Some(&(_, w)) = acc.iter().find(|x| x.0 == ci as u16) {
                if w > 1.0e-3 {
                    out.push((k as u32, w.min(1.0)));
                }
            }
        }
        if !out.is_empty() {
            groups2.insert(format!("chain.{}", ch.id), out);
        }
        let width = (0.12 * ch.tube.length).max(1.0e-4);
        for (name, s_st) in &ch.stations {
            let mut out = Vec::new();
            for k in 0..n2 {
                if chain_of[k] != ci as u16 {
                    continue;
                }
                let w = 1.0 - (arc_of[k] - s_st).abs() / width;
                if w > 1.0e-3 {
                    let w = w * w * (3.0 - 2.0 * w);
                    out.push((k as u32, w));
                }
            }
            if !out.is_empty() {
                groups2.insert(format!("station.{}.{name}", ch.id), out);
            }
        }
    }

    // Regions, zones, tissue per level-2 vertex.
    let jaw_w: BTreeMap<u32, f32> = groups2.get("jaw").map(|l| l.iter().copied().collect()).unwrap_or_default();
    let mut region2 = vec![0u16; n2];
    let mut region_t2 = vec![0.0f32; n2];
    let mut zone2: Vec<String> = Vec::with_capacity(n2);
    let mut tissue2 = vec![Tissue::Soft.index(); n2];
    // Semantic parts: heads by group and zone, body vertices by chain and arc parameter.
    let mut interner = Interner::default();
    let mut tag2 = vec![0u32; n2];
    let head_weights = HeadWeights::new(&groups2, n2);
    let plans: Vec<ChainParts> = (0..built.chains.len()).map(|i| ChainParts::new(graph, &built.chains, i)).collect();
    for k in 0..n2 {
        let p = pos[k];
        if chain_of[k] == HEAD_CHAIN {
            let h = head.as_ref().ok_or_else(|| fail("a head vertex without a head"))?;
            let node = match h.inputs.jaw {
                Some(j) if jaw_w.get(&(k as u32)).copied().unwrap_or(0.0) > 0.5 => j,
                _ => h.inputs.head,
            };
            region2[k] = node as u16;
            region_t2[k] = h.proj.chain_t(node, p);
            let z = head::vertex_zone(&head_zones, &st[k]);
            if z == "nose" {
                tissue2[k] = Tissue::Pad.index();
            }
            tag2[k] = interner.id(head_weights.part(z, k));
            zone2.push(z.to_string());
        } else {
            let ch = &built.chains[chain_of[k] as usize];
            let junction_weight: f32 = st[k].iter().filter(|&&(v, _)| built.junction[v as usize]).map(|&(_, w)| w).sum();
            let ci = chain_of[k] as usize;
            let id: &str = if ci == 0 && junction_weight >= 0.5 {
                // A bridge or opening on the trunk belongs to the branch it leads to.
                let nearest = (1..built.chains.len())
                    .min_by(|&a, &b| {
                        let d = |i: usize| (built.chains[i].tube.at(0.0).c - p).length_squared();
                        d(a).total_cmp(&d(b))
                    })
                    .unwrap_or(0);
                if nearest == 0 {
                    plans[0].part(arc_of[k])
                } else {
                    plans[nearest].root()
                }
            } else if junction_weight >= 0.5 {
                plans[ci].root()
            } else {
                plans[ci].part(arc_of[k])
            };
            tag2[k] = interner.id(id);
            let (node, t) = closest_on_nodes(graph, &ch.nodes, p).ok_or_else(|| fail(format!("chain `{}` covers no anatomy node", ch.id)))?;
            region2[k] = node as u16;
            region_t2[k] = t;
            tissue2[k] = graph.nodes[node].tissue.index();
            zone2.push(body_zone(graph, ch, node, t, arc_of[k], p));
        }
    }

    // Charts: one per chain (fixed cylindrical layout with its end grids), the head's disc.
    let chart_order: Vec<u16> = (0..nchains as u16).chain(head.as_ref().map(|_| HEAD_CHART)).collect();
    let mut faces_by_chart: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for (fi, &(f0, _)) in face_of.iter().enumerate() {
        faces_by_chart.entry(built.face_chart[f0]).or_default().push(fi);
    }
    // Output vertices: (level-2 vertex, layout uv) per chart.
    let mut out_src: Vec<u32> = Vec::new();
    let mut out_layout: Vec<[f64; 2]> = Vec::new();
    let mut chart_ranges: Vec<(u16, usize, usize, usize)> = Vec::new();
    let mut quad_out: Vec<[u32; 4]> = vec![[0; 4]; sub.faces.len()];
    for &cid in &chart_order {
        let first_v = out_src.len();
        let mut map: BTreeMap<(u32, u64, u64), u32> = BTreeMap::new();
        let fl = faces_by_chart.get(&cid).cloned().unwrap_or_default();
        for &fi in &fl {
            let (f0, k) = face_of[fi];
            let w = &weight_cache[&built.faces[f0].len()][k];
            let uv0 = &built.face_uv[f0];
            for corner in 0..4 {
                let v2 = sub.faces[fi][corner];
                let mut uv = [0.0f64; 2];
                for (i, wi) in w[corner].iter().enumerate() {
                    uv[0] += wi * uv0[i][0];
                    uv[1] += wi * uv0[i][1];
                }
                // The head's disc has no seams: one copy per vertex.
                let key = if cid == HEAD_CHART { (v2, 0, 0) } else { (v2, (uv[0] + 0.0).to_bits(), (uv[1] + 0.0).to_bits()) };
                let idx = *map.entry(key).or_insert_with(|| {
                    out_src.push(v2);
                    out_layout.push(uv);
                    (out_src.len() - 1) as u32
                });
                quad_out[fi][corner] = idx;
            }
        }
        chart_ranges.push((cid, first_v, out_src.len(), fl.len() * 2));
    }
    let nout = out_src.len();
    let mut copies: Vec<Vec<u32>> = vec![Vec::new(); n2];
    for (o, &v) in out_src.iter().enumerate() {
        copies[v as usize].push(o as u32);
    }
    if copies.iter().any(|c| c.is_empty()) {
        return Err(fail("a subdivided vertex belongs to no chart"));
    }

    // Metric chart coordinates.
    let mut extra_uvs: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut extra_nodes: Vec<(usize, ChartKind)> = Vec::new();
    for &(cid, a, b, _) in &chart_ranges {
        if cid == HEAD_CHART {
            let h = head.as_ref().ok_or_else(|| fail("a head chart without a head"))?;
            let (mut l3, mut luv) = (0.0f64, 0.0f64);
            for &fi in faces_by_chart.get(&cid).map(|v| v.as_slice()).unwrap_or(&[]) {
                let q = &quad_out[fi];
                for e in 0..4 {
                    let (x, y) = (q[e] as usize, q[(e + 1) % 4] as usize);
                    l3 += (pos[out_src[x] as usize] - pos[out_src[y] as usize]).length() as f64;
                    luv += ((out_layout[x][0] - out_layout[y][0]).powi(2) + (out_layout[x][1] - out_layout[y][1]).powi(2)).sqrt();
                }
            }
            let scale = if luv > 0.0 { l3 / luv } else { 1.0 };
            extra_uvs.push(out_layout[a..b].iter().map(|u| [u[0] * scale, u[1] * scale]).collect());
            extra_nodes.push((h.inputs.head, ChartKind::Cage));
        } else {
            let cs = &built.charts[cid as usize];
            extra_uvs.push(out_layout[a..b].iter().map(|u| [u[0] * cs.u_unit, u[1] * cs.v_unit]).collect());
            extra_nodes.push((cs.node, ChartKind::Cylindrical));
        }
    }
    let skip_lofts: Vec<bool> = (0..graph.nodes.len()).map(|ni| built.chains.iter().skip(1).any(|c| c.nodes.contains(&ni))).collect();
    let mut parts = parts::build_parts_except(graph, quality, head.is_some(), &skip_lofts)?;
    // The open mouth's tongue and teeth, posed with the jaw.
    if let (Some(h), Some(jaw)) = (&head, sub.jaw.as_ref()) {
        let nh = h.cage.positions.len() as u32;
        let is_head = |k: usize| chain_of[k] == HEAD_CHAIN && st[k].iter().all(|&(v, _)| v < nh);
        parts.extend(crate::mouth::build_parts(graph, &h.cage, jaw, &sub.faces, &is_head, (h.inputs.head, h.inputs.jaw), quality));
    }
    let mut extra: Vec<uv::ExtraChart> = Vec::new();
    for (k, &(cid, _, _, tris)) in chart_ranges.iter().enumerate() {
        let _ = cid;
        extra.push(uv::ExtraChart { node: extra_nodes[k].0, kind: extra_nodes[k].1, uvs: &extra_uvs[k], tris });
    }
    for p in &parts {
        extra.push(uv::ExtraChart { node: p.node, kind: ChartKind::Part, uvs: &p.uvs, tris: p.tris.len() });
    }
    let empty_field;
    let field: &MeshField = match &head {
        Some(h) => &h.proj,
        None => {
            empty_field = MeshField::masked(graph, quality, &vec![false; graph.nodes.len()]);
            &empty_field
        }
    };
    let atlas = uv::build_atlas(field, &[], &[], &[], &extra)?;

    // Zone table.
    let mut zone_table: BTreeMap<String, u16> = BTreeMap::new();
    for z in &zone2 {
        zone_table.entry(z.clone()).or_insert(0);
    }
    for p in &parts {
        for z in &p.zones {
            zone_table.entry(z.clone()).or_insert(0);
        }
    }
    for (k, v) in zone_table.values_mut().enumerate() {
        *v = k as u16;
    }
    let zone_names: Vec<String> = zone_table.keys().cloned().collect();
    let zone_index = |z: &str| zone_table.get(z).copied().unwrap_or(0);

    // Body and head vertices.
    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(nout);
    let mut normals: Vec<[f32; 3]> = Vec::with_capacity(nout);
    let mut regions: Vec<u16> = Vec::with_capacity(nout);
    let mut region_t: Vec<f32> = Vec::with_capacity(nout);
    let mut tissue: Vec<u8> = Vec::with_capacity(nout);
    let mut zones: Vec<u16> = Vec::with_capacity(nout);
    let mut flow: Vec<[f32; 3]> = Vec::with_capacity(nout);
    let mut uvs: Vec<[f32; 2]> = Vec::with_capacity(nout);
    let mut vertex_chart: Vec<u32> = Vec::with_capacity(nout);
    let mut tags: Vec<u32> = Vec::with_capacity(nout);
    for (k, &(_, a, b, _)) in chart_ranges.iter().enumerate() {
        for o in a..b {
            let v = out_src[o] as usize;
            tags.push(tag2[v]);
            positions.push(pos[v].to_array());
            normals.push(normals2[v].to_array());
            regions.push(region2[v]);
            region_t.push(region_t2[v]);
            tissue.push(tissue2[v]);
            zones.push(zone_index(&zone2[v]));
            flow.push(flow_direction(normals2[v], flow2[v], Vec3::Y));
            uvs.push(atlas.extra_uvs[k][o - a]);
            vertex_chart.push(atlas.extra_charts[k]);
        }
    }
    let mut tri_list: Vec<[u32; 3]> = Vec::with_capacity(tris2.len());
    for &(cid, _, _, _) in &chart_ranges {
        for &fi in faces_by_chart.get(&cid).map(|v| v.as_slice()).unwrap_or(&[]) {
            let q = &quad_out[fi];
            let f = &sub.faces[fi];
            let p = |k: usize| pos[f[k] as usize];
            if (p(0) - p(2)).length_squared() <= (p(1) - p(3)).length_squared() {
                tri_list.push([q[0], q[1], q[2]]);
                tri_list.push([q[0], q[2], q[3]]);
            } else {
                tri_list.push([q[0], q[1], q[3]]);
                tri_list.push([q[1], q[2], q[3]]);
            }
        }
    }

    // Groups and morphs on every copy of their level-2 vertices.
    let mut groups: BTreeMap<String, Vec<(u32, f32)>> = BTreeMap::new();
    for (name, list) in &groups2 {
        let mut out: Vec<(u32, f32)> = list.iter().flat_map(|&(v, w)| copies[v as usize].iter().map(move |&o| (o, w))).collect();
        out.sort_by_key(|x| x.0);
        groups.insert(name.clone(), out);
    }
    if head.is_some() {
        let head_range = chart_ranges.iter().find(|r| r.0 == HEAD_CHART).map(|r| (r.1, r.2)).unwrap_or((0, 0));
        groups.insert("cage".to_string(), (head_range.0 as u32..head_range.1 as u32).map(|o| (o, 1.0)).collect());
    }
    let mut morphs: Vec<MorphTarget> = Vec::with_capacity(morphs2.len());
    for m in &morphs2 {
        let mut rows: Vec<(u32, [f32; 3], [f32; 3])> = Vec::new();
        for (i, &v) in m.indices.iter().enumerate() {
            for &o in &copies[v as usize] {
                rows.push((o, m.d_pos[i], m.d_nrm[i]));
            }
        }
        rows.sort_by_key(|r| r.0);
        morphs.push(MorphTarget {
            name: m.name.clone(),
            indices: rows.iter().map(|r| r.0).collect(),
            d_pos: rows.iter().map(|r| r.1).collect(),
            d_nrm: rows.iter().map(|r| r.2).collect(),
        });
    }

    // Parts follow, each as its own component.
    let surface_charts = chart_ranges.len();
    let mut mesh_parts: Vec<MeshPart> = Vec::with_capacity(parts.len());
    let mut declared: BTreeSet<String> = plans.iter().flat_map(|p| p.ids().cloned()).collect();
    if head.is_some() {
        declared.extend(partid::head_ids());
    }
    for (k, part) in parts.iter().enumerate() {
        let first_vertex = positions.len() as u32;
        let first_index = (tri_list.len() * 3) as u32;
        let t = closest_on_nodes(graph, &[part.node], part.center).map_or(0.0, |x| x.1);
        let part_name = part.name.split_once(':').map_or(part.name.as_str(), |x| x.1);
        let id = part.id.clone().unwrap_or_else(|| partid::analytic_part(graph, part.node, part_name));
        let part_tag = interner.id(&id);
        // An ear's loft carries the ear's sub-parts (root, base, leather, rim, tip) per vertex.
        if partid::ear_part(graph, part.node, glam::Vec3::ZERO).is_some() && part_name == "loft" {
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
            normals.push(part.normals[v].to_array());
            regions.push(part.node as u16);
            region_t.push(t);
            tissue.push(part.tissue.index());
            zones.push(zone_index(&part.zones[v]));
            flow.push(flow_direction(part.normals[v], part.flow_axis, part.flow_fallback));
            uvs.push(atlas.extra_uvs[surface_charts + k][v]);
            vertex_chart.push(atlas.extra_charts[surface_charts + k]);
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
    let tangents = uv::tangents(&positions, &normals, &uvs, &tri_list);
    let (part_ids, vertex_part) = interner.finish(&tags, &declared);
    let topology = if head.is_some() { format!("{}+{}", body::BODY_ID, head.as_ref().map_or(cage::CAGE_ID, |h| h.cage.id)) } else { body::BODY_ID.to_string() };
    let mesh = MeshData {
        part_ids,
        vertex_part,
        groups,
        topology: Some(topology),
        morphs,
        quality,
        positions,
        normals,
        tangents,
        uvs,
        regions,
        region_t,
        region_names: graph.nodes.iter().map(|n| n.id.clone()).collect(),
        indices,
        joints: Vec::new(),
        weights: Vec::new(),
        tissue,
        zones,
        zone_names,
        flow,
        parts: mesh_parts,
    };

    let mut mesh = mesh;
    crate::mouth::extend_morphs(&mut mesh, &parts);
    // Accept the mesh only when it is one clean closed body plus its parts.
    let r = validate::validate_topology(&mesh);
    let bad = r.boundary_edges
        + r.non_manifold_edges
        + r.non_manifold_vertices
        + r.inconsistent_winding
        + r.degenerate_triangles
        + r.invalid_normals
        + r.invalid_uvs
        + r.non_finite_attributes;
    if bad > 0 || r.connected_components as usize != 1 + mesh.parts.len() {
        let codes: Vec<String> = r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| format!("{}: {}", d.code, d.message)).collect();
        return Err(fail(format!("the body mesh failed validation ({}; {} components)", codes.join("; "), r.connected_components)));
    }

    // Nodes with a surface of their own that no chain, the head or a part builds.
    let mut covered: BTreeSet<usize> = built.chains.iter().flat_map(|c| c.nodes.iter().copied()).collect();
    if let Some(h) = &head {
        for (i, g) in h.masks.head_group.iter().enumerate() {
            if *g {
                covered.insert(i);
            }
        }
    }
    let uncovered: Vec<String> = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(i, n)| {
            !covered.contains(i) && !crate::loft::replaces_field(n) && !matches!(n.kind, StructureKind::Eye | StructureKind::Eyelid) && n.parts.is_empty()
        })
        .map(|(_, n)| n.id.clone())
        .collect();
    let mut diagnostics = Vec::new();
    if head.as_ref().is_some_and(|h| h.cage.adjusted) {
        diagnostics.push(
            Diagnostic::info(
                "mesh.head_landmarks_adjusted",
                "the eye, mouth and nose landmarks crowd the head's tip; the head cage's rings were pulled in to fit",
            )
            .subject("head"),
        );
    }
    if let Some(run) = head.as_ref().and_then(|h| h.cage.sculpt.as_ref()) {
        for note in &run.notes {
            diagnostics.push(
                Diagnostic::warning("mesh.sculpt_edit_skipped", format!("a sculpt edit was not applied: {note}"))
                    .subject("head")
                    .hint("`design sculpt` lists the head's operators by name"),
            );
        }
    }
    if !uncovered.is_empty() {
        let mut d =
            Diagnostic::info("mesh.body_node_uncovered", format!("{} nodes have no surface on the designed body: {}", uncovered.len(), uncovered.join(", ")))
                .hint("give these structures a form chain, a loft or a part");
        for u in uncovered {
            d = d.subject(u);
        }
        diagnostics.push(d);
    }
    let stats = MeshStats {
        quality,
        cell_size: 0.0,
        grid_dims: [0; 3],
        thickened_nodes: Vec::new(),
        extracted_triangles: 0,
        filled_pocket_samples: 0,
        collapsed_edges: 0,
        flipped_edges: 0,
        dropped_components: 0,
        dropped_triangles: 0,
        dropped_islands: 0,
        dropped_island_triangles: 0,
        charts: atlas.charts,
        vertex_chart,
        diagnostics,
    };
    Ok((mesh, stats))
}
