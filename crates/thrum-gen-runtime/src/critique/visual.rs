//! Render-based measurements (docs/design-ir.md, sections 6 and 10): silhouette and semantic
//! passes from fixed views, and what they say about how the creature reads.
//!
//! The renders use the framing of the `capture` command (`body_view_frame`): the same views, the
//! same camera derived from the creature's bounds. [`measure_view`] is pure over two images, so it
//! is tested on synthetic pictures; [`render_views`] is the only part that needs the GPU.
//!
//! Per view it measures
//!
//! * **silhouette area** and its bounding box, the **convex-hull ratio** (silhouette area over the
//!   area of its convex hull; 1 is convex, small is spiky or concave), and the **lobes** found by
//!   `silhouette::analyse`;
//! * **negative-space holes**: the connected regions of background inside the silhouette's convex
//!   hull (between the legs, under the belly, the neck gap, a tail arc), each with its area as a
//!   fraction of the silhouette's bounding box and its centre in bounding-box coordinates
//!   (`0..1`, y down). Regions smaller than [`MIN_HOLE_FRACTION`] of the box are ignored;
//! * **per-part visibility** from the semantic pass: the pixels of the silhouette whose semantic
//!   colour is the part's colour, as a share of the silhouette, and how many of them lie on the
//!   silhouette boundary (a pixel with a 4-neighbour outside the silhouette): the part's share of
//!   the outline, that is whether the feature reads.

use crate::commands::capture_cmds::{body_view_frame, camera};
use crate::session::{RenderOptions, SceneItem, Session};
use crate::silhouette::{analyse, Mask, SilhouetteStats};
use crate::synth::SynthOptions;
use serde::Serialize;
use std::collections::BTreeMap;
use thrum_gen_core::{AnimationRequest, CreatureDocument, OntogenError, Result, TextureImage};
use thrum_gen_render::{part_color, Background, LightingPreset, RenderPassKind};

/// Holes smaller than this share of the silhouette's bounding box are noise.
pub const MIN_HOLE_FRACTION: f32 = 0.001;
/// Default views of a critique, from the capture command's body views.
pub const DEFAULT_VIEWS: [&str; 3] = ["front", "left", "top"];
/// Default render size of the critique views.
pub const DEFAULT_SIZE: (u32, u32) = (480, 400);

/// A region of background enclosed by the silhouette's convex hull.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hole {
    pub area_px: u32,
    /// Area over the silhouette's bounding-box area.
    pub fraction: f32,
    /// Centre in bounding-box coordinates, `0..1`, y down.
    pub centre: [f32; 2],
}

/// How much of the silhouette one part of the semantic pass covers.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PartVisibility {
    pub part: String,
    pub pixels: u32,
    /// Pixels over the silhouette's area.
    pub share: f32,
    /// Pixels on the silhouette boundary.
    pub boundary_pixels: u32,
    /// Boundary pixels over all boundary pixels of the silhouette.
    pub boundary_share: f32,
    /// Centre of the part's pixels in bounding-box coordinates, `0..1`, y down.
    pub centre: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ViewMeasure {
    pub view: String,
    pub width: u32,
    pub height: u32,
    pub area_px: u32,
    /// `[x0, y0, x1, y1]`, inclusive.
    pub bbox: [u32; 4],
    pub bbox_area_px: u32,
    pub hull_area_px: u32,
    /// Silhouette area over hull area.
    pub hull_ratio: f32,
    pub boundary_px: u32,
    pub stats: SilhouetteStats,
    /// Largest first.
    pub holes: Vec<Hole>,
    /// Parts with at least one pixel, in part-table order.
    pub parts: Vec<PartVisibility>,
}

impl ViewMeasure {
    /// Visible share and boundary share of the parts `select` accepts, summed.
    pub fn visibility(&self, select: impl Fn(&str) -> bool) -> (f32, f32) {
        self.parts.iter().filter(|p| select(&p.part)).fold((0.0, 0.0), |(s, b), p| (s + p.share, b + p.boundary_share))
    }
}

fn hull(mut pts: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut out: Vec<(f64, f64)> = Vec::new();
    for pass in 0..2 {
        let start = out.len();
        let iter: Box<dyn Iterator<Item = &(f64, f64)>> = if pass == 0 { Box::new(pts.iter()) } else { Box::new(pts.iter().rev()) };
        for &p in iter {
            while out.len() >= start + 2 && cross(out[out.len() - 2], out[out.len() - 1], p) <= 0.0 {
                out.pop();
            }
            out.push(p);
        }
        out.pop();
    }
    out
}

/// The pixels whose centre lies inside the convex polygon.
fn fill_polygon(poly: &[(f64, f64)], w: usize, h: usize) -> Vec<bool> {
    let mut out = vec![false; w * h];
    if poly.len() < 3 {
        return out;
    }
    for y in 0..h {
        let yc = y as f64 + 0.5;
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for i in 0..poly.len() {
            let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
            if (p.1 <= yc && yc < q.1) || (q.1 <= yc && yc < p.1) {
                let x = p.0 + (yc - p.1) * (q.0 - p.0) / (q.1 - p.1);
                lo = lo.min(x);
                hi = hi.max(x);
            }
        }
        if lo <= hi {
            for x in 0..w {
                let xc = x as f64 + 0.5;
                if xc >= lo && xc <= hi {
                    out[y * w + x] = true;
                }
            }
        }
    }
    out
}

/// Measure one view from its silhouette pass (creature dark on light) and its semantic pass.
/// `None` when the silhouette shows no creature.
#[allow(clippy::needless_range_loop)]
pub fn measure_view(view: &str, silhouette: &TextureImage, semantic: &TextureImage, part_ids: &[String]) -> Option<ViewMeasure> {
    let mask = Mask::from_silhouette(silhouette);
    let stats = analyse(&mask)?;
    let (w, h) = (mask.width, mask.height);
    let [x0, y0, x1, y1] = stats.bbox;
    let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
    let bbox_area = bw * bh;

    let at = |x: i64, y: i64| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && mask.bits[y as usize * w + x as usize];
    let mut boundary = vec![false; w * h];
    let mut corners: Vec<(f64, f64)> = Vec::new();
    let mut boundary_px = 0u32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let (xi, yi) = (x as i64, y as i64);
            if mask.bits[y * w + x] && !(at(xi - 1, yi) && at(xi + 1, yi) && at(xi, yi - 1) && at(xi, yi + 1)) {
                boundary[y * w + x] = true;
                boundary_px += 1;
                let (fx, fy) = (x as f64, y as f64);
                corners.extend([(fx, fy), (fx + 1.0, fy), (fx, fy + 1.0), (fx + 1.0, fy + 1.0)]);
            }
        }
    }
    let in_hull = fill_polygon(&hull(corners), w, h);
    let hull_area_px = in_hull.iter().filter(|b| **b).count().max(stats.area_px);
    let hull_ratio = (stats.area_px as f32 / hull_area_px as f32).min(1.0);

    // Background regions inside the hull.
    let open: Vec<bool> = (0..w * h).map(|i| in_hull[i] && !mask.bits[i]).collect();
    let mut seen = vec![false; w * h];
    let mut holes = Vec::new();
    for start in 0..w * h {
        if !open[start] || seen[start] {
            continue;
        }
        let mut stack = vec![start];
        seen[start] = true;
        let (mut n, mut sx, mut sy) = (0u32, 0.0f64, 0.0f64);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            n += 1;
            sx += x as f64 + 0.5;
            sy += y as f64 + 0.5;
            let mut visit = |j: usize| {
                if open[j] && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < w {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - w);
            }
            if y + 1 < h {
                visit(i + w);
            }
        }
        let fraction = n as f32 / bbox_area;
        if fraction >= MIN_HOLE_FRACTION {
            holes.push(Hole { area_px: n, fraction, centre: [((sx / f64::from(n)) as f32 - x0 as f32) / bw, ((sy / f64::from(n)) as f32 - y0 as f32) / bh] });
        }
    }
    holes.sort_by(|a, b| b.area_px.cmp(&a.area_px).then(a.centre[0].total_cmp(&b.centre[0])));

    // Per-part visibility from the semantic pass.
    let mut parts = Vec::new();
    if semantic.width as usize == w && semantic.height as usize == h {
        let mut colour: BTreeMap<[u8; 3], usize> = BTreeMap::new();
        for (i, id) in part_ids.iter().enumerate() {
            colour.entry(part_color(id)).or_insert(i);
        }
        let mut pixels = vec![0u32; part_ids.len()];
        let mut edge = vec![0u32; part_ids.len()];
        let mut sum = vec![(0.0f64, 0.0f64); part_ids.len()];
        for i in 0..w * h {
            if !mask.bits[i] {
                continue;
            }
            let p = &semantic.rgba[i * 4..i * 4 + 3];
            if let Some(&part) = colour.get(&[p[0], p[1], p[2]]) {
                pixels[part] += 1;
                sum[part].0 += (i % w) as f64 + 0.5;
                sum[part].1 += (i / w) as f64 + 0.5;
                if boundary[i] {
                    edge[part] += 1;
                }
            }
        }
        for (i, id) in part_ids.iter().enumerate() {
            if pixels[i] > 0 {
                parts.push(PartVisibility {
                    part: id.clone(),
                    pixels: pixels[i],
                    share: pixels[i] as f32 / stats.area_px as f32,
                    boundary_pixels: edge[i],
                    boundary_share: edge[i] as f32 / boundary_px.max(1) as f32,
                    centre: [((sum[i].0 / f64::from(pixels[i])) as f32 - x0 as f32) / bw, ((sum[i].1 / f64::from(pixels[i])) as f32 - y0 as f32) / bh],
                });
            }
        }
    }

    Some(ViewMeasure {
        view: view.to_string(),
        width: w as u32,
        height: h as u32,
        area_px: stats.area_px as u32,
        bbox: [x0 as u32, y0 as u32, x1 as u32, y1 as u32],
        bbox_area_px: bbox_area as u32,
        hull_area_px: hull_area_px as u32,
        hull_ratio,
        boundary_px,
        stats,
        holes,
        parts,
    })
}

/// The two passes of one view.
pub struct ViewImages {
    pub view: String,
    pub silhouette: TextureImage,
    pub semantic: TextureImage,
}

/// Render the silhouette and semantic passes of `views` (names of the capture command's body
/// views) in the bind pose, framed from the creature's bounds as `capture` frames them.
pub fn render_views(
    session: &mut Session,
    doc: &CreatureDocument,
    bounds: ([f32; 3], [f32; 3]),
    views: &[String],
    size: (u32, u32),
    synth: SynthOptions,
) -> Result<Vec<ViewImages>> {
    let mut out = Vec::new();
    for view in views {
        let frame = body_view_frame(bounds.0, bounds.1, view).ok_or_else(|| {
            OntogenError::new("command.invalid_param", format!("unknown view `{view}`"))
                .subject("views")
                .hint(crate::commands::capture_cmds::body_view_names().collect::<Vec<_>>().join(", "))
        })?;
        let mut shoot = |pass: RenderPassKind| -> Result<TextureImage> {
            let mut o = RenderOptions { camera: camera(&frame), width: size.0, height: size.1, pass, clay: false, ..RenderOptions::default() };
            o.lighting = LightingPreset::Studio;
            o.background = Background::Studio;
            o.quality = synth.quality;
            o.texture_size = synth.texture_size;
            let item = SceneItem { doc, animation: AnimationRequest::default(), offset: [0.0; 3], highlight_bone: None };
            Ok(session.render(&[item], &o)?.0)
        };
        let silhouette = shoot(RenderPassKind::Silhouette)?;
        let semantic = shoot(RenderPassKind::Semantic)?;
        out.push(ViewImages { view: view.clone(), silhouette, semantic });
    }
    Ok(out)
}

/// Measure rendered views. A view whose silhouette is empty is left out.
pub fn measure_views(images: &[ViewImages], part_ids: &[String]) -> Vec<ViewMeasure> {
    images.iter().filter_map(|v| measure_view(&v.view, &v.silhouette, &v.semantic, part_ids)).collect()
}
