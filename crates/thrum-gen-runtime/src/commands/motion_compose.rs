//! CPU composition of images: ghosts over a base, labelled tiles, grids of tiles with headings, a
//! title and a legend, the evidence manifest and the animated PNG (docs/observatory.md sections 2,
//! 4.4 and 6). Everything here works on plain RGBA images, so it needs no GPU.

use super::motion_support::TimeCtx;
use super::pose_support::Prepared;
use crate::image::{blit, draw_line, draw_ring, draw_text, fill, fill_rect, text_width};
use crate::session::write_atomic;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use thrum_gen_core::{OntogenError, Pose, Result, TextureImage};
use thrum_gen_motion::Scene;
use thrum_gen_render::{camera_matrices, project_point, CameraSpec};
use thrum_gen_rig::landmark_positions;

use super::motion_render::Bounds;

/// Alpha-composite `src` (straight alpha) over the opaque `dst`, its alpha scaled by `alpha`, its colour
/// moved toward `tint` by `mix` (1 replaces it).
pub(crate) fn composite_over(dst: &mut TextureImage, src: &TextureImage, alpha: f32, tint: Option<([u8; 3], f32)>) {
    for (d, s) in dst.rgba.chunks_exact_mut(4).zip(src.rgba.chunks_exact(4)) {
        let a = f32::from(s[3]) / 255.0 * alpha;
        if a <= 0.0 {
            continue;
        }
        for c in 0..3 {
            let mut v = f32::from(s[c]);
            if let Some((t, mix)) = tint {
                v += (f32::from(t[c]) - v) * mix;
            }
            d[c] = (v * a + f32::from(d[c]) * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        }
        d[3] = 255;
    }
}

/// The cool tint of earlier ghosts and the warm tint of later ones.
pub(crate) const COOL: [u8; 3] = [70, 130, 230];
pub(crate) const WARM: [u8; 3] = [240, 150, 60];
/// Targets are drawn in amber.
pub(crate) const AMBER: [u8; 4] = [240, 190, 40, 255];

const BEAT_COLORS: [[u8; 3]; 8] =
    [[230, 80, 70], [240, 160, 50], [230, 210, 60], [110, 200, 90], [60, 190, 190], [70, 130, 230], [150, 100, 220], [220, 100, 180]];

pub(crate) fn beat_color(index: usize) -> [u8; 3] {
    BEAT_COLORS[index % BEAT_COLORS.len()]
}

/// A border of `width` pixels around the whole image.
pub(crate) fn border(img: &mut TextureImage, rgb: [u8; 3], width: i64) {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    let c = [rgb[0], rgb[1], rgb[2], 255];
    fill_rect(img, 0, 0, w, width, c);
    fill_rect(img, 0, h - width, w, h, c);
    fill_rect(img, 0, 0, width, h, c);
    fill_rect(img, w - width, 0, w, h, c);
}

/// A filled triangle at the top-left corner: the mark of a pose-key tile.
pub(crate) fn key_triangle(img: &mut TextureImage, size: i64) {
    for row in 0..size {
        fill_rect(img, 0, row, size - row, row + 1, [240, 190, 40, 255]);
    }
}

/// Text lines in a dark box at the bottom-left of a tile.
pub(crate) fn tile_label(img: &mut TextureImage, lines: &[String], scale: u32) {
    if lines.is_empty() {
        return;
    }
    let s = i64::from(scale);
    let line_h = 9 * s;
    let width = lines.iter().map(|l| i64::from(text_width(l, scale))).max().unwrap_or(0) + 4 * s;
    let height = line_h * lines.len() as i64 + 2 * s;
    let (x0, y1) = (2, i64::from(img.height) - 2);
    fill_rect(img, x0, y1 - height, x0 + width.min(i64::from(img.width) - 4), y1, [18, 20, 24, 215]);
    for (i, l) in lines.iter().enumerate() {
        draw_text(img, x0 + 2 * s, y1 - height + s + line_h * i as i64, l, scale, [235, 235, 235, 255]);
    }
}

/// The three lines a tile says about its time: `t=1.133s f27`, `beat jump 15%`, `key takeoff (key)`.
pub(crate) fn time_lines(info: &Value) -> Vec<String> {
    let t = info["t"].as_f64().unwrap_or(0.0);
    let mut lines = vec![
        format!("t={t:.3}s f{}", info["frame"].as_i64().unwrap_or(0)),
        format!("beat {} {:.0}%", info["beat"].as_str().unwrap_or(""), info["beat_at"].as_f64().unwrap_or(0.0) * 100.0),
    ];
    if let Some(k) = info["key"].as_str() {
        lines.push(format!("key {k} (key)"));
    }
    lines
}

/// A ring and cross at each scene target at `t`, with its id: what the performance reaches toward.
pub(crate) fn draw_targets(img: &mut TextureImage, camera: &CameraSpec, bounds: Bounds, scene: &Scene, ctx: &TimeCtx, t: f32) {
    let aspect = img.width as f32 / img.height.max(1) as f32;
    let m = camera_matrices(camera, bounds, aspect);
    for target in &scene.targets {
        let Ok(p) = target.position_at(&ctx.timeline, t) else { continue };
        let Some(c) = project_point(&m, p, img.width, img.height) else { continue };
        let edge = project_point(&m, [p[0] + target.radius.max(0.02), p[1], p[2]], img.width, img.height);
        let r = edge.map_or(4.0, |e| ((e.pixel[0] - c.pixel[0]).powi(2) + (e.pixel[1] - c.pixel[1]).powi(2)).sqrt()).clamp(4.0, 60.0) as i64;
        let (cx, cy) = (c.pixel[0].round() as i64, c.pixel[1].round() as i64);
        draw_ring(img, cx, cy, r, AMBER);
        draw_line(img, cx - r / 2, cy, cx + r / 2, cy, AMBER);
        draw_line(img, cx, cy - r / 2, cx, cy + r / 2, AMBER);
        draw_text(img, cx + r + 3, cy - 3, &target.id, 1, AMBER);
    }
}

/// Small dots at the world positions of landmarks.
pub(crate) fn draw_landmarks(img: &mut TextureImage, camera: &CameraSpec, bounds: Bounds, points: &[[f32; 3]]) {
    let aspect = img.width as f32 / img.height.max(1) as f32;
    let m = camera_matrices(camera, bounds, aspect);
    for p in points {
        if let Some(c) = project_point(&m, *p, img.width, img.height) {
            fill_rect(
                img,
                c.pixel[0].round() as i64 - 1,
                c.pixel[1].round() as i64 - 1,
                c.pixel[0].round() as i64 + 2,
                c.pixel[1].round() as i64 + 2,
                [255, 255, 255, 255],
            );
        }
    }
}

/// The pixel a world point lands on in a tile.
pub(crate) fn project_to(img: &TextureImage, camera: &CameraSpec, bounds: Bounds, p: [f32; 3]) -> Option<(i64, i64)> {
    let m = camera_matrices(camera, bounds, img.width as f32 / img.height.max(1) as f32);
    project_point(&m, p, img.width, img.height).map(|c| (c.pixel[0].round() as i64, c.pixel[1].round() as i64))
}

// ------------------------------------------------------------------ grids

/// One entry of a legend strip.
#[derive(Clone, Debug)]
pub(crate) enum LegendItem {
    Swatch([u8; 3], String),
    Marker(String),
}

impl LegendItem {
    fn width(&self, scale: u32) -> i64 {
        let s = i64::from(scale);
        match self {
            LegendItem::Swatch(_, t) | LegendItem::Marker(t) => 10 * s + i64::from(text_width(t, scale)) + 10 * s,
        }
    }
    /// The words of the item, for the `legend` field of a result.
    pub fn text(&self) -> String {
        match self {
            LegendItem::Swatch(_, t) | LegendItem::Marker(t) => t.clone(),
        }
    }
}

/// A grid of tiles with row and column headings, a title and a legend strip.
pub(crate) struct Grid {
    pub tile: u32,
    pub columns: u32,
    pub rows: u32,
    pub row_heads: Vec<String>,
    pub col_heads: Vec<String>,
    pub title: Vec<String>,
    pub legend: Vec<LegendItem>,
}

const GAP: i64 = 4;
const HEAD_W: i64 = 96;

fn legend_rows(items: &[LegendItem], width: i64, scale: u32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
    let mut used = 0;
    for (i, it) in items.iter().enumerate() {
        let w = it.width(scale);
        if used + w > width - 2 * GAP && !rows.last().is_some_and(Vec::is_empty) {
            rows.push(Vec::new());
            used = 0;
        }
        used += w;
        if let Some(r) = rows.last_mut() {
            r.push(i);
        }
    }
    rows
}

fn text_scale(width: i64) -> u32 {
    (width / 1100).clamp(1, 3) as u32
}

impl Grid {
    fn geometry(&self) -> (i64, i64, u32) {
        let tile = i64::from(self.tile);
        let head_w = if self.row_heads.is_empty() { 0 } else { HEAD_W + GAP };
        let width = head_w + GAP + i64::from(self.columns) * (tile + GAP);
        let scale = text_scale(width);
        let s = i64::from(scale);
        let title_h = self.title.len() as i64 * 10 * s + 2 * s;
        let col_h = if self.col_heads.is_empty() { 0 } else { 10 * s + GAP };
        let legend_h = legend_rows(&self.legend, width, scale).len() as i64 * 12 * s + GAP;
        let height = title_h + col_h + i64::from(self.rows) * (tile + GAP) + GAP + legend_h;
        (width, height, scale)
    }

    /// The size of the composed image.
    pub fn size(&self) -> (u32, u32) {
        let (w, h, _) = self.geometry();
        (w as u32, h as u32)
    }

    /// Place `tiles` (row-major, `rows * columns` entries; `None` leaves the cell empty) on the grid.
    pub fn compose(&self, tiles: &[Option<TextureImage>]) -> TextureImage {
        let (w, h, scale) = self.geometry();
        let s = i64::from(scale);
        let mut img = TextureImage::new(w as u32, h as u32);
        fill(&mut img, [24, 26, 30, 255]);
        let tile = i64::from(self.tile);
        for (i, line) in self.title.iter().enumerate() {
            draw_text(&mut img, GAP, GAP / 2 + i as i64 * 10 * s, line, scale, if i == 0 { [240, 240, 240, 255] } else { [190, 195, 205, 255] });
        }
        let title_h = self.title.len() as i64 * 10 * s + 2 * s;
        let col_h = if self.col_heads.is_empty() { 0 } else { 10 * s + GAP };
        let x0 = if self.row_heads.is_empty() { GAP } else { HEAD_W + 2 * GAP };
        let y0 = title_h + col_h;
        for (c, head) in self.col_heads.iter().enumerate() {
            draw_text(&mut img, x0 + c as i64 * (tile + GAP) + 2, title_h + 1, head, scale, [200, 205, 215, 255]);
        }
        for (r, head) in self.row_heads.iter().enumerate() {
            if !head.is_empty() {
                draw_text(&mut img, GAP, y0 + r as i64 * (tile + GAP) + 4, head, scale, [200, 205, 215, 255]);
            }
        }
        for (i, t) in tiles.iter().enumerate() {
            let (r, c) = ((i / self.columns as usize) as i64, (i % self.columns as usize) as i64);
            if let Some(t) = t {
                blit(&mut img, t, (x0 + c * (tile + GAP)) as u32, (y0 + r * (tile + GAP)) as u32);
            }
        }
        let legend_y = y0 + i64::from(self.rows) * (tile + GAP) + GAP;
        for (row, idx) in legend_rows(&self.legend, w, scale).iter().enumerate() {
            let y = legend_y + row as i64 * 12 * s;
            let mut x = GAP;
            for &i in idx {
                match &self.legend[i] {
                    LegendItem::Swatch(rgb, t) => {
                        fill_rect(&mut img, x, y, x + 8 * s, y + 8 * s, [rgb[0], rgb[1], rgb[2], 255]);
                        draw_text(&mut img, x + 10 * s, y, t, scale, [205, 210, 220, 255]);
                    }
                    LegendItem::Marker(t) => {
                        for k in 0..6 * s {
                            fill_rect(&mut img, x, y + k, x + 6 * s - k, y + k + 1, [240, 190, 40, 255]);
                        }
                        draw_text(&mut img, x + 10 * s, y, t, scale, [205, 210, 220, 255]);
                    }
                }
                x += self.legend[i].width(scale);
            }
        }
        img
    }
}

/// The largest tile edge (a multiple of 8, at most `ceiling`, at least 64) whose grid fits `max_px`,
/// built by `make_grid(tile)`.
pub(crate) fn fit_tile(ceiling: u32, max_px: u32, make_grid: &dyn Fn(u32) -> Grid) -> Option<u32> {
    (8..=ceiling / 8).rev().map(|k| k * 8).filter(|t| *t >= 64).find(|t| {
        let (w, h) = make_grid(*t).size();
        w.max(h) <= max_px
    })
}

// ------------------------------------------------------------------ evidence

/// The id of an image: `img-` and eight hex digits derived from the command, its resolved
/// arguments, the compile key and the pass, never from pixels.
pub(crate) fn evidence_id(command: &str, args: &Value, compile_key: &str, pass: &str) -> String {
    let h = thrum_gen_core::hash_bytes(json!({ "command": command, "args": args, "compile_key": compile_key, "pass": pass }).to_string().as_bytes());
    format!("img-{}", h.short(8))
}

/// One entry of the evidence manifest.
#[allow(clippy::too_many_arguments)]
pub(crate) fn manifest_entry(
    id: &str,
    path: &str,
    png_hash: &thrum_gen_core::ContentHash,
    camera: Value,
    times: &[f32],
    pass: &str,
    overlays: &[String],
    numbers: Value,
) -> Value {
    json!({ "id": id, "path": path, "png_hash": png_hash, "camera": camera, "times": times, "pass": pass, "overlays": overlays, "numbers": numbers })
}

/// Merge manifest entries into `evidence.json` in `dir` (entries with the same id are replaced).
pub(crate) fn merge_evidence(dir: &Path, entries: &[Value]) -> Result<()> {
    let path = dir.join("evidence.json");
    let mut all: Vec<Value> = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    for e in entries {
        all.retain(|old| old["id"] != e["id"]);
        all.push(e.clone());
    }
    all.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    write_atomic(&path, serde_json::to_string_pretty(&all)?.as_bytes())
}

/// Write `image` as a PNG and return its pixel hash.
pub(crate) fn save_image(image: &TextureImage, path: &Path) -> Result<thrum_gen_core::ContentHash> {
    if let Some(parent) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", parent.display())))?;
    }
    super::render_cmds::save_png(image, path)
}

/// Encode frames as an animated PNG that plays forever at `fps` frames per second.
pub(crate) fn encode_apng(frames: &[TextureImage], fps: u32) -> Result<Vec<u8>> {
    let first = frames.first().ok_or_else(|| OntogenError::new("png.invalid_image", "an animation needs at least one frame"))?;
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, first.width, first.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let fail = |e: png::EncodingError| OntogenError::new("png.encode", format!("APNG encoding failed: {e}"));
        enc.set_animated(frames.len() as u32, 0).map_err(fail)?;
        enc.set_frame_delay(1, fps.clamp(1, 1000) as u16).map_err(fail)?;
        let mut w = enc.write_header().map_err(fail)?;
        for f in frames {
            w.write_image_data(&f.rgba).map_err(fail)?;
        }
        w.finish().map_err(fail)?;
    }
    Ok(out)
}

// ------------------------------------------------------------------ measuring ghosts

/// The RMS angle in degrees between the bone rotations of two poses.
pub(crate) fn rms_rotation_deg(a: &Pose, b: &Pose) -> f32 {
    let angle = |p: [f32; 4], q: [f32; 4]| {
        let dot = (p[0] * q[0] + p[1] * q[1] + p[2] * q[2] + p[3] * q[3]).abs().clamp(0.0, 1.0);
        2.0 * dot.acos().to_degrees()
    };
    let n = a.locals.len().min(b.locals.len()).max(1);
    let sum: f32 = a.locals.iter().zip(&b.locals).map(|(x, y)| angle(x.rotation, y.rotation).powi(2)).sum();
    (sum / n as f32).sqrt()
}

/// The landmark that moved furthest in the root frame between two poses, with the distance in `L`.
pub(crate) fn max_landmark_move(prep: &Prepared, a: &Pose, b: &Pose) -> (String, f32) {
    let la = landmark_positions(&prep.articulation, &prep.art.geometry.rig, a);
    let lb = landmark_positions(&prep.articulation, &prep.art.geometry.rig, b);
    let mut best = (String::new(), 0.0f32);
    let mut by_name: BTreeMap<&String, f32> = BTreeMap::new();
    for (k, p) in &la {
        if let Some(q) = lb.get(k) {
            by_name.insert(k, ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt());
        }
    }
    for (k, d) in by_name {
        if d > best.1 {
            best = (k.clone(), d);
        }
    }
    (best.0, best.1 / prep.articulation.reference_length.max(1e-6))
}
