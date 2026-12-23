//! The fur map: per-texel fur length, strand density, droop and clumping, baked over the mesh's UV
//! layout alongside the albedo (`BakedTextures::fur`). The renderer grows shell fur from it
//! (docs/rendering.md, "Fur"); the export ignores it.
//!
//! Lengths come from the semantic parts (`MeshData::part_ids`) and, inside a part, from where the
//! surface faces: the chest ruff is the front of the neck and the forechest, the belly is the
//! underside of the trunk, the feathering is the back of the legs. Bare parts (eyes, nose, mouth,
//! claws, pads) and hard tissues get exactly zero. Every default is overridable through art keys
//! (`fur.length.<region>`, `fur.density`, `fur.clump`, `fur.droop`, `fur.tip_lighten`,
//! `fur.spacing`, `fur.length_scale`, `fur.enabled`), so `SetSurface` revisions can tune the coat.
//! See docs/materials.md, "Fur map".

use crate::marking::Body;
use crate::parts::{classify, has_part_channel, weld, LimbSeg, PartClass, Region};
use crate::vmath::*;
use thrum_gen_core::{AnatomyGraph, FurParams, MeshData, TextureImage, Tissue};

/// Height of the creature the default lengths are written for (the dog benchmark), metres.
pub(crate) const REFERENCE_HEIGHT: f32 = 0.35;

/// Fur regions, in the order of [`REGION_KEYS`] and of every per-region table.
pub(crate) const FACE: usize = 0;
pub(crate) const MUZZLE: usize = 1;
pub(crate) const BODY: usize = 2;
pub(crate) const BELLY: usize = 3;
pub(crate) const CHEST: usize = 4;
pub(crate) const EAR: usize = 5;
pub(crate) const TAIL: usize = 6;
pub(crate) const TAIL_TIP: usize = 7;
pub(crate) const LEG: usize = 8;
pub(crate) const FEATHER: usize = 9;
pub(crate) const PAW: usize = 10;
const REGIONS: usize = 11;

/// The `<region>` of the `fur.length.<region>` art keys.
pub(crate) const REGION_KEYS: [&str; REGIONS] = ["face", "muzzle", "body", "belly", "chest", "ear", "tail", "tail_tip", "leg", "feather", "paw"];

/// Default lengths in metres on a creature [`REFERENCE_HEIGHT`] tall: short plush body, very short
/// face, bare muzzle, long hanging ears, a long chest ruff, a plume tail longest at the tip,
/// feathered backs of the legs and a medium belly.
const DEFAULT_LENGTH: [f32; REGIONS] = [0.0025, 0.0, 0.008, 0.012, 0.022, 0.020, 0.018, 0.030, 0.006, 0.013, 0.003];
/// Strand density `0..1` (share of strand cells that grow a strand).
const DENSITY: [f32; REGIONS] = [0.95, 0.9, 0.9, 0.85, 0.85, 0.9, 0.8, 0.8, 0.9, 0.8, 0.95];
/// How far strands lie down toward gravity, `0..1`: ears hang, the ruff and belly fall, the face
/// and paws stand short and neat.
const DROOP: [f32; REGIONS] = [0.15, 0.1, 0.2, 0.6, 0.55, 0.9, 0.35, 0.2, 0.25, 0.6, 0.2];
/// Clumping relative to the global `fur.clump`: silky ears and plumes clump most.
const CLUMP: [f32; REGIONS] = [0.4, 0.3, 0.6, 0.8, 1.0, 1.2, 1.0, 1.1, 0.6, 1.0, 0.3];

/// Zones that never carry fur, whatever their part.
const BARE_ZONES: [&str; 6] = ["nose", "mouth", "lips", "pad", "hoof", "horn"];
/// Smoothing rounds of the per-vertex values over the welded mesh, so lengths change gradually
/// across part boundaries.
const BLUR_ROUNDS: usize = 3;

/// The coat as the art direction asks for it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FurSettings {
    pub enabled: bool,
    /// Length per region, metres.
    pub length: [f32; REGIONS],
    /// Multiplier of the per-region densities.
    pub density: f32,
    /// Global clumping strength `0..1`.
    pub clump: f32,
    /// Multiplier of the per-region droop.
    pub droop: f32,
    pub tip_lighten: f32,
    /// Distance between strands, metres.
    pub spacing: f32,
}

/// Reads the fur art keys. Default lengths and strand spacing scale with `height` (the creature's
/// bind-pose height) relative to [`REFERENCE_HEIGHT`]; explicit `fur.length.<region>` values are
/// metres and are used as given (times `fur.length_scale`). Fur is on by default for the fur
/// surface treatment only.
pub(crate) fn fur_settings(graph: &AnatomyGraph, height: f32, furred: bool) -> FurSettings {
    let get = |key: &str| graph.art.get(key).copied().filter(|v| v.is_finite());
    let scale = if height.is_finite() { clampf(height / REFERENCE_HEIGHT, 0.25, 8.0) } else { 1.0 };
    let length_scale = get("fur.length_scale").unwrap_or(1.0).max(0.0);
    let mut length = [0.0f32; REGIONS];
    for (k, key) in REGION_KEYS.iter().enumerate() {
        let metres = get(&format!("fur.length.{key}")).unwrap_or(DEFAULT_LENGTH[k] * scale);
        length[k] = (metres * length_scale).clamp(0.0, 1.0);
    }
    // The face vocabulary's ear fur, in ear widths, when set and no `fur.length.ear` overrides it.
    if let (Some(k), None) = (get("face.ear.fur.length").filter(|k| *k > 0.0), get("fur.length.ear")) {
        let width = crate::marking::Body::new(graph).face.ear_width;
        if width > 0.0 {
            length[EAR] = (k * width * length_scale).clamp(0.0, 1.0);
        }
    }
    FurSettings {
        enabled: get("fur.enabled").map_or(furred, |v| v >= 0.5),
        length,
        density: get("fur.density").unwrap_or(1.0).clamp(0.0, 2.0),
        clump: get("fur.clump").unwrap_or(0.5).clamp(0.0, 1.0),
        droop: get("fur.droop").unwrap_or(1.0).clamp(0.0, 3.0),
        tip_lighten: get("fur.tip_lighten").unwrap_or(0.25).clamp(0.0, 1.0),
        spacing: get("fur.spacing").unwrap_or(0.0018 * REFERENCE_HEIGHT * scale).clamp(1e-4, 0.05),
    }
}

/// Per-vertex fur: length (metres), density, droop and clump.
pub(crate) type FurVertex = [f32; 4];

/// A part that is bare by its id alone: eyes (with their lids), nose, mouth (teeth, tongue),
/// horns, claws, hooves and pads.
fn bare_part(id: &str, class: &PartClass) -> bool {
    matches!(class.region, Region::Eye | Region::Nose | Region::Mouth | Region::Horn) || ["/claw", "/hoof", "/nail", "/pad"].iter().any(|s| id.contains(s))
}

/// Weights of the fur regions at a vertex of a part of class `c` at `p` with unit normal `n`.
fn region_weights(c: &PartClass, body: &Body, p: V3, n: V3) -> [f32; REGIONS] {
    let mut w = [0.0f32; REGIONS];
    let fwd = body.spine_dir;
    let facing = dot(n, fwd);
    let belly = smooth(-0.3, -0.75, n[1]);
    match c.region {
        Region::Muzzle => w[MUZZLE] = 1.0,
        Region::Skull | Region::Brow | Region::Cheek | Region::Jaw => w[FACE] = 1.0,
        Region::Ear => w[EAR] = 1.0,
        Region::Neck => {
            // The ruff: the front and underside of the neck.
            let front = smooth(-0.1, 0.5, facing - 0.4 * n[1]);
            w[CHEST] = front;
            w[BODY] = 1.0 - front;
        }
        Region::Ribcage => {
            let chest = smooth(0.05, 0.6, facing) * smooth(0.55, 0.9, body.spine_s(p));
            let under = belly * (1.0 - chest);
            w[CHEST] = chest;
            w[BELLY] = under;
            w[BODY] = 1.0 - chest - under;
        }
        Region::Pelvis | Region::Waist | Region::Trunk => {
            w[BELLY] = belly;
            w[BODY] = 1.0 - belly;
        }
        Region::Limb => match c.seg {
            LimbSeg::Paw => w[PAW] = 1.0,
            LimbSeg::Girdle => {
                w[BELLY] = belly;
                w[BODY] = 1.0 - belly;
            }
            LimbSeg::Upper | LimbSeg::Joint | LimbSeg::Lower => {
                let back = smooth(0.15, 0.65, -facing);
                w[FEATHER] = back;
                w[LEG] = 1.0 - back;
            }
            LimbSeg::Wrist | LimbSeg::Whole => w[LEG] = 1.0,
        },
        Region::Tail => {
            let u = if c.tail_tip { 1.0 } else { sat(body.tail_u(p).unwrap_or(0.5)) };
            let t = u * u.sqrt();
            w[TAIL_TIP] = t;
            w[TAIL] = 1.0 - t;
        }
        _ => w[BODY] = 1.0,
    }
    w
}

/// Fur of every vertex of `mesh`. Bare vertices (bare parts, bare zones, keratin, pads and eyes)
/// are exactly zero; everything else is blended over the welded mesh so lengths change gradually
/// across part boundaries.
pub(crate) fn vertex_fur(mesh: &MeshData, body: &Body, s: &FurSettings) -> Vec<FurVertex> {
    let nv = mesh.positions.len();
    let parts = has_part_channel(mesh);
    let classes: Vec<(PartClass, bool)> = mesh
        .part_ids
        .iter()
        .map(|id| {
            let c = classify(id).0;
            (c, bare_part(id, &c))
        })
        .collect();
    let has_tissue = mesh.tissue.len() == nv;
    let has_zone = mesh.zones.len() == nv;
    let bare: Vec<bool> = (0..nv)
        .map(|i| {
            let tissue = if has_tissue { Tissue::from_index(mesh.tissue[i]) } else { Tissue::Soft };
            let zone = if has_zone { mesh.zone_names.get(usize::from(mesh.zones[i])).map(String::as_str).unwrap_or("") } else { "" };
            matches!(tissue, Tissue::Keratin | Tissue::Pad | Tissue::Eye)
                || BARE_ZONES.contains(&zone)
                || (parts && classes[usize::from(mesh.vertex_part[i])].1)
        })
        .collect();
    let mut cur: Vec<FurVertex> = (0..nv)
        .map(|i| {
            if bare[i] {
                return [0.0; 4];
            }
            let p = mesh.positions[i];
            let n = normalize_or(mesh.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]), [0.0, 1.0, 0.0]);
            let w = if parts {
                region_weights(&classes[usize::from(mesh.vertex_part[i])].0, body, p, n)
            } else {
                let mut w = [0.0f32; REGIONS];
                let belly = smooth(-0.3, -0.75, n[1]);
                w[BELLY] = belly;
                w[BODY] = 1.0 - belly;
                w
            };
            let mut out = [0.0f32; 4];
            // Ear feathering: a longer fringe toward the bottom of the flap.
            let feather = body.face.get("ear.fur", "feathering").filter(|f| *f > 0.0 && w[EAR] > 0.0);
            let ear_k = feather.map_or(1.0, |f| 1.0 + f * smooth(0.45, 1.0, body.ear_w(p).1));
            for k in 0..REGIONS {
                let len = if k == EAR { s.length[k] * ear_k } else { s.length[k] };
                out[0] += w[k] * len;
                out[1] += w[k] * DENSITY[k];
                out[2] += w[k] * DROOP[k];
                out[3] += w[k] * CLUMP[k];
            }
            [out[0], sat(out[1] * s.density), sat(out[2] * s.droop), sat(out[3] * s.clump)]
        })
        .collect();

    // Smooth over the welded mesh (a UV seam never splits the fur), keeping bare vertices at zero.
    let (canon, first_of) = weld(&mesh.positions);
    let nc = first_of.len();
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); nc];
    for tri in mesh.indices.chunks_exact(3) {
        for k in 0..3 {
            let (a, b) = (canon[tri[k] as usize], canon[tri[(k + 1) % 3] as usize]);
            if a != b {
                adj[a as usize].push(b);
                adj[b as usize].push(a);
            }
        }
    }
    for a in adj.iter_mut() {
        a.sort_unstable();
        a.dedup();
    }
    let mut welded_bare = vec![false; nc];
    let mut welded: Vec<FurVertex> = vec![[0.0; 4]; nc];
    let mut count = vec![0u32; nc];
    for i in 0..nv {
        let c = canon[i] as usize;
        welded_bare[c] |= bare[i];
        for k in 0..4 {
            welded[c][k] += cur[i][k];
        }
        count[c] += 1;
    }
    for c in 0..nc {
        if welded_bare[c] {
            welded[c] = [0.0; 4];
        } else {
            let k = 1.0 / count[c].max(1) as f32;
            welded[c] = welded[c].map(|v| v * k);
        }
    }
    for _ in 0..BLUR_ROUNDS {
        let next: Vec<FurVertex> = (0..nc)
            .map(|c| {
                if welded_bare[c] || adj[c].is_empty() {
                    return welded[c];
                }
                let k = 0.5 / adj[c].len() as f32;
                let mut out = welded[c].map(|v| 0.5 * v);
                for &j in &adj[c] {
                    for (o, v) in out.iter_mut().zip(welded[j as usize]) {
                        *o += k * v;
                    }
                }
                out
            })
            .collect();
        welded = next;
    }
    for (i, v) in cur.iter_mut().enumerate() {
        *v = if bare[i] { [0.0; 4] } else { welded[canon[i] as usize] };
    }
    cur
}

/// Bakes the fur map at `size` texels over the mesh's UV layout: per-vertex fur interpolated
/// barycentrically at every texel centre inside a UV triangle, charts dilated like the other maps.
/// Returns an empty image and zero parameters when fur is off or every length is zero.
pub(crate) fn bake_fur(mesh: &MeshData, body: &Body, s: &FurSettings, size: u32) -> (TextureImage, FurParams) {
    let none = (TextureImage::default(), FurParams::default());
    let nv = mesh.positions.len();
    if !s.enabled || nv == 0 || mesh.uvs.len() != nv || mesh.indices.len() < 3 || mesh.indices.iter().any(|&i| i as usize >= nv) {
        return none;
    }
    let fur = vertex_fur(mesh, body, s);
    let max_length = fur.iter().map(|f| f[0]).fold(0.0f32, f32::max);
    if max_length < 1e-5 {
        return none;
    }
    let su = size.max(1) as usize;
    let sz = su as f64;
    let mut img = TextureImage::new(su as u32, su as u32);
    let mut filled = vec![false; su * su];
    let mut owner = vec![u32::MAX; su * su];
    let charts = crate::bake::chart_ids(mesh);
    let encode = |f: FurVertex| -> [u8; 4] {
        let b = |v: f32| (sat(v) * 255.0 + 0.5) as u8;
        [b(f[0] / max_length), b(f[1]), b(f[2]), b(f[3])]
    };
    for tri in mesh.indices.chunks_exact(3) {
        let idx = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        let uv = idx.map(|i| [mesh.uvs[i][0] as f64 * sz, mesh.uvs[i][1] as f64 * sz]);
        if uv.iter().any(|u| !u[0].is_finite() || !u[1].is_finite()) {
            continue;
        }
        let area = (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1]) - (uv[1][1] - uv[0][1]) * (uv[2][0] - uv[0][0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let lo = |k: usize| uv.iter().map(|u| u[k]).fold(f64::MAX, f64::min).floor().max(0.0) as usize;
        let hi = |k: usize| (uv.iter().map(|u| u[k]).fold(f64::MIN, f64::max).ceil().max(0.0) as usize).min(su - 1);
        for y in lo(1)..=hi(1) {
            for x in lo(0)..=hi(0) {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let w0 = ((uv[1][0] - px) * (uv[2][1] - py) - (uv[1][1] - py) * (uv[2][0] - px)) / area;
                let w1 = ((uv[2][0] - px) * (uv[0][1] - py) - (uv[2][1] - py) * (uv[0][0] - px)) / area;
                let w = [w0, w1, 1.0 - w0 - w1];
                if w.iter().any(|v| *v < -1e-9) {
                    continue;
                }
                let mut f = [0.0f32; 4];
                for k in 0..3 {
                    for (o, v) in f.iter_mut().zip(fur[idx[k]]) {
                        *o += w[k] as f32 * v;
                    }
                }
                let o = y * su + x;
                img.rgba[o * 4..o * 4 + 4].copy_from_slice(&encode(f));
                filled[o] = true;
                owner[o] = charts[idx[0]];
            }
        }
    }
    crate::bake::dilate(&mut [&mut img], &mut filled, &mut owner, su);
    let params = FurParams { max_length, strand_spacing: s.spacing, uv_metres: crate::bake::texel_footprint(mesh, 1), tip_lighten: s.tip_lighten };
    (img, params)
}

/// The edge of the fur map for an albedo of `size` texels: half of it (the fur map is smooth), at
/// least 16.
pub(crate) fn fur_map_size(size: u32) -> u32 {
    (size / 2).max(16)
}

/// The creature's bind-pose height, metres.
pub(crate) fn mesh_height(mesh: &MeshData) -> f32 {
    let (lo, hi) = mesh.bounds();
    (hi[1] - lo[1]).max(0.0)
}
