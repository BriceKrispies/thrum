//! CPU drawing for the analysis commands: overlay plans projected into a tile, the timeline,
//! curve panels, the footfall diagram and the top-down footfall map. Plain RGBA, no GPU.

use super::motion_render::Bounds;
use crate::image::{draw_line, draw_ring, draw_text, fill, fill_disc, fill_rect, text_width};
use thrum_gen_core::TextureImage;
use thrum_gen_motion::Scene;
use thrum_gen_observe::{
    ContactDisc, ContactReport, ContactStatus, FootfallMap, OverlayPlan, PlotPanel, Polyline, Ray, TimelineReport, COLOR_FREE, COLOR_PLANTED, COLOR_VIOLATED,
};
use thrum_gen_render::{camera_matrices, project_point, CameraMatrices, CameraSpec};

pub(crate) const BG: [u8; 4] = [24, 26, 32, 255];
pub(crate) const FG: [u8; 4] = [225, 225, 230, 255];
pub(crate) const DIM: [u8; 4] = [90, 94, 104, 255];

fn rgba(c: [u8; 3]) -> [u8; 4] {
    [c[0], c[1], c[2], 255]
}

/// A plain image of one colour.
pub(crate) fn canvas(w: u32, h: u32) -> TextureImage {
    let mut img = TextureImage::new(w, h);
    fill(&mut img, BG);
    img
}

// ------------------------------------------------------------------ projection

/// Projects world points into a tile of a camera.
pub(crate) struct Proj {
    m: CameraMatrices,
    w: u32,
    h: u32,
}

impl Proj {
    pub fn new(img: &TextureImage, camera: &CameraSpec, bounds: Bounds) -> Proj {
        Proj { m: camera_matrices(camera, bounds, img.width as f32 / img.height.max(1) as f32), w: img.width, h: img.height }
    }
    pub fn px(&self, p: [f32; 3]) -> Option<(i64, i64)> {
        project_point(&self.m, p, self.w, self.h).map(|c| (c.pixel[0].round() as i64, c.pixel[1].round() as i64))
    }
}

fn ring_points(center: [f32; 3], normal: [f32; 3], radius: f32) -> Vec<[f32; 3]> {
    let n = glam_norm(normal);
    let a = if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    let u = glam_norm(cross(n, a));
    let v = cross(n, u);
    (0..=24)
        .map(|i| {
            let t = std::f32::consts::TAU * i as f32 / 24.0;
            let (s, c) = t.sin_cos();
            [0, 1, 2].map(|k| center[k] + radius * (u[k] * c + v[k] * s))
        })
        .collect()
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn glam_norm(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}

fn polyline(img: &mut TextureImage, pr: &Proj, pts: &[([f32; 3], [u8; 3])], width: u32) {
    for w in pts.windows(2) {
        let (Some(a), Some(b)) = (pr.px(w[0].0), pr.px(w[1].0)) else { continue };
        let c = rgba(w[0].1);
        for d in 0..width.max(1) as i64 {
            draw_line(img, a.0, a.1 + d, b.0, b.1 + d, c);
        }
    }
}

/// A ring of world radius `radius` around `center` lying in the plane of `normal`.
pub(crate) fn draw_world_ring(img: &mut TextureImage, pr: &Proj, center: [f32; 3], normal: [f32; 3], radius: f32, color: [u8; 3]) {
    let pts: Vec<([f32; 3], [u8; 3])> = ring_points(center, normal, radius.max(0.004)).into_iter().map(|p| (p, color)).collect();
    polyline(img, pr, &pts, 1);
}

/// A trail or other polyline of an overlay plan, coloured per vertex; `map` moves its points (a
/// trail taken in the root or a parent frame is drawn through that frame).
pub(crate) fn draw_polyline(img: &mut TextureImage, pr: &Proj, line: &Polyline, map: &dyn Fn([f32; 3]) -> [f32; 3]) {
    let pts: Vec<([f32; 3], [u8; 3])> = line.vertices.iter().map(|v| (map(v.p), v.color)).collect();
    polyline(img, pr, &pts, line.width_px);
}

/// Distinct colours for trails told apart by landmark.
pub(crate) const LANDMARK_COLORS: [[u8; 3]; 10] = [
    [255, 99, 71],
    [65, 170, 255],
    [255, 205, 60],
    [120, 220, 110],
    [210, 120, 255],
    [60, 230, 210],
    [255, 150, 200],
    [250, 160, 60],
    [170, 200, 80],
    [150, 150, 255],
];

/// The whole plan: polylines (optionally in one colour), ticks as dots, and markers. Only beat starts
/// and the first and last pose key carry their ids; the other pose keys carry a number, returned as
/// (number, id) for a legend strip, so labels never pile up.
pub(crate) fn draw_plan(
    img: &mut TextureImage,
    pr: &Proj,
    plan: &OverlayPlan,
    map: &dyn Fn([f32; 3]) -> [f32; 3],
    color: Option<[u8; 3]>,
) -> Vec<(usize, String)> {
    for l in &plan.polylines {
        match color {
            Some(c) => {
                let mut l2 = l.clone();
                for v in &mut l2.vertices {
                    v.color = c;
                }
                draw_polyline(img, pr, &l2, map);
            }
            None => draw_polyline(img, pr, l, map),
        }
    }
    for t in &plan.ticks {
        if let Some((x, y)) = pr.px(map(t.p)) {
            fill_rect(img, x - 1, y - 1, x + 2, y + 2, FG);
        }
    }
    let key_count = plan.markers.iter().filter(|m| m.kind == "pose_key").count();
    let mut legend: Vec<(usize, String)> = Vec::new();
    let mut key_i = 0usize;
    for m in &plan.markers {
        let Some((x, y)) = pr.px(map(m.p)) else {
            if m.kind == "pose_key" {
                key_i += 1;
            }
            continue;
        };
        let color = match m.kind.as_str() {
            "pose_key" => [250, 215, 60, 255],
            "cusp" => [240, 90, 90, 255],
            "beat_start" => [130, 220, 140, 255],
            _ => FG,
        };
        match m.kind.as_str() {
            "cusp" => {
                draw_line(img, x - 3, y - 3, x + 3, y + 3, color);
                draw_line(img, x - 3, y + 3, x + 3, y - 3, color);
            }
            "landmark_end" => fill_disc(img, x, y, 3, color),
            _ => draw_ring(img, x, y, 4, color),
        }
        let text: Option<String> = match m.kind.as_str() {
            "beat_start" => m.label.clone(),
            "pose_key" => {
                let first_or_last = key_i == 0 || key_i + 1 == key_count;
                let t = if first_or_last {
                    m.label.clone()
                } else {
                    legend.push((key_i, m.id.clone()));
                    Some(key_i.to_string())
                };
                key_i += 1;
                t
            }
            _ => None,
        };
        if let Some(l) = text {
            let w = i64::from(text_width(&l, 1));
            fill_rect(img, x + 6, y - 5, x + 8 + w, y + 4, [18, 20, 24, 190]);
            draw_text(img, x + 7, y - 4, &l, 1, color);
        }
    }
    draw_rays(img, pr, &plan.rays);
    draw_discs(img, pr, &plan.discs);
    legend
}

/// An inset panel in a corner of `img` showing trails in a parent frame, zoomed to them: the axes are
/// those of the view (side: z and y; top: x and z; otherwise x and y).
pub(crate) fn draw_inset(img: &mut TextureImage, trails: &[(Vec<[f32; 3]>, [u8; 3])], view: &str, title: &str) {
    let side = (img.width.min(img.height) as f32 * 0.46) as i64;
    let (x0, y0) = (i64::from(img.width) - side - 6, i64::from(img.height) - side - 6);
    fill_rect(img, x0, y0, x0 + side, y0 + side, [20, 22, 28, 235]);
    draw_line(img, x0, y0, x0 + side, y0, DIM);
    draw_line(img, x0, y0 + side, x0 + side, y0 + side, DIM);
    draw_line(img, x0, y0, x0, y0 + side, DIM);
    draw_line(img, x0 + side, y0, x0 + side, y0 + side, DIM);
    let (ax, ay, flip) = if view.contains("top") {
        (0usize, 2usize, false)
    } else if view.contains("side") {
        (2, 1, true)
    } else {
        (0, 1, true)
    };
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    for (pts, _) in trails {
        for q in pts {
            lo = [lo[0].min(q[ax]), lo[1].min(q[ay])];
            hi = [hi[0].max(q[ax]), hi[1].max(q[ay])];
        }
    }
    if !lo[0].is_finite() {
        return;
    }
    let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-4);
    let scale = (side as f32 - 24.0) / span;
    let cx = 0.5 * (lo[0] + hi[0]);
    let cy = 0.5 * (lo[1] + hi[1]);
    let px = |q: &[f32; 3]| {
        let u = (q[ax] - cx) * scale;
        let v = (q[ay] - cy) * scale * if flip { -1.0 } else { 1.0 };
        (x0 + side / 2 + u as i64, y0 + side / 2 + 6 + v as i64)
    };
    for (pts, c) in trails {
        for w in pts.windows(2) {
            let (a, b) = (px(&w[0]), px(&w[1]));
            draw_line(img, a.0, a.1, b.0, b.1, rgba(*c));
        }
        if let (Some(f), Some(l)) = (pts.first(), pts.last()) {
            let (a, b) = (px(f), px(l));
            draw_ring(img, a.0, a.1, 3, [130, 220, 140, 255]);
            fill_disc(img, b.0, b.1, 2, rgba(*c));
        }
    }
    draw_text(img, x0 + 4, y0 + 3, title, 1, FG);
    let ext = format!("{:.1} cm", span * 100.0);
    draw_text(img, x0 + 4, y0 + side - 10, &ext, 1, DIM);
}

pub(crate) fn draw_rays(img: &mut TextureImage, pr: &Proj, rays: &[Ray]) {
    for r in rays {
        if let (Some(a), Some(b)) = (pr.px(r.from), pr.px(r.to)) {
            draw_line(img, a.0, a.1, b.0, b.1, rgba(r.color));
            fill_disc(img, b.0, b.1, 2, rgba(r.color));
        }
    }
}

pub(crate) fn draw_discs(img: &mut TextureImage, pr: &Proj, discs: &[ContactDisc]) {
    for d in discs {
        draw_world_ring(img, pr, d.center, d.normal, d.radius, d.color);
        if let Some((x, y)) = pr.px(d.center) {
            fill_disc(img, x, y, 2, rgba(d.color));
        }
    }
}

// ------------------------------------------------------------------ axes

fn tick_step(span: f32) -> f32 {
    for s in [0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0] {
        if span / s <= 14.0 {
            return s;
        }
    }
    20.0
}

fn time_axis(img: &mut TextureImage, x0: i64, x1: i64, y: i64, from: f32, to: f32) {
    let span = (to - from).max(1e-6);
    let step = tick_step(span);
    let mut t = (from / step).ceil() * step;
    while t <= to + 1e-6 {
        let x = x0 + (((t - from) / span) * (x1 - x0) as f32).round() as i64;
        draw_line(img, x, y, x, y + 4, FG);
        draw_text(img, x + 2, y + 5, &format!("{t:.2}"), 1, FG);
        t += step;
    }
    draw_line(img, x0, y, x1, y, FG);
}

const KIND_COLORS: [(&str, [u8; 3]); 8] = [
    ("layer", [80, 140, 220]),
    ("plant", [90, 190, 100]),
    ("reach", [230, 160, 60]),
    ("dynamic", [170, 110, 220]),
    ("footfall", [60, 190, 170]),
    ("look", [200, 120, 200]),
    ("flight", [230, 200, 70]),
    ("exception", [210, 90, 90]),
];

fn kind_color(kind: &str) -> [u8; 3] {
    KIND_COLORS.iter().find(|(k, _)| kind.starts_with(k)).map_or([150, 150, 160], |(_, c)| *c)
}

// ------------------------------------------------------------------ timeline

/// The timeline report as an image: a row per element with its spans, key marks and holds, the
/// beat boundaries across, and a frame grid when the report has one.
pub(crate) fn timeline_image(r: &TimelineReport, width: u32) -> TextureImage {
    let label_w = 190i64;
    let row_h = 15i64;
    let top = 40i64;
    let h = top + (r.rows.len() as i64 + 1) * row_h + 24;
    let mut img = canvas(width.max(320), h as u32);
    let (x0, x1) = (label_w, i64::from(width.max(320)) - 12);
    let dur = r.duration.max(1e-6);
    let px = |t: f32| x0 + ((t / dur) * (x1 - x0) as f32).round() as i64;
    draw_text(&mut img, 6, 6, &format!("TIMELINE {:.3}s{}", r.duration, r.fps.map(|f| format!(" @ {f} fps")).unwrap_or_default()), 1, FG);
    if let Some(g) = &r.frame_grid {
        if (x1 - x0) as f32 / g.count.max(1) as f32 >= 3.0 {
            for f in g.first..=g.last {
                let x = px(f as f32 / g.fps);
                draw_line(&mut img, x, top, x, h - 24, [38, 40, 48, 255]);
            }
        }
    }
    // Beats.
    for (i, b) in r.beats.iter().enumerate() {
        let c = super::motion_compose::beat_color(i);
        fill_rect(&mut img, px(b.from_s), top - 14, px(b.to_s), top - 2, [c[0], c[1], c[2], 160]);
        draw_text(&mut img, px(b.from_s) + 2, top - 12, &b.id, 1, [10, 10, 10, 255]);
        draw_line(&mut img, px(b.from_s), top, px(b.from_s), h - 24, [70, 74, 86, 255]);
    }
    draw_line(&mut img, px(dur), top, px(dur), h - 24, [70, 74, 86, 255]);
    for (i, row) in r.rows.iter().enumerate() {
        let y = top + i as i64 * row_h + 2;
        let c = kind_color(&row.kind);
        draw_text(&mut img, 6, y + 2, &row.row.chars().take(30).collect::<String>(), 1, if row.spans.iter().all(|s| s.inactive) { DIM } else { FG });
        for s in &row.spans {
            let a = if s.inactive { 70 } else { 200 };
            fill_rect(&mut img, px(s.from_s), y, px(s.to_s).max(px(s.from_s) + 2), y + row_h - 4, [c[0], c[1], c[2], a]);
        }
        for hd in &row.holds {
            fill_rect(&mut img, px(hd.from_s), y + row_h - 6, px(hd.to_s), y + row_h - 4, [250, 250, 250, 150]);
        }
        for m in &row.marks {
            let x = px(m.t);
            fill_rect(&mut img, x - 1, y - 1, x + 2, y + row_h - 2, [250, 215, 60, 255]);
        }
    }
    time_axis(&mut img, x0, x1, h - 22, 0.0, dur);
    img
}

// ------------------------------------------------------------------ curves

/// Stacked panels: one per plot, with beat boundaries, pose keys, events and the threshold.
pub(crate) fn curves_image(panels: &[PlotPanel], at: Option<f32>, titles: &[String]) -> TextureImage {
    let (w, ph) = (960i64, 160i64);
    let h = panels.len() as i64 * (ph + 22) + 28;
    let mut img = canvas(w as u32, h as u32);
    for (i, p) in panels.iter().enumerate() {
        let y0 = 18 + i as i64 * (ph + 22);
        let (x0, x1) = (70i64, w - 14);
        let (y_top, y_bot) = (y0 + 12, y0 + ph);
        let a = &p.axes;
        let tx = |t: f32| x0 + (((t - a.t_min) / (a.t_max - a.t_min).max(1e-6)) * (x1 - x0) as f32).round() as i64;
        let vy = |v: f32| y_bot - (((v - a.y_min) / (a.y_max - a.y_min).max(1e-9)) * (y_bot - y_top) as f32).round() as i64;
        draw_text(&mut img, 6, y0, titles.get(i).map_or("", String::as_str), 1, FG);
        fill_rect(&mut img, x0, y_top, x1, y_bot, [30, 32, 40, 255]);
        for (t, id) in &p.beats {
            draw_line(&mut img, tx(*t), y_top, tx(*t), y_bot, [80, 84, 98, 255]);
            draw_text(&mut img, tx(*t) + 2, y_top + 1, id, 1, DIM);
        }
        for (t, _) in &p.keys {
            draw_line(&mut img, tx(*t), y_bot - 5, tx(*t), y_bot, [250, 215, 60, 255]);
        }
        if a.zero_in_range {
            draw_line(&mut img, x0, vy(0.0), x1, vy(0.0), [60, 64, 76, 255]);
        }
        if let Some(th) = p.threshold {
            draw_line(&mut img, x0, vy(th), x1, vy(th), [230, 80, 70, 255]);
        }
        for s in &p.series {
            let pts: Vec<(i64, i64)> = s.t.iter().zip(&s.v).map(|(t, v)| (tx(*t), vy(*v))).collect();
            for w2 in pts.windows(2) {
                draw_line(&mut img, w2[0].0, w2[0].1, w2[1].0, w2[1].1, rgba(s.color));
            }
        }
        for (t, _, intended) in &p.events {
            let c = if *intended { [90, 200, 120, 255] } else { [240, 90, 90, 255] };
            fill_disc(&mut img, tx(*t), y_top + 8, 3, c);
        }
        if let Some(t) = at {
            draw_line(&mut img, tx(t), y_top, tx(t), y_bot, [255, 255, 255, 255]);
        }
        draw_text(&mut img, 4, y_top, &format!("{:.2}", a.y_max), 1, DIM);
        draw_text(&mut img, 4, y_bot - 8, &format!("{:.2}", a.y_min), 1, DIM);
        if i + 1 == panels.len() {
            time_axis(&mut img, x0, x1, y_bot + 2, a.t_min, a.t_max);
        }
    }
    img
}

// ------------------------------------------------------------------ footfalls

fn status_color(s: ContactStatus) -> [u8; 3] {
    match s {
        ContactStatus::Holds => COLOR_PLANTED,
        ContactStatus::Slides => [235, 150, 50],
        ContactStatus::Penetrates => COLOR_VIOLATED,
        ContactStatus::Floats => [170, 110, 230],
        ContactStatus::FailsConstraint => [150, 30, 30],
    }
}

/// A row per support: planted spans coloured by their measured status, planned footfalls as
/// outlines above them.
pub(crate) fn footfall_diagram(report: &ContactReport, planned: &[(String, f32, f32)], duration: f32) -> TextureImage {
    let (w, row_h) = (960i64, 22i64);
    let rows = report.supports.len() as i64;
    let h = 36 + rows * row_h + 30;
    let mut img = canvas(w as u32, h as u32);
    let (x0, x1) = (110i64, w - 14);
    let px = |t: f32| x0 + ((t / duration.max(1e-6)) * (x1 - x0) as f32).round() as i64;
    draw_text(&mut img, 6, 6, "FOOTFALL DIAGRAM  planted span by measured status", 1, FG);
    for (i, s) in report.supports.iter().enumerate() {
        let y = 24 + i as i64 * row_h;
        draw_text(&mut img, 6, y + 5, &s.effector.chars().take(16).collect::<String>(), 1, FG);
        draw_line(&mut img, x0, y + row_h - 2, x1, y + row_h - 2, [40, 42, 50, 255]);
        for (sup, a, b) in planned.iter().filter(|(sup, _, _)| *sup == s.effector) {
            let _ = sup;
            draw_line(&mut img, px(*a), y, px(*b), y, [230, 230, 235, 255]);
            draw_line(&mut img, px(*a), y, px(*a), y + 4, [230, 230, 235, 255]);
            draw_line(&mut img, px(*b), y, px(*b), y + 4, [230, 230, 235, 255]);
        }
        for sp in &s.spans {
            let c = status_color(sp.status);
            fill_rect(&mut img, px(sp.from_s), y + 5, px(sp.to_s).max(px(sp.from_s) + 2), y + row_h - 3, [c[0], c[1], c[2], 255]);
        }
        for v in &s.free_violations {
            fill_rect(&mut img, px(v.from_s), y + 5, px(v.to_s).max(px(v.from_s) + 2), y + row_h - 3, rgba(COLOR_FREE));
        }
    }
    time_axis(&mut img, x0, x1, h - 24, 0.0, duration);
    let mut x = 6i64;
    for (name, c) in [
        ("holds", COLOR_PLANTED),
        ("slides", status_color(ContactStatus::Slides)),
        ("penetrates", COLOR_VIOLATED),
        ("floats", status_color(ContactStatus::Floats)),
    ] {
        fill_rect(&mut img, x, h - 12, x + 8, h - 4, rgba(c));
        draw_text(&mut img, x + 11, h - 12, name, 1, FG);
        x += 20 + i64::from(text_width(name, 1));
    }
    img
}

/// The footfall map seen from above over the scene's footprint, the ground shaded by height.
pub(crate) fn footfall_map_image(map: &FootfallMap, scene: &Scene, footprint: [f32; 4], root_path: &[[f32; 3]], px_w: u32) -> TextureImage {
    let [x0, z0, x1, z1] = footprint;
    let (dx, dz) = ((x1 - x0).max(0.2), (z1 - z0).max(0.2));
    let scale = (px_w as f32 - 20.0) / dx;
    let (w, h) = (px_w, (dz * scale) as u32 + 20);
    let mut img = canvas(w, h);
    let to_px = |x: f32, z: f32| (10 + ((x - x0) * scale) as i64, 10 + ((z - z0) * scale) as i64);
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    let cell = 6i64;
    let mut cells = Vec::new();
    let mut py = 10i64;
    while py < i64::from(h) - 10 {
        let mut pxl = 10i64;
        while pxl < i64::from(w) - 10 {
            let (x, z) = (x0 + (pxl - 10) as f32 / scale, z0 + (py - 10) as f32 / scale);
            let hgt = scene.height(x, z);
            lo = lo.min(hgt);
            hi = hi.max(hgt);
            cells.push((pxl, py, hgt));
            pxl += cell;
        }
        py += cell;
    }
    for (x, y, hgt) in cells {
        let u = if hi - lo > 1e-5 { (hgt - lo) / (hi - lo) } else { 0.4 };
        let g = (50.0 + 110.0 * u) as u8;
        fill_rect(&mut img, x, y, x + cell, y + cell, [g, g.saturating_add(8), g.saturating_sub(10), 255]);
    }
    for l in &map.links {
        let pts: Vec<(i64, i64)> = l.vertices.iter().map(|v| to_px(v.p[0], v.p[2])).collect();
        for w2 in pts.windows(2) {
            draw_line(&mut img, w2[0].0, w2[0].1, w2[1].0, w2[1].1, rgba(l.vertices[0].color));
        }
    }
    for p in root_path.windows(2) {
        let (a, b) = (to_px(p[0][0], p[0][2]), to_px(p[1][0], p[1][2]));
        draw_line(&mut img, a.0, a.1, b.0, b.1, [255, 255, 255, 120]);
    }
    for d in &map.discs {
        let (x, y) = to_px(d.center[0], d.center[2]);
        let r = ((d.radius.max(0.01)) * scale).round() as i64;
        let c = if d.off_plan { COLOR_VIOLATED } else { d.color };
        fill_disc(&mut img, x, y, r.max(2), [c[0], c[1], c[2], 255]);
        if let Some(p) = d.planned {
            let (px2, py2) = to_px(p[0], p[2]);
            draw_ring(&mut img, px2, py2, (r + 3).max(4), [255, 255, 255, 255]);
        }
        draw_text(&mut img, x + r + 2, y - 3, &d.index.to_string(), 1, FG);
    }
    draw_text(&mut img, 12, 2, &format!("FOOTFALLS  ground {lo:.2}..{hi:.2} m  ring = planned, red = off plan"), 1, FG);
    img
}
