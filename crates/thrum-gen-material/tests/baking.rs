mod common;

use thrum_gen_core::fixtures::quadruped_graph;
use thrum_gen_core::species::SurfaceTreatment;
use thrum_gen_core::{fx, AnatomyGraph, Fx, MaterialDescriptor, MeshData, PatternInstance, ResolvedRegionRule, Rgb, Tissue};
use thrum_gen_material::{bake_textures, prepare, shade, MaterialContext, SurfaceSample};

const SIZE: u32 = 64;

fn rgb(r: f64, g: f64, b: f64) -> Rgb {
    [fx(r), fx(g), fx(b)]
}

fn rule(select: &str, color: Rgb, from_t: f64) -> ResolvedRegionRule {
    ResolvedRegionRule { select: select.to_string(), color, from_t: fx(from_t), strength: Fx::ONE, roughness: None }
}

/// The torso is painted with the feature colour, and the accent colour past the middle of its chain.
fn desc() -> MaterialDescriptor {
    MaterialDescriptor {
        surface: SurfaceTreatment::Fur,
        palette: "test".to_string(),
        base: rgb(0.7, 0.4, 0.2),
        belly: rgb(0.95, 0.9, 0.8),
        accent: rgb(0.25, 0.1, 0.05),
        feature: rgb(0.15, 0.35, 0.8),
        eye: rgb(0.1, 0.07, 0.04),
        pattern: PatternInstance::default(),
        region_rules: vec![rule("torso", rgb(0.15, 0.35, 0.8), 0.0), rule("torso", rgb(0.25, 0.1, 0.05), 0.5)],
        countershade: fx(0.5),
        roughness: fx(0.8),
        metallic: Fx::ZERO,
        coat: Fx::ZERO,
        greying: Fx::ZERO,
        sheen: Fx::ZERO,
        marks: vec![],
    }
}

/// Two separate UV charts, both on the torso (node 0).
fn mesh() -> MeshData {
    MeshData {
        positions: vec![[-0.05, 0.36, -0.15], [0.05, 0.36, -0.15], [-0.05, 0.36, 0.15], [0.1, 0.3, -0.1], [0.1, 0.3, 0.1], [0.1, 0.4, -0.1]],
        normals: vec![[0.0, 1.0, 0.0]; 3].into_iter().chain(vec![[1.0, 0.0, 0.0]; 3]).collect(),
        uvs: vec![[0.1, 0.1], [0.6, 0.1], [0.1, 0.6], [0.7, 0.7], [0.95, 0.7], [0.7, 0.95]],
        regions: vec![0; 6],
        region_t: vec![0.1, 0.9, 0.5, 0.2, 0.8, 0.5],
        region_names: vec!["torso".to_string()],
        indices: vec![0, 1, 2, 3, 4, 5],
        ..Default::default()
    }
}

fn setup() -> (AnatomyGraph, MaterialDescriptor, MaterialContext) {
    // Occlusion and top light are baked on top of the shaded colour; switch them off to compare.
    let g = common::with_art(quadruped_graph(1.0), &[("paint.occlusion", 0.0), ("paint.toplight", 0.0)]);
    assert_eq!(g.nodes[0].id, "torso");
    let d = desc();
    let ctx = prepare(&d, &g, &[]);
    (g, d, ctx)
}

fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn px(img: &thrum_gen_core::TextureImage, x: usize, y: usize) -> [u8; 4] {
    let o = (y * img.width as usize + x) * 4;
    [img.rgba[o], img.rgba[o + 1], img.rgba[o + 2], img.rgba[o + 3]]
}

#[test]
fn texels_inside_a_chart_hold_the_shaded_colour() {
    let (g, _d, ctx) = setup();
    let m = mesh();
    let tex = bake_textures(&ctx, &m, &g, SIZE);
    assert_eq!((tex.base_color.width, tex.base_color.height), (SIZE, SIZE));
    assert_eq!((tex.metallic_roughness.width, tex.metallic_roughness.height), (SIZE, SIZE));
    assert_eq!(tex.base_color.rgba.len(), (SIZE * SIZE * 4) as usize);

    // Chart A in texel units: (6.4, 6.4), (38.4, 6.4), (6.4, 38.4).
    let s = SIZE as f64;
    let a = [0.1 * s, 0.1 * s];
    let b = [0.6 * s, 0.1 * s];
    let c = [0.1 * s, 0.6 * s];
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let torso = &g.nodes[0];
    let mut checked = 0;
    for y in 0..SIZE as usize {
        for x in 0..SIZE as usize {
            let (pxx, pyy) = (x as f64 + 0.5, y as f64 + 0.5);
            let w0 = ((b[0] - pxx) * (c[1] - pyy) - (b[1] - pyy) * (c[0] - pxx)) / area;
            let w1 = ((c[0] - pxx) * (a[1] - pyy) - (c[1] - pyy) * (a[0] - pxx)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.02 || w1 < 0.02 || w2 < 0.02 {
                continue;
            }
            let pos = std::array::from_fn(|k| (w0 * m.positions[0][k] as f64 + w1 * m.positions[1][k] as f64 + w2 * m.positions[2][k] as f64) as f32);
            let t = (w0 * 0.1 + w1 * 0.9 + w2 * 0.5) as f32;
            let expect = shade(
                &ctx,
                &SurfaceSample { position: pos, normal: [0.0, 1.0, 0.0], node: torso, node_t: t, tissue: Tissue::Soft, zone: "", flow: common::flow_of(torso) },
            );
            let got = px(&tex.base_color, x, y);
            // A texel whose colour steps against a neighbour (the region rule switches colour across
            // the chain) is an antialiased edge texel: its colour and roughness are an average over
            // its footprint, not the centre value. Its tangent normal still holds the centre value.
            let on_edge = (-1i32..=1).any(|dy| {
                (-1i32..=1).any(|dx| {
                    let q = px(&tex.base_color, (x as i32 + dx) as usize, (y as i32 + dy) as usize);
                    (0..3).any(|k| (q[k] as i32 - got[k] as i32).abs() > 10)
                })
            });
            for (k, g) in got.iter().take(3).enumerate().filter(|_| !on_edge) {
                let e = byte(expect.rgb[k]) as i32;
                assert!((*g as i32 - e).abs() <= 2, "texel ({x},{y}) channel {k}: {g} vs {e}");
            }
            assert_eq!(got[3], 255);
            let mr = px(&tex.metallic_roughness, x, y);
            assert_eq!(mr[0], 255);
            assert!((mr[1] as i32 - byte(expect.roughness) as i32).abs() <= 2 || on_edge);
            assert_eq!(mr[2], 0);
            assert_eq!(mr[3], 255);
            let nm = px(&tex.normal, x, y);
            for (k, g) in nm.iter().take(3).enumerate() {
                let e = byte(expect.normal[k] * 0.5 + 0.5) as i32;
                assert!((*g as i32 - e).abs() <= 2, "texel ({x},{y}) normal {k}: {g} vs {e}");
            }
            assert_eq!(nm[3], 255);
            checked += 1;
        }
    }
    assert!(checked > 400, "only {checked} texels checked");
}

#[test]
fn baking_twice_is_byte_identical() {
    let (g, _d, ctx) = setup();
    let a = bake_textures(&ctx, &mesh(), &g, SIZE);
    let b = bake_textures(&ctx, &mesh(), &g, SIZE);
    assert_eq!(a, b);
}
