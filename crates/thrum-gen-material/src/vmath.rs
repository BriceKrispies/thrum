//! Small vector and colour helpers shared by the shading modules.

use thrum_gen_core::AnatomyNode;

pub(crate) type V3 = [f32; 3];

pub(crate) fn sat(x: f32) -> f32 {
    if x.is_nan() {
        0.0
    } else {
        x.clamp(0.0, 1.0)
    }
}

pub(crate) fn clampf(x: f32, lo: f32, hi: f32) -> f32 {
    if x.is_nan() {
        lo
    } else {
        x.clamp(lo, hi)
    }
}

/// Smoothstep between two edges; the edges may be given in either order.
pub(crate) fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    if (e1 - e0).abs() < 1e-9 {
        return if x >= e1 { 1.0 } else { 0.0 };
    }
    let t = sat((x - e0) / (e1 - e0));
    t * t * (3.0 - 2.0 * t)
}

pub(crate) fn lerpf(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub(crate) fn lerp3(a: V3, b: V3, t: f32) -> V3 {
    [lerpf(a[0], b[0], t), lerpf(a[1], b[1], t), lerpf(a[2], b[2], t)]
}

pub(crate) fn scale3(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

pub(crate) fn add3(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn sub3(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(crate) fn length(a: V3) -> f32 {
    dot(a, a).sqrt()
}

pub(crate) fn dist(a: V3, b: V3) -> f32 {
    length(sub3(a, b))
}

pub(crate) fn luma(c: V3) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

pub(crate) fn finite3(a: V3) -> V3 {
    [if a[0].is_finite() { a[0] } else { 0.0 }, if a[1].is_finite() { a[1] } else { 0.0 }, if a[2].is_finite() { a[2] } else { 0.0 }]
}

pub(crate) fn normalize_or(a: V3, fallback: V3) -> V3 {
    let a = finite3(a);
    let l = length(a);
    if l < 1e-6 {
        fallback
    } else {
        scale3(a, 1.0 / l)
    }
}

/// Hue `0..1`, saturation `max-min / max`, value `max`.
pub(crate) fn rgb_to_hsv(c: V3) -> V3 {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    let d = mx - mn;
    let s = if mx > 1e-9 { d / mx } else { 0.0 };
    let h = if d < 1e-9 {
        0.0
    } else if mx == c[0] {
        ((c[1] - c[2]) / d).rem_euclid(6.0)
    } else if mx == c[1] {
        (c[2] - c[0]) / d + 2.0
    } else {
        (c[0] - c[1]) / d + 4.0
    };
    [h / 6.0, s, mx]
}

pub(crate) fn hsv_to_rgb(c: V3) -> V3 {
    let h = c[0].rem_euclid(1.0) * 6.0;
    let f = |n: f32| {
        let k = (n + h).rem_euclid(6.0);
        c[2] - c[2] * c[1] * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [f(5.0), f(3.0), f(1.0)]
}

/// Unit direction from the root of a node's chain to its tip: the direction body flow follows.
pub(crate) fn chain_axis(node: &AnatomyNode) -> V3 {
    match (node.segments.first(), node.segments.last()) {
        (Some(a), Some(b)) => normalize_or(sub3(b.end, a.start), [0.0, 1.0, 0.0]),
        _ => [0.0, 1.0, 0.0],
    }
}
