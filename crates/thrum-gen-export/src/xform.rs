//! Small vector, quaternion and matrix helpers (column-major, quaternions `[x, y, z, w]`).

pub fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn len3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

pub fn dot4(a: [f64; 4], b: [f64; 4]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
}

/// Normalise a quaternion; zero or non-finite input becomes the identity.
pub fn qnorm(q: [f64; 4]) -> [f64; 4] {
    let l = dot4(q, q).sqrt();
    if !l.is_finite() || l < 1e-12 {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        [q[0] / l, q[1] / l, q[2] / l, q[3] / l]
    }
}

/// Spherical interpolation along the shortest arc.
pub fn qslerp(a: [f64; 4], b: [f64; 4], t: f64) -> [f64; 4] {
    let mut b = b;
    let mut d = dot4(a, b);
    if d < 0.0 {
        b = [-b[0], -b[1], -b[2], -b[3]];
        d = -d;
    }
    if d > 0.9995 {
        let q = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t];
        return qnorm(q);
    }
    let theta = d.min(1.0).acos();
    let s = theta.sin();
    let wa = ((1.0 - t) * theta).sin() / s;
    let wb = (t * theta).sin() / s;
    qnorm([a[0] * wa + b[0] * wb, a[1] * wa + b[1] * wb, a[2] * wa + b[2] * wb, a[3] * wa + b[3] * wb])
}

/// Inverse of a column-major affine matrix (bottom row `0 0 0 1`).
pub fn affine_inverse(m: &[f32; 16]) -> Option<[f32; 16]> {
    let a: [f64; 16] = m.map(f64::from);
    let c0 = [a[0], a[1], a[2]];
    let c1 = [a[4], a[5], a[6]];
    let c2 = [a[8], a[9], a[10]];
    let rows = [cross(c1, c2), cross(c2, c0), cross(c0, c1)];
    let det = dot3(c0, rows[0]);
    if !det.is_finite() || det.abs() < 1e-18 {
        return None;
    }
    let inv = 1.0 / det;
    let t = [a[12], a[13], a[14]];
    let mut o = [0.0f64; 16];
    for (i, row) in rows.iter().enumerate() {
        for (j, v) in row.iter().enumerate() {
            o[j * 4 + i] = v * inv;
        }
        o[12 + i] = -dot3(*row, t) * inv;
    }
    o[15] = 1.0;
    Some(o.map(|v| v as f32))
}

/// Split a column-major affine matrix into translation, rotation and scale.
pub fn decompose(m: &[f64; 16]) -> ([f64; 3], [f64; 4], [f64; 3]) {
    let t = [m[12], m[13], m[14]];
    let c0 = [m[0], m[1], m[2]];
    let c1 = [m[4], m[5], m[6]];
    let c2 = [m[8], m[9], m[10]];
    let mut sx = len3(c0);
    let sy = len3(c1);
    let sz = len3(c2);
    if dot3(c0, cross(c1, c2)) < 0.0 {
        sx = -sx;
    }
    let ok = |s: f64| s.is_finite() && s.abs() > 1e-12;
    if !ok(sx) || !ok(sy) || !ok(sz) {
        return (t, [0.0, 0.0, 0.0, 1.0], [1.0; 3]);
    }
    let (r00, r10, r20) = (c0[0] / sx, c0[1] / sx, c0[2] / sx);
    let (r01, r11, r21) = (c1[0] / sy, c1[1] / sy, c1[2] / sy);
    let (r02, r12, r22) = (c2[0] / sz, c2[1] / sz, c2[2] / sz);
    let trace = r00 + r11 + r22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(r21 - r12) / s, (r02 - r20) / s, (r10 - r01) / s, s / 4.0]
    } else if r00 > r11 && r00 > r22 {
        let s = (1.0 + r00 - r11 - r22).sqrt() * 2.0;
        [s / 4.0, (r01 + r10) / s, (r02 + r20) / s, (r21 - r12) / s]
    } else if r11 > r22 {
        let s = (1.0 + r11 - r00 - r22).sqrt() * 2.0;
        [(r01 + r10) / s, s / 4.0, (r12 + r21) / s, (r02 - r20) / s]
    } else {
        let s = (1.0 + r22 - r00 - r11).sqrt() * 2.0;
        [(r02 + r20) / s, (r12 + r21) / s, s / 4.0, (r10 - r01) / s]
    };
    (t, qnorm(q), [sx, sy, sz])
}

/// The 4x4 identity, column-major.
pub const IDENTITY_MAT: [f64; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// True when every entry is within `1e-9` of the identity.
pub fn is_identity(m: &[f64; 16]) -> bool {
    m.iter().zip(&IDENTITY_MAT).all(|(a, b)| (a - b).abs() < 1e-9)
}

/// Column-major product `a * b` (apply `b` first).
pub fn mat_mul(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    let mut o = [0.0f64; 16];
    for col in 0..4 {
        for row in 0..4 {
            o[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
        }
    }
    o
}

/// Column-major matrix of translation, rotation (unit quaternion `[x, y, z, w]`) and scale.
pub fn compose(t: [f64; 3], q: [f64; 4], s: [f64; 3]) -> [f64; 16] {
    let [x, y, z, w] = q;
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
        [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
        [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let mut m = IDENTITY_MAT;
    for (c, col) in r.iter().enumerate() {
        for (row, v) in col.iter().enumerate() {
            m[c * 4 + row] = v * s[c];
        }
    }
    m[12] = t[0];
    m[13] = t[1];
    m[14] = t[2];
    m
}

/// Determinant of the upper-left 3x3.
pub fn det3(m: &[f64; 16]) -> f64 {
    dot3([m[0], m[1], m[2]], cross([m[4], m[5], m[6]], [m[8], m[9], m[10]]))
}

pub fn transform_point(m: &[f64; 16], p: [f64; 3]) -> [f64; 3] {
    [m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12], m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13], m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14]]
}

/// Transform a normal by the inverse transpose of the upper-left 3x3 and renormalise it.
pub fn transform_normal(m: &[f64; 16], n: [f64; 3]) -> [f64; 3] {
    let c0 = [m[0], m[1], m[2]];
    let c1 = [m[4], m[5], m[6]];
    let c2 = [m[8], m[9], m[10]];
    let det = det3(m);
    if !det.is_finite() || det.abs() < 1e-18 {
        return n;
    }
    let (a, b, c) = (cross(c1, c2), cross(c2, c0), cross(c0, c1));
    let v = [(n[0] * a[0] + n[1] * b[0] + n[2] * c[0]) / det, (n[0] * a[1] + n[1] * b[1] + n[2] * c[1]) / det, (n[0] * a[2] + n[1] * b[2] + n[2] * c[2]) / det];
    let l = len3(v);
    if l < 1e-12 {
        n
    } else {
        [v[0] / l, v[1] / l, v[2] / l]
    }
}

/// Transform a direction (a delta between two points) by the upper-left 3x3.
pub fn transform_vector(m: &[f64; 16], v: [f64; 3]) -> [f64; 3] {
    [m[0] * v[0] + m[4] * v[1] + m[8] * v[2], m[1] * v[0] + m[5] * v[1] + m[9] * v[2], m[2] * v[0] + m[6] * v[1] + m[10] * v[2]]
}

/// Transform a normal-like delta by the inverse transpose of the upper-left 3x3, without renormalising.
pub fn transform_covector(m: &[f64; 16], n: [f64; 3]) -> [f64; 3] {
    let c0 = [m[0], m[1], m[2]];
    let c1 = [m[4], m[5], m[6]];
    let c2 = [m[8], m[9], m[10]];
    let det = det3(m);
    if !det.is_finite() || det.abs() < 1e-18 {
        return n;
    }
    let (a, b, c) = (cross(c1, c2), cross(c2, c0), cross(c0, c1));
    [(n[0] * a[0] + n[1] * b[0] + n[2] * c[0]) / det, (n[0] * a[1] + n[1] * b[1] + n[2] * c[1]) / det, (n[0] * a[2] + n[1] * b[2] + n[2] * c[2]) / det]
}
