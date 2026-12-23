//! Binary masks and the pixel operations the metrics are built on.
//!
//! Pixel `(x, y)` covers the continuous square `[x, x+1) x [y, y+1)`, so its centre is
//! `(x + 0.5, y + 0.5)`. Bounding boxes are inclusive pixel indices `[x0, y0, x1, y1]`.

use std::path::Path;

use image::{Rgba, RgbaImage};

use crate::set::{AnnotationKind, MaskSource, ReferenceView};
use crate::ReferenceError;

/// Luma threshold for File masks and silhouette images: foreground where luma > 127.
const LUMA_THRESHOLD: u8 = 127;

/// A row-major binary mask. Pixels outside the mask read as background.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub width: u32,
    pub height: u32,
    pub data: Vec<bool>,
}

impl Mask {
    /// An all-background mask.
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, data: vec![false; width as usize * height as usize] }
    }

    fn index(&self, x: u32, y: u32) -> usize {
        y as usize * self.width as usize + x as usize
    }

    /// Foreground test. Coordinates outside the mask read as background.
    pub fn get(&self, x: u32, y: u32) -> bool {
        x < self.width && y < self.height && self.data.get(self.index(x, y)).copied().unwrap_or(false)
    }

    /// Sets one pixel. Writes outside the mask are ignored.
    pub fn set(&mut self, x: u32, y: u32, value: bool) {
        if x < self.width && y < self.height {
            let i = self.index(x, y);
            if let Some(slot) = self.data.get_mut(i) {
                *slot = value;
            }
        }
    }

    /// Foreground where alpha > `threshold`.
    pub fn from_alpha(img: &RgbaImage, threshold: u8) -> Mask {
        let (width, height) = img.dimensions();
        Mask { width, height, data: img.pixels().map(|p| p[3] > threshold).collect() }
    }

    /// Foreground where the pixel differs from `color` by more than `tolerance` in any channel.
    pub fn from_background(img: &RgbaImage, color: [u8; 3], tolerance: u8) -> Mask {
        let (width, height) = img.dimensions();
        let data = img.pixels().map(|p| (0..3).any(|c| p[c].abs_diff(color[c]) > tolerance)).collect();
        Mask { width, height, data }
    }

    /// Foreground where luma > `threshold`, using the BT.601 weights. Alpha is ignored.
    pub fn from_luma(img: &RgbaImage, threshold: u8) -> Mask {
        let (width, height) = img.dimensions();
        Mask { width, height, data: img.pixels().map(|p| luma(p) > threshold).collect() }
    }

    /// Even-odd scanline fill of a polygon. A pixel is inside when its centre is.
    /// Fewer than three points give an empty mask.
    pub fn from_polygon(width: u32, height: u32, points: &[[f32; 2]]) -> Mask {
        let mut mask = Mask::new(width, height);
        if points.len() < 3 {
            return mask;
        }
        let edges: Vec<([f32; 2], [f32; 2])> = points.iter().zip(points.iter().cycle().skip(1)).map(|(a, b)| (*a, *b)).collect();
        for y in 0..height {
            let yc = y as f32 + 0.5;
            let mut crossings: Vec<f32> = edges
                .iter()
                .filter(|(a, b)| (a[1] <= yc && yc < b[1]) || (b[1] <= yc && yc < a[1]))
                .map(|(a, b)| a[0] + (yc - a[1]) * (b[0] - a[0]) / (b[1] - a[1]))
                .collect();
            crossings.sort_by(f32::total_cmp);
            for span in crossings.chunks_exact(2) {
                let (xa, xb) = (span[0], span[1]);
                for x in 0..width {
                    if (xa..xb).contains(&(x as f32 + 0.5)) {
                        mask.set(x, y, true);
                    }
                }
            }
        }
        mask
    }

    /// Applies the view's mask source to its image. `base_dir` resolves File masks.
    /// The image must match the view's size.
    pub fn for_view(view: &ReferenceView, image: &RgbaImage, base_dir: &Path) -> Result<Mask, ReferenceError> {
        let expected = (view.width, view.height);
        let found = image.dimensions();
        if found != expected {
            return Err(ReferenceError::SizeMismatch { expected, found });
        }
        match &view.mask {
            MaskSource::Alpha { threshold } => Ok(Mask::from_alpha(image, *threshold)),
            MaskSource::Background { color, tolerance } => Ok(Mask::from_background(image, *color, *tolerance)),
            MaskSource::Contour { annotation } => {
                let named = view.annotations.iter().find(|a| a.id == *annotation).ok_or_else(|| ReferenceError::UnknownAnnotation(annotation.clone()))?;
                match &named.kind {
                    AnnotationKind::Contour { points, closed: true } => Ok(Mask::from_polygon(view.width, view.height, points)),
                    _ => Err(ReferenceError::Invalid(format!("mask annotation `{annotation}` is not a closed contour"))),
                }
            }
            MaskSource::File { path } => {
                let mask_image = image::open(base_dir.join(path))?.to_rgba8();
                if mask_image.dimensions() != expected {
                    return Err(ReferenceError::SizeMismatch { expected, found: mask_image.dimensions() });
                }
                Ok(Mask::from_luma(&mask_image, LUMA_THRESHOLD))
            }
        }
    }

    /// Number of foreground pixels.
    pub fn area(&self) -> u32 {
        self.foreground().count() as u32
    }

    /// Inclusive bounding box `[x0, y0, x1, y1]` of the foreground, or `None` when empty.
    pub fn bbox(&self) -> Option<[u32; 4]> {
        self.foreground().fold(None, |acc, (x, y)| {
            Some(match acc {
                None => [x, y, x, y],
                Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
            })
        })
    }

    /// Mean of the foreground pixel centres, or `None` when empty.
    pub fn centroid(&self) -> Option<[f32; 2]> {
        let (mut sx, mut sy, mut n) = (0f64, 0f64, 0u64);
        for (x, y) in self.foreground() {
            sx += x as f64 + 0.5;
            sy += y as f64 + 0.5;
            n += 1;
        }
        if n == 0 {
            None
        } else {
            Some([(sx / n as f64) as f32, (sy / n as f64) as f32])
        }
    }

    /// Foreground pixels with a 4-neighbour that is background or lies off the image.
    pub fn boundary(&self) -> Vec<[u32; 2]> {
        self.foreground()
            .filter(|&(x, y)| {
                x == 0
                    || y == 0
                    || x + 1 >= self.width
                    || y + 1 >= self.height
                    || !self.get(x - 1, y)
                    || !self.get(x + 1, y)
                    || !self.get(x, y - 1)
                    || !self.get(x, y + 1)
            })
            .map(|(x, y)| [x, y])
            .collect()
    }

    /// Distance in pixels from every pixel to the nearest boundary pixel, computed with the
    /// two-pass 3-4 chamfer transform (weights 3 orthogonal, 4 diagonal, divided by 3). The
    /// result is approximate, within a few percent of the Euclidean distance. Boundary pixels
    /// are 0. Returns all `f32::INFINITY` when the mask has no boundary.
    pub fn distance_field(&self) -> Vec<f32> {
        const UNSET: u32 = u32::MAX / 4;
        let (w, h) = (self.width as usize, self.height as usize);
        let mut d = vec![UNSET; w * h];
        for [x, y] in self.boundary() {
            d[y as usize * w + x as usize] = 0;
        }
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let mut best = d[i];
                if x > 0 {
                    best = best.min(d[i - 1] + 3);
                }
                if y > 0 {
                    best = best.min(d[i - w] + 3);
                    if x > 0 {
                        best = best.min(d[i - w - 1] + 4);
                    }
                    if x + 1 < w {
                        best = best.min(d[i - w + 1] + 4);
                    }
                }
                d[i] = best;
            }
        }
        for y in (0..h).rev() {
            for x in (0..w).rev() {
                let i = y * w + x;
                let mut best = d[i];
                if x + 1 < w {
                    best = best.min(d[i + 1] + 3);
                }
                if y + 1 < h {
                    best = best.min(d[i + w] + 3);
                    if x + 1 < w {
                        best = best.min(d[i + w + 1] + 4);
                    }
                    if x > 0 {
                        best = best.min(d[i + w - 1] + 4);
                    }
                }
                d[i] = best;
            }
        }
        d.into_iter().map(|v| if v >= UNSET { f32::INFINITY } else { v as f32 / 3.0 }).collect()
    }

    /// Nearest-neighbour resampling: maps `src_rect` of `self` onto `dst_rect` of a new
    /// `width` x `height` mask. Rectangles are `[x0, y0, x1, y1]` in continuous pixel
    /// coordinates with exclusive ends. Output pixels outside `dst_rect` are background.
    pub fn resampled(&self, src_rect: [f32; 4], dst_rect: [f32; 4], width: u32, height: u32) -> Mask {
        let mut out = Mask::new(width, height);
        let [sx0, sy0, sx1, sy1] = src_rect;
        let [dx0, dy0, dx1, dy1] = dst_rect;
        let (dw, dh) = (dx1 - dx0, dy1 - dy0);
        if dw <= 0.0 || dh <= 0.0 {
            return out;
        }
        for y in 0..height {
            for x in 0..width {
                let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                if !(dx0..dx1).contains(&cx) || !(dy0..dy1).contains(&cy) {
                    continue;
                }
                let sx = sx0 + (cx - dx0) / dw * (sx1 - sx0);
                let sy = sy0 + (cy - dy0) / dh * (sy1 - sy0);
                if sx < 0.0 || sy < 0.0 {
                    continue;
                }
                out.set(x, y, self.get(sx.floor() as u32, sy.floor() as u32));
            }
        }
        out
    }

    /// White on black.
    pub fn to_image(&self) -> RgbaImage {
        RgbaImage::from_fn(self.width, self.height, |x, y| if self.get(x, y) { Rgba([255, 255, 255, 255]) } else { Rgba([0, 0, 0, 255]) })
    }

    /// Foreground pixel coordinates in row-major order.
    pub fn foreground(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        let (w, h) = (self.width, self.height);
        (0..h).flat_map(move |y| (0..w).map(move |x| (x, y))).filter(move |&(x, y)| self.get(x, y))
    }

    /// The boundary pixels as a mask of their own.
    pub(crate) fn boundary_mask(&self) -> Mask {
        let mut out = Mask::new(self.width, self.height);
        for [x, y] in self.boundary() {
            out.set(x, y, true);
        }
        out
    }
}

fn luma(p: &Rgba<u8>) -> u8 {
    ((299 * p[0] as u32 + 587 * p[1] as u32 + 114 * p[2] as u32) / 1000) as u8
}

#[cfg(test)]
pub(crate) fn rect_mask(width: u32, height: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> Mask {
    let mut m = Mask::new(width, height);
    for y in y0..y1 {
        for x in x0..x1 {
            m.set(x, y, true);
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polygon_rectangle_has_expected_area_and_bbox() {
        let m = Mask::from_polygon(10, 10, &[[2.0, 2.0], [7.0, 2.0], [7.0, 6.0], [2.0, 6.0]]);
        assert_eq!(m.area(), 20);
        assert_eq!(m.bbox(), Some([2, 2, 6, 5]));
    }

    #[test]
    fn boundary_distance_of_shifted_square() {
        // Two 10x10 squares offset by 5 px: the outline of each lies 5 px from the other's.
        let a = rect_mask(40, 40, 10, 10, 20, 20);
        let b = rect_mask(40, 40, 15, 10, 25, 20);
        let m = crate::metrics::silhouette_metrics(&a, &b).expect("same size");
        assert!((m.boundary_mean - 2.5).abs() < 0.2, "mean {}", m.boundary_mean);
        assert!((m.boundary_max - 5.0).abs() < 0.5, "max {}", m.boundary_max);
    }

    #[test]
    fn identical_masks_have_zero_boundary_distance() {
        let a = rect_mask(30, 30, 5, 5, 20, 25);
        let m = crate::metrics::silhouette_metrics(&a, &a).expect("same size");
        assert_eq!(m.boundary_mean, 0.0);
        assert_eq!(m.boundary_max, 0.0);
    }

    #[test]
    fn distance_field_is_zero_on_boundary_and_grows_inside() {
        let a = rect_mask(20, 20, 5, 5, 15, 15);
        let d = a.distance_field();
        assert_eq!(d[5 * 20 + 5], 0.0);
        // Foreground is x, y in 5..15, so the nearest boundary pixel to (10, 10) is 4 px away.
        assert!((d[10 * 20 + 10] - 4.0).abs() < 0.5);
    }

    #[test]
    fn resampled_maps_source_rect_onto_destination() {
        let src = rect_mask(10, 10, 0, 0, 5, 10);
        let out = src.resampled([0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 20.0, 20.0], 20, 20);
        assert!(out.get(2, 2));
        assert!(!out.get(15, 2));
    }
}
