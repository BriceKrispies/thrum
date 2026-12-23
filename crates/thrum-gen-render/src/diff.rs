//! Tolerant image comparison. Rendered pixels are not bit-identical across drivers, so regression
//! checks compare statistics instead of bytes.

use serde::{Deserialize, Serialize};
use thrum_gen_core::TextureImage;

/// A pixel counts as different when some channel differs by more than this (2/255).
pub const DIFF_PIXEL_THRESHOLD: f32 = 2.0 / 255.0;

/// Statistics of the difference between two images, channel values in 0..1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageDiff {
    /// Mean absolute difference over all texels and all four channels.
    pub mean_abs: f32,
    /// Largest absolute difference of any channel.
    pub max_abs: f32,
    /// Share of texels where some channel differs by more than the threshold.
    pub differing_fraction: f32,
}

/// Compares two images with the default per-pixel threshold ([`DIFF_PIXEL_THRESHOLD`]).
/// Images of different sizes are maximally different.
pub fn image_diff(a: &TextureImage, b: &TextureImage) -> ImageDiff {
    image_diff_with_threshold(a, b, DIFF_PIXEL_THRESHOLD)
}

pub fn image_diff_with_threshold(a: &TextureImage, b: &TextureImage, threshold: f32) -> ImageDiff {
    if a.width != b.width || a.height != b.height || a.rgba.len() != b.rgba.len() {
        return ImageDiff { mean_abs: 1.0, max_abs: 1.0, differing_fraction: 1.0 };
    }
    let texels = a.rgba.len() / 4;
    if texels == 0 {
        return ImageDiff { mean_abs: 0.0, max_abs: 0.0, differing_fraction: 0.0 };
    }
    let mut sum = 0u64;
    let mut max = 0u8;
    let mut differing = 0usize;
    for (pa, pb) in a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)) {
        let mut pixel_max = 0u8;
        for (x, y) in pa.iter().zip(pb) {
            let d = x.abs_diff(*y);
            sum += u64::from(d);
            pixel_max = pixel_max.max(d);
        }
        max = max.max(pixel_max);
        if f32::from(pixel_max) / 255.0 > threshold {
            differing += 1;
        }
    }
    ImageDiff { mean_abs: sum as f32 / (texels as f32 * 4.0 * 255.0), max_abs: f32::from(max) / 255.0, differing_fraction: differing as f32 / texels as f32 }
}
