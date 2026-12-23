//! The evaluation's images: per-view renders with markers, the measure table, relief plots and the
//! one-page `sheet.png`, plus the before/after and side-by-side comparison sheets.
//!
//! Sheet layout (3 columns of `panel` pixels, labelled under each tile), fixed so sheets of
//! different runs line up:
//!
//! | row | column 1 | column 2 | column 3 |
//! |---|---|---|---|
//! | 1 | clay front | clay three-quarter | clay side |
//! | 2 | clay elevated | clay top | clay three-quarter right (or the matched view) |
//! | 3 | curvature three-quarter | reflection three-quarter | planes three-quarter |
//! | 4 | depth front with the relief lines | silhouette side with hull and notches | relief profiles |
//!
//! then the measure table (two summary blocks, validity and coherence apart from match; each gated
//! row green when it passes, red when it fails, grey when reported only). Markers on the clay views:
//! orange the worst junction points, cyan rings and trenches round an eye (collars), yellow the
//! proudest direction of each eye, magenta undeclared sharp features, red crossings. A filled disc
//! is visible; a ring is hidden behind the surface.

use super::raster::{self, Camera, Scene, ViewImages};
use super::thresholds::{Checked, Gate};
use super::{EvalInput, Evaluation};
use crate::image::{blit, contact_sheet, draw_line, draw_ring, draw_text, extend_down, fill, fill_disc, fill_rect, text_width, Tile};
use serde_json::Value;
use thrum_gen_core::{Result, TextureImage};

const PANEL_BG: [u8; 4] = [24, 26, 30, 255];
const TEXT: [u8; 4] = [225, 228, 235, 255];
const DIM: [u8; 4] = [150, 155, 165, 255];
const PASS: [u8; 4] = [90, 210, 110, 255];
const FAIL: [u8; 4] = [255, 90, 80, 255];

/// Every image of an evaluation.
pub struct Rendered {
    pub views: Vec<(String, Camera, ViewImages)>,
    pub figure: Vec<(String, Camera, ViewImages)>,
}

/// Renders the head views and the figure views at `size` pixels.
pub fn render_all(input: &EvalInput, eval: &Evaluation, size: u32) -> Rendered {
    let scene = Scene::new(input, eval.frame.unit, &eval.measured_skin);
    // Depth is shaded over a sphere of one head width round the target.
    let head_radius = eval.frame.unit;
    let views = eval
        .cameras
        .iter()
        .map(|(n, c)| {
            let imgs = raster::render(&scene, c, size, raster::depth_range(c, head_radius));
            (n.clone(), *c, imgs)
        })
        .collect();
    let figure = raster::figure_views(input)
        .into_iter()
        .map(|(n, c)| {
            let r = super::norm(super::sub(c.target, c.position)) * (raster::FOV_DEG.to_radians() / 2.0).sin() / 1.05;
            let imgs = raster::render(&scene, &c, size, raster::depth_range(&c, r));
            (n, c, imgs)
        })
        .collect();
    Rendered { views, figure }
}

fn mark_colour(kind: &str) -> [u8; 4] {
    match kind {
        "junction" => [255, 150, 30, 255],
        "collar" => [40, 220, 255, 255],
        "proud" => [255, 230, 40, 255],
        "sharp" => [240, 70, 230, 255],
        _ => [255, 50, 50, 255],
    }
}

/// The clay image, resized to `size`, with the evaluation's markers (occlusion read from the
/// render's full-size depth buffer `zbuf`, `zsize` pixels square).
pub fn annotate(img: &TextureImage, zsize: u32, cam: &Camera, zbuf: &[f32], eval: &Evaluation, size: u32) -> TextureImage {
    let mut out = resize(img, size, size);
    let (w, h) = (size, size);
    let k = f64::from(zsize) / f64::from(size);
    let ts = (size / 512).max(1);
    let tol = 0.004 * super::norm(super::sub(cam.target, cam.position)) as f32 + 0.002;
    let mut placed: Vec<(i64, i64)> = Vec::new();
    for m in &eval.marks {
        let Some((px, depth)) = cam.project(m.point, w, h) else { continue };
        let (x, y) = (px[0].round() as i64, px[1].round() as i64);
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
            continue;
        }
        let (zx, zy) = (((x as f64 + 0.5) * k) as u32, ((y as f64 + 0.5) * k) as u32);
        let z = zbuf[(zy.min(zsize - 1) * zsize + zx.min(zsize - 1)) as usize];
        let visible = (depth as f32) <= z + tol;
        let c = mark_colour(m.kind);
        if visible {
            fill_disc(&mut out, x, y, 6, [0, 0, 0, 255]);
            fill_disc(&mut out, x, y, 4, c);
            // Labels only for visible marks, kept apart.
            if placed.iter().all(|p| (p.0 - x).abs() > 60 * ts as i64 || (p.1 - y).abs() > 14 * ts as i64) {
                let label = m.label.to_uppercase();
                let tw = text_width(&label, ts) as i64;
                let tx = (x + 8).min(w as i64 - tw - 2).max(0);
                fill_rect(&mut out, tx - 1, y - 5 * ts as i64, tx + tw + 1, y + 4 * ts as i64, [0, 0, 0, 150]);
                draw_text(&mut out, tx, y - 4 * ts as i64, &label, ts, c);
                placed.push((x, y));
            }
        } else {
            draw_ring(&mut out, x, y, 5, c);
        }
    }
    out
}

/// The silhouette pass with the measured outline's hull (green) and notches (red).
pub fn silhouette_panel(img: &TextureImage, eval: &Evaluation, view: &str) -> TextureImage {
    let mut out = img.clone();
    let Some(o) = eval.outlines.iter().find(|o| o.view == view) else { return out };
    let k = f64::from(img.width) / f64::from(o.size.max(1));
    let n = o.hull.len();
    for i in 0..n {
        let (a, b) = (o.hull[i], o.hull[(i + 1) % n]);
        draw_line(&mut out, (a[0] * k) as i64, (a[1] * k) as i64, (b[0] * k) as i64, (b[1] * k) as i64, [60, 190, 90, 255]);
    }
    for (p, d) in &o.notches {
        let (x, y) = ((p[0] * k) as i64, (p[1] * k) as i64);
        fill_disc(&mut out, x, y, 6, [230, 40, 40, 255]);
        draw_text(&mut out, x + 9, y - 4, &format!("{d:.3}"), 2, [230, 40, 40, 255]);
    }
    out
}

/// The front depth image with the relief lines drawn where they were read.
pub fn depth_panel(img: &TextureImage, cam: &Camera, eval: &Evaluation) -> TextureImage {
    let mut out = img.clone();
    let colours = [[255, 120, 40, 255], [60, 200, 255, 255]];
    for (k, (_, up, samples)) in eval.relief.iter().enumerate() {
        let mut prev: Option<(i64, i64)> = None;
        for (lat, fwd, _) in samples {
            let f = if fwd.is_nan() { 0.0 } else { *fwd };
            let p = super::model_point(&eval.frame, [*lat, *up, f]);
            let q = cam.project(p, img.width, img.height).map(|q| (q.0[0] as i64, q.0[1] as i64));
            if let (Some(a), Some(b)) = (prev, q) {
                if !fwd.is_nan() {
                    draw_line(&mut out, a.0, a.1, b.0, b.1, colours[k % 2]);
                }
            }
            prev = if fwd.is_nan() { None } else { q };
        }
    }
    out
}

/// Plots the relief profiles: lateral position across, forward up.
pub fn relief_plot(eval: &Evaluation, size: u32) -> TextureImage {
    let mut img = TextureImage::new(size, size);
    fill(&mut img, PANEL_BG);
    let colours = [[255, 120, 40, 255], [60, 200, 255, 255]];
    let all: Vec<f64> = eval.relief.iter().flat_map(|r| r.2.iter().map(|s| s.1)).filter(|v| !v.is_nan()).collect();
    if all.is_empty() {
        draw_text(&mut img, 10, 10, "NO RELIEF (NO FACE SURFACE)", 2, DIM);
        return img;
    }
    let (lo, hi) = (all.iter().copied().fold(f64::MAX, f64::min), all.iter().copied().fold(f64::MIN, f64::max));
    let (lo, hi) = (lo - 0.05, hi + 0.05);
    let m = 40.0;
    let sz = f64::from(size);
    let x_of = |lat: f64| m + (lat + 0.7) / 1.4 * (sz - 2.0 * m);
    let y_of = |f: f64| sz - m - (f - lo) / (hi - lo) * (sz - 2.0 * m);
    // Grid every 0.1 head widths.
    let mut g = (lo * 10.0).ceil() / 10.0;
    while g <= hi {
        let y = y_of(g) as i64;
        draw_line(&mut img, m as i64, y, (sz - m) as i64, y, [50, 54, 62, 255]);
        draw_text(&mut img, 2, y - 3, &format!("{g:.1}"), 1, DIM);
        g += 0.1;
    }
    for lat in [-0.5, 0.0, 0.5] {
        let x = x_of(lat) as i64;
        draw_line(&mut img, x, m as i64, x, (sz - m) as i64, [50, 54, 62, 255]);
        draw_text(&mut img, x - 10, (sz - m + 6.0) as i64, &format!("{lat:.1}"), 1, DIM);
    }
    for (k, (name, _, samples)) in eval.relief.iter().enumerate() {
        let c = colours[k % 2];
        let mut prev: Option<(i64, i64)> = None;
        for (lat, fwd, eye) in samples {
            if fwd.is_nan() {
                prev = None;
                continue;
            }
            let p = (x_of(*lat) as i64, y_of(*fwd) as i64);
            if let Some(a) = prev {
                draw_line(&mut img, a.0, a.1, p.0, p.1, c);
            }
            if *eye {
                fill_disc(&mut img, p.0, p.1, 2, [255, 255, 255, 255]);
            }
            prev = Some(p);
        }
        draw_text(&mut img, m as i64, 6 + 18 * k as i64, &format!("{} LINE", name.to_uppercase()), 2, c);
    }
    draw_text(&mut img, (sz / 2.0 - 140.0) as i64, (sz - 14.0) as i64, "LAT (HW) ACROSS, FWD (HW) UP; WHITE: EYE", 1, DIM);
    img
}

fn fmt(v: Option<f64>) -> String {
    match v {
        None => "-".into(),
        Some(x) if x.abs() >= 100.0 => format!("{x:.0}"),
        Some(x) if x.abs() >= 10.0 => format!("{x:.1}"),
        Some(x) => format!("{x:.3}"),
    }
}

fn band(c: &Checked) -> String {
    match c.threshold {
        None => String::new(),
        Some(t) => {
            let short = |v: f64| {
                let t = fmt(Some(v));
                if t.contains('.') {
                    t.trim_end_matches('0').trim_end_matches('.').to_string()
                } else {
                    t
                }
            };
            let lo = if t.low.is_finite() { short(t.low) } else { "-INF".into() };
            let hi = if t.high.is_finite() { short(t.high) } else { "INF".into() };
            if (t.low - t.high).abs() < 1e-12 {
                format!("={lo}")
            } else {
                format!("{lo}..{hi}")
            }
        }
    }
}

/// A row key shortened for the table (`junction.` to `junc.`, `silhouette.` to `sil.`, ...).
pub fn short_key(key: &str) -> String {
    key.replace("validity.", "").replace("junction.", "junc.").replace("silhouette.", "sil.").replace("valley_", "").replace("three_quarter", "3q")
}

/// The informative rows worth a line on the sheet (the rest are in the JSON).
fn table_informative(key: &str, value: Option<f64>) -> bool {
    if key.starts_with("validity.figure") {
        return value.unwrap_or(0.0) > 0.0;
    }
    key.starts_with("sharpness.")
        || (key.starts_with("eye.") && (key.contains(".proud_") || key.ends_with("rim_coverage")))
        || key.ends_with(".inflections")
        || key.ends_with(".negative_space_hw2")
        || key.ends_with("muzzle_waist_hw")
        || key.ends_with("hausdorff_to_baseline_hw")
}

/// Text lines `(text, colour)` of the measure table.
pub fn table_lines(eval: &Evaluation) -> Vec<(String, [u8; 4])> {
    let s = &eval.json["summary"];
    let mut lines: Vec<(String, [u8; 4])> = Vec::new();
    let colour_of = |ok: bool| if ok { PASS } else { FAIL };
    lines.push((format!("VERDICT: {}", s["verdict"].as_str().unwrap_or("")).to_uppercase(), TEXT));
    let v = &s["validity"];
    lines.push((
        format!("VALIDITY: {}  ({}/{} PASS)", v["result"].as_str().unwrap_or("").to_uppercase(), v["passing"], v["gated"]),
        colour_of(v["result"] == "pass"),
    ));
    let c = &s["coherence"];
    lines.push((
        format!("COHERENCE: SCORE {:.2}  ({}/{} PASS)", c["score"].as_f64().unwrap_or(0.0), c["passing"], c["gated"]),
        colour_of(c["coherent"] == true),
    ));
    let ch = &s["checks"];
    let flag = |k: &str| if ch[k] == true { "YES" } else { "NO" };
    lines.push((
        format!(
            "CHECKS: VALID {} RECOGNISABLE {} ATTACHED {} INTEGRATED {} MATCHING {}",
            flag("valid"),
            flag("recognisable"),
            flag("attached"),
            flag("integrated"),
            flag("matching")
        ),
        TEXT,
    ));
    // The failing checks by subject (worst first), not every failing row.
    let mut subjects: Vec<(String, f64)> =
        c["check_scores"].as_object().into_iter().flatten().filter_map(|(k, v)| v.as_f64().filter(|x| *x < 1.0).map(|x| (k.clone(), x))).collect();
    subjects.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    for (k, sc) in subjects.iter().take(12) {
        lines.push((format!("  FAILS {} ({:.2})", k.to_uppercase(), sc), FAIL));
    }
    if subjects.len() > 12 {
        lines.push((format!("  ... AND {} MORE CHECKS", subjects.len() - 12), FAIL));
    }
    let m = &s["match"];
    let mtext = match m["result"].as_str() {
        Some("no reference") => "MATCH: NO REFERENCE".to_string(),
        Some(r) => format!("MATCH: {}  ({}/{} PASS)", r.to_uppercase(), m["passing"], m["gated"]),
        None => "MATCH: -".into(),
    };
    lines.push((
        mtext,
        if m["result"] == "fail" {
            FAIL
        } else if m["result"] == "pass" {
            PASS
        } else {
            DIM
        },
    ));
    for f in m["failing"].as_array().into_iter().flatten() {
        lines.push((format!("  FAILS {}", f.as_str().unwrap_or("")).to_uppercase(), FAIL));
    }
    lines.push((String::new(), TEXT));
    for (title, gate) in [
        ("VALIDITY (V)", Gate::Validity),
        ("ATTACHED (A)", Gate::Attached),
        ("INTEGRATED (I)", Gate::Integrated),
        ("MATCH (M)", Gate::Match),
        ("REPORTED (NOT GATED)", Gate::Informative),
    ] {
        let rows: Vec<&Checked> =
            eval.rows.iter().filter(|r| r.gate() == gate).filter(|r| gate != Gate::Informative || table_informative(&r.row.key, r.row.value)).collect();
        if rows.is_empty() {
            continue;
        }
        lines.push((format!("-- {title} --"), DIM));
        for r in rows {
            let colour = match r.pass {
                Some(true) => PASS,
                Some(false) => FAIL,
                None => DIM,
            };
            let mark = match r.pass {
                Some(true) => "OK  ",
                Some(false) => "FAIL",
                None => "    ",
            };
            let key = short_key(&r.row.key).to_uppercase();
            let key = if key.len() > 38 { key[key.len() - 38..].to_string() } else { key };
            lines.push((format!("{mark} {key:<38} {:>8} {}", fmt(r.row.value), band(r)), colour));
        }
    }
    lines
}

/// The table as an image `width` wide (two columns of text when they fit).
pub fn table_panel(eval: &Evaluation, width: u32) -> TextureImage {
    let lines = table_lines(eval);
    let scale = 2u32;
    let line_h = 9 * scale as i64;
    let col_chars = 64usize;
    let col_w = text_width(&"M".repeat(col_chars), scale) as i64 + 16;
    let columns = ((width as i64 - 16) / col_w).max(1) as usize;
    let per_col = lines.len().div_ceil(columns);
    let height = (per_col as i64 * line_h + 24) as u32;
    let mut img = TextureImage::new(width, height);
    fill(&mut img, PANEL_BG);
    for (i, (text, c)) in lines.iter().enumerate() {
        let (col, row) = (i / per_col, i % per_col);
        let t: String = text.chars().take(col_chars).collect();
        draw_text(&mut img, 10 + col as i64 * col_w, 12 + row as i64 * line_h, &t, scale, *c);
    }
    img
}

/// The one-page sheet, tiles `panel` pixels square.
pub fn sheet(eval: &Evaluation, r: &Rendered, matched: Option<(&str, &TextureImage)>, panel: u32) -> Result<TextureImage> {
    let get = |n: &str| r.views.iter().find(|v| v.0 == n);
    let mut tiles: Vec<Tile> = Vec::new();
    let size = panel;
    let fit = |img: &TextureImage| resize(img, size, size);
    let blank = || {
        let mut b = TextureImage::new(size, size);
        fill(&mut b, PANEL_BG);
        b
    };
    let marked = |name: &str| get(name).map(|(_, c, im)| annotate(&im.clay, im.clay.width, c, &im.zbuf, eval, size));
    for name in ["front", "three_quarter", "side", "elevated", "top"] {
        match marked(name) {
            Some(img) => tiles.push(Tile { image: img, label: format!("clay {}", name.replace('_', " ")) }),
            None => tiles.push(Tile { image: blank(), label: format!("{name}: none") }),
        }
    }
    match (matched, marked("three_quarter_right")) {
        (Some((label, img)), _) => tiles.push(Tile { image: fit(img), label: label.to_string() }),
        (None, Some(img)) => tiles.push(Tile { image: img, label: "clay three quarter right".into() }),
        _ => tiles.push(Tile { image: blank(), label: "none".into() }),
    }
    if let Some((_, _, im)) = get("three_quarter") {
        tiles.push(Tile { image: fit(&im.curvature), label: "curvature 3/4 (convex warm, concave cool)".into() });
        tiles.push(Tile { image: fit(&im.reflection), label: "reflection 3/4 (zebra)".into() });
        tiles.push(Tile { image: fit(&im.planes), label: "planes 3/4 (flat per triangle)".into() });
    }
    if let Some((_, c, im)) = get("front") {
        tiles.push(Tile { image: fit(&depth_panel(&im.depth, c, eval)), label: "depth front + relief lines".into() });
    }
    if let Some((_, _, im)) = get("side") {
        tiles.push(Tile { image: fit(&silhouette_panel(&im.silhouette, eval, "side")), label: "silhouette side: hull, notches (hw)".into() });
    }
    tiles.push(Tile { image: relief_plot(eval, size), label: "relief profiles (front)".into() });
    let s = &eval.json["summary"];
    let title = format!(
        "{} - {} - validity {}, coherence {:.2}, match {}",
        eval.json["label"].as_str().unwrap_or(""),
        s["verdict"].as_str().unwrap_or(""),
        s["validity"]["result"].as_str().unwrap_or(""),
        s["coherence"]["score"].as_f64().unwrap_or(0.0),
        s["match"]["result"].as_str().unwrap_or("")
    );
    let grid = contact_sheet(&tiles, 3, &title)?;
    let table = table_panel(eval, grid.width);
    let mut out = extend_down(&grid, table.height, PANEL_BG);
    blit(&mut out, &table, 0, grid.height);
    Ok(out)
}

/// A grid of every view and pass (`passes.png`).
pub fn passes_sheet(r: &Rendered, tile: u32) -> Result<TextureImage> {
    let mut tiles = Vec::new();
    for (n, _, im) in r.views.iter().chain(r.figure.iter()) {
        for (p, img) in [
            ("clay", &im.clay),
            ("planes", &im.planes),
            ("curvature", &im.curvature),
            ("reflection", &im.reflection),
            ("depth", &im.depth),
            ("silhouette", &im.silhouette),
        ] {
            tiles.push(Tile { image: resize(img, tile, tile), label: format!("{} {p}", n.replace('_', " ")) });
        }
    }
    contact_sheet(&tiles, 6, "every view and pass")
}

/// A short summary block (lines) of an evaluation JSON for comparison sheets.
pub fn summary_lines(j: &Value) -> Vec<(String, [u8; 4])> {
    let s = &j["summary"];
    let mut out = vec![
        (j["label"].as_str().unwrap_or("").to_uppercase(), TEXT),
        (format!("CLASS: {}", s["class"].as_str().unwrap_or("")).to_uppercase(), TEXT),
        (format!("VALIDITY {}", s["validity"]["result"].as_str().unwrap_or("").to_uppercase()), if s["validity"]["result"] == "pass" { PASS } else { FAIL }),
        (
            format!("COHERENCE {:.2} ({}/{})", s["coherence"]["score"].as_f64().unwrap_or(0.0), s["coherence"]["passing"], s["coherence"]["gated"]),
            if s["coherence"]["coherent"] == true { PASS } else { FAIL },
        ),
    ];
    let mut subjects: Vec<(String, f64)> =
        s["coherence"]["check_scores"].as_object().into_iter().flatten().filter_map(|(k, v)| v.as_f64().filter(|x| *x < 1.0).map(|x| (k.clone(), x))).collect();
    subjects.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    for (k, sc) in subjects.iter().take(16) {
        out.push((format!(" X {} {:.2}", k.to_uppercase(), sc), FAIL));
    }
    for f in s["validity"]["failing"].as_array().into_iter().flatten().take(6) {
        out.push((format!(" X {}", f.as_str().unwrap_or("")).to_uppercase(), FAIL));
    }
    out
}

/// Text block image.
pub fn text_block(lines: &[(String, [u8; 4])], width: u32, scale: u32) -> TextureImage {
    let line_h = 9 * scale as i64;
    let mut img = TextureImage::new(width, (lines.len() as i64 * line_h + 16) as u32);
    fill(&mut img, PANEL_BG);
    let max_chars = ((width as i64 - 12) / (6 * scale as i64)).max(1) as usize;
    for (i, (t, c)) in lines.iter().enumerate() {
        let t: String = t.chars().take(max_chars).collect();
        draw_text(&mut img, 6, 8 + i as i64 * line_h, &t, scale, *c);
    }
    img
}

/// Box-filter resize.
pub fn resize(img: &TextureImage, w: u32, h: u32) -> TextureImage {
    if (img.width, img.height) == (w, h) {
        return img.clone();
    }
    let mut out = TextureImage::new(w, h);
    for y in 0..h {
        let y0 = (u64::from(y) * u64::from(img.height) / u64::from(h)) as u32;
        let y1 = (((u64::from(y) + 1) * u64::from(img.height)).div_ceil(u64::from(h)) as u32).min(img.height).max(y0 + 1);
        for x in 0..w {
            let x0 = (u64::from(x) * u64::from(img.width) / u64::from(w)) as u32;
            let x1 = (((u64::from(x) + 1) * u64::from(img.width)).div_ceil(u64::from(w)) as u32).min(img.width).max(x0 + 1);
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for sy in y0..y1.min(img.height) {
                for sx in x0..x1.min(img.width) {
                    let i = ((sy * img.width + sx) * 4) as usize;
                    for (k, a) in acc.iter_mut().enumerate() {
                        *a += u32::from(img.rgba[i + k]);
                    }
                    n += 1;
                }
            }
            let o = ((y * w + x) * 4) as usize;
            #[allow(clippy::needless_range_loop)]
            for k in 0..4 {
                out.rgba[o + k] = (acc[k] / n.max(1)) as u8;
            }
        }
    }
    out
}
