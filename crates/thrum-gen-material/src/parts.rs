//! Semantic part of the mesh as a shading input.
//!
//! A mesh that carries a part channel (`MeshData::part_ids` / `vertex_part`) tells the surface
//! level which structure each vertex belongs to. This module turns that channel into what the
//! marking programs need:
//!
//! * [`PartClass`]: the id string parsed once into a region (`Skull`, `Cheek`, `Ribcage`, `Limb`,
//!   ...), a limb segment, a side and a frame key;
//! * [`PartStats`]: per part, where it lies in the body's own coordinates (centroid, spread, range
//!   along the spine, the tail and the head), so an element can be placed by fractions of a
//!   part's own extent instead of world heights;
//! * [`AxisFrame`]: per limb and per ear, a root-to-tip axis, so "the height of a sock" is a
//!   fraction of that limb's own arc;
//! * [`PartSampler`] / [`PartField`]: a soft membership of every surface point in the parts around
//!   it. Membership is blurred over the welded mesh graph and interpolated barycentrically, so it
//!   is continuous: parts decide *where an element applies*, never where its edge falls, and no
//!   part boundary shows as a colour step.

use crate::marking::Body;
use crate::vmath::*;
use std::collections::{BTreeMap, HashMap};
use thrum_gen_core::MeshData;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Region {
    Skull,
    Muzzle,
    Nose,
    Jaw,
    Mouth,
    Brow,
    Cheek,
    Eye,
    Ear,
    Horn,
    Neck,
    Pelvis,
    Waist,
    Ribcage,
    Trunk,
    Limb,
    Tail,
    Other,
}

/// Segment of a limb, by the part id's last segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LimbSeg {
    Girdle,
    Upper,
    Joint,
    Lower,
    Wrist,
    Paw,
    Whole,
}

/// What a part id means.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PartClass {
    pub region: Region,
    pub seg: LimbSeg,
    pub tail_tip: bool,
    /// Index into [`PartTable::frames`] for limbs and ears.
    pub frame: Option<u16>,
}

impl PartClass {
    pub(crate) fn is_trunk(&self) -> bool {
        matches!(self.region, Region::Pelvis | Region::Waist | Region::Ribcage | Region::Trunk)
    }
}

/// Parse a part id. Also returns the key that groups parts sharing an axis frame (the limb or ear
/// they belong to).
pub(crate) fn classify(id: &str) -> (PartClass, Option<String>) {
    let segs: Vec<&str> = id.split('/').collect();
    let word = |s: &str| s.split('.').next().unwrap_or(s).to_string();
    let mut c = PartClass { region: Region::Other, seg: LimbSeg::Whole, tail_tip: false, frame: None };
    let mut key = None;
    let second = segs.get(1).map(|s| word(s));
    match word(segs[0]).as_str() {
        "head" => {
            c.region = match second.as_deref() {
                None | Some("skull") | Some("forehead") | Some("stop") | Some("temple") | Some("throat") => Region::Skull,
                Some("muzzle") => Region::Muzzle,
                Some("nose") => Region::Nose,
                Some("jaw") | Some("chin") => Region::Jaw,
                Some("mouth") => Region::Mouth,
                Some("brow") => Region::Brow,
                Some("cheek") | Some("zygomatic") => Region::Cheek,
                Some("eye") => Region::Eye,
                Some("horn") => Region::Horn,
                Some("ear") => {
                    key = Some(format!("{}/{}", segs[0], segs[1]));
                    Region::Ear
                }
                _ => Region::Other,
            }
        }
        "body" => {
            c.region = match second.as_deref() {
                Some("neck") => Region::Neck,
                Some("trunk") | None => match segs.get(2).map(|s| word(s)).as_deref() {
                    Some("pelvis") => Region::Pelvis,
                    Some("waist") => Region::Waist,
                    Some("ribcage") => Region::Ribcage,
                    _ => Region::Trunk,
                },
                _ => Region::Other,
            }
        }
        "limb" => {
            c.region = Region::Limb;
            key = Some(segs[0].to_string());
            c.seg = match second.as_deref() {
                Some("shoulder") | Some("hip") => LimbSeg::Girdle,
                Some("upper") => LimbSeg::Upper,
                Some("elbow") | Some("knee") => LimbSeg::Joint,
                Some("lower") => LimbSeg::Lower,
                Some("wrist") | Some("ankle") | Some("hock") => LimbSeg::Wrist,
                Some("paw") => LimbSeg::Paw,
                _ => LimbSeg::Whole,
            };
        }
        "tail" => {
            c.region = Region::Tail;
            c.tail_tip = second.as_deref() == Some("tip");
        }
        _ => {}
    }
    (c, key)
}

/// Where a part lies, in the body's own coordinates.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PartStats {
    pub n: u32,
    pub centroid: V3,
    /// Root-mean-square distance of the part's vertices from the centroid, metres.
    pub rms: f32,
    /// Range of [`Body::spine_s`].
    pub s: (f32, f32),
    /// Range of [`Body::tail_u`].
    pub tail_u: (f32, f32),
    /// Range of [`Body::head_s`].
    pub head_s: (f32, f32),
}

/// Root-to-tip axis of a limb (sole to girdle) or an ear (root to tip).
#[derive(Clone, Copy, Debug)]
pub(crate) struct AxisFrame {
    pub a: V3,
    pub dir: V3,
    pub len: f32,
}

impl AxisFrame {
    /// Share of the axis at `p`: `0` at the start, `1` at the end.
    pub(crate) fn u(&self, p: V3) -> f32 {
        dot(sub3(p, self.a), self.dir) / self.len.max(1e-6)
    }
}

/// Everything derived from the part channel of one mesh.
#[derive(Clone, Debug)]
pub(crate) struct PartTable {
    pub classes: Vec<PartClass>,
    pub stats: Vec<PartStats>,
    pub frames: Vec<AxisFrame>,
    /// Range of `spine_s` over the trunk parts.
    pub trunk_span: Option<(f32, f32)>,
    /// Range of `tail_u` over the tail-tip parts.
    pub tail_tip_span: Option<(f32, f32)>,
    /// Range of `head_s` over the skull parts.
    pub skull_span: Option<(f32, f32)>,
    present: u32,
}

fn region_bit(r: Region) -> u32 {
    1 << (r as u32)
}

impl PartTable {
    pub(crate) fn has(&self, r: Region) -> bool {
        self.present & region_bit(r) != 0
    }
}

fn mean_of(mesh: &MeshData, ids: &[u32]) -> V3 {
    if ids.is_empty() {
        return [0.0; 3];
    }
    let mut s = [0.0f32; 3];
    for &i in ids {
        s = add3(s, mesh.positions[i as usize]);
    }
    scale3(s, 1.0 / ids.len() as f32)
}

/// The `k` vertices of `ids` with the smallest `key`, deterministically ordered.
fn lowest(ids: &[u32], k: usize, key: impl Fn(u32) -> f32) -> Vec<u32> {
    let mut v: Vec<(f32, u32)> = ids.iter().map(|&i| (key(i), i)).collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    v.into_iter().take(k.max(1)).map(|x| x.1).collect()
}

/// `true` when the mesh carries a usable part channel.
pub(crate) fn has_part_channel(mesh: &MeshData) -> bool {
    let n = mesh.positions.len();
    n > 0 && !mesh.part_ids.is_empty() && mesh.vertex_part.len() == n && mesh.vertex_part.iter().all(|&p| (p as usize) < mesh.part_ids.len() && p != u16::MAX)
}

impl PartTable {
    pub(crate) fn new(mesh: &MeshData, body: &Body) -> PartTable {
        let np = mesh.part_ids.len();
        let mut classes = Vec::with_capacity(np);
        let mut keys: Vec<Option<String>> = Vec::with_capacity(np);
        for id in &mesh.part_ids {
            let (c, k) = classify(id);
            classes.push(c);
            keys.push(k);
        }
        let mut by_part: Vec<Vec<u32>> = vec![Vec::new(); np];
        for (v, &p) in mesh.vertex_part.iter().enumerate() {
            by_part[p as usize].push(v as u32);
        }
        let mut stats = vec![PartStats::default(); np];
        let mut present = 0u32;
        for (i, ids) in by_part.iter().enumerate() {
            if ids.is_empty() {
                continue;
            }
            present |= region_bit(classes[i].region);
            let c = mean_of(mesh, ids);
            let mut st =
                PartStats { n: ids.len() as u32, centroid: c, rms: 0.0, s: (f32::MAX, f32::MIN), tail_u: (f32::MAX, f32::MIN), head_s: (f32::MAX, f32::MIN) };
            let mut r2 = 0.0f32;
            for &v in ids {
                let p = mesh.positions[v as usize];
                r2 += dot(sub3(p, c), sub3(p, c));
                let s = body.spine_s(p);
                st.s = (st.s.0.min(s), st.s.1.max(s));
                let t = body.tail_u(p).unwrap_or(0.0);
                st.tail_u = (st.tail_u.0.min(t), st.tail_u.1.max(t));
                let h = body.head_s(p);
                st.head_s = (st.head_s.0.min(h), st.head_s.1.max(h));
            }
            st.rms = (r2 / ids.len() as f32).sqrt();
            stats[i] = st;
        }

        // Frames per limb and per ear.
        let mut groups: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut girdle: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for (i, ids) in by_part.iter().enumerate() {
            if let Some(k) = &keys[i] {
                groups.entry(k.clone()).or_default().extend(ids.iter().copied());
                if classes[i].seg == LimbSeg::Girdle {
                    girdle.entry(k.clone()).or_default().extend(ids.iter().copied());
                }
            }
        }
        let mut frames: Vec<AxisFrame> = Vec::new();
        let mut frame_of: BTreeMap<String, u16> = BTreeMap::new();
        for (k, ids) in &groups {
            if ids.len() < 4 {
                continue;
            }
            let take = (ids.len() / 10).max(3);
            let frame = if k.starts_with("limb") {
                let bottom = mean_of(mesh, &lowest(ids, take, |i| mesh.positions[i as usize][1]));
                let top = match girdle.get(k) {
                    Some(g) if !g.is_empty() => mean_of(mesh, g),
                    _ => mean_of(mesh, &lowest(ids, take, |i| -mesh.positions[i as usize][1])),
                };
                (bottom, top)
            } else {
                let from = body.poll.unwrap_or_else(|| mean_of(mesh, ids));
                let root = mean_of(mesh, &lowest(ids, take, |i| dist(mesh.positions[i as usize], from)));
                let tip = mean_of(mesh, &lowest(ids, take, |i| -dist(mesh.positions[i as usize], root)));
                (root, tip)
            };
            let d = sub3(frame.1, frame.0);
            let len = length(d);
            if len < 1e-4 {
                continue;
            }
            frame_of.insert(k.clone(), frames.len() as u16);
            frames.push(AxisFrame { a: frame.0, dir: scale3(d, 1.0 / len), len });
        }
        for (i, k) in keys.iter().enumerate() {
            if let Some(f) = k.as_ref().and_then(|k| frame_of.get(k)) {
                classes[i].frame = Some(*f);
            }
        }

        let span = |f: &dyn Fn(&PartClass) -> bool, g: &dyn Fn(&PartStats) -> (f32, f32)| -> Option<(f32, f32)> {
            let mut out: Option<(f32, f32)> = None;
            for (c, st) in classes.iter().zip(&stats) {
                if st.n == 0 || !f(c) {
                    continue;
                }
                let r = g(st);
                out = Some(match out {
                    Some(o) => (o.0.min(r.0), o.1.max(r.1)),
                    None => r,
                });
            }
            out
        };
        let trunk_span = span(&|c| c.is_trunk(), &|s| s.s);
        let tail_tip_span = span(&|c| c.region == Region::Tail && c.tail_tip, &|s| s.tail_u);
        let skull_span = span(&|c| c.region == Region::Skull, &|s| s.head_s);
        PartTable { classes, stats, frames, trunk_span, tail_tip_span, skull_span, present }
    }
}

type Mem = [(u16, f32); 3];
const NONE: u16 = u16::MAX;
const BLUR_ROUNDS: usize = 4;

fn add_mem(acc: &mut Vec<(u16, f32)>, m: &Mem, w: f32) {
    for &(id, x) in m {
        if id == NONE || x <= 0.0 {
            continue;
        }
        match acc.iter_mut().find(|e| e.0 == id) {
            Some(e) => e.1 += w * x,
            None => acc.push((id, w * x)),
        }
    }
}

fn top3(mut acc: Vec<(u16, f32)>) -> Mem {
    acc.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut out = [(NONE, 0.0f32); 3];
    let total: f32 = acc.iter().take(3).map(|e| e.1).sum();
    if total > 0.0 {
        for (o, e) in out.iter_mut().zip(acc.iter().take(3)) {
            *o = (e.0, e.1 / total);
        }
    }
    out
}

/// Soft membership of the surface in the mesh's parts.
#[derive(Clone, Debug)]
pub(crate) struct PartSampler {
    pub table: PartTable,
    /// Welded vertex of every vertex (vertices at one position share one membership, so a UV seam
    /// never splits a part boundary).
    canon: Vec<u32>,
    mem: Vec<Mem>,
}

impl PartSampler {
    /// `None` when the mesh has no usable part channel.
    pub(crate) fn new(mesh: &MeshData, body: &Body) -> Option<PartSampler> {
        if !has_part_channel(mesh) {
            return None;
        }
        let table = PartTable::new(mesh, body);
        let (canon, first_of) = weld(&mesh.positions);
        let nc = first_of.len();
        let mut adj: Vec<Vec<u32>> = vec![Vec::new(); nc];
        for tri in mesh.indices.chunks_exact(3) {
            for k in 0..3 {
                let a = canon[tri[k] as usize];
                let b = canon[tri[(k + 1) % 3] as usize];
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
        let mut cur: Vec<Mem> = (0..nc)
            .map(|c| {
                let mut m = [(NONE, 0.0f32); 3];
                m[0] = (mesh.vertex_part[first_of[c] as usize], 1.0);
                m
            })
            .collect();
        for _ in 0..BLUR_ROUNDS {
            let next: Vec<Mem> = (0..nc)
                .map(|i| {
                    let mut acc = Vec::with_capacity(12);
                    add_mem(&mut acc, &cur[i], 0.5);
                    if !adj[i].is_empty() {
                        let k = 0.5 / adj[i].len() as f32;
                        for &j in &adj[i] {
                            add_mem(&mut acc, &cur[j as usize], k);
                        }
                    }
                    top3(acc)
                })
                .collect();
            cur = next;
        }
        Some(PartSampler { table, canon, mem: cur })
    }

    /// The membership at barycentric weights `w` of triangle vertices `idx`.
    pub(crate) fn field(&self, idx: [usize; 3], w: [f64; 3]) -> PartField<'_> {
        let _zh = thrum_gen_core::zone_hot!("part field");
        let mut f = PartField { table: &self.table, e: [(NONE, 0.0); 9], n: 0 };
        let mut total = 0.0f32;
        for k in 0..3 {
            let wk = w[k].max(0.0) as f32;
            for &(id, x) in &self.mem[self.canon[idx[k]] as usize] {
                if id == NONE || x <= 0.0 || wk <= 0.0 {
                    continue;
                }
                total += wk * x;
                match f.e[..f.n].iter_mut().find(|e| e.0 == id) {
                    Some(e) => e.1 += wk * x,
                    None => {
                        f.e[f.n] = (id, wk * x);
                        f.n += 1;
                    }
                }
            }
        }
        if total > 0.0 {
            for e in f.e[..f.n].iter_mut() {
                e.1 /= total;
            }
        }
        f
    }
}

/// Membership of one surface point in the parts around it; the weights sum to one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PartField<'a> {
    pub table: &'a PartTable,
    e: [(u16, f32); 9],
    n: usize,
}

impl<'a> PartField<'a> {
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&'a PartClass, &'a PartStats, f32)> + '_ {
        let t = self.table;
        self.e[..self.n].iter().map(move |&(id, w)| (&t.classes[id as usize], &t.stats[id as usize], w))
    }

    /// Total weight of the parts `f` accepts, `0..1`.
    pub(crate) fn weight(&self, f: impl Fn(&PartClass) -> bool) -> f32 {
        sat(self.iter().filter(|(c, _, _)| f(c)).map(|(_, _, w)| w).sum())
    }

    /// Weighted mean of a per-part value.
    pub(crate) fn blend(&self, f: impl Fn(&PartClass, &PartStats) -> f32) -> f32 {
        self.iter().map(|(c, s, w)| w * f(c, s)).sum()
    }

    /// `(share along its own axis, axis length)` of the heaviest part of `region` that has a frame.
    pub(crate) fn frame_u(&self, region: Region, p: V3) -> Option<(f32, f32)> {
        let mut best: Option<(f32, u16)> = None;
        for (c, _, w) in self.iter() {
            if c.region == region {
                if let Some(f) = c.frame {
                    if best.is_none_or(|b| w > b.0) {
                        best = Some((w, f));
                    }
                }
            }
        }
        best.map(|(_, f)| {
            let fr = &self.table.frames[f as usize];
            (fr.u(p), fr.len)
        })
    }
}

/// Weld vertices by position (10 micrometre grid): the welded id of every vertex, and the first
/// vertex of every welded id. Vertices that a UV seam splits share one welded id.
pub(crate) fn weld(positions: &[[f32; 3]]) -> (Vec<u32>, Vec<u32>) {
    let mut seen: HashMap<(i64, i64, i64), u32> = HashMap::with_capacity(positions.len());
    let mut canon = vec![0u32; positions.len()];
    let mut first_of: Vec<u32> = Vec::new();
    for (v, p) in positions.iter().enumerate() {
        let key = ((p[0] * 1e5).round() as i64, (p[1] * 1e5).round() as i64, (p[2] * 1e5).round() as i64);
        let next = first_of.len() as u32;
        let id = *seen.entry(key).or_insert_with(|| {
            first_of.push(v as u32);
            next
        });
        canon[v] = id;
    }
    (canon, first_of)
}
