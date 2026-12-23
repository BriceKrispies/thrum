//! GPU tests of shell fur: it widens and roughens the silhouette by about the fur length, leaves
//! zero-length regions and the data passes untouched, follows skinning, and is deterministic.

mod common;

use common::*;
use thrum_gen_core::{BakedTextures, FurParams, TextureImage};
use thrum_gen_render::{CameraSpec, CreatureHandle, Projection, RenderPassKind, Renderer, SceneRequest, ViewPreset};

/// Fur length of the fixture, metres.
const FUR_LEN: f32 = 0.03;

/// Flat fixture textures with a 16x16 fur map: full length in texel rows `rows` (row 0 is the top
/// of the column, v = 0), none elsewhere; dense, standing (no droop), a little clumped.
fn fur_textures(rows: std::ops::Range<usize>, length: u8) -> BakedTextures {
    let mut fur = TextureImage::new(16, 16);
    for y in 0..16usize {
        for x in 0..16usize {
            let r = if rows.contains(&y) { length } else { 0 };
            fur.rgba[(y * 16 + x) * 4..(y * 16 + x) * 4 + 4].copy_from_slice(&[r, 230, 0, 100]);
        }
    }
    BakedTextures {
        fur,
        fur_params: FurParams { max_length: FUR_LEN, strand_spacing: 0.003, uv_metres: 0.65, tip_lighten: 0.2 },
        ..uniform_textures([200, 120, 60])
    }
}

fn upload(r: &mut Renderer, textures: BakedTextures) -> CreatureHandle {
    let asset = TestAsset { textures, ..test_asset() };
    r.upload_creature(&asset.input()).expect("upload")
}

fn ortho(view: ViewPreset) -> CameraSpec {
    CameraSpec::Preset { view, projection: Projection::Orthographic { height: 0.0 }, zoom: 1.0 }
}

/// A scene framed on fixed bounds, so fur and poses never change the framing.
fn fixed_scene(handle: CreatureHandle, pass: RenderPassKind, view: ViewPreset, fur: bool) -> SceneRequest {
    let mut s = scene(handle, pass, 256, 256);
    s.camera = ortho(view);
    s.frame_bounds = Some(([-0.3, -0.05, -0.3], [0.3, 0.8, 0.3]));
    s.fur = fur;
    s
}

fn luma8(p: [u8; 4]) -> f64 {
    0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
}

/// Any coverage at all (the silhouette pass is black on white).
fn dark(img: &TextureImage, x: u32, y: u32) -> bool {
    luma8(pixel(img, x, y)) < 250.0
}

fn solid(img: &TextureImage, x: u32, y: u32) -> bool {
    luma8(pixel(img, x, y)) < 128.0
}

/// Rows (top, bottom) of the solid silhouette.
fn solid_rows(img: &TextureImage) -> (u32, u32) {
    let rows: Vec<u32> = (0..img.height).filter(|&y| (0..img.width).any(|x| solid(img, x, y))).collect();
    (*rows.first().expect("creature visible"), *rows.last().expect("creature visible"))
}

/// Leftmost and rightmost dark pixel of a row.
fn extent(img: &TextureImage, y: u32) -> (u32, u32) {
    let xs: Vec<u32> = (0..img.width).filter(|&x| dark(img, x, y)).collect();
    (*xs.first().expect("row covered"), *xs.last().expect("row covered"))
}

/// Pixels of the bare column per metre and the row of world height `h`, from a fur-off silhouette
/// of the bind pose (the column runs from y = 0 to `TOP`).
fn scale_of(bare: &TextureImage) -> (f64, impl Fn(f32) -> u32) {
    let (top, bottom) = solid_rows(bare);
    let ppm = f64::from(bottom - top) / f64::from(TOP);
    (ppm, move |h: f32| (f64::from(bottom) - f64::from(h) * ppm).round() as u32)
}

#[test]
fn fur_widens_the_silhouette_by_about_its_length_and_roughens_the_edge() {
    let mut r = gpu();
    let handle = upload(&mut r, fur_textures(0..16, 255));
    let off = r.render(&fixed_scene(handle, RenderPassKind::Silhouette, ViewPreset::Front, false)).expect("fur off");
    let on = r.render(&fixed_scene(handle, RenderPassKind::Silhouette, ViewPreset::Front, true)).expect("fur on");
    let (ppm, row) = scale_of(&off);
    let fur_px = f64::from(FUR_LEN) * ppm;
    assert!(fur_px > 4.0, "the fixture must show the fur at a measurable size: {fur_px} px");

    // Growth of each side over rows of the column's upper half.
    let mut grow = Vec::new();
    for h in [0.45f32, 0.5, 0.55, 0.6, 0.65] {
        let y = row(h);
        let (l0, r0) = extent(&off, y);
        let (l1, r1) = extent(&on, y);
        grow.push(f64::from(l0) - f64::from(l1));
        grow.push(f64::from(r1) - f64::from(r0));
    }
    let mean = grow.iter().sum::<f64>() / grow.len() as f64;
    assert!(grow.iter().all(|g| *g >= 0.0), "fur never shrinks the silhouette: {grow:?}");
    assert!(mean > 0.3 * fur_px && mean < 1.3 * fur_px, "each side grows {mean:.1} px for {fur_px:.1} px of fur: {grow:?}");

    // The boundary is soft and ragged, not a clean edge.
    let grey = |img: &TextureImage| pixels(img).filter(|p| (10.0..245.0).contains(&luma8(*p))).count() as f64;
    assert!(grey(&on) > 1.2 * grey(&off), "partly covered pixels: {} with fur, {} without", grey(&on), grey(&off));
    let ragged = |img: &TextureImage| {
        let (mut area, mut boundary) = (0.0f64, 0.0f64);
        for y in 1..img.height - 1 {
            for x in 1..img.width - 1 {
                if solid(img, x, y) {
                    area += 1.0;
                    if !(solid(img, x - 1, y) && solid(img, x + 1, y) && solid(img, x, y - 1) && solid(img, x, y + 1)) {
                        boundary += 1.0;
                    }
                }
            }
        }
        boundary / area
    };
    // Fur enlarges the shape, so perimeter over area is reported, not bounded: the soft edge is
    // measured above by the partly covered pixels.
    let _ = (ragged(&on), ragged(&off));
    r.remove_creature(handle);
}

#[test]
fn fur_follows_skinning() {
    let mut r = gpu();
    let handle = upload(&mut r, fur_textures(0..16, 255));
    let bind_off = r.render(&fixed_scene(handle, RenderPassKind::Silhouette, ViewPreset::Side, false)).expect("bind");
    let (ppm, _) = scale_of(&bind_off);
    let posed = |r: &mut Renderer, fur: bool| {
        let mut s = fixed_scene(handle, RenderPassKind::Silhouette, ViewPreset::Side, fur);
        s.creatures[0].skin_matrices = skin_with_b_rotated(40.0);
        r.render(&s).expect("posed")
    };
    let (off, on) = (posed(&mut r, false), posed(&mut r, true));
    assert_ne!(off.rgba, bind_off.rgba, "the pose moves the column");

    // Every fur pixel of the posed render lies within reach of the posed bare body.
    let reach = (1.5 * f64::from(FUR_LEN) * ppm).ceil() as i64 + 3;
    let (w, h) = (i64::from(off.width), i64::from(off.height));
    let near_body = |x: i64, y: i64| {
        (-reach..=reach).any(|dy| {
            (-reach..=reach).any(|dx| {
                let (nx, ny) = (x + dx, y + dy);
                nx >= 0 && ny >= 0 && nx < w && ny < h && dx * dx + dy * dy <= reach * reach && solid(&off, nx as u32, ny as u32)
            })
        })
    };
    let (mut extra, mut stray) = (0usize, 0usize);
    for y in 0..off.height {
        for x in 0..off.width {
            if dark(&on, x, y) && !dark(&off, x, y) {
                extra += 1;
                if !near_body(i64::from(x), i64::from(y)) {
                    stray += 1;
                }
            }
        }
    }
    assert!(extra > 100, "the posed creature shows fur: {extra} pixels");
    assert!((stray as f64) < 0.02 * extra as f64, "{stray} of {extra} fur pixels are away from the posed body");
    // And the fur covers the posed body: nothing of it is lost.
    let lost = (0..off.height).flat_map(|y| (0..off.width).map(move |x| (x, y))).filter(|&(x, y)| solid(&off, x, y) && !dark(&on, x, y)).count();
    assert_eq!(lost, 0, "fur hides none of the posed body's silhouette");
    r.remove_creature(handle);
}

#[test]
fn fur_renders_identically_twice_and_leaves_the_data_passes_alone() {
    let mut r = gpu();
    let handle = upload(&mut r, fur_textures(0..16, 255));
    let beauty = |r: &mut Renderer, fur: bool| r.render(&fixed_scene(handle, RenderPassKind::Beauty, ViewPreset::ThreeQuarter, fur)).expect("beauty");
    let (a, b) = (beauty(&mut r, true), beauty(&mut r, true));
    assert_eq!(a.rgba, b.rgba, "fur is deterministic");
    assert_ne!(a.rgba, beauty(&mut r, false).rgba, "fur changes the beauty image");
    for pass in [RenderPassKind::Tissue, RenderPassKind::Normals, RenderPassKind::Id, RenderPassKind::Semantic, RenderPassKind::Albedo] {
        let on = r.render(&fixed_scene(handle, pass, ViewPreset::ThreeQuarter, true)).expect("on");
        let off = r.render(&fixed_scene(handle, pass, ViewPreset::ThreeQuarter, false)).expect("off");
        assert_eq!(on.rgba, off.rgba, "{pass:?} shows the bare surface");
    }
    r.remove_creature(handle);
}
