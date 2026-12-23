//! Surface synthesis on the anatomy fixtures. Meshes are cached per
//! (fixture, quality) so every combination is synthesised once per run.

// Fixtures and qualities are addressed by index throughout, for the cache.
#![allow(clippy::needless_range_loop)]

use std::sync::OnceLock;
use thrum_gen_core::fixtures::{biped_graph, quadruped_graph};
use thrum_gen_core::{AnatomyGraph, Blob, MeshData, MeshQuality, Severity, Tissue};
use thrum_gen_mesh::{field_distance, synthesize_mesh, synthesize_mesh_with_stats, validate_mesh, MeshField, MeshStats};

const QUALITIES: [MeshQuality; 3] = [MeshQuality::Low, MeshQuality::Medium, MeshQuality::High];
const NAMES: [&str; 3] = ["quadruped(1.0)", "quadruped(1.6)", "biped"];

static CACHE: [OnceLock<(MeshData, MeshStats)>; 9] = [const { OnceLock::new() }; 9];

fn graph(fixture: usize) -> AnatomyGraph {
    match fixture {
        0 => quadruped_graph(1.0),
        1 => quadruped_graph(1.6),
        _ => biped_graph(),
    }
}

fn cached(fixture: usize, quality: usize) -> &'static (MeshData, MeshStats) {
    CACHE[fixture * 3 + quality].get_or_init(|| {
        synthesize_mesh_with_stats(&graph(fixture), QUALITIES[quality]).unwrap_or_else(|e| panic!("{} {:?}: {e}", NAMES[fixture], QUALITIES[quality]))
    })
}

fn mesh(fixture: usize, quality: usize) -> &'static MeshData {
    &cached(fixture, quality).0
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

/// Distance from `p` to the straight bones of a node.
fn chain_distance(graph: &AnatomyGraph, node: &str, p: [f32; 3]) -> f32 {
    let n = graph.node(node).expect("node");
    n.segments
        .iter()
        .map(|s| {
            let d = sub(s.end, s.start);
            let t = (dot(sub(p, s.start), d) / dot(d, d)).clamp(0.0, 1.0);
            len(sub(p, [s.start[0] + d[0] * t, s.start[1] + d[1] * t, s.start[2] + d[2] * t]))
        })
        .fold(f32::INFINITY, f32::min)
}

fn assert_closed_valid(name: &str, mesh: &MeshData) {
    let r = validate_mesh(mesh);
    let errors: Vec<&str> = r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| d.message.as_str()).collect();
    assert_eq!(r.degenerate_triangles, 0, "{name}: {errors:?}");
    assert_eq!(r.non_manifold_edges, 0, "{name}: {errors:?}");
    assert_eq!(r.boundary_edges, 0, "{name}: {errors:?}");
    assert_eq!(r.non_manifold_vertices, 0, "{name}: {errors:?}");
    assert_eq!(r.inconsistent_winding, 0, "{name}: {errors:?}");
    assert_eq!(r.connected_components, 1, "{name}: {errors:?}");
    assert_eq!(r.invalid_normals, 0, "{name}: {errors:?}");
    assert_eq!(r.invalid_uvs, 0, "{name}: {errors:?}");
    assert_eq!(r.non_finite_attributes, 0, "{name}: {errors:?}");
    assert!(r.volume > 0.0, "{name}: volume {}", r.volume);
    assert!(errors.is_empty(), "{name}: {errors:?}");
}

#[test]
fn every_fixture_and_quality_is_a_closed_valid_surface() {
    for f in 0..3 {
        for q in 0..3 {
            assert_closed_valid(&format!("{} {:?}", NAMES[f], QUALITIES[q]), mesh(f, q));
        }
    }
}

#[test]
fn triangle_count_increases_with_quality() {
    for f in 0..3 {
        let c: Vec<usize> = (0..3).map(|q| mesh(f, q).triangle_count()).collect();
        assert!(c[0] < c[1] && c[1] < c[2], "{}: {c:?}", NAMES[f]);
    }
}

#[test]
fn mesh_bounds_match_graph_bounds() {
    for f in 0..3 {
        let g = graph(f);
        for q in 0..3 {
            let (lo, hi) = mesh(f, q).bounds();
            let name = format!("{} {:?}", NAMES[f], QUALITIES[q]);
            for a in 0..3 {
                assert!(lo[a] >= g.bounds_min[a] - 0.02, "{name}: axis {a} min {} vs {}", lo[a], g.bounds_min[a]);
                assert!(hi[a] <= g.bounds_max[a] + 0.02, "{name}: axis {a} max {} vs {}", hi[a], g.bounds_max[a]);
            }
            assert!(hi[1] >= g.bounds_max[1] - 0.02, "{name}: top {} vs {}", hi[1], g.bounds_max[1]);
            assert!(lo[2] <= g.bounds_min[2] + 0.02, "{name}: back {} vs {}", lo[2], g.bounds_min[2]);
            assert!(hi[2] >= g.bounds_max[2] - 0.02, "{name}: front {} vs {}", hi[2], g.bounds_max[2]);
        }
    }
}

#[test]
fn synthesis_is_deterministic() {
    let again = synthesize_mesh(&graph(0), MeshQuality::Low).expect("synthesis");
    assert_eq!(again.geometry_hash(), mesh(0, 0).geometry_hash());
    assert_eq!(again, *mesh(0, 0));
}

#[test]
fn field_is_negative_on_bones_and_positive_far_outside() {
    for f in 0..3 {
        let g = graph(f);
        for n in &g.nodes {
            for s in &n.segments {
                let mid = [(s.start[0] + s.end[0]) * 0.5, (s.start[1] + s.end[1]) * 0.5, (s.start[2] + s.end[2]) * 0.5];
                let d = field_distance(&g, mid);
                assert!(d < 0.0, "{}: segment {} midpoint field {d}", NAMES[f], s.id);
            }
        }
        let far = [g.bounds_max[0] + 1.0, g.bounds_max[1] + 1.0, g.bounds_max[2] + 1.0];
        assert!(field_distance(&g, far) > 0.5, "{}", NAMES[f]);
    }
}

#[test]
fn vertices_lie_on_the_isosurface_at_medium() {
    for f in 0..3 {
        let g = graph(f);
        let field = MeshField::new(&g, MeshQuality::Medium);
        let m = mesh(f, 1);
        let worst = m.positions.iter().map(|p| field.distance(*p).abs()).fold(0.0f32, f32::max);
        assert!(worst < 0.001, "{}: worst |field| {worst}", NAMES[f]);
    }
}

#[test]
fn sibling_legs_do_not_web_together() {
    let g = graph(0);
    // Midway between the front legs, at half leg height.
    let gap = [0.0, 0.15, 0.165];
    assert!(field_distance(&g, gap) > 0.02, "field {}", field_distance(&g, gap));
    for q in 0..2 {
        let near = mesh(0, q).positions.iter().filter(|p| len(sub(**p, gap)) < 0.005).count();
        assert_eq!(near, 0, "{:?}: vertices in the gap between the front legs", QUALITIES[q]);
    }
}

#[test]
fn torso_leg_junction_is_a_smooth_union() {
    let g = graph(0);
    let field = MeshField::new(&g, MeshQuality::Medium);
    let torso = g.node_index("torso").expect("torso");
    let leg = g.node_index("leg.front.left").expect("leg");
    let blend = g.nodes[leg].blend;
    let shoulder = g.nodes[0].anchors["shoulder.left"].position;
    let m = mesh(0, 1);
    let mut count = 0;
    let mut filleted = 0;
    for (v, p) in m.positions.iter().enumerate() {
        let r = m.regions[v] as usize;
        if (r != torso && r != leg) || p[0] < 0.02 || len(sub(*p, shoulder)) > 0.10 {
            continue;
        }
        count += 1;
        let d = field.node_distance(torso, *p).min(field.node_distance(leg, *p));
        // On the surface the hard union is never inside, and the blend adds at most blend / 4.
        assert!(d > -0.002 && d < blend * 0.25 + 0.002, "vertex {v} at {p:?}: union distance {d}");
        if d > 0.002 {
            filleted += 1;
        }
    }
    assert!(count >= 5, "only {count} junction vertices");
    assert!(filleted > 0, "the junction has no blend fillet");
}

#[test]
fn regions_name_every_node_and_cover_visible_ones() {
    for f in 0..3 {
        let g = graph(f);
        let m = mesh(f, 0);
        let ids: Vec<String> = g.nodes.iter().map(|n| n.id.clone()).collect();
        assert_eq!(m.region_names, ids, "{}", NAMES[f]);
        for (i, id) in ids.iter().enumerate() {
            // The biped's short neck lies entirely inside the head and the chest.
            if f == 2 && id == "neck" {
                continue;
            }
            assert!(m.regions.iter().any(|r| *r as usize == i), "{}: node {id} owns no vertex", NAMES[f]);
        }
        assert!(m.region_t.iter().all(|t| (0.0..=1.0).contains(t)), "{}", NAMES[f]);
    }
}

#[test]
fn tail_vertices_stay_near_the_tail() {
    let g = graph(0);
    let m = mesh(0, 1);
    let tail = g.node_index("tail").expect("tail") as u16;
    let mut n = 0;
    for (v, p) in m.positions.iter().enumerate() {
        if m.regions[v] == tail {
            n += 1;
            let d = chain_distance(&g, "tail", *p);
            assert!(d < 0.06, "tail vertex {v} is {d} m from the tail chain");
        }
    }
    assert!(n > 10);
}

#[test]
fn normals_point_outward() {
    let m = mesh(0, 1);
    let mut acc = vec![[0.0f32; 3]; m.vertex_count()];
    for t in m.indices.chunks_exact(3) {
        let p = [m.positions[t[0] as usize], m.positions[t[1] as usize], m.positions[t[2] as usize]];
        let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
        for &i in t {
            for a in 0..3 {
                acc[i as usize][a] += n[a];
            }
        }
    }
    let agree = (0..m.vertex_count()).filter(|&v| dot(acc[v], m.normals[v]) > 0.0).count();
    assert!(agree as f32 >= 0.99 * m.vertex_count() as f32, "{agree} of {}", m.vertex_count());
}

fn check_uvs(name: &str, m: &MeshData, stats: &MeshStats) {
    const N: usize = 256;
    assert_eq!(stats.vertex_chart.len(), m.vertex_count(), "{name}");
    assert!(m.uvs.iter().all(|uv| (0.0..=1.0).contains(&uv[0]) && (0.0..=1.0).contains(&uv[1])), "{name}");
    let mut owner = vec![u32::MAX; N * N];
    let mut conflicts = 0;
    let mut total = 0.0f64;
    for t in m.indices.chunks_exact(3) {
        let c = stats.vertex_chart[t[0] as usize];
        assert!(t.iter().all(|&i| stats.vertex_chart[i as usize] == c), "{name}: triangle spans charts");
        let uv = [m.uvs[t[0] as usize], m.uvs[t[1] as usize], m.uvs[t[2] as usize]];
        let e = |a: [f32; 2], b: [f32; 2], p: [f64; 2]| (b[0] as f64 - a[0] as f64) * (p[1] - a[1] as f64) - (b[1] as f64 - a[1] as f64) * (p[0] - a[0] as f64);
        let area = 0.5 * e(uv[0], uv[1], [uv[2][0] as f64, uv[2][1] as f64]);
        assert!(area > 0.0, "{name}: UV triangle {t:?} has area {area}");
        total += area;
        let lo = |a: usize| ((uv[0][a].min(uv[1][a]).min(uv[2][a]) * N as f32).floor() as usize).min(N - 1);
        let hi = |a: usize| ((uv[0][a].max(uv[1][a]).max(uv[2][a]) * N as f32).ceil() as usize).min(N - 1);
        for y in lo(1)..=hi(1) {
            for x in lo(0)..=hi(0) {
                let p = [(x as f64 + 0.5) / N as f64, (y as f64 + 0.5) / N as f64];
                if e(uv[0], uv[1], p) >= 0.0 && e(uv[1], uv[2], p) >= 0.0 && e(uv[2], uv[0], p) >= 0.0 {
                    let o = &mut owner[y * N + x];
                    if *o == u32::MAX {
                        *o = c;
                    } else if *o != c {
                        conflicts += 1;
                    }
                }
            }
        }
    }
    assert_eq!(conflicts, 0, "{name}: texels claimed by two charts");
    // The 8-texel gutter costs atlas area, so the lower bound is 0.2 (it was 0.25 with a 4-texel gutter).
    assert!((0.2..=1.0).contains(&total), "{name}: UV area {total}");
    // Every UV lies inside its chart's rectangle.
    for (v, uv) in m.uvs.iter().enumerate() {
        let r = stats.charts[stats.vertex_chart[v] as usize].rect;
        assert!(uv[0] >= r[0] - 1.0e-5 && uv[0] <= r[2] + 1.0e-5 && uv[1] >= r[1] - 1.0e-5 && uv[1] <= r[3] + 1.0e-5, "{name}: vertex {v}");
    }
}

#[test]
fn uv_atlas_is_valid() {
    for f in 0..3 {
        let (m, s) = cached(f, 0);
        check_uvs(&format!("{} Low", NAMES[f]), m, s);
    }
    let (m, s) = cached(0, 1);
    check_uvs("quadruped(1.0) Medium", m, s);
}

#[test]
fn tangents_are_unit_perpendicular_and_handed() {
    for f in 0..3 {
        let m = mesh(f, 0);
        assert_eq!(m.tangents.len(), m.vertex_count());
        for (v, t) in m.tangents.iter().enumerate() {
            let xyz = [t[0], t[1], t[2]];
            assert!(t.iter().all(|x| x.is_finite()), "{}: vertex {v}", NAMES[f]);
            assert!((len(xyz) - 1.0).abs() < 1.0e-3, "{}: vertex {v} length {}", NAMES[f], len(xyz));
            assert!(dot(xyz, m.normals[v]).abs() < 1.0e-3, "{}: vertex {v}", NAMES[f]);
            assert!(t[3] == 1.0 || t[3] == -1.0, "{}: vertex {v} w {}", NAMES[f], t[3]);
        }
    }
}

fn top_in_window(m: &MeshData, half: f32) -> f32 {
    m.positions.iter().filter(|p| p[0].abs() < half && p[2].abs() < half).map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max)
}

fn with_torso_blob(center: [f32; 3], radii: [f32; 3], blend: f32, subtract: bool) -> AnatomyGraph {
    let mut g = graph(0);
    g.nodes[0].blobs.push(Blob {
        name: if subtract { "dent".into() } else { "hump".into() },
        segment: 1,
        center,
        radii,
        axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        blend,
        subtract,
        tissue: Tissue::Soft,
        zone: String::new(),
        bind2: None,
    });
    g
}

#[test]
fn additive_blob_moves_the_surface_out() {
    let base = graph(0);
    let g = with_torso_blob([0.0, 0.46, 0.0], [0.05, 0.04, 0.06], 0.02, false);
    let probe = [0.0, 0.48, 0.0];
    assert!(field_distance(&base, probe) > 0.0);
    assert!(field_distance(&g, probe) < 0.0);
    let m = synthesize_mesh(&g, MeshQuality::Low).expect("synthesis");
    assert_closed_valid("additive blob", &m);
    let before = top_in_window(mesh(0, 0), 0.04);
    let after = top_in_window(&m, 0.04);
    assert!(after > before + 0.02, "top {before} -> {after}");
}

#[test]
fn subtractive_blob_carves_the_surface_in() {
    let base = graph(0);
    let g = with_torso_blob([0.0, 0.465, 0.0], [0.05, 0.03, 0.06], 0.01, true);
    let probe = [0.0, 0.45, 0.0];
    assert!(field_distance(&base, probe) < 0.0);
    assert!(field_distance(&g, probe) > 0.0);
    let m = synthesize_mesh(&g, MeshQuality::Low).expect("synthesis");
    assert_closed_valid("subtractive blob", &m);
    let before = top_in_window(mesh(0, 0), 0.03);
    let after = top_in_window(&m, 0.03);
    assert!(after < before - 0.01, "top {before} -> {after}");
}

fn truncated_tail(truncation: f32) -> AnatomyGraph {
    let mut g = graph(0);
    let i = g.node_index("tail").expect("tail");
    g.nodes[i].segments.truncate(2);
    g.nodes[i].truncation = truncation;
    g
}

#[test]
fn truncated_tail_ends_in_a_blunt_valid_stump() {
    let g = truncated_tail(0.5);
    let tail = g.node("tail").expect("tail");
    let last = &tail.segments[1];
    let d = sub(last.end, last.start);
    let l = len(d);
    let beyond = [last.end[0] + d[0] / l * 0.02, last.end[1] + d[1] / l * 0.02, last.end[2] + d[2] / l * 0.02];
    // 2 cm past the cut: outside the blunt stump, inside a full rounded cap.
    assert!(field_distance(&g, beyond) > 0.0);
    assert!(field_distance(&truncated_tail(1.0), beyond) < 0.0);
    let m = synthesize_mesh(&g, MeshQuality::Low).expect("synthesis");
    assert_closed_valid("truncated tail", &m);
    let ti = g.node_index("tail").expect("tail") as u16;
    assert!(m.regions.contains(&ti));
}

#[test]
fn thin_ears_still_give_a_closed_mesh() {
    let mut g = graph(0);
    for n in g.nodes.iter_mut().filter(|n| n.id.starts_with("ear.")) {
        for s in n.segments.iter_mut() {
            s.radii_start[1] = 0.001;
            s.radii_end[1] = 0.001;
        }
    }
    let (m, stats) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert_closed_valid("2 mm ears", &m);
    assert!(stats.thickened_nodes.iter().any(|n| n == "ear.left"));
    assert!(stats.thickened_nodes.iter().any(|n| n == "ear.right"));
}

#[test]
fn thin_feature_stabilisation_is_reported() {
    let s = &cached(0, 0).1;
    assert!(s.thickened_nodes.iter().any(|n| n == "ear.left"), "{:?}", s.thickened_nodes);
    assert!(s.thickened_nodes.iter().any(|n| n == "tail"), "{:?}", s.thickened_nodes);
    assert!(!s.thickened_nodes.iter().any(|n| n == "torso"), "{:?}", s.thickened_nodes);
}
