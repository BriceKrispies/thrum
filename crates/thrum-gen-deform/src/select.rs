//! Selector resolution (section 2.1): atoms, `along` chains and the geodesic feather.

use crate::linalg::{glob_match, smoothstep, v3};
use crate::spec::{Along, Atom, Selector};
use crate::topo::Topology;
use glam::{Mat4, Vec3};
use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use thrum_gen_core::{Diagnostic, MeshData, RigData, Side, Tissue};
use thrum_gen_rig::Articulation;

/// True for a twist helper bone appended by `apply_rig_edits`.
pub(crate) fn is_helper(rig: &RigData, b: usize) -> bool {
    rig.bones.get(b).is_some_and(|bone| bone.role == "twist" && bone.id.contains("~twist."))
}

/// Bind origin and unit +Y of a bone.
pub(crate) fn bone_axis(rig: &RigData, b: usize) -> (Vec3, Vec3) {
    let m = Mat4::from_cols_array(&rig.bones[b].bind_world);
    let y = m.y_axis.truncate().try_normalize().unwrap_or(Vec3::Y);
    (m.w_axis.truncate(), y)
}

/// Anatomy bones of a node, in rig order.
pub(crate) fn node_bones(rig: &RigData, node: &str) -> Vec<usize> {
    (0..rig.bones.len()).filter(|&b| rig.bones[b].node == node && rig.bones[b].parent.is_some() && !is_helper(rig, b)).collect()
}

/// The chain an `along` atom measures on: the Articulation chain holding the bone when there is
/// one, else every bone of the bone's node.
pub(crate) fn along_chain(rig: &RigData, art: Option<&Articulation>, bone: usize) -> Vec<usize> {
    let id = &rig.bones[bone].id;
    if let Some(chain) = art.and_then(|a| a.chains.iter().find(|c| c.joints.iter().any(|j| j == id))) {
        let bones: Vec<usize> = chain.joints.iter().filter_map(|j| rig.bone_index(j)).collect();
        if bones.len() == chain.joints.len() {
            return bones;
        }
    }
    node_bones(rig, &rig.bones[bone].node)
}

/// A bind polyline through the bone starts and the end of the last bone, with cumulative
/// lengths.
pub(crate) struct Polyline {
    pub pts: Vec<Vec3>,
    pub cum: Vec<f32>,
}

impl Polyline {
    pub fn bind(rig: &RigData, bones: &[usize]) -> Polyline {
        let mut pts: Vec<Vec3> = bones.iter().map(|&b| bone_axis(rig, b).0).collect();
        if let Some(&last) = bones.last() {
            let (o, y) = bone_axis(rig, last);
            pts.push(o + y * rig.bones[last].length);
        }
        Polyline::from_points(pts)
    }
    pub fn from_points(pts: Vec<Vec3>) -> Polyline {
        let mut cum = vec![0.0f32];
        for w in pts.windows(2) {
            let l = cum[cum.len() - 1] + (w[1] - w[0]).length();
            cum.push(l);
        }
        Polyline { pts, cum }
    }
    pub fn length(&self) -> f32 {
        self.cum.last().copied().unwrap_or(0.0)
    }
    /// Signed arc length of the projection of `p`, with the end segments extended.
    pub fn project(&self, p: Vec3) -> f32 {
        let n = self.pts.len();
        if n < 2 {
            return 0.0;
        }
        let mut best = (f32::MAX, 0.0f32);
        for s in 0..n - 1 {
            let (a, b) = (self.pts[s], self.pts[s + 1]);
            let d = b - a;
            let l2 = d.length_squared();
            let mut t = if l2 > 0.0 { (p - a).dot(d) / l2 } else { 0.0 };
            if s > 0 {
                t = t.max(0.0);
            }
            if s + 2 < n {
                t = t.min(1.0);
            }
            let q = a + d * t;
            let dist = (p - q).length_squared();
            if dist < best.0 {
                best = (dist, self.cum[s] + t * l2.sqrt());
            }
        }
        best.1
    }
    /// The point and unit direction at a fraction `t` of the length.
    pub fn at_fraction(&self, t: f32) -> (Vec3, Vec3) {
        self.at_fraction_of(&self.pts, t)
    }
    /// The point at fraction `t` of this (bind) parametrisation on other points (a posed copy).
    pub fn at_fraction_of(&self, pts: &[Vec3], t: f32) -> (Vec3, Vec3) {
        let n = pts.len().min(self.pts.len());
        if n < 2 {
            return (pts.first().copied().unwrap_or(Vec3::ZERO), Vec3::Y);
        }
        let total = self.length();
        let s = t.clamp(0.0, 1.0) * total;
        let mut k = 0;
        while k + 2 < n && self.cum[k + 1] < s {
            k += 1;
        }
        let seg = self.cum[k + 1] - self.cum[k];
        let f = if seg > 0.0 { ((s - self.cum[k]) / seg).clamp(0.0, 1.0) } else { 0.0 };
        let d = pts[k + 1] - pts[k];
        (pts[k] + d * f, d.try_normalize().unwrap_or(Vec3::Y))
    }
    /// Index of the segment holding fraction `t`.
    pub fn segment_at(&self, t: f32) -> usize {
        let n = self.pts.len();
        if n < 2 {
            return 0;
        }
        let s = t.clamp(0.0, 1.0) * self.length();
        let mut k = 0;
        while k + 2 < n && self.cum[k + 1] < s {
            k += 1;
        }
        k
    }
}

pub(crate) struct SelectEnv<'a> {
    pub mesh: &'a MeshData,
    pub rig: &'a RigData,
    pub art: Option<&'a Articulation>,
    pub topo: &'a Topology,
    pub reference_length: f32,
}

/// Reference length used without an articulation: a quarter of the bind bounding diagonal.
pub(crate) fn fallback_reference_length(mesh: &MeshData) -> f32 {
    let (lo, hi) = mesh.bounds();
    (0.25 * (v3(hi) - v3(lo)).length()).max(1e-6)
}

struct AtomEval {
    node_ok: Option<Vec<bool>>,
    t: Option<[f32; 2]>,
    along: Option<(Vec<f32>, f32, f32)>,
    side_ok: Option<Vec<bool>>,
    part_ok: Option<Vec<bool>>,
    zone_ok: Option<Vec<bool>>,
    tissue: Option<u8>,
    group: Option<Vec<f32>>,
}

fn names_ok(names: &[String], pattern: &str) -> Vec<bool> {
    names.iter().map(|n| glob_match(pattern, n)).collect()
}

fn node_side(art: Option<&Articulation>, node: &str) -> Option<Side> {
    art?.controls.iter().find(|c| c.node == node).map(|c| c.side)
}

fn compile_atom(env: &SelectEnv, atom: &Atom, subject: &str, issues: &mut Vec<Diagnostic>) -> AtomEval {
    let mesh = env.mesh;
    let unbound = |what: &str, issues: &mut Vec<Diagnostic>| {
        issues.push(
            Diagnostic::warning("deform.unbound", format!("`{subject}` names {what}, which the creature lacks"))
                .subject(subject)
                .hint("the element does nothing on that atom; check the ids against the mesh and rig"),
        )
    };
    let node_ok = atom.node.as_ref().map(|p| {
        let ok = names_ok(&mesh.region_names, p);
        if !ok.iter().any(|&b| b) {
            unbound(&format!("node `{p}`"), issues);
        }
        ok
    });
    let part_ok = atom.part.as_ref().map(|p| {
        let ok = names_ok(&mesh.part_ids, p);
        if !ok.iter().any(|&b| b) {
            unbound(&format!("part `{p}`"), issues);
        }
        ok
    });
    let zone_ok = atom.zone.as_ref().map(|p| {
        let ok = names_ok(&mesh.zone_names, p);
        if !ok.iter().any(|&b| b) {
            unbound(&format!("zone `{p}`"), issues);
        }
        ok
    });
    let side_ok = atom.side.map(|s| mesh.region_names.iter().map(|n| node_side(env.art, n) == Some(s)).collect());
    let group = atom.group.as_ref().map(|g| {
        let mut w = vec![0.0f32; mesh.positions.len()];
        match mesh.groups.get(g) {
            Some(entries) => {
                for &(i, x) in entries {
                    if let Some(slot) = w.get_mut(i as usize) {
                        *slot = x.clamp(0.0, 1.0);
                    }
                }
            }
            None => unbound(&format!("group `{g}`"), issues),
        }
        w
    });
    let along = atom.along.as_ref().map(|a| (along_values(env, a, subject, issues), a.from_len, a.to_len));
    AtomEval { node_ok, t: atom.t, along, side_ok, part_ok, zone_ok, tissue: atom.tissue.map(Tissue::index), group }
}

fn along_values(env: &SelectEnv, a: &Along, subject: &str, issues: &mut Vec<Diagnostic>) -> Vec<f32> {
    let nv = env.mesh.positions.len();
    let Some(bone) = env.rig.bone_index(&a.bone).filter(|&b| !is_helper(env.rig, b)) else {
        issues.push(
            Diagnostic::warning("deform.unbound", format!("`{subject}` measures along bone `{}`, which the rig lacks", a.bone))
                .subject(subject)
                .subject(a.bone.clone()),
        );
        return vec![f32::NAN; nv];
    };
    let chain = along_chain(env.rig, env.art, bone);
    let line = Polyline::bind(env.rig, &chain);
    let origin_k = chain.iter().position(|&b| b == bone).unwrap_or(0);
    let origin = line.cum.get(origin_k).copied().unwrap_or(0.0);
    let node = &env.rig.bones[bone].node;
    let node_ix = env.mesh.region_names.iter().position(|n| n == node);
    let l = env.reference_length.max(1e-6);
    (0..nv)
        .map(|i| {
            let region = env.mesh.regions.get(i).map(|&r| r as usize);
            if node_ix.is_some() && region == node_ix {
                (line.project(v3(env.mesh.positions[i])) - origin) / l
            } else {
                f32::NAN
            }
        })
        .collect()
}

/// The weight with which the atom holds at vertex `i`, if it holds.
fn holds(e: &AtomEval, mesh: &MeshData, i: usize) -> Option<f32> {
    let region = mesh.regions.get(i).map(|&r| r as usize);
    if let Some(ok) = &e.node_ok {
        if !region.is_some_and(|r| ok.get(r).copied().unwrap_or(false)) {
            return None;
        }
    }
    if let Some(ok) = &e.side_ok {
        if !region.is_some_and(|r| ok.get(r).copied().unwrap_or(false)) {
            return None;
        }
    }
    if let Some([lo, hi]) = e.t {
        let t = *mesh.region_t.get(i)?;
        if !(lo <= t && t <= hi) {
            return None;
        }
    }
    if let Some((s, lo, hi)) = &e.along {
        let v = s[i];
        if !(v.is_finite() && *lo <= v && v <= *hi) {
            return None;
        }
    }
    if let Some(ok) = &e.part_ok {
        let p = *mesh.vertex_part.get(i)? as usize;
        if !ok.get(p).copied().unwrap_or(false) {
            return None;
        }
    }
    if let Some(ok) = &e.zone_ok {
        let z = *mesh.zones.get(i)? as usize;
        if !ok.get(z).copied().unwrap_or(false) {
            return None;
        }
    }
    if let Some(t) = e.tissue {
        if *mesh.tissue.get(i)? != t {
            return None;
        }
    }
    match &e.group {
        Some(w) => {
            let x = w[i];
            (x > 0.0).then_some(x)
        }
        None => Some(1.0),
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Key(f64, u32);
impl Eq for Key {}
impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0).then(self.1.cmp(&other.1))
    }
}

/// Geodesic distance of every selected node from the selection boundary, by Dijkstra over the
/// selected part of the welded graph from all boundary nodes at once. Distances beyond `limit`
/// are left infinite.
fn boundary_distance(topo: &Topology, selected: &[bool], limit: f64) -> Vec<f64> {
    let nn = topo.node_count();
    let mut dist = vec![f64::INFINITY; nn];
    let mut done = vec![false; nn];
    let mut heap: BinaryHeap<Reverse<Key>> = BinaryHeap::new();
    for n in 0..nn {
        if selected[n] && topo.neighbours(n).iter().any(|&k| !selected[k as usize]) {
            dist[n] = 0.0;
            heap.push(Reverse(Key(0.0, n as u32)));
        }
    }
    while let Some(Reverse(Key(d, n))) = heap.pop() {
        let n = n as usize;
        if done[n] {
            continue;
        }
        done[n] = true;
        let pn = topo.pos[n];
        for &k in topo.neighbours(n) {
            let k = k as usize;
            if !selected[k] || done[k] {
                continue;
            }
            let e = topo.pos[k] - pn;
            let len = ((e.x as f64).powi(2) + (e.y as f64).powi(2) + (e.z as f64).powi(2)).sqrt();
            let nd = d + len;
            if nd <= limit && nd < dist[k] {
                dist[k] = nd;
                heap.push(Reverse(Key(nd, k as u32)));
            }
        }
    }
    dist
}

/// A resolved selector: the per-vertex mask and the binding issues found.
pub(crate) struct Resolved {
    pub mask: Vec<f32>,
    pub issues: Vec<Diagnostic>,
}

impl Resolved {
    pub fn any(&self) -> bool {
        self.mask.iter().any(|&m| m > 0.0)
    }
}

pub(crate) fn resolve_selector(env: &SelectEnv, sel: &Selector, subject: &str) -> Resolved {
    let mesh = env.mesh;
    let nv = mesh.positions.len();
    let mut issues = Vec::new();
    let inc: Vec<AtomEval> = sel.include.iter().map(|a| compile_atom(env, a, subject, &mut issues)).collect();
    let exc: Vec<AtomEval> = sel.exclude.iter().map(|a| compile_atom(env, a, subject, &mut issues)).collect();
    let mut base = vec![0.0f32; nv];
    for (i, b) in base.iter_mut().enumerate() {
        let w = inc.iter().filter_map(|e| holds(e, mesh, i)).fold(0.0f32, f32::max);
        if w > 0.0 && !exc.iter().any(|e| holds(e, mesh, i).is_some()) {
            *b = w;
        }
    }
    let topo = env.topo;
    let mut node_sel = vec![false; topo.node_count()];
    for (i, &b) in base.iter().enumerate() {
        if b > 0.0 {
            node_sel[topo.node_of[i] as usize] = true;
        }
    }
    let feather = sel.feather;
    let mut mask = base;
    if feather > 0.0 {
        let limit = (feather * env.reference_length) as f64;
        let dist = boundary_distance(topo, &node_sel, limit);
        for (i, m) in mask.iter_mut().enumerate() {
            if *m > 0.0 {
                let g = dist[topo.node_of[i] as usize];
                if g.is_finite() {
                    *m *= smoothstep((g / limit).min(1.0) as f32);
                }
            }
        }
    }
    let resolved = Resolved { mask, issues };
    let mut issues = resolved.issues;
    if !node_sel.iter().any(|&s| s) {
        issues.push(
            Diagnostic::warning("deform.unbound", format!("the selector of `{subject}` selects no surface"))
                .subject(subject)
                .hint("the element does nothing; check its atoms against the creature"),
        );
    }
    Resolved { mask: resolved.mask, issues }
}

/// The per-vertex mask of a selector over a mesh (section 2.1). Without an articulation, `side`
/// atoms match nothing, `along` measures on the bones of the named bone's node and the reference
/// length is a quarter of the bind bounding diagonal.
pub fn selection_mask(mesh: &MeshData, rig: &RigData, art: Option<&Articulation>, sel: &Selector) -> Vec<f32> {
    let topo = Topology::new(&mesh.positions, &mesh.indices);
    let reference_length = art.map(|a| a.reference_length.max(1e-6)).unwrap_or_else(|| fallback_reference_length(mesh));
    let env = SelectEnv { mesh, rig, art, topo: &topo, reference_length };
    resolve_selector(&env, sel, "selector").mask
}
