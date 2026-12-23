//! GLB container framing and a minimal base64 decoder for data URIs.
use crate::GltfError;

const MAGIC: u32 = 0x4654_6C67;
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;

/// Assemble a GLB: JSON chunk padded with spaces, BIN chunk padded with zeros.
pub fn assemble(json: &[u8], bin: &[u8]) -> Vec<u8> {
    let json_pad = (4 - json.len() % 4) % 4;
    let bin_pad = (4 - bin.len() % 4) % 4;
    let json_len = json.len() + json_pad;
    let bin_len = bin.len() + bin_pad;
    let total = 12 + 8 + json_len + 8 + bin_len;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_len as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(json);
    out.extend(std::iter::repeat_n(b' ', json_pad));
    out.extend_from_slice(&(bin_len as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
    out.extend_from_slice(bin);
    out.extend(std::iter::repeat_n(0u8, bin_pad));
    out
}

fn u32_at(b: &[u8], o: usize) -> Result<u32, GltfError> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| GltfError::Malformed("truncated GLB".into()))
}

/// Split a GLB (or accept plain glTF JSON text) into its JSON text and optional BIN chunk.
pub fn split(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), GltfError> {
    if !bytes.starts_with(b"glTF") {
        return Ok((bytes, None));
    }
    let version = u32_at(bytes, 4)?;
    if version != 2 {
        return Err(GltfError::Unsupported(format!("GLB container version {version}")));
    }
    let total = u32_at(bytes, 8)? as usize;
    if total > bytes.len() {
        return Err(GltfError::Malformed(format!("GLB declares {total} bytes but only {} are present", bytes.len())));
    }
    let mut off = 12;
    let mut json = None;
    let mut bin = None;
    while off + 8 <= total {
        let len = u32_at(bytes, off)? as usize;
        let kind = u32_at(bytes, off + 4)?;
        let start = off + 8;
        let end = start.checked_add(len).filter(|e| *e <= total).ok_or_else(|| GltfError::Malformed("GLB chunk overruns file".into()))?;
        let body = &bytes[start..end];
        match kind {
            CHUNK_JSON if json.is_none() => json = Some(body),
            CHUNK_BIN if bin.is_none() => bin = Some(body),
            _ => {}
        }
        off = end;
    }
    let json = json.ok_or_else(|| GltfError::Malformed("GLB has no JSON chunk".into()))?;
    Ok((json, bin))
}

/// Decode standard base64 (padding optional, whitespace ignored).
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

/// Decode a `data:` URI payload (base64 only).
pub fn data_uri(uri: &str) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix("data:")?;
    let (head, body) = rest.split_once(',')?;
    if !head.ends_with(";base64") {
        return None;
    }
    base64_decode(body)
}
