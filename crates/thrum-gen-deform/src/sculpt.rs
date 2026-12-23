//! Sculpt operations (section 6): semantic centres and bind-space deltas.

use crate::linalg::{v3, wrap_pi};
use crate::reference::falloff;
use crate::select::{node_bones, resolve_selector, Polyline, SelectEnv};
use crate::spec::{Direction, SculptKind, SculptOp};
use crate::topo::Topology;
use glam::{Mat3, Mat4, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::{Diagnostic, MeshData, RigData};

/// The summed delta of a sculpt corrective, sparse and in vertex order.
pub(crate) struct SculptTarget {
    pub element: usize,
    pub delta: Vec<(u32, Vec3)>,
    pub dnrm: Vec<(u32, Vec3)>,
}

struct ChainFrame {
    line: Polyline,
    bones: Vec<usize>,
}

fn chain_of<'a>(cache: &'a mut BTreeMap<usize, Option<ChainFrame>>, mesh: &MeshData, rig: &RigData, region: usize) -> Option<&'a ChainFrame> {
    cache
        .entry(region)
        .or_insert_with(|| {
            let node = mesh.region_names.get(region)?;
            let bones = node_bones(rig, node);
            if bones.is_empty() {
                return None;
            }
            Some(ChainFrame { line: Polyline::bind(rig, &bones), bones })
        })
        .as_ref()
}

fn bone_xz(rig: &RigData, b: usize) -> (Vec3, Vec3) {
    let m = Mat4::from_cols_array(&rig.bones[b].bind_world);
    (m.x_axis.truncate().normalize_or_zero(), m.z_axis.truncate().normalize_or_zero())
}

/// Bind normals per vertex (mesh normals, or face normals where the mesh has none).
fn bind_normals(mesh: &MeshData, topo: &Topology) -> Vec<Vec3> {
    (0..mesh.positions.len())
        .map(|i| match mesh.normals.get(i) {
            Some(n) => v3(*n),
            None => topo.area_normal(topo.node_of[i] as usize, &topo.pos).normalize_or_zero(),
        })
        .collect()
}

/// The delta of one sculpt corrective: the sum of its operations, times the element mask.
pub(crate) fn sculpt_target(
    env: &SelectEnv,
    element: usize,
    ops: &[SculptOp],
    element_mask: &[f32],
    issues: &mut Vec<Diagnostic>,
    subject: &str,
) -> SculptTarget {
    let mesh = env.mesh;
    let rig = env.rig;
    let topo = env.topo;
    let nv = mesh.positions.len();
    let l = env.reference_length.max(1e-6);
    let n0 = bind_normals(mesh, topo);
    let mut chains: BTreeMap<usize, Option<ChainFrame>> = BTreeMap::new();
    let mut total = vec![Vec3::ZERO; nv];
    for op in ops {
        let region = resolve_selector(env, &op.region, &format!("{subject}/{}", op.id));
        issues.extend(region.issues.iter().cloned());
        let m = region.mask;
        // Centre: least D over the region, visited in lexicographic bind order.
        let phi_t = op.at.angle_deg.to_radians();
        let mut best: Option<(f32, usize)> = None;
        for n in 0..topo.node_count() {
            for &v in topo.verts(n) {
                let i = v as usize;
                if m[i] <= 0.0 {
                    continue;
                }
                let Some(r_ix) = mesh.regions.get(i).map(|&r| r as usize) else {
                    continue;
                };
                let Some(ch) = chain_of(&mut chains, mesh, rig, r_ix) else {
                    continue;
                };
                let t = mesh.region_t.get(i).copied().unwrap_or(0.0);
                let a = ch.line.at_fraction(t).0;
                let (x, z) = bone_xz(rig, ch.bones[ch.line.segment_at(t).min(ch.bones.len() - 1)]);
                let r = v3(mesh.positions[i]) - a;
                let phi = r.dot(x).atan2(r.dot(z));
                let rho = r.length();
                let dl = ch.line.length() * (t - op.at.t);
                let da = rho * wrap_pi(phi - phi_t);
                let d2 = dl * dl + da * da;
                if best.is_none_or(|(b, _)| d2 < b) {
                    best = Some((d2, i));
                }
            }
        }
        let Some((_, ci)) = best else {
            issues.push(
                Diagnostic::warning("deform.unbound", format!("sculpt operation `{subject}/{}` finds no centre in its region", op.id))
                    .subject(subject.to_string()),
            );
            continue;
        };
        let c = v3(mesh.positions[ci]);
        let dominant = (0..4)
            .filter(|&k| mesh.weights.get(ci).is_some_and(|w| w[k] > 0.0))
            .max_by(|&a, &b| mesh.weights[ci][a].total_cmp(&mesh.weights[ci][b]).then(b.cmp(&a)))
            .map(|k| mesh.joints[ci][k] as usize)
            .filter(|&b| b < rig.bones.len());
        let vec_dir = match &op.direction {
            Direction::Vector(v) => {
                let rot = dominant.map_or(Mat3::IDENTITY, |b| Mat3::from_mat4(Mat4::from_cols_array(&rig.bones[b].bind_world)));
                (rot * v3(v.v)).normalize_or_zero()
            }
            _ => Vec3::ZERO,
        };
        let radius = (op.radius * l).max(1e-9);
        for i in 0..nv {
            if m[i] <= 0.0 {
                continue;
            }
            let p0 = v3(mesh.positions[i]);
            let f = falloff(op.falloff, (p0 - c).length() / radius);
            if f <= 0.0 {
                continue;
            }
            let k = f * m[i];
            let d = match op.kind {
                SculptKind::Inflate => n0[i] * (op.amount * l * k),
                SculptKind::Deflate => n0[i] * (-op.amount * l * k),
                SculptKind::Smooth => {
                    let n = topo.node_of[i] as usize;
                    let nb = topo.neighbours(n);
                    if nb.is_empty() {
                        Vec3::ZERO
                    } else {
                        let mean = nb.iter().map(|&q| topo.pos[q as usize]).sum::<Vec3>() / nb.len() as f32;
                        (mean - topo.pos[n]) * (op.amount * k)
                    }
                }
                SculptKind::Pull => {
                    let dir = match &op.direction {
                        Direction::Normal(_) => n0[i],
                        Direction::Vector(_) => vec_dir,
                        Direction::Named(nd) => match nd.name.as_str() {
                            "up" => Vec3::Y,
                            "down" => -Vec3::Y,
                            "forward" => Vec3::Z,
                            "back" => -Vec3::Z,
                            "left" => Vec3::X,
                            "right" => -Vec3::X,
                            "along_chain" | "against_chain" => {
                                let sign = if nd.name == "along_chain" { 1.0 } else { -1.0 };
                                match mesh.regions.get(i).and_then(|&r| chain_of(&mut chains, mesh, rig, r as usize)) {
                                    Some(ch) => ch.line.at_fraction(mesh.region_t.get(i).copied().unwrap_or(0.0)).1 * sign,
                                    None => Vec3::ZERO,
                                }
                            }
                            _ => Vec3::ZERO,
                        },
                    };
                    dir * (op.amount * l * k)
                }
            };
            total[i] += d;
        }
    }
    let delta: Vec<(u32, Vec3)> =
        (0..nv).filter(|&i| element_mask[i] > 0.0 && total[i] != Vec3::ZERO).map(|i| (i as u32, total[i] * element_mask[i])).collect();
    // Normal deltas: face normals of the displaced bind surface minus the bind face normals.
    let mut moved_pos: Vec<Vec3> = topo.pos.clone();
    let mut moved = vec![false; topo.node_count()];
    for &(i, d) in &delta {
        let n = topo.node_of[i as usize] as usize;
        if topo.rep[n] == i {
            moved_pos[n] += d;
            moved[n] = true;
        }
    }
    let mut dn = Vec::new();
    for i in 0..nv {
        let n = topo.node_of[i] as usize;
        if !(moved[n] || topo.neighbours(n).iter().any(|&k| moved[k as usize])) {
            continue;
        }
        let a = topo.area_normal(n, &moved_pos).normalize_or_zero();
        let b = topo.area_normal(n, &topo.pos).normalize_or_zero();
        let d = a - b;
        if d != Vec3::ZERO {
            dn.push((i as u32, d));
        }
    }
    SculptTarget { element, delta, dnrm: dn }
}
