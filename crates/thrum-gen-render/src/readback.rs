//! Copying a rendered texture back to the CPU: row alignment and mapping.

use crate::lighting::{linear_to_srgb, srgb_to_linear};
use thrum_gen_core::{OntogenError, Result};

/// Bytes per row of an RGBA8 image of `width` texels once padded to the copy alignment.
pub fn padded_bytes_per_row(width: u32) -> u32 {
    (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
}

/// Removes the per-row padding of a texture-to-buffer copy, giving tightly packed RGBA8 rows.
pub fn strip_row_padding(padded: &[u8], width: u32, height: u32, padded_bytes_per_row: u32) -> Result<Vec<u8>> {
    let row = width as usize * 4;
    let stride = padded_bytes_per_row as usize;
    if stride < row {
        return Err(OntogenError::new("render.readback_failed", format!("row stride {stride} is smaller than the {row} bytes of a {width}-texel row")));
    }
    let needed = if height == 0 { 0 } else { stride * (height as usize - 1) + row };
    if padded.len() < needed {
        return Err(OntogenError::new(
            "render.readback_failed",
            format!("readback buffer holds {} bytes but {width}x{height} at stride {stride} needs {needed}", padded.len()),
        ));
    }
    let mut out = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        out.extend_from_slice(&padded[y * stride..y * stride + row]);
    }
    Ok(out)
}

/// Maps `buffer` for reading, waits for the GPU, copies the tight pixel rows out and unmaps.
/// The copy into `buffer` must already be submitted.
pub fn map_and_collect(device: &wgpu::Device, buffer: &wgpu::Buffer, width: u32, height: u32, padded_bytes_per_row: u32) -> Result<Vec<u8>> {
    let fail = |what: &str, detail: String| OntogenError::new("render.readback_failed", format!("{what}: {detail}"));
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| fail("waiting for the GPU", e.to_string()))?;
    match rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(fail("mapping the readback buffer", e.to_string())),
        Err(e) => return Err(fail("mapping callback never ran", e.to_string())),
    }
    let result = match slice.get_mapped_range() {
        Ok(view) => strip_row_padding(&view, width, height, padded_bytes_per_row),
        Err(e) => Err(fail("reading the mapped range", e.to_string())),
    };
    buffer.unmap();
    result
}

/// Averages `factor` x `factor` blocks of an sRGB-encoded RGBA8 image, in linear light with alpha
/// weighting (the colour of transparent texels does not tint their neighbours). Opaque flat areas
/// come back unchanged. Plain arithmetic in a fixed order, so the result is deterministic.
pub fn box_downsample_srgb(rgba: &[u8], width: u32, height: u32, factor: u32) -> Vec<u8> {
    let (out_w, out_h) = ((width / factor) as usize, (height / factor) as usize);
    let (width, factor) = (width as usize, factor as usize);
    let decode: Vec<f32> = (0..256).map(|i| srgb_to_linear(i as f32 / 255.0)).collect();
    let samples = (factor * factor) as f32;
    let mut out = Vec::with_capacity(out_w * out_h * 4);
    for oy in 0..out_h {
        for ox in 0..out_w {
            let (mut sum, mut alpha) = ([0.0f32; 3], 0.0f32);
            for dy in 0..factor {
                for dx in 0..factor {
                    let i = ((oy * factor + dy) * width + ox * factor + dx) * 4;
                    let a = f32::from(rgba[i + 3]) / 255.0;
                    for c in 0..3 {
                        sum[c] += decode[usize::from(rgba[i + c])] * a;
                    }
                    alpha += a;
                }
            }
            for s in sum {
                let linear = if alpha > 0.0 { s / alpha } else { 0.0 };
                out.push((linear_to_srgb(linear.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8);
            }
            out.push(((alpha / samples) * 255.0 + 0.5) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_buffer_is_an_error_not_a_panic() {
        let err = strip_row_padding(&[0u8; 100], 64, 2, 256).expect_err("too short");
        assert_eq!(err.code, "render.readback_failed");
    }
}
