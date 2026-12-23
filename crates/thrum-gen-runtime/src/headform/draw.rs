//! Pictures of head measures: the curve plot, the control cage over a render, fold and crossing
//! marks over a render.

use super::folds::{Crossing, FoldEdge};
use super::Curves;
use crate::annotate::Scene;
use crate::image::{draw_line, draw_ring, draw_text, fill_disc, fill_rect, text_width};
use std::collections::BTreeMap;
use thrum_gen_core::TextureImage;
use thrum_gen_mesh::HeadCage;

const BG: [u8; 4] = [26, 28, 33, 255];
const GRID: [u8; 4] = [52, 55, 63, 255];
const INK: [u8; 4] = [235, 235, 240, 255];
const DIM: [u8; 4] = [150, 152, 162, 255];
const CYAN: [u8; 4] = [40, 220, 255, 255];
const YELLOW: [u8; 4] = [255, 214, 60, 255];
const MAGENTA: [u8; 4] = [255, 70, 200, 255];
const GREEN: [u8; 4] = [90, 230, 120, 255];

/// A panel of a plot: world coordinates `(a, b)` map to pixels with `a` along x (or against it).
struct Panel {
    x0: i64,
    y0: i64,
    w: i64,
    h: i64,
    scale: f64,
    centre: [f64; 2],
    flip_a: bool,
}

impl Panel {
    fn fit(x0: i64, y0: i64, w: i64, h: i64, lo: [f64; 2], hi: [f64; 2], flip_a: bool) -> Panel {
        let pad = 0.12;
        let scale = ((w as f64) / ((hi[0] - lo[0]) * (1.0 + pad))).min((h as f64) / ((hi[1] - lo[1]) * (1.0 + pad)));
        Panel { x0, y0, w, h, scale, centre: [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0], flip_a }
    }
    fn px(&self, a: f64, b: f64) -> (i64, i64) {
        let dx = (a - self.centre[0]) * self.scale;
        let dy = (b - self.centre[1]) * self.scale;
        (self.x0 + self.w / 2 + (if self.flip_a { -dx } else { dx }).round() as i64, self.y0 + self.h / 2 - dy.round() as i64)
    }
    fn grid(&self, img: &mut TextureImage, step: f64) {
        let (la, ha) = (self.centre[0] - self.w as f64 / 2.0 / self.scale, self.centre[0] + self.w as f64 / 2.0 / self.scale);
        let (lb, hb) = (self.centre[1] - self.h as f64 / 2.0 / self.scale, self.centre[1] + self.h as f64 / 2.0 / self.scale);
        let mut a = (la / step).ceil() * step;
        while a <= ha {
            let (x, _) = self.px(a, 0.0);
            draw_line(img, x, self.y0, x, self.y0 + self.h, GRID);
            a += step;
        }
        let mut b = (lb / step).ceil() * step;
        while b <= hb {
            let (_, y) = self.px(0.0, b);
            draw_line(img, self.x0, y, self.x0 + self.w, y, GRID);
            b += step;
        }
    }
    fn polyline(&self, img: &mut TextureImage, pts: &[[f64; 2]], color: [u8; 4]) {
        for w in pts.windows(2) {
            let (a, b) = (self.px(w[0][0], w[0][1]), self.px(w[1][0], w[1][1]));
            draw_line(img, a.0, a.1, b.0, b.1, color);
            draw_line(img, a.0 + 1, a.1, b.0 + 1, b.1, color);
        }
    }
}

fn bounds(points: impl Iterator<Item = [f64; 2]>) -> ([f64; 2], [f64; 2]) {
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in points {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if lo[0] > hi[0] {
        return ([-1.0; 2], [1.0; 2]);
    }
    (lo, hi)
}

/// The three curves of a head on one image: the side profile (nose to the left, as in a profile
/// render), the front outline and the section through the eyes. `stop_dip` marks the deepest
/// concavity near the stop, `(fwd, up)`.
pub fn plot_curves(curves: &Curves, title: &str, stop_dip: Option<[f64; 2]>) -> TextureImage {
    let (pw, ph) = (640i64, 640i64);
    let mut img = TextureImage::new((pw * 3) as u32, (ph + 34) as u32);
    for px in img.rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&BG);
    }
    draw_text(&mut img, 8, 8, title, 2, INK);
    let top = 34;

    // Side profile. Grid lines are every quarter head width.
    let (lo, hi) = bounds(curves.profile.iter().copied());
    let panel = Panel::fit(0, top, pw, ph, lo, hi, true);
    panel.grid(&mut img, 0.25);
    panel.polyline(&mut img, &curves.profile, INK);
    for (name, p) in &curves.stations {
        let (x, y) = panel.px(p[0], p[1]);
        fill_disc(&mut img, x, y, 4, YELLOW);
        draw_text(&mut img, x + 7, y - 4, name, 1, YELLOW);
    }
    if let Some(d) = stop_dip {
        let (x, y) = panel.px(d[0], d[1]);
        draw_ring(&mut img, x, y, 9, CYAN);
    }
    draw_text(&mut img, 8, top + 8, "SIDE PROFILE (nose left, grid 0.25 head width)", 1, DIM);

    // Front outline: the width at each height, mirrored about the midline.
    let half: Vec<[f64; 2]> = curves.front.iter().map(|p| [p[1] / 2.0, p[0]]).collect();
    let both: Vec<[f64; 2]> = half.iter().flat_map(|p| [[p[0], p[1]], [-p[0], p[1]]]).collect();
    let (lo, hi) = bounds(both.iter().copied());
    let panel = Panel::fit(pw, top, pw, ph, lo, hi, false);
    panel.grid(&mut img, 0.25);
    let right: Vec<[f64; 2]> = half.clone();
    let left: Vec<[f64; 2]> = half.iter().map(|p| [-p[0], p[1]]).collect();
    panel.polyline(&mut img, &right, INK);
    panel.polyline(&mut img, &left, INK);
    for (name, y, wd) in &curves.front_stations {
        let (xl, yy) = panel.px(-wd / 2.0, *y);
        let (xr, _) = panel.px(wd / 2.0, *y);
        draw_line(&mut img, xl, yy, xr, yy, YELLOW);
        draw_text(&mut img, xr + 6, yy - 4, &format!("{name} {wd:.2}"), 1, YELLOW);
    }
    draw_text(&mut img, pw + 8, top + 8, "FRONT OUTLINE (width by height)", 1, DIM);

    // Section through the eyes.
    let (lo, hi) = bounds(curves.eye_section.iter().copied());
    let panel = Panel::fit(2 * pw, top, pw, ph, lo, hi, false);
    panel.grid(&mut img, 0.25);
    panel.polyline(&mut img, &curves.eye_section, INK);
    for (name, p) in &curves.landmarks {
        if matches!(name.as_str(), "eye.left.lid.lower.low" | "cheek.left.peak" | "eye.left.centre" | "eye.right.centre" | "brow.left.outer") {
            let (x, y) = panel.px(p[0], p[1]);
            fill_disc(&mut img, x, y, 3, GREEN);
            draw_text(&mut img, x + 6, y - 4, name, 1, GREEN);
        }
    }
    draw_text(&mut img, 2 * pw + 8, top + 8, "SECTION THROUGH THE EYES (creature's left on the right)", 1, DIM);
    img
}

/// Colour of a fold edge by its angle: orange at the threshold to red at 90 degrees.
fn fold_color(angle: f64, threshold: f64) -> [u8; 4] {
    let t = ((angle - threshold) / (90.0 - threshold).max(1.0)).clamp(0.0, 1.0);
    [255, (170.0 * (1.0 - t) + 30.0 * t) as u8, (20.0 * (1.0 - t)) as u8, 255]
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Draws the head's control cage over a render of `scene`'s view: edges of the faces that face the
/// camera and are not hidden by the surface (more than `tolerance` metres: the control cage lies
/// a little inside the limit surface), creased edges in magenta, vertices of valence other than four
/// as yellow dots. Returns `(edges drawn, edges hidden)`.
pub fn draw_cage(img: &mut TextureImage, scene: &Scene, cage: &HeadCage, tolerance: f32) -> (usize, usize) {
    let pos = &cage.positions;
    // Face normals, flipped as a whole if the faces are wound inward.
    let mut centre = [0.0f32; 3];
    for p in pos {
        for k in 0..3 {
            centre[k] += p[k] / pos.len().max(1) as f32;
        }
    }
    let face_info: Vec<([f32; 3], [f32; 3])> = cage
        .faces
        .iter()
        .map(|f| {
            let (mut n, mut c) = ([0.0f32; 3], [0.0f32; 3]);
            for i in 0..f.len() {
                let (a, b) = (pos[f[i] as usize], pos[f[(i + 1) % f.len()] as usize]);
                n[0] += (a[1] - b[1]) * (a[2] + b[2]);
                n[1] += (a[2] - b[2]) * (a[0] + b[0]);
                n[2] += (a[0] - b[0]) * (a[1] + b[1]);
                for k in 0..3 {
                    c[k] += a[k] / f.len() as f32;
                }
            }
            (n, c)
        })
        .collect();
    let outward: f32 = face_info.iter().map(|(n, c)| n.iter().zip(c.iter().zip(centre.iter())).map(|(n, (c, o))| n * (c - o)).sum::<f32>()).sum();
    let flip = if outward < 0.0 { -1.0 } else { 1.0 };
    let crease: BTreeMap<(u32, u32), f32> = cage.creases.iter().map(|&(a, b, s)| ((a.min(b), a.max(b)), s)).collect();
    let mut edges: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
    let mut valence = vec![0usize; pos.len()];
    for (fi, f) in cage.faces.iter().enumerate() {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            edges.entry((a.min(b), a.max(b))).or_default().push(fi);
        }
    }
    for &(a, b) in edges.keys() {
        valence[a as usize] += 1;
        valence[b as usize] += 1;
    }
    let faces_camera = |fi: usize| -> bool {
        let (n, c) = face_info[fi];
        match scene.visibility(c) {
            Some((pixel, _)) => {
                let d = scene.view_dir_at(pixel);
                flip * (n[0] * d[0] + n[1] * d[1] + n[2] * d[2]) < 0.0
            }
            None => false,
        }
    };
    let facing: Vec<bool> = (0..cage.faces.len()).map(faces_camera).collect();
    let (mut drawn, mut hidden) = (0, 0);
    for ((a, b), fs) in &edges {
        if !fs.iter().any(|&f| facing[f]) {
            continue;
        }
        let creased = crease.get(&(*a, *b)).is_some_and(|s| *s > 0.0);
        let color = if creased { MAGENTA } else { CYAN };
        let (pa, pb) = (pos[*a as usize], pos[*b as usize]);
        let steps = 10;
        let mut prev: Option<(i64, i64)> = None;
        let mut any = false;
        for k in 0..=steps {
            let p = mix(pa, pb, k as f32 / steps as f32);
            let seen = scene.visibility(p).filter(|(_, by)| *by <= tolerance).map(|(px, _)| (px[0].round() as i64, px[1].round() as i64));
            if let (Some(q), Some(r)) = (prev, seen) {
                draw_line(img, q.0, q.1, r.0, r.1, color);
                if creased {
                    draw_line(img, q.0 + 1, q.1, r.0 + 1, r.1, color);
                }
                any = true;
            }
            prev = seen;
        }
        if any {
            drawn += 1;
        } else {
            hidden += 1;
        }
    }
    for (v, n) in valence.iter().enumerate() {
        if *n != 4 {
            if let Some((px, by)) = scene.visibility(pos[v]) {
                if by <= tolerance {
                    fill_disc(img, px[0].round() as i64, px[1].round() as i64, 3, YELLOW);
                }
            }
        }
    }
    (drawn, hidden)
}

/// Marks fold edges (orange to red by angle) and crossings (magenta rings; hidden ones dim) over a
/// render of `scene`'s view, with a legend. Returns `(fold edges drawn, crossings drawn)`.
pub fn draw_marks(img: &mut TextureImage, scene: &Scene, folds: &[FoldEdge], threshold: f64, crossings: &[Crossing], positions: &[[f64; 3]]) -> (usize, usize) {
    let mut drawn = 0;
    for e in folds {
        let (a, b) = (positions[e.a as usize].map(|v| v as f32), positions[e.b as usize].map(|v| v as f32));
        let mid = mix(a, b, 0.5);
        let (Some((pa, _)), Some((pb, _)), Some((_, by))) = (scene.visibility(a), scene.visibility(b), scene.visibility(mid)) else {
            continue;
        };
        if by > 0.004 {
            continue;
        }
        let c = fold_color(e.angle_deg, threshold);
        let (x0, y0, x1, y1) = (pa[0].round() as i64, pa[1].round() as i64, pb[0].round() as i64, pb[1].round() as i64);
        for (dx, dy) in [(0, 0), (1, 0), (0, 1)] {
            draw_line(img, x0 + dx, y0 + dy, x1 + dx, y1 + dy, c);
        }
        drawn += 1;
    }
    let mut rings = 0;
    for c in crossings {
        let p = c.point.map(|v| v as f32);
        if let Some((px, by)) = scene.visibility(p) {
            let (x, y) = (px[0].round() as i64, px[1].round() as i64);
            if by <= 0.01 {
                draw_ring(img, x, y, 8, MAGENTA);
                draw_ring(img, x, y, 7, MAGENTA);
                rings += 1;
            } else {
                draw_ring(img, x, y, 4, [140, 60, 120, 255]);
            }
        }
    }
    let legend = format!(
        "folds over {threshold:.0} deg: {} edges (orange to red: {threshold:.0} to 90)   crossings: {} (magenta rings; dim = hidden)",
        folds.len(),
        crossings.len()
    );
    fill_rect(img, 0, 0, i64::from(text_width(&legend, 1)) + 12, 16, [0, 0, 0, 170]);
    draw_text(img, 6, 4, &legend, 1, INK);
    (drawn, rings)
}

/// Draws a label line at the top of an image on a dark band.
pub fn banner(img: &mut TextureImage, text: &str) {
    fill_rect(img, 0, 0, i64::from(text_width(text, 1)) + 12, 16, [0, 0, 0, 170]);
    draw_text(img, 6, 4, text, 1, INK);
}
