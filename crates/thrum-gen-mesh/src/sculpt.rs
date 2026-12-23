//! Applying a head sculpt stack (`ontogen.sculpt/1`, docs/head-sculpt.md) to a face cage and to
//! its subdivided levels.
//!
//! Every operator reads the region's weights at the level it acts on (cage group weights pushed
//! through that level's stencils, plus landmark spheres), grows a falloff from the region's core
//! (geodesic over the level's edges, or straight-line), and moves only vertices whose weight is
//! above zero: a vertex outside an operator's reach keeps its position bit for bit.

use crate::cage::Frame;
use crate::subdiv::Stencil;
use glam::Vec3;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};
use thrum_gen_core::sculpt::{FalloffKind, SculptKind, SculptOp, SculptSide, SculptStack};

/// Everything a stack needs while it is applied to one head.
#[derive(Clone, Debug)]
pub(crate) struct SculptRun {
    pub stack: SculptStack,
    /// Metres per head width.
    pub hw: f32,
    pub frame: Frame,
    /// Cage groups, on cage vertex indices.
    pub groups: BTreeMap<String, Vec<(u32, f32)>>,
    /// Named landmarks (model space).
    pub landmarks: BTreeMap<String, Vec3>,
    /// Edits that addressed no operator, and other notes for the mesh diagnostics.
    pub notes: Vec<String>,
}

impl SculptRun {
    /// True when some enabled operator acts on one side only (the head is then not mirrored
    /// after the level it acts at).
    pub fn one_sided_from(&self) -> Option<u8> {
        self.stack.ops.iter().filter(|o| o.enabled && o.side != SculptSide::Both).map(|o| o.level).min()
    }
}

/// A level's mesh as the operators see it.
pub(crate) struct LevelMesh<'a> {
    pub faces: &'a [Vec<u32>],
    /// Each vertex of the level in terms of cage vertices; `None` at level 0 (the cage itself).
    pub stencils: Option<&'a [Stencil]>,
    /// Vertices an operator may move (the head; never the designed body).
    pub movable: &'a [bool],
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Vertex normals (area-weighted, from fan triangulation of each face).
pub(crate) fn vertex_normals(p: &[Vec3], faces: &[Vec<u32>]) -> Vec<Vec3> {
    let mut n = vec![Vec3::ZERO; p.len()];
    for f in faces {
        for i in 1..f.len().saturating_sub(1) {
            let (a, b, c) = (f[0] as usize, f[i] as usize, f[i + 1] as usize);
            let fn_ = (p[b] - p[a]).cross(p[c] - p[a]);
            for v in [a, b, c] {
                n[v] += fn_;
            }
        }
    }
    n.iter().map(|v| v.normalize_or_zero()).collect()
}

/// Sorted, deduplicated neighbour lists of a polygon mesh.
pub(crate) fn neighbours(n: usize, faces: &[Vec<u32>]) -> Vec<Vec<u32>> {
    let mut nb: Vec<Vec<u32>> = vec![Vec::new(); n];
    for f in faces {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            nb[a as usize].push(b);
            nb[b as usize].push(a);
        }
    }
    for l in nb.iter_mut() {
        l.sort_unstable();
        l.dedup();
    }
    nb
}

#[derive(PartialEq)]
struct Item(f32, u32);
impl Eq for Item {}
impl Ord for Item {
    fn cmp(&self, o: &Self) -> Ordering {
        // Min-heap on distance, ties by index: a fixed visiting order.
        o.0.total_cmp(&self.0).then_with(|| o.1.cmp(&self.1))
    }
}
impl PartialOrd for Item {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// Distance from the core set (and the core vertex it is measured from) for every vertex within
/// `reach`; `f32::INFINITY` beyond.
fn distances(p: &[Vec3], nb: &[Vec<u32>], core: &[u32], reach: f32, geodesic: bool) -> (Vec<f32>, Vec<u32>) {
    let n = p.len();
    let mut d = vec![f32::INFINITY; n];
    let mut src: Vec<u32> = (0..n as u32).collect();
    if core.is_empty() {
        return (d, src);
    }
    if geodesic {
        let mut heap = BinaryHeap::new();
        for &c in core {
            d[c as usize] = 0.0;
            src[c as usize] = c;
            heap.push(Item(0.0, c));
        }
        while let Some(Item(dv, v)) = heap.pop() {
            if dv > d[v as usize] {
                continue;
            }
            for &u in &nb[v as usize] {
                let du = dv + (p[u as usize] - p[v as usize]).length();
                if du <= reach && du < d[u as usize] {
                    d[u as usize] = du;
                    src[u as usize] = src[v as usize];
                    heap.push(Item(du, u));
                }
            }
        }
    } else {
        for v in 0..n {
            for &c in core {
                let dc = (p[v] - p[c as usize]).length();
                if dc <= reach && dc < d[v] {
                    d[v] = dc;
                    src[v] = c;
                }
            }
        }
    }
    (d, src)
}

/// The group names an operator's region means on `side`: `cheek` is `cheek`, `cheek.left` and
/// `cheek.right` (as far as the cage has them).
fn group_names(name: &str, side: SculptSide) -> Vec<String> {
    let mut out = vec![name.to_string()];
    if !(name.ends_with(".left") || name.ends_with(".right")) {
        match side {
            SculptSide::Both => out.extend([format!("{name}.left"), format!("{name}.right")]),
            SculptSide::Left => out.push(format!("{name}.left")),
            SculptSide::Right => out.push(format!("{name}.right")),
        }
    }
    out
}

/// Per-vertex region weight of `op` at a level.
fn region_weights(run: &SculptRun, op: &SculptOp, p: &[Vec3], mesh: &LevelMesh) -> Vec<f32> {
    let n = p.len();
    let mut w = vec![0.0f32; n];
    let ncage = mesh.stencils.map_or(n, |s| s.iter().flat_map(|x| x.iter().map(|y| y.0 as usize + 1)).max().unwrap_or(0));
    for g in &op.region.groups {
        for name in group_names(g, op.side) {
            let Some(list) = run.groups.get(&name) else { continue };
            match mesh.stencils {
                None => {
                    for &(v, gw) in list {
                        if let Some(x) = w.get_mut(v as usize) {
                            *x = x.max(gw);
                        }
                    }
                }
                Some(st) => {
                    let mut dense = vec![0.0f32; ncage];
                    for &(v, gw) in list {
                        if let Some(x) = dense.get_mut(v as usize) {
                            *x = x.max(gw);
                        }
                    }
                    for (k, s) in st.iter().enumerate().take(n) {
                        let v: f32 = s.iter().map(|&(c, sw)| sw * dense.get(c as usize).copied().unwrap_or(0.0)).sum();
                        w[k] = w[k].max(v.clamp(0.0, 1.0));
                    }
                }
            }
        }
    }
    let r = op.region.radius * run.hw;
    if r > 0.0 {
        for l in &op.region.landmarks {
            let Some(&c) = run.landmarks.get(l) else { continue };
            let mut centres = vec![c];
            if op.side == SculptSide::Both {
                let mut h = run.frame.to_head(c);
                if h.x.abs() > 1.0e-6 {
                    h.x = -h.x;
                    centres.push(run.frame.to_world(h));
                }
            }
            for (k, x) in w.iter_mut().enumerate() {
                for c in &centres {
                    let t = 1.0 - (p[k] - *c).length() / r;
                    if t > 0.0 {
                        *x = x.max(smooth(2.0 * t));
                    }
                }
            }
        }
    }
    // One side only: the other side and the midline stay out.
    let eps = 1.0e-4 * run.hw;
    for (k, x) in w.iter_mut().enumerate() {
        let hx = run.frame.to_head(p[k]).x;
        let keep = match op.side {
            SculptSide::Both => true,
            SculptSide::Left => hx > eps,
            SculptSide::Right => hx < -eps,
        };
        if !keep {
            *x = 0.0;
        }
    }
    w
}

/// Apply every enabled operator of `level`, in stack order. Returns the names of operators whose
/// region was empty on this head (for diagnostics).
pub(crate) fn apply_level(run: &SculptRun, level: u8, p: &mut [Vec3], mesh: &LevelMesh) -> Vec<String> {
    let mut empty = Vec::new();
    let ops: Vec<&SculptOp> = run.stack.ops.iter().filter(|o| o.enabled && o.level == level).collect();
    if ops.is_empty() {
        return empty;
    }
    let nb = neighbours(p.len(), mesh.faces);
    for op in ops {
        if !apply_op(run, op, p, mesh, &nb) {
            empty.push(op.name.clone());
        }
    }
    empty
}

/// Apply one operator. `false` when its region is empty here.
pub(crate) fn apply_op(run: &SculptRun, op: &SculptOp, p: &mut [Vec3], mesh: &LevelMesh, nb: &[Vec<u32>]) -> bool {
    let n = p.len();
    let wr = region_weights(run, op, p, mesh);
    let core: Vec<u32> = (0..n as u32).filter(|&v| wr[v as usize] >= 0.5).collect();
    if core.is_empty() && wr.iter().all(|&x| x <= 0.0) {
        return false;
    }
    let reach = op.falloff.radius * run.hw;
    let (dist, src) = match op.falloff.kind {
        FalloffKind::None => (vec![f32::INFINITY; n], (0..n as u32).collect()),
        k => distances(p, nb, &core, reach, k == FalloffKind::Geodesic),
    };
    // Weight and normalised distance from the core (0 on it, 1 at the edge of the falloff).
    let mut w = vec![0.0f32; n];
    let mut s = vec![1.0f32; n];
    for v in 0..n {
        if !mesh.movable.get(v).copied().unwrap_or(false) {
            continue;
        }
        let f = if dist[v].is_finite() && reach > 0.0 { smooth(1.0 - dist[v] / reach) } else { 0.0 };
        let f = if dist[v] == 0.0 { 1.0 } else { f };
        w[v] = wr[v].max(f);
        s[v] = if dist[v].is_finite() && reach > 0.0 { (dist[v] / reach).min(1.0) } else { 1.0 - wr[v] };
    }
    if w.iter().all(|&x| x <= 0.0) {
        return false;
    }
    let normals = vertex_normals(p, mesh.faces);
    let f = run.frame;
    let hw = run.hw;
    let before: Vec<Vec3> = p.to_vec();
    let side_sign = |q: Vec3| -> f32 {
        let x = f.to_head(q).x;
        if x < -1.0e-6 * hw {
            -1.0
        } else {
            1.0
        }
    };
    match &op.kind {
        SculptKind::Inflate { amount } => {
            for v in 0..n {
                if w[v] > 0.0 {
                    p[v] = before[v] + normals[v] * (amount * hw * w[v]);
                }
            }
        }
        SculptKind::Groove { depth } => {
            for v in 0..n {
                if w[v] > 0.0 {
                    p[v] = before[v] - normals[v] * (depth * hw * w[v]);
                }
            }
        }
        SculptKind::Crease { depth, sharpness } => {
            for v in 0..n {
                if w[v] <= 0.0 {
                    continue;
                }
                let mut q = before[v] - normals[v] * (depth * hw * w[v] * w[v] * w[v]);
                if wr[v] < 0.5 {
                    let c = before[src[v] as usize];
                    let t = c - before[v];
                    let t = t - normals[v] * normals[v].dot(t);
                    q += t * (sharpness.clamp(0.0, 1.0) * w[v] * (1.0 - w[v]) * 2.0);
                }
                p[v] = q;
            }
        }
        SculptKind::Pinch { amount } => {
            for v in 0..n {
                if w[v] <= 0.0 || wr[v] >= 0.5 {
                    continue;
                }
                let c = before[src[v] as usize];
                let t = c - before[v];
                let t = t - normals[v] * normals[v].dot(t);
                p[v] = before[v] + t * (amount.clamp(-1.0, 1.0) * w[v]);
            }
        }
        SculptKind::Roll { amount } => {
            for v in 0..n {
                if w[v] <= 0.0 {
                    continue;
                }
                let x = s[v];
                let g = (1.0 - x) * (1.0 - x) * (4.5 * x - 0.25) / 0.562;
                p[v] = before[v] + normals[v] * (amount * hw * g);
            }
        }
        SculptKind::Move { offset } => {
            for v in 0..n {
                if w[v] <= 0.0 {
                    continue;
                }
                let sx = if op.side == SculptSide::Both { side_sign(before[v]) } else { 1.0 };
                let d = f.x * (offset[0] * sx) + f.y * offset[1] + f.z * offset[2];
                p[v] = before[v] + d * (hw * w[v]);
            }
        }
        SculptKind::Flatten { amount, normal } => {
            // The plane from the left half and the midline (or the operator's own side).
            let mut c = Vec3::ZERO;
            let mut nsum = Vec3::ZERO;
            let mut ws = 0.0f32;
            for v in 0..n {
                if w[v] <= 0.0 {
                    continue;
                }
                let hx = f.to_head(before[v]).x;
                let use_it = match op.side {
                    SculptSide::Both | SculptSide::Left => hx >= -1.0e-6 * hw,
                    SculptSide::Right => hx <= 1.0e-6 * hw,
                };
                if use_it {
                    c += before[v] * w[v];
                    nsum += normals[v] * w[v];
                    ws += w[v];
                }
            }
            if ws <= 0.0 {
                return false;
            }
            let c = c / ws;
            let nrm = match normal {
                Some(h) => {
                    let sx = if op.side == SculptSide::Right { -1.0 } else { 1.0 };
                    (f.x * (h[0] * sx) + f.y * h[1] + f.z * h[2]).normalize_or_zero()
                }
                None => nsum.normalize_or_zero(),
            };
            if nrm == Vec3::ZERO {
                return false;
            }
            let ch = f.to_head(c);
            let nh = f.to_head(f.o + nrm);
            for v in 0..n {
                if w[v] <= 0.0 {
                    continue;
                }
                // The right side flattens towards the mirror image of the plane.
                let (cc, nn) = if op.side == SculptSide::Both && side_sign(before[v]) < 0.0 {
                    (f.to_world(Vec3::new(-ch.x, ch.y, ch.z)), (f.to_world(Vec3::new(-nh.x, nh.y, nh.z)) - f.o).normalize_or_zero())
                } else {
                    (c, nrm)
                };
                let d = (before[v] - cc).dot(nn);
                p[v] = before[v] - nn * (d * amount.clamp(0.0, 1.0) * w[v]);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use thrum_gen_core::sculpt::{Falloff, SculptRegion};

    /// A gently domed 21 x 21 grid in the head frame's x-y plane (z up), with a group on the
    /// centre vertex and one on a row.
    fn grid() -> (Vec<Vec3>, Vec<Vec<u32>>, BTreeMap<String, Vec<(u32, f32)>>) {
        let n = 21usize;
        let mut p = Vec::new();
        for i in 0..n {
            for j in 0..n {
                let (x, y) = (j as f32 * 0.01 - 0.1, i as f32 * 0.01 - 0.1);
                p.push(Vec3::new(x, y, 0.2 - 2.0 * (x * x + y * y)));
            }
        }
        let mut f = Vec::new();
        for i in 0..n - 1 {
            for j in 0..n - 1 {
                let v = (i * n + j) as u32;
                f.push(vec![v, v + 1, v + n as u32 + 1, v + n as u32]);
            }
        }
        let mut g = BTreeMap::new();
        g.insert("spot".to_string(), vec![((10 * n + 10) as u32, 1.0)]);
        g.insert("line".to_string(), (0..n).map(|j| ((10 * n + j) as u32, 1.0)).collect());
        (p, f, g)
    }

    fn run(groups: BTreeMap<String, Vec<(u32, f32)>>, op: SculptOp) -> SculptRun {
        let frame = Frame { o: Vec3::ZERO, x: Vec3::X, y: Vec3::Y, z: Vec3::Z };
        SculptRun { stack: SculptStack::new("test", vec![op]), hw: 1.0, frame, groups, landmarks: BTreeMap::new(), notes: Vec::new() }
    }

    fn op(kind: SculptKind, group: &str, radius: f32, falloff: FalloffKind) -> SculptOp {
        SculptOp {
            name: "t".into(),
            level: 0,
            kind,
            region: SculptRegion { groups: vec![group.into()], ..Default::default() },
            falloff: Falloff { kind: falloff, radius },
            side: SculptSide::Both,
            enabled: true,
        }
    }

    #[test]
    fn operators_leave_everything_beyond_their_falloff_bit_identical() {
        let kinds = [
            SculptKind::Inflate { amount: 0.01 },
            SculptKind::Groove { depth: 0.01 },
            SculptKind::Crease { depth: 0.01, sharpness: 0.5 },
            SculptKind::Pinch { amount: 0.5 },
            SculptKind::Roll { amount: 0.01 },
            SculptKind::Move { offset: [0.0, 0.01, 0.0] },
            SculptKind::Flatten { amount: 0.8, normal: None },
        ];
        for falloff in [FalloffKind::Geodesic, FalloffKind::Smooth] {
            for kind in kinds.clone() {
                for group in ["spot", "line"] {
                    let (p0, faces, groups) = grid();
                    let movable = vec![true; p0.len()];
                    let mesh = LevelMesh { faces: &faces, stencils: None, movable: &movable };
                    let r = run(groups.clone(), op(kind.clone(), group, 0.035, falloff));
                    let mut p = p0.clone();
                    let empty = apply_level(&r, 0, &mut p, &mesh);
                    assert!(empty.is_empty());
                    let core: Vec<Vec3> = groups[group].iter().map(|&(v, _)| p0[v as usize]).collect();
                    let mut moved = 0;
                    for (a, b) in p0.iter().zip(p.iter()) {
                        let d = core.iter().map(|c| (*a - *c).length()).fold(f32::INFINITY, f32::min);
                        // Geodesic distance is never shorter than the straight line.
                        if d > 0.035 + 1.0e-6 {
                            assert_eq!(a.to_array(), b.to_array(), "{kind:?} {falloff:?} {group}: a vertex beyond the falloff moved");
                        }
                        if a != b {
                            moved += 1;
                        }
                    }
                    assert!(moved > 0, "{kind:?} {falloff:?} {group}: nothing moved");
                }
            }
        }
    }

    #[test]
    fn immovable_vertices_never_move() {
        let (p0, faces, groups) = grid();
        let mut movable = vec![true; p0.len()];
        for m in movable.iter_mut().step_by(2) {
            *m = false;
        }
        let mesh = LevelMesh { faces: &faces, stencils: None, movable: &movable };
        let r = run(groups, op(SculptKind::Inflate { amount: 0.02 }, "spot", 0.05, FalloffKind::Geodesic));
        let mut p = p0.clone();
        apply_level(&r, 0, &mut p, &mesh);
        for (v, m) in movable.iter().enumerate() {
            if !m {
                assert_eq!(p0[v], p[v]);
            }
        }
    }

    #[test]
    fn a_disabled_operator_and_another_level_do_nothing() {
        let (p0, faces, groups) = grid();
        let movable = vec![true; p0.len()];
        let mesh = LevelMesh { faces: &faces, stencils: None, movable: &movable };
        let mut o = op(SculptKind::Inflate { amount: 0.02 }, "spot", 0.05, FalloffKind::Geodesic);
        o.enabled = false;
        let mut p = p0.clone();
        apply_level(&run(groups.clone(), o), 0, &mut p, &mesh);
        assert_eq!(p, p0);
        let mut o = op(SculptKind::Inflate { amount: 0.02 }, "spot", 0.05, FalloffKind::Geodesic);
        o.level = 2;
        apply_level(&run(groups, o), 0, &mut p, &mesh);
        assert_eq!(p, p0);
    }
}
