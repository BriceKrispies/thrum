//! Stage 0: skin edits and twist helper bones (sections 2.2 and 2.3).

use crate::linalg::{quat, v3};
use crate::select::{bone_axis, fallback_reference_length, is_helper, resolve_selector, SelectEnv};
use crate::spec::{DeformSpec, ElementSpec, HelperSpec, SkinSpec};
use crate::topo::Topology;
use glam::{Mat4, Quat, Vec3};
use thrum_gen_core::{Bone, Diagnostic, JointDef, JointKind, MeshData, Pose, RigData, Transform};

/// Sparse weights of one vertex, sorted by bone.
type Row = Vec<(u16, f32)>;

fn row_of(mesh: &MeshData, i: usize) -> Row {
    let mut r: Row = Vec::with_capacity(4);
    if let (Some(j), Some(w)) = (mesh.joints.get(i), mesh.weights.get(i)) {
        for k in 0..4 {
            if w[k] > 0.0 {
                match r.iter_mut().find(|e| e.0 == j[k]) {
                    Some(e) => e.1 += w[k],
                    None => r.push((j[k], w[k])),
                }
            }
        }
    }
    r.sort_by_key(|e| e.0);
    r
}

fn get(r: &Row, b: u16) -> f32 {
    r.iter().find(|e| e.0 == b).map_or(0.0, |e| e.1)
}

fn set(r: &mut Row, b: u16, w: f32) {
    match r.iter().position(|e| e.0 == b) {
        Some(p) => r[p].1 = w,
        None => {
            r.push((b, w));
            r.sort_by_key(|e| e.0);
        }
    }
}

/// Keep the `n` largest weights (ties to the lower bone index).
fn keep_largest(r: &mut Row, n: usize) {
    r.retain(|e| e.1 > 0.0);
    r.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    r.truncate(n);
    r.sort_by_key(|e| e.0);
}

/// Renormalise, keep at most four influences (smallest dropped first) and write the row back.
fn write_row(mesh: &mut MeshData, i: usize, r: &Row) {
    let mut v: Row = r.iter().copied().filter(|e| e.1 > 0.0 && e.1.is_finite()).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(4);
    let sum: f32 = v.iter().map(|e| e.1).sum();
    let mut joints = [0u16; 4];
    let mut weights = [0.0f32; 4];
    if sum > 0.0 {
        for (k, e) in v.iter().enumerate() {
            joints[k] = e.0;
            weights[k] = e.1 / sum;
        }
    }
    mesh.joints[i] = joints;
    mesh.weights[i] = weights;
}

/// The child a twist helper on bone `b` carries the twist of: the lowest-index non-helper bone
/// whose parent is `b`.
pub(crate) fn twist_child(rig: &RigData, b: usize) -> Option<usize> {
    (0..rig.bones.len()).find(|&c| rig.bones[c].parent == Some(b as u32) && !is_helper(rig, c))
}

/// Apply the `skin` and `helper` elements to the generated rig and skinned mesh (section 2.3):
/// returns the rig with helper bones appended. Without an articulation, `side` atoms match
/// nothing and `along` measures on the named bone's node; `Deformer::new` resolves selectors
/// against the articulation instead.
pub fn apply_rig_edits(rig: &RigData, mesh: &mut MeshData, spec: &DeformSpec) -> RigData {
    if !spec.elements.iter().any(|e| matches!(e.spec, ElementSpec::Skin(_) | ElementSpec::Helper(_))) {
        return rig.clone();
    }
    let topo = Topology::new(&mesh.positions, &mesh.indices);
    let masks: Vec<Option<Vec<f32>>> = {
        let env = SelectEnv { mesh, rig, art: None, topo: &topo, reference_length: fallback_reference_length(mesh) };
        spec.elements
            .iter()
            .map(|e| match e.spec {
                ElementSpec::Skin(_) | ElementSpec::Helper(_) => Some(resolve_selector(&env, &e.select, &e.id).mask),
                _ => None,
            })
            .collect()
    };
    edit_rig(rig, mesh, spec, &masks, &topo).0
}

/// Stage 0 with resolved masks (indexed like the spec's elements). Returns the edited rig and
/// the binding issues.
pub(crate) fn edit_rig(rig: &RigData, mesh: &mut MeshData, spec: &DeformSpec, masks: &[Option<Vec<f32>>], topo: &Topology) -> (RigData, Vec<Diagnostic>) {
    let mut out = rig.clone();
    let mut issues = Vec::new();
    let nv = mesh.positions.len();
    if mesh.joints.len() != nv || mesh.weights.len() != nv {
        if spec.elements.iter().any(|e| matches!(e.spec, ElementSpec::Skin(_) | ElementSpec::Helper(_))) {
            issues.push(
                Diagnostic::warning("deform.unbound", "the mesh carries no skin weights, so skin and helper elements do nothing")
                    .hint("skin the mesh with thrum_gen_rig::skin_mesh first"),
            );
        }
        return (out, issues);
    }
    let mut rows: Option<Vec<Row>> = None;
    for (ei, e) in spec.elements.iter().enumerate() {
        let Some(mask) = masks.get(ei).and_then(|m| m.as_ref()) else {
            continue;
        };
        let sel: Vec<usize> = (0..nv).filter(|&i| mask[i] > 0.0).collect();
        if sel.is_empty() {
            continue;
        }
        let rows = rows.get_or_insert_with(|| (0..nv).map(|i| row_of(mesh, i)).collect());
        match &e.spec {
            ElementSpec::Skin(s) => skin_edit(&out, rows, &sel, mask, s, topo, &e.id, &mut issues),
            ElementSpec::Helper(h) => {
                let HelperSpec::Twist(t) = &h.helper;
                let Some(b) = out.bone_index(&t.bone).filter(|&b| !is_helper(&out, b) && out.bones[b].parent.is_some()) else {
                    issues.push(
                        Diagnostic::warning("deform.unbound", format!("helper `{}` names bone `{}`, which the rig lacks", e.id, t.bone))
                            .subject(e.id.clone())
                            .subject(t.bone.clone()),
                    );
                    continue;
                };
                if twist_child(&out, b).is_none() {
                    issues.push(
                        Diagnostic::error("deform.helper", format!("bone `{}` has no child to carry a twist from", t.bone))
                            .subject(e.id.clone())
                            .subject(t.bone.clone())
                            .hint("put the twist helper on the parent of the bone that twists"),
                    );
                    continue;
                }
                let n = t.count.clamp(1, 4) as usize;
                let first = add_helpers(&mut out, b, n);
                split_weights(&out, mesh, rows, &sel, mask, b, first, n);
            }
            _ => continue,
        }
        for &i in &sel {
            write_row(mesh, i, &rows[i]);
        }
    }
    (out, issues)
}

#[allow(clippy::too_many_arguments)]
fn skin_edit(rig: &RigData, rows: &mut [Row], sel: &[usize], mask: &[f32], s: &SkinSpec, topo: &Topology, id: &str, issues: &mut Vec<Diagnostic>) {
    if s.smooth > 0.0 {
        let mut acc = vec![0.0f32; rig.bones.len().max(1)];
        let mut touched: Vec<u16> = Vec::new();
        for _ in 0..8 {
            let mut next: Vec<Row> = Vec::with_capacity(sel.len());
            for &i in sel {
                let nbrs = topo.neighbours(topo.node_of[i] as usize);
                if nbrs.is_empty() {
                    next.push(rows[i].clone());
                    continue;
                }
                for &k in nbrs {
                    for &(b, w) in &rows[topo.rep[k as usize] as usize] {
                        if (b as usize) < acc.len() {
                            if acc[b as usize] == 0.0 && !touched.contains(&b) {
                                touched.push(b);
                            }
                            acc[b as usize] += w;
                        }
                    }
                }
                for &(b, _) in &rows[i] {
                    if !touched.contains(&b) {
                        touched.push(b);
                    }
                }
                touched.sort_unstable();
                let a = mask[i] * s.smooth;
                let inv = 1.0 / nbrs.len() as f32;
                let mut r: Row = Vec::with_capacity(touched.len());
                for &b in &touched {
                    let mean = if (b as usize) < acc.len() { acc[b as usize] * inv } else { 0.0 };
                    let w = get(&rows[i], b);
                    let x = w + a * (mean - w);
                    if x > 1e-9 {
                        r.push((b, x));
                    }
                    if (b as usize) < acc.len() {
                        acc[b as usize] = 0.0;
                    }
                }
                touched.clear();
                next.push(r);
            }
            for (&i, r) in sel.iter().zip(next) {
                rows[i] = r;
            }
        }
    }
    if let Some(bias) = &s.bias {
        if bias.shift != 0.0 {
            match (rig.bone_index(&bias.from_bone), rig.bone_index(&bias.to_bone)) {
                (Some(f), Some(t)) => {
                    let (f, t) = (f as u16, t as u16);
                    for &i in sel {
                        let (src, dst) = if bias.shift > 0.0 { (f, t) } else { (t, f) };
                        let w = get(&rows[i], src);
                        if w <= 0.0 {
                            continue;
                        }
                        let moved = w * bias.shift.abs().min(1.0) * mask[i];
                        let r = &mut rows[i];
                        set(r, src, w - moved);
                        let d = get(r, dst);
                        set(r, dst, d + moved);
                    }
                }
                _ => issues.push(
                    Diagnostic::warning("deform.unbound", format!("skin element `{id}` biases between bones the rig lacks"))
                        .subject(id.to_string())
                        .subject(bias.from_bone.clone())
                        .subject(bias.to_bone.clone()),
                ),
            }
        }
    }
    if let Some(n) = s.max_influences {
        for &i in sel {
            keep_largest(&mut rows[i], n.clamp(1, 4) as usize);
        }
    }
}

/// Append `n` helper bones on bone `b`; returns the index of the first.
fn add_helpers(rig: &mut RigData, b: usize, n: usize) -> usize {
    let first = rig.bones.len();
    let base = rig.bones[b].clone();
    let bw = Mat4::from_cols_array(&base.bind_world);
    let ib = Mat4::from_cols_array(&base.inverse_bind);
    for k in 1..=n {
        let f = k as f32 / (n + 1) as f32;
        let off = Vec3::new(0.0, f * base.length, 0.0);
        rig.bones.push(Bone {
            id: format!("{}~twist.{k}", base.id),
            parent: Some(b as u32),
            node: base.node.clone(),
            role: "twist".to_string(),
            joint: JointDef { role: "twist".to_string(), kind: JointKind::Fixed, min_deg: [0.0; 3], max_deg: [0.0; 3] },
            bind_local: Transform { translation: off.to_array(), rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] },
            bind_world: (bw * Mat4::from_translation(off)).to_cols_array(),
            inverse_bind: (Mat4::from_translation(-off) * ib).to_cols_array(),
            length: base.length / (n + 1) as f32,
        });
    }
    first
}

#[allow(clippy::too_many_arguments)]
fn split_weights(rig: &RigData, mesh: &MeshData, rows: &mut [Row], sel: &[usize], mask: &[f32], b: usize, first: usize, n: usize) {
    let (start, axis) = bone_axis(rig, b);
    let len = rig.bones[b].length.max(1e-9);
    let station = |k: usize| if k == 0 { b as u16 } else { (first + k - 1) as u16 };
    for &i in sel {
        let wb = get(&rows[i], b as u16);
        if wb <= 0.0 {
            continue;
        }
        let moved = mask[i].min(1.0) * wb;
        let s = ((v3(mesh.positions[i]) - start).dot(axis) / len).clamp(0.0, 1.0);
        let u = s * (n + 1) as f32;
        let k0 = (u.floor() as usize).min(n);
        let r = &mut rows[i];
        set(r, b as u16, wb - moved);
        let mut add = |k: usize, w: f32| {
            if w > 0.0 {
                let cur = get(r, station(k));
                set(r, station(k), cur + w);
            }
        };
        if k0 == n {
            add(n, moved);
        } else {
            let f = u - k0 as f32;
            add(k0, moved * (1.0 - f));
            add(k0 + 1, moved * f);
        }
    }
}

/// Fill the locals of the twist helpers from the anatomy locals (section 2.3). Locals missing
/// from `pose` take their bind values.
pub fn helper_pose(rig: &RigData, pose: &Pose) -> Pose {
    let mut out = pose.clone();
    if out.locals.len() < rig.bones.len() {
        for b in &rig.bones[out.locals.len()..] {
            out.locals.push(b.bind_local);
        }
    }
    for (i, bone) in rig.bones.iter().enumerate() {
        if !is_helper(rig, i) {
            continue;
        }
        let Some(parent) = bone.parent.map(|p| p as usize) else {
            continue;
        };
        let Some(k) = bone.id.rsplit("~twist.").next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let n = (0..rig.bones.len()).filter(|&h| is_helper(rig, h) && rig.bones[h].parent == Some(parent as u32)).count();
        let f = k as f32 / (n + 1) as f32;
        let tau = match twist_child(rig, parent) {
            Some(c) => {
                let mut d = (quat(out.locals[c].rotation) * quat(rig.bones[c].bind_local.rotation).inverse()).normalize();
                if d.w < 0.0 {
                    d = -d;
                }
                2.0 * d.y.atan2(d.w)
            }
            None => 0.0,
        };
        // Scale does not pass to children (`docs/articulation.md` 4.9.1), so a helper takes its
        // parent's own scale: at zero twist its skin matrix is then the parent's.
        out.locals[i] =
            Transform { translation: bone.bind_local.translation, rotation: Quat::from_rotation_y(f * tau).to_array(), scale: out.locals[parent].scale };
    }
    out
}
