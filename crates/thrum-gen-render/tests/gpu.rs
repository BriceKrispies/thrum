//! GPU tests. They share one headless renderer and fail loudly (`GPU TEST BLOCKED:`) when no Vulkan
//! adapter is available.

mod common;

use common::*;
use std::collections::BTreeSet;
use thrum_gen_render::{part_color, Background, CameraSpec, CreatureHandle, Overlays, Projection, RenderPassKind, ViewPreset};

fn front() -> CameraSpec {
    CameraSpec::Preset { view: ViewPreset::Front, projection: Projection::Perspective { fov_y_deg: 35.0 }, zoom: 1.0 }
}

#[test]
fn beauty_corners_are_the_background_and_the_creature_is_visible() {
    let mut r = gpu();
    let asset = test_asset();
    let handle = r.upload_creature(&asset.input()).expect("upload");
    let mut s = scene(handle, RenderPassKind::Beauty, 256, 256);
    s.background = Background::Solid([1.0, 0.0, 1.0]);
    s.overlays = Overlays { ground: false, ..Overlays::default() };
    let img = r.render(&s).expect("render");
    for (x, y) in [(0, 0), (255, 0), (0, 255), (255, 255)] {
        let p = pixel(&img, x, y);
        assert!(channel_distance(p, [255, 0, 255]) <= 2, "corner ({x},{y}) is {p:?}");
        assert_eq!(p[3], 255);
    }
    let differing = pixels(&img).filter(|p| channel_distance(*p, [255, 0, 255]) > 2).count();
    let fraction = differing as f64 / (256.0 * 256.0);
    assert!(fraction > 0.03 && fraction < 0.9, "creature covers {fraction}");
    r.remove_creature(handle);
}

#[test]
fn invalid_requests_return_structured_errors() {
    let mut r = gpu();
    let asset = test_asset();
    let handle = r.upload_creature(&asset.input()).expect("upload");
    let zero = r.render(&scene(handle, RenderPassKind::Beauty, 0, 64)).expect_err("zero width");
    assert_eq!(zero.code, "render.invalid_size");
    let huge = r.render(&scene(handle, RenderPassKind::Beauty, 64, 8193)).expect_err("too tall");
    assert_eq!(huge.code, "render.invalid_size");
    let unknown = r.render(&scene(CreatureHandle(987_654), RenderPassKind::Beauty, 64, 64)).expect_err("unknown handle");
    assert_eq!(unknown.code, "render.unknown_creature");
    r.remove_creature(handle);
}

// ------------------------------------------------------------ diagnostic passes

fn is_rgb(p: &[u8; 4], rgb: [u8; 3]) -> bool {
    p[..3] == rgb
}

#[test]
fn silhouette_is_black_on_white_with_only_a_thin_antialiased_edge() {
    let mut r = gpu();
    let asset = test_asset();
    let handle = r.upload_creature(&asset.input()).expect("upload");
    let mut s = scene(handle, RenderPassKind::Silhouette, 256, 256);
    s.camera = front();
    let img = r.render(&s).expect("render");
    for (x, y) in [(0, 0), (255, 0), (0, 255), (255, 255), (128, 250)] {
        assert_eq!(pixel(&img, x, y), [255, 255, 255, 255], "background at ({x},{y}): no ground, no gradient");
    }
    assert_eq!(pixel(&img, 128, 128), [0, 0, 0, 255], "the creature is solid black");
    let total = (img.width * img.height) as f64;
    let pure_white = pixels(&img).filter(|p| is_rgb(p, [255, 255, 255])).count() as f64;
    let pure_black = pixels(&img).filter(|p| is_rgb(p, [0, 0, 0])).count() as f64;
    let edge = total - pure_white - pure_black;
    assert!(edge / total < 0.06, "antialiased edge covers {} of the image", edge / total);
    assert!(pure_black / total > 0.05 && pure_black / total < 0.5, "creature covers {}", pure_black / total);
    r.remove_creature(handle);
}

#[test]
fn semantic_pass_draws_one_flat_colour_per_part_and_distinct_parts_differ() {
    let mut r = gpu();
    let mut asset = test_asset();
    asset.mesh.part_ids = vec!["column/lower".to_string(), "column/upper".to_string(), "head/eye.left".to_string()];
    asset.mesh.vertex_part = asset.mesh.zones.clone();
    let handle = r.upload_creature(&asset.input()).expect("upload");
    let img = r.render(&scene(handle, RenderPassKind::Semantic, 256, 256)).expect("render");
    let seen: BTreeSet<[u8; 3]> = pixels(&img).map(|p| [p[0], p[1], p[2]]).collect();
    let expected: BTreeSet<[u8; 3]> = [[0, 0, 0], part_color("column/lower"), part_color("column/upper"), part_color("head/eye.left")].into_iter().collect();
    assert_eq!(expected.len(), 4, "the three parts must have different colours");
    assert_eq!(seen, expected);
    // Without a part channel the whole creature is one neutral grey.
    asset.mesh.part_ids.clear();
    asset.mesh.vertex_part.clear();
    let plain = r.upload_creature(&asset.input()).expect("upload");
    let img = r.render(&scene(plain, RenderPassKind::Semantic, 128, 128)).expect("render");
    let seen: BTreeSet<[u8; 3]> = pixels(&img).map(|p| [p[0], p[1], p[2]]).collect();
    assert_eq!(seen, [[0, 0, 0], [0x80, 0x80, 0x80]].into_iter().collect());
    r.remove_creature(handle);
    r.remove_creature(plain);
}

// ------------------------------------------------------------------ shading

// ----------------------------------------------------------- presentation rig

// ------------------------------------------------------------------ ramp model

// ------------------------------------------------------- storybook look (dog target)
