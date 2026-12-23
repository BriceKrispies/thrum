//! Metrics types, bands and the rest data of section 8. Measuring is in `measure.rs`.

use crate::deformer::Deformer;
use crate::findings::DriverJoint;
use crate::linalg::{d3, tri_cross};
use crate::select::{node_bones, Polyline};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{Diagnostic, MeshData, RigData};

/// Stations of the swept-section volume.
const STATIONS: usize = 24;

/// Bands of section 8; data, never hidden constants.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MetricOptions {
    pub vertex_area_warn: [f32; 2],
    pub vertex_area_error: [f32; 2],
    pub part_area_warn: [f32; 2],
    pub part_area_error: [f32; 2],
    /// Share of a part's area outside the vertex warning band above which the part is reported.
    pub bad_area_share: f32,
    pub volume_warn: [f32; 2],
    pub volume_error: [f32; 2],
    /// Share of inverted triangles above which a part is an error.
    pub inverted_error_share: f32,
    /// Share of collapsed triangles above which a part is a warning.
    pub collapsed_warn_share: f32,
    /// A triangle below this share of its bind area is collapsed.
    pub collapse_ratio: f32,
    pub new_intersections_warn: u32,
    pub new_intersections_error: u32,
    pub attach_gap_fraction: f32,
    /// Runtime-to-reference distance bands, in reference lengths.
    pub fit_gap_warn: f32,
    pub fit_gap_error: f32,
    /// Count new self-intersections (one `analyse` of the measured surface per pose). Off, the
    /// crossing analysis is skipped; attachment gaps are still measured when pairs are attached.
    pub intersections: bool,
    /// Bounded crossings: only parts whose bones (or their ancestors) moved in the pose, with the
    /// parts that share an edge with them, are analysed.
    pub intersections_bounded: bool,
    /// Evaluate the reference surface in `Deformer::measure_pose` (for `fit_gap`).
    pub reference: bool,
    /// Bands at extreme poses (a channel at the end of its range): beyond the normal bands a
    /// finding is a warning, beyond these it is an error.
    pub extreme_area: [f32; 2],
    pub extreme_volume: [f32; 2],
    /// Share of inverted triangles above which an extreme pose is an error.
    pub extreme_inverted_share: f32,
    pub extreme_new_intersections: u32,
    /// Runtime-to-reference distance, reference lengths.
    pub extreme_fit_gap: f32,
    /// Multiple of a preserve element's `max_deviation`, and of the separation band.
    pub extreme_factor: f32,
}

impl Default for MetricOptions {
    fn default() -> Self {
        MetricOptions {
            vertex_area_warn: [0.70, 1.5],
            vertex_area_error: [0.5, 2.5],
            part_area_warn: [0.75, 1.5],
            part_area_error: [0.5, 2.5],
            bad_area_share: 0.02,
            volume_warn: [0.85, 1.15],
            volume_error: [0.6, 1.6],
            inverted_error_share: 0.01,
            collapsed_warn_share: 0.005,
            collapse_ratio: 0.05,
            new_intersections_warn: 8,
            new_intersections_error: 64,
            attach_gap_fraction: 0.002,
            fit_gap_warn: 0.01,
            fit_gap_error: 0.03,
            intersections: true,
            intersections_bounded: false,
            reference: true,
            extreme_area: [0.25, 3.0],
            extreme_volume: [0.5, 2.0],
            extreme_inverted_share: 0.01,
            extreme_new_intersections: 200,
            extreme_fit_gap: 0.1,
            extreme_factor: 6.0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MeasureContext<'a> {
    /// `(child part, parent part)`: crossings and gaps tolerated as in bind.
    pub attached: &'a [(String, String)],
    pub options: MetricOptions,
}

/// A place on the surface: a vertex, its node and `t` bucket, a value and the elements whose
/// selectors contain it (document order).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub vertex: u32,
    pub node: String,
    pub t: [f32; 2],
    pub value: f32,
    pub elements: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct VertexScalars {
    pub area_ratio: Vec<f32>,
    pub edge_stretch: Vec<f32>,
    pub displacement_from_lbs: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct PartMetrics {
    pub area_ratio: f32,
    pub volume_ratio: Option<f32>,
    pub volume_unreliable: bool,
    pub bad_area_share: f32,
    pub inverted: u32,
    pub collapsed: u32,
    pub triangles: u32,
    /// Largest runtime-to-reference distance in reference lengths (`Deformer::measure_pose`).
    pub fit_gap: Option<f32>,
    pub worst_low: Option<Place>,
    pub worst_high: Option<Place>,
    pub worst_inverted: Option<Place>,
    pub worst_collapsed: Option<Place>,
    pub worst_gap: Option<Place>,
    /// Bones weighting the part whose rotation differs most from bind (above 0.1 rad), largest
    /// first, at most 3.
    pub drivers: Vec<PartDriver>,
}

/// A bone that drives a part in a pose.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartDriver {
    pub bone: String,
    pub angle_deg: f32,
    /// Twist about the bone axis, degrees.
    pub twist_deg: f32,
    /// The relative rotation `bind^-1 * pose`, `[x, y, z, w]`.
    pub rotation: [f32; 4],
    /// The bone's parent (not the root): where a twist helper for this bone's twist goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionMetrics {
    pub element: String,
    pub part: String,
    pub node: String,
    pub t: [f32; 2],
    /// Deviation from the best rigid fit over the region's bind radius.
    pub dev_rms: f32,
    pub dev_max: f32,
    pub max_deviation: f32,
    pub degenerate: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairMetrics {
    pub a: String,
    pub b: String,
    pub bind: u32,
    pub pose: u32,
    pub new: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttachMetrics {
    pub child: String,
    pub parent: String,
    pub gap_bind: f32,
    pub gap_pose: f32,
    pub growth: f32,
    pub band: f32,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct DeformMetrics {
    pub vertex: VertexScalars,
    pub parts: BTreeMap<String, PartMetrics>,
    /// By preserve element id.
    pub regions: BTreeMap<String, RegionMetrics>,
    pub pairs: Vec<PairMetrics>,
    pub attachments: Vec<AttachMetrics>,
    /// Bones whose relative rotation exceeds 0.1 rad, largest first, at most 3.
    pub drivers: Vec<DriverJoint>,
    /// The twist about each driver bone's axis, degrees.
    pub driver_twist_deg: Vec<f32>,
    /// `deform.volume_unreliable` and `deform.analysis_truncated` notes.
    pub notes: Vec<Diagnostic>,
    pub truncated: bool,
    /// The pose holds a channel at the end of its range (`Deformer::measure_pose`); findings
    /// then use the extreme bands.
    #[serde(default)]
    pub extreme: bool,
}

pub(crate) enum PartLambda {
    Ratio(f32),
    Unreliable,
}

pub(crate) enum PartVolume {
    Chain { bones: Vec<usize>, line: Polyline, stations: Vec<Vec<u32>>, ts: Vec<f32>, bind: f64 },
    Closed { tris: Vec<u32>, bind: f64 },
    Unreliable,
}

pub(crate) fn polygon_area(ring: &[u32], nodes: &[Vec3], c: Vec3, d: Vec3) -> f64 {
    let e1 = d3(d.any_orthonormal_vector());
    let e2 = d3(d).cross(e1);
    let pts: Vec<(f64, f64)> = ring
        .iter()
        .map(|&n| {
            let r = d3(nodes[n as usize] - c);
            (r.dot(e1), r.dot(e2))
        })
        .collect();
    let mut s = 0.0f64;
    for k in 0..pts.len() {
        let (x0, y0) = pts[k];
        let (x1, y1) = pts[(k + 1) % pts.len()];
        s += x0 * y1 - x1 * y0;
    }
    (0.5 * s).abs()
}

fn chain_points(bones: &[usize], world: &[Mat4], rig: &RigData) -> Vec<Vec3> {
    let mut pts: Vec<Vec3> = bones.iter().map(|&b| world[b].w_axis.truncate()).collect();
    if let Some(&last) = bones.last() {
        pts.push(world[last].transform_point3(Vec3::new(0.0, rig.bones[last].length, 0.0)));
    }
    pts
}

fn swept(line: &Polyline, pts: &[Vec3], stations: &[Vec<u32>], ts: &[f32], nodes: &[Vec3]) -> f64 {
    let mut prev: Option<(Vec3, f64)> = None;
    let mut v = 0.0f64;
    for (st, &t) in stations.iter().zip(ts) {
        if st.len() < 3 {
            continue;
        }
        let (c, d) = line.at_fraction_of(pts, t);
        let a = polygon_area(st, nodes, c, d);
        if let Some((pc, pa)) = prev {
            let h = (c - pc).length() as f64;
            v += h / 3.0 * (pa + a + (pa * a).sqrt());
        }
        prev = Some((c, a));
    }
    v
}

fn signed_volume(tris: &[u32], all: &[[u32; 3]], nodes: &[Vec3]) -> f64 {
    tris.iter()
        .map(|&t| {
            let [a, b, c] = all[t as usize];
            let (a, b, c) = (d3(nodes[a as usize]), d3(nodes[b as usize]), d3(nodes[c as usize]));
            a.dot(b.cross(c))
        })
        .sum::<f64>()
        / 6.0
}

impl PartVolume {
    fn ratio(&self, nodes: &[Vec3], world: &[Mat4], rig: &RigData) -> PartLambda {
        match self {
            PartVolume::Chain { bones, line, stations, ts, bind, .. } => {
                let v = swept(line, &chain_points(bones, world, rig), stations, ts, nodes);
                if *bind > 0.0 {
                    PartLambda::Ratio((v / bind) as f32)
                } else {
                    PartLambda::Unreliable
                }
            }
            // Closed parts need the triangle table: see `MeasureRest::volume_ratio`.
            PartVolume::Closed { .. } | PartVolume::Unreliable => PartLambda::Unreliable,
        }
    }
}

pub(crate) struct MeasureRest {
    pub part_names: Vec<String>,
    pub node_part: Vec<u16>,
    pub part_nodes: Vec<Vec<u32>>,
    pub area_bind: Vec<f64>,
    pub tri_area_bind: Vec<f32>,
    pub tri_n_bind: Vec<Vec3>,
    pub volume: Vec<PartVolume>,
    pub notes: Vec<Diagnostic>,
    /// Triangles of each part.
    pub part_tris: Vec<Vec<u32>>,
    /// Anatomy bones with weight on each part (helpers counted on their parent), ascending.
    pub part_bones: Vec<Vec<usize>>,
    /// Parts sharing an edge with each part.
    pub part_adjacent: Vec<Vec<usize>>,
    /// Zone of each node: (part, region, `t` bucket of width 0.1), numbered densely.
    pub node_zone: Vec<u32>,
    pub zones: usize,
}

fn boundary_loops(tris: &[[u32; 3]]) -> (usize, usize) {
    let mut edges: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    for t in tris {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    let boundary: Vec<(u32, u32)> = edges.into_iter().filter(|e| e.1 == 1).map(|e| e.0).collect();
    let mut ids: Vec<u32> = boundary.iter().flat_map(|&(a, b)| [a, b]).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut parent: Vec<usize> = (0..ids.len()).collect();
    fn find(p: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while p[r] != r {
            r = p[r];
        }
        let mut y = x;
        while p[y] != r {
            let n = p[y];
            p[y] = r;
            y = n;
        }
        r
    }
    for &(a, b) in &boundary {
        let ia = ids.binary_search(&a).unwrap_or(0);
        let ib = ids.binary_search(&b).unwrap_or(0);
        let (ra, rb) = (find(&mut parent, ia), find(&mut parent, ib));
        if ra != rb {
            parent[ra.max(rb)] = ra.min(rb);
        }
    }
    let loops = (0..ids.len()).filter(|&i| find(&mut parent, i) == i).count();
    (boundary.len(), loops)
}

impl MeasureRest {
    pub fn build(d: &Deformer) -> MeasureRest {
        let mesh = &d.mesh;
        let topo = &d.topo;
        let nv = mesh.positions.len();
        let use_parts = !mesh.part_ids.is_empty() && mesh.vertex_part.len() == nv;
        let part_names: Vec<String> = if use_parts { mesh.part_ids.clone() } else { vec!["surface".to_string()] };
        let vpart = |v: u32| if use_parts { (mesh.vertex_part[v as usize] as usize).min(part_names.len() - 1) as u16 } else { 0 };
        let node_part: Vec<u16> = topo.rep.iter().map(|&v| vpart(v)).collect();
        let mut part_nodes = vec![Vec::new(); part_names.len()];
        for (n, &p) in node_part.iter().enumerate() {
            part_nodes[p as usize].push(n as u32);
        }
        let area_bind = topo.node_areas(&topo.pos);
        let tri_part: Vec<u16> = topo.tri_v.iter().map(|t| vpart(t[0])).collect();
        let mut tri_area_bind = Vec::with_capacity(topo.tris.len());
        let mut tri_n_bind = Vec::with_capacity(topo.tris.len());
        for t in &topo.tris {
            let c = tri_cross(topo.pos[t[0] as usize], topo.pos[t[1] as usize], topo.pos[t[2] as usize]);
            tri_area_bind.push(0.5 * c.length());
            tri_n_bind.push(c.normalize_or_zero());
        }
        let node_region: Vec<usize> = topo.rep.iter().map(|&v| mesh.regions.get(v as usize).map_or(usize::MAX, |&r| r as usize)).collect();
        let region_bones: Vec<Vec<usize>> = mesh.region_names.iter().map(|n| node_bones(&d.rig, n)).collect();
        let mut notes = Vec::new();
        let mut volume = Vec::new();
        for (p, nodes) in part_nodes.iter().enumerate() {
            let tris: Vec<u32> = (0..topo.tris.len() as u32).filter(|&t| tri_part[t as usize] as usize == p).collect();
            let ptris: Vec<[u32; 3]> = tris.iter().map(|&t| topo.tris[t as usize]).collect();
            let (boundary, loops) = boundary_loops(&ptris);
            let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
            for &n in nodes {
                *counts.entry(node_region[n as usize]).or_insert(0) += 1;
            }
            let major = counts.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map(|(&r, _)| r);
            let chain = major.filter(|&r| r < region_bones.len() && !region_bones[r].is_empty());
            let v = if loops > 2 {
                PartVolume::Unreliable
            } else if let Some(r) = chain {
                let bones = region_bones[r].clone();
                let line = Polyline::bind(&d.rig, &bones);
                let mut stations: Vec<Vec<u32>> = vec![Vec::new(); STATIONS];
                for &n in nodes {
                    if node_region[n as usize] != r {
                        continue;
                    }
                    let t = mesh.region_t.get(topo.rep[n as usize] as usize).copied().unwrap_or(0.0);
                    let m = ((t * STATIONS as f32).floor().max(0.0) as usize).min(STATIONS - 1);
                    stations[m].push(n);
                }
                let ts: Vec<f32> = (0..STATIONS).map(|m| (m as f32 + 0.5) / STATIONS as f32).collect();
                for (m, st) in stations.iter_mut().enumerate() {
                    let (a, _) = line.at_fraction(ts[m]);
                    let k = line.segment_at(ts[m]).min(bones.len() - 1);
                    let bw = Mat4::from_cols_array(&d.rig.bones[bones[k]].bind_world);
                    let (x, z) = (bw.x_axis.truncate().normalize_or_zero(), bw.z_axis.truncate().normalize_or_zero());
                    let mut keyed: Vec<(f32, u32)> = st
                        .iter()
                        .map(|&n| {
                            let r = topo.pos[n as usize] - a;
                            (r.dot(x).atan2(r.dot(z)), n)
                        })
                        .collect();
                    keyed.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.cmp(&q.1)));
                    *st = keyed.into_iter().map(|k| k.1).collect();
                }
                let skipped = stations.iter().filter(|s| s.len() < 3).count();
                if skipped * 4 > STATIONS {
                    PartVolume::Unreliable
                } else {
                    let world: Vec<Mat4> = d.rig.bones.iter().map(|b| Mat4::from_cols_array(&b.bind_world)).collect();
                    let bind = swept(&line, &chain_points(&bones, &world, &d.rig), &stations, &ts, &topo.pos);
                    PartVolume::Chain { bones, line, stations, ts, bind }
                }
            } else if boundary == 0 && !tris.is_empty() {
                let bind = signed_volume(&tris, &topo.tris, &topo.pos);
                PartVolume::Closed { tris, bind }
            } else {
                PartVolume::Unreliable
            };
            if matches!(v, PartVolume::Unreliable) {
                notes.push(
                    Diagnostic::info("deform.volume_unreliable", format!("part `{}` has no reliable volume; it has no volume threshold", part_names[p]))
                        .subject(part_names[p].clone()),
                );
            }
            volume.push(v);
        }
        let mut part_tris = vec![Vec::new(); part_names.len()];
        for (t, &p) in tri_part.iter().enumerate() {
            part_tris[p as usize].push(t as u32);
        }
        let skinned = mesh.joints.len() == nv && mesh.weights.len() == nv;
        let mut part_bones: Vec<std::collections::BTreeSet<usize>> = vec![Default::default(); part_names.len()];
        if skinned {
            for v in 0..nv {
                let p = vpart(v as u32) as usize;
                for k in 0..4 {
                    let (j, w) = (mesh.joints[v][k] as usize, mesh.weights[v][k]);
                    if w > 0.0 && j < d.rig.bones.len() {
                        let b = if crate::select::is_helper(&d.rig, j) { d.rig.bones[j].parent.map_or(j, |p| p as usize) } else { j };
                        part_bones[p].insert(b);
                    }
                }
            }
        }
        let part_bones: Vec<Vec<usize>> = part_bones.into_iter().map(|s| s.into_iter().collect()).collect();
        let mut adj: Vec<std::collections::BTreeSet<usize>> = vec![Default::default(); part_names.len()];
        for n in 0..topo.node_count() {
            let a = node_part[n] as usize;
            for &k in topo.neighbours(n) {
                let b = node_part[k as usize] as usize;
                if a != b {
                    adj[a].insert(b);
                }
            }
        }
        let part_adjacent: Vec<Vec<usize>> = adj.into_iter().map(|s| s.into_iter().collect()).collect();
        let mut zone_ids: BTreeMap<(u16, usize, u32), u32> = BTreeMap::new();
        let node_zone: Vec<u32> = (0..topo.node_count())
            .map(|n| {
                let t = mesh.region_t.get(topo.rep[n] as usize).copied().unwrap_or(0.0);
                let key = (node_part[n], node_region[n], ((t.clamp(0.0, 1.0) * 10.0).floor() as u32).min(9));
                let next = zone_ids.len() as u32;
                *zone_ids.entry(key).or_insert(next)
            })
            .collect();
        let zones = zone_ids.len();
        MeasureRest {
            part_tris,
            part_bones,
            part_adjacent,
            node_zone,
            zones,
            part_names,
            node_part,
            part_nodes,
            area_bind,
            tri_area_bind,
            tri_n_bind,
            volume,
            notes,
        }
    }

    /// The volume ratio of a part at node positions, unnormalised.
    pub fn volume_ratio(&self, p: usize, nodes: &[Vec3], world: &[Mat4], rig: &RigData, all: &[[u32; 3]]) -> Option<f32> {
        match &self.volume[p] {
            PartVolume::Closed { tris, bind } => {
                let v = signed_volume(tris, all, nodes);
                (*bind != 0.0).then(|| (v / bind) as f32)
            }
            other => match other.ratio(nodes, world, rig) {
                PartLambda::Ratio(r) => Some(r),
                PartLambda::Unreliable => None,
            },
        }
    }
}

/// The fields of a mesh `analyse` reads, positions and indices to be filled per call.
pub(crate) fn scratch_mesh(mesh: &MeshData) -> MeshData {
    MeshData {
        positions: mesh.positions.clone(),
        indices: mesh.indices.clone(),
        part_ids: mesh.part_ids.clone(),
        vertex_part: mesh.vertex_part.clone(),
        parts: mesh.parts.clone(),
        ..Default::default()
    }
}
