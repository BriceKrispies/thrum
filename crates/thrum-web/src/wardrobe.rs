//! The parts a body can put on: skin, hair, clothes and things to hold, all bound to one rig.
//! `scripts/characters/prepare.py` writes the file this reads.
use std::collections::BTreeMap;
use thrum_core::math::Xf;
use thrum_core::mesh::{SkinnedMesh, Vertex};
use thrum_core::skeleton::Skeleton;
use thrum_core::Vec3;

struct Part {
    id: String,
    material: String,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    /// Per vertex of the skin, a bit for each garment that lies over it; empty for other parts.
    cover: Vec<u32>,
    /// The second half of the mesh is the inside of the cloth.
    lined: bool,
}

/// The meshes of a parts file, and its header. `bone` numbers the bones it names.
fn read(bytes: &[u8], bone: impl Fn(&str) -> Result<usize, String>) -> Result<(Vec<Part>, serde_json::Value), String> {
    const V: usize = std::mem::size_of::<Vertex>();
    let short = || "the parts file is cut short".to_string();
    let len = u32::from_le_bytes(bytes.get(..4).ok_or_else(short)?.try_into().map_err(|_| short())?) as usize;
    let head: serde_json::Value = serde_json::from_slice(bytes.get(4..4 + len).ok_or_else(short)?).map_err(|e| e.to_string())?;
    let number = |v: &serde_json::Value| v.as_u64().unwrap_or(0) as usize;
    let vertices = 4 + len;
    let indices = vertices + number(&head["vertices"]) * V;
    let mut cover = indices + number(&head["indices"]) * 4;
    let list = |k: &str| head[k].as_array().cloned().unwrap_or_default();
    let bones = list("bones").iter().map(|b| bone(&text(b)).map(|i| i as u16)).collect::<Result<Vec<u16>, String>>()?;
    let mut parts = Vec::new();
    for p in list("parts") {
        let (v0, vn) = (number(&p["vertices"][0]), number(&p["vertices"][1]));
        let (i0, n) = (number(&p["indices"][0]), number(&p["indices"][1]));
        let raw = bytes.get(vertices + v0 * V..vertices + (v0 + vn) * V).ok_or_else(short)?;
        let mut own: Vec<Vertex> = bytemuck::pod_collect_to_vec(raw);
        for v in &mut own {
            for j in &mut v.joints {
                *j = bones.get(*j as usize).copied().unwrap_or(0);
            }
        }
        let words = |at: usize, n: usize| bytes.get(at..at + n * 4).map(bytemuck::pod_collect_to_vec::<u8, u32>).ok_or_else(short);
        let mut over = Vec::new();
        if p["cover"].as_bool() == Some(true) {
            over = words(cover, vn)?;
            cover += vn * 4;
        }
        parts.push(Part {
            id: text(&p["id"]),
            material: text(&p["material"]),
            vertices: own,
            indices: words(indices + i0 * 4, n)?,
            cover: over,
            lined: p["lined"].as_bool() == Some(true),
        });
    }
    Ok((parts, head))
}

/// Things that stand still: every one placed, merged into a mesh per material.
pub fn placed(bytes: &[u8], things: &[(String, Xf)]) -> Result<BTreeMap<String, SkinnedMesh>, String> {
    let (parts, _) = read(bytes, |_| Ok(0))?;
    let mut out: BTreeMap<String, SkinnedMesh> = BTreeMap::new();
    for (kind, at) in things {
        for p in parts.iter().filter(|p| p.id == *kind) {
            let m = out.entry(p.material.clone()).or_default();
            let base = m.vertices.len() as u32;
            m.vertices.extend(p.vertices.iter().map(|v| {
                let t = at.dir(Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]));
                Vertex { pos: at.point(v.pos.into()).into(), normal: at.dir(v.normal.into()).into(), tangent: [t.x, t.y, t.z, v.tangent[3]], ..*v }
            }));
            m.indices.extend(p.indices.iter().map(|i| i + base));
        }
    }
    for (material, m) in &mut out {
        whole(m, material);
    }
    Ok(out)
}

/// Fill in a mesh as being all one part.
pub fn whole(m: &mut SkinnedMesh, name: &str) {
    m.parts = vec![name.to_string()];
    m.vertex_part = vec![0; m.vertices.len()];
    m.vertex_u = vec![0.0; m.vertices.len()];
}

pub struct Wardrobe {
    parts: Vec<Part>,
    /// Garments in the order of their bits in `Part::cover`.
    covers: Vec<String>,
    /// The head bone, and the point between the eyes in its frame.
    pub head: usize,
    pub eyes: Vec3,
    pub chest: usize,
    pub hands: [usize; 2],
    /// Bones of the head and chest, which are in the way when looking out from between them.
    upper: Vec<usize>,
}

/// Parts that would only get in the way of the first-person view.
fn in_the_way(id: &str) -> bool {
    id.starts_with("hair_")
        || id.ends_with("_body")
        || id.ends_with("_belts")
        || id.ends_with("_hood")
        || id.ends_with("_shoulder")
        || id == "eyes"
        || id == "brows"
}

fn text(v: &serde_json::Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

impl Wardrobe {
    pub fn read(bytes: &[u8], skel: &Skeleton) -> Result<Wardrobe, String> {
        let bone = |n: &str| skel.bone_index(n).ok_or_else(|| format!("the rig has no bone `{n}`"));
        let (parts, header) = read(bytes, bone)?;
        let head = bone("Head")?;
        // A head of someone's own making need not have eyes as a part: then they are where eyes usually are.
        let mid = match parts.iter().find(|p| p.id == "eyes") {
            Some(own) => own.vertices.iter().map(|v| Vec3::from(v.pos)).sum::<Vec3>() / own.vertices.len().max(1) as f32,
            None => skel.rest_world[head].t + Vec3::new(0.0, 0.08, 0.08),
        };
        let eyes = skel.rest_world[head].inverse().point(mid + Vec3::Z * 0.02);
        Ok(Wardrobe {
            parts,
            covers: header["covers"].as_array().into_iter().flatten().map(text).collect(),
            head,
            eyes,
            chest: bone("spine_03")?,
            hands: [bone("hand_l")?, bone("hand_r")?],
            upper: ["Head", "neck_01", "spine_03", "spine_02", "clavicle_l", "clavicle_r"].iter().map(|b| bone(b)).collect::<Result<_, _>>()?,
        })
    }

    fn shown<'a>(&'a self, worn: &'a [String], inside: bool) -> impl Iterator<Item = (usize, &'a Part)> {
        self.parts.iter().enumerate().filter(move |(_, p)| match p.id.strip_suffix("_cap") {
            // The balls that close the sleeves are for the view from the chest alone.
            Some(style) => inside && worn.contains(&format!("{style}_arms")),
            None => worn.contains(&p.id) && !(inside && in_the_way(&p.id)),
        })
    }

    /// The parts to draw, by number, for each material.
    pub fn by_material(&self, worn: &[String], inside: bool) -> BTreeMap<String, Vec<usize>> {
        let mut out: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, p) in self.shown(worn, inside) {
            out.entry(p.material.clone()).or_default().push(i);
        }
        out
    }

    /// The garments worn, as bits.
    pub fn covers(&self, worn: &[String]) -> u32 {
        self.covers.iter().enumerate().filter(|(_, c)| worn.contains(c)).fold(0, |bits, (i, _)| bits | 1 << i)
    }

    /// Everything shown in one material. Skin under clothes is left out, as are
    /// the head and chest from inside them.
    pub fn mesh(&self, material: &str, worn: &[String], inside: bool) -> SkinnedMesh {
        let bits = self.covers(worn);
        let mut m = SkinnedMesh::default();
        for (_, p) in self.shown(worn, inside).filter(|(_, p)| p.material == material) {
            let base = m.vertices.len() as u32;
            let sleeves = p.id.ends_with("_cap") || p.id.ends_with("_arms") || p.id.ends_with("_bracers");
            let upper = |v: &Vertex| v.joints.iter().zip(v.weights).filter(|(j, _)| self.upper.contains(&(**j as usize))).map(|(_, w)| w).sum::<f32>() > 0.4;
            // A sleeve seen from the chest starts at the ball that closes it.
            let start =
                p.id.strip_suffix("_arms")
                    .filter(|_| inside)
                    .and_then(|style| self.parts.iter().find(|c| c.id == format!("{style}_cap")))
                    .map_or(0.0, |c| c.vertices.iter().map(|v| v.pos[0].abs()).sum::<f32>() / c.vertices.len() as f32);
            let hidden: Vec<bool> = p
                .vertices
                .iter()
                .enumerate()
                .map(|(i, v)| p.cover.get(i).is_some_and(|c| c & bits != 0) || inside && !sleeves && upper(v) || v.pos[0].abs() < start)
                .collect();
            m.vertices.extend_from_slice(&p.vertices);
            // From within, only what faces the eye from outside is drawn: no looking into hollow clothes.
            let shown = if inside && p.lined { &p.indices[..p.indices.len() / 2] } else { &p.indices[..] };
            m.indices.extend(
                shown
                    .chunks_exact(3)
                    .filter(|t| if start > 0.0 { !t.iter().any(|i| hidden[*i as usize]) } else { !t.iter().all(|i| hidden[*i as usize]) })
                    .flatten()
                    .map(|i| i + base),
            );
        }
        whole(&mut m, material);
        m
    }
}
