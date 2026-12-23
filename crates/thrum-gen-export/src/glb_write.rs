//! glTF 2.0 binary writer. No extensions are required to read the output.

use crate::glb_read::{CHUNK_BIN, CHUNK_JSON, GLB_MAGIC};
use crate::png_io::encode_png;
use crate::xform::qnorm;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use thrum_gen_core::{AnimationClip, BakedTextures, Bone, MaterialDescriptor, MeshData, OntogenError, Result, RigData, TextureImage};

/// A node name safe for every importer: characters outside `[A-Za-z0-9_-]` become `_`, and a name
/// already taken gets `_2`, `_3`, ... appended. The exact bone id stays in `extras.ontogen.bone`.
fn unique_node_name(id: &str, taken: &mut BTreeSet<String>) -> String {
    let mut base: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if base.is_empty() {
        base.push_str("bone");
    }
    let mut name = base.clone();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{base}_{n}");
        n += 1;
    }
    taken.insert(name.clone());
    name
}

const FLOAT: u32 = 5126;
const UNSIGNED_BYTE: u32 = 5121;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_INT: u32 = 5125;
const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;
/// Rotation and translation keys closer than this to the bind pose count as unchanged.
const CHANGE_EPS: f32 = 1e-6;

/// True when the texture carries data (a texture of size 0x0 with no bytes means "not baked").
fn texture_present(t: &TextureImage) -> bool {
    t.width != 0 || t.height != 0 || !t.rgba.is_empty()
}

/// Everything needed to write one creature as a GLB.
pub struct GlbInput<'a> {
    /// Name of the root node and the scene.
    pub name: &'a str,
    pub mesh: &'a MeshData,
    pub rig: &'a RigData,
    pub clips: &'a [AnimationClip],
    pub textures: &'a BakedTextures,
    pub material: &'a MaterialDescriptor,
    /// Stable metadata stored under `asset.extras.ontogen` and the scene extras.
    pub extras: Value,
}

/// Root motion of one clip, written as translation and rotation channels on the root node (node 0),
/// with extra metadata merged into the animation's `extras.ontogen`. One entry per frame of the clip.
#[derive(Clone, Debug, Default)]
pub struct GlbRootMotion {
    /// The clip it belongs to.
    pub clip: String,
    pub translation: Vec<[f32; 3]>,
    /// Unit quaternions `[x, y, z, w]`.
    pub rotation: Vec<[f32; 4]>,
    /// Merged into the animation's `extras.ontogen` (an object).
    pub extras: Value,
}

fn fail(code: &str, message: impl Into<String>, hint: &str) -> OntogenError {
    OntogenError::new(code, message).hint(hint)
}

fn all_finite<const N: usize>(rows: &[[f32; N]]) -> bool {
    rows.iter().all(|r| r.iter().all(|v| v.is_finite()))
}

fn check_texture(name: &str, t: &TextureImage) -> Result<()> {
    let expected = (t.width as usize).checked_mul(t.height as usize).and_then(|n| n.checked_mul(4));
    if t.width == 0 || t.height == 0 || expected != Some(t.rgba.len()) {
        return Err(fail(
            "glb.texture_size",
            format!("{name} texture is {}x{} with {} bytes of RGBA data", t.width, t.height, t.rgba.len()),
            "textures need a non-zero size and exactly width * height * 4 bytes",
        )
        .subject(name));
    }
    Ok(())
}

fn check_input(input: &GlbInput) -> Result<usize> {
    let m = input.mesh;
    let n = m.positions.len();
    if n == 0 || m.indices.is_empty() {
        return Err(fail("glb.empty_mesh", "the mesh has no vertices or no triangles", "generate geometry before exporting"));
    }
    let lens = [("normals", m.normals.len()), ("tangents", m.tangents.len()), ("uvs", m.uvs.len())];
    for (name, len) in lens {
        if len != n {
            return Err(fail(
                "glb.attribute_length",
                format!("{name} has {len} entries but there are {n} positions"),
                "every per-vertex array must have one entry per position",
            )
            .subject(name));
        }
    }
    let skinned = !(m.joints.is_empty() && m.weights.is_empty());
    if skinned && (m.joints.len() != n || m.weights.len() != n) {
        return Err(fail(
            "glb.attribute_length",
            format!("joints has {} and weights has {} entries but there are {n} positions", m.joints.len(), m.weights.len()),
            "provide joints and weights for every vertex, or neither",
        )
        .subjects(["joints", "weights"]));
    }
    for (name, len) in [("tissue", m.tissue.len()), ("zones", m.zones.len()), ("vertex_part", m.vertex_part.len())] {
        if len != 0 && len != n {
            return Err(fail(
                "glb.attribute_length",
                format!("{name} has {len} entries but there are {n} positions"),
                "provide the attribute for every vertex, or leave it empty",
            )
            .subject(name));
        }
    }
    if let Some(z) = m.zones.iter().find(|&&z| z as usize >= m.zone_names.len()) {
        return Err(fail(
            "glb.zone_range",
            format!("a vertex has zone {z} but the zone table has {} names", m.zone_names.len()),
            "zones index mesh.zone_names",
        ));
    }
    if let Some(p) = m.vertex_part.iter().find(|&&p| p as usize >= m.part_ids.len()) {
        return Err(fail(
            "glb.part_range",
            format!("a vertex has part {p} but the part table has {} ids", m.part_ids.len()),
            "vertex_part indexes mesh.part_ids",
        ));
    }
    for part in &m.parts {
        let end = (part.first_index as usize).checked_add(part.index_count as usize);
        if part.index_count % 3 != 0 || part.first_index % 3 != 0 || end.is_none_or(|e| e > m.indices.len()) {
            return Err(fail(
                "glb.part_range",
                format!(
                    "part `{}` covers indices {}..+{} of {} and does not describe whole triangles inside the mesh",
                    part.name,
                    part.first_index,
                    part.index_count,
                    m.indices.len()
                ),
                "a part is a range of whole triangles in the index buffer",
            )
            .subject(part.name.clone()));
        }
    }
    if !(all_finite(&m.positions) && all_finite(&m.normals) && all_finite(&m.tangents) && all_finite(&m.uvs)) {
        return Err(fail("glb.non_finite", "mesh attributes contain NaN or infinite values", "fix the geometry"));
    }
    if m.indices.len() % 3 != 0 {
        return Err(fail("glb.index_count", format!("{} indices is not a multiple of 3", m.indices.len()), "indices describe triangles"));
    }
    if let Some(bad) = m.indices.iter().find(|&&i| i as usize >= n) {
        return Err(fail("glb.index_range", format!("index {bad} is out of range for {n} vertices"), "indices must be < vertex count"));
    }

    let bones = &input.rig.bones;
    if bones.is_empty() {
        return Err(fail("glb.empty_rig", "the rig has no bones", "a skinned export needs at least a root bone"));
    }
    let mut roots = 0;
    let mut ids = BTreeSet::new();
    for (i, b) in bones.iter().enumerate() {
        match b.parent {
            None => roots += 1,
            Some(p) if (p as usize) < i => {}
            Some(p) => {
                return Err(fail(
                    "glb.bone_parent",
                    format!("bone `{}` (index {i}) has parent index {p}; parents must precede children", b.id),
                    "order the rig parent-first",
                )
                .subject(b.id.clone()));
            }
        }
        if !ids.insert(b.id.as_str()) {
            return Err(fail("glb.bone_duplicate", format!("bone id `{}` appears twice", b.id), "bone ids must be unique").subject(b.id.clone()));
        }
        let t = &b.bind_local;
        if !(t.translation.iter().chain(&t.rotation).chain(&t.scale).chain(&b.inverse_bind).all(|v| v.is_finite())) {
            return Err(fail("glb.non_finite", format!("bone `{}` has non-finite transforms", b.id), "fix the rig").subject(b.id.clone()));
        }
    }
    if roots != 1 {
        return Err(fail("glb.rig_root", format!("the rig has {roots} root bones; exactly one is required"), "give every bone except the root a parent"));
    }
    if skinned {
        for (v, (j, w)) in m.joints.iter().zip(&m.weights).enumerate() {
            if j.iter().any(|&b| b as usize >= bones.len()) {
                return Err(fail(
                    "glb.joint_range",
                    format!("vertex {v} references a joint beyond the {} bones", bones.len()),
                    "joint indices index rig.bones",
                ));
            }
            let sum: f32 = w.iter().sum();
            if w.iter().any(|x| !x.is_finite() || *x < 0.0) || (sum - 1.0).abs() > 1e-3 {
                return Err(fail(
                    "glb.skin_weights",
                    format!("vertex {v} weights {w:?} are negative or do not sum to 1"),
                    "normalise skin weights before exporting",
                ));
            }
        }
    }
    for morph in &m.morphs {
        if morph.d_pos.len() != morph.indices.len() || morph.d_nrm.len() != morph.indices.len() {
            return Err(fail(
                "glb.morph",
                format!(
                    "morph `{}` has {} indices, {} position deltas and {} normal deltas",
                    morph.name,
                    morph.indices.len(),
                    morph.d_pos.len(),
                    morph.d_nrm.len()
                ),
                "a morph stores one position delta and one normal delta per listed vertex",
            )
            .subject(morph.name.clone()));
        }
        if let Some(bad) = morph.indices.iter().find(|&&i| i as usize >= n) {
            return Err(fail(
                "glb.morph",
                format!("morph `{}` names vertex {bad}, but the mesh has {n} vertices", morph.name),
                "morph indices must be < vertex count",
            )
            .subject(morph.name.clone()));
        }
        if !(all_finite(&morph.d_pos) && all_finite(&morph.d_nrm)) {
            return Err(fail("glb.non_finite", format!("morph `{}` has non-finite deltas", morph.name), "fix the morph").subject(morph.name.clone()));
        }
    }
    check_texture("base_color", &input.textures.base_color)?;
    check_texture("metallic_roughness", &input.textures.metallic_roughness)?;
    if texture_present(&input.textures.normal) {
        check_texture("normal", &input.textures.normal)?;
    }
    for clip in input.clips {
        if !(clip.fps.is_finite() && clip.fps > 0.0) {
            return Err(fail("glb.clip_fps", format!("clip `{}` has fps {}", clip.name, clip.fps), "fps must be positive").subject(clip.name.clone()));
        }
        if clip.frames.is_empty() {
            return Err(fail("glb.clip_empty", format!("clip `{}` has no frames", clip.name), "bake at least one frame").subject(clip.name.clone()));
        }
        for (f, pose) in clip.frames.iter().enumerate() {
            if pose.locals.len() != bones.len() {
                return Err(fail(
                    "glb.clip_pose_length",
                    format!("clip `{}` frame {f} has {} transforms for {} bones", clip.name, pose.locals.len(), bones.len()),
                    "every pose needs one transform per bone, in rig order",
                )
                .subject(clip.name.clone()));
            }
            let finite =
                pose.locals.iter().all(|t| t.translation.iter().chain(&t.rotation).all(|v| v.is_finite())) && pose.morphs.values().all(|w| w.is_finite());
            if !finite {
                return Err(
                    fail("glb.non_finite", format!("clip `{}` frame {f} has non-finite transforms", clip.name), "fix the animation").subject(clip.name.clone())
                );
            }
        }
    }
    Ok(n)
}

// ----------------------------------------------------------------- builder

struct Builder {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Builder {
    fn view(&mut self, data: &[u8], target: Option<u32>, stride: Option<usize>) -> usize {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
        let offset = self.bin.len();
        self.bin.extend_from_slice(data);
        let mut v = json!({ "buffer": 0, "byteOffset": offset, "byteLength": data.len() });
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        if let Some(s) = stride {
            v["byteStride"] = json!(s);
        }
        self.views.push(v);
        self.views.len() - 1
    }

    fn accessor(&mut self, view: usize, component_type: u32, count: usize, ty: &str, bounds: Option<(Vec<f64>, Vec<f64>)>) -> usize {
        let mut a = json!({ "bufferView": view, "componentType": component_type, "count": count, "type": ty });
        if let Some((min, max)) = bounds {
            a["min"] = json!(min);
            a["max"] = json!(max);
        }
        self.accessors.push(a);
        self.accessors.len() - 1
    }

    /// A tightly packed float accessor in its own view.
    fn floats(&mut self, data: &[f32], ty: &str, count: usize, target: Option<u32>, stride: Option<usize>) -> usize {
        let view = self.view(&pack_f32(data), target, stride);
        self.accessor(view, FLOAT, count, ty, None)
    }
}

fn pack_f32(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn flat<const N: usize>(rows: &[[f32; N]]) -> Vec<f32> {
    rows.iter().flatten().copied().collect()
}

fn vec3(v: [f32; 3]) -> Value {
    json!([v[0] as f64, v[1] as f64, v[2] as f64])
}

fn texture_extras(m: &MaterialDescriptor) -> Result<Value> {
    Ok(json!({
        "ontogen": {
            "palette": m.palette,
            "surface": serde_json::to_value(m.surface)?,
            "pattern": serde_json::to_value(m.pattern.kind)?,
        }
    }))
}

/// Write the creature as a GLB (glTF 2.0 binary). The same input always yields the same bytes.
pub fn write_glb(input: &GlbInput) -> Result<Vec<u8>> {
    write_glb_with_root(input, &[])
}

/// [`write_glb`] with root motion and extra metadata for some clips. With no `roots` the bytes are
/// those of [`write_glb`].
pub fn write_glb_with_root(input: &GlbInput, roots: &[GlbRootMotion]) -> Result<Vec<u8>> {
    let vertex_count = check_input(input)?;
    let mesh = input.mesh;
    let bones = &input.rig.bones;
    let bone_count = bones.len();
    let mut b = Builder { bin: Vec::new(), views: Vec::new(), accessors: Vec::new() };

    // ---- vertex attributes
    let (lo, hi) = mesh.bounds();
    let pos_view = b.view(&pack_f32(&flat(&mesh.positions)), Some(ARRAY_BUFFER), Some(12));
    let pos = b.accessor(pos_view, FLOAT, vertex_count, "VEC3", Some((lo.iter().map(|&v| v as f64).collect(), hi.iter().map(|&v| v as f64).collect())));
    let nrm = b.floats(&flat(&mesh.normals), "VEC3", vertex_count, Some(ARRAY_BUFFER), Some(12));
    let tan = b.floats(&flat(&mesh.tangents), "VEC4", vertex_count, Some(ARRAY_BUFFER), Some(16));
    let uv = b.floats(&flat(&mesh.uvs), "VEC2", vertex_count, Some(ARRAY_BUFFER), Some(8));

    let (joints, weights): (Vec<[u16; 4]>, Vec<[f32; 4]>) = if mesh.joints.is_empty() {
        (vec![[0; 4]; vertex_count], vec![[1.0, 0.0, 0.0, 0.0]; vertex_count])
    } else {
        (mesh.joints.clone(), mesh.weights.clone())
    };
    let joint_bytes: Vec<u8> = joints.iter().flatten().flat_map(|j| j.to_le_bytes()).collect();
    let joint_view = b.view(&joint_bytes, Some(ARRAY_BUFFER), Some(8));
    let jnt = b.accessor(joint_view, UNSIGNED_SHORT, vertex_count, "VEC4", None);
    let wgt = b.floats(&flat(&weights), "VEC4", vertex_count, Some(ARRAY_BUFFER), Some(16));

    let (index_bytes, index_type): (Vec<u8>, u32) = if vertex_count <= 65535 {
        (mesh.indices.iter().flat_map(|&i| (i as u16).to_le_bytes()).collect(), UNSIGNED_SHORT)
    } else {
        (mesh.indices.iter().flat_map(|i| i.to_le_bytes()).collect(), UNSIGNED_INT)
    };
    let index_view = b.view(&index_bytes, Some(ELEMENT_ARRAY_BUFFER), None);
    let idx = b.accessor(index_view, index_type, mesh.indices.len(), "SCALAR", None);

    // Morph targets: dense deltas per target, indexed like the vertices. Each delta is a direction
    // (no translation), written in the same space as positions and normals.
    let mut targets: Vec<Value> = Vec::with_capacity(mesh.morphs.len());
    for morph in &mesh.morphs {
        let mut dp = vec![[0.0f32; 3]; vertex_count];
        let mut dn = vec![[0.0f32; 3]; vertex_count];
        for (k, &i) in morph.indices.iter().enumerate() {
            dp[i as usize] = morph.d_pos[k];
            dn[i as usize] = morph.d_nrm[k];
        }
        let mut lo = [f64::MAX; 3];
        let mut hi = [f64::MIN; 3];
        for d in &dp {
            for a in 0..3 {
                lo[a] = lo[a].min(d[a] as f64);
                hi[a] = hi[a].max(d[a] as f64);
            }
        }
        let view = b.view(&pack_f32(&flat(&dp)), Some(ARRAY_BUFFER), Some(12));
        let p_acc = b.accessor(view, FLOAT, vertex_count, "VEC3", Some((lo.to_vec(), hi.to_vec())));
        let n_acc = b.floats(&flat(&dn), "VEC3", vertex_count, Some(ARRAY_BUFFER), Some(12));
        targets.push(json!({ "POSITION": p_acc, "NORMAL": n_acc }));
    }
    let morph_names: Vec<String> = mesh.morphs.iter().map(|m| m.name.clone()).collect();

    // Custom per-vertex attributes. Vertex attribute elements must be 4-byte aligned, so each value
    // sits in a 4-byte element followed by padding.
    let tissue_acc = (mesh.tissue.len() == vertex_count).then(|| {
        let bytes: Vec<u8> = mesh.tissue.iter().flat_map(|&t| [t, 0, 0, 0]).collect();
        let view = b.view(&bytes, Some(ARRAY_BUFFER), Some(4));
        b.accessor(view, UNSIGNED_BYTE, vertex_count, "SCALAR", None)
    });
    let zone_acc = (mesh.zones.len() == vertex_count).then(|| {
        let bytes: Vec<u8> = mesh.zones.iter().flat_map(|&z| [z.to_le_bytes()[0], z.to_le_bytes()[1], 0, 0]).collect();
        let view = b.view(&bytes, Some(ARRAY_BUFFER), Some(4));
        b.accessor(view, UNSIGNED_SHORT, vertex_count, "SCALAR", None)
    });

    // The semantic part index of each vertex (`_PART`, UNSIGNED_SHORT scalar); the table of ids is
    // `meshes[0].extras.partIds`.
    let part_acc = (mesh.vertex_part.len() == vertex_count && !mesh.part_ids.is_empty()).then(|| {
        let bytes: Vec<u8> = mesh.vertex_part.iter().flat_map(|&p| [p.to_le_bytes()[0], p.to_le_bytes()[1], 0, 0]).collect();
        let view = b.view(&bytes, Some(ARRAY_BUFFER), Some(4));
        b.accessor(view, UNSIGNED_SHORT, vertex_count, "SCALAR", None)
    });

    // ---- skin
    let ibm: Vec<f32> = bones.iter().flat_map(|bone| bone.inverse_bind).collect();
    let ibm_acc = b.floats(&ibm, "MAT4", bone_count, None, None);

    // ---- textures
    let base_png = encode_png(&input.textures.base_color)?;
    let mr_png = encode_png(&input.textures.metallic_roughness)?;
    let base_view = b.view(&base_png, None, None);
    let mr_view = b.view(&mr_png, None, None);
    let normal_view = if texture_present(&input.textures.normal) {
        let png = encode_png(&input.textures.normal)?;
        Some(b.view(&png, None, None))
    } else {
        None
    };

    // ---- nodes: 0 root, 1..=B bones, B+1 mesh node
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); bone_count];
    let mut root_bone = 0usize;
    for (i, bone) in bones.iter().enumerate() {
        match bone.parent {
            Some(p) => children[p as usize].push(1 + i),
            None => root_bone = i,
        }
    }
    let mesh_node = 1 + bone_count;
    let mut nodes: Vec<Value> = Vec::with_capacity(bone_count + 2);
    // The skinned mesh node is a scene root beside the skeleton: glTF ignores parent transforms of a
    // skinned mesh, and validators warn when one is nested.
    nodes.push(json!({ "name": input.name, "children": [1 + root_bone] }));
    let mut taken: BTreeSet<String> = BTreeSet::new();
    taken.insert(input.name.to_string());
    taken.insert(format!("{}-mesh", input.name));
    for (i, bone) in bones.iter().enumerate() {
        let t = &bone.bind_local;
        let rot = qnorm(t.rotation.map(f64::from));
        let mut n = json!({
            "name": unique_node_name(&bone.id, &mut taken),
            "translation": vec3(t.translation),
            "rotation": [rot[0], rot[1], rot[2], rot[3]],
            "scale": vec3(t.scale),
            "extras": { "ontogen": { "bone": bone.id, "node": bone.node, "role": bone.role } },
        });
        if !children[i].is_empty() {
            n["children"] = json!(children[i]);
        }
        nodes.push(n);
    }
    nodes.push(json!({ "name": format!("{}-mesh", input.name), "mesh": 0, "skin": 0 }));

    // ---- animations
    let mut animations: Vec<Value> = Vec::new();
    for clip in input.clips {
        animations.push(write_clip(&mut b, clip, bones, root_bone, mesh_node, &morph_names, roots.iter().find(|r| r.clip == clip.name)));
    }

    // ---- assemble
    while b.bin.len() % 4 != 0 {
        b.bin.push(0);
    }
    let generator = format!("thrum-gen-export {}", env!("CARGO_PKG_VERSION"));
    let mut doc = json!({
        "asset": { "version": "2.0", "generator": generator, "extras": { "ontogen": input.extras } },
        "scene": 0,
        "scenes": [{ "name": input.name, "nodes": [0, mesh_node], "extras": { "ontogen": input.extras } }],
        "nodes": nodes,
        "skins": [{
            "name": format!("{}-skin", input.name),
            "joints": (1..=bone_count).collect::<Vec<_>>(),
            "skeleton": 1 + root_bone,
            "inverseBindMatrices": ibm_acc,
        }],
        "meshes": [{
            "name": format!("{}-mesh", input.name),
            "primitives": [{
                "attributes": {
                    "POSITION": pos, "NORMAL": nrm, "TANGENT": tan, "TEXCOORD_0": uv, "JOINTS_0": jnt, "WEIGHTS_0": wgt,
                },
                "indices": idx,
                "material": 0,
                "mode": 4,
            }],
        }],
        "materials": [{
            "name": format!("{}-material", input.name),
            "pbrMetallicRoughness": {
                "baseColorFactor": [1.0, 1.0, 1.0, 1.0],
                "baseColorTexture": { "index": 0 },
                "metallicFactor": 1.0,
                "roughnessFactor": 1.0,
                "metallicRoughnessTexture": { "index": 1 },
            },
            "extras": texture_extras(input.material)?,
        }],
        "textures": [{ "sampler": 0, "source": 0 }, { "sampler": 0, "source": 1 }],
        "images": [
            { "name": format!("{}-base-color", input.name), "bufferView": base_view, "mimeType": "image/png" },
            { "name": format!("{}-metallic-roughness", input.name), "bufferView": mr_view, "mimeType": "image/png" },
        ],
        "samplers": [{ "magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497 }],
        "accessors": b.accessors,
        "bufferViews": b.views,
        "buffers": [{ "byteLength": b.bin.len() }],
    });
    if let Some(view) = normal_view {
        if let Some(t) = doc["textures"].as_array_mut() {
            t.push(json!({ "sampler": 0, "source": 2 }));
        }
        if let Some(i) = doc["images"].as_array_mut() {
            i.push(json!({ "name": format!("{}-normal", input.name), "bufferView": view, "mimeType": "image/png" }));
        }
        doc["materials"][0]["normalTexture"] = json!({ "index": 2, "scale": 1.0 });
    }
    if !targets.is_empty() {
        doc["meshes"][0]["primitives"][0]["targets"] = Value::Array(targets);
        doc["meshes"][0]["weights"] = json!(vec![0.0f64; morph_names.len()]);
    }
    if let Some(acc) = tissue_acc {
        doc["meshes"][0]["primitives"][0]["attributes"]["_TISSUE"] = json!(acc);
    }
    if let Some(acc) = zone_acc {
        doc["meshes"][0]["primitives"][0]["attributes"]["_ZONE"] = json!(acc);
    }
    if let Some(acc) = part_acc {
        doc["meshes"][0]["primitives"][0]["attributes"]["_PART"] = json!(acc);
    }
    let mut mesh_meta = serde_json::Map::new();
    if !mesh.parts.is_empty() {
        let parts: Vec<Value> =
            mesh.parts.iter().map(|p| json!({ "name": p.name, "bone": p.bone, "first_index": p.first_index, "index_count": p.index_count })).collect();
        mesh_meta.insert("parts".to_string(), Value::Array(parts));
    }
    if !mesh.zone_names.is_empty() {
        mesh_meta.insert("zones".to_string(), json!(mesh.zone_names));
    }
    let mut mesh_extras = serde_json::Map::new();
    if !mesh_meta.is_empty() {
        mesh_extras.insert("ontogen".to_string(), Value::Object(mesh_meta));
    }
    if !morph_names.is_empty() {
        mesh_extras.insert("targetNames".to_string(), json!(morph_names));
    }
    if part_acc.is_some() {
        mesh_extras.insert("partIds".to_string(), json!(mesh.part_ids));
    }
    if !mesh_extras.is_empty() {
        doc["meshes"][0]["extras"] = Value::Object(mesh_extras);
    }
    if !animations.is_empty() {
        doc["animations"] = Value::Array(animations);
    }
    build_container(&doc, &b.bin)
}

fn write_clip(
    b: &mut Builder,
    clip: &AnimationClip,
    bones: &[Bone],
    root_bone: usize,
    mesh_node: usize,
    morph_names: &[String],
    root: Option<&GlbRootMotion>,
) -> Value {
    let frames = clip.frames.len();
    let bone_count = clip.frames.first().map(|p| p.locals.len()).unwrap_or(0);
    let times: Vec<f32> = (0..frames).map(|f| f as f32 / clip.fps).collect();
    let time_view = b.view(&pack_f32(&times), None, None);
    let first = times.first().copied().unwrap_or(0.0) as f64;
    let last = times.last().copied().unwrap_or(0.0) as f64;
    let time_acc = b.accessor(time_view, FLOAT, frames, "SCALAR", Some((vec![first], vec![last])));

    // Per-bone keys: rotations normalised and sign-continuous; translations as given.
    let mut rotations: Vec<Vec<[f32; 4]>> = Vec::with_capacity(bone_count);
    let mut translations: Vec<Vec<[f32; 3]>> = Vec::with_capacity(bone_count);
    for bi in 0..bone_count {
        let mut rots: Vec<[f32; 4]> = Vec::with_capacity(frames);
        let mut trans: Vec<[f32; 3]> = Vec::with_capacity(frames);
        for pose in &clip.frames {
            let t = &pose.locals[bi];
            let mut q = qnorm(t.rotation.map(f64::from)).map(|v| v as f32);
            if let Some(prev) = rots.last() {
                let d: f32 = prev.iter().zip(&q).map(|(a, b)| a * b).sum();
                if d < 0.0 {
                    q = q.map(|v| -v);
                }
            }
            rots.push(q);
            trans.push(t.translation);
        }
        rotations.push(rots);
        translations.push(trans);
    }
    // A channel is needed when any key differs from the bind pose the node TRS holds; q and -q are
    // the same rotation.
    let differs = |a: &[f32], b: &[f32]| a.iter().zip(b).any(|(x, y)| (x - y).abs() > CHANGE_EPS);
    let rot_differs = |q: &[f32; 4], bind: &[f32; 4]| {
        let d: f32 = q.iter().zip(bind).map(|(a, b)| a * b).sum();
        let sign = if d < 0.0 { -1.0 } else { 1.0 };
        q.iter().zip(bind).any(|(a, b)| (a - sign * b).abs() > CHANGE_EPS)
    };
    let mut rot_changed: Vec<bool> = rotations
        .iter()
        .zip(bones)
        .map(|(r, bone)| {
            let bind = qnorm(bone.bind_local.rotation.map(f64::from)).map(|v| v as f32);
            r.iter().any(|q| rot_differs(q, &bind))
        })
        .collect();
    let trans_changed: Vec<bool> = translations.iter().zip(bones).map(|(t, bone)| t.iter().any(|v| differs(v, &bone.bind_local.translation))).collect();
    if !rot_changed.iter().any(|&c| c) && !trans_changed.iter().any(|&c| c) && root_bone < bone_count {
        rot_changed[root_bone] = true;
    }

    let mut samplers: Vec<Value> = Vec::new();
    let mut channels: Vec<Value> = Vec::new();
    for bi in 0..bone_count {
        if rot_changed[bi] {
            let out = b.floats(&flat(&rotations[bi]), "VEC4", frames, None, None);
            channels.push(json!({ "sampler": samplers.len(), "target": { "node": 1 + bi, "path": "rotation" } }));
            samplers.push(json!({ "input": time_acc, "interpolation": "LINEAR", "output": out }));
        }
        if trans_changed[bi] {
            let out = b.floats(&flat(&translations[bi]), "VEC3", frames, None, None);
            channels.push(json!({ "sampler": samplers.len(), "target": { "node": 1 + bi, "path": "translation" } }));
            samplers.push(json!({ "input": time_acc, "interpolation": "LINEAR", "output": out }));
        }
    }
    // Face blend shapes: one `weights` channel, `frames * targets` scalars in target order.
    if !morph_names.is_empty() && clip.frames.iter().any(|p| p.morphs.values().any(|&w| w != 0.0)) {
        let values: Vec<f32> = clip.frames.iter().flat_map(|p| morph_names.iter().map(|n| p.morphs.get(n).copied().unwrap_or(0.0))).collect();
        let out = b.floats(&values, "SCALAR", values.len(), None, None);
        channels.push(json!({ "sampler": samplers.len(), "target": { "node": mesh_node, "path": "weights" } }));
        samplers.push(json!({ "input": time_acc, "interpolation": "LINEAR", "output": out }));
    }
    let mut ontogen = json!({ "looping": clip.looping, "fps": clip.fps as f64, "frames": frames });
    if let Some(r) = root {
        if r.translation.len() == frames {
            let out = b.floats(&flat(&r.translation), "VEC3", frames, None, None);
            channels.push(json!({ "sampler": samplers.len(), "target": { "node": 0, "path": "translation" } }));
            samplers.push(json!({ "input": time_acc, "interpolation": "LINEAR", "output": out }));
        }
        if r.rotation.len() == frames {
            let out = b.floats(&flat(&r.rotation), "VEC4", frames, None, None);
            channels.push(json!({ "sampler": samplers.len(), "target": { "node": 0, "path": "rotation" } }));
            samplers.push(json!({ "input": time_acc, "interpolation": "LINEAR", "output": out }));
        }
        if let (Some(o), Some(x)) = (ontogen.as_object_mut(), r.extras.as_object()) {
            o.extend(x.clone());
        }
    }
    json!({
        "name": clip.name,
        "samplers": samplers,
        "channels": channels,
        "extras": { "ontogen": ontogen },
    })
}

/// Assemble the 12-byte header, the space-padded JSON chunk and the zero-padded BIN chunk.
fn build_container(doc: &Value, bin: &[u8]) -> Result<Vec<u8>> {
    let mut json_bytes = serde_json::to_vec(doc)?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    let mut bin_bytes = bin.to_vec();
    while bin_bytes.len() % 4 != 0 {
        bin_bytes.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
    let total_u32 = u32::try_from(total).map_err(|_| fail("glb.too_large", "the GLB would exceed 4 GiB", "reduce mesh or texture size"))?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&total_u32.to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
    out.extend_from_slice(&bin_bytes);
    Ok(out)
}
