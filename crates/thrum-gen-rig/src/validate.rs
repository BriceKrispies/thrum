//! Structural validation of rigs and skin weights.

use glam::Mat4;
use std::collections::BTreeSet;
use thrum_gen_core::{Diagnostic, MeshData, RigData};

const INVERSE_BIND_TOLERANCE: f32 = 1e-4;
const ROTATION_TOLERANCE: f32 = 1e-3;
const WEIGHT_SUM_TOLERANCE: f32 = 1e-4;

fn all_finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

/// Check a rig's invariants. An empty result means the rig is sound.
pub fn validate_rig(rig: &RigData) -> Vec<Diagnostic> {
    let mut out = Vec::new();

    let roots: Vec<String> = rig.bones.iter().filter(|b| b.parent.is_none()).map(|b| b.id.clone()).collect();
    if roots.len() > 1 {
        let mut d = Diagnostic::error("rig.multiple_roots", format!("{} bones have no parent", roots.len())).hint("only `root` may be parentless");
        d.subjects = roots;
        out.push(d);
    }

    let mut seen = BTreeSet::new();
    for (i, bone) in rig.bones.iter().enumerate() {
        if !seen.insert(bone.id.as_str()) {
            out.push(Diagnostic::error("rig.duplicate_bone", format!("bone {i} repeats the id `{}`", bone.id)).subject(bone.id.clone()));
        }
        if let Some(p) = bone.parent {
            if p as usize >= i {
                out.push(
                    Diagnostic::error("rig.parent_order", format!("bone {i} (`{}`) has parent index {p}, which does not precede it", bone.id))
                        .subject(bone.id.clone())
                        .hint("parents must come before their children"),
                );
            }
        }

        let t = &bone.bind_local;
        let finite = all_finite(&bone.bind_world)
            && all_finite(&bone.inverse_bind)
            && all_finite(&t.translation)
            && all_finite(&t.rotation)
            && all_finite(&t.scale)
            && bone.length.is_finite();
        if !finite {
            out.push(Diagnostic::error("rig.non_finite", format!("bone `{}` has a non-finite matrix or transform", bone.id)).subject(bone.id.clone()));
            continue;
        }

        let product = Mat4::from_cols_array(&bone.bind_world) * Mat4::from_cols_array(&bone.inverse_bind);
        let dev = product.to_cols_array().iter().zip(Mat4::IDENTITY.to_cols_array()).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        if dev > INVERSE_BIND_TOLERANCE {
            out.push(
                Diagnostic::error("rig.inverse_bind", format!("bone `{}`: bind_world * inverse_bind deviates from identity by {dev}", bone.id))
                    .subject(bone.id.clone()),
            );
        }

        let r = t.rotation;
        let len = (r[0] * r[0] + r[1] * r[1] + r[2] * r[2] + r[3] * r[3]).sqrt();
        if (len - 1.0).abs() > ROTATION_TOLERANCE {
            out.push(Diagnostic::error("rig.rotation", format!("bone `{}` has a bind rotation of length {len}", bone.id)).subject(bone.id.clone()));
        }

        let j = &bone.joint;
        if (0..3).any(|k| !(j.min_deg[k] <= 0.0 && j.max_deg[k] >= 0.0)) {
            out.push(
                Diagnostic::error("rig.joint_limits", format!("bone `{}`: joint limits {:?}..{:?} do not contain 0", bone.id, j.min_deg, j.max_deg))
                    .subject(bone.id.clone()),
            );
        }
    }
    out
}

/// Running count and first offending vertex of one kind of skin defect.
#[derive(Default)]
struct Tally {
    count: usize,
    first: usize,
}

impl Tally {
    fn note(&mut self, vertex: usize) {
        if self.count == 0 {
            self.first = vertex;
        }
        self.count += 1;
    }
    fn report(&self, code: &str, what: &str, out: &mut Vec<Diagnostic>) {
        if self.count > 0 {
            out.push(Diagnostic::error(code, format!("{} vertices {what}; first offending vertex is {}", self.count, self.first)));
        }
    }
}

/// Check a skinned mesh against its rig.
pub fn validate_skin(mesh: &MeshData, rig: &RigData) -> Vec<Diagnostic> {
    let n = mesh.positions.len();
    if mesh.joints.len() != n || mesh.weights.len() != n {
        return vec![Diagnostic::error(
            "skin.attribute_length",
            format!("{n} positions but {} joint rows and {} weight rows", mesh.joints.len(), mesh.weights.len()),
        )
        .hint("run skin_mesh to fill joints and weights")];
    }

    let bones = rig.bones.len();
    let (mut range, mut invalid, mut sums, mut unweighted) = (Tally::default(), Tally::default(), Tally::default(), Tally::default());

    for (v, (j, w)) in mesh.joints.iter().zip(&mesh.weights).enumerate() {
        if j.iter().any(|&b| b as usize >= bones) {
            range.note(v);
        }
        if w.iter().any(|x| !x.is_finite() || *x < 0.0) {
            invalid.note(v);
            continue;
        }
        if !w.iter().any(|&x| x > 0.0) {
            unweighted.note(v);
        } else if (w.iter().sum::<f32>() - 1.0).abs() > WEIGHT_SUM_TOLERANCE {
            sums.note(v);
        }
    }

    let mut out = Vec::new();
    range.report("skin.joint_range", &format!("reference a bone index of {bones} or more"), &mut out);
    invalid.report("skin.weight_invalid", "have a negative or non-finite weight", &mut out);
    sums.report("skin.not_normalized", "have weights that do not sum to 1", &mut out);
    unweighted.report("skin.unweighted", "have no positive weight", &mut out);
    out
}
