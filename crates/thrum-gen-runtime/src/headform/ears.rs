//! Ear measures of a head (docs/head-sculpt.md, section 7): how large the ears are against the head,
//! where they are rooted, how thick their leather is and how far they hang, each with a band read
//! from the reference (`examples/reference/dog-target.landmarks.json` and its matched camera).
//!
//! All lengths are in head widths in the head frame `(lat, up, fwd)`; the head's height is crown to
//! chin along `up`.
//!
//! * `height_over_head_height`: the ear's extent along `up`, its top to its lowest point, over the
//!   head's height.
//! * `width_over_head_width`: the ear's widest, across its length: sections of the ear square to its
//!   axis (the root to the centre of its farthest points), each section's extent along its own principal direction.
//! * `thickness_over_width`: the leather's thickness, the section's extent square to that direction
//!   over the middle of its width (a cup does not count as thickness), median over the middle of the
//!   length, over the ear's widest.
//! * `lobe_over_width`: the section's width 0.85 of the way down the ear over the widest: a full
//!   rounded lower lobe keeps most of the width, a pointed or narrow tip does not.
//! * `root_height`: the ear's root (`ear_base.*`) above the chin, over the head's height.
//! * `top_above_crown`: the ear's top above the crown, over the head's height.
//! * `tip_below_chin`: the ear's lowest point below the chin, over the head's height.
//! * `beyond_head_front`: seen from the front, how far the ear's outer edge lies outside the head
//!   surface's widest, in head widths.

use super::r4;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

// The bands are the bare leather's, re-derived on the review camera (docs/head-sculpt.md section 7):
// the reference's ears are furred, so the leather is the size whose outline with the soft dog's ear
// fur (0.25 ear widths, feathered 0.5) lands on the reference's ears in the matched view.
pub const HEIGHT_OVER_HEAD_HEIGHT: [f64; 2] = [0.72, 0.88];
pub const WIDTH_OVER_HEAD_WIDTH: [f64; 2] = [0.68, 0.86];
pub const THICKNESS_OVER_WIDTH: [f64; 2] = [0.15, 0.32];
pub const LOBE_OVER_WIDTH: [f64; 2] = [0.60, 0.92];
pub const ROOT_HEIGHT: [f64; 2] = [0.60, 0.80];
pub const TOP_ABOVE_CROWN: [f64; 2] = [-0.20, 0.0];
pub const TIP_BELOW_CHIN: [f64; 2] = [-0.20, 0.02];
pub const BEYOND_HEAD_FRONT: [f64; 2] = [0.45, 0.80];
pub const NECK_WIDTH_OVER_HEAD_WIDTH: [f64; 2] = [0.45, 0.66];

/// Half-thickness of a section slab, as a fraction of the ear's axis length.
const SLAB: f64 = 0.05;
/// Share of a section's half-width (about its centre) where the thickness is read.
const CORE: f64 = 0.35;

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn scale(a: [f64; 3], k: f64) -> [f64; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn unit(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = dot(a, a).sqrt();
    (n > 1e-12).then(|| scale(a, 1.0 / n))
}

fn banded(value: Option<f64>, band: [f64; 2], definition: &str) -> Value {
    json!({
        "value": value.map(r4),
        "band": band,
        "in_band": value.map(|v| v >= band[0] && v <= band[1]),
        "definition": definition,
    })
}

/// One section of the ear square to its axis: its width along its principal direction and the
/// leather's thickness across the middle of that width; `None` with too few points.
fn section(pts: &[[f64; 3]], axis: [f64; 3]) -> Option<(f64, f64)> {
    if pts.len() < 6 {
        return None;
    }
    let n = pts.len() as f64;
    let c = pts.iter().fold([0.0; 3], |c, p| [c[0] + p[0] / n, c[1] + p[1] / n, c[2] + p[2] / n]);
    let flat: Vec<[f64; 3]> = pts
        .iter()
        .map(|p| {
            let d = sub(*p, c);
            sub(d, scale(axis, dot(d, axis)))
        })
        .collect();
    // Principal direction in the section's plane (power iteration on the covariance).
    let mut cov = [[0.0f64; 3]; 3];
    for d in &flat {
        for i in 0..3 {
            for j in 0..3 {
                cov[i][j] += d[i] * d[j];
            }
        }
    }
    let seed = unit(cross(axis, [0.0, 1.0, 0.0])).or_else(|| unit(cross(axis, [1.0, 0.0, 0.0])))?;
    let mut e = seed;
    for _ in 0..60 {
        let m = [dot(cov[0], e), dot(cov[1], e), dot(cov[2], e)];
        let m = sub(m, scale(axis, dot(m, axis)));
        e = unit(m)?;
    }
    let f = unit(cross(axis, e))?;
    let along: Vec<f64> = flat.iter().map(|d| dot(*d, e)).collect();
    let (lo, hi) = along.iter().fold((f64::MAX, f64::MIN), |(l, h), &a| (l.min(a), h.max(a)));
    let width = hi - lo;
    let mid = 0.5 * (lo + hi);
    let core: Vec<f64> = flat.iter().zip(&along).filter(|(_, &a)| (a - mid).abs() <= CORE * 0.5 * width).map(|(d, _)| dot(*d, f)).collect();
    if core.len() < 2 {
        return None;
    }
    let (tl, th) = core.iter().fold((f64::MAX, f64::MIN), |(l, h), &a| (l.min(a), h.max(a)));
    Some((width, th - tl))
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 2])
}

/// The measures of one ear: its vertices in head coordinates and its root.
fn one_ear(pts: &[[f64; 3]], root: [f64; 3], crown_up: f64, chin_up: f64, head_lat: f64) -> Option<Value> {
    let hh = crown_up - chin_up;
    if pts.len() < 12 || hh <= 1e-9 {
        return None;
    }
    // The ear's axis: from the root to the centre of its farthest points (within 5 % of the farthest).
    let dist = |p: &[f64; 3]| dot(sub(*p, root), sub(*p, root)).sqrt();
    let max = pts.iter().map(dist).fold(0.0f64, f64::max);
    let tip: Vec<[f64; 3]> = pts.iter().copied().filter(|p| dist(p) >= 0.95 * max).collect();
    let n = tip.len().max(1) as f64;
    let far = tip.iter().fold([0.0; 3], |c, p| [c[0] + p[0] / n, c[1] + p[1] / n, c[2] + p[2] / n]);
    let len = dist(&far);
    let axis = unit(sub(far, root))?;
    let mut rows: Vec<(f64, f64, f64)> = Vec::new();
    for k in 0..=16 {
        let u = 0.15 + 0.05 * f64::from(k);
        let slab: Vec<[f64; 3]> = pts.iter().copied().filter(|p| (dot(sub(*p, root), axis) / len - u).abs() <= SLAB).collect();
        if let Some((w, t)) = section(&slab, axis) {
            rows.push((u, w, t));
        }
    }
    let widest = rows.iter().map(|r| r.1).fold(0.0f64, f64::max);
    if widest <= 1e-9 {
        return None;
    }
    let thick = median(rows.iter().filter(|r| (0.3..=0.8).contains(&r.0)).map(|r| r.2).collect());
    let lobe = rows.iter().min_by(|a, b| (a.0 - 0.85).abs().total_cmp(&(b.0 - 0.85).abs())).map(|r| r.1 / widest);
    let top = pts.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
    let bottom = pts.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
    let outer = pts.iter().map(|p| p[0].abs()).fold(0.0f64, f64::max);
    Some(json!({
        "height_over_head_height": banded(Some((top - bottom) / hh), HEIGHT_OVER_HEAD_HEIGHT, "the ear's extent along up, top to lowest point, over the head's height (crown to chin)"),
        "width_over_head_width": banded(Some(widest), WIDTH_OVER_HEAD_WIDTH, "widest section of the ear square to its axis (root to its farthest point), along the section's principal direction, head widths"),
        "thickness_over_width": banded(thick.map(|t| t / widest), THICKNESS_OVER_WIDTH, "leather thickness: each section's extent square to its principal direction over the middle 35 % of its width, median from 0.3 to 0.8 of the length, over the widest section"),
        "lobe_over_width": banded(lobe, LOBE_OVER_WIDTH, "section width 0.85 of the way along the ear over its widest: a full rounded lower lobe"),
        "root_height": banded(Some((root[1] - chin_up) / hh), ROOT_HEIGHT, "the ear's root (ear_base) above the chin, over the head's height"),
        "top_above_crown": banded(Some((top - crown_up) / hh), TOP_ABOVE_CROWN, "the ear's top above the crown, over the head's height"),
        "tip_below_chin": banded(Some((chin_up - bottom) / hh), TIP_BELOW_CHIN, "the ear's lowest point below the chin, over the head's height"),
        "beyond_head_front": banded(Some(outer - head_lat), BEYOND_HEAD_FRONT, "seen from the front, the ear's outer edge outside the head surface's widest, head widths"),
        "length": r4(len),
        "sections": rows.iter().map(|r| [r4(r.0), r4(r.1), r4(r.2)]).collect::<Vec<_>>(),
        "sections_note": "[fraction along the axis, width, thickness] in head widths",
    }))
}

/// Ear measures for each side whose ear triangles are given, and the mean of the sides.
pub fn ear_measures(local: &[[f64; 3]], ears: &BTreeMap<String, Vec<[u32; 3]>>, head: &[[u32; 3]], lm: &BTreeMap<&str, [f64; 3]>) -> Value {
    let (Some(crown), Some(chin)) = (lm.get("crown"), lm.get("chin")) else {
        return json!({ "missing": "crown or chin" });
    };
    if ears.is_empty() {
        return json!({ "missing": "the mesh has no ear parts" });
    }
    let head_lat = head.iter().flatten().map(|&v| local[v as usize][0].abs()).fold(0.0f64, f64::max);
    let mut out = serde_json::Map::new();
    for (side, tris) in ears {
        let ids: BTreeSet<u32> = tris.iter().flatten().copied().collect();
        let pts: Vec<[f64; 3]> = ids.iter().map(|&v| local[v as usize]).collect();
        let Some(root) = lm.get(format!("ear_base.{side}").as_str()).copied() else { continue };
        if let Some(v) = one_ear(&pts, root, crown[1], chin[1], head_lat) {
            out.insert(side.clone(), v);
        }
    }
    let mut result = json!({
        "note": "ear measures in head widths (docs/head-sculpt.md section 7); bands from the reference's landmarks and matched camera",
    });
    // The mean of both sides for every banded measure.
    if let Some(Value::Object(m)) = out.values().next().cloned() {
        for (k, v) in &m {
            if v.get("band").is_none() {
                continue;
            }
            let vals: Vec<f64> = out.values().filter_map(|e| e[k]["value"].as_f64()).collect();
            let mean = (!vals.is_empty()).then(|| vals.iter().sum::<f64>() / vals.len() as f64);
            let band = [v["band"][0].as_f64().unwrap_or(0.0), v["band"][1].as_f64().unwrap_or(0.0)];
            result[k] = banded(mean, band, v["definition"].as_str().unwrap_or(""));
        }
    }
    result["sides"] = Value::Object(out);
    result
}

/// The neck's full width where the head surface ends on it, over the head's width: the lateral
/// extent of the head surface's open boundary (the seam where the body's neck joins the head cage,
/// a section square to the neck), when the boundary lies in the neck zone.
pub fn neck_width(local: &[[f64; 3]], triangles: &[[u32; 3]], neck: &BTreeSet<u32>) -> Value {
    let mut uses: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    for t in triangles {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *uses.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    let rim: BTreeSet<u32> = uses.iter().filter(|(_, &n)| n == 1).flat_map(|(e, _)| [e.0, e.1]).filter(|v| neck.contains(v)).collect();
    let w = (rim.len() >= 6).then(|| {
        let (lo, hi) = rim.iter().map(|&v| local[v as usize][0]).fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)));
        hi - lo
    });
    banded(
        w,
        NECK_WIDTH_OVER_HEAD_WIDTH,
        "lateral width of the head surface's open boundary in the neck zone (the seam where the body's neck joins the head cage), head widths",
    )
}
