//! PNG encoding and decoding of RGBA8 texture images.

use thrum_gen_core::{OntogenError, Result, TextureImage};

fn encoding_error(e: png::EncodingError) -> OntogenError {
    OntogenError::new("png.encode", format!("PNG encoding failed: {e}"))
}

fn decoding_error(e: png::DecodingError) -> OntogenError {
    OntogenError::new("png.decode", format!("not a decodable PNG: {e}")).hint("the bytes must be a complete PNG file")
}

/// Encode an RGBA8 image as a PNG. Output is deterministic.
pub fn encode_png(image: &TextureImage) -> Result<Vec<u8>> {
    let expected = (image.width as usize).checked_mul(image.height as usize).and_then(|n| n.checked_mul(4));
    if image.width == 0 || image.height == 0 || expected != Some(image.rgba.len()) {
        return Err(OntogenError::new(
            "png.invalid_image",
            format!(
                "image is {}x{} with {} bytes of RGBA data; expected width*height*4 bytes and a non-zero size",
                image.width,
                image.height,
                image.rgba.len()
            ),
        )
        .hint("fill `rgba` with exactly width * height * 4 bytes, rows top to bottom"));
    }
    let mut out = Vec::with_capacity(image.rgba.len() / 2 + 64);
    {
        let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(encoding_error)?;
        writer.write_image_data(&image.rgba).map_err(encoding_error)?;
        writer.finish().map_err(encoding_error)?;
    }
    Ok(out)
}

/// Decode any PNG (grayscale, palette, RGB, RGBA, 1 to 16 bits) into RGBA8.
pub fn decode_png(bytes: &[u8]) -> Result<TextureImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(decoding_error)?;
    let size = reader.output_buffer_size().ok_or_else(|| OntogenError::new("png.decode", "PNG dimensions overflow the address space"))?;
    let mut buf = vec![0u8; size];
    let info = reader.next_frame(&mut buf).map_err(decoding_error)?;
    let data = buf.get(..info.buffer_size()).ok_or_else(|| OntogenError::new("png.decode", "PNG frame is larger than its buffer"))?;
    let pixels = (info.width as usize) * (info.height as usize);
    let mut rgba = Vec::with_capacity(pixels * 4);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(data),
        png::ColorType::Rgb => {
            for c in data.chunks_exact(3) {
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in data {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for c in data.chunks_exact(2) {
                rgba.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
        }
        png::ColorType::Indexed => {
            return Err(OntogenError::new("png.decode", "palette image was not expanded by the decoder"));
        }
    }
    if rgba.len() != pixels * 4 {
        return Err(OntogenError::new("png.decode", "decoded PNG data does not match its dimensions"));
    }
    Ok(TextureImage { width: info.width, height: info.height, rgba })
}
