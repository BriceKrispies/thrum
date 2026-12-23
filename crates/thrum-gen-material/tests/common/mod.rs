#![allow(dead_code)]
//! Shared fixtures: a quadruped graph with landmarks and a plain material descriptor.

use thrum_gen_core::fixtures::quadruped_graph;
use thrum_gen_core::species::SurfaceTreatment;
use thrum_gen_core::{fx, AnatomyGraph, AnatomyNode, Fx, Landmark, MaterialDescriptor, PatternInstance, ResolvedRegionRule, Rgb, Tissue};
use thrum_gen_material::SurfaceSample;

pub fn rgb(r: f64, g: f64, b: f64) -> Rgb {
    [fx(r), fx(g), fx(b)]
}

pub fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

pub fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

pub fn desc() -> MaterialDescriptor {
    MaterialDescriptor {
        surface: SurfaceTreatment::Fur,
        palette: "test".to_string(),
        base: rgb(0.7, 0.4, 0.2),
        belly: rgb(0.95, 0.9, 0.8),
        accent: rgb(0.25, 0.1, 0.05),
        feature: rgb(0.15, 0.35, 0.8),
        eye: rgb(0.1, 0.07, 0.04),
        pattern: PatternInstance::default(),
        region_rules: vec![],
        countershade: fx(0.8),
        roughness: fx(0.8),
        metallic: Fx::ZERO,
        coat: Fx::ZERO,
        greying: Fx::ZERO,
        sheen: Fx::ZERO,
        marks: vec![],
    }
}

pub fn rule(select: &str, color: Rgb, from_t: f64, strength: f64) -> ResolvedRegionRule {
    ResolvedRegionRule { select: select.to_string(), color, from_t: fx(from_t), strength: fx(strength), roughness: None }
}

fn lm(g: &mut AnatomyGraph, name: &str, node: &str, position: [f32; 3]) {
    g.landmarks.insert(name.to_string(), Landmark { position, node: node.to_string(), segment: 0 });
}

/// The reference quadruped with the landmarks the marking programs are placed by.
pub fn graph() -> AnatomyGraph {
    let mut g = quadruped_graph(1.0);
    lm(&mut g, "withers", "torso", [0.0, 0.47, 0.15]);
    lm(&mut g, "croup", "torso", [0.0, 0.46, -0.18]);
    lm(&mut g, "navel", "torso", [0.0, 0.20, -0.02]);
    lm(&mut g, "sternum", "torso", [0.0, 0.20, 0.15]);
    lm(&mut g, "throat", "neck", [0.0, 0.40, 0.33]);
    lm(&mut g, "poll", "head", [0.0, 0.595, 0.37]);
    lm(&mut g, "nose", "head", [0.0, 0.50, 0.56]);
    lm(&mut g, "eye.l", "head", [0.06, 0.545, 0.43]);
    lm(&mut g, "eye.r", "head", [-0.06, 0.545, 0.43]);
    lm(&mut g, "ear_base.l", "ear.left", [0.05, 0.58, 0.35]);
    lm(&mut g, "ear_base.r", "ear.right", [-0.05, 0.58, 0.35]);
    lm(&mut g, "tail_root", "tail", [0.0, 0.37, -0.24]);
    lm(&mut g, "tail_tip", "tail", [0.0, 0.27, -0.52]);
    lm(&mut g, "foot.leg.front.left", "leg.front.left", [0.09, 0.0, 0.185]);
    lm(&mut g, "foot.leg.front.right", "leg.front.right", [-0.09, 0.0, 0.185]);
    lm(&mut g, "foot.leg.hind.left", "leg.hind.left", [0.092, 0.0, -0.175]);
    lm(&mut g, "foot.leg.hind.right", "leg.hind.right", [-0.092, 0.0, -0.175]);
    g
}

pub fn with_art(mut g: AnatomyGraph, values: &[(&str, f32)]) -> AnatomyGraph {
    for (k, v) in values {
        g.art.insert((*k).to_string(), *v);
    }
    g
}

pub fn node<'a>(g: &'a AnatomyGraph, id: &str) -> &'a AnatomyNode {
    g.node(id).expect("fixture node")
}

/// Unit direction from the first segment start to the last segment end.
pub fn flow_of(n: &AnatomyNode) -> [f32; 3] {
    let a = n.segments.first().expect("segment").start;
    let b = n.segments.last().expect("segment").end;
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    [d[0] / l, d[1] / l, d[2] / l]
}

pub fn sample<'a>(n: &'a AnatomyNode, position: [f32; 3], normal: [f32; 3], node_t: f32) -> SurfaceSample<'a> {
    sample_in(n, position, normal, node_t, Tissue::Soft, "")
}

pub fn sample_in<'a>(n: &'a AnatomyNode, position: [f32; 3], normal: [f32; 3], node_t: f32, tissue: Tissue, zone: &'a str) -> SurfaceSample<'a> {
    SurfaceSample { position, normal, node: n, node_t, tissue, zone, flow: flow_of(n) }
}

// ---------------------------------------------------------------- part-labelled fixture meshes

use thrum_gen_core::{MeshData, TextureImage};

/// A tube of quads between `a` and `b`: `rings + 1` rings of `around + 1` vertices (the first and
/// last column share a position, so the tube has a UV seam), one UV rectangle `uv = [x0, y0, w, h]`
/// (u around, v along the axis from `a`), and a semantic part per ring: `parts` lists
/// `(part id, upper limit of the ring parameter 0..1)` in order, so `("head/skull", 0.4)` labels
/// the rings below 40 % of the way from `a` to `b`.
pub struct Tube<'a> {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub radius: f32,
    pub rings: usize,
    pub around: usize,
    pub uv: [f32; 4],
    pub parts: Vec<(&'a str, f32)>,
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

/// The index of `name` in the mesh's part table, added when absent.
pub fn part_index(m: &mut MeshData, name: &str) -> u16 {
    match m.part_ids.iter().position(|p| p == name) {
        Some(i) => i as u16,
        None => {
            m.part_ids.push(name.to_string());
            (m.part_ids.len() - 1) as u16
        }
    }
}

/// Append a tube to a mesh (node 0 of the fixture graph, no tissue or zone data).
pub fn push_tube(m: &mut MeshData, t: &Tube) {
    let axis = unit(sub(t.b, t.a));
    // The seam (theta = 0) points down for a tube that lies down, and to the rear for one that stands.
    let down = [0.0f32, -1.0, 0.0];
    let along_down = axis[0] * down[0] + axis[1] * down[1] + axis[2] * down[2];
    let e1 = if axis[1].abs() > 0.9 {
        unit([0.0, 0.0, -1.0])
    } else {
        unit([down[0] - axis[0] * along_down, down[1] - axis[1] * along_down, down[2] - axis[2] * along_down])
    };
    let e2 = cross(axis, e1);
    if m.region_names.is_empty() {
        m.region_names = vec!["torso".to_string()];
    }
    let base = m.positions.len() as u32;
    let w = t.around + 1;
    for i in 0..=t.rings {
        let s = i as f32 / t.rings as f32;
        let part = t.parts.iter().find(|(_, limit)| s < *limit).or(t.parts.last()).map(|p| p.0).unwrap_or("body");
        let part = part_index(m, part);
        for j in 0..=t.around {
            let th = std::f32::consts::TAU * j as f32 / t.around as f32;
            let radial = [e1[0] * th.cos() + e2[0] * th.sin(), e1[1] * th.cos() + e2[1] * th.sin(), e1[2] * th.cos() + e2[2] * th.sin()];
            let c = [t.a[0] + (t.b[0] - t.a[0]) * s, t.a[1] + (t.b[1] - t.a[1]) * s, t.a[2] + (t.b[2] - t.a[2]) * s];
            m.positions.push([c[0] + radial[0] * t.radius, c[1] + radial[1] * t.radius, c[2] + radial[2] * t.radius]);
            m.normals.push(radial);
            m.uvs.push([t.uv[0] + t.uv[2] * j as f32 / t.around as f32, t.uv[1] + t.uv[3] * s]);
            m.regions.push(0);
            m.region_t.push(0.1);
            m.vertex_part.push(part);
        }
    }
    for i in 0..t.rings {
        for j in 0..t.around {
            let (a, b) = (base + (i * w + j) as u32, base + (i * w + j + 1) as u32);
            let (c, d) = (base + ((i + 1) * w + j) as u32, base + ((i + 1) * w + j + 1) as u32);
            m.indices.extend_from_slice(&[a, b, c, b, d, c]);
        }
    }
}

pub fn px(img: &TextureImage, x: usize, y: usize) -> [f32; 3] {
    let o = (y * img.width as usize + x) * 4;
    [img.rgba[o] as f32 / 255.0, img.rgba[o + 1] as f32 / 255.0, img.rgba[o + 2] as f32 / 255.0]
}

/// The texel at a UV coordinate.
pub fn at_uv(img: &TextureImage, u: f32, v: f32) -> [f32; 3] {
    let (w, h) = (img.width as f32, img.height as f32);
    px(img, ((u * w) as usize).min(img.width as usize - 1), ((v * h) as usize).min(img.height as usize - 1))
}

/// The dog benchmark's coat, cream and nail colours (examples/reference/dog-target.md).
pub fn dog_desc() -> MaterialDescriptor {
    let mut d = desc();
    d.palette = "ginger".to_string();
    d.base = rgb(0xdb as f64 / 255.0, 0x6d as f64 / 255.0, 0x13 as f64 / 255.0);
    d.belly = rgb(0xf0 as f64 / 255.0, 0xdc as f64 / 255.0, 0xc0 as f64 / 255.0);
    d.accent = rgb(0xa4 as f64 / 255.0, 0x42 as f64 / 255.0, 0x18 as f64 / 255.0);
    d.countershade = fx(0.75);
    d.roughness = fx(0.82);
    d.pattern.seed = 42;
    d
}

/// The fixture graph designed as the round `soft` archetype, with baked form shading and marking
/// rims switched off so colours can be compared (extra art values in `extra`).
pub fn dog_graph(extra: &[(&str, f32)]) -> AnatomyGraph {
    let mut g = with_art(graph(), &[("paint.occlusion", 0.0), ("paint.toplight", 0.0), ("paint.marking_rim", 0.0)]);
    for (k, v) in extra {
        g.art.insert((*k).to_string(), *v);
    }
    g.design = Some(thrum_gen_core::Design { archetype: "soft".to_string(), ..Default::default() });
    g
}
