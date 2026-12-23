//! Comparisons between a reference and a model render: silhouettes, proportions, annotated
//! regions, landmarks and colour.

use image::{Rgba, RgbaImage};
use serde::Serialize;
use thrum_core::camera::Camera;
use thrum_core::Vec3;

use crate::mask::Mask;
use crate::set::{AnnotationKind, ReferenceView};
use crate::ReferenceError;

/// How a silhouette disagrees with its reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mismatch {
    Aligned,
    CameraMisalignment,
    GeometryMismatch,
    Both,
}

/// Silhouette comparison. Boxes and centres are in continuous pixel coordinates.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SilhouetteMetrics {
    pub iou: f32,
    pub reference_area: u32,
    pub model_area: u32,
    /// Model area divided by reference area (the denominator is clamped to 1 pixel).
    pub area_ratio: f32,
    pub reference_bbox: Option<[u32; 4]>,
    pub model_bbox: Option<[u32; 4]>,
    /// Model bbox centre minus reference bbox centre, in pixels. `[0, 0]` if either is empty.
    pub bbox_center_offset: [f32; 2],
    /// Model bbox size divided by reference bbox size per axis. `[1, 1]` if either is empty.
    pub bbox_scale: [f32; 2],
    /// Width / height of each bbox. `0` when that mask is empty.
    pub aspect_reference: f32,
    pub aspect_model: f32,
    /// Symmetric boundary distance: the mean of both directed means, and the larger of both
    /// directed maxima (the Hausdorff distance). When exactly one mask has no boundary the
    /// distances are the image diagonal; when neither has one they are 0.
    pub boundary_mean: f32,
    pub boundary_max: f32,
    /// IoU after translating and uniformly scaling the model so its bbox centre and height
    /// match the reference. Equals `iou` when either mask is empty.
    pub aligned_iou: f32,
    pub diagnosis: Mismatch,
}

/// Compares a model silhouette with a reference silhouette of the same size.
///
/// Diagnosis rule: `Aligned` if `iou >= 0.9`. Otherwise `CameraMisalignment` if
/// `aligned_iou >= 0.9`: the shapes agree once a similarity transform is removed, so the camera
/// or registration is off rather than the geometry. Otherwise `GeometryMismatch` if
/// `aligned_iou - iou < 0.05`: alignment does not help. Otherwise `Both`.
///
/// This separation is a heuristic. A single view cannot tell a camera dolly from a uniform scale
/// of the model, so `CameraMisalignment` means "explained by a similarity transform", not proof
/// that the camera is wrong.
pub fn silhouette_metrics(reference: &Mask, model: &Mask) -> Result<SilhouetteMetrics, ReferenceError> {
    let (w, h) = (reference.width, reference.height);
    if (model.width, model.height) != (w, h) {
        return Err(ReferenceError::SizeMismatch { expected: (w, h), found: (model.width, model.height) });
    }
    let (inter, union, reference_area, model_area) = overlap_counts(reference, model);
    let iou = ratio_or_one(inter, union);

    let reference_bbox = reference.bbox();
    let model_bbox = model.bbox();
    let (bbox_center_offset, bbox_scale, aligned_iou) = match (reference_bbox, model_bbox) {
        (Some(r), Some(m)) => {
            let (rc, rs) = box_center_size(r);
            let (mc, ms) = box_center_size(m);
            let aligned = aligned_model(model, mc, rc, rs[1] / ms[1], w, h);
            let (ai, au, _, _) = overlap_counts(reference, &aligned);
            ([mc[0] - rc[0], mc[1] - rc[1]], [ms[0] / rs[0], ms[1] / rs[1]], ratio_or_one(ai, au))
        }
        _ => ([0.0, 0.0], [1.0, 1.0], iou),
    };

    let diagonal = ((w as f32).powi(2) + (h as f32).powi(2)).sqrt();
    let reference_boundary = reference.boundary();
    let model_boundary = model.boundary();
    let (boundary_mean, boundary_max) = match (reference_boundary.is_empty(), model_boundary.is_empty()) {
        (true, true) => (0.0, 0.0),
        (true, false) | (false, true) => (diagonal, diagonal),
        (false, false) => {
            let reference_field = reference.distance_field();
            let model_field = model.distance_field();
            let (m_mean, m_max) = directed_distance(&model_boundary, &reference_field, w);
            let (r_mean, r_max) = directed_distance(&reference_boundary, &model_field, w);
            ((m_mean + r_mean) * 0.5, m_max.max(r_max))
        }
    };

    let diagnosis = if iou >= 0.9 {
        Mismatch::Aligned
    } else if aligned_iou >= 0.9 {
        Mismatch::CameraMisalignment
    } else if aligned_iou - iou < 0.05 {
        Mismatch::GeometryMismatch
    } else {
        Mismatch::Both
    };

    Ok(SilhouetteMetrics {
        iou,
        reference_area,
        model_area,
        area_ratio: model_area as f32 / reference_area.max(1) as f32,
        reference_bbox,
        model_bbox,
        bbox_center_offset,
        bbox_scale,
        aspect_reference: aspect(reference_bbox),
        aspect_model: aspect(model_bbox),
        boundary_mean,
        boundary_max,
        aligned_iou,
        diagnosis,
    })
}

/// Signed (model - reference) normalized profiles.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProfileDiff {
    /// Per horizontal band: mean foreground width of the band, divided by the mask's bbox height.
    pub rows: Vec<f32>,
    /// Per vertical band: mean foreground height of the band, divided by the mask's bbox width.
    pub cols: Vec<f32>,
}

/// Slices each mask into `bands` bands across its own bbox and compares the normalized widths
/// (rows) and heights (cols). Positive values mean the model has more material there.
pub fn proportion_diff(reference: &Mask, model: &Mask, bands: usize) -> ProfileDiff {
    let rows_of = |m: &Mask| {
        let span = m.bbox().map(|b| (b[1], b[3]));
        band_profile(&row_counts(m), span, bands)
    };
    let cols_of = |m: &Mask| {
        let span = m.bbox().map(|b| (b[0], b[2]));
        band_profile(&col_counts(m), span, bands)
    };
    ProfileDiff { rows: difference(rows_of(model), rows_of(reference)), cols: difference(cols_of(model), cols_of(reference)) }
}

/// One cell of a region grid. `rect` is `[x0, y0, x1, y1]` with exclusive ends.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RegionCell {
    pub col: u32,
    pub row: u32,
    pub rect: [u32; 4],
    pub reference_cover: f32,
    pub model_cover: f32,
    /// `model_cover - reference_cover`.
    pub diff: f32,
}

/// Coverage per cell of a `cols` x `rows` grid laid over the union of both bboxes, row-major.
pub fn region_grid(reference: &Mask, model: &Mask, cols: u32, rows: u32) -> Vec<RegionCell> {
    let Some([x0, y0, x1, y1]) = union_bbox(reference.bbox(), model.bbox()) else {
        return Vec::new();
    };
    let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut cells = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            let rect = [cell_edge(x0, w, col, cols), cell_edge(y0, h, row, rows), cell_edge(x0, w, col + 1, cols), cell_edge(y0, h, row + 1, rows)];
            let reference_cover = rect_cover(reference, rect);
            let model_cover = rect_cover(model, rect);
            cells.push(RegionCell { col, row, rect, reference_cover, model_cover, diff: model_cover - reference_cover });
        }
    }
    cells
}

/// Coverage of one `Region` annotation polygon.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RegionReport {
    pub id: String,
    pub label: String,
    pub reference_cover: f32,
    pub model_cover: f32,
    /// `model_cover - reference_cover`.
    pub diff: f32,
}

/// Coverage of each `Region` annotation polygon by the reference and the model.
pub fn annotated_regions(view: &ReferenceView, reference: &Mask, model: &Mask) -> Vec<RegionReport> {
    view.annotations
        .iter()
        .filter_map(|a| match &a.kind {
            AnnotationKind::Region { points, .. } => {
                let polygon = Mask::from_polygon(reference.width, reference.height, points);
                let reference_cover = mask_cover(reference, &polygon);
                let model_cover = mask_cover(model, &polygon);
                Some(RegionReport { id: a.id.clone(), label: a.label.clone(), reference_cover, model_cover, diff: model_cover - reference_cover })
            }
            _ => None,
        })
        .collect()
}

/// A landmark's reference position against its projected 3D target.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LandmarkError {
    pub id: String,
    pub label: String,
    pub target: String,
    pub reference_px: [f32; 2],
    /// `None` when the target is unresolved or behind the camera.
    pub projected_px: Option<[f32; 2]>,
    pub error_px: Option<f32>,
}

/// For each `Landmark` that names a target, projects the resolved 3D point with `camera` at the
/// view's size and measures the pixel distance to the landmark. Unresolved targets are reported
/// with `None` fields.
pub fn landmark_errors(view: &ReferenceView, camera: &Camera, resolve: &dyn Fn(&str) -> Option<Vec3>) -> Vec<LandmarkError> {
    let (w, h) = (view.width as f32, view.height as f32);
    view.annotations
        .iter()
        .filter_map(|a| match &a.kind {
            AnnotationKind::Landmark { pos, target: Some(target) } => {
                let projected_px = resolve(target).and_then(|p| camera.project(p, w, h)).map(|v| [v.x, v.y]);
                let error_px = projected_px.map(|q| ((q[0] - pos[0]).powi(2) + (q[1] - pos[1]).powi(2)).sqrt());
                Some(LandmarkError { id: a.id.clone(), label: a.label.clone(), target: target.clone(), reference_px: *pos, projected_px, error_px })
            }
            _ => None,
        })
        .collect()
}

/// Mean of the defined pixel errors, or `None` when there are none.
pub fn mean_landmark_error(errors: &[LandmarkError]) -> Option<f32> {
    let values: Vec<f32> = errors.iter().filter_map(|e| e.error_px).collect();
    if values.is_empty() {
        None
    } else {
        Some(values.iter().sum::<f32>() / values.len() as f32)
    }
}

/// Mean colour of one region of the intersection of both masks.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ColorDiff {
    /// `"overall"`, or the id of a `Region` annotation.
    pub region: String,
    pub reference_rgb: [f32; 3],
    pub model_rgb: [f32; 3],
    /// CIE76 distance between the two mean colours in CIELAB.
    pub delta_e: f32,
    pub pixels: u32,
}

/// Compares mean colours over the pixels that both masks cover. Returns one `"overall"` entry
/// followed by one entry per `Region` annotation (restricted to its polygon). Means are sRGB in
/// 0..1. Entries with no pixels report zero colours and `delta_e` 0.
pub fn color_compare(view: &ReferenceView, reference_img: &RgbaImage, model_img: &RgbaImage, reference: &Mask, model: &Mask) -> Vec<ColorDiff> {
    let everywhere = |_: u32, _: u32| true;
    let mut out = vec![color_region("overall", reference_img, model_img, reference, model, &everywhere)];
    for a in &view.annotations {
        if let AnnotationKind::Region { points, .. } = &a.kind {
            let polygon = Mask::from_polygon(reference.width, reference.height, points);
            out.push(color_region(&a.id, reference_img, model_img, reference, model, &|x, y| polygon.get(x, y)));
        }
    }
    out
}

/// Mean IoU-style counts over two equal-sized masks: (intersection, union, area a, area b).
fn overlap_counts(a: &Mask, b: &Mask) -> (u32, u32, u32, u32) {
    let (mut inter, mut union, mut area_a, mut area_b) = (0u32, 0u32, 0u32, 0u32);
    for y in 0..a.height {
        for x in 0..a.width {
            let (pa, pb) = (a.get(x, y), b.get(x, y));
            inter += u32::from(pa && pb);
            union += u32::from(pa || pb);
            area_a += u32::from(pa);
            area_b += u32::from(pb);
        }
    }
    (inter, union, area_a, area_b)
}

fn ratio_or_one(num: u32, den: u32) -> f32 {
    if den == 0 {
        1.0
    } else {
        num as f32 / den as f32
    }
}

/// Bbox centre and size in continuous coordinates, from an inclusive pixel bbox.
fn box_center_size(b: [u32; 4]) -> ([f32; 2], [f32; 2]) {
    let center = [(b[0] + b[2] + 1) as f32 * 0.5, (b[1] + b[3] + 1) as f32 * 0.5];
    let size = [(b[2] - b[0] + 1) as f32, (b[3] - b[1] + 1) as f32];
    (center, size)
}

fn aspect(b: Option<[u32; 4]>) -> f32 {
    b.map_or(0.0, |b| {
        let (_, size) = box_center_size(b);
        size[0] / size[1]
    })
}

/// Resamples `model` under the similarity transform that maps `model_center` to `ref_center`
/// and scales by `scale`, onto a `w` x `h` grid (nearest neighbour, inverse mapping).
fn aligned_model(model: &Mask, model_center: [f32; 2], ref_center: [f32; 2], scale: f32, w: u32, h: u32) -> Mask {
    let mut out = Mask::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let qx = x as f32 + 0.5 - ref_center[0];
            let qy = y as f32 + 0.5 - ref_center[1];
            let px = model_center[0] + qx / scale;
            let py = model_center[1] + qy / scale;
            if px < 0.0 || py < 0.0 {
                continue;
            }
            out.set(x, y, model.get(px as u32, py as u32));
        }
    }
    out
}

/// Mean and max of the distance field sampled at `points` (a row-major grid of width `w`).
fn directed_distance(points: &[[u32; 2]], field: &[f32], w: u32) -> (f32, f32) {
    let mut sum = 0.0f64;
    let mut max = 0.0f32;
    for [x, y] in points {
        let d = field.get(*y as usize * w as usize + *x as usize).copied().unwrap_or(0.0);
        sum += d as f64;
        max = max.max(d);
    }
    if points.is_empty() {
        (0.0, 0.0)
    } else {
        ((sum / points.len() as f64) as f32, max)
    }
}

/// Foreground pixels per row, indexed by y.
fn row_counts(m: &Mask) -> Vec<u32> {
    let mut counts = vec![0u32; m.height as usize];
    for (_, y) in m.foreground() {
        counts[y as usize] += 1;
    }
    counts
}

/// Foreground pixels per column, indexed by x.
fn col_counts(m: &Mask) -> Vec<u32> {
    let mut counts = vec![0u32; m.width as usize];
    for (x, _) in m.foreground() {
        counts[x as usize] += 1;
    }
    counts
}

/// Splits the inclusive span `[lo, hi]` into `bands` bands. Each band value is its mean count
/// divided by the span length. Empty spans give zeros.
fn band_profile(counts: &[u32], span: Option<(u32, u32)>, bands: usize) -> Vec<f32> {
    let Some((lo, hi)) = span else {
        return vec![0.0; bands];
    };
    let len = (hi - lo + 1) as u64;
    let n = bands as u64;
    (0..n)
        .map(|b| {
            let start = lo as u64 + b * len / n;
            let end = lo as u64 + (b + 1) * len / n;
            if end <= start {
                return 0.0;
            }
            let total: u64 = (start..end).map(|i| counts.get(i as usize).copied().unwrap_or(0) as u64).sum();
            total as f32 / (end - start) as f32 / len as f32
        })
        .collect()
}

fn difference(model: Vec<f32>, reference: Vec<f32>) -> Vec<f32> {
    model.iter().zip(&reference).map(|(m, r)| m - r).collect()
}

fn union_bbox(a: Option<[u32; 4]>, b: Option<[u32; 4]>) -> Option<[u32; 4]> {
    match (a, b) {
        (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]),
        (x, None) => x,
        (None, y) => y,
    }
}

/// The `index`-th edge of `len` pixels starting at `lo`, split into `n` cells.
fn cell_edge(lo: u32, len: u32, index: u32, n: u32) -> u32 {
    lo + ((index as u64 * len as u64) / n.max(1) as u64) as u32
}

/// Fraction of the exclusive-end rect `[x0, y0, x1, y1]` that is foreground.
fn rect_cover(m: &Mask, rect: [u32; 4]) -> f32 {
    let [x0, y0, x1, y1] = rect;
    let area = (x1.saturating_sub(x0)) as u64 * (y1.saturating_sub(y0)) as u64;
    if area == 0 {
        return 0.0;
    }
    let mut count = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            count += u64::from(m.get(x, y));
        }
    }
    count as f32 / area as f32
}

/// Fraction of `region` pixels that are foreground in `m`.
fn mask_cover(m: &Mask, region: &Mask) -> f32 {
    let (mut inside, mut total) = (0u32, 0u32);
    for y in 0..region.height {
        for x in 0..region.width {
            if region.get(x, y) {
                total += 1;
                inside += u32::from(m.get(x, y));
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        inside as f32 / total as f32
    }
}

fn color_region(name: &str, reference_img: &RgbaImage, model_img: &RgbaImage, reference: &Mask, model: &Mask, inside: &dyn Fn(u32, u32) -> bool) -> ColorDiff {
    let mut sum_r = [0f64; 3];
    let mut sum_m = [0f64; 3];
    let mut n = 0u32;
    for y in 0..reference.height {
        for x in 0..reference.width {
            if !(reference.get(x, y) && model.get(x, y) && inside(x, y)) {
                continue;
            }
            let (Some(a), Some(b)) = (reference_img.get_pixel_checked(x, y), model_img.get_pixel_checked(x, y)) else {
                continue;
            };
            accumulate_rgb(&mut sum_r, a);
            accumulate_rgb(&mut sum_m, b);
            n += 1;
        }
    }
    let reference_rgb = mean3(sum_r, n);
    let model_rgb = mean3(sum_m, n);
    let (lr, lm) = (srgb_to_lab(reference_rgb), srgb_to_lab(model_rgb));
    let delta_e = (0..3).map(|i| (lr[i] - lm[i]).powi(2)).sum::<f32>().sqrt();
    ColorDiff { region: name.to_string(), reference_rgb, model_rgb, delta_e, pixels: n }
}

fn accumulate_rgb(sum: &mut [f64; 3], px: &Rgba<u8>) {
    for (s, v) in sum.iter_mut().zip(px.0.iter()) {
        *s += *v as f64 / 255.0;
    }
}

fn mean3(sum: [f64; 3], n: u32) -> [f32; 3] {
    if n == 0 {
        [0.0; 3]
    } else {
        sum.map(|s| (s / n as f64) as f32)
    }
}

/// sRGB (0..1) to CIELAB under D65.
fn srgb_to_lab(rgb: [f32; 3]) -> [f32; 3] {
    let lin = rgb.map(|c| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
    let x = (0.412_456_4 * lin[0] + 0.357_576_1 * lin[1] + 0.180_437_5 * lin[2]) / 0.950_47;
    let y = 0.212_672_9 * lin[0] + 0.715_152_2 * lin[1] + 0.072_175_0 * lin[2];
    let z = (0.019_333_9 * lin[0] + 0.119_192 * lin[1] + 0.950_304_1 * lin[2]) / 1.088_83;
    let delta = 6.0f32 / 29.0;
    let f = |t: f32| {
        if t > delta * delta * delta {
            t.cbrt()
        } else {
            t / (3.0 * delta * delta) + 4.0 / 29.0
        }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::mask::rect_mask;
    use crate::set::{sample_view, Annotation, MaskSource};

    fn disc(w: u32, h: u32, cx: f32, cy: f32, r: f32) -> Mask {
        let mut m = Mask::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                if dx * dx + dy * dy <= r * r {
                    m.set(x, y, true);
                }
            }
        }
        m
    }

    fn ellipse(w: u32, h: u32, cx: f32, cy: f32, a: f32, b: f32) -> Mask {
        let mut m = Mask::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = ((x as f32 + 0.5 - cx) / a, (y as f32 + 0.5 - cy) / b);
                if dx * dx + dy * dy <= 1.0 {
                    m.set(x, y, true);
                }
            }
        }
        m
    }

    #[test]
    fn iou_of_identical_and_disjoint_masks() {
        let a = rect_mask(20, 20, 2, 2, 10, 10);
        let b = rect_mask(20, 20, 12, 12, 18, 18);
        assert_eq!(silhouette_metrics(&a, &a).expect("same size").iou, 1.0);
        assert_eq!(silhouette_metrics(&a, &b).expect("same size").iou, 0.0);
    }

    #[test]
    fn identical_masks_are_aligned() {
        let a = disc(100, 100, 50.0, 50.0, 30.0);
        assert_eq!(silhouette_metrics(&a, &a).expect("same size").diagnosis, Mismatch::Aligned);
    }

    #[test]
    fn translated_circle_is_camera_misalignment() {
        let reference = disc(120, 120, 50.0, 50.0, 30.0);
        let model = disc(120, 120, 70.0, 50.0, 30.0);
        let m = silhouette_metrics(&reference, &model).expect("same size");
        assert!(m.aligned_iou > 0.95, "aligned {}", m.aligned_iou);
        assert_eq!(m.diagnosis, Mismatch::CameraMisalignment);
    }

    #[test]
    fn circle_against_tall_ellipse_is_geometry() {
        let reference = disc(100, 100, 50.0, 50.0, 30.0);
        let model = ellipse(100, 100, 50.0, 50.0, 20.0, 40.0);
        let m = silhouette_metrics(&reference, &model).expect("same size");
        assert_ne!(m.diagnosis, Mismatch::Aligned);
        assert_ne!(m.diagnosis, Mismatch::CameraMisalignment);
    }

    #[test]
    fn size_mismatch_is_an_error() {
        let a = Mask::new(4, 4);
        let b = Mask::new(5, 4);
        assert!(matches!(silhouette_metrics(&a, &b), Err(ReferenceError::SizeMismatch { .. })));
    }

    #[test]
    fn proportion_diff_is_positive_where_model_is_wider() {
        // Both 40 rows tall. The model is 30 px wide in the upper half and 20 px wide below.
        let reference = rect_mask(40, 60, 10, 10, 30, 50);
        let mut model = rect_mask(40, 60, 5, 10, 35, 30);
        for (x, y) in rect_mask(40, 60, 10, 30, 30, 50).foreground() {
            model.set(x, y, true);
        }
        let diff = proportion_diff(&reference, &model, 4);
        assert!(diff.rows[0] > 0.1, "upper {:?}", diff.rows);
        assert!(diff.rows[1] > 0.1, "upper {:?}", diff.rows);
        assert!(diff.rows[2].abs() < 1e-4, "lower {:?}", diff.rows);
        assert!(diff.rows[3].abs() < 1e-4, "lower {:?}", diff.rows);
    }

    #[test]
    fn landmark_errors_measure_projection_distance() {
        let camera = Camera::default();
        let (w, h) = (200u32, 150u32);
        let world = Vec3::new(0.0, 0.2, 0.0);
        let p = camera.project(world, w as f32, h as f32).expect("in front of camera");
        let mut view = sample_view(
            "front",
            MaskSource::Alpha { threshold: 0 },
            vec![
                Annotation { id: "on".into(), label: "on".into(), kind: AnnotationKind::Landmark { pos: [p.x, p.y], target: Some("nose".into()) } },
                Annotation { id: "off".into(), label: "off".into(), kind: AnnotationKind::Landmark { pos: [p.x + 10.0, p.y], target: Some("nose".into()) } },
                Annotation { id: "lost".into(), label: "lost".into(), kind: AnnotationKind::Landmark { pos: [p.x, p.y], target: Some("tail".into()) } },
            ],
        );
        view.width = w;
        view.height = h;
        let resolve = |name: &str| (name == "nose").then_some(world);
        let errors = landmark_errors(&view, &camera, &resolve);
        assert_eq!(errors.len(), 3);
        assert!(errors[0].error_px.expect("resolved") < 0.01);
        assert!((errors[1].error_px.expect("resolved") - 10.0).abs() < 1e-3);
        assert!(errors[2].error_px.is_none());
        let mean = mean_landmark_error(&errors).expect("two defined");
        assert!((mean - 5.0).abs() < 1e-3);
    }

    #[test]
    fn color_compare_reports_overall_and_region_entries() {
        let view = sample_view(
            "side",
            MaskSource::Alpha { threshold: 0 },
            vec![Annotation {
                id: "patch".into(),
                label: "patch".into(),
                kind: AnnotationKind::Region { points: vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]], note: "colour".into(), part: None },
            }],
        );
        let red = RgbaImage::from_pixel(4, 4, Rgba([255, 0, 0, 255]));
        let blue = RgbaImage::from_pixel(4, 4, Rgba([0, 0, 255, 255]));
        let full = Mask { width: 4, height: 4, data: vec![true; 16] };

        let different = color_compare(&view, &red, &blue, &full, &full);
        assert_eq!(different.len(), 2);
        assert_eq!(different[0].region, "overall");
        assert_eq!(different[0].pixels, 16);
        assert!(different[0].delta_e > 0.0);
        assert_eq!(different[1].region, "patch");
        assert_eq!(different[1].pixels, 4);

        let same = color_compare(&view, &red, &red, &full, &full);
        assert_eq!(same[0].delta_e, 0.0);
    }

    fn rect_strategy() -> impl Strategy<Value = [u32; 4]> {
        (0u32..20, 0u32..20, 1u32..12, 1u32..12).prop_map(|(x, y, w, h)| [x, y, x + w, y + h])
    }

    proptest! {
        #[test]
        fn iou_is_bounded_and_symmetric(a in rect_strategy(), b in rect_strategy()) {
            let ma = rect_mask(32, 32, a[0], a[1], a[2], a[3]);
            let mb = rect_mask(32, 32, b[0], b[1], b[2], b[3]);
            let ab = silhouette_metrics(&ma, &mb).expect("same size");
            let ba = silhouette_metrics(&mb, &ma).expect("same size");
            prop_assert!((0.0..=1.0).contains(&ab.iou));
            prop_assert_eq!(ab.iou, ba.iou);
        }
    }
}
