mod common;

use thrum_gen_core::{Fx, MeshData};
use thrum_gen_material::{bake_textures_threads, prepare};

/// A quad patch on the torso whose chart covers `0.1..0.9` of the texture, crossed by the lower
/// edge of the saddle marking, with enough triangles and edge texels to spread over many workers.
fn patch(n: usize) -> (thrum_gen_core::AnatomyGraph, MeshData, thrum_gen_core::MaterialDescriptor) {
    let g = common::with_art(common::graph(), &[("paint.marking_rim", 0.0)]);
    let mut d = common::desc();
    d.countershade = Fx::ZERO;
    d.region_rules.push(common::rule("marking:saddle", common::rgb(0.1, 0.8, 0.2), 0.5, 1.0));
    let (y0, y1, z0, z1, x) = (0.27f32, 0.39f32, -0.06f32, 0.06f32, 0.12f32);
    let mut m = MeshData {
        region_names: g.nodes.iter().map(|n| n.id.clone()).collect(),
        zone_names: vec!["back".to_string(), "neck".to_string()],
        ..Default::default()
    };
    for iy in 0..=n {
        for iz in 0..=n {
            let (fy, fz) = (iy as f32 / n as f32, iz as f32 / n as f32);
            m.positions.push([x, y0 + fy * (y1 - y0), z0 + fz * (z1 - z0)]);
            m.normals.push([1.0, 0.0, 0.0]);
            m.uvs.push([0.1 + 0.8 * fz, 0.1 + 0.8 * (1.0 - fy)]);
            m.regions.push(((iy + iz) % 2) as u16);
            m.region_t.push(0.5);
            m.zones.push(((iy * 3 + iz) % 2) as u16);
        }
    }
    let w = n + 1;
    for iy in 0..n {
        for iz in 0..n {
            let (a, b, c, e) = ((iy * w + iz) as u32, (iy * w + iz + 1) as u32, ((iy + 1) * w + iz) as u32, ((iy + 1) * w + iz + 1) as u32);
            m.indices.extend_from_slice(&[a, b, c, b, e, c]);
        }
    }
    (g, m, d)
}

#[test]
fn the_bake_does_not_depend_on_the_thread_count() {
    let (g, m, d) = patch(24);
    let ctx = prepare(&d, &g, &[]);
    let (one, stats_one) = bake_textures_threads(&ctx, &m, &g, 192, 1);
    assert!(stats_one.flagged > 0 && stats_one.resampled > 0, "the patch must exercise the resample: {stats_one:?}");
    for threads in [2, 3, 8] {
        let (many, stats) = bake_textures_threads(&ctx, &m, &g, 192, threads);
        assert_eq!(stats, stats_one, "{threads} threads");
        assert_eq!(many.base_color, one.base_color, "{threads} threads: colour");
        assert_eq!(many.metallic_roughness, one.metallic_roughness, "{threads} threads: roughness");
        assert_eq!(many.normal, one.normal, "{threads} threads: normal");
        assert_eq!(many.fur, one.fur, "{threads} threads: fur");
    }
}
