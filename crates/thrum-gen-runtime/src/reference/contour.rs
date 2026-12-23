//! The reference head's outline as named segments, and the distance from them to a model head's
//! outline in the same image.
//!
//! A segment is either
//!
//! * `silhouette`: the stretch of the figure's outer outline (the boundary pixels of the figure mask,
//!   traced as one closed loop) from the loop pixel nearest `from` to the one nearest `to`, taking the
//!   way round that passes `via` (the shorter way without one); or
//! * `traced`: a hand-placed polyline, for stretches where the face is in front of other form (an ear,
//!   the ruff) so the silhouette is not the face's edge.
//!
//! The model's head outline is the outline of the union of its head surface's triangles projected
//! through the matched camera. Distances are measured from points every [`SAMPLE_STEP`] pixels along a
//! reference segment to the nearest pixel of that outline.

use super::Mask;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thrum_gen_core::{OntogenError, Result, TextureImage};

/// Spacing of the samples along a segment, pixels.
pub const SAMPLE_STEP: f64 = 2.0;

/// The named outline segments of a reference's head (`head_contour` in the annotation file).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeadContour {
    #[serde(default)]
    pub description: String,
    pub segments: Vec<ContourSegment>,
}

/// One named segment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContourSegment {
    pub name: String,
    /// `silhouette` or `traced`.
    pub kind: String,
    /// `silhouette`: where the stretch starts and ends, pixels (snapped to the outline).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<[f64; 2]>,
    /// `silhouette`: a point on the way round that is meant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<[f64; 2]>,
    /// `traced`: the polyline, pixels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub polyline: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

const NEIGHBOURS: [(i64, i64); 8] = [(-1, 0), (-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1)];

/// The outer boundary of the figure as an ordered loop of pixel centres (Moore neighbour tracing from
/// the first pixel in raster order, clockwise). Empty for an empty mask.
pub fn trace_outline(mask: &Mask) -> Vec<[f64; 2]> {
    let Some(start) = (0..mask.height as i64).flat_map(|y| (0..mask.width as i64).map(move |x| (x, y))).find(|&(x, y)| mask.get(x, y)) else {
        return Vec::new();
    };
    let mut out = vec![[start.0 as f64 + 0.5, start.1 as f64 + 0.5]];
    let (mut cur, mut back) = (start, 0usize);
    let mut first: Option<((i64, i64), usize)> = None;
    let limit = (mask.width as usize + mask.height as usize) * 16 + 64;
    for _ in 0..limit {
        let mut found = None;
        for k in 1..=8 {
            let idx = (back + k) % 8;
            let q = (cur.0 + NEIGHBOURS[idx].0, cur.1 + NEIGHBOURS[idx].1);
            if mask.get(q.0, q.1) {
                found = Some((idx, q));
                break;
            }
        }
        let Some((idx, q)) = found else { break };
        let before = (cur.0 + NEIGHBOURS[(idx + 7) % 8].0, cur.1 + NEIGHBOURS[(idx + 7) % 8].1);
        let d = (before.0 - q.0, before.1 - q.1);
        let new_back = NEIGHBOURS.iter().position(|n| *n == d).unwrap_or(0);
        match first {
            None => first = Some((q, new_back)),
            Some(f) if f == (q, new_back) => break,
            _ => {}
        }
        cur = q;
        back = new_back;
        out.push([q.0 as f64 + 0.5, q.1 as f64 + 0.5]);
    }
    if out.len() > 1 && out.first() == out.last() {
        out.pop();
    }
    out
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn nearest_index(points: &[[f64; 2]], p: [f64; 2]) -> usize {
    (0..points.len()).min_by(|&i, &j| dist(points[i], p).total_cmp(&dist(points[j], p))).unwrap_or(0)
}

/// Points spaced `step` apart along a polyline (including its first point).
pub fn resample(poly: &[[f64; 2]], step: f64) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    let mut carry = 0.0;
    for (i, w) in poly.windows(2).enumerate() {
        let l = dist(w[0], w[1]);
        if i == 0 {
            out.push(w[0]);
        }
        let mut s = step - carry;
        while s <= l {
            let t = s / l;
            out.push([w[0][0] + t * (w[1][0] - w[0][0]), w[0][1] + t * (w[1][1] - w[0][1])]);
            s += step;
        }
        carry = l - (s - step);
    }
    if poly.len() == 1 {
        out.push(poly[0]);
    }
    out
}

/// A segment resolved to a polyline in pixels.
#[derive(Clone, Debug)]
pub struct ResolvedSegment {
    pub name: String,
    pub kind: String,
    pub polyline: Vec<[f64; 2]>,
}

impl HeadContour {
    /// Resolves every segment against the traced `outline` (the figure's boundary loop).
    pub fn resolve(&self, outline: &[[f64; 2]]) -> Result<Vec<ResolvedSegment>> {
        let bad = |name: &str, why: &str| OntogenError::new("reference.schema", format!("head_contour segment `{name}`: {why}")).subject(name.to_string());
        self.segments
            .iter()
            .map(|s| {
                let polyline = match s.kind.as_str() {
                    "traced" => {
                        if s.polyline.len() < 2 {
                            return Err(bad(&s.name, "a traced segment needs a polyline of at least two points"));
                        }
                        s.polyline.clone()
                    }
                    "silhouette" => {
                        let (Some(from), Some(to)) = (s.from, s.to) else {
                            return Err(bad(&s.name, "a silhouette segment needs `from` and `to`"));
                        };
                        if outline.len() < 3 {
                            return Err(bad(&s.name, "the figure has no outline"));
                        }
                        let n = outline.len();
                        let (i, j) = (nearest_index(outline, from), nearest_index(outline, to));
                        let forward: Vec<[f64; 2]> = (0..=((j + n - i) % n)).map(|k| outline[(i + k) % n]).collect();
                        let backward: Vec<[f64; 2]> = (0..=((i + n - j) % n)).map(|k| outline[(i + n - k) % n]).collect();
                        let take_forward = match s.via {
                            Some(v) => {
                                let vi = nearest_index(outline, v);
                                (vi + n - i) % n <= (j + n - i) % n
                            }
                            None => forward.len() <= backward.len(),
                        };
                        if take_forward {
                            forward
                        } else {
                            backward
                        }
                    }
                    other => return Err(bad(&s.name, &format!("unknown kind `{other}` (silhouette or traced)"))),
                };
                Ok(ResolvedSegment { name: s.name.clone(), kind: s.kind.clone(), polyline })
            })
            .collect()
    }
}

/// Fills the union of triangles given in pixel coordinates.
pub fn rasterize_triangles(width: u32, height: u32, tris: &[[[f64; 2]; 3]]) -> Mask {
    let mut m = Mask::new(width, height);
    for t in tris {
        let x0 = t.iter().map(|p| p[0]).fold(f64::MAX, f64::min).floor().max(0.0) as i64;
        let x1 = t.iter().map(|p| p[0]).fold(f64::MIN, f64::max).ceil().min(f64::from(width) - 1.0) as i64;
        let y0 = t.iter().map(|p| p[1]).fold(f64::MAX, f64::min).floor().max(0.0) as i64;
        let y1 = t.iter().map(|p| p[1]).fold(f64::MIN, f64::max).ceil().min(f64::from(height) - 1.0) as i64;
        let area = (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[1][1] - t[0][1]) * (t[2][0] - t[0][0]);
        if area.abs() < 1e-12 {
            continue;
        }
        for y in y0..=y1 {
            for x in x0..=x1 {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let e = |a: [f64; 2], b: [f64; 2]| ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])) / area;
                let (w0, w1, w2) = (e(t[1], t[2]), e(t[2], t[0]), e(t[0], t[1]));
                if w0 >= -1e-9 && w1 >= -1e-9 && w2 >= -1e-9 {
                    m.data[(y as u32 * width + x as u32) as usize] = 1;
                }
            }
        }
    }
    m
}

/// The distance of one segment's samples to a model outline.
#[derive(Clone, Debug)]
pub struct SegmentError {
    pub name: String,
    pub kind: String,
    /// Samples of the reference segment with the distance to the model's outline, pixels; positive
    /// when the model extends beyond the reference there (the sample is inside the model's mask).
    pub samples: Vec<([f64; 2], f64, [f64; 2])>,
    pub length_px: f64,
}

impl SegmentError {
    pub fn mean(&self) -> f64 {
        self.samples.iter().map(|s| s.1.abs()).sum::<f64>() / self.samples.len().max(1) as f64
    }
    pub fn max(&self) -> f64 {
        self.samples.iter().map(|s| s.1.abs()).fold(0.0, f64::max)
    }
    pub fn rms(&self) -> f64 {
        (self.samples.iter().map(|s| s.1 * s.1).sum::<f64>() / self.samples.len().max(1) as f64).sqrt()
    }
    pub fn signed_mean(&self) -> f64 {
        self.samples.iter().map(|s| s.1).sum::<f64>() / self.samples.len().max(1) as f64
    }
    pub fn to_json(&self) -> Value {
        let worst = self.samples.iter().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()));
        let r = |v: f64| (v * 100.0).round() / 100.0;
        json!({
            "name": self.name, "kind": self.kind, "samples": self.samples.len(), "length_px": r(self.length_px),
            "mean_px": r(self.mean()), "max_px": r(self.max()), "rms_px": r(self.rms()), "signed_mean_px": r(self.signed_mean()),
            "worst": worst.map(|w| json!({ "reference_px": w.0.map(r), "model_px": w.2.map(r), "distance_px": r(w.1.abs()) })),
        })
    }
}

/// Distances from the samples of every resolved segment to the model's head outline. `model_mask`
/// is the model's projected head surface; its boundary pixels are the outline.
pub fn compare_segments(segments: &[ResolvedSegment], model_mask: &Mask) -> Vec<SegmentError> {
    let outline: Vec<[f64; 2]> = model_mask.outline().into_iter().map(|(x, y)| [f64::from(x) + 0.5, f64::from(y) + 0.5]).collect();
    segments
        .iter()
        .map(|s| {
            let pts = resample(&s.polyline, SAMPLE_STEP);
            let length_px = s.polyline.windows(2).map(|w| dist(w[0], w[1])).sum();
            let samples = pts
                .into_iter()
                .map(|p| {
                    let (best, d) = outline.iter().map(|q| (*q, dist(p, *q))).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or(([f64::NAN; 2], f64::INFINITY));
                    let inside = model_mask.get(p[0].floor() as i64, p[1].floor() as i64);
                    (p, if inside { d } else { -d }, best)
                })
                .collect();
            SegmentError { name: s.name.clone(), kind: s.kind.clone(), samples, length_px }
        })
        .collect()
}

/// Green at no error to red at `scale` pixels.
pub fn error_color(err: f64, scale: f64) -> [u8; 4] {
    let t = (err / scale).clamp(0.0, 1.0);
    if t < 0.5 {
        let u = t * 2.0;
        [(60.0 + 195.0 * u) as u8, (230.0 - 10.0 * u) as u8, (90.0 - 50.0 * u) as u8, 255]
    } else {
        let u = (t - 0.5) * 2.0;
        [255, (220.0 - 160.0 * u) as u8, (40.0 + 10.0 * u) as u8, 255]
    }
}

/// The reference image with the model's head outline (cyan) and every reference segment drawn in
/// the colour of its error, a legend and the per-segment numbers.
pub fn draw_comparison(base: &TextureImage, model_mask: &Mask, errors: &[SegmentError], scale: f64) -> TextureImage {
    use crate::image::{draw_line, draw_text, fill_disc, fill_rect, text_width};
    let mut img = base.clone();
    for px in img.rgba.chunks_exact_mut(4) {
        for c in &mut px[..3] {
            *c = (u32::from(*c) * 3 / 5) as u8;
        }
    }
    for (x, y) in model_mask.outline() {
        fill_disc(&mut img, i64::from(x), i64::from(y), 1, [40, 220, 255, 255]);
    }
    for e in errors {
        for s in &e.samples {
            fill_disc(&mut img, s.0[0].round() as i64, s.0[1].round() as i64, 3, error_color(s.1.abs(), scale));
        }
        if let Some(w) = e.samples.iter().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())) {
            if w.2[0].is_finite() {
                draw_line(&mut img, w.0[0].round() as i64, w.0[1].round() as i64, w.2[0].round() as i64, w.2[1].round() as i64, [255, 255, 255, 255]);
            }
        }
        if let Some(mid) = e.samples.get(e.samples.len() / 2) {
            let text = format!("{} {:.0}/{:.0}", e.name, e.mean(), e.max());
            let (x, y) = (mid.0[0].round() as i64 + 8, mid.0[1].round() as i64 - 4);
            fill_rect(&mut img, x - 2, y - 2, x + i64::from(text_width(&text, 2)) + 2, y + 16, [0, 0, 0, 160]);
            draw_text(&mut img, x, y, &text, 2, [255, 255, 255, 255]);
        }
    }
    let legend = format!("model head outline cyan; reference segments green to red: error 0 to {scale:.0} px; label: name mean/max px");
    fill_rect(&mut img, 0, 0, i64::from(text_width(&legend, 2)) + 16, 26, [0, 0, 0, 190]);
    draw_text(&mut img, 8, 6, &legend, 2, [255, 255, 255, 255]);
    img
}
