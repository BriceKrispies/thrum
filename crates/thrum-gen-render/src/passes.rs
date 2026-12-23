//! What each pass kind does, and the id palette.

use crate::types::RenderPassKind;

/// Colour of an anatomy region of one creature in the Id pass, as 8-bit sRGB display values.
///
/// `creature_index` is the creature's position in `SceneRequest::creatures` (values above 255 share
/// colours with 255). The mapping is a multiplicative hash of `(creature_index << 16 | region) + 1`
/// modulo 2^24 with an odd multiplier, so it is injective over creature indices 0..255 and all
/// regions, never black (the Id background), and identical to the integer arithmetic in the shader.
pub fn id_color(creature_index: u32, region: u16) -> [u8; 3] {
    let key = ((creature_index.min(255) << 16) | u32::from(region)) + 1;
    let c = key.wrapping_mul(0x9E_3779) & 0xFF_FFFF;
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

/// Packed `0xRRGGBB` colours of the nine tissues, in `Tissue::index` order. The same table is in
/// `mesh.wgsl` between the `TISSUE PALETTE` markers; a unit test keeps them equal.
const TISSUE_PALETTE: [u32; 9] = [0xE6C8AA, 0xC82828, 0xFADC50, 0xF0F0DC, 0x5A3C96, 0xF078A0, 0x3CAAC8, 0x50C878, 0x1E3CFF];
/// Colour of a tissue index outside the table.
const TISSUE_UNKNOWN: u32 = 0xFF00FF;

/// Packed `0xRRGGBB` colours of the first 32 zones (a hand-picked, well separated palette). The same
/// table is in `mesh.wgsl` between the `ZONE PALETTE` markers.
const ZONE_PALETTE: [u32; 32] = [
    0xE6194B, 0x3CB44B, 0xFFE119, 0x4363D8, 0xF58231, 0x911EB4, 0x46F0F0, 0xF032E6, 0xBCF60C, 0xFABEBE, 0x008080, 0xE6BEFF, 0x9A6324, 0xFFFAC8, 0x800000,
    0xAAFFC3, 0x808000, 0xFFD8B1, 0x000075, 0x808080, 0x6464FF, 0xFF8CAA, 0x5A3C1E, 0x00AA6E, 0xB478DC, 0xC8A03C, 0x3C3C3C, 0xC8C8C8, 0x00C8FF, 0xFF6400,
    0x78AA3C, 0x960064,
];

fn unpack(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

/// Colour of a tissue (`Tissue::index`) in the Tissue pass, as 8-bit values.
///
/// Indices 0 to 8 map to nine distinct, non-black colours; any larger index is magenta
/// (`[255, 0, 255]`). The mapping is injective over 0..=8 and never black (the pass background).
pub fn tissue_color(index: u8) -> [u8; 3] {
    unpack(TISSUE_PALETTE.get(usize::from(index)).copied().unwrap_or(TISSUE_UNKNOWN))
}

/// Colour of a material zone (an index into `MeshData::zone_names`) in the Zones pass.
///
/// Zones 0 to 31 take a fixed palette of 32 distinct, non-black colours that are well separated
/// from one another. Larger zone numbers use the multiplicative hash of the Id pass
/// (`((zone + 1) * 0x9E3779) & 0xFFFFFF`), which is never black; collisions with the palette are
/// not excluded there.
pub fn zone_color(index: u16) -> [u8; 3] {
    match ZONE_PALETTE.get(usize::from(index)) {
        Some(c) => unpack(*c),
        None => unpack((u32::from(index) + 1).wrapping_mul(0x9E_3779) & 0xFF_FFFF),
    }
}

/// FNV-1a over the bytes of `s`.
fn fnv1a(s: &str) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// Colour of a semantic part id (`body/trunk/ribcage`, `limb.fore.left/upper`, ...) in the
/// Semantic pass, as 8-bit sRGB display values.
///
/// The colour depends on the id string only, so a part keeps its colour across creatures, meshes and
/// revisions. The hue, saturation and value come from an FNV-1a hash of the id with its side
/// (`.left`, `.right`) removed; the right-hand part of a pair has a nearby hue and is a little
/// darker, so a pair reads as related and its halves stay distinguishable. Never black.
pub fn part_color(id: &str) -> [u8; 3] {
    let right = id.contains(".right");
    let base = id.replace(".left", "").replace(".right", "");
    let h = fnv1a(&base);
    let unit = |bits: u64| (bits & 0xFFFF) as f64 / 65536.0;
    let mut hue = unit(h >> 16);
    let sat = 0.55 + 0.35 * unit(h >> 32);
    let mut val = 0.72 + 0.25 * unit(h >> 48);
    if right {
        hue = (hue + 0.045).fract();
        val *= 0.8;
    }
    let (r, g, b) = hsv_to_rgb(hue, sat, val);
    [(r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8]
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    let k = h * 6.0;
    let i = k.floor();
    let f = k - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match (i as i64).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

/// Packed `0xRRGGBB` Semantic-pass colour of every entry of a part table.
pub fn part_colors(part_ids: &[String]) -> Vec<u32> {
    part_ids
        .iter()
        .map(|id| {
            let c = part_color(id);
            (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2])
        })
        .collect()
}

/// The colour stops of the heat ramp, cool to warm, as sRGB display values.
const HEAT_STOPS: [[f32; 3]; 5] = [[0.10, 0.25, 0.75], [0.35, 0.65, 0.90], [0.92, 0.92, 0.88], [0.97, 0.70, 0.30], [0.80, 0.15, 0.10]];

/// Colour of a position on the `heat` pass ramp (sRGB display values): 0 is the cool end (deep blue),
/// 0.5 neutral pale and 1 the warm end (deep red); positions outside 0..=1 clamp. The runtime draws
/// legends with this function, and the pass writes exactly these colours before shading.
pub fn heat_color(t: f32) -> [f32; 3] {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.5 };
    let x = t * (HEAT_STOPS.len() - 1) as f32;
    let i = (x.floor() as usize).min(HEAT_STOPS.len() - 2);
    let f = x - i as f32;
    let (a, b) = (HEAT_STOPS[i], HEAT_STOPS[i + 1]);
    [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f]
}

/// How a pass kind draws. The numbers match the `mode` switch in `mesh.wgsl`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PassBehavior {
    pub mode: u32,
    /// 4x multisampling with resolve; data passes stay at one sample so values are exact.
    pub msaa: bool,
    /// Render through the sRGB view of the offscreen target (lit colours); data passes use the
    /// plain 8-bit view so bytes are written as computed.
    pub srgb_target: bool,
    /// Draws the configured background; data passes draw black (or nothing when transparent).
    pub uses_background: bool,
    /// Ground, grid and shadows apply.
    pub scene_extras: bool,
    /// Wireframe, skeleton, joint axes and normal overlays apply.
    pub overlays: bool,
    /// The skeleton is always drawn.
    pub force_skeleton: bool,
    /// Alpha and desaturation of the body (skeleton view dims it).
    pub body_alpha: f32,
    pub body_desaturation: f32,
    /// Flat clear colour (sRGB display values) that replaces the background.
    pub clear: Option<[f32; 3]>,
    /// Debug volumes and points are drawn, and the creature itself is a faint ghost.
    pub masses: bool,
    /// The inverted-hull outline applies (when the style enables it).
    pub outline: bool,
    /// Fur shells are drawn (when the request enables fur): the beauty image and the silhouette,
    /// which must show the silhouette the viewer sees. Data passes show the bare surface.
    pub fur: bool,
}

pub(crate) fn behavior(pass: RenderPassKind) -> PassBehavior {
    let base = PassBehavior {
        mode: 0,
        msaa: false,
        srgb_target: false,
        uses_background: false,
        scene_extras: false,
        overlays: false,
        force_skeleton: false,
        body_alpha: 1.0,
        body_desaturation: 0.0,
        clear: None,
        masses: false,
        outline: false,
        fur: false,
    };
    match pass {
        RenderPassKind::Beauty => {
            PassBehavior { mode: 0, msaa: true, srgb_target: true, uses_background: true, scene_extras: true, overlays: true, outline: true, fur: true, ..base }
        }
        RenderPassKind::Albedo => PassBehavior { mode: 1, msaa: true, srgb_target: true, uses_background: true, overlays: true, ..base },
        RenderPassKind::Normals => PassBehavior { mode: 2, ..base },
        RenderPassKind::Depth => PassBehavior { mode: 3, ..base },
        RenderPassKind::Id => PassBehavior { mode: 4, ..base },
        RenderPassKind::Skeleton => PassBehavior {
            mode: 5,
            msaa: true,
            srgb_target: true,
            uses_background: true,
            scene_extras: true,
            overlays: true,
            force_skeleton: true,
            body_alpha: 0.55,
            body_desaturation: 0.6,
            clear: None,
            masses: false,
            outline: true,
            fur: false,
        },
        RenderPassKind::Weights => PassBehavior { mode: 6, uses_background: true, overlays: true, ..base },
        // Antialiased edges are allowed here: black on white is the only content, so blending at the
        // silhouette cannot invent a class.
        RenderPassKind::Silhouette => PassBehavior { mode: 7, msaa: true, srgb_target: true, clear: Some([1.0, 1.0, 1.0]), fur: true, ..base },
        RenderPassKind::Tissue => PassBehavior { mode: 8, ..base },
        RenderPassKind::Zones => PassBehavior { mode: 9, ..base },
        RenderPassKind::Semantic => PassBehavior { mode: 11, ..base },
        // Diagnostic surface passes: exact single-sample data like Normals, black where there is no creature.
        RenderPassKind::Curvature => PassBehavior { mode: 12, ..base },
        RenderPassKind::Reflection => PassBehavior { mode: 13, ..base },
        RenderPassKind::Planes => PassBehavior { mode: 14, ..base },
        // A per-vertex scalar on the diverging ramp, lightly shaded; exact single-sample data.
        RenderPassKind::Heat => PassBehavior { mode: 15, ..base },
        RenderPassKind::Masses => PassBehavior { mode: 10, msaa: true, srgb_target: true, uses_background: true, overlays: true, masses: true, ..base },
    }
}
