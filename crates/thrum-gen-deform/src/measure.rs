//! `Deformer::measure` and `Deformer::measure_pose`: one skinning per pose, rest data from
//! `MeasureRest`, one `analyse` of the measured surface (bounded or skipped on request).

use crate::deformer::{DeformedSurface, Deformer};
use crate::findings::DriverJoint;
use crate::linalg::{d3, rel_rotation, tri_cross, v3};
use crate::metrics::{
    scratch_mesh, AttachMetrics, DeformMetrics, MeasureContext, MeasureRest, PairMetrics, PartDriver, PartMetrics, Place, RegionMetrics, VertexScalars,
};
use crate::reference::{region_fit, Skinned};
use crate::spec::ElementSpec;
use glam::{Mat4, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::{Diagnostic, Pose, Transform};
use thrum_gen_mesh::analysis::{analyse, AnalysisOptions, MeshAnalysis};
use thrum_gen_rig::{ControlState, UNBOUNDED};

fn bucket(t: f32) -> [f32; 2] {
    let lo = ((t.clamp(0.0, 1.0) * 10.0).floor() / 10.0).min(0.9);
    [lo, ((lo + 0.1) * 10.0).round() / 10.0]
}

/// The bind analysis cached per (attached pairs, crossings counted).
pub(crate) type BindAnalysis = (Vec<(String, String)>, bool, MeshAnalysis);

impl Deformer {
    pub(crate) fn measure_rest(&self) -> &MeasureRest {
        self.measure_rest.get_or_init(|| MeasureRest::build(self))
    }

    pub(crate) fn place(&self, v: u32, value: f32) -> Place {
        let i = v as usize;
        let region = self.mesh.regions.get(i).map_or(usize::MAX, |&r| r as usize);
        Place {
            vertex: v,
            node: self.mesh.region_names.get(region).cloned().unwrap_or_default(),
            t: bucket(self.mesh.region_t.get(i).copied().unwrap_or(0.0)),
            value,
            elements: self.spec.elements.iter().zip(&self.masks).filter(|(_, m)| m.as_ref().is_some_and(|m| m[i] > 0.0)).map(|(e, _)| e.id.clone()).collect(),
        }
    }

    /// Model-space matrices of every bone of a skinned pose (`skin * bind_world`).
    pub(crate) fn world_of(&self, sk: &Skinned) -> Vec<Mat4> {
        sk.skin.iter().zip(&self.rig.bones).map(|(s, b)| *s * Mat4::from_cols_array(&b.bind_world)).collect()
    }

    /// The intended scale at every node, `(E_A, E_V)`: each bone carries its own scale (scale is
    /// not inherited, `docs/articulation.md` 4.9.1), so a node expects the skin-weighted blend of
    /// the area and volume factors of the bones that move it. A bone with axis scale `a = |W y|`
    /// and cross scale `c = sqrt(|W x| |W z|)` scales the lateral surface by `a c` and the volume
    /// by `a c^2`; a volume-keeping stretch (`c = a^-1/2`) gives `E_A = a^1/2` and `E_V = 1`.
    pub(crate) fn expectations(&self, world: &[Mat4]) -> Vec<(f32, f32)> {
        let per_bone: Vec<(f32, f32)> = world
            .iter()
            .map(|m| {
                let a = m.y_axis.truncate().length();
                let c = (m.x_axis.truncate().length() * m.z_axis.truncate().length()).sqrt();
                (a * c, a * c * c)
            })
            .collect();
        let mesh = &self.mesh;
        let skinned = mesh.joints.len() == mesh.positions.len() && mesh.weights.len() == mesh.positions.len();
        self.topo
            .rep
            .iter()
            .map(|&v| {
                if !skinned {
                    return (1.0, 1.0);
                }
                let (mut ea, mut ev, mut sum) = (0.0f32, 0.0f32, 0.0f32);
                for k in 0..4 {
                    let (j, w) = (mesh.joints[v as usize][k] as usize, mesh.weights[v as usize][k]);
                    if let (true, Some(e)) = (w > 0.0, per_bone.get(j)) {
                        ea += w * e.0;
                        ev += w * e.1;
                        sum += w;
                    }
                }
                if sum > 0.0 {
                    (ea / sum, ev / sum)
                } else {
                    (1.0, 1.0)
                }
            })
            .collect()
    }

    /// Normalised area ratio of every node (`None` for nodes with no bind area).
    pub(crate) fn node_area_ratios(&self, nodes: &[Vec3], expect: &[(f32, f32)]) -> Vec<Option<f32>> {
        let rest = self.measure_rest();
        let area = self.topo.node_areas(nodes);
        let min_area = 1e-12 * (self.diagonal as f64).powi(2);
        (0..self.topo.node_count())
            .map(|n| {
                let e = expect.get(n).map_or(1.0, |e| e.0);
                (rest.area_bind[n] >= min_area).then(|| (area[n] / rest.area_bind[n]) as f32 / e.max(1e-9))
            })
            .collect()
    }

    /// True when the state holds a channel at the end of its range.
    pub fn is_extreme(&self, state: &ControlState) -> bool {
        state.values.iter().any(|(ch, &v)| {
            self.art.channel(ch).is_some_and(|(_, k)| {
                [k.min, k.max].iter().any(|&end| end != k.neutral && end.abs() < UNBOUNDED * 0.5 && (v - end).abs() <= 1e-4 * end.abs().max(1.0))
            })
        })
    }

    /// Compare a deformed surface with the bind mesh (section 8).
    pub fn measure(&self, surface: &DeformedSurface, pose: &Pose, ctx: &MeasureContext) -> DeformMetrics {
        let sk = self.skinned(pose);
        let vpos: Vec<Vec3> = surface.positions.iter().map(|p| v3(*p)).collect();
        self.measure_with(&vpos, &sk, ctx)
    }

    /// Metrics of the runtime surface at a pose; with `options.reference`, the runtime-to-reference
    /// distance per part (`deform.fit_gap`) is filled in. The pose is skinned once.
    pub fn measure_pose(&self, pose: &Pose, channels: &ControlState, ctx: &MeasureContext) -> DeformMetrics {
        let sk = self.skinned(pose);
        let runtime = match self.fit_outcome() {
            Ok(fit) => self.runtime_with(&sk, channels, &fit.targets).0,
            Err(_) => sk.p1.clone(),
        };
        let mut m = self.measure_with(&runtime, &sk, ctx);
        m.extreme = self.is_extreme(channels);
        if !ctx.options.reference {
            return m;
        }
        let reference = self.reference_full(&sk, channels);
        let rest = self.measure_rest();
        let l = self.reference_length;
        for (p, pn) in rest.part_nodes.iter().enumerate() {
            let mut worst: Option<(f32, u32)> = None;
            for &n in pn {
                for &v in self.topo.verts(n as usize) {
                    let d = (runtime[v as usize] - reference[v as usize]).length() / l;
                    if worst.is_none_or(|(x, _)| d > x) {
                        worst = Some((d, v));
                    }
                }
            }
            if let Some(pm) = m.parts.get_mut(&rest.part_names[p]) {
                pm.fit_gap = Some(worst.map_or(0.0, |w| w.0));
                pm.worst_gap = worst.map(|(d, v)| self.place(v, d));
            }
        }
        m
    }

    pub(crate) fn measure_with(&self, vpos: &[Vec3], sk: &Skinned, ctx: &MeasureContext) -> DeformMetrics {
        let rest = self.measure_rest();
        let topo = &self.topo;
        let o = &ctx.options;
        let world = self.world_of(sk);
        let expect = self.expectations(&world);
        let e_of = |n: usize| expect.get(n).copied().unwrap_or((1.0, 1.0));
        let nodes = topo.node_positions(vpos);
        let area = topo.node_areas(&nodes);
        let ratio = self.node_area_ratios(&nodes, &expect);
        let min_area = 1e-12 * (self.diagonal as f64).powi(2);
        let nn = topo.node_count();
        let stretch: Vec<f32> = (0..nn)
            .map(|n| {
                topo.neighbours(n).iter().fold(0.0f32, |m, &k| {
                    let b = (topo.pos[n] - topo.pos[k as usize]).length();
                    if b > 0.0 {
                        m.max((nodes[n] - nodes[k as usize]).length() / b)
                    } else {
                        m
                    }
                })
            })
            .collect();
        let l = self.reference_length;
        let mut vertex = VertexScalars::default();
        for (i, p) in vpos.iter().enumerate() {
            let n = topo.node_of[i] as usize;
            vertex.area_ratio.push(ratio[n].unwrap_or(1.0));
            vertex.edge_stretch.push(stretch[n]);
            vertex.displacement_from_lbs.push((*p - sk.p1[i]).length() / l);
        }
        let mut parts = BTreeMap::new();
        for (p, pn) in rest.part_nodes.iter().enumerate() {
            let mut pm = PartMetrics::default();
            let (mut a_p, mut a_b, mut e_w, mut bad) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            let mut low: Option<(f32, u32)> = None;
            let mut high: Option<(f32, u32)> = None;
            for &n in pn {
                let n = n as usize;
                a_p += area[n];
                a_b += rest.area_bind[n];
                e_w += rest.area_bind[n] * e_of(n).0 as f64;
                if let Some(r) = ratio[n] {
                    if r < o.vertex_area_warn[0] || r > o.vertex_area_warn[1] {
                        bad += rest.area_bind[n];
                    }
                    if low.is_none_or(|(x, _)| r < x) {
                        low = Some((r, n as u32));
                    }
                    if high.is_none_or(|(x, _)| r > x) {
                        high = Some((r, n as u32));
                    }
                }
            }
            if a_b > 0.0 {
                pm.area_ratio = ((a_p / a_b) / (e_w / a_b).max(1e-12)) as f32;
                pm.bad_area_share = (bad / a_b) as f32;
            }
            pm.worst_low = low.map(|(r, n)| self.place(topo.rep[n as usize], r));
            pm.worst_high = high.map(|(r, n)| self.place(topo.rep[n as usize], r));
            let mut inv_worst: Option<(f32, usize)> = None;
            let mut col_worst: Option<(f32, usize)> = None;
            for &t in &rest.part_tris[p] {
                let t = t as usize;
                let tri = topo.tris[t];
                pm.triangles += 1;
                let c = tri_cross(nodes[tri[0] as usize], nodes[tri[1] as usize], nodes[tri[2] as usize]);
                let a = 0.5 * c.length();
                let dot = c.normalize_or_zero().dot(rest.tri_n_bind[t]);
                if dot < 0.0 {
                    pm.inverted += 1;
                    if inv_worst.is_none_or(|(x, _)| dot < x) {
                        inv_worst = Some((dot, t));
                    }
                }
                let ab = rest.tri_area_bind[t];
                if a < o.collapse_ratio * ab || (a as f64) < min_area {
                    pm.collapsed += 1;
                    let r = if ab > 0.0 { a / ab } else { 0.0 };
                    if col_worst.is_none_or(|(x, _)| r < x) {
                        col_worst = Some((r, t));
                    }
                }
            }
            pm.worst_inverted = inv_worst.map(|(x, t)| self.place(topo.tri_v[t][0], x));
            pm.worst_collapsed = col_worst.map(|(x, t)| self.place(topo.tri_v[t][0], x));
            match rest.volume_ratio(p, &nodes, &world, &self.rig, &topo.tris) {
                Some(r) => {
                    let ev = {
                        let (mut s, mut w) = (0.0f64, 0.0f64);
                        for &n in pn {
                            s += rest.area_bind[n as usize] * e_of(n as usize).1 as f64;
                            w += rest.area_bind[n as usize];
                        }
                        if w > 0.0 {
                            (s / w) as f32
                        } else {
                            1.0
                        }
                    };
                    pm.volume_ratio = Some(r / ev.max(1e-9));
                }
                None => pm.volume_unreliable = true,
            }
            pm.drivers = self.part_drivers(&rest.part_bones[p], &sk.locals);
            parts.insert(rest.part_names[p].clone(), pm);
        }
        let regions = self.region_metrics(&nodes);
        let (pairs, attachments, truncated) = self.crossings(vpos, sk, ctx);
        let (drivers, driver_twist_deg) = self.driver_joints(&sk.locals);
        let mut notes = rest.notes.clone();
        if truncated {
            notes.push(Diagnostic::warning("deform.analysis_truncated", "the intersection budget was reached; crossing counts are lower bounds"));
        }
        DeformMetrics { vertex, parts, regions, pairs, attachments, drivers, driver_twist_deg, notes, truncated, extreme: false }
    }

    fn region_metrics(&self, nodes: &[Vec3]) -> BTreeMap<String, RegionMetrics> {
        let rest = self.measure_rest();
        let mut out = BTreeMap::new();
        for pr in &self.plan.preserve {
            let e = &self.spec.elements[pr.slot];
            let ElementSpec::Preserve(ps) = &e.spec else {
                continue;
            };
            let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
            for &n in &pr.nodes {
                *counts.entry(rest.node_part[n as usize]).or_insert(0) += 1;
            }
            let part = counts.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map_or(0, |(&p, _)| p as usize);
            let reps: Vec<usize> = pr.nodes.iter().map(|&n| self.topo.rep[n as usize] as usize).collect();
            let ts: Vec<f32> = reps.iter().map(|&v| self.mesh.region_t.get(v).copied().unwrap_or(0.0)).collect();
            let node = reps.first().map_or(String::new(), |&v| self.place(v as u32, 0.0).node);
            let t = [ts.iter().copied().fold(f32::MAX, f32::min).min(1.0), ts.iter().copied().fold(f32::MIN, f32::max).max(0.0)];
            let fit = if pr.degenerate { None } else { region_fit(&pr.nodes, &pr.area, &pr.q, nodes, false) };
            let (dev_rms, dev_max, degenerate) = match fit {
                Some(s) => {
                    let sa: f64 = pr.area.iter().sum();
                    let rad = (pr.q.iter().zip(&pr.area).map(|(q, a)| a * q.length_squared()).sum::<f64>() / sa).sqrt().max(1e-12);
                    let (mut sum, mut max) = (0.0f64, 0.0f64);
                    for ((&n, si), a) in pr.nodes.iter().zip(&s).zip(&pr.area) {
                        let e = (d3(nodes[n as usize]) - *si).length();
                        sum += a * e * e;
                        max = max.max(e);
                    }
                    (((sum / sa).sqrt() / rad) as f32, (max / rad) as f32, false)
                }
                None => (0.0, 0.0, true),
            };
            out.insert(
                e.id.clone(),
                RegionMetrics {
                    element: e.id.clone(),
                    part: rest.part_names.get(part).cloned().unwrap_or_default(),
                    node,
                    t,
                    dev_rms,
                    dev_max,
                    max_deviation: ps.max_deviation,
                    degenerate,
                },
            );
        }
        out
    }

    /// Anatomy bones whose local transform differs from bind, with their descendants.
    fn moved_bones(&self, locals: &[Transform]) -> Vec<bool> {
        let n = self.base_rig.bones.len();
        let mut moved = vec![false; self.rig.bones.len()];
        for b in 1..n {
            let changed = locals.get(b).is_some_and(|t| *t != self.base_rig.bones[b].bind_local);
            let parent_moved = self.rig.bones[b].parent.is_some_and(|p| p != 0 && moved[p as usize]);
            moved[b] = changed || parent_moved;
        }
        moved
    }

    fn analysis_opts(attached: &[(String, String)], pairs: bool) -> AnalysisOptions {
        let mut o = AnalysisOptions { thickness_samples: 0, attachments: attached.to_vec(), ..Default::default() };
        if !pairs {
            o.intersection_budget = 0;
        }
        o
    }

    fn bind_analysis(&self, attached: &[(String, String)], pairs: bool) -> MeshAnalysis {
        if let Some((key, p, a)) = self.bind_analysis.borrow().as_ref() {
            if key.as_slice() == attached && *p == pairs {
                return a.clone();
            }
        }
        let mut scratch = self.scratch.borrow_mut();
        let mesh = scratch.get_or_insert_with(|| scratch_mesh(&self.mesh));
        mesh.positions.clone_from(&self.mesh.positions);
        mesh.indices.clone_from(&self.mesh.indices);
        let a = analyse(mesh, &Self::analysis_opts(attached, pairs));
        *self.bind_analysis.borrow_mut() = Some((attached.to_vec(), pairs, a.clone()));
        a
    }

    fn crossings(&self, vpos: &[Vec3], sk: &Skinned, ctx: &MeasureContext) -> (Vec<PairMetrics>, Vec<AttachMetrics>, bool) {
        let o = &ctx.options;
        let pairs_on = o.intersections;
        if !pairs_on && ctx.attached.is_empty() {
            return (Vec::new(), Vec::new(), false);
        }
        let rest = self.measure_rest();
        // Parts analysed in the pose: every part, or in bounded mode the moved parts and their
        // neighbours (plus attached pairs).
        let subset: Option<Vec<bool>> = (pairs_on && o.intersections_bounded).then(|| {
            let moved = self.moved_bones(&sk.locals);
            let np = rest.part_names.len();
            let mut keep = vec![false; np];
            for p in 0..np {
                if rest.part_bones[p].iter().any(|&b| moved.get(b).copied().unwrap_or(false)) {
                    keep[p] = true;
                    for &q in &rest.part_adjacent[p] {
                        keep[q] = true;
                    }
                }
            }
            for (c, par) in ctx.attached {
                for (p, name) in rest.part_names.iter().enumerate() {
                    if name == c || name == par {
                        keep[p] = true;
                    }
                }
            }
            keep
        });
        if subset.as_ref().is_some_and(|k| !k.iter().any(|&x| x)) && ctx.attached.is_empty() {
            return (Vec::new(), Vec::new(), false);
        }
        let bind = self.bind_analysis(ctx.attached, pairs_on);
        let pose = {
            let mut scratch = self.scratch.borrow_mut();
            let mesh = scratch.get_or_insert_with(|| scratch_mesh(&self.mesh));
            mesh.positions.clear();
            mesh.positions.extend(vpos.iter().map(|p| p.to_array()));
            mesh.indices.clear();
            match &subset {
                Some(keep) => {
                    let nv = vpos.len();
                    for t in self.mesh.indices.chunks_exact(3) {
                        let part = if (t[0] as usize) < nv { self.mesh.vertex_part.get(t[0] as usize).copied().unwrap_or(0) as usize } else { 0 };
                        if keep.get(part).copied().unwrap_or(true) {
                            mesh.indices.extend_from_slice(t);
                        }
                    }
                }
                None => mesh.indices.extend_from_slice(&self.mesh.indices),
            }
            analyse(mesh, &Self::analysis_opts(ctx.attached, pairs_on))
        };
        let attached = |a: &str, b: &str| ctx.attached.iter().any(|(c, p)| (c == a && p == b) || (c == b && p == a));
        let mut pairs = Vec::new();
        if pairs_on {
            for x in &pose.intersections {
                if attached(&x.a, &x.b) {
                    continue;
                }
                let b = bind.intersections.iter().find(|y| y.a == x.a && y.b == x.b).map_or(0, |y| y.pairs);
                pairs.push(PairMetrics { a: x.a.clone(), b: x.b.clone(), bind: b, pose: x.pairs, new: x.pairs.saturating_sub(b) });
            }
        }
        let band = (o.attach_gap_fraction * bind.diagonal).max(1e-4);
        let attachments = ctx
            .attached
            .iter()
            .map(|(c, p)| {
                let gb = bind.attachment(c, p).map_or(0.0, |a| a.gap);
                let gp = pose.attachment(c, p).map_or(0.0, |a| a.gap);
                AttachMetrics { child: c.clone(), parent: p.clone(), gap_bind: gb, gap_pose: gp, growth: gp - gb, band }
            })
            .collect();
        (pairs, attachments, pairs_on && (pose.truncated || bind.truncated))
    }

    fn relative(&self, locals: &[Transform], b: usize) -> Option<(f32, f32, [f32; 4])> {
        let t = locals.get(b)?;
        let mut q = rel_rotation(&self.base_rig.bones.get(b)?.bind_local, t);
        if q.w < 0.0 {
            q = -q;
        }
        let angle = 2.0 * q.w.min(1.0).acos();
        Some((angle, (2.0 * q.y.atan2(q.w)).to_degrees(), q.to_array()))
    }

    fn part_drivers(&self, bones: &[usize], locals: &[Transform]) -> Vec<PartDriver> {
        let mut v: Vec<(f32, usize, f32, [f32; 4])> = bones
            .iter()
            .filter(|&&b| b >= 1 && b < self.base_rig.bones.len())
            .filter_map(|&b| self.relative(locals, b).map(|(a, t, q)| (a, b, t, q)))
            .filter(|x| x.0 > 0.1)
            .collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        v.truncate(3);
        v.into_iter()
            .map(|(a, b, t, q)| PartDriver {
                bone: self.base_rig.bones[b].id.clone(),
                angle_deg: a.to_degrees(),
                twist_deg: t,
                rotation: q,
                parent: self.base_rig.bones[b].parent.filter(|&p| p != 0).map(|p| self.base_rig.bones[p as usize].id.clone()),
            })
            .collect()
    }

    fn driver_joints(&self, locals: &[Transform]) -> (Vec<DriverJoint>, Vec<f32>) {
        let all: Vec<usize> = (1..self.base_rig.bones.len()).collect();
        let d = self.part_drivers(&all, locals);
        (d.iter().map(|p| DriverJoint { bone: p.bone.clone(), angle_deg: p.angle_deg }).collect(), d.iter().map(|p| p.twist_deg).collect())
    }
}
