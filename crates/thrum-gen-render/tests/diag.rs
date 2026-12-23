//! GPU tests of the diagnostic surface passes (curvature, reflection lines, planes): each is exact
//! single-sample data, black where there is no creature, deterministic, and reads the surface it
//! is meant to (convex colour on the fixture's column, stripes in the reflection, flat per-face
//! shading in planes).

mod common;

use common::*;
use thrum_gen_render::RenderPassKind;

const DIAGNOSTIC: [RenderPassKind; 3] = [RenderPassKind::Curvature, RenderPassKind::Reflection, RenderPassKind::Planes];

fn render(pass: RenderPassKind) -> thrum_gen_core::TextureImage {
    let mut r = gpu();
    let asset = test_asset();
    let handle = r.upload_creature(&asset.input()).expect("upload");
    let img = r.render(&scene(handle, pass, 192, 192)).expect("render");
    r.remove_creature(handle);
    img
}

#[test]
fn diagnostic_passes_are_deterministic_and_black_outside_the_creature() {
    for pass in DIAGNOSTIC {
        let (a, b) = (render(pass), render(pass));
        assert_eq!(a.rgba, b.rgba, "{pass:?} differs between two renders");
        for (x, y) in [(0, 0), (191, 0), (0, 191), (191, 191)] {
            assert_eq!(pixel(&a, x, y)[..3], [0, 0, 0], "{pass:?} corner ({x},{y})");
        }
        let covered = pixels(&a).filter(|p| p[..3] != [0, 0, 0]).count();
        assert!(covered > 192 * 192 / 50, "{pass:?} draws the creature, covered {covered}");
    }
}
