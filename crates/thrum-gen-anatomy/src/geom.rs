//! Small vector helpers shared by the builders, the validator and anchor
//! resolution, and the shaped cross-section of docs/geometry.md.

use glam::Vec3;
use thrum_gen_core::{Blob, Part, SectionShape, Segment};

pub(crate) fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

pub(crate) fn mirror(a: [f32; 3]) -> [f32; 3] {
    [-a[0], a[1], a[2]]
}

pub(crate) fn mirror_v(v: Vec3) -> Vec3 {
    Vec3::new(-v.x, v.y, v.z)
}

pub(crate) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub(crate) fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// Cubic smoothstep of `t` clamped to `0..1`.
pub(crate) fn smooth(t: f32) -> f32 {
    let t = clamp01(t);
    t * t * (3.0 - 2.0 * t)
}

/// Smooth bell: 1 at `c`, 0 at distance `w` and beyond.
pub(crate) fn bump(t: f32, c: f32, w: f32) -> f32 {
    let x = (t - c) / w.max(1e-6);
    if x.abs() >= 1.0 {
        0.0
    } else {
        let k = 1.0 - x * x;
        k * k
    }
}

/// Piecewise smooth interpolation through `(t, value)` keys sorted by `t`.
pub(crate) fn keyed(keys: &[(f32, f32)], t: f32) -> f32 {
    let Some(first) = keys.first() else { return 0.0 };
    if t <= first.0 {
        return first.1;
    }
    for w in keys.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t <= b.0 {
            let s = (t - a.0) / (b.0 - a.0).max(1e-6);
            return lerp(a.1, b.1, smooth(s));
        }
    }
    keys[keys.len() - 1].1
}

/// Unit vector in the sagittal (Y/Z) plane, `deg` degrees above +Z toward +Y.
pub(crate) fn sag(deg: f32) -> Vec3 {
    let r = deg.to_radians();
    Vec3::new(0.0, r.sin(), r.cos())
}

/// Elevation in degrees of a sagittal direction above +Z.
pub(crate) fn elevation(v: Vec3) -> f32 {
    v.y.atan2(v.z).to_degrees()
}

pub(crate) fn normalize_or(v: Vec3, fallback: Vec3) -> Vec3 {
    let l = v.length();
    if l.is_finite() && l > 1e-9 {
        v / l
    } else {
        fallback
    }
}

/// Orthonormal right-handed triple `[x, y, z]` with `y` along `along` and `z` as close to `up` as possible.
pub(crate) fn basis(along: Vec3, up: Vec3) -> [Vec3; 3] {
    let y = normalize_or(along, Vec3::Z);
    let mut z = up - y * up.dot(y);
    if z.length() < 1e-6 {
        let alt = if y.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
        z = alt - y * alt.dot(y);
    }
    let z = normalize_or(z, Vec3::Y);
    [y.cross(z), y, z]
}

/// Orthonormal bone frame: `y` along the segment, `z` from `up`, `x = y × z`.
pub(crate) struct Frame {
    pub x: Vec3,
    pub y: Vec3,
    pub z: Vec3,
}

pub(crate) fn segment_frame(seg: &Segment) -> Frame {
    let [x, y, z] = basis(v3(seg.end) - v3(seg.start), v3(seg.up));
    Frame { x, y, z }
}

/// Interpolated `[x, z]` radii at parameter `s` along a segment.
pub(crate) fn radii_at(seg: &Segment, s: f32) -> [f32; 2] {
    [lerp(seg.radii_start[0], seg.radii_end[0], s), lerp(seg.radii_start[1], seg.radii_end[1], s)]
}

pub(crate) fn lerp_shape(a: &SectionShape, b: &SectionShape, t: f32) -> SectionShape {
    SectionShape {
        dorsal: lerp(a.dorsal, b.dorsal, t),
        ventral: lerp(a.ventral, b.ventral, t),
        square: lerp(a.square, b.square, t),
        pinch_top: lerp(a.pinch_top, b.pinch_top, t),
        pinch_bottom: lerp(a.pinch_bottom, b.pinch_bottom, t),
    }
}

/// Section shape at parameter `s` along a segment.
pub(crate) fn shape_at(seg: &Segment, s: f32) -> SectionShape {
    lerp_shape(&seg.shape_start, &seg.shape_end, s)
}

/// Largest pinch the surface honours (docs/geometry.md, "Field model").
const MAX_PINCH: f32 = 0.85;

/// Gauge of the shaped section, homogeneous of degree one: `1` on the surface,
/// below `1` inside. `(x, z)` are local coordinates along the bone frame's X and
/// Z. This is the section the mesh synthesises: dorsal/ventral half-heights, a
/// direction-dependent pinch of the width `w = 1 − pinch · ẑ² / (x̂² + ẑ²)` and a
/// superellipse of exponent `2 + 6 · square` (docs/geometry.md, "Section shape").
pub(crate) fn section_f(r: [f32; 2], sh: &SectionShape, x: f32, z: f32) -> f32 {
    let (mul, pinch) = if z >= 0.0 { (sh.dorsal, sh.pinch_top) } else { (sh.ventral, sh.pinch_bottom) };
    let xn = x / r[0].max(1e-7);
    let zn = z / (r[1] * mul).max(1e-7);
    let s2 = xn * xn + zn * zn;
    let pinch = pinch.clamp(0.0, MAX_PINCH);
    let w = if pinch > 0.0 && s2 > 1e-30 { 1.0 - pinch * zn * zn / s2 } else { 1.0 };
    let ax = (xn / w).abs();
    let az = zn.abs();
    let square = clamp01(sh.square);
    if square <= 0.0 {
        return (ax * ax + az * az).sqrt();
    }
    let n = 2.0 + 6.0 * square;
    let m = ax.max(az);
    if m <= 0.0 {
        return 0.0;
    }
    m * ((ax / m).powf(n) + (az / m).powf(n)).powf(1.0 / n)
}

/// Distance from the bone axis to the shaped surface along the in-plane unit
/// direction whose components along the frame's X and Z are `(cx, cz)`.
pub(crate) fn section_radius(r: [f32; 2], sh: &SectionShape, cx: f32, cz: f32) -> f32 {
    let g = section_f(r, sh, cx, cz);
    if g > 1e-12 {
        1.0 / g
    } else {
        r[0].max(r[1] * sh.dorsal.max(sh.ventral))
    }
}

/// Half-width of the shaped section at local height `z` (0 outside the section).
pub(crate) fn section_half_width(r: [f32; 2], sh: &SectionShape, z: f32) -> f32 {
    if section_f(r, sh, 0.0, z) >= 1.0 {
        return 0.0;
    }
    // The gauge grows monotonically with |x| at a fixed height.
    let mut lo = 0.0f32;
    let mut hi = 1.5 * r[0].max(1e-7);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if section_f(r, sh, mid, z) <= 1.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Distance from the axis to the surface of a segment in direction `w` (any 3D direction;
/// its component along the bone is ignored).
pub(crate) fn shaped_radius(seg: &Segment, frame: &Frame, s: f32, w: Vec3) -> f32 {
    let r = radii_at(seg, s);
    let sh = shape_at(seg, s);
    let cx = w.dot(frame.x);
    let cz = w.dot(frame.z);
    let l = (cx * cx + cz * cz).sqrt();
    if l < 1e-9 {
        return r[0].max(r[1] * sh.dorsal.max(sh.ventral));
    }
    section_radius(r, &sh, cx / l, cz / l)
}

/// Distance from the axis to the elliptical surface in direction `w` (no section shape).
pub(crate) fn ellipse_radius(frame: &Frame, r: [f32; 2], w: Vec3) -> f32 {
    let wp = w - frame.y * w.dot(frame.y);
    let l = wp.length();
    if l < 1e-9 {
        return r[0].max(r[1]);
    }
    let cx = wp.dot(frame.x) / l / r[0].max(1e-9);
    let cz = wp.dot(frame.z) / l / r[1].max(1e-9);
    let q = cx * cx + cz * cz;
    if q > 0.0 {
        1.0 / q.sqrt()
    } else {
        r[0].max(r[1])
    }
}

/// How far a square section's corner reaches beyond its radius (`1` for an ellipse).
pub(crate) fn corner_factor(square: f32) -> f32 {
    let n = 2.0 + 6.0 * clamp01(square);
    2f32.powf(0.5 - 1.0 / n)
}

/// Lowest reach below the axis (world -Y) of a segment's section at `s`.
pub(crate) fn section_drop(seg: &Segment, s: f32) -> f32 {
    let fr = segment_frame(seg);
    let r = radii_at(seg, s);
    let sh = shape_at(seg, s);
    let mut best = 0.0f32;
    for k in 0..32 {
        let a = std::f32::consts::TAU * k as f32 / 32.0;
        let (sn, cs) = a.sin_cos();
        let dir = fr.x * cs + fr.z * sn;
        let reach = -dir.y * section_radius(r, &sh, cs, sn);
        best = best.max(reach);
    }
    best
}

/// Closest point on segment `a..b` to `p`: `(s, point)`.
pub(crate) fn closest_on_segment(a: Vec3, b: Vec3, p: Vec3) -> (f32, Vec3) {
    let ab = b - a;
    let l2 = ab.dot(ab);
    let s = if l2 > 1e-12 { ((p - a).dot(ab) / l2).clamp(0.0, 1.0) } else { 0.0 };
    (s, a + ab * s)
}

pub(crate) fn segment_length(seg: &Segment) -> f32 {
    (v3(seg.end) - v3(seg.start)).length()
}

/// True when `p` lies inside the shaped tube of `seg` grown by `scale` (plus 0.1 mm).
pub(crate) fn inside_segment(seg: &Segment, p: Vec3, scale: f32) -> bool {
    let (s, q) = closest_on_segment(v3(seg.start), v3(seg.end), p);
    let d = p - q;
    let dist = d.length();
    if dist < 1e-9 {
        return true;
    }
    let fr = segment_frame(seg);
    let radius = shaped_radius(seg, &fr, s, d / dist);
    dist <= radius * scale + 1e-4
}

/// True when `p` lies inside the blob ellipsoid scaled by `scale`.
pub(crate) fn inside_blob(b: &Blob, p: Vec3, scale: f32) -> bool {
    inside_ellipsoid(v3(b.center), &b.axes, b.radii, p, scale)
}

/// True when `p` lies inside the part's bounding ellipsoid scaled by `scale`.
pub(crate) fn inside_part(part: &Part, p: Vec3, scale: f32) -> bool {
    inside_ellipsoid(v3(part.center), &part.axes, part.size, p, scale)
}

fn inside_ellipsoid(c: Vec3, axes: &[[f32; 3]; 3], radii: [f32; 3], p: Vec3, scale: f32) -> bool {
    let d = p - c;
    let mut q = 0.0;
    for k in 0..3 {
        let c = d.dot(v3(axes[k])) / (radii[k] * scale).max(1e-9);
        q += c * c;
    }
    q <= 1.0
}

/// Lowest `y` of an ellipsoid given by centre, axes and semi-axes.
pub(crate) fn ellipsoid_low(center: [f32; 3], axes: &[[f32; 3]; 3], radii: [f32; 3]) -> f32 {
    let drop: f32 = (0..3).map(|k| (axes[k][1] * radii[k]).powi(2)).sum::<f32>().sqrt();
    center[1] - drop
}

/// Approximate signed distance from `p` to an ellipsoid (first order; exact on the surface).
pub(crate) fn ellipsoid_distance(center: [f32; 3], axes: &[[f32; 3]; 3], radii: [f32; 3], p: Vec3) -> f32 {
    let d = p - v3(center);
    let (mut k0, mut k1) = (0.0f32, 0.0f32);
    for k in 0..3 {
        let q = d.dot(v3(axes[k]));
        let r = radii[k].max(1e-9);
        k0 += (q / r) * (q / r);
        k1 += (q / (r * r)) * (q / (r * r));
    }
    let (k0, k1) = (k0.sqrt(), k1.sqrt());
    if k1 > 1e-12 {
        k0 * (k0 - 1.0) / k1
    } else {
        -radii.iter().copied().fold(f32::MAX, f32::min)
    }
}

/// Signed distance from `p` to a segment's shaped tube (negative inside).
pub(crate) fn segment_distance(s: &Segment, p: Vec3) -> f32 {
    let (t, q) = closest_on_segment(v3(s.start), v3(s.end), p);
    let off = p - q;
    let d = off.length();
    if d < 1e-9 {
        let r = radii_at(s, t);
        return -r[0].min(r[1]);
    }
    let fr = segment_frame(s);
    d - shaped_radius(s, &fr, t, off / d)
}

/// Signed distance from `p` to the union of `segments` and the additive `blobs` (except `skip`).
pub(crate) fn volume_distance(segments: &[Segment], blobs: &[Blob], skip: Option<usize>, p: Vec3) -> f32 {
    let mut best = segments.iter().map(|s| segment_distance(s, p)).fold(f32::MAX, f32::min);
    for (k, b) in blobs.iter().enumerate() {
        if Some(k) != skip && !b.subtract {
            best = best.min(ellipsoid_distance(b.center, &b.axes, b.radii, p));
        }
    }
    best
}

/// Overlap a mass needs with what it is attached to: `min(two_cells, half its thickness)`.
pub(crate) fn overlap_needed(radii: [f32; 3], two_cells: f32) -> f32 {
    two_cells.min(0.5 * radii.iter().copied().fold(f32::MAX, f32::min))
}

/// The attachment rule shared by the compiler and validation: some ball inside the mass
/// (around its centre, or around a point at 0.7 of a semi-axis) reaches at least `need`
/// into the volume measured by `dist` (a signed distance, negative inside).
pub(crate) fn mass_attached(center: [f32; 3], axes: &[[f32; 3]; 3], radii: [f32; 3], need: f32, dist: &dyn Fn(Vec3) -> f32) -> bool {
    let thin = radii.iter().copied().fold(f32::MAX, f32::min);
    for j in 0..7 {
        let mut q = v3(center);
        let mut depth = thin;
        if j > 0 {
            let a = (j - 1) / 2;
            let sign = if j % 2 == 0 { -1.0 } else { 1.0 };
            q += v3(axes[a]) * (sign * 0.7 * radii[a]);
            depth = (0.3 * radii[a]).min(0.7 * thin);
        }
        if dist(q) - depth <= -need {
            return true;
        }
    }
    false
}
