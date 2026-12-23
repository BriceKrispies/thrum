//! Silhouette structure of the head in each fixed view.
//!
//! The head's parts (skin outside the neck, and eyes) are projected through the view's camera and
//! filled into a square mask; a second mask adds the ears and other head parts (for the negative
//! space between an ear and the head). The outer outline is traced, and with `px_per_hw` the
//! camera's pixels per head width at its target:
//!
//! * `convexity`: mask area over the area of the outline's convex hull;
//! * `concavities`: for each hull edge, the outline between its ends and the deepest point below
//!   the edge: `depth_hw`, the edge's length `width_hw`, the nearest projected landmark; those
//!   deeper than [`NOTCH_MIN`] are notches;
//! * `notch_radius_hw`: at each notch, the tightest concave turn of the outline within a quarter of
//!   the notch's width of its deepest point, as `delta / turn` with chords `delta` = 0.02 head widths;
//!   the smallest over the view's notches is gated (1.0 when the view has no notch). A notch whose
//!   deepest point lies within 0.012 head widths (at least 3 px) of a projected crease vertex of the
//!   design (the lip line, a nostril) is declared, and one within 0.03 head widths of the measured
//!   skin's cut above the neck is where the outline meets the cut: both reported, not gated;
//! * `inflections`: sign changes of the outline's turning at the 0.03 head width scale, ignoring
//!   turns under 4 degrees (in the JSON, every view);
//! * orthographic views (docs/sculptural-anatomy.md 8.5, 8.6): `inflections` row = sign changes
//!   between lobes of the curvature of the outline resampled every 0.005 head widths and smoothed
//!   with a Gaussian of 0.02 head widths, counting lobes whose largest `|kappa| hw` exceeds 2;
//!   `negative_space_hw2` = area between the outline and its convex hull; the outline in head
//!   widths (`outline_hw`, every 0.01 head widths) and, with a baseline, the symmetric Hausdorff
//!   distance to the baseline's outline (`hausdorff_to_baseline_hw`).

use super::raster::Camera;
use super::{r4, Ctx, Row};
use crate::reference::contour::{rasterize_triangles, trace_outline};
use crate::reference::Mask;
use serde_json::{json, Value};

/// Concavity depth (head widths) from which a concavity is a notch.
pub const NOTCH_MIN: f64 = 0.02;
const NOTCH_CHORD: f64 = 0.02;
const INFLECTION_CHORD: f64 = 0.03;

/// What the sheet draws of a view's outline (pixels of a mask `size` square).
#[derive(Clone, Debug)]
pub struct ViewOutline {
    pub view: String,
    pub size: u32,
    pub outline: Vec<[f64; 2]>,
    pub hull: Vec<[f64; 2]>,
    /// Notches: deepest point and depth (head widths).
    pub notches: Vec<([f64; 2], f64)>,
}

pub(crate) fn mask_of(ctx: &Ctx, cam: &Camera, size: u32, ears: bool) -> Mask {
    let input = ctx.input;
    let mut tris: Vec<[u32; 3]> = ctx.skin.clone();
    for e in &input.eyes {
        tris.extend(e.triangles.iter().copied());
    }
    if ears {
        for (_, t) in &input.ears {
            tris.extend(t.iter().copied());
        }
        tris.extend(input.other.iter().copied());
    }
    let proj: Vec<Option<[f64; 2]>> = input.positions.iter().map(|p| cam.project(*p, size, size).map(|x| x.0)).collect();
    let flat: Vec<[[f64; 2]; 3]> = tris.iter().filter_map(|t| Some([proj[t[0] as usize]?, proj[t[1] as usize]?, proj[t[2] as usize]?])).collect();
    rasterize_triangles(size, size, &flat)
}

fn hull(points: &[[f64; 2]]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..points.len()).collect();
    idx.sort_by(|&a, &b| points[a][0].total_cmp(&points[b][0]).then(points[a][1].total_cmp(&points[b][1])).then(a.cmp(&b)));
    let cr = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut lower: Vec<usize> = Vec::new();
    for &i in &idx {
        while lower.len() >= 2 && cr(points[lower[lower.len() - 2]], points[lower[lower.len() - 1]], points[i]) <= 0.0 {
            lower.pop();
        }
        lower.push(i);
    }
    let mut upper: Vec<usize> = Vec::new();
    for &i in idx.iter().rev() {
        while upper.len() >= 2 && cr(points[upper[upper.len() - 2]], points[upper[upper.len() - 1]], points[i]) <= 0.0 {
            upper.pop();
        }
        upper.push(i);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn polygon_area(p: &[[f64; 2]]) -> f64 {
    let n = p.len();
    (0..n).map(|i| p[i][0] * p[(i + 1) % n][1] - p[(i + 1) % n][0] * p[i][1]).sum::<f64>() / 2.0
}

/// Signed turn (radians) of a closed polyline at `i` between chords `k` points long.
fn turn(o: &[[f64; 2]], i: usize, k: usize) -> f64 {
    let n = o.len();
    let (a, b, c) = (o[(i + n - k % n) % n], o[i], o[(i + k) % n]);
    let a1 = (b[1] - a[1]).atan2(b[0] - a[0]);
    let a2 = (c[1] - b[1]).atan2(c[0] - b[0]);
    let mut d = a2 - a1;
    while d > std::f64::consts::PI {
        d -= std::f64::consts::TAU;
    }
    while d < -std::f64::consts::PI {
        d += std::f64::consts::TAU;
    }
    d
}

/// One concavity: outline index of the deepest point, depth px, hull edge length px.
struct Concavity {
    deepest: usize,
    depth: f64,
    width: f64,
}

fn concavities(o: &[[f64; 2]], h: &[usize]) -> Vec<Concavity> {
    let n = o.len();
    let mut hs: Vec<usize> = h.to_vec();
    hs.sort_unstable();
    let mut out = Vec::new();
    for k in 0..hs.len() {
        let (i, j) = (hs[k], hs[(k + 1) % hs.len()]);
        let len = if j > i { j - i } else { j + n - i };
        if len < 3 {
            continue;
        }
        let (a, b) = (o[i], o[j]);
        let e = [b[0] - a[0], b[1] - a[1]];
        let el = (e[0] * e[0] + e[1] * e[1]).sqrt().max(1e-9);
        let (mut best, mut bi) = (0.0f64, i);
        for m in 1..len {
            let q = o[(i + m) % n];
            let d = ((q[0] - a[0]) * e[1] - (q[1] - a[1]) * e[0]).abs() / el;
            if d > best {
                best = d;
                bi = (i + m) % n;
            }
        }
        out.push(Concavity { deepest: bi, depth: best, width: el });
    }
    out
}

/// Resamples a closed polyline at a constant arc step.
fn resample(o: &[[f64; 2]], step: f64) -> Vec<[f64; 2]> {
    let n = o.len();
    let mut out = vec![o[0]];
    let mut carry = 0.0;
    for i in 0..n {
        let (a, b) = (o[i], o[(i + 1) % n]);
        let l = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        let mut t = step - carry;
        while t <= l {
            out.push([a[0] + (b[0] - a[0]) * t / l, a[1] + (b[1] - a[1]) * t / l]);
            t += step;
        }
        carry = l - (t - step);
    }
    out.pop();
    out
}

/// Signed curvature (per head width) of a closed polyline sampled every `step` head widths,
/// smoothed with a Gaussian of `sigma` head widths along arc length.
fn smoothed_curvature(o: &[[f64; 2]], step: f64, sigma: f64) -> Vec<f64> {
    let n = o.len();
    let raw: Vec<f64> = (0..n).map(|i| turn(o, i, 1) / step).collect();
    let s = (sigma / step).max(0.5);
    let reach = (3.0 * s).ceil() as i64;
    let w: Vec<f64> = (-reach..=reach).map(|k| (-0.5 * (k as f64 / s).powi(2)).exp()).collect();
    let wsum: f64 = w.iter().sum();
    (0..n).map(|i| (-reach..=reach).zip(&w).map(|(k, wk)| wk * raw[(i as i64 + k).rem_euclid(n as i64) as usize]).sum::<f64>() / wsum).collect()
}

/// Inflections (sa 8.5): sign changes between lobes of the smoothed curvature whose largest
/// `|kappa| * hw` exceeds [`LOBE_KAPPA`]; lobes below it merge into their neighbours.
fn inflections(kappa: &[f64]) -> usize {
    let n = kappa.len();
    if n == 0 {
        return 0;
    }
    // Runs of one sign, with their peak magnitude.
    let mut runs: Vec<(f64, f64)> = Vec::new();
    for &k in kappa {
        let sg = if k >= 0.0 { 1.0 } else { -1.0 };
        match runs.last_mut() {
            Some(r) if r.0 == sg => r.1 = r.1.max(k.abs()),
            _ => runs.push((sg, k.abs())),
        }
    }
    if runs.len() > 1 && runs[0].0 == runs[runs.len() - 1].0 {
        let last = runs.pop().unwrap();
        runs[0].1 = runs[0].1.max(last.1);
    }
    let signs: Vec<f64> = runs.iter().filter(|r| r.1 > LOBE_KAPPA).map(|r| r.0).collect();
    if signs.len() < 2 {
        return 0;
    }
    (0..signs.len()).filter(|&i| signs[i] != signs[(i + 1) % signs.len()]).count()
}

/// Symmetric Hausdorff distance between two point sets.
pub fn hausdorff(a: &[[f64; 2]], b: &[[f64; 2]]) -> Option<f64> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let one =
        |x: &[[f64; 2]], y: &[[f64; 2]]| x.iter().map(|p| y.iter().map(|q| (p[0] - q[0]).hypot(p[1] - q[1])).fold(f64::MAX, f64::min)).fold(0.0, f64::max);
    Some(one(a, b).max(one(b, a)))
}

/// Curvature magnitude (per head width) a lobe must reach to count (sa 8.5).
pub const LOBE_KAPPA: f64 = 2.0;

fn one(ctx: &Ctx, name: &str, cam: &Camera, size: u32, rows: &mut Vec<Row>, baseline: Option<&Vec<[f64; 2]>>) -> (Value, ViewOutline) {
    let px_per_hw = cam.px_per_m(size) * ctx.frame.unit;
    let mask = mask_of(ctx, cam, size, false);
    let raw = trace_outline(&mask);
    let empty = ViewOutline { view: name.into(), size, outline: Vec::new(), hull: Vec::new(), notches: Vec::new() };
    if raw.len() < 16 {
        rows.push(Row::new(format!("silhouette.{name}.notch_radius_hw"), None));
        return (json!({ "view": name, "note": "not present: the head's outline is empty in this view" }), empty);
    }
    let o = resample(&raw, 1.0);
    let orient = polygon_area(&o).signum();
    let h = hull(&o);
    let hull_pts: Vec<[f64; 2]> = {
        let mut hs = h.clone();
        hs.sort_unstable();
        hs.iter().map(|&i| o[i]).collect()
    };
    let area = mask.area() as f64;
    let hull_area = polygon_area(&hull_pts).abs().max(1.0);
    let convexity = (area / hull_area).min(1.0);
    let k_notch = ((NOTCH_CHORD * px_per_hw).round() as usize).max(2);
    // Landmarks in pixels for naming.
    let lms: Vec<(String, [f64; 2])> = ctx.input.landmarks.iter().filter_map(|(n, p)| cam.project(*p, size, size).map(|q| (n.clone(), q.0))).collect();
    let near = |p: [f64; 2]| -> Option<String> {
        lms.iter().map(|(n, q)| (n, (q[0] - p[0]).hypot(q[1] - p[1]))).min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(b.0))).map(|x| x.0.clone())
    };
    // Crease vertices in pixels: a notch at a declared crease (the lip line, say) is reported but not gated.
    let skin_verts: std::collections::BTreeSet<u32> = ctx.skin.iter().flatten().copied().collect();
    let creases: Vec<[f64; 2]> = ctx
        .input
        .crease
        .iter()
        .filter(|v| skin_verts.contains(v))
        .filter_map(|&v| cam.project(ctx.input.positions[v as usize], size, size).map(|q| q.0))
        .collect();
    let at_crease = |p: [f64; 2]| {
        let tol = (0.012 * px_per_hw).max(3.0);
        creases.iter().any(|q| (q[0] - p[0]).hypot(q[1] - p[1]) <= tol)
    };
    // The measured skin's cut (where it stops above the neck) in pixels: a notch there is where the
    // outline meets the cut, not a feature of the form.
    let cut: Vec<[f64; 2]> = {
        let mut count: std::collections::BTreeMap<(u32, u32), usize> = std::collections::BTreeMap::new();
        for t in &ctx.skin {
            for (i, j) in [(0, 1), (1, 2), (2, 0)] {
                *count.entry((t[i].min(t[j]), t[i].max(t[j]))).or_default() += 1;
            }
        }
        count
            .iter()
            .filter(|(_, n)| **n == 1)
            .flat_map(|(e, _)| [e.0, e.1])
            .filter_map(|v| cam.project(ctx.input.positions[v as usize], size, size).map(|q| q.0))
            .collect()
    };
    let at_cut = |p: [f64; 2]| {
        let tol = (0.03 * px_per_hw).max(4.0);
        cut.iter().any(|q| (q[0] - p[0]).hypot(q[1] - p[1]) <= tol)
    };
    let mut cs = concavities(&o, &h);
    cs.sort_by(|a, b| b.depth.total_cmp(&a.depth));
    let mut notch_min = f64::INFINITY;
    let mut list = Vec::new();
    let mut notches = Vec::new();
    for c in &cs {
        let depth = c.depth / px_per_hw;
        if depth < 0.005 {
            continue;
        }
        let mut radius = None;
        if depth >= NOTCH_MIN {
            let reach = ((c.width / 4.0) as usize).max(k_notch);
            let n = o.len();
            let mut worst = 0.0f64;
            for d in 0..=2 * reach {
                let i = (c.deepest + n + d - reach) % n;
                // Concave turns run against the outline's orientation.
                let t = -turn(&o, i, k_notch) * orient;
                worst = worst.max(t);
            }
            let r = if worst > 1e-9 { (k_notch as f64 / px_per_hw) / worst } else { f64::INFINITY };
            radius = Some(r);
            if !at_crease(o[c.deepest]) && !at_cut(o[c.deepest]) {
                notch_min = notch_min.min(r);
                notches.push((o[c.deepest], depth));
            }
        }
        if list.len() < 8 {
            list.push(json!({
                "depth_hw": r4(depth), "width_hw": r4(c.width / px_per_hw),
                "notch_radius_hw": radius.map(|r| if r.is_finite() { json!(r4(r)) } else { json!("straight") }),
                "at_px": [r4(o[c.deepest][0]), r4(o[c.deepest][1])], "near": near(o[c.deepest]),
                "at_declared_crease": at_crease(o[c.deepest]),
                "at_skin_cut": at_cut(o[c.deepest]),
            }));
        }
    }
    // Inflections.
    let k_inf = ((INFLECTION_CHORD * px_per_hw).round() as usize).max(2);
    let mut sign = 0.0f64;
    let mut turn_changes = 0usize;
    for i in (0..o.len()).step_by(k_inf.max(1) / 2 + 1) {
        let t = turn(&o, i, k_inf) * orient;
        if t.abs() < 4f64.to_radians() {
            continue;
        }
        if sign != 0.0 && t.signum() != sign {
            turn_changes += 1;
        }
        sign = t.signum();
    }
    // Negative space with the ears.
    let em = mask_of(ctx, cam, size, true);
    let eo_raw = trace_outline(&em);
    let negative: Vec<Value> = if eo_raw.len() >= 16 {
        let eo = resample(&eo_raw, 1.0);
        let eh = hull(&eo);
        let mut ec = concavities(&eo, &eh);
        ec.sort_by(|a, b| b.depth.total_cmp(&a.depth));
        ec.iter()
            .take(4)
            .filter(|c| c.depth / px_per_hw >= 0.005)
            .map(|c| json!({ "depth_hw": r4(c.depth / px_per_hw), "width_hw": r4(c.width / px_per_hw), "at_px": [r4(eo[c.deepest][0]), r4(eo[c.deepest][1])], "near": near(eo[c.deepest]) }))
            .collect()
    } else {
        Vec::new()
    };
    let notch_val = if notch_min.is_finite() { notch_min } else { 1.0 };
    rows.push(Row::new(format!("silhouette.{name}.notch_radius_hw"), Some(notch_val)));
    rows.push(Row::new(format!("silhouette.{name}.convexity"), Some(convexity)));
    // The orthographic views' outline structure (sa 8.5, 8.6): inflections after 0.02 hw smoothing,
    // the area inside the hull, and the outline in head widths for before/after distances.
    let mut ortho = Value::Null;
    if cam.ortho_height.is_some() {
        let step_px = 0.005 * px_per_hw;
        let o5 = resample(&raw, step_px.max(0.5));
        let kappa = smoothed_curvature(&o5, step_px / px_per_hw, 0.02);
        let infl = inflections(&kappa);
        let negative = (hull_area - area).max(0.0) / (px_per_hw * px_per_hw);
        let to_hw = |p: [f64; 2]| [r4((p[0] - f64::from(size) / 2.0) / px_per_hw), r4((f64::from(size) / 2.0 - p[1]) / px_per_hw)];
        let outline_hw: Vec<[f64; 2]> = resample(&raw, (0.01 * px_per_hw).max(1.0)).into_iter().map(to_hw).collect();
        let distance = baseline.and_then(|b| hausdorff(&outline_hw, b));
        rows.push(Row::new(format!("silhouette.{name}.inflections"), Some(infl as f64)));
        rows.push(Row::new(format!("silhouette.{name}.negative_space_hw2"), Some(negative)));
        if let Some(d) = distance {
            rows.push(Row::new(format!("silhouette.{name}.hausdorff_to_baseline_hw"), Some(d)));
        }
        ortho = json!({ "inflections": infl, "negative_space_hw2": r4(negative), "hausdorff_to_baseline_hw": distance.map(r4), "outline_hw": outline_hw });
    }
    let v = json!({
        "view": name, "mask_px": size, "px_per_hw": r4(px_per_hw),
        "area_hw2": r4(area / (px_per_hw * px_per_hw)), "convexity": r4(convexity),
        "notches": notches.len(), "notch_radius_hw": if notch_min.is_finite() { json!(r4(notch_min)) } else { json!("none") },
        "concavities": list, "turn_sign_changes": turn_changes,
        "negative_space_with_ears": negative,
        "orthographic": ortho,
    });
    let outline = ViewOutline { view: name.into(), size, outline: o.iter().step_by(2).copied().collect(), hull: hull_pts, notches };
    (v, outline)
}

pub(crate) fn measure(
    ctx: &Ctx,
    cameras: &[(String, Camera)],
    size: u32,
    rows: &mut Vec<Row>,
    baseline: &std::collections::BTreeMap<String, Vec<[f64; 2]>>,
) -> (Value, Vec<ViewOutline>) {
    let mut views = Vec::new();
    let mut outlines = Vec::new();
    for (name, cam) in cameras {
        let (v, o) = one(ctx, name, cam, size, rows, baseline.get(name));
        views.push(v);
        outlines.push(o);
    }
    (
        json!({
            "definition": "per view, on a mask of the head's skin (neck excluded) and eyes: convexity = area / convex hull area; concavities = deepest outline point below each hull edge (depth, hull edge width, nearest landmark), notches those deeper than 0.02 head widths; notch_radius = 0.02 head widths / the largest concave turn between 0.02 head width chords within a quarter of the notch's width of its deepest point (smallest over the view's notches not at a declared crease nor at the skin's cut above the neck; 1.0 when none); inflections = sign changes of the outline's turning at the 0.03 head width scale (turns under 4 degrees ignored); negative_space_with_ears: the deepest concavities with the ears and other head parts added",
            "views": views,
        }),
        outlines,
    )
}
