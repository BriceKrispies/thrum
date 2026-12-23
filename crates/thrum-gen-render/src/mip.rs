//! CPU mip chain generation with a box filter in the correct colour space.

use crate::lighting::{linear_to_srgb, srgb_to_linear};
use thrum_gen_core::TextureImage;

/// Number of levels down to 1x1.
pub fn mip_count(width: u32, height: u32) -> u32 {
    32 - width.max(height).max(1).leading_zeros()
}

/// Dimensions of the next level.
pub fn next_level_size(width: u32, height: u32) -> (u32, u32) {
    ((width / 2).max(1), (height / 2).max(1))
}

/// The full chain, level 0 first (a copy of `image`). Each level averages the source texels it
/// covers. With `srgb` the colour channels are averaged in linear light and re-encoded; alpha and
/// linear textures are averaged as stored.
pub fn generate_mips(image: &TextureImage, srgb: bool) -> Vec<TextureImage> {
    let mut levels = vec![image.clone()];
    let decode: Vec<f32> = (0..256u32).map(|v| if srgb { srgb_to_linear(v as f32 / 255.0) } else { v as f32 }).collect();
    loop {
        let prev = &levels[levels.len() - 1];
        if prev.width <= 1 && prev.height <= 1 {
            break;
        }
        let (nw, nh) = next_level_size(prev.width, prev.height);
        let mut out = TextureImage::new(nw, nh);
        for y in 0..nh {
            let sy0 = y * prev.height / nh;
            let sy1 = ((y + 1) * prev.height).div_ceil(nh).max(sy0 + 1).min(prev.height);
            for x in 0..nw {
                let sx0 = x * prev.width / nw;
                let sx1 = ((x + 1) * prev.width).div_ceil(nw).max(sx0 + 1).min(prev.width);
                let mut sum = [0.0f32; 4];
                let mut count = 0.0f32;
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let i = ((sy * prev.width + sx) * 4) as usize;
                        for (c, acc) in sum.iter_mut().enumerate() {
                            let v = prev.rgba[i + c];
                            *acc += if c < 3 { decode[v as usize] } else { f32::from(v) };
                        }
                        count += 1.0;
                    }
                }
                let o = ((y * nw + x) * 4) as usize;
                for (c, total) in sum.iter().enumerate() {
                    let avg = total / count;
                    let encoded = if srgb && c < 3 { linear_to_srgb(avg) * 255.0 } else { avg };
                    out.rgba[o + c] = (encoded + 0.5).floor().clamp(0.0, 255.0) as u8;
                }
            }
        }
        levels.push(out);
    }
    levels
}
