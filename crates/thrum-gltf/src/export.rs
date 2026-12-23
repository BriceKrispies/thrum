//! GLB export.
use crate::{container, GltfError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::Path;
use thrum_core::glam::{Quat, Vec3};
use thrum_core::mesh::SkinnedMesh;
use thrum_core::skeleton::{Pose, Skeleton};
use thrum_core::FORMAT_VERSION;

const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;
const F32: u32 = 5126;
const U16: u32 = 5123;
const U32: u32 = 5125;

/// A baked animation clip: sampled local bone transforms at a fixed rate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub name: String,
    pub dt: f32,
    /// `poses[i].local` has one `Xf` per bone; any world root motion is already baked into
    /// the root bone by the caller.
    pub poses: Vec<Pose>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MorphTarget {
    pub name: String,
    /// One delta per vertex.
    pub position_deltas: Vec<[f32; 3]>,
}

pub struct ExportInput<'a> {
    /// Asset / root node name.
    pub name: &'a str,
    /// Stable Thrum identifier, written to extras.
    pub asset_id: &'a str,
    pub mesh: &'a SkinnedMesh,
    pub skeleton: &'a Skeleton,
    pub clips: &'a [Clip],
    pub morphs: &'a [MorphTarget],
    /// Extra metadata merged into the root node extras under `"thrum"`.
    pub extras: Value,
}

/// Accumulates the BIN chunk plus its bufferViews and accessors.
#[derive(Default)]
struct Bin {
    data: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Bin {
    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        while !self.data.len().is_multiple_of(4) {
            self.data.push(0);
        }
        let off = self.data.len();
        self.data.extend_from_slice(bytes);
        let mut v = json!({"buffer": 0, "byteOffset": off, "byteLength": bytes.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        self.views.push(v);
        self.views.len() - 1
    }

    fn accessor(&mut self, view: usize, ctype: u32, count: usize, ty: &str, bounds: Option<(Vec<f32>, Vec<f32>)>) -> usize {
        let mut a = json!({"bufferView": view, "componentType": ctype, "count": count, "type": ty});
        if let Some((lo, hi)) = bounds {
            a["min"] = json!(lo);
            a["max"] = json!(hi);
        }
        self.accessors.push(a);
        self.accessors.len() - 1
    }

    /// Add a float accessor of `ncomp` components per element.
    fn floats(&mut self, vals: &[f32], ncomp: usize, ty: &str, target: Option<u32>, with_bounds: bool) -> usize {
        let mut bytes = Vec::with_capacity(vals.len() * 4);
        for v in vals {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let bounds = if with_bounds && !vals.is_empty() {
            let mut lo = vec![f32::MAX; ncomp];
            let mut hi = vec![f32::MIN; ncomp];
            for chunk in vals.chunks_exact(ncomp) {
                for (k, v) in chunk.iter().enumerate() {
                    lo[k] = lo[k].min(*v);
                    hi[k] = hi[k].max(*v);
                }
            }
            Some((lo, hi))
        } else {
            None
        };
        let view = self.view(&bytes, target);
        self.accessor(view, F32, vals.len() / ncomp, ty, bounds)
    }
}

fn invalid<T>(msg: impl Into<String>) -> Result<T, GltfError> {
    Err(GltfError::Invalid(msg.into()))
}

fn normalized_or_y(n: [f32; 3]) -> [f32; 3] {
    let v = Vec3::from(n);
    let l = v.length();
    if l > 1e-12 && l.is_finite() {
        (v / l).to_array()
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn validate(input: &ExportInput) -> Result<(), GltfError> {
    let mesh = input.mesh;
    let skel = input.skeleton;
    if mesh.vertices.is_empty() || mesh.indices.is_empty() {
        return invalid("mesh has no vertices or no triangles");
    }
    if !mesh.indices.len().is_multiple_of(3) {
        return invalid("index count is not a multiple of 3");
    }
    if mesh.indices.iter().any(|i| *i as usize >= mesh.vertices.len()) {
        return invalid("index out of range");
    }
    if mesh.vertices.iter().any(|v| v.pos.iter().any(|c| !c.is_finite())) {
        return invalid("non-finite vertex position");
    }
    if skel.bones.is_empty() {
        return invalid("skeleton has no bones");
    }
    skel.check().map_err(|e| GltfError::Invalid(format!("skeleton: {e}")))?;
    if mesh.vertex_part.len() != mesh.vertices.len() {
        return invalid("vertex_part length differs from vertex count");
    }
    if mesh.vertex_part.iter().any(|p| *p as usize >= mesh.parts.len().max(1)) && !mesh.parts.is_empty() {
        return invalid("vertex_part index out of range");
    }
    for m in input.morphs {
        if m.position_deltas.len() != mesh.vertices.len() {
            return invalid(format!("morph `{}` has {} deltas for {} vertices", m.name, m.position_deltas.len(), mesh.vertices.len()));
        }
    }
    for c in input.clips {
        if c.poses.is_empty() || !(c.dt.is_finite() && c.dt > 0.0) {
            return invalid(format!("clip `{}` is empty or has a non-positive dt", c.name));
        }
        if c.poses.iter().any(|p| p.local.len() != skel.bones.len()) {
            return invalid(format!("clip `{}` has a pose with the wrong bone count", c.name));
        }
    }
    Ok(())
}

/// Export a creature as a binary glTF. The output is a pure function of the input.
pub fn export_glb(input: &ExportInput) -> Result<Vec<u8>, GltfError> {
    validate(input)?;
    let mesh = input.mesh;
    let skel = input.skeleton;
    let nb = skel.bones.len();
    let nv = mesh.vertices.len();
    let mut bin = Bin::default();

    // ---- vertex attributes
    let mut pos = Vec::with_capacity(nv * 3);
    let mut nrm = Vec::with_capacity(nv * 3);
    let mut col = Vec::with_capacity(nv * 4);
    let mut joints = Vec::with_capacity(nv * 8);
    let mut wts = Vec::with_capacity(nv * 4);
    let mut kind = Vec::with_capacity(nv);
    let mut part = Vec::with_capacity(nv);
    let mut rough_sum = 0.0f64;
    for (i, v) in mesh.vertices.iter().enumerate() {
        pos.extend_from_slice(&v.pos);
        nrm.extend_from_slice(&normalized_or_y(v.normal));
        col.extend_from_slice(&[v.color[0], v.color[1], v.color[2], 1.0]);
        rough_sum += f64::from(v.color[3]);
        let mut w = v.weights.map(|x| if x.is_finite() { x.max(0.0) } else { 0.0 });
        let mut j = v.joints;
        let sum: f32 = w.iter().sum();
        if sum > 1e-12 {
            for x in &mut w {
                *x /= sum;
            }
        } else {
            w = [1.0, 0.0, 0.0, 0.0];
            j = [0; 4];
        }
        for k in 0..4 {
            if w[k] == 0.0 {
                j[k] = 0;
            } else if j[k] as usize >= nb {
                return invalid(format!("vertex {i} references joint {} but there are {nb} bones", j[k]));
            }
        }
        for x in j {
            joints.extend_from_slice(&x.to_le_bytes());
        }
        wts.extend_from_slice(&w);
        kind.push((v.kind & 255) as f32);
        part.push(f32::from(mesh.vertex_part[i]));
    }
    let roughness = (rough_sum / nv as f64) as f32;

    let a_pos = bin.floats(&pos, 3, "VEC3", Some(ARRAY_BUFFER), true);
    let a_nrm = bin.floats(&nrm, 3, "VEC3", Some(ARRAY_BUFFER), false);
    let a_col = bin.floats(&col, 4, "VEC4", Some(ARRAY_BUFFER), false);
    let v_joints = bin.view(&joints, Some(ARRAY_BUFFER));
    let a_joints = bin.accessor(v_joints, U16, nv, "VEC4", None);
    let a_wts = bin.floats(&wts, 4, "VEC4", Some(ARRAY_BUFFER), false);
    let a_kind = bin.floats(&kind, 1, "SCALAR", Some(ARRAY_BUFFER), false);
    let a_part = bin.floats(&part, 1, "SCALAR", Some(ARRAY_BUFFER), false);
    let mut idx_bytes = Vec::with_capacity(mesh.indices.len() * 4);
    for i in &mesh.indices {
        idx_bytes.extend_from_slice(&i.to_le_bytes());
    }
    let v_idx = bin.view(&idx_bytes, Some(ELEMENT_ARRAY_BUFFER));
    let a_idx = bin.accessor(v_idx, U32, mesh.indices.len(), "SCALAR", None);

    // ---- morph targets
    let mut targets = Vec::new();
    let mut target_names = Vec::new();
    for m in input.morphs {
        let flat: Vec<f32> = m.position_deltas.iter().flatten().copied().collect();
        let acc = bin.floats(&flat, 3, "VEC3", Some(ARRAY_BUFFER), true);
        targets.push(json!({"POSITION": acc}));
        target_names.push(m.name.clone());
    }

    let mut attributes = Map::new();
    attributes.insert("POSITION".into(), json!(a_pos));
    attributes.insert("NORMAL".into(), json!(a_nrm));
    attributes.insert("COLOR_0".into(), json!(a_col));
    attributes.insert("JOINTS_0".into(), json!(a_joints));
    attributes.insert("WEIGHTS_0".into(), json!(a_wts));
    attributes.insert("_THRUM_KIND".into(), json!(a_kind));
    attributes.insert("_THRUM_PART".into(), json!(a_part));
    let mut primitive = json!({"attributes": attributes, "indices": a_idx, "material": 0, "mode": 4});
    let mut mesh_json = json!({"name": format!("{}_mesh", input.name)});
    if !targets.is_empty() {
        primitive["targets"] = Value::Array(targets);
        mesh_json["weights"] = json!(vec![0.0f32; target_names.len()]);
        mesh_json["extras"] = json!({"targetNames": target_names});
    }
    mesh_json["primitives"] = json!([primitive]);

    // ---- skeleton nodes: 0 = asset root, 1 = mesh node, 2 + i = bone i
    let rest_world = skel.rest_pose().world(skel);
    let mut ibm = Vec::with_capacity(nb * 16);
    for w in &rest_world {
        ibm.extend_from_slice(&w.inverse().to_mat4().to_cols_array());
    }
    let a_ibm = bin.floats(&ibm, 16, "MAT4", None, false);

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nb];
    for (i, b) in skel.bones.iter().enumerate() {
        if let Some(p) = b.parent {
            children[p as usize].push(2 + i);
        }
    }
    let mut thrum_extras = Map::new();
    match &input.extras {
        Value::Object(m) => {
            for (k, v) in m {
                thrum_extras.insert(k.clone(), v.clone());
            }
        }
        Value::Null => {}
        other => {
            thrum_extras.insert("extras".into(), other.clone());
        }
    }
    thrum_extras.insert("asset_id".into(), json!(input.asset_id));
    thrum_extras.insert("format_version".into(), json!(FORMAT_VERSION));
    thrum_extras.insert("parts".into(), json!(mesh.parts));

    let mut nodes = vec![
        json!({"name": input.name, "children": [2, 1], "extras": {"thrum": thrum_extras}}),
        json!({"name": format!("{}_mesh", input.name), "mesh": 0, "skin": 0}),
    ];
    for (i, b) in skel.bones.iter().enumerate() {
        let r = if b.rest.r.is_finite() { b.rest.r.normalize() } else { Quat::IDENTITY };
        let mut n = json!({
            "name": b.name,
            "translation": b.rest.t.to_array(),
            "rotation": r.to_array(),
            "extras": {"thrum": {
                "length": b.length,
                "role": serde_json::to_value(b.role)?,
                "side": serde_json::to_value(b.side)?,
                "part": b.part,
            }},
        });
        if !children[i].is_empty() {
            n["children"] = json!(children[i]);
        }
        nodes.push(n);
    }
    let skin = json!({
        "name": format!("{}_skin", input.name),
        "joints": (0..nb).map(|i| 2 + i).collect::<Vec<_>>(),
        "inverseBindMatrices": a_ibm,
        "skeleton": 2,
    });

    // ---- animations
    let mut animations = Vec::new();
    for clip in input.clips {
        let nf = clip.poses.len();
        let times: Vec<f32> = (0..nf).map(|i| i as f32 * clip.dt).collect();
        let a_time = bin.floats(&times, 1, "SCALAR", None, true);
        let mut samplers = Vec::new();
        let mut channels = Vec::new();
        for bi in 0..nb {
            let mut rot = Vec::with_capacity(nf * 4);
            let mut prev: Option<Quat> = None;
            for p in &clip.poses {
                let mut q = p.local[bi].r.normalize();
                if let Some(pq) = prev {
                    if pq.dot(q) < 0.0 {
                        q = -q;
                    }
                }
                prev = Some(q);
                rot.extend_from_slice(&q.to_array());
            }
            let a_rot = bin.floats(&rot, 4, "VEC4", None, false);
            samplers.push(json!({"input": a_time, "output": a_rot, "interpolation": "LINEAR"}));
            channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": 2 + bi, "path": "rotation"}}));

            let t0 = clip.poses[0].local[bi].t;
            let moves = clip.poses.iter().any(|p| (p.local[bi].t - t0).abs().max_element() > 1e-6);
            if moves || bi == 0 {
                let tr: Vec<f32> = clip.poses.iter().flat_map(|p| p.local[bi].t.to_array()).collect();
                let a_tr = bin.floats(&tr, 3, "VEC3", None, false);
                samplers.push(json!({"input": a_time, "output": a_tr, "interpolation": "LINEAR"}));
                channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": 2 + bi, "path": "translation"}}));
            }
        }
        animations.push(json!({"name": clip.name, "samplers": samplers, "channels": channels}));
    }

    let mut root = json!({
        "asset": {"version": "2.0", "generator": "Thrum"},
        "scene": 0,
        "scenes": [{"name": input.name, "nodes": [0]}],
        "nodes": nodes,
        "meshes": [mesh_json],
        "skins": [skin],
        "materials": [{
            "name": "thrum_surface",
            "pbrMetallicRoughness": {
                "baseColorFactor": [1.0, 1.0, 1.0, 1.0],
                "metallicFactor": 0.0,
                "roughnessFactor": roughness,
            },
            "doubleSided": false,
        }],
        "accessors": bin.accessors,
        "bufferViews": bin.views,
    });
    if !animations.is_empty() {
        root["animations"] = Value::Array(animations);
    }
    while !bin.data.len().is_multiple_of(4) {
        bin.data.push(0);
    }
    root["buffers"] = json!([{"byteLength": bin.data.len()}]);
    let json_bytes = serde_json::to_vec(&root)?;
    Ok(container::assemble(&json_bytes, &bin.data))
}

/// Export and write a GLB file.
pub fn write_glb(path: &Path, input: &ExportInput) -> Result<(), GltfError> {
    let bytes = export_glb(input)?;
    std::fs::write(path, bytes).map_err(|source| GltfError::Io { path: path.to_path_buf(), source })
}
