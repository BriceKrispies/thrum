//! CPU image composition: contact sheets, side-by-side comparisons and labels.
//! Works on plain RGBA8 [`TextureImage`]s, so it needs no GPU.

use thrum_gen_core::{OntogenError, Result, TextureImage};

/// Largest side of a contact sheet, in pixels.
pub const MAX_SHEET_SIDE: u64 = 16384;
/// Largest contact sheet, in pixels.
pub const MAX_SHEET_PIXELS: u64 = 256_000_000;

/// 5×7 bitmap glyphs for labels. Each row is 5 bits, most significant bit on the left.
fn glyph(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '~' => [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x0C, 0x04, 0x08],
        ' ' => [0; 7],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

fn put(img: &mut TextureImage, x: i64, y: i64, rgba: [u8; 4]) {
    if x < 0 || y < 0 || x >= img.width as i64 || y >= img.height as i64 {
        return;
    }
    let i = ((y as u32 * img.width + x as u32) * 4) as usize;
    img.rgba[i..i + 4].copy_from_slice(&rgba);
}

/// Pixel width of `text` at the given integer scale.
pub fn text_width(text: &str, scale: u32) -> u32 {
    text.chars().count() as u32 * 6 * scale
}

/// Draw `text` with its top-left corner at `(x, y)`.
pub fn draw_text(img: &mut TextureImage, x: i64, y: i64, text: &str, scale: u32, rgba: [u8; 4]) {
    let s = scale.max(1) as i64;
    for (ci, c) in text.chars().enumerate() {
        let g = glyph(c);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..5i64 {
                if (*bits as i64) & (0x10 >> col) != 0 {
                    for dy in 0..s {
                        for dx in 0..s {
                            put(img, x + (ci as i64 * 6 + col) * s + dx, y + row as i64 * s + dy, rgba);
                        }
                    }
                }
            }
        }
    }
}

/// Alpha-blend `rgba` over the pixel at `(x, y)`; outside the image is ignored.
pub fn blend(img: &mut TextureImage, x: i64, y: i64, rgba: [u8; 4]) {
    if x < 0 || y < 0 || x >= img.width as i64 || y >= img.height as i64 {
        return;
    }
    let i = ((y as u32 * img.width + x as u32) * 4) as usize;
    let a = u32::from(rgba[3]);
    #[allow(clippy::needless_range_loop)]
    for c in 0..3 {
        let old = u32::from(img.rgba[i + c]);
        img.rgba[i + c] = ((u32::from(rgba[c]) * a + old * (255 - a) + 127) / 255) as u8;
    }
    img.rgba[i + 3] = 255;
}

/// Blend a filled rectangle covering `x0..x1` x `y0..y1` (exclusive upper bounds).
pub fn fill_rect(img: &mut TextureImage, x0: i64, y0: i64, x1: i64, y1: i64, rgba: [u8; 4]) {
    for y in y0.max(0)..y1.min(img.height as i64) {
        for x in x0.max(0)..x1.min(img.width as i64) {
            blend(img, x, y, rgba);
        }
    }
}

/// Blend a 1 px line from `(x0, y0)` to `(x1, y1)` (Bresenham).
pub fn draw_line(img: &mut TextureImage, x0: i64, y0: i64, x1: i64, y1: i64, rgba: [u8; 4]) {
    let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
    let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
    let (mut x, mut y, mut err) = (x0, y0, dx + dy);
    // The cap keeps a line that starts far outside the image cheap and finite.
    for _ in 0..(dx + dy.abs() + 2).min(1 << 16) {
        blend(img, x, y, rgba);
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

/// Blend a filled disc of radius `r` centred on pixel `(cx, cy)`.
pub fn fill_disc(img: &mut TextureImage, cx: i64, cy: i64, r: i64, rgba: [u8; 4]) {
    for y in -r..=r {
        for x in -r..=r {
            if x * x + y * y <= r * r {
                blend(img, cx + x, cy + y, rgba);
            }
        }
    }
}

/// Blend a 1 px ring of outer radius `r` centred on pixel `(cx, cy)`.
pub fn draw_ring(img: &mut TextureImage, cx: i64, cy: i64, r: i64, rgba: [u8; 4]) {
    let inner = (r - 1).max(0);
    for y in -r..=r {
        for x in -r..=r {
            let d = x * x + y * y;
            if d <= r * r && d > inner * inner {
                blend(img, cx + x, cy + y, rgba);
            }
        }
    }
}

/// `img` with `extra` rows of `rgba` appended below it.
pub fn extend_down(img: &TextureImage, extra: u32, rgba: [u8; 4]) -> TextureImage {
    let mut out = TextureImage::new(img.width, img.height + extra);
    fill(&mut out, rgba);
    out.rgba[..img.rgba.len()].copy_from_slice(&img.rgba);
    out
}

pub fn fill(img: &mut TextureImage, rgba: [u8; 4]) {
    for px in img.rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&rgba);
    }
}

/// Copy `src` into `dst` with its top-left corner at `(x, y)`, clipping at the edges.
pub fn blit(dst: &mut TextureImage, src: &TextureImage, x: u32, y: u32) {
    for row in 0..src.height {
        let dy = y + row;
        if dy >= dst.height {
            break;
        }
        let w = src.width.min(dst.width.saturating_sub(x));
        if w == 0 {
            break;
        }
        let s = (row * src.width * 4) as usize;
        let d = ((dy * dst.width + x) * 4) as usize;
        dst.rgba[d..d + (w * 4) as usize].copy_from_slice(&src.rgba[s..s + (w * 4) as usize]);
    }
}

/// One tile of a contact sheet.
pub struct Tile {
    pub image: TextureImage,
    pub label: String,
}

struct SheetLayout {
    columns: u64,
    tile_w: u64,
    tile_h: u64,
    scale: u64,
    label_h: u64,
    gap: u64,
    title_h: u64,
    width: u64,
    height: u64,
}

fn layout(tile_w: u32, tile_h: u32, count: usize, columns: u32, has_title: bool) -> Result<SheetLayout> {
    let columns = u64::from(columns.max(1));
    let (tile_w, tile_h) = (u64::from(tile_w.max(1)), u64::from(tile_h.max(1)));
    let scale = (tile_w / 220).clamp(1, 4);
    let label_h = 11 * scale;
    let gap = 4 * scale;
    let title_h = if has_title { 14 * scale } else { 0 };
    let rows = (count as u64).div_ceil(columns).max(1);
    let width = columns * tile_w + (columns + 1) * gap;
    let height = title_h + rows * (tile_h + label_h) + (rows + 1) * gap;
    if width > MAX_SHEET_SIDE || height > MAX_SHEET_SIDE || width * height > MAX_SHEET_PIXELS {
        return Err(OntogenError::new(
            "render.sheet_too_large",
            format!(
                "a {width}x{height} contact sheet exceeds the limits of {MAX_SHEET_SIDE} pixels on a side and {} megapixels in total",
                MAX_SHEET_PIXELS / 1_000_000
            ),
        )
        .subject(format!("{width}x{height}"))
        .hint("render smaller tiles, fewer tiles, or use more columns"));
    }
    Ok(SheetLayout { columns, tile_w, tile_h, scale, label_h, gap, title_h, width, height })
}

/// The size a contact sheet of `count` tiles of at most `tile_w` x `tile_h` pixels would have,
/// or `render.sheet_too_large`. Lets callers refuse before rendering any tile.
pub fn sheet_size(tile_w: u32, tile_h: u32, count: usize, columns: u32, has_title: bool) -> Result<(u32, u32)> {
    let l = layout(tile_w, tile_h, count, columns, has_title)?;
    Ok((l.width as u32, l.height as u32))
}

/// Lay tiles out on a grid with `columns` columns, a label strip under each tile and a title bar.
/// Fails with `render.sheet_too_large` when the sheet would exceed 16384 pixels on a side or 256 megapixels.
pub fn contact_sheet(tiles: &[Tile], columns: u32, title: &str) -> Result<TextureImage> {
    let tile_w = tiles.iter().map(|t| t.image.width).max().unwrap_or(1);
    let tile_h = tiles.iter().map(|t| t.image.height).max().unwrap_or(1);
    let l = layout(tile_w, tile_h, tiles.len(), columns, !title.is_empty())?;
    let (scale, gap, label_h, title_h, columns) = (l.scale as u32, l.gap as u32, l.label_h as u32, l.title_h as u32, l.columns as u32);
    let (tile_w, tile_h) = (l.tile_w as u32, l.tile_h as u32);
    let mut sheet = TextureImage::new(l.width as u32, l.height as u32);
    fill(&mut sheet, [24, 26, 30, 255]);
    if !title.is_empty() {
        draw_text(&mut sheet, gap as i64, (gap / 2 + scale) as i64, title, scale, [235, 235, 235, 255]);
    }
    for (i, t) in tiles.iter().enumerate() {
        let (col, row) = (i as u32 % columns, i as u32 / columns);
        let x = gap + col * (tile_w + gap);
        let y = title_h + gap + row * (tile_h + label_h + gap);
        blit(&mut sheet, &t.image, x + (tile_w - t.image.width) / 2, y);
        draw_text(&mut sheet, x as i64 + scale as i64, (y + tile_h + 2 * scale) as i64, &t.label, scale, [200, 205, 215, 255]);
    }
    Ok(sheet)
}
