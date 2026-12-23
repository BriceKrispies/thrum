//! Import of ordinary GLB files as external assets: mesh, optional skin, animations, textures.
//! A GLB carries one anatomical state, so nothing here invents a developmental history.

use crate::glb_read::{accessor_layout, as_idx, idx, list, read_f64, read_u32, split_container, view_range, Layout};
use crate::png_io::decode_png;
use crate::xform::{
    affine_inverse, compose, decompose, det3, is_identity, mat_mul, qnorm, qslerp, transform_covector, transform_normal, transform_point, transform_vector,
    IDENTITY_MAT,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{AnimationClip, BakedTextures, Bone, JointDef, JointKind, MeshData, MorphTarget, OntogenError, Pose, Result, RigData, Transform};

/// Sample rate of imported animation clips.
const CLIP_FPS: f64 = 30.0;

/// What an external GLB contained.
#[derive(Clone, Debug)]
pub struct ImportedAsset {
    pub name: String,
    /// One entry per triangle-list primitive, in document order.
    pub meshes: Vec<MeshData>,
    pub rig: Option<RigData>,
    pub clips: Vec<AnimationClip>,
    pub textures: Option<BakedTextures>,
    pub generator: Option<String>,
    /// `asset.extras`, or null.
    pub extras: Value,
    /// `asset.extras.ontogen` when the file was written by Ontogen.
    pub ontogen_origin: Option<Value>,
    /// Always false: a GLB has no seed, species or event history.
    pub has_developmental_history: bool,
    pub notes: Vec<String>,
}

fn invalid(message: impl Into<String>) -> OntogenError {
    OntogenError::new("glb.invalid", message).hint("run validate_glb on the file to see every structural problem")
}

fn unsupported(message: impl Into<String>, hint: &str) -> OntogenError {
    OntogenError::new("glb.unsupported", message).hint(hint)
}

struct Doc<'a> {
    json: &'a Value,
    bin: &'a [u8],
}

impl Doc<'_> {
    fn layout(&self, accessor: usize) -> Result<Layout> {
        if list(self.json, "accessors").get(accessor).is_some_and(|a| a.get("sparse").is_some()) {
            return Err(unsupported(format!("accessor {accessor} is sparse and is read by the import"), "export without sparse accessors"));
        }
        accessor_layout(self.json, self.bin.len(), accessor).map_err(invalid)
    }

    fn floats(&self, accessor: usize, components: usize) -> Result<Vec<f64>> {
        let l = self.layout(accessor)?;
        if l.components != components {
            return Err(invalid(format!("accessor {accessor} has {} components, expected {components}", l.components)));
        }
        Ok(read_f64(self.bin, &l))
    }
}

fn check_supported(json: &Value) -> Result<()> {
    for e in list(json, "extensionsRequired").iter().filter_map(Value::as_str) {
        let hint = match e {
            "KHR_draco_mesh_compression" => "decompress the mesh first (for example gltf-transform draco --decode)",
            "KHR_texture_basisu" | "EXT_texture_webp" => "convert the textures to PNG first",
            "KHR_mesh_quantization" | "KHR_texture_transform" | "KHR_materials_unlit" => continue,
            _ => "remove the extension or convert the file to plain glTF 2.0",
        };
        return Err(unsupported(format!("required extension `{e}` is not supported"), hint).subject(e));
    }
    for (i, buf) in list(json, "buffers").iter().enumerate() {
        if buf.get("uri").is_some() || i > 0 {
            return Err(unsupported(
                format!("buffer {i} is external or not the GLB-stored buffer"),
                "embed all data in the GLB binary chunk (gltf-transform copy or Blender export as .glb)",
            ));
        }
    }
    Ok(())
}

fn node_transform(node: &Value) -> Transform {
    let nums = |key: &str, n: usize| crate::glb_read::numbers(node, key).filter(|v| v.len() == n);
    if let Some(m) = nums("matrix", 16) {
        let mut a = [0.0f64; 16];
        a.copy_from_slice(&m);
        let (t, q, s) = decompose(&a);
        return Transform { translation: t.map(|v| v as f32), rotation: q.map(|v| v as f32), scale: s.map(|v| v as f32) };
    }
    let t = nums("translation", 3).unwrap_or_else(|| vec![0.0; 3]);
    let r = nums("rotation", 4).unwrap_or_else(|| vec![0.0, 0.0, 0.0, 1.0]);
    let s = nums("scale", 3).unwrap_or_else(|| vec![1.0; 3]);
    let q = qnorm([r[0], r[1], r[2], r[3]]);
    Transform { translation: [t[0] as f32, t[1] as f32, t[2] as f32], rotation: q.map(|v| v as f32), scale: [s[0] as f32, s[1] as f32, s[2] as f32] }
}

/// Column-major local matrix of a node, from `matrix` or from translation, rotation and scale.
fn node_matrix(node: &Value) -> [f64; 16] {
    let nums = |key: &str, n: usize| crate::glb_read::numbers(node, key).filter(|v| v.len() == n);
    if let Some(m) = nums("matrix", 16) {
        let mut a = [0.0f64; 16];
        a.copy_from_slice(&m);
        return a;
    }
    let t = nums("translation", 3).unwrap_or_else(|| vec![0.0; 3]);
    let r = nums("rotation", 4).unwrap_or_else(|| vec![0.0, 0.0, 0.0, 1.0]);
    let sc = nums("scale", 3).unwrap_or_else(|| vec![1.0; 3]);
    compose([t[0], t[1], t[2]], qnorm([r[0], r[1], r[2], r[3]]), [sc[0], sc[1], sc[2]])
}

fn node_parents(nodes: &[Value]) -> Vec<Option<usize>> {
    let mut parent: Vec<Option<usize>> = vec![None; nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        for c in list(n, "children").iter().filter_map(as_idx).filter(|&c| c < nodes.len()) {
            parent[c] = Some(i);
        }
    }
    parent
}

/// World matrix of the first node that instances mesh `mesh`, when it is not the identity.
fn mesh_world(nodes: &[Value], parents: &[Option<usize>], mesh: usize) -> Option<[f64; 16]> {
    let start = nodes.iter().position(|n| idx(n, "mesh") == Some(mesh))?;
    let mut m = node_matrix(&nodes[start]);
    let mut cur = parents[start];
    let mut steps = 0;
    while let Some(p) = cur {
        m = mat_mul(&node_matrix(&nodes[p]), &m);
        cur = parents[p];
        steps += 1;
        if steps > nodes.len() {
            return None;
        }
    }
    (!is_identity(&m)).then_some(m)
}

/// Parse a GLB written by anyone into meshes, rig, clips and textures.
pub fn import_glb(bytes: &[u8]) -> Result<ImportedAsset> {
    let container = split_container(bytes);
    if let Some(p) = container.problems.first() {
        return Err(invalid(format!("[{}] {}", p.code, p.message)));
    }
    let json_range = container.json.ok_or_else(|| invalid("file has no JSON chunk"))?;
    let json: Value = serde_json::from_slice(bytes.get(json_range).unwrap_or(&[])).map_err(|e| invalid(format!("the JSON chunk does not parse: {e}")))?;
    let bin = container.bin.and_then(|r| bytes.get(r)).unwrap_or(&[]);
    if json.get("asset").and_then(|a| a.get("version")).and_then(Value::as_str) != Some("2.0") {
        return Err(invalid("asset.version is not 2.0"));
    }
    check_supported(&json)?;
    let doc = Doc { json: &json, bin };
    let mut notes: Vec<String> = vec!["A GLB carries one anatomical state and no seed, species or event history; the imported asset cannot be \
         developed further or replayed."
        .to_string()];

    let nodes = list(&json, "nodes");
    let rig_info = import_rig(&json, nodes, &doc, &mut notes)?;
    let meshes = import_meshes(&json, nodes, &doc, rig_info.as_ref(), &mut notes)?;
    let rig = rig_info.as_ref().map(|r| r.rig.clone());
    let clips = match &rig_info {
        Some(r) => import_clips(&json, nodes, &doc, r, &mut notes),
        None => Vec::new(),
    };
    let textures = import_textures(&json, &doc, &mut notes)?;

    let asset = json.get("asset");
    let generator = asset.and_then(|a| a.get("generator")).and_then(Value::as_str).map(str::to_string);
    let extras = asset.and_then(|a| a.get("extras")).cloned().unwrap_or(Value::Null);
    let ontogen_origin = extras.get("ontogen").cloned();

    let material_names: Vec<&str> = list(&json, "materials").iter().filter_map(|m| m.get("name")?.as_str()).collect();
    if !material_names.is_empty() {
        notes.push(format!("materials: {}", material_names.join(", ")));
    }
    let named_nodes = nodes.iter().filter(|n| n.get("name").is_some()).count();
    notes.push(format!("{} of {} nodes are named", named_nodes, nodes.len()));

    let scene_name = list(&json, "scenes").get(idx(&json, "scene").unwrap_or(0)).and_then(|s| s.get("name")?.as_str()).map(str::to_string);
    let name = scene_name
        .or_else(|| nodes.first().and_then(|n| n.get("name")?.as_str()).map(str::to_string))
        .or_else(|| list(&json, "meshes").first().and_then(|m| m.get("name")?.as_str()).map(str::to_string))
        .unwrap_or_else(|| "imported".to_string());

    Ok(ImportedAsset { name, meshes, rig, clips, textures, generator, extras, ontogen_origin, has_developmental_history: false, notes })
}

// ---------------------------------------------------------------------- rig

struct RigInfo {
    rig: RigData,
    /// Old joint index (skin order) to rig bone index.
    perm: Vec<usize>,
    /// Node index to rig bone index.
    node_to_bone: BTreeMap<usize, usize>,
}

fn import_rig(json: &Value, nodes: &[Value], doc: &Doc, notes: &mut Vec<String>) -> Result<Option<RigInfo>> {
    let skins = list(json, "skins");
    let Some(skin) = skins.first() else {
        return Ok(None);
    };
    if skins.len() > 1 {
        notes.push(format!("the file has {} skins; only the first was imported", skins.len()));
    }
    let mut joint_nodes: Vec<usize> = Vec::new();
    let mut seen = BTreeSet::new();
    for j in list(skin, "joints") {
        let n = as_idx(j).filter(|&n| n < nodes.len()).ok_or_else(|| invalid("skin lists a joint that is not a node"))?;
        if !seen.insert(n) {
            return Err(invalid(format!("skin lists node {n} twice")));
        }
        joint_nodes.push(n);
    }
    if joint_nodes.is_empty() {
        notes.push("the skin has no joints; no rig was imported".to_string());
        return Ok(None);
    }
    let jc = joint_nodes.len();
    let node_parent = node_parents(nodes);
    let joint_of_node: BTreeMap<usize, usize> = joint_nodes.iter().enumerate().map(|(j, &n)| (n, j)).collect();
    // Nearest joint ancestor of every joint, and the accumulated local transform of the non-joint
    // nodes in between (folded into the joint's bind pose below).
    let mut parent_joint: Vec<Option<usize>> = vec![None; jc];
    let mut carried: Vec<[f64; 16]> = vec![IDENTITY_MAT; jc];
    for (j, &n) in joint_nodes.iter().enumerate() {
        let mut m = IDENTITY_MAT;
        let mut cur = node_parent[n];
        let mut steps = 0usize;
        while let Some(p) = cur {
            if let Some(&pj) = joint_of_node.get(&p) {
                parent_joint[j] = Some(pj);
                break;
            }
            m = mat_mul(&node_matrix(&nodes[p]), &m);
            cur = node_parent[p];
            steps += 1;
            if steps > nodes.len() {
                return Err(invalid("the node hierarchy contains a cycle"));
            }
        }
        carried[j] = m;
    }
    let top_level = parent_joint.iter().filter(|p| p.is_none()).count();
    let synthetic_root = top_level > 1;
    let offset = usize::from(synthetic_root);
    if carried.iter().any(|m| !is_identity(m)) {
        notes.push("transforms of non-joint ancestor nodes were folded into the joints' bind poses".to_string());
    }

    // Parent-first order that keeps the skin's own order whenever it is already parent-first.
    let mut order: Vec<usize> = Vec::with_capacity(jc);
    let mut placed = vec![false; jc];
    while order.len() < jc {
        let before = order.len();
        for j in 0..jc {
            if !placed[j] && parent_joint[j].map(|p| placed[p]).unwrap_or(true) {
                placed[j] = true;
                order.push(j);
            }
        }
        if order.len() == before {
            return Err(invalid("the skin's joint hierarchy contains a cycle"));
        }
    }
    let mut perm = vec![0usize; jc];
    for (new, &old) in order.iter().enumerate() {
        perm[old] = new + offset;
    }
    if order.iter().enumerate().any(|(new, &old)| new != old) {
        notes.push("joints were reordered so that parents precede children; mesh joint indices were remapped".to_string());
    }

    let ibm: Option<Vec<f64>> = match idx(skin, "inverseBindMatrices") {
        None => None,
        Some(a) => {
            let m = doc.floats(a, 16)?;
            if m.len() / 16 < jc {
                notes.push("fewer inverse bind matrices than joints; identity used for the rest".to_string());
            }
            Some(m)
        }
    };

    let mut used_ids = BTreeSet::new();
    let mut bones: Vec<Bone> = Vec::with_capacity(jc + offset);
    if synthetic_root {
        notes.push(format!("the skin has {top_level} top-level joints; a synthetic `root` bone was added as their parent"));
        used_ids.insert("root".to_string());
        let mut unit = [0.0f32; 16];
        for k in [0, 5, 10, 15] {
            unit[k] = 1.0;
        }
        bones.push(Bone {
            id: "root".to_string(),
            parent: None,
            node: String::new(),
            role: "root".to_string(),
            joint: JointDef { role: "root".to_string(), kind: JointKind::Ball, min_deg: [-180.0; 3], max_deg: [180.0; 3] },
            bind_local: Transform::IDENTITY,
            bind_world: unit,
            inverse_bind: unit,
            length: 0.0,
        });
    }
    for (new, &old) in order.iter().enumerate() {
        let node = &nodes[joint_nodes[old]];
        // The exact id Ontogen wrote wins over the (sanitised) node name.
        let base = node
            .get("extras")
            .and_then(|e| e.get("ontogen"))
            .and_then(|o| o.get("bone"))
            .and_then(Value::as_str)
            .or_else(|| node.get("name").and_then(Value::as_str))
            .map(str::to_string)
            .unwrap_or_else(|| format!("joint_{old}"));
        let id = if used_ids.contains(&base) {
            notes.push(format!("duplicate joint name `{base}` was renamed to `{base}_{old}`"));
            format!("{base}_{old}")
        } else {
            base
        };
        used_ids.insert(id.clone());
        let origin = node.get("extras").and_then(|e| e.get("ontogen"));
        let text = |key: &str| origin.and_then(|o| o.get(key)).and_then(Value::as_str).unwrap_or("").to_string();
        let role = text("role");
        let mut inverse_bind = [0.0f32; 16];
        for (k, slot) in inverse_bind.iter_mut().enumerate() {
            *slot = match ibm.as_ref().and_then(|m| m.get(old * 16 + k)) {
                Some(v) => *v as f32,
                None => {
                    if k % 5 == 0 {
                        1.0
                    } else {
                        0.0
                    }
                }
            };
        }
        let bind_world = affine_inverse(&inverse_bind).unwrap_or_else(|| {
            notes.push(format!("the inverse bind matrix of `{id}` is singular; identity used for its bind pose"));
            let mut m = [0.0f32; 16];
            for k in [0, 5, 10, 15] {
                m[k] = 1.0;
            }
            m
        });
        bones.push(Bone {
            id,
            parent: match parent_joint[old] {
                Some(p) => Some(perm[p] as u32),
                None => synthetic_root.then_some(0),
            },
            node: text("node"),
            role: role.clone(),
            joint: JointDef { role, kind: JointKind::Ball, min_deg: [-180.0; 3], max_deg: [180.0; 3] },
            bind_local: if is_identity(&carried[old]) {
                node_transform(node)
            } else {
                let (t, q, sc) = decompose(&mat_mul(&carried[old], &node_matrix(node)));
                Transform { translation: t.map(|v| v as f32), rotation: q.map(|v| v as f32), scale: sc.map(|v| v as f32) }
            },
            bind_world,
            inverse_bind,
            length: 0.0,
        });
        debug_assert_eq!(bones.len() - 1, new + offset);
    }
    // Bone length: distance to the first child's bind offset.
    let child_offsets: Vec<(usize, f32)> = bones
        .iter()
        .filter_map(|b| {
            let t = b.bind_local.translation;
            b.parent.map(|p| (p as usize, (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt()))
        })
        .collect();
    let mut lengths: Vec<Option<f32>> = vec![None; bones.len()];
    for (p, l) in child_offsets {
        lengths[p].get_or_insert(l);
    }
    for (b, l) in bones.iter_mut().zip(lengths) {
        b.length = l.unwrap_or(0.0);
    }
    let node_to_bone = joint_nodes.iter().enumerate().map(|(old, &n)| (n, perm[old])).collect();
    Ok(Some(RigInfo { rig: RigData { bones }, perm, node_to_bone }))
}

// -------------------------------------------------------------------- meshes

fn import_meshes(json: &Value, nodes: &[Value], doc: &Doc, rig: Option<&RigInfo>, notes: &mut Vec<String>) -> Result<Vec<MeshData>> {
    let mut out = Vec::new();
    let parents = node_parents(nodes);
    for (mi, mesh) in list(json, "meshes").iter().enumerate() {
        let world = mesh_world(nodes, &parents, mi);
        for (pi, prim) in list(mesh, "primitives").iter().enumerate() {
            let at = format!("mesh {mi} primitive {pi}");
            // Draco matters only when there is no uncompressed fallback to read.
            if prim.get("extensions").and_then(|e| e.get("KHR_draco_mesh_compression")).is_some() {
                let uncompressed = prim
                    .get("attributes")
                    .and_then(|a| a.get("POSITION"))
                    .and_then(as_idx)
                    .and_then(|a| list(json, "accessors").get(a))
                    .is_some_and(|a| a.get("bufferView").is_some());
                if !uncompressed {
                    return Err(unsupported(
                        format!("{at} uses Draco mesh compression and has no uncompressed accessors"),
                        "decompress the mesh first (for example gltf-transform draco --decode)",
                    ));
                }
            }
            let mode = idx(prim, "mode").unwrap_or(4);
            if mode != 4 {
                notes.push(format!("{at} uses primitive mode {mode}; only triangle lists are imported"));
                continue;
            }
            let attrs = prim.get("attributes").and_then(Value::as_object);
            let attr = |name: &str| attrs.and_then(|a| a.get(name)).and_then(as_idx);
            let Some(pos_acc) = attr("POSITION") else {
                notes.push(format!("{at} has no POSITION attribute and was skipped"));
                continue;
            };
            let flat = doc.floats(pos_acc, 3)?;
            let n = flat.len() / 3;
            let to3 = |f: Vec<f64>| -> Vec<[f32; 3]> { f.chunks_exact(3).map(|c| [c[0] as f32, c[1] as f32, c[2] as f32]).collect() };
            let mut m = MeshData { positions: to3(flat), ..MeshData::default() };

            let same_count = |len: usize, what: &str| -> Result<()> {
                if len == n {
                    Ok(())
                } else {
                    Err(invalid(format!("{at}: {what} has {len} elements but POSITION has {n}")))
                }
            };
            if let Some(a) = attr("NORMAL") {
                m.normals = to3(doc.floats(a, 3)?);
                same_count(m.normals.len(), "NORMAL")?;
            } else {
                notes.push(format!("{at} has no normals"));
            }
            if let Some(a) = attr("TANGENT") {
                m.tangents = doc.floats(a, 4)?.chunks_exact(4).map(|c| [c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32]).collect();
                same_count(m.tangents.len(), "TANGENT")?;
            }
            if let Some(a) = attr("TEXCOORD_0") {
                m.uvs = doc.floats(a, 2)?.chunks_exact(2).map(|c| [c[0] as f32, c[1] as f32]).collect();
                same_count(m.uvs.len(), "TEXCOORD_0")?;
            } else {
                notes.push(format!("{at} has no UV set 0"));
            }
            if let Some(a) = attr("_PART") {
                let l = doc.layout(a)?;
                let table: Vec<String> = mesh
                    .get("extras")
                    .and_then(|e| e.get("partIds"))
                    .and_then(Value::as_array)
                    .map(|t| t.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                if l.components != 1 {
                    return Err(invalid(format!("{at}: _PART is not scalar")));
                }
                let raw = read_u32(doc.bin, &l);
                same_count(raw.len(), "_PART")?;
                if table.is_empty() {
                    notes.push(format!("{at} has a _PART attribute but no extras.partIds; the part channel was dropped"));
                } else if let Some(bad) = raw.iter().find(|&&p| p as usize >= table.len()) {
                    return Err(invalid(format!("{at}: _PART index {bad} is beyond the {} part ids", table.len())));
                } else {
                    m.part_ids = table;
                    m.vertex_part = raw.iter().map(|&p| p as u16).collect();
                }
            }
            m.indices = match prim.get("indices").and_then(as_idx) {
                Some(a) => {
                    let l = doc.layout(a)?;
                    if l.components != 1 {
                        return Err(invalid(format!("{at}: indices are not scalar")));
                    }
                    read_u32(doc.bin, &l)
                }
                None => (0..n as u32).collect(),
            };
            if m.indices.len() % 3 != 0 {
                return Err(invalid(format!("{at}: {} indices is not a multiple of 3", m.indices.len())));
            }
            if m.indices.iter().any(|&i| i as usize >= n) {
                return Err(invalid(format!("{at}: an index is out of range for {n} vertices")));
            }
            if let Some(w) = &world {
                for p in &mut m.positions {
                    *p = transform_point(w, p.map(f64::from)).map(|v| v as f32);
                }
                for nrm in &mut m.normals {
                    *nrm = transform_normal(w, nrm.map(f64::from)).map(|v| v as f32);
                }
                if det3(w) < 0.0 {
                    for tri in m.indices.chunks_exact_mut(3) {
                        tri.swap(1, 2);
                    }
                }
                notes.push(format!("{at}: the mesh node's world transform was applied to positions and normals"));
            }
            let target_list = list(prim, "targets");
            if !target_list.is_empty() {
                let names = mesh_target_names(mesh, target_list.len());
                for (k, t) in target_list.iter().enumerate() {
                    let read = |key: &str| -> Result<Vec<[f32; 3]>> {
                        match t.get(key).and_then(as_idx) {
                            Some(a) => {
                                let v = to3(doc.floats(a, 3)?);
                                same_count(v.len(), &format!("morph target {k} {key}"))?;
                                Ok(v)
                            }
                            None => Ok(vec![[0.0; 3]; n]),
                        }
                    };
                    let mut dp = read("POSITION")?;
                    let mut dn = read("NORMAL")?;
                    if let Some(w) = &world {
                        for d in &mut dp {
                            *d = transform_vector(w, d.map(f64::from)).map(|v| v as f32);
                        }
                        for d in &mut dn {
                            *d = transform_covector(w, d.map(f64::from)).map(|v| v as f32);
                        }
                    }
                    let mut morph = MorphTarget { name: names[k].clone(), ..MorphTarget::default() };
                    for v in 0..n {
                        if dp[v] != [0.0; 3] || dn[v] != [0.0; 3] {
                            morph.indices.push(v as u32);
                            morph.d_pos.push(dp[v]);
                            morph.d_nrm.push(dn[v]);
                        }
                    }
                    m.morphs.push(morph);
                }
            }
            let mut sets: Vec<(usize, usize)> = Vec::new();
            while let (Some(ja), Some(wa)) = (attr(&format!("JOINTS_{}", sets.len())), attr(&format!("WEIGHTS_{}", sets.len()))) {
                sets.push((ja, wa));
            }
            match (sets.is_empty(), rig) {
                (false, Some(r)) => {
                    let mut joint_sets: Vec<Vec<u16>> = Vec::new();
                    let mut weight_sets: Vec<Vec<f64>> = Vec::new();
                    for (k, &(ja, wa)) in sets.iter().enumerate() {
                        let jl = doc.layout(ja)?;
                        if jl.components != 4 {
                            return Err(invalid(format!("{at}: JOINTS_{k} is not VEC4")));
                        }
                        let raw = read_u32(doc.bin, &jl);
                        let w = doc.floats(wa, 4)?;
                        same_count(raw.len() / 4, "JOINTS")?;
                        same_count(w.len() / 4, "WEIGHTS")?;
                        let mut joints = Vec::with_capacity(raw.len());
                        for &v in &raw {
                            joints.push(
                                r.perm
                                    .get(v as usize)
                                    .copied()
                                    .ok_or_else(|| OntogenError::new("glb.joint_range", format!("{at}: joint index {v} is beyond the skin's joints")))?
                                    as u16,
                            );
                        }
                        joint_sets.push(joints);
                        weight_sets.push(w);
                    }
                    if sets.len() == 1 {
                        for c in joint_sets[0].chunks_exact(4) {
                            m.joints.push([c[0], c[1], c[2], c[3]]);
                        }
                        for c in weight_sets[0].chunks_exact(4) {
                            let sum: f64 = c.iter().sum();
                            let k = if sum > 0.0 && (sum - 1.0).abs() > 1e-6 { 1.0 / sum } else { 1.0 };
                            m.weights.push([(c[0] * k) as f32, (c[1] * k) as f32, (c[2] * k) as f32, (c[3] * k) as f32]);
                        }
                    } else {
                        let mut reduced = false;
                        for v in 0..n {
                            let mut infl: Vec<(u16, f64)> = Vec::new();
                            for (js, ws) in joint_sets.iter().zip(&weight_sets) {
                                for k in 0..4 {
                                    let w = ws[v * 4 + k];
                                    if !(w.is_finite() && w > 0.0) {
                                        continue;
                                    }
                                    let j = js[v * 4 + k];
                                    match infl.iter_mut().find(|e| e.0 == j) {
                                        Some(e) => e.1 += w,
                                        None => infl.push((j, w)),
                                    }
                                }
                            }
                            if infl.len() > 4 {
                                reduced = true;
                            }
                            infl.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
                            infl.truncate(4);
                            let sum: f64 = infl.iter().map(|e| e.1).sum();
                            let mut j = [0u16; 4];
                            let mut w = [0.0f32; 4];
                            for (k, (jj, ww)) in infl.iter().enumerate() {
                                j[k] = *jj;
                                w[k] = (ww / sum) as f32;
                            }
                            if infl.is_empty() {
                                w[0] = 1.0;
                            }
                            m.joints.push(j);
                            m.weights.push(w);
                        }
                        if reduced {
                            notes.push(format!(
                                "{at}: influences beyond four per vertex across {} weight sets were reduced to the four largest and renormalised",
                                sets.len()
                            ));
                        }
                    }
                }
                (false, None) => notes.push(format!("{at} has skin weights but the file has no skin; weights were dropped")),
                _ => {}
            }
            out.push(m);
        }
    }
    if out.is_empty() {
        notes.push("the file contains no triangle meshes".to_string());
    }
    Ok(out)
}

/// Names of a mesh's morph targets: `extras.targetNames` when it covers them, else `target_<k>`.
fn mesh_target_names(mesh: &Value, count: usize) -> Vec<String> {
    let given: Vec<&str> = mesh
        .get("extras")
        .and_then(|e| e.get("targetNames"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    (0..count).map(|k| given.get(k).map(|s| s.to_string()).unwrap_or_else(|| format!("target_{k}"))).collect()
}

// ---------------------------------------------------------------- animation

#[derive(Clone, Copy, PartialEq)]
enum Interp {
    Linear,
    Step,
    Cubic,
}

struct Track {
    times: Vec<f64>,
    values: Vec<f64>,
    interp: Interp,
    width: usize,
    /// Values are quaternions to slerp (a four-wide morph weight track is not).
    rotation: bool,
}

impl Track {
    /// Value vector at time `t`.
    fn sample(&self, t: f64) -> Vec<f64> {
        let n = self.times.len();
        let w = self.width;
        let value = |i: usize| -> Vec<f64> {
            let at = if self.interp == Interp::Cubic { i * 3 + 1 } else { i };
            self.values[at * w..at * w + w].to_vec()
        };
        if t <= self.times[0] {
            return value(0);
        }
        if t >= self.times[n - 1] {
            return value(n - 1);
        }
        let k = self.times.partition_point(|&x| x <= t);
        let (i0, i1) = (k - 1, k);
        let dt = self.times[i1] - self.times[i0];
        let s = (t - self.times[i0]) / dt;
        let (a, b) = (value(i0), value(i1));
        let rotation = self.rotation;
        match self.interp {
            Interp::Step => a,
            Interp::Linear => {
                if rotation {
                    qslerp([a[0], a[1], a[2], a[3]], [b[0], b[1], b[2], b[3]], s).to_vec()
                } else {
                    a.iter().zip(&b).map(|(x, y)| x + (y - x) * s).collect()
                }
            }
            Interp::Cubic => {
                let out_tangent = &self.values[(i0 * 3 + 2) * w..(i0 * 3 + 2) * w + w];
                let in_tangent = &self.values[(i1 * 3) * w..(i1 * 3) * w + w];
                let (s2, s3) = (s * s, s * s * s);
                let (h00, h10, h01, h11) = (2.0 * s3 - 3.0 * s2 + 1.0, s3 - 2.0 * s2 + s, -2.0 * s3 + 3.0 * s2, s3 - s2);
                let v: Vec<f64> = (0..w).map(|c| h00 * a[c] + h10 * dt * out_tangent[c] + h01 * b[c] + h11 * dt * in_tangent[c]).collect();
                if rotation {
                    qnorm([v[0], v[1], v[2], v[3]]).to_vec()
                } else {
                    v
                }
            }
        }
    }
}

#[derive(Default)]
struct BoneTracks {
    translation: Option<Track>,
    rotation: Option<Track>,
    scale: Option<Track>,
}

fn import_clips(json: &Value, nodes: &[Value], doc: &Doc, rig: &RigInfo, notes: &mut Vec<String>) -> Vec<AnimationClip> {
    let mut clips = Vec::new();
    let bone_count = rig.rig.bones.len();
    for (ai, anim) in list(json, "animations").iter().enumerate() {
        let name = anim.get("name").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("animation_{ai}"));
        let samplers = list(anim, "samplers");
        let mut tracks: Vec<BoneTracks> = (0..bone_count).map(|_| BoneTracks::default()).collect();
        let mut any = false;
        let mut weight_tracks: Vec<(Vec<String>, Track)> = Vec::new();
        for ch in list(anim, "channels") {
            let target = ch.get("target");
            let path = target.and_then(|t| t.get("path")).and_then(Value::as_str).unwrap_or("");
            if path == "weights" {
                let mesh_index = target.and_then(|t| idx(t, "node")).and_then(|n| nodes.get(n)).and_then(|n| idx(n, "mesh"));
                let Some(mi) = mesh_index else { continue };
                let Some(mesh) = list(json, "meshes").get(mi) else { continue };
                let count = list(mesh, "primitives").first().map(|p| list(p, "targets").len()).unwrap_or(0);
                let Some(sampler) = idx(ch, "sampler").and_then(|s| samplers.get(s)) else {
                    notes.push(format!("animation `{name}` has a channel with a missing sampler; skipped"));
                    continue;
                };
                if count == 0 {
                    continue;
                }
                match read_track(doc, sampler, count, true) {
                    Ok(track) => {
                        weight_tracks.push((mesh_target_names(mesh, count), track));
                        any = true;
                    }
                    Err(why) => notes.push(format!("animation `{name}` weights channel skipped: {why}")),
                }
                continue;
            }
            let Some(bone) = target.and_then(|t| idx(t, "node")).and_then(|n| rig.node_to_bone.get(&n)).copied() else {
                continue;
            };
            let width = match path {
                "translation" | "scale" => 3,
                "rotation" => 4,
                _ => continue,
            };
            let Some(sampler) = idx(ch, "sampler").and_then(|s| samplers.get(s)) else {
                notes.push(format!("animation `{name}` has a channel with a missing sampler; skipped"));
                continue;
            };
            match read_track(doc, sampler, width, false) {
                Ok(track) => {
                    let slot = &mut tracks[bone];
                    match path {
                        "translation" => slot.translation = Some(track),
                        "rotation" => slot.rotation = Some(track),
                        _ => slot.scale = Some(track),
                    }
                    any = true;
                }
                Err(why) => notes.push(format!("animation `{name}` {path} channel skipped: {why}")),
            }
        }
        if !any {
            notes.push(format!("animation `{name}` does not animate any skin joint and was skipped"));
            continue;
        }
        let duration = tracks
            .iter()
            .flat_map(|t| [&t.translation, &t.rotation, &t.scale])
            .flatten()
            .chain(weight_tracks.iter().map(|(_, t)| t))
            .filter_map(|t| t.times.last().copied())
            .fold(0.0f64, f64::max);
        let frames = ((duration * CLIP_FPS - 1e-3).ceil().max(0.0) as usize) + 1;
        let mut poses = Vec::with_capacity(frames);
        for f in 0..frames {
            let t = f as f64 / CLIP_FPS;
            let locals = rig
                .rig
                .bones
                .iter()
                .zip(&tracks)
                .map(|(bone, tr)| {
                    let rest = &bone.bind_local;
                    let pick = |track: &Option<Track>, rest: &[f32]| -> Vec<f32> {
                        match track {
                            Some(tk) => tk.sample(t).iter().map(|&v| v as f32).collect(),
                            None => rest.to_vec(),
                        }
                    };
                    let tv = pick(&tr.translation, &rest.translation);
                    let rv = pick(&tr.rotation, &rest.rotation);
                    let sv = pick(&tr.scale, &rest.scale);
                    Transform { translation: [tv[0], tv[1], tv[2]], rotation: [rv[0], rv[1], rv[2], rv[3]], scale: [sv[0], sv[1], sv[2]] }
                })
                .collect();
            let mut morphs = BTreeMap::new();
            for (names, track) in &weight_tracks {
                for (name, w) in names.iter().zip(track.sample(t)) {
                    if w != 0.0 {
                        morphs.insert(name.clone(), w as f32);
                    }
                }
            }
            poses.push(Pose { locals, morphs });
        }
        clips.push(AnimationClip {
            name,
            fps: CLIP_FPS as f32,
            looping: anim.get("extras").and_then(|e| e.get("ontogen")).and_then(|o| o.get("looping")).and_then(Value::as_bool).unwrap_or(false),
            frames: poses,
        });
    }
    clips
}

fn read_track(doc: &Doc, sampler: &Value, width: usize, weights: bool) -> std::result::Result<Track, String> {
    let input = idx(sampler, "input").ok_or("sampler has no input")?;
    let output = idx(sampler, "output").ok_or("sampler has no output")?;
    let interp = match sampler.get("interpolation").and_then(Value::as_str).unwrap_or("LINEAR") {
        "LINEAR" => Interp::Linear,
        "STEP" => Interp::Step,
        "CUBICSPLINE" => Interp::Cubic,
        other => return Err(format!("unknown interpolation `{other}`")),
    };
    let times = doc.floats(input, 1).map_err(|e| e.message)?;
    let mut values = doc.floats(output, if weights { 1 } else { width }).map_err(|e| e.message)?;
    if times.is_empty() || times.windows(2).any(|w| w[1] <= w[0]) || times.iter().any(|t| !t.is_finite()) {
        return Err("input times are empty or not strictly increasing".to_string());
    }
    let per_key = if interp == Interp::Cubic { 3 } else { 1 };
    if values.len() != times.len() * per_key * width {
        return Err(format!("output has {} values for {} keys", values.len() / width, times.len()));
    }
    let rotation = !weights && width == 4;
    if rotation {
        // Normalise value quaternions (tangents of cubic splines are left alone).
        let step = per_key * 4;
        let offset = if interp == Interp::Cubic { 4 } else { 0 };
        let mut at = offset;
        while at + 4 <= values.len() {
            let q = qnorm([values[at], values[at + 1], values[at + 2], values[at + 3]]);
            values[at..at + 4].copy_from_slice(&q);
            at += step;
        }
    }
    Ok(Track { times, values, interp, width, rotation })
}

// ------------------------------------------------------------------ textures

fn import_textures(json: &Value, doc: &Doc, notes: &mut Vec<String>) -> Result<Option<BakedTextures>> {
    let materials = list(json, "materials");
    let used =
        list(json, "meshes").iter().flat_map(|m| list(m, "primitives")).find_map(|p| idx(p, "material")).or(if materials.is_empty() { None } else { Some(0) });
    let textures = list(json, "textures");
    let images = list(json, "images");
    let pbr = used.and_then(|u| materials.get(u)).and_then(|m| m.get("pbrMetallicRoughness"));
    // Images the read material points at must be embedded PNG or JPEG; others are only noted.
    let mut referenced: BTreeSet<usize> = BTreeSet::new();
    let material = used.and_then(|u| materials.get(u));
    let slot = |key: &str| -> Option<&Value> {
        if key == "normalTexture" {
            material.and_then(|m| m.get(key))
        } else {
            pbr.and_then(|p| p.get(key))
        }
    };
    for key in ["baseColorTexture", "metallicRoughnessTexture", "normalTexture"] {
        let source = slot(key).and_then(|t| idx(t, "index")).and_then(|t| textures.get(t)).and_then(|t| idx(t, "source"));
        if let Some(src) = source {
            referenced.insert(src);
        }
    }
    for (i, img) in images.iter().enumerate() {
        let mime = img.get("mimeType").and_then(Value::as_str);
        let problem = if img.get("uri").is_some() {
            Some("is stored by uri".to_string())
        } else {
            mime.filter(|m| *m != "image/png" && *m != "image/jpeg").map(|m| format!("has mimeType `{m}`"))
        };
        let Some(problem) = problem else { continue };
        if referenced.contains(&i) {
            return Err(unsupported(format!("image {i} {problem} and the imported material uses it"), "embed the textures as PNG in the GLB binary chunk"));
        }
        notes.push(format!("image {i} {problem} and was skipped"));
    }
    let load = |key: &str, what: &str, notes: &mut Vec<String>| -> Option<thrum_gen_core::TextureImage> {
        let tex = idx(slot(key)?, "index")?;
        let source = idx(textures.get(tex)?, "source")?;
        let img = images.get(source)?;
        let view = idx(img, "bufferView")?;
        let bytes = view_range(json, doc.bin.len(), view).and_then(|r| doc.bin.get(r))?;
        if img.get("mimeType").and_then(Value::as_str) != Some("image/png") {
            notes.push(format!("the {what} texture is not a PNG and was not imported"));
            return None;
        }
        match decode_png(bytes) {
            Ok(i) => Some(i),
            Err(e) => {
                notes.push(format!("the {what} texture could not be decoded: {}", e.message));
                None
            }
        }
    };
    let base = load("baseColorTexture", "base colour", &mut *notes);
    let mr = load("metallicRoughnessTexture", "metallic-roughness", &mut *notes);
    let normal = load("normalTexture", "normal", &mut *notes);
    if base.is_none() && mr.is_none() && normal.is_none() {
        return Ok(None);
    }
    if base.is_none() || mr.is_none() {
        notes.push("only one of the base-colour and metallic-roughness textures is present".to_string());
    }
    Ok(Some(BakedTextures {
        base_color: base.unwrap_or_default(),
        metallic_roughness: mr.unwrap_or_default(),
        normal: normal.unwrap_or_default(),
        ..BakedTextures::default()
    }))
}
