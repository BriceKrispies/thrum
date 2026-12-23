//! Diagnostic images. Every function returns a new `RgbaImage`; nothing here reads or writes files.

use image::imageops::FilterType;
use image::{Rgba, RgbaImage};

use crate::mask::Mask;
use crate::metrics::LandmarkError;
use crate::set::{Annotation, AnnotationKind};

const BACKGROUND: Rgba<u8> = Rgba([20, 20, 24, 255]);
const BLACK: Rgba<u8> = Rgba([0, 0, 0, 255]);
const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);
const LANDMARK: Rgba<u8> = Rgba([255, 220, 0, 255]);
const CONTOUR: Rgba<u8> = Rgba([0, 220, 255, 255]);
const GUIDE: Rgba<u8> = Rgba([255, 0, 255, 255]);
const BOUNDARY: Rgba<u8> = Rgba([255, 140, 0, 255]);
const REGION: Rgba<u8> = Rgba([0, 255, 90, 255]);
const ERROR_LINE: Rgba<u8> = Rgba([255, 60, 60, 255]);
const PROJECTED: Rgba<u8> = Rgba([0, 200, 255, 255]);
const GUTTER: u32 = 4;
const GUTTER_COLOR: Rgba<u8> = Rgba([60, 60, 66, 255]);

/// Coordinates are clamped to this magnitude before line drawing, so a bogus annotation cannot
/// make a line run for an unbounded number of steps.
const COORD_LIMIT: f32 = (1 << 20) as f32;

/// Silhouette difference. Dark background; light grey where both masks cover the pixel; red
/// where only the reference does (the model is missing material); blue where only the model
/// does (excess). Boundary pixels of each mask are drawn brighter. Sized to the reference.
pub fn diff_image(reference: &Mask, model: &Mask) -> RgbaImage {
    let reference_boundary = reference.boundary_mask();
    let model_boundary = model.boundary_mask();
    RgbaImage::from_fn(reference.width, reference.height, |x, y| {
        let (r, m) = (reference.get(x, y), model.get(x, y));
        let edge = reference_boundary.get(x, y) || model_boundary.get(x, y);
        let color = match (r, m) {
            (true, true) => {
                if edge {
                    [245, 245, 245]
                } else {
                    [150, 150, 150]
                }
            }
            (true, false) => {
                if reference_boundary.get(x, y) {
                    [255, 140, 140]
                } else {
                    [220, 40, 40]
                }
            }
            (false, true) => {
                if model_boundary.get(x, y) {
                    [130, 180, 255]
                } else {
                    [40, 90, 230]
                }
            }
            (false, false) => [20, 20, 24],
        };
        Rgba([color[0], color[1], color[2], 255])
    })
}

/// The reference blended over the model render at `opacity` (clamped to [0, 1]). The reference
/// is resized with nearest-neighbour sampling when its size differs. Output has the model's size.
pub fn overlay(model_img: &RgbaImage, reference_img: &RgbaImage, opacity: f32) -> RgbaImage {
    let (w, h) = model_img.dimensions();
    let resized;
    let reference = if reference_img.dimensions() == (w, h) {
        reference_img
    } else {
        resized = image::imageops::resize(reference_img, w, h, FilterType::Nearest);
        &resized
    };
    let a = opacity.clamp(0.0, 1.0);
    RgbaImage::from_fn(w, h, |x, y| {
        let (m, r) = (model_img.get_pixel(x, y), reference.get_pixel(x, y));
        let mix = |i: usize| (m[i] as f32 * (1.0 - a) + r[i] as f32 * a).round() as u8;
        Rgba([mix(0), mix(1), mix(2), 255])
    })
}

/// Two images side by side on a dark background, the taller one setting the height.
pub fn side_by_side(a: &RgbaImage, b: &RgbaImage) -> RgbaImage {
    let mut out = RgbaImage::from_pixel(a.width() + b.width(), a.height().max(b.height()), BACKGROUND);
    image::imageops::overlay(&mut out, a, 0, 0);
    image::imageops::overlay(&mut out, b, i64::from(a.width()), 0);
    out
}

/// Draws annotations onto `img` in place. Landmarks are small crosses. Contours, guides,
/// boundaries and regions are 1 px polylines in distinct colours. Closed contours and regions
/// are closed. Annotation coordinates are pixels in the image.
pub fn draw_annotations(img: &mut RgbaImage, annotations: &[Annotation]) {
    for a in annotations {
        match &a.kind {
            AnnotationKind::Landmark { pos, .. } => cross(img, *pos, 4.0, LANDMARK),
            AnnotationKind::Contour { points, closed } => polyline(img, points, *closed, CONTOUR),
            AnnotationKind::Guide { points } => polyline(img, points, false, GUIDE),
            AnnotationKind::Boundary { points, .. } => polyline(img, points, false, BOUNDARY),
            AnnotationKind::Region { points, .. } => polyline(img, points, true, REGION),
        }
    }
}

/// Draws a line from each reference landmark to its projected position, with a cross at the
/// projection. Errors without a projection are skipped.
pub fn draw_landmark_errors(img: &mut RgbaImage, errors: &[LandmarkError]) {
    for e in errors {
        if let Some(projected) = e.projected_px {
            line(img, e.reference_px, projected, ERROR_LINE);
            cross(img, projected, 3.0, PROJECTED);
        }
    }
}

/// Tiles in a grid of `cols` columns, each tile labelled in its top-left corner. Cells are as
/// large as the largest tile. The grid has a 4 px gutter on every side and between cells, so
/// for `n` tiles of size `tw` x `th` in `cols` columns the sheet is
/// `cols * tw + (cols + 1) * 4` wide by `rows * th + (rows + 1) * 4` high, with
/// `rows = ceil(n / cols)` (at least one row).
pub fn contact_sheet(tiles: &[(String, RgbaImage)], cols: u32) -> RgbaImage {
    let cols = cols.max(1);
    let n = tiles.len() as u32;
    let rows = n.div_ceil(cols).max(1);
    let cell_w = tiles.iter().map(|(_, t)| t.width()).max().unwrap_or(0);
    let cell_h = tiles.iter().map(|(_, t)| t.height()).max().unwrap_or(0);
    let width = cols * cell_w + (cols + 1) * GUTTER;
    let height = rows * cell_h + (rows + 1) * GUTTER;
    let mut sheet = RgbaImage::from_pixel(width, height, GUTTER_COLOR);
    for (i, (label, tile)) in tiles.iter().enumerate() {
        let i = i as u32;
        let (col, row) = (i % cols, i / cols);
        let x = GUTTER + col * (cell_w + GUTTER);
        let y = GUTTER + row * (cell_h + GUTTER);
        image::imageops::overlay(&mut sheet, tile, i64::from(x), i64::from(y));
        draw_label(&mut sheet, x, y, label);
    }
    sheet
}

/// Sets a pixel if it lies inside the image.
fn plot(img: &mut RgbaImage, x: i64, y: i64, color: Rgba<u8>) {
    if let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) {
        if x < img.width() && y < img.height() {
            img.put_pixel(x, y, color);
        }
    }
}

fn fill(img: &mut RgbaImage, x: i64, y: i64, w: i64, h: i64, color: Rgba<u8>) {
    for dy in 0..h {
        for dx in 0..w {
            plot(img, x + dx, y + dy, color);
        }
    }
}

/// Bresenham line between two continuous points, rounded to pixels.
fn line(img: &mut RgbaImage, a: [f32; 2], b: [f32; 2], color: Rgba<u8>) {
    let clamp = |v: f32| v.clamp(-COORD_LIMIT, COORD_LIMIT).round() as i64;
    let (mut x0, mut y0) = (clamp(a[0]), clamp(a[1]));
    let (x1, y1) = (clamp(b[0]), clamp(b[1]));
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        plot(img, x0, y0, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn polyline(img: &mut RgbaImage, points: &[[f32; 2]], closed: bool, color: Rgba<u8>) {
    for pair in points.windows(2) {
        line(img, pair[0], pair[1], color);
    }
    if closed && points.len() >= 2 {
        if let (Some(first), Some(last)) = (points.first(), points.last()) {
            line(img, *last, *first, color);
        }
    }
}

fn cross(img: &mut RgbaImage, at: [f32; 2], arm: f32, color: Rgba<u8>) {
    line(img, [at[0] - arm, at[1]], [at[0] + arm, at[1]], color);
    line(img, [at[0], at[1] - arm], [at[0], at[1] + arm], color);
}

/// Draws a label on a black plate at (x, y), in the 5x7 font.
pub fn draw_label(img: &mut RgbaImage, x: u32, y: u32, label: &str) {
    const SCALE: i64 = 2;
    let (x, y) = (i64::from(x), i64::from(y));
    let plate_w = label.chars().count() as i64 * 6 * SCALE + 2 * SCALE;
    let plate_h = 7 * SCALE + 2 * SCALE;
    fill(img, x, y, plate_w, plate_h, BLACK);
    draw_text(img, x + SCALE, y + SCALE, label, SCALE, WHITE);
}

/// Draws `text` in the 5x7 font at `scale` pixels per font pixel, in `color`, with no plate.
pub fn draw_text_scaled(img: &mut RgbaImage, x: i64, y: i64, text: &str, scale: i64, color: Rgba<u8>) {
    draw_text(img, x, y, text, scale, color);
}

/// Width in pixels of `text` in the 5x7 font at `scale`.
pub fn text_width(text: &str, scale: i64) -> i64 {
    text.chars().count() as i64 * 6 * scale
}

fn draw_text(img: &mut RgbaImage, x: i64, y: i64, text: &str, scale: i64, color: Rgba<u8>) {
    for (i, c) in text.to_uppercase().chars().enumerate() {
        let gx = x + i as i64 * 6 * scale;
        for (row, bits) in glyph(c).iter().enumerate() {
            for (col, bit) in bits.bytes().enumerate() {
                if bit == b'1' {
                    fill(img, gx + col as i64 * scale, y + row as i64 * scale, scale, scale, color);
                }
            }
        }
    }
}

/// 5x7 glyph rows, top to bottom; `1` is ink. Covers A-Z, 0-9, space and `_ - . : ; , /( ) ' %
/// + = > < ? ! #`.
/// Anything else draws a hollow box.
fn glyph(c: char) -> [&'static str; 7] {
    match c {
        'A' => ["01110", "10001", "10001", "11111", "10001", "10001", "10001"],
        'B' => ["11110", "10001", "10001", "11110", "10001", "10001", "11110"],
        'C' => ["01110", "10001", "10000", "10000", "10000", "10001", "01110"],
        'D' => ["11100", "10010", "10001", "10001", "10001", "10010", "11100"],
        'E' => ["11111", "10000", "10000", "11110", "10000", "10000", "11111"],
        'F' => ["11111", "10000", "10000", "11110", "10000", "10000", "10000"],
        'G' => ["01110", "10001", "10000", "10111", "10001", "10001", "01111"],
        'H' => ["10001", "10001", "10001", "11111", "10001", "10001", "10001"],
        'I' => ["01110", "00100", "00100", "00100", "00100", "00100", "01110"],
        'J' => ["00111", "00010", "00010", "00010", "00010", "10010", "01100"],
        'K' => ["10001", "10010", "10100", "11000", "10100", "10010", "10001"],
        'L' => ["10000", "10000", "10000", "10000", "10000", "10000", "11111"],
        'M' => ["10001", "11011", "10101", "10101", "10001", "10001", "10001"],
        'N' => ["10001", "10001", "11001", "10101", "10011", "10001", "10001"],
        'O' => ["01110", "10001", "10001", "10001", "10001", "10001", "01110"],
        'P' => ["11110", "10001", "10001", "11110", "10000", "10000", "10000"],
        'Q' => ["01110", "10001", "10001", "10001", "10101", "10010", "01101"],
        'R' => ["11110", "10001", "10001", "11110", "10100", "10010", "10001"],
        'S' => ["01111", "10000", "10000", "01110", "00001", "00001", "11110"],
        'T' => ["11111", "00100", "00100", "00100", "00100", "00100", "00100"],
        'U' => ["10001", "10001", "10001", "10001", "10001", "10001", "01110"],
        'V' => ["10001", "10001", "10001", "10001", "10001", "01010", "00100"],
        'W' => ["10001", "10001", "10001", "10101", "10101", "10101", "01010"],
        'X' => ["10001", "10001", "01010", "00100", "01010", "10001", "10001"],
        'Y' => ["10001", "10001", "01010", "00100", "00100", "00100", "00100"],
        'Z' => ["11111", "00001", "00010", "00100", "01000", "10000", "11111"],
        '0' => ["01110", "10001", "10011", "10101", "11001", "10001", "01110"],
        '1' => ["00100", "01100", "00100", "00100", "00100", "00100", "01110"],
        '2' => ["01110", "10001", "00001", "00010", "00100", "01000", "11111"],
        '3' => ["11111", "00010", "00100", "00010", "00001", "10001", "01110"],
        '4' => ["00010", "00110", "01010", "10010", "11111", "00010", "00010"],
        '5' => ["11111", "10000", "11110", "00001", "00001", "10001", "01110"],
        '6' => ["00110", "01000", "10000", "11110", "10001", "10001", "01110"],
        '7' => ["11111", "00001", "00010", "00100", "01000", "01000", "01000"],
        '8' => ["01110", "10001", "10001", "01110", "10001", "10001", "01110"],
        '9' => ["01110", "10001", "10001", "01111", "00001", "00010", "01100"],
        ' ' => ["00000"; 7],
        '_' => ["00000", "00000", "00000", "00000", "00000", "00000", "11111"],
        '-' => ["00000", "00000", "00000", "11111", "00000", "00000", "00000"],
        '.' => ["00000", "00000", "00000", "00000", "00000", "01100", "01100"],
        ':' => ["00000", "01100", "01100", "00000", "01100", "01100", "00000"],
        ';' => ["00000", "01100", "01100", "00000", "01100", "00100", "01000"],
        ',' => ["00000", "00000", "00000", "00000", "01100", "00100", "01000"],
        '/' => ["00001", "00010", "00010", "00100", "01000", "01000", "10000"],
        '(' => ["00010", "00100", "01000", "01000", "01000", "00100", "00010"],
        ')' => ["01000", "00100", "00010", "00010", "00010", "00100", "01000"],
        '\'' => ["00100", "00100", "01000", "00000", "00000", "00000", "00000"],
        '%' => ["11001", "11001", "00010", "00100", "01000", "10011", "10011"],
        '+' => ["00000", "00100", "00100", "11111", "00100", "00100", "00000"],
        '=' => ["00000", "00000", "11111", "00000", "11111", "00000", "00000"],
        '>' => ["01000", "00100", "00010", "00001", "00010", "00100", "01000"],
        '<' => ["00010", "00100", "01000", "10000", "01000", "00100", "00010"],
        '?' => ["01110", "10001", "00001", "00010", "00100", "00000", "00100"],
        '!' => ["00100", "00100", "00100", "00100", "00100", "00000", "00100"],
        '#' => ["01010", "01010", "11111", "01010", "11111", "01010", "01010"],
        _ => ["11111", "10001", "10001", "10001", "10001", "10001", "11111"],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_sheet_dimensions_for_five_tiles_in_three_columns() {
        let tiles: Vec<(String, RgbaImage)> = (0..5).map(|i| (format!("tile {i}"), RgbaImage::from_pixel(10, 8, Rgba([i * 40, 0, 0, 255])))).collect();
        let sheet = contact_sheet(&tiles, 3);
        // 3 columns of 10 px, 4 px gutters on the outside and between: 3*10 + 4*4 = 46.
        // 2 rows of 8 px, 3 gutters: 2*8 + 3*4 = 28.
        assert_eq!(sheet.dimensions(), (46, 28));
    }

    #[test]
    fn contact_sheet_handles_no_tiles() {
        let sheet = contact_sheet(&[], 3);
        assert_eq!(sheet.dimensions(), (16, 8));
    }

    #[test]
    fn diff_image_colours_reference_only_red_and_model_only_blue() {
        let reference = Mask::from_polygon(8, 8, &[[0.0, 0.0], [4.0, 0.0], [4.0, 8.0], [0.0, 8.0]]);
        let model = Mask::from_polygon(8, 8, &[[2.0, 0.0], [8.0, 0.0], [8.0, 8.0], [2.0, 8.0]]);
        let img = diff_image(&reference, &model);
        // Pixel (1, 4) is interior and reference-only.
        let red = img.get_pixel(1, 4);
        assert!(red[0] > red[2], "reference-only pixel should be red, got {red:?}");
        // Pixel (6, 4) is interior and model-only.
        let blue = img.get_pixel(6, 4);
        assert!(blue[2] > blue[0], "model-only pixel should be blue, got {blue:?}");
    }

    #[test]
    fn overlay_blends_and_matches_model_size() {
        let model = RgbaImage::from_pixel(4, 4, Rgba([0, 0, 0, 255]));
        let reference = RgbaImage::from_pixel(2, 2, Rgba([200, 200, 200, 255]));
        let out = overlay(&model, &reference, 0.5);
        assert_eq!(out.dimensions(), (4, 4));
        assert_eq!(out.get_pixel(0, 0)[0], 100);
    }
}
