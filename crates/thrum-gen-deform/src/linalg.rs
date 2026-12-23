//! Small fixed-iteration numerical helpers: smoothstep, the one-sided Jacobi SVD of section 3.4,
//! Cholesky in index order, 3x3 solves, orderings and glob matching.

use glam::{DMat3, DVec3, Mat3, Quat, Vec3};
use std::cmp::Ordering;
use thrum_gen_core::Transform;

pub(crate) fn smoothstep(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub(crate) fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

pub(crate) fn d3(v: Vec3) -> DVec3 {
    DVec3::new(v.x as f64, v.y as f64, v.z as f64)
}

pub(crate) fn f3(v: DVec3) -> Vec3 {
    Vec3::new(v.x as f32, v.y as f32, v.z as f32)
}

/// Quaternion from `[x, y, z, w]`, normalised; identity when degenerate.
pub(crate) fn quat(a: [f32; 4]) -> Quat {
    let len = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt();
    if len.is_finite() && len > 1e-12 {
        Quat::from_xyzw(a[0] / len, a[1] / len, a[2] / len, a[3] / len)
    } else {
        Quat::IDENTITY
    }
}

/// `Rx(a) * Ry(b) * Rz(c)` from intrinsic XYZ degrees.
pub(crate) fn euler_xyz_deg(e: [f32; 3]) -> Quat {
    (Quat::from_rotation_x(e[0].to_radians()) * Quat::from_rotation_y(e[1].to_radians()) * Quat::from_rotation_z(e[2].to_radians())).normalize()
}

/// Intrinsic XYZ degrees of `q`, the inverse of [`euler_xyz_deg`].
pub(crate) fn to_euler_xyz_deg(q: Quat) -> [f32; 3] {
    let m = Mat3::from_quat(q);
    let s = m.z_axis.x.clamp(-1.0, 1.0);
    let b = s.asin();
    let (a, c) = if s.abs() < 0.999_999 { ((-m.z_axis.y).atan2(m.z_axis.z), (-m.y_axis.x).atan2(m.x_axis.x)) } else { (m.y_axis.z.atan2(m.y_axis.y), 0.0) };
    [a.to_degrees(), b.to_degrees(), c.to_degrees()]
}

/// Rotation distance `2 acos(min(1, |q . q'|))` in radians.
pub(crate) fn rot_dist(a: Quat, b: Quat) -> f32 {
    2.0 * a.dot(b).abs().min(1.0).acos()
}

/// The rotation of a local transform relative to the bind local: `bind^-1 * pose`.
pub(crate) fn rel_rotation(bind: &Transform, pose: &Transform) -> Quat {
    (quat(bind.rotation).inverse() * quat(pose.rotation)).normalize()
}

/// Map an angle to `[-pi, pi]`.
pub(crate) fn wrap_pi(a: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let mut x = a % tau;
    if x > std::f32::consts::PI {
        x -= tau;
    } else if x < -std::f32::consts::PI {
        x += tau;
    }
    x
}

/// Lexicographic order of positions (x, then y, then z).
pub(crate) fn lex_cmp(a: Vec3, b: Vec3) -> Ordering {
    a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)).then(a.z.total_cmp(&b.z))
}

/// `*` matches any run of characters (including none); everything else matches itself.
pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] != '*' && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = pi;
            mark = ti;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// `H = U diag(s) V^T` with singular values sorted descending (ties to the lower column).
pub(crate) struct Svd3 {
    pub u: DMat3,
    pub s: [f64; 3],
    pub v: DMat3,
}

/// One-sided Jacobi SVD: eight sweeps over the column pairs (0,1), (0,2), (1,2).
pub(crate) fn svd3(h: DMat3) -> Svd3 {
    let mut a = [h.x_axis, h.y_axis, h.z_axis];
    let mut v = [DVec3::X, DVec3::Y, DVec3::Z];
    for _ in 0..8 {
        for (p, q) in [(0usize, 1usize), (0, 2), (1, 2)] {
            let alpha = a[p].dot(a[p]);
            let beta = a[q].dot(a[q]);
            let gamma = a[p].dot(a[q]);
            if gamma == 0.0 || !gamma.is_finite() {
                continue;
            }
            let zeta = (beta - alpha) / (2.0 * gamma);
            let t = zeta.signum() / (zeta.abs() + (1.0 + zeta * zeta).sqrt());
            let c = 1.0 / (1.0 + t * t).sqrt();
            let s = c * t;
            let (ap, aq) = (a[p], a[q]);
            a[p] = ap * c - aq * s;
            a[q] = ap * s + aq * c;
            let (vp, vq) = (v[p], v[q]);
            v[p] = vp * c - vq * s;
            v[q] = vp * s + vq * c;
        }
    }
    let sig = [a[0].length(), a[1].length(), a[2].length()];
    let mut order = [0usize, 1, 2];
    order.sort_by(|&i, &j| sig[j].total_cmp(&sig[i]).then(i.cmp(&j)));
    let col = |k: usize| if sig[k] > 0.0 { a[k] / sig[k] } else { DVec3::ZERO };
    Svd3 {
        u: DMat3::from_cols(col(order[0]), col(order[1]), col(order[2])),
        s: [sig[order[0]], sig[order[1]], sig[order[2]]],
        v: DMat3::from_cols(v[order[0]], v[order[1]], v[order[2]]),
    }
}

/// The best rotation `R* = V D U^T` of section 3.4 for `H = sum a q (p - c)^T`, or `None` when
/// the fit is degenerate (`sigma_max` zero or `sigma_min / sigma_max < 1e-3`).
pub(crate) fn best_rotation(h: DMat3) -> Option<DMat3> {
    let svd = svd3(h);
    if svd.s[0] <= 0.0 || !svd.s[0].is_finite() || svd.s[2] / svd.s[0] < 1e-3 {
        return None;
    }
    let vut = svd.v * svd.u.transpose();
    let d = if vut.determinant() < 0.0 { -1.0 } else { 1.0 };
    let dm = DMat3::from_diagonal(DVec3::new(1.0, 1.0, d));
    Some(svd.v * dm * svd.u.transpose())
}

/// Solve `A x = b` for a symmetric positive definite `A` (row-major `n x n`) by Cholesky in
/// index order. `None` when `A` is not positive definite.
pub(crate) fn cholesky_solve(a: &[f64], b: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut l = vec![0.0f64; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut sum = a[i * n + j];
            for k in 0..j {
                sum -= l[i * n + k] * l[j * n + k];
            }
            if i == j {
                if sum <= 0.0 || !sum.is_finite() {
                    return None;
                }
                l[i * n + i] = sum.sqrt();
            } else {
                l[i * n + j] = sum / l[j * n + j];
            }
        }
    }
    let mut y = vec![0.0f64; n];
    for i in 0..n {
        let mut sum = b[i];
        for k in 0..i {
            sum -= l[i * n + k] * y[k];
        }
        y[i] = sum / l[i * n + i];
    }
    let mut x = vec![0.0f64; n];
    for i in (0..n).rev() {
        let mut sum = y[i];
        for k in i + 1..n {
            sum -= l[k * n + i] * x[k];
        }
        x[i] = sum / l[i * n + i];
    }
    Some(x)
}

/// Solve a 3x3 system; `None` when singular.
pub(crate) fn solve3(a: DMat3, b: DVec3) -> Option<DVec3> {
    let det = a.determinant();
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    Some(a.inverse() * b)
}

/// Area-weighted normal contribution (twice the area along the normal) of a triangle.
pub(crate) fn tri_cross(a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    (b - a).cross(c - a)
}

/// The inverse-transpose of a 3x3, or the matrix itself when it is singular.
pub(crate) fn normal_matrix(m: Mat3) -> Mat3 {
    let det = m.determinant();
    if det.abs() > 1e-12 && det.is_finite() {
        m.inverse().transpose()
    } else {
        m
    }
}
