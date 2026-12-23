//! Internal structural validation of GLB bytes. Never panics, whatever the input.

use crate::glb_read::{accessor_layout, as_idx, idx, list, numbers, read_f64, read_u32, split_container, view_range, Layout, FLOAT, U16, U32, U8};
use crate::metadata::validate_metadata;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use thrum_gen_core::{Diagnostic, Severity};

/// Counts and flags gathered while validating.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GlbStats {
    pub nodes: usize,
    pub meshes: usize,
    pub primitives: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub joints: usize,
    pub animations: usize,
    pub channels: usize,
    pub images: usize,
    pub materials: usize,
    pub total_bytes: usize,
    pub has_skin: bool,
    pub has_normals: bool,
    pub has_uvs: bool,
    pub has_tangents: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlbReport {
    /// True when `errors` is empty.
    pub valid: bool,
    pub errors: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub stats: GlbStats,
}

#[derive(Default)]
struct Findings {
    errors: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
}

impl Findings {
    fn error(&mut self, code: &str, message: impl Into<String>) {
        self.errors.push(Diagnostic::error(code, message));
    }
    fn warn(&mut self, code: &str, message: impl Into<String>) {
        self.warnings.push(Diagnostic::warning(code, message));
    }
}

/// Validate the structure of a GLB: container, JSON, buffers, accessors, node graph, skins,
/// animations and materials. See `docs/export.md` for the list of codes.
pub fn validate_glb(bytes: &[u8]) -> GlbReport {
    let mut f = Findings::default();
    let mut stats = GlbStats { total_bytes: bytes.len(), ..GlbStats::default() };
    let container = split_container(bytes);
    f.errors.extend(container.problems.iter().cloned());
    if let Some(range) = container.json.clone() {
        let json_bytes = bytes.get(range).unwrap_or(&[]);
        match serde_json::from_slice::<Value>(json_bytes) {
            Ok(json) => {
                let bin = container.bin.clone().and_then(|r| bytes.get(r)).unwrap_or(&[]);
                validate_document(&json, bin, &mut f, &mut stats);
            }
            Err(e) => f.error("glb.json", format!("the JSON chunk does not parse: {e}")),
        }
    }
    GlbReport { valid: f.errors.is_empty(), errors: f.errors, warnings: f.warnings, stats }
}

struct AccMeta<'a> {
    component_type: u32,
    ty: &'a str,
    normalized: bool,
    count: usize,
}

fn acc_meta(json: &Value, i: usize) -> Option<AccMeta<'_>> {
    let a = json.get("accessors")?.get(i)?;
    Some(AccMeta {
        component_type: a.get("componentType")?.as_u64().and_then(|n| u32::try_from(n).ok())?,
        ty: a.get("type")?.as_str()?,
        normalized: a.get("normalized").and_then(Value::as_bool).unwrap_or(false),
        count: idx(a, "count")?,
    })
}

/// Why an accessor's component/type pair is illegal for the attribute semantic, if it is.
fn attribute_type_problem(semantic: &str, m: &AccMeta) -> Option<String> {
    let float = m.component_type == FLOAT;
    let norm_int = m.normalized && matches!(m.component_type, U8 | U16);
    let ok = match semantic {
        "POSITION" | "NORMAL" => m.ty == "VEC3" && float,
        "TANGENT" => m.ty == "VEC4" && float,
        s if s.starts_with("TEXCOORD_") => m.ty == "VEC2" && (float || norm_int),
        s if s.starts_with("COLOR_") => (m.ty == "VEC3" || m.ty == "VEC4") && (float || norm_int),
        s if s.starts_with("JOINTS_") => m.ty == "VEC4" && matches!(m.component_type, U8 | U16),
        s if s.starts_with("WEIGHTS_") => m.ty == "VEC4" && (float || norm_int),
        "_TISSUE" => m.ty == "SCALAR" && m.component_type == U8,
        "_ZONE" => m.ty == "SCALAR" && matches!(m.component_type, U8 | U16),
        "_PART" => m.ty == "SCALAR" && m.component_type == U16 && !m.normalized,
        _ => return None,
    };
    (!ok).then(|| format!("{semantic} accessor is {} of componentType {}{}", m.ty, m.component_type, if m.normalized { " (normalized)" } else { "" }))
}

/// The `_PART` attribute of a mesh: its part table (`extras.partIds`) must exist, and every index
/// must point into it. The accessor type and the vertex count are checked with the other attributes.
fn check_part_attribute(mesh: &Value, mi: usize, at: &str, bin: &[u8], layout: Option<&Layout>, f: &mut Findings) {
    let table = mesh.get("extras").and_then(|e| e.get("partIds")).and_then(Value::as_array);
    let Some(table) = table else {
        f.error("glb.part_table", format!("{at}: _PART is present but mesh {mi} has no extras.partIds"));
        return;
    };
    if table.iter().any(|v| v.as_str().is_none_or(str::is_empty)) {
        f.error("glb.part_table", format!("{at}: extras.partIds holds an entry that is not a non-empty string"));
    }
    if let Some(l) = layout.filter(|l| l.components == 1 && l.component_type == U16) {
        let bad = read_u32(bin, l).into_iter().filter(|&p| p as usize >= table.len()).count();
        if bad > 0 {
            f.error("glb.part_range", format!("{at}: {bad} vertices have a _PART index beyond the {} part ids", table.len()));
        }
    }
}

fn is_unit(v: &[f64], tol: f64) -> bool {
    let l = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    (l - 1.0).abs() <= tol
}

fn validate_document(json: &Value, bin: &[u8], f: &mut Findings, stats: &mut GlbStats) {
    if !json.is_object() {
        f.error("glb.json", "the JSON chunk is not an object");
        return;
    }
    match json.get("asset").and_then(|a| a.get("version")).and_then(Value::as_str) {
        Some("2.0") => {}
        Some(other) => f.error("glb.asset", format!("asset.version is `{other}`, expected `2.0`")),
        None => f.error("glb.asset", "asset.version is missing"),
    }
    if let Some(origin) = json.pointer("/asset/extras/ontogen").filter(|o| o.get("schema").is_some()) {
        for d in validate_metadata(origin) {
            f.warnings.push(Diagnostic { severity: Severity::Warning, ..d });
        }
    }
    for e in list(json, "extensionsRequired") {
        if let Some(name) = e.as_str() {
            f.warn("glb.extension", format!("required extension `{name}` is not validated"));
        }
    }

    // ---- buffers
    let buffers = list(json, "buffers");
    let views = list(json, "bufferViews");
    let accessors = list(json, "accessors");
    if buffers.is_empty() && (!views.is_empty() || !accessors.is_empty()) {
        f.error("glb.buffer", "bufferViews or accessors exist but there is no buffer");
    }
    for (i, b) in buffers.iter().enumerate() {
        if b.get("uri").is_some() {
            f.warn("glb.buffer", format!("buffer {i} is external; its contents are not validated"));
            continue;
        }
        if i > 0 {
            f.error("glb.buffer", format!("buffer {i} has no uri and only buffer 0 can be stored in the GLB"));
            continue;
        }
        match idx(b, "byteLength") {
            None => f.error("glb.buffer", "buffer 0 has no byteLength"),
            Some(len) if len > bin.len() => f.error("glb.buffer", format!("buffer 0 declares {len} bytes but the BIN chunk holds {}", bin.len())),
            Some(len) if bin.len() - len >= 4 => {
                f.warn("glb.buffer", format!("the BIN chunk holds {} bytes, {} more than buffer 0 declares", bin.len(), bin.len() - len))
            }
            Some(_) => {}
        }
    }

    // ---- buffer views
    for (i, v) in views.iter().enumerate() {
        let buffer = idx(v, "buffer");
        if buffer.map(|b| b >= buffers.len()).unwrap_or(true) {
            f.error("glb.accessor_bounds", format!("bufferView {i} references a missing buffer"));
            continue;
        }
        let (off, len) = (idx(v, "byteOffset").unwrap_or(0), idx(v, "byteLength"));
        match len.and_then(|l| off.checked_add(l)) {
            None => f.error("glb.accessor_bounds", format!("bufferView {i} has no valid byteOffset/byteLength")),
            Some(end) if buffer == Some(0) && end > bin.len() => {
                f.error("glb.accessor_bounds", format!("bufferView {i} ends at byte {end} beyond the {}-byte buffer", bin.len()))
            }
            Some(_) => {}
        }
        if let Some(s) = idx(v, "byteStride") {
            if !(4..=252).contains(&s) || s % 4 != 0 {
                f.error("glb.accessor_bounds", format!("bufferView {i} byteStride {s} must be a multiple of 4 in 4..=252"));
            }
        }
        if let Some(t) = idx(v, "target") {
            if t != 34962 && t != 34963 {
                f.warn("glb.accessor_bounds", format!("bufferView {i} has unknown target {t}"));
            }
        }
    }

    // ---- accessors
    // Accessors read as vertex attributes must start on a 4-byte boundary; every other accessor
    // only needs alignment to its component size.
    let mut attribute_accessors: BTreeSet<usize> = BTreeSet::new();
    for mesh in list(json, "meshes") {
        for prim in list(mesh, "primitives") {
            if let Some(attrs) = prim.get("attributes").and_then(Value::as_object) {
                attribute_accessors.extend(attrs.values().filter_map(as_idx));
            }
            for target in list(prim, "targets") {
                if let Some(t) = target.as_object() {
                    attribute_accessors.extend(t.values().filter_map(as_idx));
                }
            }
        }
    }
    let mut layouts: Vec<Option<Layout>> = Vec::with_capacity(accessors.len());
    for (i, a) in accessors.iter().enumerate() {
        if a.get("sparse").is_some() {
            f.warn("glb.accessor_bounds", format!("accessor {i} is sparse; its sparse data is not validated"));
        }
        match accessor_layout(json, bin.len(), i) {
            Ok(l) => {
                if l.zero_filled {
                    // nothing is stored, so there is nothing to align
                } else if l.start % l.component_size != 0 {
                    f.error("glb.alignment", format!("accessor {i} starts at byte {} which is not a multiple of its component size", l.start));
                } else if l.start % 4 != 0 && attribute_accessors.contains(&i) {
                    f.error("glb.alignment", format!("accessor {i} starts at byte {} which is not 4-byte aligned", l.start));
                }
                layouts.push(Some(l));
            }
            Err(msg) => {
                f.error("glb.accessor_bounds", msg);
                layouts.push(None);
            }
        }
    }
    let mut used_accessors = vec![false; accessors.len()];
    let mut used_views = vec![false; views.len()];
    for (i, a) in accessors.iter().enumerate() {
        if let Some(u) = idx(a, "bufferView").and_then(|v| used_views.get_mut(v)) {
            *u = true;
        }
        if a.get("sparse").is_some() {
            used_accessors[i] = true;
        }
    }
    let layout = |i: usize| layouts.get(i).and_then(Option::as_ref);

    // ---- meshes
    let meshes = list(json, "meshes");
    stats.meshes = meshes.len();
    let mut mesh_joint_max: Vec<Option<u32>> = vec![None; meshes.len()];
    // Number of morph targets of each mesh (taken from its first primitive).
    let mut mesh_targets: Vec<usize> = vec![0; meshes.len()];
    let material_count = list(json, "materials").len();
    for (mi, mesh) in meshes.iter().enumerate() {
        for (pi, prim) in list(mesh, "primitives").iter().enumerate() {
            stats.primitives += 1;
            let at = format!("mesh {mi} primitive {pi}");
            let mode = idx(prim, "mode").unwrap_or(4);
            let Some(attrs) = prim.get("attributes").and_then(Value::as_object) else {
                f.error("glb.attribute_type", format!("{at} has no attributes"));
                continue;
            };
            let mut counts: Vec<(String, usize)> = Vec::new();
            let mut vertex_count: Option<usize> = None;
            // Raw weights of every WEIGHTS_n set; the sum is checked across all of them.
            let mut weight_sets: Vec<Vec<f64>> = Vec::new();
            let mut weights_invalid = 0usize;
            for (name, value) in attrs {
                let Some(ai) = as_idx(value).filter(|&a| a < accessors.len()) else {
                    f.error("glb.attribute_type", format!("{at} attribute {name} references a missing accessor"));
                    continue;
                };
                used_accessors[ai] = true;
                let Some(meta) = acc_meta(json, ai) else {
                    continue;
                };
                if let Some(problem) = attribute_type_problem(name, &meta) {
                    f.error("glb.attribute_type", format!("{at}: {problem}"));
                }
                counts.push((name.clone(), meta.count));
                match name.as_str() {
                    "POSITION" => {
                        vertex_count = Some(meta.count);
                        check_position_bounds(json, bin, ai, layout(ai), &at, f);
                    }
                    "NORMAL" => {
                        stats.has_normals = true;
                        if let Some(l) = layout(ai).filter(|l| l.components == 3 && l.component_type == FLOAT) {
                            let data = read_f64(bin, l);
                            let bad = data.chunks_exact(3).filter(|v| !is_unit(v, 1e-3)).count();
                            if bad > 0 {
                                f.error("glb.normal_length", format!("{at}: {bad} normals are not unit length"));
                            }
                        }
                    }
                    "_PART" => check_part_attribute(mesh, mi, &at, bin, layout(ai), f),
                    "TANGENT" => stats.has_tangents = true,
                    "TEXCOORD_0" => stats.has_uvs = true,
                    s if s.starts_with("WEIGHTS_") => {
                        if let Some(l) = layout(ai).filter(|l| l.components == 4) {
                            let data = read_f64(bin, l);
                            weights_invalid += data.chunks_exact(4).filter(|w| w.iter().any(|x| !x.is_finite() || *x < 0.0)).count();
                            weight_sets.push(data);
                        }
                        let joints_name = name.replacen("WEIGHTS_", "JOINTS_", 1);
                        if !attrs.contains_key(&joints_name) {
                            f.error("glb.skin_weights", format!("{at}: {name} has no matching {joints_name}"));
                        }
                    }
                    s if s.starts_with("JOINTS_") => {
                        if let Some(l) = layout(ai).filter(|l| l.components == 4) {
                            let max = read_u32(bin, l).into_iter().max().unwrap_or(0);
                            let slot = &mut mesh_joint_max[mi];
                            *slot = Some(slot.map_or(max, |m| m.max(max)));
                        }
                        let weights_name = name.replacen("JOINTS_", "WEIGHTS_", 1);
                        if !attrs.contains_key(&weights_name) {
                            f.error("glb.skin_weights", format!("{at}: {name} has no matching {weights_name}"));
                        }
                    }
                    _ => {}
                }
            }
            if weights_invalid > 0 {
                f.error("glb.skin_weights", format!("{at}: {weights_invalid} vertices have negative or non-finite weights"));
            } else if let Some(first) = weight_sets.first() {
                if weight_sets.iter().all(|w| w.len() == first.len()) {
                    let bad = (0..first.len() / 4)
                        .filter(|&v| {
                            let sum: f64 = weight_sets.iter().map(|w| w[v * 4..v * 4 + 4].iter().sum::<f64>()).sum();
                            (sum - 1.0).abs() > 1e-3
                        })
                        .count();
                    if bad > 0 {
                        f.error("glb.skin_weights", format!("{at}: {bad} vertices have weights not summing to 1 across all weight sets"));
                    }
                }
            }
            validate_targets(json, prim, &at, vertex_count, &mut used_accessors, f);
            let target_count = list(prim, "targets").len();
            if pi == 0 {
                mesh_targets[mi] = target_count;
                if let Some(w) = numbers(mesh, "weights") {
                    if w.len() != target_count {
                        f.error("glb.morph_weights", format!("mesh {mi} has {} default weights but its first primitive has {target_count} targets", w.len()));
                    }
                } else if mesh.get("weights").is_some() {
                    f.error("glb.morph_weights", format!("mesh {mi} weights is not an array of numbers"));
                }
                if let Some(names) = mesh.get("extras").and_then(|e| e.get("targetNames")).and_then(Value::as_array) {
                    if names.len() != target_count {
                        f.warn("glb.morph_names", format!("mesh {mi} has {} target names but {target_count} targets", names.len()));
                    }
                }
            } else if target_count != mesh_targets[mi] {
                f.error("glb.morph_targets", format!("{at} has {target_count} morph targets but primitive 0 of the mesh has {}", mesh_targets[mi]));
            }
            if !attrs.contains_key("POSITION") {
                f.warn("glb.primitive", format!("{at} has no POSITION attribute"));
            }
            if let Some((first_name, first)) = counts.first() {
                if let Some((other, c)) = counts.iter().find(|(_, c)| c != first) {
                    f.error("glb.attribute_count", format!("{at}: {first_name} has {first} elements but {other} has {c}"));
                }
            }
            if let Some(m) = prim.get("material") {
                if as_idx(m).map(|m| m >= material_count).unwrap_or(true) {
                    f.error("glb.primitive", format!("{at} references a missing material"));
                }
            }
            let mut element_count = vertex_count;
            if let Some(iv) = prim.get("indices") {
                match as_idx(iv).filter(|&a| a < accessors.len()) {
                    None => f.error("glb.index_range", format!("{at} indices reference a missing accessor")),
                    Some(ai) => {
                        used_accessors[ai] = true;
                        if let Some(meta) = acc_meta(json, ai) {
                            if meta.ty != "SCALAR" || !matches!(meta.component_type, U8 | U16 | U32) {
                                f.error("glb.attribute_type", format!("{at}: indices must be SCALAR unsigned byte, short or int"));
                            }
                            element_count = Some(meta.count);
                            if mode == 4 && meta.count % 3 != 0 {
                                f.error("glb.index_count", format!("{at}: {} indices is not a multiple of 3", meta.count));
                            }
                        }
                        if let (Some(l), Some(vc)) = (layout(ai), vertex_count) {
                            if l.components == 1 {
                                let bad = read_u32(bin, l).into_iter().filter(|&i| i as usize >= vc).count();
                                if bad > 0 {
                                    f.error("glb.index_range", format!("{at}: {bad} indices are >= the vertex count {vc}"));
                                }
                            }
                        }
                    }
                }
            }
            if let Some(vc) = vertex_count {
                stats.vertices += vc;
            }
            if let Some(n) = element_count {
                stats.triangles += match mode {
                    4 => n / 3,
                    5 | 6 => n.saturating_sub(2),
                    _ => 0,
                };
            }
        }
    }

    // ---- nodes
    let nodes = list(json, "nodes");
    let skins = list(json, "skins");
    stats.nodes = nodes.len();
    stats.has_skin = !skins.is_empty();
    let mut parent: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut skinned_meshes: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (i, n) in nodes.iter().enumerate() {
        for c in list(n, "children") {
            match as_idx(c).filter(|&c| c < nodes.len()) {
                None => f.error("glb.node_graph", format!("node {i} has an invalid child reference")),
                Some(c) if c == i => f.error("glb.node_graph", format!("node {i} is its own child")),
                Some(c) => {
                    if let Some(p) = parent[c] {
                        f.error("glb.node_graph", format!("node {c} has two parents ({p} and {i})"));
                    } else {
                        parent[c] = Some(i);
                    }
                }
            }
        }
        let has_trs = n.get("translation").is_some() || n.get("rotation").is_some() || n.get("scale").is_some();
        if n.get("matrix").is_some() && has_trs {
            f.error("glb.node_graph", format!("node {i} defines both matrix and translation/rotation/scale"));
        }
        if n.get("matrix").is_some() && numbers(n, "matrix").map(|v| v.len()) != Some(16) {
            f.error("glb.node_graph", format!("node {i} matrix is not 16 numbers"));
        }
        for (key, len) in [("translation", 3), ("scale", 3), ("rotation", 4)] {
            if n.get(key).is_some() && numbers(n, key).map(|v| v.len()) != Some(len) {
                f.error("glb.node_graph", format!("node {i} {key} is not {len} numbers"));
            }
        }
        if let Some(q) = numbers(n, "rotation").filter(|q| q.len() == 4) {
            if !is_unit(&q, 1e-3) {
                f.error("glb.rotation", format!("node {i} rotation is not a unit quaternion"));
            }
        }
        let mesh = n.get("mesh").map(|m| as_idx(m).filter(|&m| m < meshes.len()));
        if mesh == Some(None) {
            f.error("glb.node_graph", format!("node {i} references a missing mesh"));
        }
        if let Some(s) = n.get("skin") {
            match (as_idx(s).filter(|&s| s < skins.len()), mesh) {
                (None, _) => f.error("glb.node_graph", format!("node {i} references a missing skin")),
                (Some(_), None) => f.error("glb.node_graph", format!("node {i} has a skin but no mesh")),
                (Some(s), Some(m)) => {
                    if let Some(m) = m {
                        skinned_meshes.insert((m, s));
                    }
                }
            }
        }
    }
    // cycles: following parent links from any node must reach a root within `nodes.len()` steps
    for start in 0..nodes.len() {
        let mut cur = start;
        let mut steps = 0usize;
        while let Some(p) = parent[cur] {
            cur = p;
            steps += 1;
            if steps > nodes.len() {
                f.error("glb.node_graph", format!("node {start} is part of a cycle"));
                break;
            }
        }
        if steps > nodes.len() {
            break;
        }
    }
    let scenes = list(json, "scenes");
    let mut scene_roots: Vec<usize> = Vec::new();
    for (si, s) in scenes.iter().enumerate() {
        for r in list(s, "nodes") {
            match as_idx(r).filter(|&r| r < nodes.len()) {
                None => f.error("glb.node_graph", format!("scene {si} references a missing node")),
                Some(r) => {
                    if parent[r].is_some() {
                        f.error("glb.node_graph", format!("scene {si} lists node {r} which has a parent"));
                    }
                    scene_roots.push(r);
                }
            }
        }
    }
    if let Some(sel) = json.get("scene") {
        if as_idx(sel).map(|s| s >= scenes.len()).unwrap_or(true) {
            f.error("glb.node_graph", "the default scene index is out of range");
        }
    }
    if !nodes.is_empty() {
        if scene_roots.is_empty() {
            f.error("glb.node_graph", "nodes exist but no scene lists a root node");
        } else {
            let mut seen = vec![false; nodes.len()];
            let mut stack = scene_roots.clone();
            while let Some(n) = stack.pop() {
                if std::mem::replace(&mut seen[n], true) {
                    continue;
                }
                stack.extend(list(&nodes[n], "children").iter().filter_map(as_idx).filter(|&c| c < nodes.len()));
            }
            let unreachable = seen.iter().filter(|s| !**s).count();
            if unreachable > 0 {
                f.warn("glb.node_graph", format!("{unreachable} nodes are not reachable from any scene"));
            }
        }
    }

    // ---- skins
    let mut skin_joint_counts: Vec<usize> = vec![0; skins.len()];
    for (si, skin) in skins.iter().enumerate() {
        let joints = list(skin, "joints");
        if joints.is_empty() {
            f.error("glb.skin", format!("skin {si} has no joints"));
        }
        let mut joint_nodes: Vec<usize> = Vec::new();
        let mut distinct = BTreeSet::new();
        for j in joints {
            match as_idx(j).filter(|&j| j < nodes.len()) {
                None => f.error("glb.skin", format!("skin {si} lists a joint that is not a node")),
                Some(j) => {
                    if !distinct.insert(j) {
                        f.error("glb.skin", format!("skin {si} lists node {j} twice"));
                    }
                    joint_nodes.push(j);
                }
            }
        }
        skin_joint_counts[si] = joints.len();
        stats.joints += joints.len();
        if let Some(ibm) = skin.get("inverseBindMatrices") {
            match as_idx(ibm).filter(|&a| a < accessors.len()) {
                None => f.error("glb.skin", format!("skin {si} inverseBindMatrices references a missing accessor")),
                Some(a) => {
                    used_accessors[a] = true;
                    match acc_meta(json, a) {
                        Some(m) if m.ty == "MAT4" && m.component_type == FLOAT => {
                            if m.count != joints.len() {
                                f.error("glb.skin", format!("skin {si} has {} joints but {} inverse bind matrices", joints.len(), m.count));
                            }
                        }
                        _ => f.error("glb.skin", format!("skin {si} inverseBindMatrices must be MAT4 float")),
                    }
                }
            }
        }
        if let Some(sk) = skin.get("skeleton") {
            match as_idx(sk).filter(|&s| s < nodes.len()) {
                None => f.error("glb.skin", format!("skin {si} skeleton is not a node")),
                Some(sk) => {
                    for &j in &joint_nodes {
                        let mut cur = j;
                        let mut steps = 0usize;
                        let found = loop {
                            if cur == sk {
                                break true;
                            }
                            match parent[cur] {
                                Some(p) if steps <= nodes.len() => {
                                    cur = p;
                                    steps += 1;
                                }
                                _ => break false,
                            }
                        };
                        if !found {
                            f.error("glb.skin", format!("skin {si} skeleton node {sk} is not an ancestor of joint node {j}"));
                            break;
                        }
                    }
                }
            }
        }
    }
    for &(m, s) in &skinned_meshes {
        if let (Some(max), Some(&count)) = (mesh_joint_max[m], skin_joint_counts.get(s)) {
            if max as usize >= count {
                f.error("glb.joint_range", format!("mesh {m} uses joint index {max} but skin {s} has {count} joints"));
            }
        }
    }
    for (m, max) in mesh_joint_max.iter().enumerate() {
        if max.is_some() && !skinned_meshes.iter().any(|&(sm, _)| sm == m) {
            f.warn("glb.skin_binding", format!("mesh {m} has joint attributes but no node binds it to a skin"));
        }
    }

    // ---- animations
    let animations = list(json, "animations");
    stats.animations = animations.len();
    let node_targets: Vec<Option<usize>> = nodes.iter().map(|n| idx(n, "mesh").and_then(|m| mesh_targets.get(m).copied())).collect();
    for (ai, anim) in animations.iter().enumerate() {
        validate_animation(json, bin, ai, anim, &node_targets, &layouts, &mut used_accessors, f, stats);
    }

    // ---- materials, textures, images
    let textures = list(json, "textures");
    let images = list(json, "images");
    let samplers = list(json, "samplers");
    stats.materials = material_count;
    stats.images = images.len();
    for (mi, mat) in list(json, "materials").iter().enumerate() {
        let pbr = mat.get("pbrMetallicRoughness");
        let infos = [
            pbr.and_then(|p| p.get("baseColorTexture")),
            pbr.and_then(|p| p.get("metallicRoughnessTexture")),
            mat.get("normalTexture"),
            mat.get("occlusionTexture"),
            mat.get("emissiveTexture"),
        ];
        for info in infos.into_iter().flatten() {
            if idx(info, "index").map(|t| t >= textures.len()).unwrap_or(true) {
                f.error("glb.texture", format!("material {mi} references a missing texture"));
            }
        }
    }
    for (ti, t) in textures.iter().enumerate() {
        if let Some(s) = t.get("source") {
            if as_idx(s).map(|s| s >= images.len()).unwrap_or(true) {
                f.error("glb.texture", format!("texture {ti} references a missing image"));
            }
        }
        if let Some(s) = t.get("sampler") {
            if as_idx(s).map(|s| s >= samplers.len()).unwrap_or(true) {
                f.error("glb.texture", format!("texture {ti} references a missing sampler"));
            }
        }
    }
    for (ii, img) in images.iter().enumerate() {
        if let Some(bv) = img.get("bufferView") {
            let Some(vi) = as_idx(bv).filter(|&v| v < views.len()) else {
                f.error("glb.texture", format!("image {ii} references a missing bufferView"));
                continue;
            };
            used_views[vi] = true;
            let mime = img.get("mimeType").and_then(Value::as_str);
            let data = view_range(json, bin.len(), vi).and_then(|r| bin.get(r));
            match (mime, data) {
                (None, _) => f.error("glb.texture", format!("image {ii} is embedded but has no mimeType")),
                (Some("image/png"), Some(d)) => {
                    if !d.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
                        f.error("glb.texture", format!("image {ii} is declared image/png but does not start with the PNG signature"));
                    }
                }
                (Some("image/jpeg"), Some(d)) => {
                    if !d.starts_with(&[0xFF, 0xD8, 0xFF]) {
                        f.error("glb.texture", format!("image {ii} is declared image/jpeg but does not start with a JPEG marker"));
                    }
                }
                (Some(other), _) if other != "image/png" && other != "image/jpeg" => {
                    f.warn("glb.texture", format!("image {ii} has mimeType `{other}`, which is not validated"));
                }
                _ => {}
            }
        } else if img.get("uri").is_some() {
            f.warn("glb.texture", format!("image {ii} is external; its contents are not validated"));
        } else {
            f.error("glb.texture", format!("image {ii} has neither bufferView nor uri"));
        }
    }

    // ---- unused data
    for (i, used) in used_accessors.iter().enumerate() {
        if !used {
            f.warn("glb.unused", format!("accessor {i} is not used by any primitive, skin or animation"));
        }
    }
    for (i, used) in used_views.iter().enumerate() {
        if !used {
            f.warn("glb.unused", format!("bufferView {i} is not used by any accessor or image"));
        }
    }
}

/// Morph targets of one primitive: attribute names, types and per-vertex counts.
fn validate_targets(json: &Value, prim: &Value, at: &str, vertex_count: Option<usize>, used: &mut [bool], f: &mut Findings) {
    for (ti, target) in list(prim, "targets").iter().enumerate() {
        let Some(map) = target.as_object() else {
            f.error("glb.morph_targets", format!("{at} target {ti} is not an object"));
            continue;
        };
        for (name, value) in map {
            if !matches!(name.as_str(), "POSITION" | "NORMAL" | "TANGENT") && !name.starts_with("TEXCOORD_") && !name.starts_with("COLOR_") {
                f.warn("glb.morph_targets", format!("{at} target {ti} has attribute `{name}`"));
            }
            let Some(ai) = as_idx(value).filter(|&a| a < used.len()) else {
                f.error("glb.morph_targets", format!("{at} target {ti} {name} references a missing accessor"));
                continue;
            };
            used[ai] = true;
            let Some(meta) = acc_meta(json, ai) else { continue };
            if matches!(name.as_str(), "POSITION" | "NORMAL" | "TANGENT") && !(meta.ty == "VEC3" && meta.component_type == FLOAT) {
                f.error("glb.morph_targets", format!("{at} target {ti} {name} accessor must be VEC3 float"));
            }
            if let Some(vc) = vertex_count {
                if meta.count != vc {
                    f.error("glb.morph_targets", format!("{at} target {ti} {name} has {} elements but the primitive has {vc} vertices", meta.count));
                }
            }
        }
    }
}

fn check_position_bounds(json: &Value, bin: &[u8], ai: usize, layout: Option<&Layout>, at: &str, f: &mut Findings) {
    let acc = json.get("accessors").and_then(|a| a.get(ai));
    let min = acc.and_then(|a| numbers(a, "min"));
    let max = acc.and_then(|a| numbers(a, "max"));
    let (Some(min), Some(max)) = (min, max) else {
        f.error("glb.position_bounds", format!("{at}: POSITION accessor must define min and max"));
        return;
    };
    if min.len() != 3 || max.len() != 3 {
        f.error("glb.position_bounds", format!("{at}: POSITION min and max must have 3 components"));
        return;
    }
    let Some(l) = layout.filter(|l| l.components == 3 && l.component_type == FLOAT) else {
        return;
    };
    let data = read_f64(bin, l);
    for axis in 0..3 {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for v in data.chunks_exact(3) {
            lo = lo.min(v[axis]);
            hi = hi.max(v[axis]);
        }
        let near = |a: f64, b: f64| (a - b).abs() <= 1e-5 * b.abs().max(1.0);
        if !near(min[axis], lo) || !near(max[axis], hi) {
            f.error("glb.position_bounds", format!("{at}: POSITION min/max on axis {axis} are [{}, {}] but the data spans [{lo}, {hi}]", min[axis], max[axis]));
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_animation(
    json: &Value,
    bin: &[u8],
    ai: usize,
    anim: &Value,
    node_targets: &[Option<usize>],
    layouts: &[Option<Layout>],
    used_accessors: &mut [bool],
    f: &mut Findings,
    stats: &mut GlbStats,
) {
    let samplers = list(anim, "samplers");
    let channels = list(anim, "channels");
    stats.channels += channels.len();
    let accessor_count = used_accessors.len();
    let node_count = node_targets.len();
    let mut seen_targets: BTreeSet<(usize, String)> = BTreeSet::new();
    let mut input_counts: Vec<Option<usize>> = Vec::with_capacity(samplers.len());
    let mut interpolations: Vec<&str> = Vec::with_capacity(samplers.len());
    for (si, s) in samplers.iter().enumerate() {
        let at = format!("animation {ai} sampler {si}");
        let interp = s.get("interpolation").and_then(Value::as_str).unwrap_or("LINEAR");
        if !matches!(interp, "LINEAR" | "STEP" | "CUBICSPLINE") {
            f.error("glb.animation", format!("{at} has unknown interpolation `{interp}`"));
        }
        interpolations.push(interp);
        let input = idx(s, "input").filter(|&a| a < accessor_count);
        let output = idx(s, "output").filter(|&a| a < accessor_count);
        if let Some(o) = output {
            used_accessors[o] = true;
        } else {
            f.error("glb.animation", format!("{at} output references a missing accessor"));
        }
        let Some(inp) = input else {
            f.error("glb.animation", format!("{at} input references a missing accessor"));
            input_counts.push(None);
            continue;
        };
        used_accessors[inp] = true;
        match acc_meta(json, inp) {
            Some(m) if m.ty == "SCALAR" && m.component_type == FLOAT => input_counts.push(Some(m.count)),
            _ => {
                f.error("glb.animation", format!("{at} input must be SCALAR float"));
                input_counts.push(None);
                continue;
            }
        }
        if let Some(Some(l)) = layouts.get(inp) {
            let times = read_f64(bin, l);
            if times.iter().any(|t| !t.is_finite() || *t < 0.0) {
                f.error("glb.animation", format!("{at} input has negative or non-finite times"));
            }
            if times.windows(2).any(|w| w[1] <= w[0]) {
                f.error("glb.animation", format!("{at} input times are not strictly increasing"));
            }
        }
        let acc = json.get("accessors").and_then(|a| a.get(inp));
        if acc.map(|a| a.get("min").is_none() || a.get("max").is_none()).unwrap_or(true) {
            f.warn("glb.animation", format!("{at} input accessor has no min/max"));
        }
    }
    for (ci, ch) in channels.iter().enumerate() {
        let at = format!("animation {ai} channel {ci}");
        let sampler = idx(ch, "sampler").filter(|&s| s < samplers.len());
        let target = ch.get("target");
        let path = target.and_then(|t| t.get("path")).and_then(Value::as_str).unwrap_or("");
        let node = target.and_then(|t| idx(t, "node"));
        let Some(sampler) = sampler else {
            f.error("glb.animation", format!("{at} references a missing sampler"));
            continue;
        };
        if !matches!(path, "translation" | "rotation" | "scale" | "weights") {
            f.error("glb.animation", format!("{at} has unsupported target path `{path}`"));
            continue;
        }
        match node {
            Some(n) if n < node_count => {
                if !seen_targets.insert((n, path.to_string())) {
                    f.error("glb.animation", format!("{at} targets node {n} {path} which another channel already animates"));
                }
            }
            _ => {
                f.error("glb.animation", format!("{at} targets a missing node"));
                continue;
            }
        }
        let Some(out) = idx(&samplers[sampler], "output").filter(|&a| a < accessor_count) else {
            continue;
        };
        let Some(meta) = acc_meta(json, out) else {
            continue;
        };
        let norm_int = meta.normalized && matches!(meta.component_type, U8 | U16);
        let (want_ty, fine) = match path {
            "translation" | "scale" => ("VEC3", meta.ty == "VEC3" && meta.component_type == FLOAT),
            "rotation" => ("VEC4", meta.ty == "VEC4" && (meta.component_type == FLOAT || norm_int)),
            _ => ("SCALAR", meta.ty == "SCALAR" && (meta.component_type == FLOAT || norm_int)),
        };
        if !fine {
            f.error("glb.animation", format!("{at} {path} output must be {want_ty} float"));
        }
        let cubic = interpolations.get(sampler) == Some(&"CUBICSPLINE");
        if let Some(Some(n)) = input_counts.get(sampler) {
            let expected = if cubic { n * 3 } else { *n };
            let targets = node.and_then(|n| node_targets.get(n).copied().flatten());
            let want = if path == "weights" {
                match targets {
                    Some(t) if t > 0 => expected * t,
                    _ => {
                        f.error("glb.morph_weights", format!("{at}: a weights channel targets a node whose mesh has no morph targets"));
                        continue;
                    }
                }
            } else {
                expected
            };
            if meta.count != want {
                f.error("glb.animation", format!("{at}: {path} output has {} elements but the sampler input implies {want}", meta.count));
            }
        }
        if path == "rotation" && fine {
            if let Some(Some(l)) = layouts.get(out) {
                let data = read_f64(bin, l);
                let stepv = if cubic { 3 } else { 1 };
                let bad = data.chunks_exact(4).enumerate().filter(|(i, q)| (!cubic || i % stepv == 1) && !is_unit(q, 1e-3)).count();
                if bad > 0 {
                    f.error("glb.rotation", format!("{at}: {bad} rotation keys are not unit quaternions"));
                }
            }
        }
    }
}
