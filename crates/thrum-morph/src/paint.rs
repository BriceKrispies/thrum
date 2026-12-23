//! Procedural coloration. Painting reads only the mesh's semantic labels and the
//! material definition, so a colour edit never touches geometry or the rig.
use thrum_core::blueprint::{Blueprint, PartInstance};
use thrum_core::def::{CreatureDef, PaintKind};
use thrum_core::math::smoothstep;
use thrum_core::mesh::{srgb_to_linear, SkinnedMesh, KIND_BODY, KIND_GLOSS};
use thrum_core::rng::noise3;
use thrum_core::Vec3;

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Part instances a name refers to: an exact instance name, or every instance of a
/// definition id (both sides of a mirrored part).
fn instances<'a>(bp: &'a Blueprint, name: &str) -> Vec<&'a PartInstance> {
    bp.parts.iter().filter(|p| p.name == name || p.def_id == name).collect()
}

/// Fill vertex colours (linear RGB, roughness in alpha) from the creature's materials.
pub fn paint(def: &CreatureDef, bp: &Blueprint, mesh: &mut SkinnedMesh) {
    let mats = &def.materials;
    let fallback = mats.surfaces.get("body").copied();
    let nose = srgb_to_linear(mats.nose_color);
    // Pre-resolve mask centres.
    let masks: Vec<Vec<Vec3>> = mats
        .layers
        .iter()
        .map(|l| match &l.kind {
            PaintKind::Mask { anchor, at, .. } => {
                instances(bp, anchor).iter().map(|p| p.point(Vec3::new(at[0] * if p.side.sign() < 0.0 { -1.0 } else { 1.0 }, at[1], at[2]))).collect()
            }
            _ => Vec::new(),
        })
        .collect();
    for i in 0..mesh.vertices.len() {
        let part = &bp.parts[mesh.vertex_part[i] as usize];
        let v = &mut mesh.vertices[i];
        if v.kind == KIND_GLOSS {
            v.color = [nose[0], nose[1], nose[2], 0.22];
            continue;
        }
        if v.kind != KIND_BODY {
            continue;
        }
        let Some(surface) = mats.surfaces.get(&part.material).copied().or(fallback) else {
            continue;
        };
        let mut c = srgb_to_linear(surface.color);
        let pos = Vec3::from(v.pos);
        let n = Vec3::from(v.normal);
        let u = mesh.vertex_u[i];
        for (li, layer) in mats.layers.iter().enumerate() {
            if !layer.parts.is_empty() && !layer.parts.iter().any(|p| *p == part.def_id) {
                continue;
            }
            let w = match &layer.kind {
                PaintKind::Underside { softness } => smoothstep(-softness.max(0.01), softness.max(0.01), -n.y - 0.35),
                PaintKind::Distal { start, softness } => smoothstep(start - softness.max(0.005), start + softness.max(0.005), u),
                PaintKind::Spots { scale, threshold, seed } => {
                    let v = noise3(*seed, pos / scale.max(0.002));
                    smoothstep(threshold - 0.06, threshold + 0.06, v)
                }
                PaintKind::Mask { radius, softness, .. } => {
                    let d = masks[li].iter().map(|c| (pos - *c).length()).fold(f32::MAX, f32::min);
                    1.0 - smoothstep(radius - softness.max(0.002), radius + softness.max(0.002), d)
                }
                PaintKind::Bands { count, width } => {
                    let f = (u * count).fract();
                    let e = 0.06;
                    smoothstep(0.0, e, f) * (1.0 - smoothstep(*width, width + e, f))
                }
                PaintKind::Front { softness } => {
                    let face = part.frame.r * Vec3::Z;
                    smoothstep(0.0, softness.max(0.01), n.dot(face) - 0.25) * smoothstep(0.02, 0.2, u) * (1.0 - smoothstep(0.8, 0.98, u))
                }
            };
            c = mix(c, srgb_to_linear(layer.color), (w * layer.amount).clamp(0.0, 1.0));
        }
        v.color = [c[0], c[1], c[2], surface.roughness];
    }
    soften(mesh, 3);
}

/// Soften colour boundaries. Materials and layers are assigned per vertex from part
/// labels, which leaves stair-stepped edges where two parts meet; averaging each body
/// vertex with its neighbours a few times turns those into soft transitions.
pub fn soften(mesh: &mut SkinnedMesh, passes: usize) {
    let n = mesh.vertices.len();
    let mut neighbours: Vec<Vec<u32>> = vec![Vec::new(); n];
    for t in mesh.indices.chunks_exact(3) {
        for k in 0..3 {
            let (a, b) = (t[k] as usize, t[(k + 1) % 3]);
            if mesh.vertices[a].kind == KIND_BODY && mesh.vertices[b as usize].kind == KIND_BODY {
                neighbours[a].push(b);
            }
        }
    }
    for _ in 0..passes {
        let before: Vec<[f32; 4]> = mesh.vertices.iter().map(|v| v.color).collect();
        for (i, list) in neighbours.iter().enumerate() {
            if list.is_empty() {
                continue;
            }
            let mut sum = before[i];
            for j in list {
                for k in 0..4 {
                    sum[k] += before[*j as usize][k];
                }
            }
            let inv = 1.0 / (list.len() as f32 + 1.0);
            mesh.vertices[i].color = [sum[0] * inv, sum[1] * inv, sum[2] * inv, sum[3] * inv];
        }
    }
}

/// A painted stroke resolved to model space (rest pose).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Decal {
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f32,
    /// Linear RGB.
    pub color: [f32; 3],
}

/// Resolve decal strokes to model space. Each stroke is split into short segments
/// whose ends are projected onto the body surface, so a stroke authored roughly near
/// the surface hugs it.
pub fn resolve_decals(def: &CreatureDef, bp: &Blueprint) -> Vec<Decal> {
    const SEGMENTS: usize = 4;
    let field = crate::surface::Field::new(bp);
    let project = |mut p: Vec3| -> Vec3 {
        for _ in 0..8 {
            let d = field.eval(p);
            let g = field.gradient(p, 0.002).normalize_or(Vec3::Y);
            p -= g * d;
        }
        p
    };
    let mut out = Vec::new();
    for d in &def.materials.decals {
        for p in instances(bp, &d.anchor) {
            let flip = if p.side.sign() < 0.0 { -1.0 } else { 1.0 };
            let a = p.point(Vec3::new(d.a[0] * flip, d.a[1], d.a[2]));
            let b = p.point(Vec3::new(d.b[0] * flip, d.b[1], d.b[2]));
            let pts: Vec<Vec3> = (0..=SEGMENTS).map(|i| project(a.lerp(b, i as f32 / SEGMENTS as f32))).collect();
            for w in pts.windows(2) {
                out.push(Decal { a: w[0], b: w[1], radius: d.radius * p.scale, color: srgb_to_linear(d.color) });
            }
        }
    }
    out
}
