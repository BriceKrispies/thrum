//! glTF / GLB import. Lenient: anything it cannot use is reported as an [`ImportIssue`].
//!
//! The importer reads the glTF JSON and accessors directly (it does not depend on a full
//! validating parse) so that files written by other exporters, Blender's in particular,
//! load even when they carry features Thrum has no use for.
use crate::export::Clip;
use crate::sidecar::Sidecar;
use crate::{container, GltfError};
use serde::Serialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use thrum_core::glam::{Mat3, Mat4, Quat, Vec3};
use thrum_core::math::Xf;
use thrum_core::mesh::{SkinnedMesh, Vertex};
use thrum_core::skeleton::{Bone, BoneRole, JointLimit, Pose, Side, Skeleton};

use crate::export::MorphTarget;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Severity {
    Info,
    Warning,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImportIssue {
    pub severity: Severity,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ImportReport {
    pub issues: Vec<ImportIssue>,
    pub vertices: usize,
    pub triangles: usize,
    pub bones: usize,
    pub clips: usize,
    pub morph_targets: usize,
}

impl ImportReport {
    pub fn has(&self, code: &str) -> bool {
        self.issues.iter().any(|i| i.code == code)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportedMaterial {
    pub name: String,
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    /// Index into [`ImportedAsset::textures`].
    pub base_color_texture: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportedTexture {
    pub name: String,
    pub mime_type: String,
    /// Encoded image bytes, exactly as stored in the file.
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct ImportedAsset {
    pub name: String,
    pub asset_id: Option<String>,
    pub mesh: SkinnedMesh,
    pub skeleton: Option<Skeleton>,
    pub clips: Vec<Clip>,
    pub morphs: Vec<MorphTarget>,
    pub materials: Vec<ImportedMaterial>,
    pub textures: Vec<ImportedTexture>,
    /// The root node's `thrum` extras object, or null.
    pub extras: Value,
    pub report: ImportReport,
}

#[derive(Default)]
struct Issues(Vec<ImportIssue>);

impl Issues {
    fn add(&mut self, severity: Severity, code: &str, message: impl Into<String>) {
        let message = message.into();
        if !self.0.iter().any(|i| i.code == code && i.message == message) {
            self.0.push(ImportIssue { severity, code: code.to_string(), message });
        }
    }
    fn info(&mut self, code: &str, message: impl Into<String>) {
        self.add(Severity::Info, code, message);
    }
    fn warn(&mut self, code: &str, message: impl Into<String>) {
        self.add(Severity::Warning, code, message);
    }
    fn unsupported(&mut self, code: &str, message: impl Into<String>) {
        self.add(Severity::Unsupported, code, message);
    }
}

fn malformed<T>(msg: impl Into<String>) -> Result<T, GltfError> {
    Err(GltfError::Malformed(msg.into()))
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn idx(v: &Value, key: &str) -> Option<usize> {
    v.get(key).and_then(Value::as_u64).map(|x| x as usize)
}

fn f32s<const N: usize>(v: Option<&Value>) -> Option<[f32; N]> {
    let a = v?.as_array()?;
    if a.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x.as_f64()? as f32;
    }
    Some(out)
}

// ---------------------------------------------------------------- document & accessors

struct Doc<'a> {
    json: Value,
    buffers: Vec<Cow<'a, [u8]>>,
}

/// Decoded accessor contents as flat f64 (lossless for every glTF component type).
struct Acc {
    ncomp: usize,
    count: usize,
    data: Vec<f64>,
}

impl Acc {
    fn at(&self, i: usize, k: usize) -> f64 {
        self.data[i * self.ncomp + k]
    }
}

impl<'a> Doc<'a> {
    fn new(json_bytes: &[u8], bin: Option<&'a [u8]>) -> Result<Self, GltfError> {
        let json: Value = serde_json::from_slice(json_bytes)?;
        let version = json.pointer("/asset/version").and_then(Value::as_str).unwrap_or("");
        if !version.starts_with('2') {
            return malformed(format!("asset.version `{version}` is not glTF 2.x"));
        }
        let mut buffers = Vec::new();
        for (i, b) in list(&json, "buffers").iter().enumerate() {
            match b.get("uri").and_then(Value::as_str) {
                None => match bin {
                    Some(data) if i == 0 => buffers.push(Cow::Borrowed(data)),
                    _ => return malformed(format!("buffer {i} has no uri and there is no BIN chunk for it")),
                },
                Some(uri) => match container::data_uri(uri) {
                    Some(d) => buffers.push(Cow::Owned(d)),
                    None => return Err(GltfError::Unsupported(format!("buffer {i} is an external file (`{uri}`); import a GLB or embed the data"))),
                },
            }
        }
        Ok(Self { json, buffers })
    }

    fn view_bytes(&self, view: usize) -> Result<(&[u8], Option<usize>), GltfError> {
        let Some(v) = list(&self.json, "bufferViews").get(view) else { return malformed(format!("bufferView {view} missing")) };
        let b = idx(v, "buffer").unwrap_or(usize::MAX);
        let Some(buf) = self.buffers.get(b) else { return malformed(format!("bufferView {view} references missing buffer")) };
        let off = idx(v, "byteOffset").unwrap_or(0);
        let len = idx(v, "byteLength").unwrap_or(0);
        let Some(slice) = off.checked_add(len).and_then(|e| buf.get(off..e)) else {
            return malformed(format!("bufferView {view} overruns its buffer"));
        };
        Ok((slice, idx(v, "byteStride")))
    }

    /// Decode an accessor. Integer types are normalised when the accessor says so or when
    /// `force_norm` is set (colours and weights are always unit-range quantities).
    fn accessor(&self, i: usize, force_norm: bool) -> Result<Acc, GltfError> {
        let Some(a) = list(&self.json, "accessors").get(i) else { return malformed(format!("accessor {i} missing")) };
        let ctype = idx(a, "componentType").unwrap_or(0);
        let count = idx(a, "count").unwrap_or(0);
        let ncomp = match a.get("type").and_then(Value::as_str) {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") | Some("MAT2") => 4,
            Some("MAT3") => 9,
            Some("MAT4") => 16,
            other => return malformed(format!("accessor {i} has unknown type {other:?}")),
        };
        let csize = match ctype {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            other => return malformed(format!("accessor {i} has unknown componentType {other}")),
        };
        let norm = force_norm || a.get("normalized").and_then(Value::as_bool).unwrap_or(false);
        let mut data = vec![0.0f64; count * ncomp];
        if let Some(view) = idx(a, "bufferView") {
            let (bytes, stride) = self.view_bytes(view)?;
            let elem = csize * ncomp;
            let stride = stride.filter(|s| *s > 0).unwrap_or(elem);
            let base = idx(a, "byteOffset").unwrap_or(0);
            for e in 0..count {
                let start = base + e * stride;
                let Some(raw) = bytes.get(start..start + elem) else { return malformed(format!("accessor {i} overruns its bufferView")) };
                for k in 0..ncomp {
                    let c = &raw[k * csize..(k + 1) * csize];
                    data[e * ncomp + k] = decode(ctype, c, norm);
                }
            }
        }
        Ok(Acc { ncomp, count, data })
    }
}

fn decode(ctype: usize, c: &[u8], norm: bool) -> f64 {
    match ctype {
        5120 => {
            let v = f64::from(c[0] as i8);
            if norm {
                (v / 127.0).max(-1.0)
            } else {
                v
            }
        }
        5121 => {
            let v = f64::from(c[0]);
            if norm {
                v / 255.0
            } else {
                v
            }
        }
        5122 => {
            let v = f64::from(i16::from_le_bytes([c[0], c[1]]));
            if norm {
                (v / 32767.0).max(-1.0)
            } else {
                v
            }
        }
        5123 => {
            let v = f64::from(u16::from_le_bytes([c[0], c[1]]));
            if norm {
                v / 65535.0
            } else {
                v
            }
        }
        5125 => f64::from(u32::from_le_bytes([c[0], c[1], c[2], c[3]])),
        _ => f64::from(f32::from_le_bytes([c[0], c[1], c[2], c[3]])),
    }
}

// ---------------------------------------------------------------- nodes

struct Node {
    name: String,
    children: Vec<usize>,
    parent: Option<usize>,
    t: Vec3,
    r: Quat,
    s: Vec3,
    mesh: Option<usize>,
    skin: Option<usize>,
    extras: Value,
}

impl Node {
    fn local(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.s, self.r, self.t)
    }
}

fn parse_nodes(doc: &Doc) -> Vec<Node> {
    let raw = list(&doc.json, "nodes");
    let mut nodes: Vec<Node> = raw
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let (s, r, t) = if let Some(m) = f32s::<16>(n.get("matrix")) {
                Mat4::from_cols_array(&m).to_scale_rotation_translation()
            } else {
                let t = f32s::<3>(n.get("translation")).map_or(Vec3::ZERO, Vec3::from);
                let r = f32s::<4>(n.get("rotation")).map_or(Quat::IDENTITY, Quat::from_array);
                let s = f32s::<3>(n.get("scale")).map_or(Vec3::ONE, Vec3::from);
                (s, r, t)
            };
            let r = if r.is_finite() && r.length_squared() > 1e-12 { r.normalize() } else { Quat::IDENTITY };
            Node {
                name: n.get("name").and_then(Value::as_str).map_or_else(|| format!("node_{i}"), str::to_string),
                children: list(n, "children").iter().filter_map(|c| c.as_u64().map(|x| x as usize)).filter(|c| *c < raw.len()).collect(),
                parent: None,
                t,
                r,
                s,
                mesh: idx(n, "mesh"),
                skin: idx(n, "skin"),
                extras: n.get("extras").cloned().unwrap_or(Value::Null),
            }
        })
        .collect();
    for i in 0..nodes.len() {
        for c in nodes[i].children.clone() {
            if nodes[c].parent.is_none() {
                nodes[c].parent = Some(i);
            }
        }
    }
    nodes
}

fn world(nodes: &[Node], i: usize) -> Mat4 {
    let mut chain = vec![i];
    let mut cur = i;
    while let Some(p) = nodes[cur].parent {
        if chain.len() > nodes.len() {
            break; // cyclic hierarchy: stop rather than loop forever
        }
        chain.push(p);
        cur = p;
    }
    chain.iter().rev().fold(Mat4::IDENTITY, |m, n| m * nodes[*n].local())
}

fn is_identity(m: &Mat4) -> bool {
    m.abs_diff_eq(Mat4::IDENTITY, 1e-5)
}

fn xf_of(m: &Mat4) -> Xf {
    let (_, r, t) = m.to_scale_rotation_translation();
    Xf::new(t, r.normalize())
}

fn thrum_extras(extras: &Value) -> Option<&Value> {
    let t = extras.get("thrum")?;
    t.is_object().then_some(t)
}

// ---------------------------------------------------------------- skeleton

struct SkelBuild {
    skeleton: Skeleton,
    /// skin joint slot -> bone index
    slot_to_bone: Vec<u16>,
    node_to_bone: BTreeMap<usize, u16>,
}

fn build_skeleton(doc: &Doc, nodes: &[Node], issues: &mut Issues) -> Result<Option<SkelBuild>, GltfError> {
    let skins = list(&doc.json, "skins");
    let Some(skin) = skins.first() else { return Ok(None) };
    if skins.len() > 1 {
        issues.unsupported("skin.multiple", format!("{} skins present; only the first is used", skins.len()));
    }
    let joints: Vec<usize> = list(skin, "joints").iter().filter_map(|j| j.as_u64().map(|x| x as usize)).collect();
    if joints.is_empty() {
        issues.warn("skin.empty", "the first skin has no joints");
        return Ok(None);
    }
    if joints.iter().any(|j| *j >= nodes.len()) {
        return malformed("skin references a missing node");
    }
    let mut uniq = Vec::new();
    for j in &joints {
        if !uniq.contains(j) {
            uniq.push(*j);
        }
    }
    let joint_set: BTreeSet<usize> = uniq.iter().copied().collect();
    let parent_joint = |n: usize| -> Option<usize> {
        let mut cur = nodes[n].parent;
        let mut guard = 0;
        while let Some(p) = cur {
            if joint_set.contains(&p) {
                return Some(p);
            }
            guard += 1;
            if guard > nodes.len() {
                return None;
            }
            cur = nodes[p].parent;
        }
        None
    };
    let mut kids: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut roots = Vec::new();
    for j in &uniq {
        match parent_joint(*j) {
            Some(p) => kids.entry(p).or_default().push(*j),
            None => roots.push(*j),
        }
    }

    // scale check over joints and their ancestors
    let mut scaled = false;
    let mut visited = BTreeSet::new();
    for j in &uniq {
        let mut cur = Some(*j);
        while let Some(n) = cur {
            if !visited.insert(n) {
                break;
            }
            if (nodes[n].s - Vec3::ONE).abs().max_element() > 1e-4 {
                scaled = true;
            }
            cur = nodes[n].parent;
        }
    }
    if scaled {
        issues.warn("scale.unsupported", "bone nodes carry a scale other than 1; Thrum bones are rigid so scale is discarded");
    }

    let synthetic = roots.len() != 1;
    let mut order: Vec<(usize, Option<usize>)> = Vec::new(); // (node, parent position in `order`)
    let mut stack: Vec<(usize, Option<usize>)> = roots.iter().rev().map(|r| (*r, None)).collect();
    while let Some((n, parent)) = stack.pop() {
        let pos = order.len();
        order.push((n, parent));
        if let Some(ks) = kids.get(&n) {
            for k in ks.iter().rev() {
                stack.push((*k, Some(pos)));
            }
        }
    }

    let shift = usize::from(synthetic);
    let mut names = BTreeSet::new();
    let mut unique_name = |base: String, issues: &mut Issues| -> String {
        if names.insert(base.clone()) {
            return base;
        }
        let mut k = 1;
        loop {
            let cand = format!("{base}_{k}");
            if names.insert(cand.clone()) {
                issues.info("bone.renamed", format!("duplicate bone name `{base}` renamed to `{cand}`"));
                return cand;
            }
            k += 1;
        }
    };

    let mut bones: Vec<Bone> = Vec::new();
    let mut extras_len: Vec<Option<f32>> = Vec::new();
    if synthetic {
        let name = unique_name("root".into(), issues);
        issues.info("skeleton.root_added", format!("skin has {} root joints; a synthetic root bone `{name}` was added", roots.len()));
        bones.push(Bone {
            name,
            parent: None,
            rest: Xf::IDENTITY,
            length: 0.05,
            role: BoneRole::Root,
            side: Side::Center,
            limit: JointLimit::FREE,
            part: String::new(),
        });
        extras_len.push(None);
    }
    let mut node_to_bone = BTreeMap::new();
    for (pos, (n, parent)) in order.iter().enumerate() {
        let node = &nodes[*n];
        let pj = parent_joint(*n);
        let rest = match pj {
            Some(p) if node.parent == Some(p) => Xf::new(node.t, node.r),
            Some(p) => {
                issues.info(
                    "skeleton.intermediate_absorbed",
                    format!("non-joint nodes between `{}` and its parent bone were folded into its rest transform", node.name),
                );
                xf_of(&(world(nodes, p).inverse() * world(nodes, *n)))
            }
            None if node.parent.is_none() => Xf::new(node.t, node.r),
            None => {
                let anc = world(nodes, node.parent.unwrap_or(0));
                if !is_identity(&anc) {
                    issues.info(
                        "skeleton.ancestor_absorbed",
                        format!("the non-joint ancestors of `{}` carry a transform; it was folded into the root bone's rest transform", node.name),
                    );
                }
                xf_of(&world(nodes, *n))
            }
        };
        let t = thrum_extras(&node.extras).unwrap_or(&node.extras);
        let role = t.get("role").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or(BoneRole::Other);
        let side = t.get("side").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or(Side::Center);
        let part = t.get("part").and_then(Value::as_str).unwrap_or("").to_string();
        extras_len.push(t.get("length").and_then(Value::as_f64).map(|x| x as f32));
        let name = unique_name(node.name.clone(), issues);
        bones.push(Bone {
            name,
            parent: match parent {
                Some(pp) => Some((pp + shift) as u16),
                None if synthetic => Some(0),
                None => None,
            },
            rest,
            length: 0.05,
            role,
            side,
            limit: JointLimit::FREE,
            part,
        });
        node_to_bone.insert(*n, (pos + shift) as u16);
    }
    // lengths: extras, else distance to the first child, else the default
    for i in 0..bones.len() {
        let child = bones.iter().skip(i + 1).find(|b| b.parent == Some(i as u16)).map(|b| b.rest.t.length());
        bones[i].length = match (extras_len[i], child) {
            (Some(l), _) if l.is_finite() && l >= 0.0 => l,
            (_, Some(d)) if d > 1e-6 => d,
            _ => 0.05,
        };
    }
    let mut skeleton = Skeleton { bones, ..Skeleton::default() };
    skeleton.refresh_rest_world();
    let slot_to_bone = joints.iter().filter_map(|j| node_to_bone.get(j).copied()).collect();
    Ok(Some(SkelBuild { skeleton, slot_to_bone, node_to_bone }))
}

// ---------------------------------------------------------------- materials & images

fn sniff_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else {
        "application/octet-stream"
    }
}

fn import_textures(doc: &Doc, issues: &mut Issues) -> Vec<ImportedTexture> {
    let mut out = Vec::new();
    for (i, img) in list(&doc.json, "images").iter().enumerate() {
        let name = img.get("name").and_then(Value::as_str).map_or_else(|| format!("image_{i}"), str::to_string);
        let bytes = if let Some(v) = idx(img, "bufferView") {
            doc.view_bytes(v).map(|(b, _)| b.to_vec()).unwrap_or_default()
        } else if let Some(d) = img.get("uri").and_then(Value::as_str).and_then(container::data_uri) {
            d
        } else {
            issues.unsupported("image.external", format!("image `{name}` is an external file and was not loaded"));
            Vec::new()
        };
        let mime = img.get("mimeType").and_then(Value::as_str).map_or_else(|| sniff_mime(&bytes).to_string(), str::to_string);
        out.push(ImportedTexture { name, mime_type: mime, bytes });
    }
    out
}

fn import_materials(doc: &Doc, issues: &mut Issues) -> Vec<ImportedMaterial> {
    let textures = list(&doc.json, "textures");
    let mut out = Vec::new();
    for (i, m) in list(&doc.json, "materials").iter().enumerate() {
        let name = m.get("name").and_then(Value::as_str).map_or_else(|| format!("material_{i}"), str::to_string);
        let pbr = m.get("pbrMetallicRoughness").cloned().unwrap_or(Value::Null);
        let base_color = f32s::<4>(pbr.get("baseColorFactor")).unwrap_or([1.0; 4]);
        let metallic = pbr.get("metallicFactor").and_then(Value::as_f64).map_or(1.0, |x| x as f32);
        let roughness = pbr.get("roughnessFactor").and_then(Value::as_f64).map_or(1.0, |x| x as f32);
        let base_color_texture =
            pbr.pointer("/baseColorTexture/index").and_then(Value::as_u64).and_then(|t| textures.get(t as usize)).and_then(|t| idx(t, "source"));
        let mut dropped = Vec::new();
        for (key, label) in [("normalTexture", "normal texture"), ("occlusionTexture", "occlusion texture"), ("emissiveTexture", "emissive texture")] {
            if m.get(key).is_some() {
                dropped.push(label);
            }
        }
        if pbr.get("metallicRoughnessTexture").is_some() {
            dropped.push("metallic-roughness texture");
        }
        if f32s::<3>(m.get("emissiveFactor")).is_some_and(|e| e.iter().any(|x| *x != 0.0)) {
            dropped.push("emissive factor");
        }
        if !dropped.is_empty() {
            issues.unsupported("material.unpreserved", format!("material `{name}`: {} not preserved", dropped.join(", ")));
        }
        if pbr.pointer("/baseColorTexture/extensions/KHR_texture_transform").is_some() {
            issues.unsupported("texture.transform", format!("material `{name}` uses KHR_texture_transform"));
        }
        out.push(ImportedMaterial { name, base_color, metallic, roughness, base_color_texture });
    }
    out
}

// ---------------------------------------------------------------- meshes

struct Gathered {
    mesh: SkinnedMesh,
    morphs: Vec<MorphTarget>,
}

fn compute_normals(verts: &mut [Vertex], tris: &[u32]) {
    let mut acc = vec![Vec3::ZERO; verts.len()];
    for t in tris.chunks_exact(3) {
        let [a, b, c] = [t[0] as usize, t[1] as usize, t[2] as usize];
        let n = (Vec3::from(verts[b].pos) - Vec3::from(verts[a].pos)).cross(Vec3::from(verts[c].pos) - Vec3::from(verts[a].pos));
        acc[a] += n;
        acc[b] += n;
        acc[c] += n;
    }
    for (v, n) in verts.iter_mut().zip(acc) {
        v.normal = if n.length_squared() > 1e-20 { n.normalize().to_array() } else { [0.0, 1.0, 0.0] };
    }
}

fn gather_meshes(
    doc: &Doc,
    nodes: &[Node],
    skel: Option<&SkelBuild>,
    materials: &[ImportedMaterial],
    parts: Option<&[String]>,
    issues: &mut Issues,
) -> Result<Gathered, GltfError> {
    let mut mesh = SkinnedMesh::default();
    let mut morphs: Vec<Vec<[f32; 3]>> = Vec::new();
    let mut morph_names: Vec<String> = Vec::new();
    let meshes = list(&doc.json, "meshes");
    let mut used_materials = BTreeSet::new();
    let mut warned_uv = false;
    for (ni, node) in nodes.iter().enumerate() {
        let Some(mi) = node.mesh else { continue };
        let Some(mesh_json) = meshes.get(mi) else {
            issues.warn("mesh.missing", format!("node `{}` references a missing mesh", node.name));
            continue;
        };
        let skinned = node.skin == Some(0) && skel.is_some();
        if node.skin.is_some_and(|s| s != 0) {
            issues.unsupported("skin.multiple", format!("mesh node `{}` uses a skin other than the first; it is imported rigid on the root bone", node.name));
        }
        let w = if skinned { Mat4::IDENTITY } else { world(nodes, ni) };
        let lin = Mat3::from_mat4(w);
        let nmat = if lin.determinant().abs() > 1e-12 { lin.inverse().transpose() } else { Mat3::IDENTITY };
        let flip = lin.determinant() < 0.0;
        if morph_names.is_empty() {
            if let Some(n) = mesh_json.pointer("/extras/targetNames").and_then(Value::as_array) {
                morph_names = n.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
            }
        }
        for (pi, prim) in list(mesh_json, "primitives").iter().enumerate() {
            let label = format!("mesh `{}` primitive {pi}", mesh_json.get("name").and_then(Value::as_str).unwrap_or(&node.name));
            let mode = idx(prim, "mode").unwrap_or(4);
            if mode != 4 {
                let m = ["points", "lines", "line loop", "line strip", "triangles", "triangle strip", "triangle fan"].get(mode).copied().unwrap_or("unknown");
                issues.unsupported("primitive.mode", format!("{label}: primitive mode {mode} ({m}) is not triangles; skipped"));
                continue;
            }
            if prim.pointer("/extensions/KHR_draco_mesh_compression").is_some() {
                issues.unsupported("extension.draco", format!("{label}: Draco-compressed geometry; skipped"));
                continue;
            }
            let attr = |name: &str| prim.get("attributes").and_then(|a| idx(a, name));
            let Some(pa) = attr("POSITION") else {
                issues.warn("primitive.no_position", format!("{label} has no POSITION; skipped"));
                continue;
            };
            let pos = doc.accessor(pa, false)?;
            if pos.ncomp != 3 {
                return malformed(format!("{label}: POSITION is not VEC3"));
            }
            let n = pos.count;
            let base = mesh.vertices.len();
            if attr("JOINTS_1").is_some() || attr("WEIGHTS_1").is_some() {
                issues.unsupported("primitive.joints_1", format!("{label}: more than 4 joint influences per vertex; extra influences dropped"));
            }
            if attr("TEXCOORD_1").is_some() {
                issues.unsupported("primitive.multiple_uv_sets", format!("{label}: more than one UV set; extra sets dropped"));
            }
            if attr("TEXCOORD_0").is_some() && !warned_uv {
                warned_uv = true;
                issues.warn("texcoord.not_stored", "UV coordinates are not stored in Thrum meshes and were dropped");
            }
            let read = |name: &str, force: bool, want: &[usize]| -> Result<Option<Acc>, GltfError> {
                match attr(name) {
                    Some(a) => {
                        let acc = doc.accessor(a, force)?;
                        if acc.count < n || !want.contains(&acc.ncomp) {
                            return malformed(format!("{label}: attribute {name} does not match POSITION"));
                        }
                        Ok(Some(acc))
                    }
                    None => Ok(None),
                }
            };
            let nrm = read("NORMAL", false, &[3])?;
            let col = read("COLOR_0", true, &[3, 4])?;
            let jnt = read("JOINTS_0", false, &[4])?;
            let wgt = read("WEIGHTS_0", true, &[4])?;
            let kind = read("_THRUM_KIND", false, &[1])?;
            let part = read("_THRUM_PART", false, &[1])?;

            let material = idx(prim, "material").and_then(|m| materials.get(m).map(|mm| (m, mm)));
            let (base_color, roughness) = match material {
                Some((m, mm)) => {
                    used_materials.insert(m);
                    (mm.base_color, mm.roughness)
                }
                None => ([1.0; 4], 1.0),
            };
            let slots = skel.map_or(0, |s| s.slot_to_bone.len());
            for i in 0..n {
                let p = w.transform_point3(Vec3::new(pos.at(i, 0) as f32, pos.at(i, 1) as f32, pos.at(i, 2) as f32));
                let normal = nrm.as_ref().map_or([0.0, 1.0, 0.0], |a| {
                    let v = nmat * Vec3::new(a.at(i, 0) as f32, a.at(i, 1) as f32, a.at(i, 2) as f32);
                    if v.length_squared() > 1e-20 {
                        v.normalize().to_array()
                    } else {
                        [0.0, 1.0, 0.0]
                    }
                });
                let color = match &col {
                    Some(a) => [a.at(i, 0) as f32 * base_color[0], a.at(i, 1) as f32 * base_color[1], a.at(i, 2) as f32 * base_color[2], roughness],
                    None => [base_color[0], base_color[1], base_color[2], roughness],
                };
                let (mut joints, mut weights) = ([0u16; 4], [1.0f32, 0.0, 0.0, 0.0]);
                if let (true, Some(j), Some(wg), Some(s)) = (skinned, &jnt, &wgt, skel) {
                    let mut sum = 0.0;
                    for k in 0..4 {
                        let slot = j.at(i, k) as usize;
                        let wk = (wg.at(i, k) as f32).max(0.0);
                        if wk > 0.0 && slot < slots {
                            joints[k] = s.slot_to_bone[slot];
                            weights[k] = wk;
                            sum += wk;
                        } else {
                            weights[k] = 0.0;
                        }
                    }
                    if sum > 1e-12 {
                        for x in &mut weights {
                            *x /= sum;
                        }
                    } else {
                        joints = [0; 4];
                        weights = [1.0, 0.0, 0.0, 0.0];
                    }
                }
                mesh.vertices.push(Vertex {
                    pos: p.to_array(),
                    normal,
                    color,
                    weights,
                    aux: [0.0; 4],
                    joints,
                    kind: kind.as_ref().map_or(0, |a| a.at(i, 0).max(0.0) as u32),
                    uv: [0.0; 2],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                });
                let pid = match (parts, &part) {
                    (Some(names), Some(a)) => (a.at(i, 0).max(0.0) as usize).min(names.len().saturating_sub(1)) as u16,
                    _ => 0,
                };
                mesh.vertex_part.push(pid);
                mesh.vertex_u.push(0.0);
            }
            if skel.is_some() && !skinned && (jnt.is_none() || node.skin.is_none()) {
                issues.info("mesh.rigid", format!("{label} is not skinned; its vertices are bound to the root bone"));
            }

            // indices
            let mut tris: Vec<u32> = match prim.get("indices").and_then(Value::as_u64) {
                Some(a) => doc.accessor(a as usize, false)?.data.iter().map(|x| *x as u32).collect(),
                None => (0..n as u32).collect(),
            };
            tris.truncate(tris.len() / 3 * 3);
            if tris.iter().any(|i| *i as usize >= n) {
                issues.warn("primitive.bad_indices", format!("{label}: indices out of range; primitive's triangles skipped"));
                tris.clear();
            }
            if flip {
                for t in tris.chunks_exact_mut(3) {
                    t.swap(1, 2);
                }
            }
            if nrm.is_none() {
                issues.info("normals.computed", format!("{label}: no NORMAL attribute; area-weighted normals were computed"));
                compute_normals(&mut mesh.vertices[base..], &tris);
            }
            mesh.indices.extend(tris.iter().map(|i| i + base as u32));

            // morph targets
            for (ti, tgt) in list(prim, "targets").iter().enumerate() {
                if tgt.get("NORMAL").is_some() || tgt.get("TANGENT").is_some() {
                    issues.info("morph.attributes_dropped", "morph target normal/tangent deltas are not stored");
                }
                let Some(a) = idx(tgt, "POSITION") else { continue };
                let acc = doc.accessor(a, false)?;
                if acc.ncomp != 3 || acc.count < n {
                    return malformed(format!("{label}: morph target {ti} POSITION does not match"));
                }
                while morphs.len() <= ti {
                    morphs.push(vec![[0.0; 3]; base]);
                }
                morphs[ti].resize(base, [0.0; 3]);
                for i in 0..n {
                    let d = w.transform_vector3(Vec3::new(acc.at(i, 0) as f32, acc.at(i, 1) as f32, acc.at(i, 2) as f32));
                    morphs[ti].push(d.to_array());
                }
            }
            for m in &mut morphs {
                m.resize(base + n, [0.0; 3]);
            }
        }
    }
    if used_materials.len() > 1 {
        issues.info("material.merged", format!("{} materials are used; their colours were baked into one vertex-colour surface", used_materials.len()));
    }
    match parts {
        Some(names) if !names.is_empty() => mesh.parts = names.to_vec(),
        _ => mesh.parts = vec!["imported".to_string()],
    }
    let morphs = morphs
        .into_iter()
        .enumerate()
        .map(|(i, d)| MorphTarget { name: morph_names.get(i).cloned().unwrap_or_else(|| format!("target_{i}")), position_deltas: d })
        .collect();
    Ok(Gathered { mesh, morphs })
}

// ---------------------------------------------------------------- animation

const CLIP_DT: f32 = 1.0 / 30.0;

struct Track {
    bone: usize,
    rotation: bool,
    step: bool,
    times: Vec<f32>,
    values: Vec<f32>,
}

impl Track {
    fn eval(&self, t: f32) -> ([f32; 4], usize) {
        let nc = if self.rotation { 4 } else { 3 };
        let get = |k: usize| -> [f32; 4] {
            let mut o = [0.0; 4];
            o[..nc].copy_from_slice(&self.values[k * nc..(k + 1) * nc]);
            o
        };
        let last = self.times.len() - 1;
        if t <= self.times[0] {
            return (get(0), nc);
        }
        if t >= self.times[last] {
            return (get(last), nc);
        }
        let hi = self.times.partition_point(|x| *x <= t);
        let lo = hi - 1;
        if self.step {
            return (get(lo), nc);
        }
        let span = self.times[hi] - self.times[lo];
        let a = if span > 1e-12 { (t - self.times[lo]) / span } else { 0.0 };
        let (x, y) = (get(lo), get(hi));
        if self.rotation {
            let q = Quat::from_array(x).normalize().slerp(Quat::from_array(y).normalize(), a);
            (q.to_array(), nc)
        } else {
            let v = Vec3::from_slice(&x).lerp(Vec3::from_slice(&y), a);
            ([v.x, v.y, v.z, 0.0], nc)
        }
    }
}

fn import_animations(doc: &Doc, skel: &SkelBuild, issues: &mut Issues) -> Result<Vec<Clip>, GltfError> {
    let mut clips = Vec::new();
    for (ai, anim) in list(&doc.json, "animations").iter().enumerate() {
        let name = anim.get("name").and_then(Value::as_str).map_or_else(|| format!("animation_{ai}"), str::to_string);
        let samplers = list(anim, "samplers");
        let mut tracks = Vec::new();
        for ch in list(anim, "channels") {
            let node = ch.pointer("/target/node").and_then(Value::as_u64).map(|x| x as usize);
            let path = ch.pointer("/target/path").and_then(Value::as_str).unwrap_or("");
            match path {
                "scale" => {
                    issues.unsupported("animation.scale", format!("animation `{name}`: scale channels are not supported and were skipped"));
                    continue;
                }
                "weights" => {
                    issues.unsupported("animation.morph_weights", format!("animation `{name}`: morph-weight channels are not supported and were skipped"));
                    continue;
                }
                "translation" | "rotation" => {}
                other => {
                    issues.unsupported("animation.path", format!("animation `{name}`: unknown channel path `{other}`"));
                    continue;
                }
            }
            let Some(bone) = node.and_then(|n| skel.node_to_bone.get(&n)).map(|b| *b as usize) else {
                issues.warn("animation.non_joint_target", format!("animation `{name}`: a channel targets a node that is not a bone; skipped"));
                continue;
            };
            let Some(s) = ch.get("sampler").and_then(Value::as_u64).and_then(|s| samplers.get(s as usize)) else {
                return malformed(format!("animation `{name}`: channel references a missing sampler"));
            };
            let (Some(inp), Some(out)) = (idx(s, "input"), idx(s, "output")) else {
                return malformed(format!("animation `{name}`: sampler without input/output"));
            };
            let times = doc.accessor(inp, false)?;
            let rotation = path == "rotation";
            let nc = if rotation { 4 } else { 3 };
            let output = doc.accessor(out, rotation)?;
            let interp = s.get("interpolation").and_then(Value::as_str).unwrap_or("LINEAR");
            let cubic = interp == "CUBICSPLINE";
            if times.count == 0 {
                continue;
            }
            if output.ncomp != nc || output.count != times.count * if cubic { 3 } else { 1 } {
                issues.warn("animation.bad_sampler", format!("animation `{name}`: sampler output does not match its input; channel skipped"));
                continue;
            }
            let values: Vec<f32> = if cubic {
                issues.warn(
                    "animation.cubic_approximated",
                    format!("animation `{name}`: CUBICSPLINE is approximated by its key values with linear interpolation"),
                );
                (0..times.count).flat_map(|k| (0..nc).map(move |c| (k, c))).map(|(k, c)| output.at(k * 3 + 1, c) as f32).collect()
            } else {
                output.data.iter().map(|x| *x as f32).collect()
            };
            tracks.push(Track { bone, rotation, step: interp == "STEP", times: times.data.iter().map(|x| *x as f32).collect(), values });
        }
        if tracks.is_empty() {
            continue;
        }
        let duration = tracks.iter().map(|t| t.times[t.times.len() - 1]).fold(0.0f32, f32::max).max(0.0);
        let frames = (duration / CLIP_DT - 1e-3).ceil().max(0.0) as usize + 1;
        let bones = &skel.skeleton.bones;
        let mut poses = Vec::with_capacity(frames);
        for f in 0..frames {
            let t = f as f32 * CLIP_DT;
            let mut local: Vec<Xf> = bones.iter().map(|b| b.rest).collect();
            for tr in &tracks {
                let (v, _) = tr.eval(t);
                if tr.rotation {
                    local[tr.bone].r = Quat::from_array(v).normalize();
                } else {
                    local[tr.bone].t = Vec3::new(v[0], v[1], v[2]);
                }
            }
            poses.push(Pose { local });
        }
        clips.push(Clip { name, dt: CLIP_DT, poses });
    }
    Ok(clips)
}

// ---------------------------------------------------------------- top level

const UNDERSTOOD_EXTENSIONS: &[&str] = &["KHR_mesh_quantization"];

fn scan_unsupported(doc: &Doc, nodes: &[Node], issues: &mut Issues) {
    let j = &doc.json;
    if !list(j, "cameras").is_empty() || list(j, "nodes").iter().any(|n| n.get("camera").is_some()) {
        issues.unsupported("camera", "cameras are not supported and were ignored");
    }
    let lights =
        j.pointer("/extensions/KHR_lights_punctual").is_some() || list(j, "nodes").iter().any(|n| n.pointer("/extensions/KHR_lights_punctual").is_some());
    if lights {
        issues.unsupported("light", "KHR_lights_punctual lights are not supported and were ignored");
    }
    for e in list(j, "extensionsRequired") {
        if let Some(name) = e.as_str() {
            if !UNDERSTOOD_EXTENSIONS.contains(&name) {
                issues.unsupported("extension.required", format!("required extension `{name}` is not understood; the result may be wrong"));
            }
        }
    }
    if list(j, "accessors").iter().any(|a| a.get("sparse").is_some()) {
        issues.unsupported("accessor.sparse", "sparse accessors are not supported; only their base data was read");
    }
    if list(j, "scenes").len() > 1 {
        issues.unsupported("scene.multiple", format!("{} scenes present; all nodes were imported regardless of scene", list(j, "scenes").len()));
    }
    if nodes.iter().filter(|n| n.mesh.is_some()).count() > 1 {
        issues.info("mesh.merged", "several mesh nodes were merged into one mesh");
    }
}

/// Import a GLB (or plain glTF JSON with embedded buffers).
pub fn import_glb(bytes: &[u8]) -> Result<ImportedAsset, GltfError> {
    let (json, bin) = container::split(bytes)?;
    let doc = Doc::new(json, bin)?;
    let mut issues = Issues::default();
    let nodes = parse_nodes(&doc);
    scan_unsupported(&doc, &nodes, &mut issues);

    let textures = import_textures(&doc, &mut issues);
    let materials = import_materials(&doc, &mut issues);
    let skel = build_skeleton(&doc, &nodes, &mut issues)?;

    let root = nodes.iter().enumerate().find_map(|(i, n)| thrum_extras(&n.extras).filter(|t| t.get("asset_id").is_some()).map(|t| (i, t)));
    let parts: Option<Vec<String>> =
        root.and_then(|(_, t)| t.get("parts")).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
    let gathered = gather_meshes(&doc, &nodes, skel.as_ref(), &materials, parts.as_deref(), &mut issues)?;
    let clips = match &skel {
        Some(s) => import_animations(&doc, s, &mut issues)?,
        None => {
            if !list(&doc.json, "animations").is_empty() {
                issues.info("animation.no_skin", "the file has animations but no skin; they were ignored");
            }
            Vec::new()
        }
    };

    let name = root
        .map(|(i, _)| nodes[i].name.clone())
        .or_else(|| doc.json.pointer("/scenes/0/name").and_then(Value::as_str).map(str::to_string))
        .or_else(|| nodes.iter().find(|n| n.mesh.is_some()).map(|n| n.name.clone()))
        .unwrap_or_else(|| "imported".to_string());
    let asset_id = root.and_then(|(_, t)| t.get("asset_id")).and_then(Value::as_str).map(str::to_string);
    let extras = root.map_or(Value::Null, |(_, t)| t.clone());

    let report = ImportReport {
        issues: issues.0,
        vertices: gathered.mesh.vertices.len(),
        triangles: gathered.mesh.triangle_count(),
        bones: skel.as_ref().map_or(0, |s| s.skeleton.bones.len()),
        clips: clips.len(),
        morph_targets: gathered.morphs.len(),
    };
    Ok(ImportedAsset {
        name,
        asset_id,
        mesh: gathered.mesh,
        skeleton: skel.map(|s| s.skeleton),
        clips,
        morphs: gathered.morphs,
        materials,
        textures,
        extras,
        report,
    })
}

/// Read and import a GLB file.
pub fn read_glb(path: &Path) -> Result<ImportedAsset, GltfError> {
    let bytes = std::fs::read(path).map_err(|source| GltfError::Io { path: path.to_path_buf(), source })?;
    import_glb(&bytes)
}

/// Restore the rig metadata glTF cannot carry (roles, sides, limits, chains, eyes,
/// attachments, proxies) from the sidecar's skeleton by matching bone names. Returns the
/// sidecar bone names that could not be matched in the asset.
pub fn apply_sidecar(asset: &mut ImportedAsset, sidecar: &Sidecar) -> Vec<String> {
    if asset.asset_id.is_none() {
        asset.asset_id = Some(sidecar.asset_id.clone());
    }
    let Some(skel) = asset.skeleton.as_mut() else {
        return sidecar.skeleton.bones.iter().map(|b| b.name.clone()).collect();
    };
    let mut unmatched = Vec::new();
    // sidecar bone index -> asset bone index
    let mut map: Vec<Option<u16>> = Vec::with_capacity(sidecar.skeleton.bones.len());
    for sb in &sidecar.skeleton.bones {
        match skel.bone_index(&sb.name) {
            Some(i) => {
                let b = &mut skel.bones[i];
                b.role = sb.role;
                b.side = sb.side;
                b.limit = sb.limit;
                b.part = sb.part.clone();
                b.length = sb.length;
                map.push(Some(i as u16));
            }
            None => {
                unmatched.push(sb.name.clone());
                map.push(None);
            }
        }
    }
    let m = |i: u16| map.get(i as usize).copied().flatten();
    skel.chains = sidecar
        .skeleton
        .chains
        .iter()
        .filter_map(|c| {
            let bones: Option<Vec<u16>> = c.bones.iter().map(|b| m(*b)).collect();
            bones.map(|bones| thrum_core::skeleton::Chain { bones, ..c.clone() })
        })
        .collect();
    skel.eyes = sidecar.skeleton.eyes.iter().filter_map(|e| m(e.bone).map(|bone| thrum_core::skeleton::EyeSocket { bone, ..e.clone() })).collect();
    skel.attachments =
        sidecar.skeleton.attachments.iter().filter_map(|a| m(a.bone).map(|bone| thrum_core::skeleton::Attachment { bone, ..a.clone() })).collect();
    skel.proxies = sidecar.skeleton.proxies.iter().filter_map(|p| m(p.bone).map(|bone| thrum_core::skeleton::Proxy { bone, ..p.clone() })).collect();
    unmatched
}
