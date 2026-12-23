//! CPU mip chain generation with a box filter, in the right colour space. Ported from
//! Ontogen's `mip.rs`: colour channels of sRGB images are averaged in linear light and
//! re-encoded; alpha and linear data are averaged as stored.
use crate::scene::TextureData;

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// The full chain, level 0 first (a copy of `image`), down to 1x1. `image` must hold
/// `width * height * 4` bytes with non-zero dimensions.
pub fn chain(image: &TextureData, srgb: bool) -> Vec<TextureData> {
    let mut levels = vec![image.clone()];
    let decode: Vec<f32> = (0..256u32).map(|v| if srgb { srgb_to_linear(v as f32 / 255.0) } else { v as f32 }).collect();
    loop {
        let Some(prev) = levels.last() else { break };
        if prev.width <= 1 && prev.height <= 1 {
            break;
        }
        let nw = (prev.width / 2).max(1);
        let nh = (prev.height / 2).max(1);
        let mut out = TextureData { width: nw, height: nh, rgba: vec![0; (nw * nh * 4) as usize] };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_length_matches_dimensions() {
        let img = TextureData { width: 8, height: 2, rgba: vec![0; 8 * 2 * 4] };
        let levels = chain(&img, false);
        let sizes: Vec<(u32, u32)> = levels.iter().map(|l| (l.width, l.height)).collect();
        assert_eq!(sizes, vec![(8, 2), (4, 1), (2, 1), (1, 1)]);
    }

    #[test]
    fn linear_average_of_a_checker_is_mid_grey() {
        let rgba = vec![0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255];
        let img = TextureData { width: 2, height: 2, rgba };
        let levels = chain(&img, false);
        let last = levels.last().map(|l| l.rgba.clone()).unwrap_or_default();
        assert_eq!(last.len(), 4);
        assert!((i32::from(last[0]) - 128).abs() <= 1);
    }
}
