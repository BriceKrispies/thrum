//! The reference deformer (section 3): the build-time plan of every stage and the stages
//! themselves, plus the normals of section 3.7.

use crate::deformer::Deformer;
use crate::linalg::{best_rotation, d3, f3, normal_matrix, rel_rotation, smoothstep, v3};
use crate::rigedit::helper_pose;
use crate::select::{bone_axis, is_helper};
use crate::spec::{ElementSpec, VolumeSpec};
use crate::topo::Topology;
use glam::{DMat3, DVec3, Mat3, Mat4, Quat, Vec3};
use thrum_gen_core::{MeshData, Pose, RigData, Transform};
use thrum_gen_rig::{deform_positions, skin_matrices, Articulation, ControlState};

pub(crate) const NONE: u32 = u32::MAX;

/// A skinned pose: what every stage reads.
pub(crate) struct Skinned {
    /// Locals of every bone of the edited rig, helpers filled.
    pub locals: Vec<Transform>,
    pub skin: Vec<Mat4>,
    /// Stage 1, per vertex.
    pub p1: Vec<Vec3>,
    /// Upper-left 3x3 of the blended skin matrix, per vertex (weights normalised).
    pub m3: Vec<Mat3>,
    /// True where every influence has an identity skin matrix.
    pub rest: Vec<bool>,
}

pub(crate) struct RelaxRest {
    pub iterations: usize,
    pub lambda: f32,
    pub support: Vec<u32>,
    /// Node to its index in `support`, `NONE` outside.
    pub local: Vec<u32>,
    pub ring: Vec<u32>,
    pub nodes: Vec<u32>,
    pub detail: Vec<Vec3>,
}

pub(crate) struct PreserveRest {
    pub slot: usize,
    pub allow_scale: bool,
    pub nodes: Vec<u32>,
    pub area: Vec<f64>,
    pub q: Vec<DVec3>,
    pub degenerate: bool,
}

pub(crate) struct CrossRest {
    pub strength: f32,
    /// The listed channels the articulation has.
    pub channels: Vec<String>,
}

pub(crate) struct VolumeRest {
    pub bulge: Option<(f32, f32)>,
    pub cross: Option<CrossRest>,
}

#[derive(Clone, Copy)]
pub(crate) struct BulgeInfo {
    pub child: u32,
    pub g: f32,
    pub r: Vec3,
}

/// Static per-stage data.
pub(crate) struct Plan {
    pub blend: Vec<f32>,
    pub relax: Vec<RelaxRest>,
    pub relax_owner: Vec<u32>,
    pub relax_s: Vec<f32>,
    pub preserve: Vec<PreserveRest>,
    pub preserve_owner: Vec<u32>,
    pub preserve_k: Vec<f32>,
    pub volume: Vec<VolumeRest>,
    pub volume_owner: Vec<u32>,
    pub volume_m: Vec<f32>,
    pub bulge: Vec<BulgeInfo>,
}

/// `L^n` on the support nodes, in support order; nodes outside the support keep their values.
/// Works on support-sized buffers only.
pub(crate) fn smooth_local(topo: &Topology, start: &[Vec3], support: &[u32], local: &[u32], iterations: usize, lambda: f32) -> Vec<Vec3> {
    let mut cur: Vec<Vec3> = support.iter().map(|&n| start[n as usize]).collect();
    let mut next = cur.clone();
    for _ in 0..iterations {
        for (li, &n) in support.iter().enumerate() {
            let nb = topo.neighbours(n as usize);
            if nb.is_empty() {
                next[li] = cur[li];
                continue;
            }
            let mut s = Vec3::ZERO;
            for &k in nb {
                let lk = local[k as usize];
                s += if lk == NONE { start[k as usize] } else { cur[lk as usize] };
            }
            let mean = s / nb.len() as f32;
            next[li] = cur[li] + (mean - cur[li]) * lambda;
        }
        std::mem::swap(&mut cur, &mut next);
    }
    cur
}

/// The frame `[T, B, N]` of a node (section 3.3); `u` gives node positions.
fn node_frame(topo: &Topology, n: usize, u: impl Fn(usize) -> Vec3) -> Mat3 {
    let mut acc = Vec3::ZERO;
    for &t in topo.node_tris(n) {
        let [a, b, c] = topo.tris[t as usize];
        acc += crate::linalg::tri_cross(u(a as usize), u(b as usize), u(c as usize));
    }
    let nrm = acc.try_normalize().unwrap_or(Vec3::Z);
    let t = match topo.neighbours(n).first() {
        Some(&k) => {
            let e = u(k as usize) - u(n);
            (e - nrm * nrm.dot(e)).try_normalize()
        }
        None => None,
    };
    let t = t.unwrap_or_else(|| nrm.any_orthonormal_vector());
    Mat3::from_cols(t, nrm.cross(t), nrm)
}

fn local_index(nn: usize, support: &[u32]) -> Vec<u32> {
    let mut local = vec![NONE; nn];
    for (i, &n) in support.iter().enumerate() {
        local[n as usize] = i as u32;
    }
    local
}

fn owners(nv: usize, slots: &[(usize, &[f32], f32)]) -> (Vec<u32>, Vec<f32>) {
    let mut owner = vec![NONE; nv];
    let mut k = vec![0.0f32; nv];
    for (slot, mask, scale) in slots {
        for i in 0..nv {
            if mask[i] > 0.0 {
                owner[i] = *slot as u32;
                k[i] = mask[i] * scale;
            }
        }
    }
    (owner, k)
}

fn node_mask(topo: &Topology, mask: &[f32]) -> Vec<u32> {
    (0..topo.node_count() as u32).filter(|&n| topo.verts(n as usize).iter().any(|&v| mask[v as usize] > 0.0)).collect()
}

/// Per-vertex joint pairs for the bulge term: the two largest anatomy influences (helper weight
/// counted on its parent) when one is the rig parent of the other.
fn bulge_info(mesh: &MeshData, rig: &RigData) -> Vec<BulgeInfo> {
    let none = BulgeInfo { child: NONE, g: 0.0, r: Vec3::ZERO };
    let nv = mesh.positions.len();
    if mesh.joints.len() != nv || mesh.weights.len() != nv {
        return vec![none; nv];
    }
    (0..nv)
        .map(|i| {
            let mut acc: Vec<(usize, f32)> = Vec::with_capacity(4);
            let mut sum = 0.0f32;
            for k in 0..4 {
                let (j, w) = (mesh.joints[i][k] as usize, mesh.weights[i][k]);
                if w <= 0.0 || j >= rig.bones.len() {
                    continue;
                }
                let b = if is_helper(rig, j) { rig.bones[j].parent.map_or(j, |p| p as usize) } else { j };
                sum += w;
                match acc.iter_mut().find(|e| e.0 == b) {
                    Some(e) => e.1 += w,
                    None => acc.push((b, w)),
                }
            }
            if acc.len() < 2 || sum <= 0.0 {
                return none;
            }
            acc.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            let (k0, w0) = acc[0];
            let (k1, w1) = acc[1];
            let (a, c) = if rig.bones[k1].parent == Some(k0 as u32) {
                (k0, k1)
            } else if rig.bones[k0].parent == Some(k1 as u32) {
                (k1, k0)
            } else {
                return none;
            };
            let (jp, yc) = bone_axis(rig, c);
            let (_, ya) = bone_axis(rig, a);
            let d = (ya + yc).try_normalize().unwrap_or(ya);
            let p = v3(mesh.positions[i]) - jp;
            BulgeInfo { child: c as u32, g: 4.0 * (w0 / sum) * (w1 / sum), r: p - d * p.dot(d) }
        })
        .collect()
}

impl Plan {
    pub fn build(mesh: &MeshData, rig: &RigData, art: &Articulation, topo: &Topology, specs: &[(usize, &ElementSpec, &[f32])]) -> Plan {
        let nv = mesh.positions.len();
        let mut blend = vec![0.0f32; nv];
        let mut relax_slots = Vec::new();
        let mut preserve_slots = Vec::new();
        let mut volume_slots = Vec::new();
        let mut relax = Vec::new();
        let mut preserve = Vec::new();
        let mut volume = Vec::new();
        let node_pos = &topo.pos;
        let bind_area = topo.node_areas(node_pos);
        for &(slot, spec, mask) in specs {
            match spec {
                ElementSpec::Blend(b) => {
                    for i in 0..nv {
                        if mask[i] > 0.0 {
                            blend[i] = mask[i] * b.factor;
                        }
                    }
                }
                ElementSpec::Relax(r) => {
                    let idx = relax.len();
                    relax_slots.push((idx, mask, r.strength));
                    let nodes = node_mask(topo, mask);
                    let n = r.iterations.clamp(1, 32) as usize;
                    let support = topo.grow(&nodes, n + 1);
                    let ring = topo.grow(&nodes, 1);
                    let local = local_index(topo.node_count(), &support);
                    let u0 = smooth_local(topo, node_pos, &support, &local, n, r.lambda);
                    let at = |k: usize| if local[k] == NONE { node_pos[k] } else { u0[local[k] as usize] };
                    let detail = nodes
                        .iter()
                        .map(|&k| {
                            let f = node_frame(topo, k as usize, at);
                            f.transpose() * (node_pos[k as usize] - at(k as usize))
                        })
                        .collect();
                    relax.push(RelaxRest { iterations: n, lambda: r.lambda, support, local, ring, nodes, detail });
                }
                ElementSpec::Preserve(p) => {
                    let idx = preserve.len();
                    preserve_slots.push((idx, mask, p.strength));
                    let nodes = node_mask(topo, mask);
                    let area: Vec<f64> = nodes.iter().map(|&k| bind_area[k as usize]).collect();
                    let sa: f64 = area.iter().sum();
                    let c0 = if sa > 0.0 { nodes.iter().zip(&area).map(|(&k, a)| d3(node_pos[k as usize]) * *a).sum::<DVec3>() / sa } else { DVec3::ZERO };
                    let q: Vec<DVec3> = nodes.iter().map(|&k| d3(node_pos[k as usize]) - c0).collect();
                    let mut h = DMat3::ZERO;
                    for (qi, a) in q.iter().zip(&area) {
                        h += outer(*qi * *a, *qi);
                    }
                    let deg = nodes.len() < 4 || sa <= 0.0 || best_rotation(h).is_none();
                    preserve.push(PreserveRest { slot, allow_scale: p.allow_scale, nodes, area, q, degenerate: deg });
                }
                ElementSpec::Volume(v) => {
                    let idx = volume.len();
                    volume_slots.push((idx, mask, 1.0));
                    volume.push(VolumeRest { bulge: v.bulge.as_ref().map(|b| (b.strength, b.max_angle_deg.to_radians())), cross: cross_rest(v, art) });
                }
                _ => {}
            }
        }
        let (relax_owner, relax_s) = owners(nv, &relax_slots);
        let (preserve_owner, preserve_k) = owners(nv, &preserve_slots);
        let (volume_owner, volume_m) = owners(nv, &volume_slots);
        Plan { blend, relax, relax_owner, relax_s, preserve, preserve_owner, preserve_k, volume, volume_owner, volume_m, bulge: bulge_info(mesh, rig) }
    }
}

fn cross_rest(v: &VolumeSpec, art: &Articulation) -> Option<CrossRest> {
    let c = v.cross_scale.as_ref()?;
    let channels: Vec<String> = c.channels.iter().filter(|ch| art.channel(ch).is_some()).cloned().collect();
    (!channels.is_empty()).then_some(CrossRest { strength: c.strength, channels })
}

pub(crate) fn outer(a: DVec3, b: DVec3) -> DMat3 {
    DMat3::from_cols(a * b.x, a * b.y, a * b.z)
}

/// Rigid best fit of a region (section 3.4): the fitted position of each region node, or `None`
/// when degenerate.
pub(crate) fn region_fit(nodes: &[u32], area: &[f64], q: &[DVec3], pos: &[Vec3], allow_scale: bool) -> Option<Vec<DVec3>> {
    if nodes.len() < 4 {
        return None;
    }
    let sa: f64 = area.iter().sum();
    if sa <= 0.0 {
        return None;
    }
    let c = nodes.iter().zip(area).map(|(&k, a)| d3(pos[k as usize]) * *a).sum::<DVec3>() / sa;
    let mut h = DMat3::ZERO;
    for ((&k, qi), a) in nodes.iter().zip(q).zip(area) {
        h += outer(*qi * *a, d3(pos[k as usize]) - c);
    }
    let r = best_rotation(h)?;
    let scale = if allow_scale {
        let num: f64 = nodes.iter().zip(area).map(|(&k, a)| a * (d3(pos[k as usize]) - c).length_squared()).sum();
        let den: f64 = q.iter().zip(area).map(|(qi, a)| a * qi.length_squared()).sum();
        if den > 0.0 {
            (num / den).sqrt()
        } else {
            1.0
        }
    } else {
        1.0
    };
    Some(q.iter().map(|qi| c + r * (*qi * scale)).collect())
}

/// Gram-Schmidt rotation of a 3x3 (columns X, Y, Z).
fn orthonormal(l: Mat3) -> Mat3 {
    let x = l.x_axis.try_normalize().unwrap_or(Vec3::X);
    let y = (l.y_axis - x * l.y_axis.dot(x)).try_normalize().unwrap_or_else(|| x.any_orthonormal_vector());
    let z0 = l.z_axis - x * l.z_axis.dot(x) - y * l.z_axis.dot(y);
    let z = z0.try_normalize().unwrap_or_else(|| x.cross(y));
    Mat3::from_cols(x, y, z)
}

fn is_identity(m: &Mat4) -> bool {
    m.to_cols_array().iter().zip(Mat4::IDENTITY.to_cols_array()).all(|(a, b)| (a - b).abs() <= 1e-5)
}

impl Deformer {
    /// True when the anatomy locals equal the bind locals.
    pub(crate) fn is_bind(&self, pose: &Pose) -> bool {
        self.base_rig.bones.iter().enumerate().all(|(i, b)| pose.locals.get(i).is_none_or(|t| *t == b.bind_local))
    }

    pub(crate) fn skinned(&self, pose: &Pose) -> Skinned {
        let full = helper_pose(&self.rig, pose);
        let arr = skin_matrices(&self.rig, &full);
        let p1: Vec<Vec3> = deform_positions(&self.mesh, &arr).into_iter().map(v3).collect();
        let skin: Vec<Mat4> = arr.iter().map(Mat4::from_cols_array).collect();
        let ident: Vec<bool> = skin.iter().map(is_identity).collect();
        let m4: Vec<Mat3> = skin.iter().map(|m| Mat3::from_mat4(*m)).collect();
        let nv = self.mesh.positions.len();
        let skinned = self.mesh.joints.len() == nv && self.mesh.weights.len() == nv;
        let mut m3 = vec![Mat3::IDENTITY; nv];
        let mut rest = vec![true; nv];
        if skinned {
            for i in 0..nv {
                let mut acc = Mat3::ZERO;
                let mut sum = 0.0f32;
                let mut r = true;
                for (&j, &w) in self.mesh.joints[i].iter().zip(&self.mesh.weights[i]) {
                    if let Some(m) = m4.get(j as usize) {
                        if w > 0.0 {
                            acc += *m * w;
                            sum += w;
                            r &= ident[j as usize];
                        }
                    }
                }
                if sum > 0.0 {
                    m3[i] = acc * (1.0 / sum);
                }
                rest[i] = r;
            }
        }
        Skinned { locals: full.locals, skin, p1, m3, rest }
    }

    /// Stages 1 to 5.
    pub(crate) fn reference_positions(&self, sk: &Skinned, channels: &ControlState) -> Vec<Vec3> {
        let mut p = sk.p1.clone();
        self.stage_blend(sk, &mut p);
        let p = self.stage_relax(sk, p);
        let p = self.stage_preserve(sk, p);
        self.stage_volume(sk, channels, p)
    }

    #[allow(clippy::needless_range_loop)]
    fn stage_blend(&self, sk: &Skinned, p: &mut [Vec3]) {
        let plan = &self.plan;
        if !plan.blend.iter().any(|&b| b > 0.0) {
            return;
        }
        let nb = sk.skin.len();
        let mut q = Vec::with_capacity(nb);
        let mut a = Vec::with_capacity(nb);
        let mut dq = Vec::with_capacity(nb);
        for m in &sk.skin {
            let l = Mat3::from_mat4(*m);
            let r = orthonormal(l);
            let qj = Quat::from_mat3(&r).normalize();
            let t = m.w_axis.truncate();
            q.push(qj);
            a.push(r.transpose() * l);
            dq.push(Quat::from_xyzw(t.x, t.y, t.z, 0.0) * qj * 0.5);
        }
        let mesh = &self.mesh;
        for i in 0..p.len() {
            let b = plan.blend[i];
            if b <= 0.0 || sk.rest[i] {
                continue;
            }
            let mut am = Mat3::ZERO;
            let mut qs = Quat::from_xyzw(0.0, 0.0, 0.0, 0.0);
            let mut ds = Quat::from_xyzw(0.0, 0.0, 0.0, 0.0);
            let mut qref: Option<Quat> = None;
            let mut sum = 0.0f32;
            for (&j, &w) in mesh.joints[i].iter().zip(&mesh.weights[i]) {
                let j = j as usize;
                if w <= 0.0 || j >= nb {
                    continue;
                }
                let r = *qref.get_or_insert(q[j]);
                let sgn = if q[j].dot(r) < 0.0 { -1.0 } else { 1.0 };
                am += a[j] * w;
                qs += q[j] * (w * sgn);
                ds += dq[j] * (w * sgn);
                sum += w;
            }
            if sum <= 0.0 {
                continue;
            }
            am *= 1.0 / sum;
            let n = qs.length();
            if n <= 1e-12 {
                continue;
            }
            let qn = qs * (1.0 / n);
            let dn = ds * (1.0 / n);
            let x = am * v3(mesh.positions[i]);
            let tq = dn * qn.conjugate();
            let pdq = qn * x + 2.0 * Vec3::new(tq.x, tq.y, tq.z);
            p[i] += (pdq - p[i]) * b;
        }
    }

    fn stage_relax(&self, sk: &Skinned, p2: Vec<Vec3>) -> Vec<Vec3> {
        let plan = &self.plan;
        if plan.relax.is_empty() {
            return p2;
        }
        let topo = &self.topo;
        let node_rest: Vec<bool> = (0..topo.node_count()).map(|n| topo.verts(n).iter().all(|&v| sk.rest[v as usize])).collect();
        let start = topo.node_positions(&p2);
        let mut p3 = p2.clone();
        for (ri, r) in plan.relax.iter().enumerate() {
            if r.ring.iter().all(|&n| node_rest[n as usize]) {
                continue;
            }
            let u = smooth_local(topo, &start, &r.support, &r.local, r.iterations, r.lambda);
            let at = |k: usize| if r.local[k] == NONE { start[k] } else { u[r.local[k] as usize] };
            for (&n, c) in r.nodes.iter().zip(&r.detail) {
                let f = node_frame(topo, n as usize, at);
                let target = at(n as usize) + f * *c;
                for &v in topo.verts(n as usize) {
                    let v = v as usize;
                    if plan.relax_owner[v] == ri as u32 {
                        p3[v] = p2[v] + (target - p2[v]) * plan.relax_s[v];
                    }
                }
            }
        }
        p3
    }

    fn stage_preserve(&self, sk: &Skinned, p3: Vec<Vec3>) -> Vec<Vec3> {
        let plan = &self.plan;
        if plan.preserve.is_empty() {
            return p3;
        }
        let topo = &self.topo;
        let nodes_p = topo.node_positions(&p3);
        let mut p4 = p3.clone();
        for (pi, pr) in plan.preserve.iter().enumerate() {
            if pr.degenerate {
                continue;
            }
            if pr.nodes.iter().all(|&n| topo.verts(n as usize).iter().all(|&v| sk.rest[v as usize])) {
                continue;
            }
            let Some(fit) = region_fit(&pr.nodes, &pr.area, &pr.q, &nodes_p, pr.allow_scale) else {
                continue;
            };
            for (&n, s) in pr.nodes.iter().zip(&fit) {
                let s = f3(*s);
                for &v in topo.verts(n as usize) {
                    let v = v as usize;
                    if plan.preserve_owner[v] == pi as u32 {
                        p4[v] = p3[v] + (s - p3[v]) * plan.preserve_k[v];
                    }
                }
            }
        }
        p4
    }

    #[allow(clippy::needless_range_loop)]
    fn stage_volume(&self, sk: &Skinned, channels: &ControlState, p4: Vec<Vec3>) -> Vec<Vec3> {
        let plan = &self.plan;
        if plan.volume.is_empty() {
            return p4;
        }
        let mut p5 = p4.clone();
        // Bulge.
        for i in 0..p5.len() {
            let o = plan.volume_owner[i];
            if o == NONE {
                continue;
            }
            let vr = &plan.volume[o as usize];
            let (Some((strength, max_angle)), info) = (vr.bulge, plan.bulge[i]) else {
                continue;
            };
            if info.child == NONE || info.g <= 0.0 {
                continue;
            }
            let c = info.child as usize;
            let qc = rel_rotation(&self.rig.bones[c].bind_local, &sk.locals[c]);
            let theta = (2.0 * qc.w.abs().min(1.0).acos()).min(max_angle);
            if theta <= 0.0 {
                continue;
            }
            let k = strength * plan.volume_m[i] * info.g * (1.0 / (theta * 0.5).cos() - 1.0);
            p5[i] += sk.m3[i] * (info.r * k);
        }
        // Cross-scale compensation.
        let active: Vec<usize> = (0..plan.volume.len())
            .filter(|&k| {
                plan.volume[k].cross.as_ref().is_some_and(|c| {
                    c.channels.iter().any(|ch| {
                        let neutral = self.art.channel(ch).map_or(0.0, |(_, comp)| comp.neutral);
                        channels.value(&self.art, ch) != neutral
                    })
                })
            })
            .collect();
        if active.is_empty() {
            return p5;
        }
        // One factor per station of the swept section (section 8.3) of every chain part: the
        // station's measured volume (cross-section area times axial spacing, against bind) over
        // the volume its bones intend. Bone scale is not inherited, so where a scaled bone meets
        // a rigid one the intended scale changes across the weight band and only a local factor
        // keeps the volume there.
        let rest = self.measure_rest();
        let expect = self.expectations(&self.world_of(sk));
        let nodes4 = self.topo.node_positions(&p4);
        let bind = &self.topo.pos;
        for pv in &rest.volume {
            let crate::metrics::PartVolume::Chain { stations, .. } = pv else {
                continue;
            };
            let valid: Vec<usize> = (0..stations.len()).filter(|&m| stations[m].len() >= 3).collect();
            let centre = |m: usize, p: &[Vec3]| stations[m].iter().map(|&n| p[n as usize]).sum::<Vec3>() / stations[m].len() as f32;
            for (vi, &m) in valid.iter().enumerate() {
                let owners: Vec<(usize, usize)> = stations[m]
                    .iter()
                    .flat_map(|&n| self.topo.verts(n as usize).iter().map(move |&v| (n as usize, v as usize)))
                    .filter(|&(_, v)| plan.volume_owner[v] != NONE && active.contains(&(plan.volume_owner[v] as usize)))
                    .collect();
                if owners.is_empty() {
                    continue;
                }
                let (a, b) = (valid[vi.saturating_sub(1)], valid[(vi + 1).min(valid.len() - 1)]);
                if a == b {
                    continue;
                }
                let (c4, c0) = (centre(m, &nodes4), centre(m, bind));
                let (d4, d0) = (centre(b, &nodes4) - centre(a, &nodes4), centre(b, bind) - centre(a, bind));
                let (Some(t4), Some(t0)) = (d4.try_normalize(), d0.try_normalize()) else {
                    continue;
                };
                let area4 = crate::metrics::polygon_area(&stations[m], &nodes4, c4, t4);
                let area0 = crate::metrics::polygon_area(&stations[m], bind, c0, t0);
                let ev = stations[m].iter().map(|&n| expect[n as usize].1 as f64).sum::<f64>() / stations[m].len() as f64;
                if area0 <= 0.0 || ev <= 0.0 {
                    continue;
                }
                let v = (area4 / area0) * (d4.length() / d0.length()) as f64 / ev;
                let lambda = if v > 0.0 { ((1.0 / v).sqrt() as f32).clamp(0.5, 2.0) } else { 2.0 };
                for (_, i) in owners {
                    let Some(c) = &plan.volume[plan.volume_owner[i] as usize].cross else {
                        continue;
                    };
                    let r = p4[i] - c4;
                    let perp = r - t4 * r.dot(t4);
                    p5[i] += perp * (c.strength * plan.volume_m[i] * (lambda - 1.0));
                }
            }
        }
        p5
    }

    /// Stage 6: sculpt correctives.
    pub(crate) fn stage_sculpt(&self, sk: &Skinned, channels: &ControlState, p: &mut [Vec3]) {
        for s in &self.sculpts {
            let Some(d) = &self.drivers[s.element] else {
                continue;
            };
            let w = d.eval(&self.rig, &sk.locals, channels, &self.art);
            if w <= 0.0 {
                continue;
            }
            for &(i, delta) in &s.delta {
                let i = i as usize;
                p[i] += sk.m3[i] * (delta * w);
            }
        }
    }

    /// Bind normals of the mesh (computed from faces where the mesh carries none).
    pub(crate) fn bind_normal(&self, i: usize) -> Vec3 {
        match self.mesh.normals.get(i) {
            Some(n) => v3(*n),
            None => self.topo.area_normal(self.topo.node_of[i] as usize, &self.topo.pos).try_normalize().unwrap_or(Vec3::Y),
        }
    }

    /// `N1`: bind normals carried by the inverse-transpose of each vertex's blended 3x3.
    pub(crate) fn lbs_normals(&self, sk: &Skinned) -> Vec<Vec3> {
        (0..sk.p1.len()).map(|i| (normal_matrix(sk.m3[i]) * self.bind_normal(i)).try_normalize().unwrap_or(Vec3::Y)).collect()
    }

    /// Section 3.7.
    pub(crate) fn surface_normals(&self, sk: &Skinned, fin: &[Vec3]) -> Vec<Vec3> {
        let mut n1 = self.lbs_normals(sk);
        let topo = &self.topo;
        let nn = topo.node_count();
        let moved: Vec<bool> = (0..nn).map(|n| topo.verts(n).iter().any(|&v| fin[v as usize] != sk.p1[v as usize])).collect();
        if !moved.iter().any(|&m| m) {
            return n1;
        }
        let pf = topo.node_positions(fin);
        let pl = topo.node_positions(&sk.p1);
        for n in 0..nn {
            if !(moved[n] || topo.neighbours(n).iter().any(|&k| moved[k as usize])) {
                continue;
            }
            let a = topo.area_normal(n, &pf).try_normalize().unwrap_or(Vec3::ZERO);
            let b = topo.area_normal(n, &pl).try_normalize().unwrap_or(Vec3::ZERO);
            for &v in topo.verts(n) {
                let v = v as usize;
                n1[v] = (n1[v] + a - b).try_normalize().unwrap_or(n1[v]);
            }
        }
        n1
    }

    /// The blended skinning of displaced bind positions, exactly as `deform_positions` computes
    /// it, for the listed vertices; every other vertex keeps `p1`.
    pub(crate) fn lbs_of(&self, sk: &Skinned, displaced: &[(u32, Vec3)]) -> Vec<Vec3> {
        let mut out = sk.p1.clone();
        let mesh = &self.mesh;
        if mesh.joints.len() != mesh.positions.len() || mesh.weights.len() != mesh.positions.len() {
            for &(i, p) in displaced {
                out[i as usize] = p;
            }
            return out;
        }
        for &(i, pos) in displaced {
            let i = i as usize;
            let mut acc = Vec3::ZERO;
            let mut sum = 0.0f32;
            for (&joint, &w) in mesh.joints[i].iter().zip(&mesh.weights[i]) {
                if let Some(m) = sk.skin.get(joint as usize) {
                    if w > 0.0 {
                        acc += m.transform_point3(pos) * w;
                        sum += w;
                    }
                }
            }
            out[i] = if sum > 0.0 { acc / sum } else { pos };
        }
        out
    }
}

/// `1 - smoothstep(x)` and friends (section 6).
pub(crate) fn falloff(kind: crate::spec::Falloff, x: f32) -> f32 {
    if x >= 1.0 {
        return 0.0;
    }
    let x = x.max(0.0);
    match kind {
        crate::spec::Falloff::Smooth => 1.0 - smoothstep(x),
        crate::spec::Falloff::Linear => 1.0 - x,
        crate::spec::Falloff::Gaussian => ((-4.0 * x * x).exp() - (-4.0f32).exp()) / (1.0 - (-4.0f32).exp()),
    }
}
