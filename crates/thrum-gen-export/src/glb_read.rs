//! Shared GLB reading: container chunks, JSON helpers and bounds-checked accessor access.
//! Nothing here panics on malformed input.

use serde_json::Value;
use std::ops::Range;
use thrum_gen_core::Diagnostic;

pub const GLB_MAGIC: u32 = 0x4654_6C67;
pub const CHUNK_JSON: u32 = 0x4E4F_534A;
pub const CHUNK_BIN: u32 = 0x004E_4942;

pub const FLOAT: u32 = 5126;
pub const U8: u32 = 5121;
pub const U16: u32 = 5123;
pub const U32: u32 = 5125;

fn u32le(bytes: &[u8], at: usize) -> u32 {
    bytes.get(at..at + 4).and_then(|s| <[u8; 4]>::try_from(s).ok()).map(u32::from_le_bytes).unwrap_or(0)
}

/// Result of splitting a GLB file into its chunks.
pub struct Container {
    pub json: Option<Range<usize>>,
    pub bin: Option<Range<usize>>,
    pub problems: Vec<Diagnostic>,
}

/// Split GLB bytes into the JSON and BIN chunk ranges, collecting structural problems.
pub fn split_container(bytes: &[u8]) -> Container {
    let mut c = Container { json: None, bin: None, problems: Vec::new() };
    if bytes.len() < 12 {
        c.problems.push(Diagnostic::error("glb.header", format!("file is {} bytes, shorter than the 12-byte GLB header", bytes.len())));
        return c;
    }
    if u32le(bytes, 0) != GLB_MAGIC {
        c.problems.push(Diagnostic::error("glb.header", "magic is not `glTF`; this is not a GLB file"));
        return c;
    }
    let version = u32le(bytes, 4);
    if version != 2 {
        c.problems.push(Diagnostic::error("glb.header", format!("container version is {version}, expected 2")));
    }
    let declared = u32le(bytes, 8) as usize;
    if declared > bytes.len() {
        c.problems.push(Diagnostic::error("glb.header", format!("file is truncated: header declares {declared} bytes, file has {}", bytes.len())));
    } else if declared < bytes.len() {
        c.problems.push(Diagnostic::error("glb.header", format!("header declares {declared} bytes but the file has {} bytes", bytes.len())));
    }
    let end = declared.min(bytes.len());
    let mut off = 12usize;
    let mut idx = 0usize;
    while off < end {
        if end - off < 8 {
            c.problems.push(Diagnostic::error("glb.chunk", format!("{} trailing bytes do not form a chunk header", end - off)));
            break;
        }
        let clen = u32le(bytes, off) as usize;
        let ctype = u32le(bytes, off + 4);
        let start = off + 8;
        if clen > end - start {
            c.problems.push(Diagnostic::error("glb.chunk", format!("chunk {idx} declares {clen} bytes but only {} remain in the file", end - start)));
            break;
        }
        if clen % 4 != 0 {
            c.problems.push(Diagnostic::error("glb.chunk", format!("chunk {idx} length {clen} is not a multiple of 4")));
        }
        let range = start..start + clen;
        match (idx, ctype) {
            (0, CHUNK_JSON) => c.json = Some(range),
            (0, _) => c.problems.push(Diagnostic::error("glb.chunk", "the first chunk must be the JSON chunk")),
            (_, CHUNK_JSON) => c.problems.push(Diagnostic::error("glb.chunk", "a GLB holds exactly one JSON chunk")),
            (1, CHUNK_BIN) => c.bin = Some(range),
            (_, CHUNK_BIN) => c.problems.push(Diagnostic::error("glb.chunk", "the BIN chunk must be the second chunk")),
            _ => {}
        }
        off = start + clen;
        idx += 1;
    }
    if c.json.is_none() && !c.problems.iter().any(|d| d.code == "glb.chunk") {
        c.problems.push(Diagnostic::error("glb.chunk", "file has no JSON chunk"));
    }
    c
}

// ------------------------------------------------------------ json helpers

pub fn idx(v: &Value, key: &str) -> Option<usize> {
    v.get(key)?.as_u64().and_then(|n| usize::try_from(n).ok())
}

pub fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

pub fn as_idx(v: &Value) -> Option<usize> {
    v.as_u64().and_then(|n| usize::try_from(n).ok())
}

pub fn numbers(v: &Value, key: &str) -> Option<Vec<f64>> {
    let a = v.get(key)?.as_array()?;
    a.iter().map(Value::as_f64).collect()
}

// ----------------------------------------------------------------- accessors

pub fn comp_size(component_type: u32) -> Option<usize> {
    match component_type {
        5120 | 5121 => Some(1),
        5122 | 5123 => Some(2),
        5125 | 5126 => Some(4),
        _ => None,
    }
}

pub fn type_components(ty: &str) -> Option<usize> {
    match ty {
        "SCALAR" => Some(1),
        "VEC2" => Some(2),
        "VEC3" => Some(3),
        "VEC4" | "MAT2" => Some(4),
        "MAT3" => Some(9),
        "MAT4" => Some(16),
        _ => None,
    }
}

/// Where an accessor's elements live inside the BIN chunk.
#[derive(Clone, Debug)]
pub struct Layout {
    pub component_type: u32,
    pub components: usize,
    pub count: usize,
    pub start: usize,
    pub stride: usize,
    pub normalized: bool,
    pub component_size: usize,
    /// The accessor has no `bufferView`: every element reads as zero (any `sparse` data aside).
    pub zero_filled: bool,
}

/// Resolve accessor `index` to a byte layout, checking it lies inside its buffer view and the BIN chunk.
pub fn accessor_layout(json: &Value, bin_len: usize, index: usize) -> Result<Layout, String> {
    let acc = json.get("accessors").and_then(|a| a.get(index)).ok_or_else(|| format!("accessor {index} does not exist"))?;
    let component_type =
        acc.get("componentType").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).ok_or_else(|| format!("accessor {index} has no componentType"))?;
    let cs = comp_size(component_type).ok_or_else(|| format!("accessor {index} has unknown componentType {component_type}"))?;
    let ty = acc.get("type").and_then(Value::as_str).ok_or_else(|| format!("accessor {index} has no type"))?;
    let components = type_components(ty).ok_or_else(|| format!("accessor {index} has unknown type `{ty}`"))?;
    let count = idx(acc, "count").ok_or_else(|| format!("accessor {index} has no count"))?;
    if count == 0 {
        return Err(format!("accessor {index} has count 0"));
    }
    let normalized = acc.get("normalized").and_then(Value::as_bool).unwrap_or(false);
    let Some(view_index) = idx(acc, "bufferView") else {
        // Valid per the glTF spec: the accessor is initialised to zeros.
        return Ok(Layout { component_type, components, count, start: 0, stride: cs * components, normalized, component_size: cs, zero_filled: true });
    };
    let view = json.get("bufferViews").and_then(|a| a.get(view_index)).ok_or_else(|| format!("accessor {index} references missing bufferView {view_index}"))?;
    let buffer = idx(view, "buffer").ok_or_else(|| format!("bufferView {view_index} has no buffer"))?;
    if buffer != 0 {
        return Err(format!("bufferView {view_index} uses buffer {buffer}; only the GLB-stored buffer 0 is readable"));
    }
    let view_offset = idx(view, "byteOffset").unwrap_or(0);
    let view_len = idx(view, "byteLength").ok_or_else(|| format!("bufferView {view_index} has no byteLength"))?;
    let view_end = view_offset
        .checked_add(view_len)
        .filter(|&e| e <= bin_len)
        .ok_or_else(|| format!("bufferView {view_index} ({view_offset}+{view_len}) lies outside the {bin_len}-byte buffer"))?;
    let elem = cs * components;
    let stride = idx(view, "byteStride").unwrap_or(elem);
    if stride < elem {
        return Err(format!("bufferView {view_index} byteStride {stride} is smaller than the {elem}-byte element"));
    }
    let acc_offset = idx(acc, "byteOffset").unwrap_or(0);
    let start = view_offset.checked_add(acc_offset).ok_or_else(|| format!("accessor {index} offset overflows"))?;
    let last_end = stride
        .checked_mul(count - 1)
        .and_then(|n| n.checked_add(elem))
        .and_then(|n| n.checked_add(start))
        .ok_or_else(|| format!("accessor {index} extent overflows"))?;
    if last_end > view_end {
        return Err(format!("accessor {index} needs bytes up to {last_end} but bufferView {view_index} ends at {view_end}"));
    }
    Ok(Layout { component_type, components, count, start, stride, normalized, component_size: cs, zero_filled: false })
}

fn raw<const N: usize>(bin: &[u8], at: usize) -> [u8; N] {
    bin.get(at..at + N).and_then(|s| <[u8; N]>::try_from(s).ok()).unwrap_or([0; N])
}

/// All elements as floats, component-major per element; normalised integers are mapped to `0..1` / `-1..1`.
pub fn read_f64(bin: &[u8], l: &Layout) -> Vec<f64> {
    if l.zero_filled {
        return vec![0.0; l.count * l.components];
    }
    let mut out = Vec::with_capacity(l.count * l.components);
    for i in 0..l.count {
        let base = l.start + i * l.stride;
        for c in 0..l.components {
            let at = base + c * l.component_size;
            let v = match l.component_type {
                5126 => f32::from_le_bytes(raw::<4>(bin, at)) as f64,
                5121 => {
                    let v = raw::<1>(bin, at)[0] as f64;
                    if l.normalized {
                        v / 255.0
                    } else {
                        v
                    }
                }
                5120 => {
                    let v = raw::<1>(bin, at)[0] as i8 as f64;
                    if l.normalized {
                        (v / 127.0).max(-1.0)
                    } else {
                        v
                    }
                }
                5123 => {
                    let v = u16::from_le_bytes(raw::<2>(bin, at)) as f64;
                    if l.normalized {
                        v / 65535.0
                    } else {
                        v
                    }
                }
                5122 => {
                    let v = i16::from_le_bytes(raw::<2>(bin, at)) as f64;
                    if l.normalized {
                        (v / 32767.0).max(-1.0)
                    } else {
                        v
                    }
                }
                _ => u32::from_le_bytes(raw::<4>(bin, at)) as f64,
            };
            out.push(v);
        }
    }
    out
}

/// All elements of an unsigned-integer accessor as `u32` (other component types read as zero).
pub fn read_u32(bin: &[u8], l: &Layout) -> Vec<u32> {
    if l.zero_filled {
        return vec![0; l.count * l.components];
    }
    let mut out = Vec::with_capacity(l.count * l.components);
    for i in 0..l.count {
        let base = l.start + i * l.stride;
        for c in 0..l.components {
            let at = base + c * l.component_size;
            let v = match l.component_type {
                5121 => raw::<1>(bin, at)[0] as u32,
                5123 => u16::from_le_bytes(raw::<2>(bin, at)) as u32,
                5125 => u32::from_le_bytes(raw::<4>(bin, at)),
                _ => 0,
            };
            out.push(v);
        }
    }
    out
}

/// Byte range of buffer view `view` inside the BIN chunk, if it exists and fits.
pub fn view_range(json: &Value, bin_len: usize, view: usize) -> Option<Range<usize>> {
    let v = json.get("bufferViews")?.get(view)?;
    if idx(v, "buffer").unwrap_or(0) != 0 {
        return None;
    }
    let off = idx(v, "byteOffset").unwrap_or(0);
    let len = idx(v, "byteLength")?;
    let end = off.checked_add(len)?;
    (end <= bin_len).then_some(off..end)
}
