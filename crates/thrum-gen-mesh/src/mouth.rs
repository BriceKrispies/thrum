//! The open mouth (docs/head-sculpt.md, "The open mouth"): a rest gape, the mouth's interior as a
//! cavity, a tongue and rows of teeth, all set by face vocabulary values (`mouth.gape`,
//! `mouth.interior.height`, `tongue.*`, `teeth.upper.*`, `teeth.lower.*`).
//!
//! The closed mouth stays the construction. A head design builds its mouth closed and hands this
//! module a small interface, [`MouthRig`]: columns across the lips from the front midline to the
//! corners, each naming its upper and lower lip edge, the palate and floor rows just behind them
//! and the throat row at the back (vertex indices of the cage, which are also the indices of
//! their vertex points in the subdivided mesh), the corners, and the jaw hinge with its axis (the
//! head frame's lateral axis). Nothing here reads a head design's own ring or loop indices.
//!
//! 1. [`shape_cavity`] re-places the palate, throat and floor rows of the closed cage so the
//!    pocket behind the lips becomes a cavity with room for a tongue and teeth.
//! 2. [`pose_head`] computes the jaw's weights on the closed, subdivided head (the same weights
//!    the `jaw_open` blend shape uses) and turns the lower jaw open by the rest gape about the
//!    hinge. The head's bind (rest) mesh is that pose; the closed mesh is kept.
//! 3. [`build_parts`] builds the tongue and the teeth in the closed mouth (by casting rays at the
//!    closed cavity) and poses them with the jaw the same way.
//! 4. The face blend shapes then run from the rest pose: `jaw_open` turns the jaw a further
//!    [`JAW_OPEN`] radians, and when the rest gape is open `jaw_close` returns every vertex to the
//!    closed construction (the closed mesh minus the rest mesh, so weight 1 reproduces it).
//!    [`extend_morphs`] adds the parts' rows to both.
//!
//! A creature that sets none of the values gets no rig: its mesh is built exactly as before.

use crate::cage::{Cage, Frame};
use crate::parts::{self, Builder, BuiltPart};
use crate::subdiv::Stencil;
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, MeshData, MeshQuality, Part, PartKind, Tissue};
use thrum_gen_design::face::{art_or_default, art_value};

/// Radians the `jaw_open` blend shape turns the lower jaw past its rest pose.
pub(crate) const JAW_OPEN: f32 = 0.35;
/// Smallest distance (face units) the cavity keeps from the head's outer surface.
const CAVITY_MARGIN: f32 = 0.12;
/// Setback of the palate's and the floor's front behind the lip edges (face units): the lips'
/// thickness at the slit.
const LIP_THICKNESS: f32 = 0.3;
/// Share of the free height across the closed cavity a tooth may reach.
const TOOTH_REACH: f32 = 0.82;
/// How much a point's depth below a mouth corner counts in its distance from the corner when the
/// jaw's turn is eased in near the corners.
const JAW_EASE_DEPTH: f32 = 3.0;

/// One row of teeth as the face sets it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowSpec {
    pub count: usize,
    /// Length of the largest tooth (head widths).
    pub length: f32,
    /// Base width over length.
    pub width: f32,
    /// Pitch along the jaw line (head widths; 0 spreads the row from `start` to `end`).
    pub spacing: f32,
    /// Curve back toward the throat over the length (radians).
    pub curve: f32,
    pub taper: f32,
    /// Last tooth over first.
    pub profile: f32,
    pub start: f32,
    pub end: f32,
    /// 0 rooted inside the lips and no longer than the closed cavity allows .. 1 rooted at the lip
    /// margin at full length, standing outside the opposite jaw when closed.
    pub outside: f32,
}

impl RowSpec {
    fn from_art(art: &BTreeMap<String, f32>, key: &str) -> Option<RowSpec> {
        let count = art_value(art, key, "count")?.round().max(0.0) as usize;
        if count == 0 {
            return None;
        }
        let d = |n: &str| art_or_default(art, key, n);
        Some(RowSpec {
            count,
            length: d("length"),
            width: d("width"),
            spacing: d("spacing"),
            curve: d("curve").to_radians(),
            taper: d("taper"),
            profile: d("profile"),
            start: d("start").min(d("end")),
            end: d("end").max(d("start")),
            outside: d("outside").clamp(0.0, 1.0),
        })
    }

    /// Largest base radius (head widths).
    fn radius(&self) -> f32 {
        0.5 * self.width * self.length
    }

    /// How far the tip of the largest tooth leans off its axis by its curve (head widths).
    fn lean(&self) -> f32 {
        0.5 * self.curve.abs() * self.length
    }
}

/// The tongue as the face sets it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TongueSpec {
    pub length: f32,
    pub width: f32,
    pub thickness: f32,
    pub tip_round: f32,
    pub groove: f32,
    /// Radians the front half is lifted off the floor.
    pub lift: f32,
    pub loll: f32,
}

/// Everything the face sets about the open mouth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MouthSpec {
    /// Rest gape (radians).
    pub gape: f32,
    /// Share of the room above and below the lip line the cavity takes.
    pub height: f32,
    /// Cavity depth: share of the way from the lips to the jaw hinge's plane.
    pub depth: f32,
    pub tongue: Option<TongueSpec>,
    pub upper: Option<RowSpec>,
    pub lower: Option<RowSpec>,
}

impl MouthSpec {
    /// The open mouth the art map's face values set; `None` when they set none of it (the mouth is
    /// then the closed pocket as before).
    pub fn from_art(art: &BTreeMap<String, f32>) -> Option<MouthSpec> {
        let gape = art_value(art, "mouth", "gape").unwrap_or(0.0).max(0.0).to_radians();
        let tongue = art_value(art, "tongue", "length").filter(|l| *l > 0.0).map(|length| {
            let d = |n: &str| art_or_default(art, "tongue", n);
            TongueSpec {
                length,
                width: d("width"),
                thickness: d("thickness"),
                tip_round: d("tip_round"),
                groove: d("groove"),
                lift: d("lift").to_radians(),
                loll: d("loll"),
            }
        });
        let (upper, lower) = (RowSpec::from_art(art, "teeth.upper"), RowSpec::from_art(art, "teeth.lower"));
        if gape <= 0.0 && tongue.is_none() && upper.is_none() && lower.is_none() {
            return None;
        }
        let depth = art_value(art, "mouth.interior", "depth").map_or(0.75, |d| (0.4 + d).min(0.95));
        Some(MouthSpec { gape, height: art_or_default(art, "mouth.interior", "height"), depth, tongue, upper, lower })
    }

    /// How far behind the upper row the lower row stands (head widths), so the two rows pass each
    /// other when the mouth closes instead of meeting tip to tip.
    fn lower_inset(&self) -> f32 {
        match (self.upper, self.lower) {
            (Some(u), Some(l)) => 1.3 * (u.radius() + l.radius()) + u.lean() + l.lean(),
            _ => 0.0,
        }
    }
}

/// One column across the closed mouth: cage vertex indices (also the indices of their vertex
/// points in the subdivided mesh).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Column {
    /// Signed place across the mouth: 0 the front midline, positive to the left, the largest
    /// magnitude next to the corner.
    pub m: i8,
    pub upper: u32,
    pub palate: u32,
    pub throat: u32,
    pub floor: u32,
    pub lower: u32,
}

/// The interface a head design gives the open mouth: its columns and corners on the closed
/// cage, and the face's sizes. The hinge and the head frame are the cage's own.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MouthRig {
    pub spec: MouthSpec,
    /// Every column, both sides and the midline.
    pub columns: Vec<Column>,
    /// The left and right mouth corners.
    pub corners: [u32; 2],
    /// Head width and face unit (metres).
    pub hw: f32,
    pub fu: f32,
    /// Per cage vertex, how much of it belongs to the lower jaw (0 stays with the head, 1 turns
    /// with the jaw).
    pub jaw_member: Vec<f32>,
    /// The jaw's hinge (model space); it turns about the head frame's lateral axis.
    pub hinge: Vec3,
}

impl MouthRig {
    /// The columns of the left half and the midline, front to corner.
    fn left(&self) -> Vec<Column> {
        let mut c: Vec<Column> = self.columns.iter().copied().filter(|c| c.m >= 0).collect();
        c.sort_by_key(|c| c.m);
        c
    }
}

/// Rotate `v` about the unit `axis` by `angle` (right hand): the jaw's turn, as the face blend
/// shapes turn it.
pub(crate) fn rotate(v: Vec3, axis: Vec3, angle: f32) -> Vec3 {
    let (s, c) = angle.sin_cos();
    v * c + axis.cross(v) * s + axis * (axis.dot(v) * (1.0 - c))
}

/// A head-frame direction in model space.
fn dirw(f: Frame, d: Vec3) -> Vec3 {
    f.x * d.x + f.y * d.y + f.z * d.z
}

/// How far along `dir` from `from` (up to `limit`) the inside `ok` reaches: past the stretch
/// near `from` that is not yet inside (the skin's own margin), to where it is left again.
fn room(ok: &dyn Fn(Vec3) -> bool, from: Vec3, dir: Vec3, limit: f32) -> f32 {
    const STEPS: usize = 96;
    let mut entered = false;
    let mut last = 0.0;
    for k in 0..=STEPS {
        let t = limit * k as f32 / STEPS as f32;
        match (entered, ok(from + dir * t)) {
            (false, true) => {
                entered = true;
                last = t;
            }
            (true, true) => last = t,
            (true, false) => return last,
            _ => {}
        }
    }
    last
}

// ------------------------------------------------------------------ 1. the cavity

/// Re-place the closed cage's palate, throat and floor rows as a cavity: behind each lip edge
/// (after the lips' own thickness) the palate rises into the upper jaw and the floor drops into
/// the lower one, each by the face's share of the room there; the throat row lies back toward the
/// jaw hinge's plane. Every point keeps `CAVITY_MARGIN` face units inside the head's form
/// (`sdf`, head frame). `pos` is in model space; the right half is the mirror of the left.
pub(crate) fn shape_cavity(rig: &MouthRig, frame: Frame, pos: &mut [Vec3], sdf: &dyn Fn(Vec3) -> f32) {
    let s = rig.spec;
    let fu = rig.fu;
    let margin = CAVITY_MARGIN * fu;
    let ok = |p: Vec3| sdf(p) < -margin;
    let h = |v: u32| frame.to_head(pos[v as usize]);
    let hinge_h = frame.to_head(rig.hinge);
    let inset = s.lower_inset() * rig.hw;
    let left = rig.left();
    let mouth_w = 2.0 * frame.to_head(pos[rig.corners[0] as usize]).x.abs();
    let last = left.iter().map(|c| c.m).max().unwrap_or(0).max(1) as f32 + 1.0;
    let mut placed: Vec<(i8, Vec3, Vec3, Vec3)> = Vec::new();
    for c in &left {
        let (u, l, t_old) = (h(c.upper), h(c.lower), h(c.throat));
        let mid = 0.5 * (u + l);
        let mut inward = (t_old - mid).try_normalize().unwrap_or(Vec3::NEG_Y);
        if c.m == 0 {
            inward.x = 0.0;
            inward = inward.try_normalize().unwrap_or(Vec3::NEG_Y);
        }
        let up = (Vec3::Z - inward * inward.z).try_normalize().unwrap_or(Vec3::Z);
        let taper = 1.0 - (c.m as f32 / last).powi(2);
        // Back toward the hinge's plane (square to the head's forward axis).
        let to_hinge = if inward.y < -1.0e-3 { (mid.y - hinge_h.y) / -inward.y } else { 0.0 };
        // No deeper than the mouth is wide (a cavity reaching back to the hinge on a short wide
        // mouth ran its side columns across the midline).
        let mut depth = (s.depth * to_hinge).min(mouth_w).max(LIP_THICKNESS * fu * 2.0);
        depth = depth.min(0.9 * room(&ok, mid + inward * (LIP_THICKNESS * fu), inward, 2.0 * depth) + LIP_THICKNESS * fu);
        let lip = (LIP_THICKNESS * fu).min(0.45 * depth);
        let qu = u + inward * lip;
        let hu = s.height * room(&ok, qu, up, depth.max(4.0 * fu)) * taper.sqrt();
        let ql = l + inward * (lip + inset * taper);
        let hl = s.height * room(&ok, ql, -up, depth.max(4.0 * fu)) * taper.sqrt();
        // The profile across the closed mouth: the upper gum (palate's front) a little above the
        // slit when it carries teeth, so they hang below the upper lip; the floor behind the lower
        // lip deep enough for the upper teeth to close into it, and no deeper than lets the lower
        // teeth stand above the lower lip; the throat high over the lower teeth.
        let (lu, ll) = (s.upper.map(|r| r.length * rig.hw * taper), s.lower.map(|r| r.length * rig.hw * taper));
        let rise = lu.map_or(0.5 * hu, |l| (0.45 * l).clamp((0.1 * fu).min(hu), hu.max(1.0e-6)));
        // (Teeth standing outside the lower jaw do not close into the floor.)
        let out_u = s.upper.map_or(0.0, |r| r.outside);
        let need = lu.map_or(0.0, |l| (1.2 * l / TOOTH_REACH - rise) * (1.0 - out_u));
        let drop = match ll {
            Some(l) => hl.min((0.55 * l).max(need)),
            None => hl,
        };
        let throat_rise = if ll.is_some() { 0.7 * hu } else { 0.15 * (rise - drop) };
        // The throat row keeps its order across the mouth: it narrows toward the midline but never
        // crosses it.
        let mut throat = mid + inward * depth + up * throat_rise;
        throat.x = throat.x.clamp(0.0, mid.x.max(0.0)).max(0.5 * mid.x);
        placed.push((c.m, qu + up * rise, throat, ql - up * drop));
    }
    for c in &rig.columns {
        let Some(&(_, p0, p1, p2)) = placed.iter().find(|x| x.0 == c.m.abs()) else { continue };
        let sx = if c.m < 0 { -1.0 } else { 1.0 };
        let put = |p: Vec3| {
            let mut q = Vec3::new(p.x * sx, p.y, p.z);
            if c.m == 0 {
                q.x = 0.0;
            }
            frame.to_world(q)
        };
        pos[c.palate as usize] = put(p0);
        pos[c.throat as usize] = put(p1);
        pos[c.floor as usize] = put(p2);
    }
}

// ------------------------------------------------------------------ 2. the jaw's pose

/// The head's jaw pose: per subdivided vertex its share of the jaw's turn, the closed mesh and
/// the rest gape.
#[derive(Clone, Debug)]
pub(crate) struct JawPose {
    pub weights: Vec<f32>,
    pub closed: Vec<Vec3>,
    pub gape: f32,
    pub hinge: Vec3,
    pub axis: Vec3,
}

impl JawPose {
    /// Vertex `k` with the jaw turned `angle` radians from closed.
    pub fn at(&self, k: usize, angle: f32) -> Vec3 {
        let p = self.closed[k];
        match self.weights.get(k).copied() {
            Some(w) if w > 0.0 => self.hinge + rotate(p - self.hinge, self.axis, angle * w),
            _ => p,
        }
    }
}

/// Quads split along the shorter diagonal, as the mesh assembly splits them.
pub(crate) fn split_quads(p: &[Vec3], faces: &[Vec<u32>]) -> Vec<[u32; 3]> {
    let mut tris = Vec::with_capacity(faces.len() * 2);
    for f in faces {
        if f.len() != 4 {
            for i in 1..f.len().saturating_sub(1) {
                tris.push([f[0], f[i], f[i + 1]]);
            }
            continue;
        }
        let q = |k: usize| p[f[k] as usize];
        if (q(0) - q(2)).length_squared() <= (q(1) - q(3)).length_squared() {
            tris.push([f[0], f[1], f[2]]);
            tris.push([f[0], f[2], f[3]]);
        } else {
            tris.push([f[0], f[1], f[3]]);
            tris.push([f[1], f[2], f[3]]);
        }
    }
    tris
}

/// The lower jaw's share of its turn per subdivided vertex: the head design's jaw membership
/// pushed through the subdivision stencils, eased in from each mouth corner along the lower lip
/// (0 at the corner, 1 from 40% of the way to the front), then smoothed over the mesh. Every pose
/// (the rest gape, `jaw_open`, `jaw_close`) uses these weights.
fn jaw_weights(cage: &Cage, rig: &MouthRig, stencils: &[Stencil], head: &[Vec3], tris: &[[u32; 3]]) -> Option<Vec<f32>> {
    let corner = cage.positions[rig.corners[0] as usize];
    let mut line: Vec<Vec3> = vec![corner];
    let mut lower: Vec<Column> = rig.left();
    lower.reverse();
    for c in &lower {
        line.push(cage.positions[c.lower as usize]);
    }
    let mut arc = vec![0.0f32; line.len()];
    for k in 1..line.len() {
        arc[k] = arc[k - 1] + (line[k] - line[k - 1]).length();
    }
    let total = *arc.last()?;
    if !(total > 0.0) {
        return None;
    }
    let ease = |x: f32| {
        let x = x.clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    let n = head.len().min(stencils.len());
    let member: Vec<f32> = (0..n).map(|k| stencils[k].iter().map(|&(v, w)| rig.jaw_member.get(v as usize).copied().unwrap_or(0.0) * w).sum::<f32>()).collect();
    // Eased in near each corner only (by distance to the nearer corner), so the jaw's underside
    // back to the throat turns with it whole.
    let corners_w = [cage.positions[rig.corners[0] as usize], cage.positions[rig.corners[1] as usize]];
    // (Depth below the lip line counts `JAW_EASE_DEPTH` times: the jaw's underside under a corner set
    // far back on a long jaw turns with the jaw, not with the cheek.)
    let down = cage.frame.z;
    let near = |p: Vec3| {
        corners_w
            .iter()
            .map(|c| {
                let d = p - *c;
                let below = (-d.dot(down)).max(0.0);
                d.length() + (JAW_EASE_DEPTH - 1.0) * below
            })
            .fold(f32::INFINITY, f32::min)
            / total
    };
    let mut w: Vec<f32> = (0..n).map(|k| if member[k] > 0.0 { member[k].min(1.0) * ease(near(head[k]) / 0.4) } else { 0.0 }).collect();
    // Smooth over the jaw's own vertices (the corners and the head around stay where they are).
    let mut nbrs: Vec<Vec<u32>> = vec![Vec::new(); n];
    for t in tris {
        for e in 0..3 {
            let (a, b) = (t[e] as usize, t[(e + 1) % 3] as usize);
            if a < n && b < n && (member[a] > 0.0 || member[b] > 0.0) {
                nbrs[a].push(b as u32);
            }
        }
    }
    for list in nbrs.iter_mut() {
        list.sort_unstable();
        list.dedup();
    }
    let corners = [rig.corners[0] as usize, rig.corners[1] as usize];
    for _ in 0..6 {
        let prev = w.clone();
        for k in 0..n {
            if member[k] <= 0.0 || nbrs[k].is_empty() || corners.contains(&k) {
                continue;
            }
            let avg = nbrs[k].iter().map(|&u| prev[u as usize]).sum::<f32>() / nbrs[k].len() as f32;
            w[k] = 0.5 * prev[k] + 0.5 * avg;
        }
    }
    Some(w)
}

/// The jaw's weights on the closed subdivided head `p` and the rest pose: `p` becomes the head
/// with its lower jaw turned open by the rest gape. `None` (and `p` untouched) without a mouth rig.
pub(crate) fn pose_head(cage: &Cage, stencils: &[Stencil], faces: &[Vec<u32>], p: &mut [Vec3]) -> Option<JawPose> {
    let rig = cage.mouth.as_ref()?;
    let tris = split_quads(p, faces);
    let weights = jaw_weights(cage, rig, stencils, p, &tris)?;
    let pose = JawPose { weights, closed: p.to_vec(), gape: rig.spec.gape, hinge: rig.hinge, axis: cage.frame.x };
    if pose.gape > 0.0 {
        for k in 0..p.len().min(pose.weights.len()) {
            p[k] = pose.at(k, pose.gape);
        }
    }
    Some(pose)
}

// ------------------------------------------------------------------ 3. tongue and teeth

/// A mouth part's own jaw pose: per vertex its share of the jaw's turn, its closed position and
/// normal, and how far it slides out (loll) at the full rest gape.
#[derive(Clone, Debug)]
pub(crate) struct PartJaw {
    pub weights: Vec<f32>,
    pub closed: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub loll: Vec<Vec3>,
    pub gape: f32,
    pub hinge: Vec3,
    pub axis: Vec3,
}

impl PartJaw {
    fn at(&self, k: usize, angle: f32) -> (Vec3, Vec3) {
        let w = self.weights[k];
        let slide = if self.gape > 0.0 { (angle / self.gape).clamp(0.0, 1.0) } else { 0.0 };
        let p = self.closed[k] + self.loll[k] * slide;
        let a = angle * w;
        (self.hinge + rotate(p - self.hinge, self.axis, a), rotate(self.normals[k], self.axis, a))
    }
}

/// Ray casts against the closed head's triangles near the mouth.
struct Caster {
    tris: Vec<([u32; 3], [Vec3; 3])>,
}

impl Caster {
    /// Nearest hit along `o + d t`, `t > 0`: distance, triangle, barycentric weights.
    fn hit(&self, o: Vec3, d: Vec3) -> Option<(f32, usize, [f32; 3])> {
        let mut best: Option<(f32, usize, [f32; 3])> = None;
        for (i, (_, t)) in self.tris.iter().enumerate() {
            let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
            let pv = d.cross(e2);
            let det = e1.dot(pv);
            if det.abs() < 1.0e-14 {
                continue;
            }
            let inv = 1.0 / det;
            let tv = o - t[0];
            let u = tv.dot(pv) * inv;
            if !(0.0..=1.0).contains(&u) {
                continue;
            }
            let qv = tv.cross(e1);
            let v = d.dot(qv) * inv;
            if v < 0.0 || u + v > 1.0 {
                continue;
            }
            let dist = e2.dot(qv) * inv;
            if dist > 1.0e-7 && best.is_none_or(|b| dist < b.0) {
                best = Some((dist, i, [1.0 - u - v, u, v]));
            }
        }
        best
    }

    fn weight(&self, w: &[f32], tri: usize, bary: [f32; 3]) -> f32 {
        let (ix, _) = &self.tris[tri];
        (0..3).map(|k| w.get(ix[k] as usize).copied().unwrap_or(0.0) * bary[k]).sum()
    }
}

/// A smooth curve through `pts` (Catmull-Rom, ends repeated) sampled at arc fraction `s`.
fn along(pts: &[Vec3], s: f32) -> Vec3 {
    if pts.len() < 2 {
        return pts.first().copied().unwrap_or(Vec3::ZERO);
    }
    let mut arc = vec![0.0f32];
    for k in 1..pts.len() {
        arc.push(arc[k - 1] + (pts[k] - pts[k - 1]).length());
    }
    let total = arc[arc.len() - 1].max(1.0e-9);
    let t = (s.clamp(0.0, 1.0) * total).min(total);
    let mut i = 0;
    while i + 2 < pts.len() && arc[i + 1] < t {
        i += 1;
    }
    let seg = (arc[i + 1] - arc[i]).max(1.0e-9);
    let u = ((t - arc[i]) / seg).clamp(0.0, 1.0);
    let p0 = if i == 0 { pts[0] * 2.0 - pts[1] } else { pts[i - 1] };
    let (p1, p2) = (pts[i], pts[i + 1]);
    let p3 = if i + 2 < pts.len() { pts[i + 2] } else { p2 * 2.0 - p1 };
    let (u2, u3) = (u * u, u * u * u);
    (p1 * 2.0 + (p2 - p0) * u + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * u2 + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * u3) * 0.5
}

/// One built mouth part before posing.
struct Raw {
    name: String,
    id: String,
    node: usize,
    builder: Builder,
    center: Vec3,
    tissue: Tissue,
    flow: (Vec3, Vec3),
    /// Weight of the jaw's turn: per lattice point (`builder.pts`).
    weights: Vec<f32>,
    /// Loll at the full rest gape, per lattice point.
    loll: Vec<Vec3>,
}

/// The tongue and the teeth of a head with a mouth rig, posed at the rest gape, each with its
/// jaw pose for the blend shapes. `p_closed` is the closed subdivided mesh (`sub.jaw.closed`),
/// `head` the subdivided vertices that belong to the head.
pub(crate) fn build_parts(
    graph: &AnatomyGraph,
    cage: &Cage,
    pose: &JawPose,
    faces: &[Vec<u32>],
    head: &dyn Fn(usize) -> bool,
    nodes: (usize, Option<usize>),
    quality: MeshQuality,
) -> Vec<BuiltPart> {
    let Some(rig) = cage.mouth.as_ref() else { return Vec::new() };
    let s = rig.spec;
    if s.tongue.is_none() && s.upper.is_none() && s.lower.is_none() {
        return Vec::new();
    }
    let f = cage.frame;
    let p = &pose.closed;
    let hp = |k: u32| f.to_head(p[k as usize]);
    let left = rig.left();
    let (hw, fu) = (rig.hw, rig.fu);
    // The cavity's neighbourhood: triangles of the head within reach of the mouth.
    let centre = left.iter().map(|c| hp(c.throat) + hp(c.upper)).fold(Vec3::ZERO, |a, b| a + b) / (2.0 * left.len().max(1) as f32);
    let reach = left.iter().flat_map(|c| [hp(c.upper), hp(c.palate), hp(c.floor), hp(c.throat)]).map(|q| (q - centre).length()).fold(0.0f32, f32::max);
    let corner_h = f.to_head(p[rig.corners[0] as usize]);
    let reach = 1.6 * reach.max((corner_h - centre).length());
    let caster = Caster {
        tris: split_quads(p, faces)
            .into_iter()
            .filter(|t| t.iter().all(|&v| head(v as usize)))
            .map(|t| (t, [f.to_head(p[t[0] as usize]), f.to_head(p[t[1] as usize]), f.to_head(p[t[2] as usize])]))
            .filter(|(_, q)| q.iter().any(|v| (*v - centre).length() < reach))
            .collect(),
    };
    let jaw_node = nodes.1.unwrap_or(nodes.0);
    let mut raws: Vec<Raw> = Vec::new();
    // Rows: along the slit (midway between the lip edges) from the front midline to the column by
    // the corner, each tooth rooted where the palate (or the floor) lies above (or below) a point
    // just inside the lips, a lip's thickness plus its own radius in toward the throat.
    let slit: Vec<Vec3> = left.iter().map(|c| 0.5 * (hp(c.upper) + hp(c.lower))).collect();
    let throat: Vec<Vec3> = left.iter().map(|c| hp(c.throat)).collect();
    let arc: f32 = slit.windows(2).map(|w| (w[1] - w[0]).length()).sum();
    let inset = s.lower_inset() * hw;
    let mut lower_teeth: Vec<(Vec3, f32)> = Vec::new();
    for (upper, row) in [(true, s.upper), (false, s.lower)] {
        let Some(row) = row else { continue };
        let n = row.count;
        let span = row.end - row.start;
        let pitch_s = if row.spacing > 0.0 {
            row.spacing * hw / arc.max(1.0e-6)
        } else if n > 1 {
            span / (n - 1) as f32
        } else {
            0.0
        };
        let pitch = pitch_s * arc;
        let max_f = row.profile.max(1.0);
        for i in 0..n {
            let sz = if n > 1 { 1.0 + (row.profile - 1.0) * i as f32 / (n - 1) as f32 } else { 1.0 } / max_f;
            let len = row.length * hw * sz;
            let mut r = 0.5 * row.width * len;
            if pitch > 0.0 {
                r = r.min(0.45 * pitch);
            }
            let si0 = row.start + pitch_s * i as f32;
            if si0 > 1.0 + 1.0e-4 {
                break;
            }
            let origin = |si: f32| {
                let (sp, tp) = (along(&slit, si), along(&throat, si));
                let inward = (tp - sp).try_normalize().unwrap_or(Vec3::NEG_Y);
                // (A row standing outside moves out to the lip margin, so closed it hangs outside the
                // opposite lip when that lip is set back under it by more than the tooth's radius.)
                let back = (LIP_THICKNESS * fu * 1.2 + if upper { 0.0 } else { inset }) * (1.0 - row.outside) + r * (1.0 - row.outside);
                (sp + inward * back.min(0.8 * (tp - sp).length()), inward)
            };
            // The first tooth keeps clear of its mirror image on the midline.
            let mut si = si0.min(1.0);
            let (o0, _) = origin(si);
            if o0.x < 1.1 * r {
                si = (si + (1.1 * r - o0.x) / arc.max(1.0e-6)).min(1.0);
            }
            let (o, inward) = origin(si);
            let dir = if upper { Vec3::Z } else { Vec3::NEG_Z };
            let Some(root) = caster.hit(o, dir) else { continue };
            // (Nothing across from a tooth standing outside the opposite jaw: its full length is free.)
            let far = match caster.hit(o, -dir) {
                Some(h) => h,
                None if row.outside > 0.0 => (len / TOOTH_REACH, root.1, root.2),
                None => continue,
            };
            let base = o + dir * root.0;
            let free = root.0 + far.0;
            // (A row standing outside reaches past the closed cavity, over the opposite jaw.)
            let vis = len.min(TOOTH_REACH * free + row.outside * (len - TOOTH_REACH * free).max(0.0));
            // A tooth the closed mouth has no room for (toward the corner, where the cavity
            // closes) is left out rather than shrunk to a stub.
            if vis < 0.5 * len || vis <= 1.0e-5 {
                continue;
            }
            // No wider than its visible length, nor than the room beside it.
            let mut r = r.min(0.6 * vis);
            let side_dir = inward.cross(Vec3::Z).try_normalize().unwrap_or(Vec3::X);
            for d in [side_dir, -side_dir] {
                if let Some(h) = caster.hit(o, d) {
                    r = r.min(0.7 * h.0);
                }
            }
            // Rooted in the gum: no deeper than half the tissue behind it.
            let behind = caster.hit(base + dir * 1.0e-5, dir).map_or(0.3 * vis, |h| h.0);
            let embed = (0.3 * vis).min(0.5 * behind);
            let axis = -dir;
            let start = base - axis * embed;
            let total = vis + embed;
            // The forward direction: away from the throat, square to the axis.
            let fwd = {
                let a = -inward;
                (a - axis * a.dot(axis)).try_normalize().unwrap_or(Vec3::Y)
            };
            let w = caster.weight(&pose.weights, root.1, root.2);
            for side in [1.0f32, -1.0] {
                let flip = |v: Vec3| Vec3::new(v.x * side, v.y, v.z);
                let c_h = flip(start + axis * (0.5 * total));
                let part = Part {
                    name: String::new(),
                    kind: PartKind::Tooth,
                    segment: 0,
                    center: f.to_world(c_h).to_array(),
                    axes: [f.x.to_array(), (f.x * axis.x * side + f.y * axis.y + f.z * axis.z).to_array(), {
                        let z = flip(fwd);
                        (f.x * z.x + f.y * z.y + f.z * z.z).to_array()
                    }],
                    size: [r, 0.5 * total, r],
                    tissue: Tissue::Bone,
                    zone: "teeth".into(),
                    params: [row.curve, 0.0, 0.0, 0.0],
                    design: String::new(),
                    path: Vec::new(),
                    sections: Vec::new(),
                    profile: Vec::new(),
                };
                let b = parts::cone(&part, quality, row.curve * (total / vis.max(1.0e-6)).min(1.5), row.taper, "teeth");
                let jaw_side = if upper { "upper" } else { "lower" };
                let lr = if side > 0.0 { "left" } else { "right" };
                let np = b.pts.len();
                raws.push(Raw {
                    name: format!("tooth.{jaw_side}.{lr}.{i}"),
                    id: format!("head/mouth/tooth.{jaw_side}.{lr}.{i}"),
                    node: if upper { nodes.0 } else { jaw_node },
                    builder: b,
                    center: f.to_world(c_h),
                    tissue: Tissue::Bone,
                    flow: (f.x * axis.x * side + f.y * axis.y + f.z * axis.z, f.x * fwd.x * side + f.y * fwd.y + f.z * fwd.z),
                    weights: vec![w; np],
                    loll: vec![Vec3::ZERO; np],
                });
                if !upper {
                    lower_teeth.push((flip(base), r));
                }
            }
        }
    }
    if let Some(t) = s.tongue {
        if let Some(raw) = tongue(t, &s, rig, cage, pose, &caster, &left, &lower_teeth, nodes, jaw_node, quality) {
            raws.push(raw);
        }
    }
    let _ = fu;
    raws.into_iter().map(|r| finish(r, pose, graph)).collect()
}

/// The tongue: sections from its root near the throat to its tip behind the lower teeth (or the
/// lower lip), each lying on the closed cavity's floor, as wide as the face sets and the cavity
/// and the lower teeth allow, as thick as the room under the palate allows.
#[allow(clippy::too_many_arguments)]
fn tongue(
    t: TongueSpec,
    s: &MouthSpec,
    rig: &MouthRig,
    cage: &Cage,
    pose: &JawPose,
    caster: &Caster,
    left: &[Column],
    lower_teeth: &[(Vec3, f32)],
    nodes: (usize, Option<usize>),
    jaw_node: usize,
    quality: MeshQuality,
) -> Option<Raw> {
    let f = cage.frame;
    let hp = |k: u32| f.to_head(pose.closed[k as usize]);
    let fu = rig.fu;
    let c0 = left.first()?;
    let (u0, l0, th0) = (hp(c0.upper), hp(c0.lower), hp(c0.throat));
    let corner = f.to_head(pose.closed[rig.corners[0] as usize]);
    let mouth_w = 2.0 * corner.x.abs();
    let slit = 0.5 * (u0 + l0);
    let back = th0;
    let fwd = Vec3::new(0.0, slit.y - back.y, slit.z - back.z).try_normalize().unwrap_or(Vec3::Y);
    // The tip's front limit: behind the lower lip by the lips' thickness, and behind the lower
    // front teeth by their radius.
    let mut front = (slit - back).dot(fwd) - LIP_THICKNESS * fu * 1.4;
    for (b, r) in lower_teeth {
        if b.x.abs() < 0.35 * mouth_w {
            front = front.min((*b - back).dot(fwd) - 2.2 * r);
        }
    }
    let depth = (front - 0.05 * (slit - back).length()).max(0.0);
    let len = t.length * depth;
    if len < 2.0 * fu * 0.1 {
        return None;
    }
    let root_s = front - len;
    let segs = parts::resolution(quality).0.max(12);
    let n_sec = 12usize;
    let clear = 0.06 * fu;
    let mut b = Builder::default();
    let mut rows: Vec<Vec<u32>> = Vec::new();
    let mut weights: Vec<f32> = Vec::new();
    let mut loll: Vec<Vec3> = Vec::new();
    let lip_z = l0.z;
    let half_w_full = 0.5 * t.width * mouth_w;
    let p_exp = 2.0 + 8.0 * (1.0 - t.tip_round).clamp(0.0, 1.0);
    let mut section_w = Vec::new();
    let mut tip_point = None;
    let mut root_point = None;
    let mut root_weight = 0.0;
    let mut tip_weight = 0.0;
    for i in 0..=n_sec {
        let u = i as f32 / n_sec as f32;
        let along_s = root_s + u * len;
        let o = back + fwd * along_s;
        let (Some(fl), Some(pl)) = (caster.hit(o, Vec3::NEG_Z), caster.hit(o, Vec3::Z)) else { return None };
        let floor_z = o.z - fl.0;
        let palate_z = o.z + pl.0;
        let w_jaw = caster.weight(&pose.weights, fl.1, fl.2);
        // Width: the face's, rounded at the root and at the tip, inside the walls and the lower teeth.
        let tip_u = 0.7;
        let shape = if u > tip_u {
            let v = ((u - tip_u) / (1.0 - tip_u)).clamp(0.0, 1.0);
            (1.0 - v.powf(p_exp)).max(0.0).powf(1.0 / p_exp)
        } else if u < 0.12 {
            (0.55 + 0.45 * (u / 0.12)).min(1.0)
        } else {
            1.0
        };
        let mut hw_ = half_w_full * shape;
        let probe_z = floor_z + 0.5 * (palate_z - floor_z).min(t.thickness * 2.0 * half_w_full);
        if let Some(side) = caster.hit(Vec3::new(0.0, o.y, probe_z), Vec3::X) {
            hw_ = hw_.min(0.85 * side.0);
        }
        // Beside the lower teeth (not those in front of the tip, which the tip stops behind).
        for (bt, r) in lower_teeth {
            if bt.x > 1.6 * r + 0.3 * half_w_full && (bt.y - o.y).abs() < 3.0 * r {
                hw_ = hw_.min(0.9 * (bt.x - 1.6 * r));
            }
        }
        // Never so narrow that the section collapses.
        let hw_ = hw_.max(0.3 * half_w_full * shape.max(0.2));
        let room = (palate_z - floor_z - 2.0 * clear).max(0.0);
        let thick = (t.thickness * 2.0 * half_w_full * shape.max(0.25)).min(0.7 * room).max(0.15 * hw_);
        let lift = if u > 0.5 { (u - 0.5) * len * t.lift.sin() } else { 0.0 };
        let cz = (floor_z + clear + 0.5 * thick + lift).min(palate_z - clear - 0.5 * thick);
        let centre = Vec3::new(0.0, o.y, cz);
        // At the full rest gape the tongue slides out past the lower lip, its front rising over it.
        let slide = if s.gape > 0.0 && lower_teeth.is_empty() { t.loll * len } else { 0.0 };
        let rise = if slide > 0.0 { ((lip_z + clear + 0.5 * thick) - cz).max(0.0) * u * u } else { 0.0 };
        let d_loll = fwd * slide + Vec3::Z * rise;
        if i == 0 {
            root_point = Some(centre - fwd * (0.25 * thick));
            root_weight = w_jaw;
        }
        if i == n_sec {
            tip_point = Some(centre);
            tip_weight = w_jaw;
            break;
        }
        section_w.push(hw_);
        let mut row = Vec::with_capacity(segs + 1);
        for j in 0..segs {
            let a = 2.0 * std::f32::consts::PI * j as f32 / segs as f32;
            let (ca, sa) = (a.cos(), a.sin());
            let x = hw_ * ca;
            let mut z = 0.5 * thick * sa;
            if sa > 0.0 {
                // The central groove along the top.
                let g = (-(x / (0.3 * hw_.max(1.0e-6))).powi(2)).exp();
                z -= t.groove * 0.5 * thick * g * sa;
            }
            let q = centre + Vec3::new(x, 0.0, z);
            row.push(b.point(f.to_world(q)));
            weights.push(w_jaw);
            loll.push(dirw(f, d_loll));
        }
        row.push(row[0]);
        rows.push(row);
    }
    let (root, tip) = (root_point?, tip_point?);
    let r_id = b.point(f.to_world(root));
    weights.push(root_weight);
    loll.push(dirw(f, fwd * if s.gape > 0.0 && lower_teeth.is_empty() { t.loll * len } else { 0.0 }));
    let t_id = b.point(f.to_world(tip));
    weights.push(tip_weight);
    let slide = if s.gape > 0.0 && lower_teeth.is_empty() { t.loll * len } else { 0.0 };
    let rise_tip = loll.last().copied().unwrap_or(Vec3::ZERO);
    let _ = rise_tip;
    loll.push(dirw(f, fwd * slide + Vec3::Z * if slide > 0.0 { (lip_z + clear - tip.z).max(0.0) } else { 0.0 }));
    let mut all = vec![vec![r_id; segs + 1]];
    all.extend(rows);
    all.push(vec![t_id; segs + 1]);
    b.patch(all, 0, "tongue");
    let _ = (section_w, nodes);
    Some(Raw {
        name: "tongue".into(),
        id: "head/mouth/tongue".into(),
        node: jaw_node,
        builder: b,
        center: f.to_world(root.lerp(tip, 0.5)),
        tissue: Tissue::Muscle,
        flow: (dirw(f, fwd), f.z),
        weights,
        loll,
    })
}

/// Tessellate a raw part and pose it at the rest gape.
fn finish(r: Raw, pose: &JawPose, graph: &AnatomyGraph) -> BuiltPart {
    let node = &graph.nodes[r.node];
    let bone = node.segments.first().map(|s| s.id.clone()).unwrap_or_default();
    let lattice: Vec<Vec3> = r.builder.pts.clone();
    let name = format!("{}:{}", node.id, r.name);
    let mut part = parts::finish_built(r.builder, name, bone, r.node, r.center, r.tissue, r.flow.0, r.flow.1);
    // Map each output vertex back to its lattice point (positions are copied bit for bit).
    let lat_of: Vec<usize> = part.positions.iter().map(|q| lattice.iter().position(|l| l == q).unwrap_or(0)).collect();
    let jaw = PartJaw {
        weights: lat_of.iter().map(|&i| r.weights.get(i).copied().unwrap_or(0.0)).collect(),
        closed: part.positions.clone(),
        normals: part.normals.clone(),
        loll: lat_of.iter().map(|&i| r.loll.get(i).copied().unwrap_or(Vec3::ZERO)).collect(),
        gape: pose.gape,
        hinge: pose.hinge,
        axis: pose.axis,
    };
    for k in 0..part.positions.len() {
        let (q, n) = jaw.at(k, jaw.gape);
        part.positions[k] = q;
        part.normals[k] = n;
    }
    part.id = Some(r.id);
    part.jaw = Some(jaw);
    part
}

// ------------------------------------------------------------------ 4. blend shapes

/// Rows of the parts' jaw poses added to the `jaw_open` and `jaw_close` blend shapes of a mesh
/// whose parts are laid out as `mesh.parts` (matched by name).
pub(crate) fn extend_morphs(mesh: &mut MeshData, built: &[BuiltPart]) {
    const EPS: f32 = 1.0e-7;
    for part in built {
        let Some(jaw) = part.jaw.as_ref() else { continue };
        let Some(mp) = mesh.parts.iter().find(|m| m.name == part.name) else { continue };
        let first = mp.first_vertex;
        let mut open = Vec::new();
        let mut close = Vec::new();
        for k in 0..part.positions.len() {
            let (rest, n0) = (part.positions[k], part.normals[k]);
            let (q, n) = jaw.at(k, jaw.gape + JAW_OPEN);
            if (q - rest).length() > EPS {
                open.push((first + k as u32, (q - rest).to_array(), (n - n0).to_array()));
            }
            if jaw.gape > 0.0 {
                let (c, cn) = (jaw.closed[k], jaw.normals[k]);
                if (c - rest).length() > EPS {
                    close.push((first + k as u32, (c - rest).to_array(), (cn - n0).to_array()));
                }
            }
        }
        for (name, rows) in [("jaw_open", open), ("jaw_close", close)] {
            if rows.is_empty() {
                continue;
            }
            let Some(m) = mesh.morphs.iter_mut().find(|m| m.name == name) else { continue };
            for (i, d, n) in rows {
                m.indices.push(i);
                m.d_pos.push(d);
                m.d_nrm.push(n);
            }
        }
    }
    // Keep each target's rows in vertex order.
    for m in mesh.morphs.iter_mut().filter(|m| m.name == "jaw_open" || m.name == "jaw_close") {
        let mut rows: Vec<(u32, [f32; 3], [f32; 3])> = (0..m.indices.len()).map(|i| (m.indices[i], m.d_pos[i], m.d_nrm[i])).collect();
        if rows.windows(2).all(|w| w[0].0 < w[1].0) {
            continue;
        }
        rows.sort_by_key(|r| r.0);
        m.indices = rows.iter().map(|r| r.0).collect();
        m.d_pos = rows.iter().map(|r| r.1).collect();
        m.d_nrm = rows.iter().map(|r| r.2).collect();
    }
}
