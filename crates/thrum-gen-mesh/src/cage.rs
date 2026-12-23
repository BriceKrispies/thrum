//! Fixed-topology head cage `head.v1` (docs/organism.md, section 12.3).
//!
//! Every individual gets the same quad cage: the same vertices, faces, creases,
//! groups, zones and UV layout; only positions differ. Positions come from
//! landmark-snapped loops (eyes, lips, corners, chin) and from projecting every
//! other vertex onto the head field along the cage's radial direction.
//!
//! Layout, in the head frame (see [`HeadFrame`]):
//!
//! * 12 rings (`0..12`) of 20 columns swept along a centre curve from the neck
//!   seam plane (ring 0, an open boundary) through the skull to the muzzle tip.
//!   Column `j` points at angle `2πj/20` from the ring's up direction towards
//!   +X (the creature's left): column 0 is the top midline, 5 the left side, 10
//!   the bottom midline, 15 the right side. Mirror of column `j` is `20 − j`.
//! * Ring 11 is closed by a pole-free 5 × 5 quad cap set as a diamond (corners
//!   on columns 0, 5, 10, 15); its inner 3 × 3 faces are the nose pad.
//! * Each eye replaces the 4 × 4 block of faces between rings 3 and 7 and
//!   columns 2 and 6 (left; 14 and 18 right) by concentric loops of 16
//!   vertices: block boundary → socket → lid crease → lid rim (on the eyeball,
//!   the aperture) → sack (behind the eyeball) → a 4 × 4 back cap. The rim and
//!   sack wrap the eyeball, which stays a separate part inside the socket.
//! * The mouth is a slit along column 7 from ring 6 (the corner) to ring 9 and
//!   along ring 9 to the bottom midline, mirrored on the right. Its upper edge
//!   (upper lip) and lower edge (lower lip, a separate row of vertices) meet at
//!   the corners and are joined by a pocket two quads deep on each side (zone
//!   `mouth`). The faces enclosed by the slit (rings 6 to 9, columns 7 to 13)
//!   are the lower jaw.

use crate::cleanup::project;
use crate::field::MeshField;
use glam::{DVec3, Vec3};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::f32::consts::PI;
use thrum_gen_core::{AnatomyGraph, OntogenError, PartKind, Result};

/// Topology id recorded in `MeshData::topology`.
pub const CAGE_ID: &str = "head.v1";
/// Columns per ring.
pub const COLS: usize = 20;
/// Rings from the neck seam to the muzzle tip.
pub const RINGS: usize = 12;
const EYE_RING: usize = 5;
const BLOCK_R0: usize = 3;
const BLOCK_C0: usize = 2;
const CORNER_RING: usize = 6;
pub(crate) const FRONT_RING: usize = 9;
const SLIT_COL: usize = 7;
pub(crate) const BOTTOM: usize = 10;
/// The left half of the lip line, from the bottom midline (index 0) to the corner (index 6).
pub(crate) const PATH: [(usize, usize); 7] = [(9, 10), (9, 9), (9, 8), (9, 7), (8, 7), (7, 7), (6, 7)];
/// Boundary of the left eye block, as (ring, column), in loop order.
const BLOCK: [(usize, usize); 16] =
    [(3, 2), (3, 3), (3, 4), (3, 5), (3, 6), (4, 6), (5, 6), (6, 6), (7, 6), (7, 5), (7, 4), (7, 3), (7, 2), (6, 2), (5, 2), (4, 2)];
/// Loops inside an eye block, outside in.
pub(crate) const SOCKET: u8 = 0;
pub(crate) const CREASE: u8 = 1;
pub(crate) const RIM: u8 = 2;
pub(crate) const SACK: u8 = 3;
/// Face cages: the lid's front, the margin's outer edge between the lid rim and the crease.
pub(crate) const MARGIN: u8 = 4;

/// Symbolic cage vertex.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Grid(u8, u8),
    /// Lower-lip copy of a slit vertex.
    Lower(u8, u8),
    /// Eye loop: side (0 left, 1 right), loop, index.
    Loop(u8, u8, u8),
    /// Interior of an eye's back cap: side, p, q.
    Back(u8, u8, u8),
    /// Mouth pocket: row (0 upper, 1 middle, 2 lower), signed path index (positive left).
    Pocket(u8, i8),
    /// Interior of the nose cap (diamond grid).
    Cap(u8, u8),
    /// Face cages: interior vertex of the muzzle's front grid, row and signed column (positive
    /// left).
    Front(u8, i8),
    /// Face cages: nose pad loop and index (8-loops; loop 2 index 0 is the pad's centre).
    Nose(u8, u8),
    /// Face cages: nostril inset: side, loop (0 rim, 1 deep), corner.
    Nostril(u8, u8, u8),
    /// Face cages: mouth loop and index (12-loops, outside in; loop 2 is the upper lip edge
    /// and the corners).
    Mouth(u8, u8),
}

fn mirror_col(j: usize) -> usize {
    (COLS - j) % COLS
}

impl Key {
    fn mirror(self) -> Key {
        match self {
            Key::Grid(i, j) => Key::Grid(i, mirror_col(j as usize) as u8),
            Key::Lower(i, j) => Key::Lower(i, mirror_col(j as usize) as u8),
            Key::Loop(s, l, k) => Key::Loop(1 - s, l, k),
            Key::Back(s, p, q) => Key::Back(1 - s, p, q),
            Key::Pocket(r, m) => Key::Pocket(r, -m),
            Key::Cap(p, q) => Key::Cap(q, p),
            Key::Front(r, u) => Key::Front(r, -u),
            Key::Nose(l, k) => Key::Nose(l, ((8 - k as usize) % 8) as u8),
            Key::Nostril(s, l, k) => Key::Nostril(1 - s, l, k),
            Key::Mouth(l, k) => Key::Mouth(l, ((12 - k as usize) % 12) as u8),
        }
    }
    /// True for keys computed directly (left half and midline); the rest are mirrored.
    fn is_primary(self) -> bool {
        match self {
            Key::Grid(_, j) | Key::Lower(_, j) => j as usize <= BOTTOM,
            Key::Loop(s, ..) | Key::Back(s, ..) => s == 0,
            Key::Pocket(_, m) => m >= 0,
            Key::Cap(p, q) => p >= q,
            Key::Front(_, u) => u >= 0,
            Key::Nose(_, k) => k <= 4,
            Key::Nostril(s, ..) => s == 0,
            Key::Mouth(_, k) => k <= 6,
        }
    }
    fn on_midline(self) -> bool {
        match self {
            Key::Grid(_, j) | Key::Lower(_, j) => j == 0 || j as usize == BOTTOM,
            Key::Pocket(_, m) => m == 0,
            Key::Cap(p, q) => p == q,
            Key::Front(_, u) => u == 0,
            Key::Nose(_, k) | Key::Mouth(_, k) => k == 0 || (matches!(self, Key::Nose(..)) && k == 4) || (matches!(self, Key::Mouth(..)) && k == 6),
            _ => false,
        }
    }
}

fn in_block_interior(i: usize, j: usize) -> bool {
    let l = (BLOCK_R0 + 1..BLOCK_R0 + 4).contains(&i) && (BLOCK_C0 + 1..BLOCK_C0 + 4).contains(&j);
    l || ((BLOCK_R0 + 1..BLOCK_R0 + 4).contains(&i) && (BLOCK_C0 + 1..BLOCK_C0 + 4).contains(&mirror_col(j)))
}

fn block_face(i: usize, c: usize) -> bool {
    let rows = (BLOCK_R0..BLOCK_R0 + 4).contains(&i);
    rows && ((BLOCK_C0..BLOCK_C0 + 4).contains(&c) || (BLOCK_C0..BLOCK_C0 + 4).contains(&(COLS - 1 - c)))
}

/// Index along the left lip path of grid vertex `(i, j)` (left side), if it is on the slit.
fn path_index(i: usize, j: usize) -> Option<usize> {
    PATH.iter().position(|&(a, b)| a == i && b == j)
}

/// True when grid vertex `(i, j)` lies on the slit (either side), corners excluded.
fn on_slit(i: usize, j: usize) -> bool {
    let jl = if j > BOTTOM { mirror_col(j) } else { j };
    path_index(i, jl).is_some_and(|m| m < 6)
}

fn jaw_face(i: usize, c: usize) -> bool {
    (CORNER_RING..FRONT_RING).contains(&i) && (SLIT_COL..mirror_col(SLIT_COL)).contains(&c)
}

fn jaw_interior(i: usize, j: usize) -> bool {
    (CORNER_RING + 1..FRONT_RING).contains(&i) && (SLIT_COL + 1..mirror_col(SLIT_COL)).contains(&j)
}

/// Grid key of block-shaped grid position `(p, q)` (`0..5`) for a block whose corner is (ring r0, col c0).
fn block_boundary_index(p: usize, q: usize) -> Option<usize> {
    BLOCK.iter().position(|&(r, c)| r == BLOCK_R0 + p && c == BLOCK_C0 + q)
}

/// Nose-cap diamond grid `(p, q)` in `0..=5` to a key.
fn cap_key(p: usize, q: usize) -> Key {
    let ring = (RINGS - 1) as u8;
    if q == 0 {
        Key::Grid(ring, p as u8)
    } else if p == 5 {
        Key::Grid(ring, (5 + q) as u8)
    } else if q == 5 {
        Key::Grid(ring, (10 + (5 - p)) as u8)
    } else if p == 0 {
        Key::Grid(ring, ((15 + (5 - q)) % COLS) as u8)
    } else {
        Key::Cap(p as u8, q as u8)
    }
}

/// Head frame: origin at the start of the skull, +Y from the skull start to the muzzle tip,
/// +Z up (the skull's up made perpendicular), +X lateral towards the creature's left (`Z × Y`).
/// The frame is left-handed; mirror images are `x → −x`.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HeadFrame {
    pub origin: [f32; 3],
    pub x: [f32; 3],
    pub y: [f32; 3],
    pub z: [f32; 3],
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub o: Vec3,
    pub x: Vec3,
    pub y: Vec3,
    pub z: Vec3,
}

impl Frame {
    pub fn to_head(self, p: Vec3) -> Vec3 {
        let d = p - self.o;
        Vec3::new(d.dot(self.x), d.dot(self.y), d.dot(self.z))
    }
    pub fn to_world(self, h: Vec3) -> Vec3 {
        self.o + self.x * h.x + self.y * h.y + self.z * h.z
    }
    pub fn public(&self) -> HeadFrame {
        HeadFrame { origin: self.o.to_array(), x: self.x.to_array(), y: self.y.to_array(), z: self.z.to_array() }
    }
}

/// How a vertex is placed after each subdivision level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VClass {
    /// Re-projected onto the head field.
    Free,
    /// Keeps its designed (subdivided) position.
    Fixed,
    /// Lid rim: kept on the eyeball sphere of the given side.
    Rim(u8),
    /// Socket sack behind the eyeball of the given side: kept clear of it.
    Sack(u8),
    /// Neck ring: re-projected in the seam plane.
    Neck,
    /// Mouth corner: projected onto the head to convergence at every level, so subdivision's
    /// averaging with the pocket never leaves it inside the head.
    Surface,
    /// Near the muzzle tip: projected outward from the muzzle axis, never along it, so it
    /// cannot slide over the ring in front of it.
    Tip,
    /// The nose pad and the dome around it: designed, never re-projected.
    Pad,
    /// Part of the designed body cage (`body.v1`), including the head's neck ring when the
    /// head is joined to it: keeps its subdivided position, never re-projected or mirrored.
    Body,
}

/// Everything the cage needs from the anatomy.
#[derive(Clone, Debug)]
pub(crate) struct HeadInputs {
    pub head: usize,
    pub neck: usize,
    pub jaw: Option<usize>,
    pub eye_center: Vec3,
    pub eye_radius: f32,
    pub gaze: Vec3,
    pub closure_upper: f32,
    pub closure_lower: f32,
    pub corner: Vec3,
    pub lip_front: Vec3,
    pub nose: Vec3,
}

/// The neck seam plane: ring 0 lies in it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seam {
    pub origin: Vec3,
    pub normal: Vec3,
    /// Largest distance from the seam centre at which ring 0 looks for the surface.
    pub reach: f32,
}

/// A built cage (world positions) with everything attached to it.
#[derive(Clone, Debug)]
pub(crate) struct Cage {
    pub positions: Vec<Vec3>,
    pub faces: Vec<Vec<u32>>,
    pub creases: BTreeMap<(u32, u32), f32>,
    pub mirror: Vec<u32>,
    pub uvs: Vec<[f32; 2]>,
    pub zones: Vec<&'static str>,
    pub groups: BTreeMap<String, Vec<(u32, f32)>>,
    pub class: Vec<VClass>,
    pub flow: Vec<Vec3>,
    pub frame: Frame,
    /// Eye centre and radius per side.
    pub eyes: [(Vec3, f32); 2],
    pub seam: Seam,
    /// Up direction of ring 0 (angle 0 of the UV layout).
    pub ring0_up: Vec3,
    /// The layout's u was mirrored to make UV winding match the faces.
    pub uv_flipped: bool,
    pub projected: usize,
    pub missed: usize,
    /// Symbolic key of every vertex.
    pub keys: Vec<Key>,
    /// Left eye: gaze and up (perpendicular to the gaze), model space.
    pub eye_gaze: Vec3,
    pub eye_up: Vec3,
    /// Angles from the gaze of the upper lid rim, the lower lid rim and the corners at rest.
    pub aperture: [f32; 3],
    /// Pivot of the lower jaw.
    pub jaw_hinge: Vec3,
    /// Centres of the ring at the lip front and of the last ring: the muzzle axis near the tip.
    pub tip_axis: (Vec3, Vec3),
    /// Each upper-lip edge vertex with the lower-lip edge vertex it closes against.
    pub lip_pairs: Vec<(u32, u32)>,
    /// The ring stations were pulled in to fit the landmarks along the head.
    pub adjusted: bool,
    /// Topology id (`head.v1`, `face.round.v2`).
    pub id: &'static str,
    /// The left lower lip edge, from the front midline out to the vertex before the corner.
    pub lower_lip: Vec<u32>,
    /// The sculpt stack of a face cage (levels 1 and 2 are applied while subdividing).
    pub sculpt: Option<crate::sculpt::SculptRun>,
    /// The open mouth's interface (docs/head-sculpt.md, "The open mouth"), when the face sets one.
    pub mouth: Option<crate::mouth::MouthRig>,
}

/// Half-width of the nose pad as a fraction of the last ring's radius.
const PAD_HALF_WIDTH: f32 = 0.5;
/// Lid crease loop radius over the eyeball radius: the lid lies on the eye.
const LID_CREASE: f32 = 1.06;
/// Where the socket loop is projected from, and the nearest it may lie, in eyeball radii.
const SOCKET_REACH: f32 = 1.45;
const SOCKET_MIN: f32 = 1.18;
/// Range of the height of the pad's centre above the muzzle axis, as a fraction of the ring's
/// radius.
const PAD_RAISE_MIN: f32 = 0.08;
const PAD_RAISE_MAX: f32 = 0.25;
/// How far the pad stands proud of the tip's dome, as a fraction of the ring's radius.
const PAD_PROUD: f32 = 0.08;

/// Angle of eye-loop vertex `k` about the gaze, from the forward corner (`0`) towards the
/// top (`π/2`); upper lid vertices have a positive sine.
pub(crate) fn loop_angle(k: usize) -> f32 {
    let (r, c) = BLOCK[k % 16];
    (-(c as f32 - 4.0)).atan2(r as f32 - EYE_RING as f32)
}

/// Centre curve of the rings: a quadratic Bezier from the seam into the skull, then the head axis.
struct Curve {
    pts: Vec<Vec3>,
    arc: Vec<f32>,
}

impl Curve {
    fn new(pts: Vec<Vec3>) -> Curve {
        let mut arc = vec![0.0f32; pts.len()];
        for k in 1..pts.len() {
            arc[k] = arc[k - 1] + (pts[k] - pts[k - 1]).length();
        }
        Curve { pts, arc }
    }
    fn length(&self) -> f32 {
        self.arc.last().copied().unwrap_or(0.0)
    }
    fn at(&self, s: f32) -> Vec3 {
        let s = s.clamp(0.0, self.length());
        let k = self.arc.partition_point(|a| *a < s).clamp(1, self.pts.len() - 1);
        let (a0, a1) = (self.arc[k - 1], self.arc[k]);
        let t = if a1 > a0 { (s - a0) / (a1 - a0) } else { 0.0 };
        self.pts[k - 1].lerp(self.pts[k], t)
    }
    fn tangent(&self, s: f32) -> Vec3 {
        let d = 0.04 * self.length();
        (self.at(s + d) - self.at(s - d)).try_normalize().unwrap_or(Vec3::Y)
    }
    /// Arc length of the curve point closest to `p`.
    fn closest(&self, p: Vec3) -> f32 {
        let mut best = (f32::INFINITY, 0.0f32);
        for k in 1..self.pts.len() {
            let (a, b) = (self.pts[k - 1], self.pts[k]);
            let ab = b - a;
            let t = if ab.length_squared() > 0.0 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
            let d = (a + ab * t - p).length_squared();
            if d < best.0 {
                best = (d, self.arc[k - 1] + t * (self.arc[k] - self.arc[k - 1]));
            }
        }
        best.1
    }
}

/// Outermost crossing of the field along `origin + dir · t`, `t` in `0..len`, searched from the far end.
pub(crate) fn ray_outermost(field: &MeshField, own: &mut [f32], origin: Vec3, dir: Vec3, len: f32) -> Option<f32> {
    const STEPS: usize = 64;
    let dt = len / STEPS as f32;
    if !(dt > 0.0) || field.eval(origin + dir * len, own) < 0.0 {
        return None;
    }
    for k in (0..STEPS).rev() {
        let t = k as f32 * dt;
        if field.eval(origin + dir * t, own) < 0.0 {
            let (mut lo, mut hi) = (t, t + dt);
            for _ in 0..24 {
                let mid = 0.5 * (lo + hi);
                if field.eval(origin + dir * mid, own) < 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return Some(0.5 * (lo + hi));
        }
    }
    None
}

struct Rings {
    centers: Vec<Vec3>,
    tangents: Vec<Vec3>,
    ups: Vec<Vec3>,
}

/// Build the cage of one head.
pub(crate) fn build(graph: &AnatomyGraph, inp: &HeadInputs, proj: &MeshField, seam: Seam) -> Result<Cage> {
    let err = |m: &str| OntogenError::new("mesh.head_cage", m.to_string());
    let head = &graph.nodes[inp.head];
    let skull = head.segments.first().ok_or_else(|| err("the head has no segments"))?;
    let tip = Vec3::from_array(head.segments.last().map(|s| s.end).unwrap_or(skull.end));
    let o = Vec3::from_array(skull.start);
    let y = (tip - o).try_normalize().ok_or_else(|| err("the head has no length"))?;
    let up0 = Vec3::from_array(skull.up);
    let z = (up0 - y * up0.dot(y)).try_normalize().ok_or_else(|| err("the head's up is parallel to it"))?;
    let x = z.cross(y).normalize();
    let frame = Frame { o, x, y, z };

    // Centre curve: seam centre → (towards the skull start) → skull axis → muzzle tip.
    let skull_end = Vec3::from_array(skull.end);
    let a = Vec3::from_array(graph.nodes[inp.neck].segments.last().map(|s| s.end).unwrap_or(skull.start));
    let lead = (seam.origin - a).length().max(1.0e-4);
    let skull_dir = (skull_end - o).try_normalize().unwrap_or(y);
    let b = a + skull_dir * lead.min(0.6 * (skull_end - a).length().max(1.0e-4));
    let mut pts: Vec<Vec3> = (0..=24)
        .map(|k| {
            let t = k as f32 / 24.0;
            seam.origin * ((1.0 - t) * (1.0 - t)) + a * (2.0 * t * (1.0 - t)) + b * (t * t)
        })
        .collect();
    if (skull_end - b).dot(skull_dir) > 1.0e-4 {
        pts.push(skull_end);
    }
    for s in head.segments.iter().skip(1) {
        pts.push(Vec3::from_array(s.end));
    }
    pts.dedup_by(|p, q| (*p - *q).length() < 1.0e-6);
    if pts.len() < 3 {
        return Err(err("the head is too short for a cage"));
    }
    let curve = Curve::new(pts);
    let total = curve.length();

    // Ring stations.
    let r_eye = inp.eye_radius;
    let de = 1.15 * r_eye;
    let s_e = curve.closest(inp.eye_center);
    let s_c = curve.closest(inp.corner);
    let s_f = curve.closest(inp.lip_front);
    let r_tip = head.segments.last().map(|s| 0.5 * (s.radii_end[0] + s.radii_end[1])).unwrap_or(r_eye);
    let mut st = [0.0f32; RINGS];
    st[3] = s_e - 2.0 * de;
    st[4] = s_e - de;
    st[5] = s_e;
    st[6] = s_c.clamp(s_e + 0.5 * de, s_e + 1.5 * de);
    st[7] = s_e + 2.0 * de;
    let gap = 0.015 * total;
    st[9] = s_f.min(total - 2.0 * gap);
    st[11] = (total - 0.5 * r_tip).max(st[9] + 2.0 * gap).min(total);
    st[1] = st[3] / 3.0;
    st[2] = 2.0 * st[3] / 3.0;
    st[8] = 0.5 * (st[7] + st[9]);
    st[10] = 0.5 * (st[9] + st[11]);
    for i in 1..RINGS {
        if st[i] < st[i - 1] + gap {
            st[i] = st[i - 1] + gap;
        }
    }
    // Landmarks crowded towards the tip (a short muzzle, large eyes) would push the stations past
    // the head's end: the stations are pulled in proportionally, keeping their order.
    let mut adjusted = false;
    if st[RINGS - 1] > total {
        let k = total / st[RINGS - 1];
        for s in st.iter_mut() {
            *s *= k;
        }
        adjusted = true;
    }
    if !(total > 0.0) || st.iter().any(|s| !s.is_finite()) {
        return Err(err("the eye, mouth and nose landmarks do not fit along the head"));
    }
    let mut rings = Rings { centers: Vec::new(), tangents: Vec::new(), ups: Vec::new() };
    for (i, &s) in st.iter().enumerate() {
        let t = if i == 0 { seam.normal } else { curve.tangent(s) };
        let t = (t - x * t.dot(x)).try_normalize().unwrap_or(y);
        rings.centers.push(if i == 0 { seam.origin } else { curve.at(s) });
        rings.tangents.push(t);
        rings.ups.push(t.cross(x).normalize());
    }

    // ------------------------------------------------------------ topology
    let mut faces_k: Vec<Vec<Key>> = Vec::new();
    let grid = |i: usize, j: usize, jaw: bool| -> Key {
        if jaw && on_slit(i, j) {
            Key::Lower(i as u8, j as u8)
        } else {
            Key::Grid(i as u8, j as u8)
        }
    };
    for i in 0..RINGS - 1 {
        for c in 0..COLS {
            if block_face(i, c) {
                continue;
            }
            let jaw = jaw_face(i, c);
            let c1 = (c + 1) % COLS;
            faces_k.push(vec![grid(i, c, jaw), grid(i, c1, jaw), grid(i + 1, c1, jaw), grid(i + 1, c, jaw)]);
        }
    }
    // Eyes.
    for side in 0..2u8 {
        let boundary: Vec<Key> = BLOCK
            .iter()
            .map(|&(r, c)| {
                let k = Key::Grid(r as u8, c as u8);
                if side == 0 {
                    k
                } else {
                    k.mirror()
                }
            })
            .collect();
        let mut loops: Vec<Vec<Key>> = vec![boundary];
        for l in [SOCKET, CREASE, RIM, SACK] {
            loops.push((0..16u8).map(|k| Key::Loop(side, l, k)).collect());
        }
        for w in loops.windows(2) {
            for k in 0..16 {
                let k1 = (k + 1) % 16;
                faces_k.push(vec![w[0][k], w[0][k1], w[1][k1], w[1][k]]);
            }
        }
        let back = |p: usize, q: usize| -> Key {
            match block_boundary_index(p, q) {
                Some(k) => Key::Loop(side, SACK, k as u8),
                None => Key::Back(side, p as u8, q as u8),
            }
        };
        for p in 0..4 {
            for q in 0..4 {
                faces_k.push(vec![back(p, q), back(p, q + 1), back(p + 1, q + 1), back(p + 1, q)]);
            }
        }
    }
    // Nose cap.
    for p in 0..5 {
        for q in 0..5 {
            faces_k.push(vec![cap_key(p, q), cap_key(p + 1, q), cap_key(p + 1, q + 1), cap_key(p, q + 1)]);
        }
    }
    // Mouth pocket: rows from the right corner (m = −6) to the left corner (m = 6).
    let corner = |m: i8| Key::Grid(CORNER_RING as u8, if m > 0 { SLIT_COL } else { mirror_col(SLIT_COL) } as u8);
    let lip_row = |lower: bool| -> Vec<Key> {
        (-6i8..=6)
            .map(|m| {
                if m.abs() == 6 {
                    return corner(m);
                }
                let (i, j) = PATH[m.unsigned_abs() as usize];
                let j = if m < 0 { mirror_col(j) } else { j };
                if lower {
                    Key::Lower(i as u8, j as u8)
                } else {
                    Key::Grid(i as u8, j as u8)
                }
            })
            .collect()
    };
    let pocket_row = |r: u8| -> Vec<Key> { (-6i8..=6).map(|m| if m.abs() == 6 { corner(m) } else { Key::Pocket(r, m) }).collect() };
    let rows = [lip_row(false), pocket_row(0), pocket_row(1), pocket_row(2), lip_row(true)];
    for w in rows.windows(2) {
        let (r0, r1) = (&w[0], &w[1]);
        faces_k.push(vec![r0[0], r0[1], r1[1]]);
        for k in 1..11 {
            faces_k.push(vec![r0[k], r0[k + 1], r1[k + 1], r1[k]]);
        }
        faces_k.push(vec![r0[11], r0[12], r1[11]]);
    }

    // Index keys in sorted order.
    let keyset: BTreeSet<Key> = faces_k.iter().flatten().copied().collect();
    let keys: Vec<Key> = keyset.iter().copied().collect();
    let index: BTreeMap<Key, u32> = keys.iter().enumerate().map(|(i, k)| (*k, i as u32)).collect();
    let id = |k: Key| index[&k];
    let mut faces: Vec<Vec<u32>> = faces_k.iter().map(|f| f.iter().map(|k| id(*k)).collect()).collect();
    let mirror: Vec<u32> = keys.iter().map(|k| index.get(&k.mirror()).copied().unwrap_or(index[k])).collect();
    orient_consistently(&mut faces)?;

    // ------------------------------------------------------------ positions (head coordinates)
    let mut own = vec![0.0f32; proj.node_count()];
    let mut h: BTreeMap<Key, Vec3> = BTreeMap::new();
    let reach = (tip - seam.origin).length() * 1.3;
    let mut projected = 0usize;
    let mut missed = 0usize;
    let mut radius_prev: Vec<f32> = vec![0.0; COLS];
    for i in 0..RINGS {
        let c = rings.centers[i];
        for j in 0..=BOTTOM {
            if in_block_interior(i, j) {
                continue;
            }
            let k = Key::Grid(i as u8, j as u8);
            if !index.contains_key(&k) {
                continue;
            }
            let phi = 2.0 * PI * j as f32 / COLS as f32;
            let d = rings.ups[i] * phi.cos() + x * phi.sin();
            let len = if i == 0 { seam.reach } else { reach };
            projected += 1;
            let r = match ray_outermost(proj, &mut own, c, d, len) {
                Some(r) => r,
                None => {
                    missed += 1;
                    if radius_prev[j] > 0.0 {
                        radius_prev[j]
                    } else {
                        0.5 * len
                    }
                }
            };
            // The tip rings never flare past the ring behind them: no overhanging nose lobe.
            let r = if i >= RINGS - 2 && radius_prev[j] > 0.0 { r.min(radius_prev[j]) } else { r };
            radius_prev[j] = r;
            h.insert(k, frame.to_head(c + d * r));
        }
    }
    // Nose cap interior.
    let c11 = rings.centers[RINGS - 1];
    // The cap is centred on the muzzle axis.
    let t11 = rings.tangents[RINGS - 1];
    // The muzzle tip is a smooth dome over ring 11 around the muzzle axis, its apex where the
    // head field ends along the axis. The nose pad is the cap's inner square: half the ring's
    // width, raised into the upper part of the tip and standing a little proud of the dome, so
    // its silhouette shows from the side. Its outline is a crease loop.
    let ring11_pts: Vec<Vec3> = (0..COLS)
        .map(|j| {
            let jl = if j > BOTTOM { mirror_col(j) } else { j };
            let p = h.get(&Key::Grid((RINGS - 1) as u8, jl as u8)).copied().unwrap_or(Vec3::ZERO);
            if j > BOTTOM {
                Vec3::new(-p.x, p.y, p.z)
            } else {
                p
            }
        })
        .collect();
    let ring11 = |j: usize| ring11_pts[j % COLS];
    let c11_h = frame.to_head(c11);
    let t11_h = frame.to_head(c11 + t11) - c11_h;
    let in_plane = |p: Vec3| {
        let d = p - c11_h;
        d - t11_h * d.dot(t11_h)
    };
    let mean_r = (0..COLS).map(|j| in_plane(ring11(j)).length()).sum::<f32>() / COLS as f32;
    // A large nose pad (its mass broader than the usual share of the muzzle tip) spreads the pad
    // wider and stands it further proud.
    let pad_scale = nose_pad_scale(head, thrum_gen_design::face::art_value(&graph.art, "nose", "width").is_some());
    let reach_tip = ray_outermost(proj, &mut own, c11, t11, reach).unwrap_or(0.6 * mean_r);
    let apex = reach_tip.clamp(0.3 * mean_r, 1.1 * mean_r);
    let up_pad = (Vec3::Z - t11_h * t11_h.z).try_normalize().unwrap_or(Vec3::Z);
    // The pad rises towards the nose landmark, within the upper part of the tip.
    let raise = (in_plane(frame.to_head(inp.nose)).dot(up_pad) / mean_r.max(1.0e-6)).clamp(PAD_RAISE_MIN, PAD_RAISE_MAX);
    let dome = |planar: Vec3| {
        let rho = (planar.length() / mean_r.max(1.0e-6)).min(1.0);
        apex * (1.0 - rho * rho).max(0.0).sqrt()
    };
    // The face vocabulary's pad outline (`nose.shape`: oval to heart, `nose.top_notch`) and dome
    // (`nose.roundness`), when the anatomy set them.
    let fv = |k: &str, n: &str| thrum_gen_design::face::art_value(&graph.art, k, n);
    let (pad_shape, pad_notch, pad_round) = (fv("nose", "shape"), fv("nose", "top_notch"), fv("nose", "roundness"));
    for p in 1..5 {
        for q in 1..=p.min(4) {
            let (mut xd, mut yd) = ((p as f32 - q as f32) / 5.0, 1.0 - (p + q) as f32 / 5.0);
            if let Some(h) = pad_shape {
                // Heart / triangle: wide at the top, narrowing to the bottom.
                xd *= 1.0 + 0.45 * h * (yd / 0.6);
            }
            if let (Some(nt), true) = (pad_notch, p == 1 && q == 1) {
                // The top vertex dips between the two lobes.
                yd -= 0.3 * nt;
            }
            let rr = (xd.abs() + yd.abs()).clamp(0.0, 1.0);
            // Column position of this direction (0 at the top, towards +X).
            let a = xd.atan2(yd).rem_euclid(2.0 * PI);
            let cj = a / (2.0 * PI) * COLS as f32;
            let (j0, w) = (cj.floor() as usize % COLS, cj - cj.floor());
            let edge = in_plane(ring11(j0)).lerp(in_plane(ring11((j0 + 1) % COLS)), w);
            projected += 1;
            let planar = edge * (PAD_HALF_WIDTH * pad_scale * rr / 0.6) + up_pad * (raise * mean_r);
            let mut pt = c11_h + planar + t11_h * (dome(planar) + PAD_PROUD * pad_scale * pad_scale * mean_r);
            if let Some(r) = pad_round {
                // A rounder pad face bulges at its centre; a flatter one settles back.
                pt += t11_h * ((r - 0.5) * 0.3 * PAD_PROUD * 4.0 * mean_r * (1.0 - (rr / 0.6).min(1.0).powi(2)));
            }
            h.insert(Key::Cap(p as u8, q as u8), pt);
        }
    }

    // Eyes (left; the right side is mirrored).
    let ce = inp.eye_center;
    let g = inp.gaze.try_normalize().unwrap_or(x);
    let tp = (rings.tangents[EYE_RING] - g * rings.tangents[EYE_RING].dot(g)).try_normalize().unwrap_or(y);
    let up = rings.ups[EYE_RING] - g * rings.ups[EYE_RING].dot(g);
    let up = (up - tp * up.dot(tp)).try_normalize().unwrap_or(z);
    // The lids hug the eyeball in an almond showing about two thirds of its front disc.
    // The rest closures may exceed 1 (a lid the vocabulary shuts further than the species does).
    let alpha_up = 1.0 + (0.45 - 1.0) * inp.closure_upper.clamp(0.0, 1.0 / 0.55);
    let alpha_lo = 0.9 + (0.5 - 0.9) * inp.closure_lower.clamp(0.0, 2.25);
    let alpha_h = 1.1f32;
    // The lid margin's outline from the face vocabulary (lid arcs and peak, canthi, tilt, sag), the
    // legacy almond when the anatomy set none of them.
    let shape = thrum_gen_design::face::EyeShape::from_art(&graph.art, alpha_up, alpha_lo, alpha_h);
    let fv = |k: &str, n: &str| thrum_gen_design::face::art_value(&graph.art, k, n);
    let (crease_up, thick_up, thick_lo, overhang) =
        (fv("lid.upper", "crease_height"), fv("lid.upper", "thickness"), fv("lid.lower", "thickness"), fv("lid.upper", "overhang"));
    let (socket_rim, socket_depth) = (fv("socket", "rim"), fv("socket", "depth"));
    let psi: Vec<f32> = BLOCK.iter().map(|&(r, c)| (-(c as f32 - 4.0)).atan2(r as f32 - EYE_RING as f32)).collect();
    let dir_at = |alpha: f32, ps: f32| -> Vec3 {
        let t = (tp * ps.cos() + up * ps.sin()).normalize();
        g * alpha.cos() + t * alpha.sin()
    };
    let aperture = |ps: f32| -> f32 {
        let s = ps.sin();
        let v = if s >= 0.0 { alpha_up } else { alpha_lo };
        alpha_h * ps.cos() * ps.cos() + v * s * s
    };
    for k in 0..16 {
        let (a, pk) = if shape.is_legacy() { (aperture(psi[k]), psi[k]) } else { shape.rim(psi[k]) };
        let upper = psi[k].sin() > 0.0;
        let rim = ce + dir_at(a, pk) * (1.01 * r_eye);
        // The lid crease hugs the eyeball and the socket opens just beyond it, so no ring of
        // socket shows between the lid and the eye.
        let crease_a = match (upper, crease_up) {
            (true, Some(c)) => a + c,
            _ => a + 0.3,
        };
        let thick = if upper { thick_up } else { thick_lo };
        let mut crease_r = thick.map_or(LID_CREASE, |t| 1.0 + t);
        if let (true, Some(o)) = (upper, overhang) {
            // The fold of the upper lid stands out over the eye, most at the top.
            crease_r += o * psi[k].sin().powi(2);
        }
        let crease = ce + dir_at(crease_a, pk) * (crease_r * r_eye);
        let socket_a = socket_depth.map_or(a + 0.75, |d| a + d);
        let socket_min = socket_rim.map_or(SOCKET_MIN, |r| 1.0 + r).max(crease_r + 0.02);
        let mut socket = project(proj, ce + dir_at(socket_a, pk) * (SOCKET_REACH * r_eye), 6, &mut own);
        if (socket - ce).length() < socket_min * r_eye {
            socket = ce + (socket - ce).try_normalize().unwrap_or(g) * (socket_min * r_eye);
        }
        let a_s = 0.5 * (a + PI);
        let sack = ce + dir_at(a_s, pk) * (1.04 * r_eye);
        for (l, p) in [(SOCKET, socket), (CREASE, crease), (RIM, rim), (SACK, sack)] {
            h.insert(Key::Loop(0, l, k as u8), frame.to_head(p));
        }
    }
    let a_back = 0.5 * (aperture(0.0) + PI);
    for p in 1..4usize {
        for q in 1..4usize {
            let (dr, dc) = (p as f32 - 2.0, q as f32 - 2.0);
            let lam = dr.abs().max(dc.abs()) / 2.0;
            let ang = PI - (PI - a_back) * lam;
            let ps = (-dc).atan2(dr);
            let d = if lam == 0.0 { -g } else { dir_at(ang, ps) };
            h.insert(Key::Back(0, p as u8, q as u8), frame.to_head(ce + d * (1.05 * r_eye)));
        }
    }

    // Mouth: the lip line on the head surface from the front midline to the corner, lips as
    // rounded rolls (outer edge, inner edge turning into the pocket), the upper lip a little
    // over the lower, thinning towards the corner so the corner is smooth.
    //
    // Lip vertices sit at the stations of their own rings (ring 9 for the front of the line,
    // rings 8 and 7 along the side), so the lip line never runs ahead of or behind the grid
    // vertices around it; only the curve's lateral and vertical course comes from the landmarks.
    let on_surface = |p: Vec3, own: &mut [f32]| frame.to_head(project(proj, frame.to_world(p), 8, own));
    let mut c_h = on_surface(frame.to_head(inp.corner), &mut own);
    let mut f_h = on_surface(frame.to_head(inp.lip_front), &mut own);
    f_h.x = 0.0;
    // The corner belongs to ring 6, whose station is bounded by the eye. A corner landmark well
    // behind that station (a long muzzle) would stretch and twist the faces beside the corner;
    // the corner then moves forward along the lip line to the ring.
    let y6 = frame.to_head(rings.centers[CORNER_RING]).y;
    if y6 > c_h.y + 0.5 * de && f_h.y > y6 {
        let k0 = Vec3::new(0.9 * c_h.x, f_h.y, f_h.z + 0.5 * (c_h.z - f_h.z));
        let b0 = |u: f32| f_h * ((1.0 - u) * (1.0 - u)) + k0 * (2.0 * u * (1.0 - u)) + c_h * (u * u);
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..30 {
            let mid = 0.5 * (lo + hi);
            if b0(mid).y > y6 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        c_h = on_surface(b0(0.5 * (lo + hi)), &mut own);
    }
    // A corner above the front of the line is a smile: the line stays low under the nose and
    // turns up into the corners (a curve that is concave upward).
    // The rest curve of the line: the vocabulary's `mouth.line.curve` when set (a smile turns the
    // line up into the corners, a frown arches it), else from where the corners sit.
    let rise = match fv("mouth.line", "curve") {
        Some(c) if c >= 0.0 => 0.5 - 0.35 * c.min(1.0),
        Some(c) => 0.5 - 0.5 * c.max(-1.0),
        None if c_h.z > f_h.z => 0.15,
        None => 0.5,
    };
    let kctl = Vec3::new(0.9 * c_h.x, f_h.y, f_h.z + rise * (c_h.z - f_h.z));
    let bez = |u: f32| f_h * ((1.0 - u) * (1.0 - u)) + kctl * (2.0 * u * (1.0 - u)) + c_h * (u * u);
    // The curve's y falls monotonically from the front to the corner; find where it crosses `y`.
    let u_at = |y: f32| -> f32 {
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..30 {
            let mid = 0.5 * (lo + hi);
            if bez(mid).y > y {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    };
    let ring_y = |i: usize| frame.to_head(rings.centers[i]).y;
    let u3 = u_at(ring_y(FRONT_RING)).clamp(0.2, 0.7);
    let u4 = u_at(ring_y(FRONT_RING - 1)).clamp(u3 + 0.06, 0.88);
    let u5 = u_at(ring_y(FRONT_RING - 2)).clamp(u4 + 0.06, 0.94);
    let q3 = bez(u3);
    let span = (c_h - f_h).length();
    // Skull height for the lips' own units, from the anatomy's resolved face values.
    let hh = match (graph.face.get("skull.width"), graph.face.get("skull.height")) {
        (Some(w), Some(h)) => w * h,
        _ => span,
    };
    let front_drop = fv("mouth.line", "front_drop");
    let lip_gap = 0.07 * span;
    let eps = 0.01 * proj.cell_size().max(1.0e-4);
    let (lip_overhang, lower_visible, lower_full) = (fv("lip.upper", "overhang"), fv("lip.lower", "visible"), fv("lip.lower", "fullness"));
    let pocket = fv("mouth.interior", "depth");
    let mut lip: Vec<Vec3> = Vec::with_capacity(7);
    for m in 0..7usize {
        let q = match m {
            0 => f_h,
            1 | 2 => {
                // Around the front of ring 9, from the midline to the side.
                let t = m as f32 / 3.0;
                Vec3::new(q3.x * (0.5 * PI * t).sin(), f_h.y + (q3.y - f_h.y) * t * t, f_h.z + (q3.z - f_h.z) * t * t)
            }
            3 => q3,
            4 => bez(u4),
            5 => bez(u5),
            _ => c_h,
        };
        let mut q = if m == 0 || m == 6 { q } else { on_surface(q, &mut own) };
        if let Some(d) = front_drop {
            // The "w" under the nose: the line rises at the philtrum and dips beside it.
            q.z += d * span * [0.03, -0.09, -0.05, -0.015, 0.0, 0.0, 0.0][m];
        }
        lip.push(q);
    }
    lip[0].x = 0.0;
    let zh = Vec3::Z;
    // Inside the head with a margin, for the pocket.
    let margin = 0.08 * span;
    let inside = |p: Vec3, own: &mut [f32]| proj.eval(frame.to_world(p), own) < -margin;
    // Smallest distance along `dir` from `from` (up to `limit`) at which the head is safely inside.
    let depth_inside = |from: Vec3, dir: Vec3, limit: f32, own: &mut [f32]| -> f32 {
        const STEPS: usize = 24;
        (0..=STEPS).map(|k| limit * k as f32 / STEPS as f32).find(|&t| inside(from + dir * t, own)).unwrap_or(limit)
    };
    for m in 0..6usize {
        let (i, j) = PATH[m];
        let p = lip[m];
        // Lips thin towards the corner but keep a third of their size next to it.
        let w = 0.35 + 0.65 * (1.0 - (m as f32 / 6.0).powi(2));
        let pw = frame.to_world(p);
        let gw = proj.gradient_central(pw, eps, &mut own).normalize_or_zero();
        let mut n = frame.to_head(pw + gw) - p;
        if m == 0 {
            n.x = 0.0;
        }
        let n = n.try_normalize().unwrap_or(Vec3::Y);
        // Inward: towards the head's centre curve, which lies inside the muzzle.
        let cc = frame.to_head(curve.at(curve.closest(pw)));
        let toward = cc - p;
        let dist = toward.length();
        let inward = toward.try_normalize().unwrap_or(-n);
        let g = lip_gap * w;
        // Closed at rest: the outer lip edges meet on the lip line (a hair apart so they stay
        // distinct vertices), the upper one standing a little proud of the lower.
        let seal = 0.004 * span;
        let mut upper = p + zh * (0.5 * seal) + n * (0.012 * span * (1.0 - (m as f32 / 6.0).powi(2)));
        let mut lower = p - zh * (0.5 * seal);
        let taper = 1.0 - (m as f32 / 6.0).powi(2);
        if let Some(o) = lip_overhang {
            // The upper lip (the flews) hangs over the lower and a little forward of it.
            upper += (n * 0.5 - zh) * (o * hh * taper);
        }
        if let Some(v) = lower_visible {
            // The lower lip shows: it rolls out and down from under the upper.
            lower += (n * 0.6 - zh) * (v * 0.05 * span * taper);
        }
        if let Some(fl) = lower_full {
            lower += n * (fl * 0.04 * span * taper);
        }
        // Pocket rows at fractions of the way to the centre curve, pushed deeper where the
        // muzzle is thin until they are inside the head, and kept in order: the middle row is
        // always behind both inner lip edges.
        // The pocket stays deep up to the corner, so the faces closing it at the corner run into
        // the head instead of making slivers on the surface.
        let wd = 0.6 + 0.4 * (1.0 - (m as f32 / 6.0).powi(2));
        let want = pocket.unwrap_or(0.35) * dist * wd;
        let lim = 0.8 * dist;
        let o0 = zh * (0.6 * g);
        let o2 = -zh * (0.6 * g);
        let t0 = (0.4 * want).max(depth_inside(p + o0, inward, lim, &mut own)).min(lim);
        let t2 = (0.4 * want).max(depth_inside(p + o2, inward, lim, &mut own)).min(lim);
        let t1 = want.max(depth_inside(p, inward, lim, &mut own)).max(1.25 * t0.max(t2)).min(0.9 * dist);
        h.insert(Key::Grid(i as u8, j as u8), upper);
        h.insert(Key::Lower(i as u8, j as u8), lower);
        h.insert(Key::Pocket(0, m as i8), p + o0 + inward * t0);
        h.insert(Key::Pocket(1, m as i8), p + inward * t1);
        h.insert(Key::Pocket(2, m as i8), p + o2 + inward * t2);
    }
    h.insert(Key::Grid(CORNER_RING as u8, SLIT_COL as u8), c_h);
    // Keep every vertex that is not part of the eye's own loops clear of the eyeball.
    let ce_h = frame.to_head(ce);
    for (k, p) in h.iter_mut() {
        if matches!(k, Key::Loop(_, l, _) if *l != SOCKET) || matches!(k, Key::Back(..)) {
            continue;
        }
        let d = *p - ce_h;
        if d.length() < 1.15 * r_eye {
            *p = ce_h + d.try_normalize().unwrap_or(Vec3::X) * (1.15 * r_eye);
        }
    }
    // Midline exactly on the plane x = 0, then mirror.
    for (k, p) in h.iter_mut() {
        if k.on_midline() {
            p.x = 0.0;
        }
    }
    let mut positions = vec![Vec3::ZERO; keys.len()];
    for (vi, k) in keys.iter().enumerate() {
        let hp = if k.is_primary() { h.get(k).copied() } else { h.get(&k.mirror()).map(|p| Vec3::new(-p.x, p.y, p.z)) };
        let hp = hp.ok_or_else(|| err(&format!("cage vertex {k:?} has no position")))?;
        positions[vi] = frame.to_world(hp);
    }

    // Outward orientation: the volume enclosed by the cage, closed at the neck by a fan around
    // the seam centre, must be positive.
    let mut directed: BTreeSet<(u32, u32)> = BTreeSet::new();
    for f in &faces {
        for i in 0..f.len() {
            directed.insert((f[i], f[(i + 1) % f.len()]));
        }
    }
    let rel = |v: u32| (positions[v as usize] - seam.origin).as_dvec3();
    let mut volume = 0.0f64;
    for f in &faces {
        for i in 1..f.len() - 1 {
            volume += rel(f[0]).dot(rel(f[i]).cross(rel(f[i + 1])));
        }
    }
    if volume < 0.0 {
        for f in faces.iter_mut() {
            f.reverse();
        }
    }
    let open_edges = directed.iter().filter(|(a, b)| !directed.contains(&(*b, *a))).count();
    if open_edges != COLS {
        return Err(err("the cage is open somewhere other than the neck"));
    }

    // ------------------------------------------------------------ attributes
    let mut creases: BTreeMap<(u32, u32), f32> = BTreeMap::new();
    let mut crease = |a: Key, b: Key, s: f32| {
        let (ia, ib) = (id(a), id(b));
        creases.insert((ia.min(ib), ia.max(ib)), s);
    };
    for side in 0..2u8 {
        for k in 0..16u8 {
            crease(Key::Loop(side, RIM, k), Key::Loop(side, RIM, (k + 1) % 16), 2.0);
        }
    }
    // The lip line is semi-sharp and stops short of the corners, which stay smooth.
    for row in [&rows[0], &rows[4]] {
        for w in row.windows(2) {
            crease(w[0], w[1], 2.0);
        }
    }
    for t in 1..4u8 {
        crease(Key::Cap(t, 1), Key::Cap(t + 1, 1), 1.0);
        crease(Key::Cap(t, 4), Key::Cap(t + 1, 4), 1.0);
        crease(Key::Cap(1, t), Key::Cap(1, t + 1), 1.0);
        crease(Key::Cap(4, t), Key::Cap(4, t + 1), 1.0);
    }

    let zones: Vec<&'static str> = keys.iter().map(|k| zone_of(*k)).collect();
    let class: Vec<VClass> = keys
        .iter()
        .map(|k| match *k {
            Key::Loop(s, RIM, _) => VClass::Rim(s),
            Key::Loop(s, SACK, _) | Key::Back(s, ..) => VClass::Sack(s),
            // The socket loop lies on the face and is re-projected with it.
            Key::Loop(_, SOCKET, _) => VClass::Free,
            Key::Loop(..) | Key::Pocket(..) | Key::Lower(..) => VClass::Fixed,
            Key::Grid(0, _) => VClass::Neck,
            Key::Grid(i, j) if i as usize == CORNER_RING && (j as usize == SLIT_COL || j as usize == mirror_col(SLIT_COL)) => VClass::Surface,
            Key::Grid(i, j) if on_slit(i as usize, j as usize) => VClass::Fixed,
            Key::Grid(i, _) if i as usize >= FRONT_RING => VClass::Tip,
            Key::Cap(..) => VClass::Pad,
            _ => VClass::Free,
        })
        .collect();
    let flow: Vec<Vec3> = keys
        .iter()
        .map(|k| match *k {
            Key::Grid(i, _) | Key::Lower(i, _) => rings.tangents[i as usize],
            Key::Loop(..) | Key::Back(..) => rings.tangents[EYE_RING],
            Key::Pocket(..) => rings.tangents[8],
            Key::Cap(..) | Key::Front(..) | Key::Nose(..) | Key::Nostril(..) | Key::Mouth(..) => rings.tangents[RINGS - 1],
        })
        .collect();

    // UV layout.
    let mut uvs: Vec<[f32; 2]> = keys.iter().map(|k| layout_uv(*k)).collect();
    let area: f64 = faces
        .iter()
        .map(|f| {
            (0..f.len())
                .map(|i| {
                    let (a, b) = (uvs[f[i] as usize], uvs[f[(i + 1) % f.len()] as usize]);
                    a[0] as f64 * b[1] as f64 - b[0] as f64 * a[1] as f64
                })
                .sum::<f64>()
        })
        .sum();
    let uv_flipped = area < 0.0;
    if uv_flipped {
        for uv in uvs.iter_mut() {
            uv[0] = 1.0 - uv[0];
        }
    }

    let eyes = [(ce, r_eye), (frame.to_world(Vec3::new(-ce_h.x, ce_h.y, ce_h.z)), r_eye)];
    let lip_pairs: Vec<(u32, u32)> = keys
        .iter()
        .filter_map(|k| match *k {
            Key::Lower(i, j) => index.get(&Key::Grid(i, j)).map(|&u| (u, index[k])),
            _ => None,
        })
        .collect();
    let groups = build_groups(&keys, &index);
    // The jaw opens about a lateral axis on the midline behind the mouth corners, at their
    // height, so the front of the lower lip drops rather than swinging forward. (The jaw bone's
    // own start can sit high in the skull, which turns opening into a forward slide.)
    let jaw_hinge = frame.to_world(Vec3::new(0.0, c_h.y - (2.0 * r_eye).max(0.35 * span), c_h.z));
    Ok(Cage {
        positions,
        faces,
        creases,
        mirror,
        uvs,
        zones,
        groups,
        class,
        flow,
        frame,
        eyes,
        seam,
        ring0_up: rings.ups[0],
        uv_flipped,
        projected,
        missed,
        keys,
        eye_gaze: g,
        eye_up: up,
        aperture: [alpha_up, alpha_lo, alpha_h],
        jaw_hinge,
        tip_axis: (rings.centers[FRONT_RING], rings.centers[RINGS - 1]),
        lip_pairs,
        adjusted,
        id: CAGE_ID,
        lower_lip: (0..6).filter_map(|m| index.get(&Key::Lower(PATH[m].0 as u8, PATH[m].1 as u8)).copied()).collect(),
        sculpt: None,
        mouth: None,
    })
}

/// Make the winding of all faces agree across shared edges; fails on non-manifold or non-orientable input.
pub(crate) fn orient_consistently(faces: &mut [Vec<u32>]) -> Result<()> {
    let mut edges: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
    for (fi, f) in faces.iter().enumerate() {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            edges.entry((a.min(b), a.max(b))).or_default().push(fi);
        }
    }
    if edges.values().any(|v| v.len() > 2) {
        return Err(OntogenError::new("mesh.head_cage", "the cage topology is not a manifold"));
    }
    let directed = |f: &Vec<u32>, a: u32, b: u32| (0..f.len()).any(|i| f[i] == a && f[(i + 1) % f.len()] == b);
    let mut done = vec![false; faces.len()];
    for s in 0..faces.len() {
        if done[s] {
            continue;
        }
        done[s] = true;
        let mut queue = VecDeque::from([s]);
        while let Some(fi) = queue.pop_front() {
            let f = faces[fi].clone();
            for i in 0..f.len() {
                let (a, b) = (f[i], f[(i + 1) % f.len()]);
                for &g in &edges[&(a.min(b), a.max(b))] {
                    if g == fi {
                        continue;
                    }
                    let same = directed(&faces[g], a, b);
                    if done[g] {
                        if same {
                            return Err(OntogenError::new("mesh.head_cage", "the cage topology is not orientable"));
                        }
                        continue;
                    }
                    if same {
                        faces[g].reverse();
                    }
                    done[g] = true;
                    queue.push_back(g);
                }
            }
        }
    }
    Ok(())
}

fn zone_of(k: Key) -> &'static str {
    match k {
        Key::Grid(i, j) => {
            let (i, j) = (i as usize, j as usize);
            let jl = if j > BOTTOM { mirror_col(j) } else { j };
            if on_slit(i, j) || (i == CORNER_RING && jl == SLIT_COL) {
                "lips"
            } else if i <= 1 {
                "neck"
            } else if jaw_interior(i, j) || i >= 8 {
                "muzzle"
            } else if jl <= 2 && i <= 6 {
                "crown"
            } else {
                "face"
            }
        }
        Key::Lower(..) => "lips",
        Key::Loop(_, SOCKET, _) => "face",
        Key::Loop(..) | Key::Back(..) => "eyelid",
        Key::Pocket(..) => "mouth",
        Key::Cap(..) | Key::Front(..) | Key::Nose(..) | Key::Nostril(..) | Key::Mouth(..) => "nose",
    }
}

fn uv_grid(ri: f32, cj: f32) -> [f32; 2] {
    let phi = 2.0 * PI * cj / COLS as f32;
    let rho = 0.48 - 0.35 * ri / (RINGS - 1) as f32;
    [0.5 + rho * phi.sin(), 0.5 - rho * phi.cos()]
}

fn scale_uv(c: [f32; 2], p: [f32; 2], s: f32) -> [f32; 2] {
    [c[0] + (p[0] - c[0]) * s, c[1] + (p[1] - c[1]) * s]
}

/// Fixed UV layout: the face as one disc seen from the front, nose at the centre, neck ring on
/// the rim; eyes and mouth as concentric loops. Identical for every individual.
fn layout_uv(k: Key) -> [f32; 2] {
    if !k.is_primary() {
        let p = layout_uv(k.mirror());
        return [1.0 - p[0], p[1]];
    }
    let jaw_anchor = uv_grid(CORNER_RING as f32, BOTTOM as f32);
    let mut uv = match k {
        Key::Grid(i, j) => {
            let uv = uv_grid(i as f32, j as f32);
            if jaw_interior(i as usize, j as usize) {
                scale_uv(jaw_anchor, uv, 0.72)
            } else {
                uv
            }
        }
        Key::Lower(i, j) => scale_uv(jaw_anchor, uv_grid(i as f32, j as f32), 0.72),
        Key::Pocket(r, m) => {
            let (i, j) = PATH[m as usize];
            let upper = uv_grid(i as f32, j as f32);
            let lower = scale_uv(jaw_anchor, upper, 0.72);
            let t = 0.25 * (r as f32 + 1.0);
            [upper[0] + (lower[0] - upper[0]) * t, upper[1] + (lower[1] - upper[1]) * t]
        }
        Key::Loop(_, l, kk) => {
            let (r, c) = BLOCK[kk as usize];
            let center = uv_grid(EYE_RING as f32, 4.0);
            let s = [0.72, 0.5, 0.36, 0.22][l as usize];
            scale_uv(center, uv_grid(r as f32, c as f32), s)
        }
        Key::Back(_, p, q) => {
            let center = uv_grid(EYE_RING as f32, 4.0);
            scale_uv(center, uv_grid((BLOCK_R0 + p as usize) as f32, (BLOCK_C0 + q as usize) as f32), 0.1)
        }
        Key::Cap(p, q) => {
            let (xd, yd) = ((p as f32 - q as f32) / 5.0, 1.0 - (p + q) as f32 / 5.0);
            let a = xd.atan2(yd);
            let rho = (0.48 - 0.35) * (xd.abs() + yd.abs());
            [0.5 + rho * a.sin(), 0.5 - rho * a.cos()]
        }
        // Face-cage keys never occur in `head.v1`.
        Key::Front(..) | Key::Nose(..) | Key::Nostril(..) | Key::Mouth(..) => [0.5, 0.5],
    };
    if k.on_midline() {
        uv[0] = 0.5;
    }
    uv
}

/// Named weighted groups on cage vertices; left groups are mirrored exactly to the right.
fn build_groups(keys: &[Key], index: &BTreeMap<Key, u32>) -> BTreeMap<String, Vec<(u32, f32)>> {
    let mut g: BTreeMap<String, BTreeMap<u32, f32>> = BTreeMap::new();
    let mut set = |name: &str, k: Key, w: f32| {
        if let Some(&i) = index.get(&k) {
            if w > 0.0 {
                let e = g.entry(name.to_string()).or_default().entry(i).or_insert(0.0);
                *e = e.max(w.min(1.0));
            }
        }
    };
    let psi: Vec<f32> = BLOCK.iter().map(|&(r, c)| (-(c as f32 - 4.0)).atan2(r as f32 - EYE_RING as f32)).collect();
    for (side, name) in [(0u8, "left"), (1u8, "right")] {
        for k in 0..16u8 {
            let s = psi[k as usize].sin();
            let (wu, wl) = ((2.0 * s).clamp(0.0, 1.0), (-2.0 * s).clamp(0.0, 1.0));
            for (lp, f) in [(RIM, 1.0), (CREASE, 0.5), (SOCKET, 0.15)] {
                set(&format!("lid.upper.{name}"), Key::Loop(side, lp, k), wu * f);
                set(&format!("lid.lower.{name}"), Key::Loop(side, lp, k), wl * f);
            }
        }
    }
    // Lips, jaw and nose follow the topology (symmetric by construction). The jaw weight falls
    // smoothly from the front of the mouth (ring 9) to nothing at the corners' ring, so opening
    // the jaw never pulls neighbouring vertices with very different rotations.
    let jw = |i: usize| -> f32 {
        let d = (FRONT_RING as f32 - i as f32) / (FRONT_RING - CORNER_RING) as f32;
        (1.0 - d * d).clamp(0.0, 1.0)
    };
    let corners = [Key::Grid(CORNER_RING as u8, SLIT_COL as u8), Key::Grid(CORNER_RING as u8, mirror_col(SLIT_COL) as u8)];
    for m in -5i8..=5 {
        let (i, j) = PATH[m.unsigned_abs() as usize];
        let j = if m < 0 { mirror_col(j) } else { j } as u8;
        set("lip.upper", Key::Grid(i as u8, j), 1.0);
        set("lip.lower", Key::Lower(i as u8, j), 1.0);
        set("jaw", Key::Lower(i as u8, j), jw(i));
        set("lip.upper", Key::Pocket(0, m), 0.7);
        set("lip.upper", Key::Pocket(1, m), 0.35);
        set("lip.lower", Key::Pocket(2, m), 0.7);
        set("lip.lower", Key::Pocket(1, m), 0.35);
        set("jaw", Key::Pocket(2, m), jw(i));
        set("jaw", Key::Pocket(1, m), 0.5 * jw(i));
        // Upper neighbours of the lip line.
        let above = if i == FRONT_RING { Key::Grid(i as u8 + 1, j) } else { Key::Grid(i as u8, if m < 0 { j + 1 } else { j - 1 }) };
        set("lip.upper", above, 0.4);
    }
    for c in corners {
        set("lip.upper", c, 0.5);
        set("lip.lower", c, 0.5);
    }
    for i in 0..RINGS {
        for j in SLIT_COL + 1..mirror_col(SLIT_COL) {
            let k = Key::Grid(i as u8, j as u8);
            if jaw_interior(i, j) {
                set("jaw", k, jw(i));
                set("lip.lower", k, 0.4);
            }
        }
    }
    for k in keys {
        match *k {
            Key::Cap(..) => set("nose", *k, 1.0),
            Key::Grid(i, _) if i as usize == RINGS - 1 => set("nose", *k, 0.4),
            Key::Grid(i, _) if i as usize == RINGS - 2 => set("nose", *k, 0.1),
            _ => {}
        }
    }

    // Brow, cheek, mouth corner and ear base: fixed cage vertices (the same for every
    // individual), defined on the left and mirrored to the right. The eye block spans rings 3
    // (behind the eye) to 7 (in front) and columns 2 (above) to 6 (below).
    let grid = |i: u8, j: u8| Key::Grid(i, j);
    let mut sided: Vec<(&str, Key, f32)> = Vec::new();
    for (i, w2, w1) in [(3u8, 0.6, 0.35), (4, 1.0, 0.6), (5, 1.0, 0.6), (6, 1.0, 0.6), (7, 0.6, 0.35)] {
        sided.push(("brow", grid(i, 2), w2));
        sided.push(("brow", grid(i, 1), w1));
    }
    for (i, w7, w8) in [(3u8, 1.0, 0.5), (4, 1.0, 0.5), (5, 1.0, 0.5)] {
        sided.push(("cheek", grid(i, 7), w7));
        sided.push(("cheek", grid(i, 8), w8));
    }
    for i in 4..=6u8 {
        sided.push(("cheek", grid(i, 6), 0.6));
    }
    sided.push(("cheek", grid(2, 7), 0.4));
    for k in 0..16u8 {
        let s = loop_angle(k as usize).sin();
        sided.push(("brow", Key::Loop(0, SOCKET, k), 0.3 * (2.0 * s).clamp(0.0, 1.0)));
        sided.push(("cheek", Key::Loop(0, SOCKET, k), 0.3 * (-2.0 * s).clamp(0.0, 1.0)));
    }
    let (ci, cj) = (CORNER_RING as u8, SLIT_COL as u8);
    sided.push(("mouth_corner", grid(ci, cj), 1.0));
    sided.push(("mouth_corner", grid(ci + 1, cj), 0.6));
    sided.push(("mouth_corner", Key::Lower(ci + 1, cj), 0.6));
    sided.push(("mouth_corner", grid(ci - 1, cj), 0.4));
    sided.push(("mouth_corner", grid(ci, cj - 1), 0.3));
    for r in 0..3u8 {
        sided.push(("mouth_corner", Key::Pocket(r, 5), 0.6));
    }
    for (k, w) in [(grid(2, 3), 1.0), (grid(1, 3), 0.6), (grid(2, 2), 0.6), (grid(2, 4), 0.6), (grid(3, 3), 0.3), (grid(1, 2), 0.3), (grid(1, 4), 0.3)] {
        sided.push(("ear_base", k, w));
    }
    // The face vocabulary's finer parts (docs/face-vocabulary.md): the eye corners (the rim and
    // crease vertices beside the corners), the whisker pads above the lip line, the nostrils on the
    // pad's sides.
    for k in 0..16u8 {
        let a = loop_angle(k as usize);
        if a.sin().abs() < 0.45 {
            let name = if a.cos() > 0.0 { "canthus.inner" } else { "canthus.outer" };
            for l in [RIM, CREASE] {
                sided.push((name, Key::Loop(0, l, k), 1.0));
            }
        }
    }
    for i in 8..=10u8 {
        for j in 4..=6u8 {
            sided.push(("whisker_pad", grid(i, j), 1.0));
        }
    }
    for (name, k, w) in sided {
        set(&format!("{name}.left"), k, w);
        set(&format!("{name}.right"), k.mirror(), w);
    }
    for k in keys {
        if let Key::Cap(p, q) = *k {
            // Lateral pad vertices: where the nostrils are painted.
            if (p as i32 - q as i32).abs() >= 2 {
                set(if p > q { "nostril.left" } else { "nostril.right" }, *k, 1.0);
            }
        }
    }
    // Centre parts on the midline and both sides of it: the forehead between and above the eyes,
    // the stop in front of them, the bridge down the top of the muzzle, the chin under the lower lip.
    let both = |j: u8| [j, mirror_col(j as usize) as u8];
    let mut centre: Vec<(&str, Key)> = Vec::new();
    for i in 3..=6u8 {
        for j in [0u8, 1] {
            centre.extend(both(j).map(|c| ("forehead", grid(i, c))));
        }
    }
    for j in [0u8, 1] {
        centre.extend(both(j).map(|c| ("stop", grid(7, c))));
    }
    for i in 8..=10u8 {
        for j in [0u8, 1, 2] {
            centre.extend(both(j).map(|c| ("bridge", grid(i, c))));
        }
    }
    for i in [7u8, 8] {
        for j in [9u8, 10] {
            centre.extend(both(j).map(|c| ("chin", grid(i, c))));
        }
    }
    for (name, k) in centre {
        set(name, k, 1.0);
    }
    g.into_iter().map(|(k, m)| (k, m.into_iter().collect())).collect()
}

/// Gather the head inputs from a graph. `Ok(None)`: the graph has no head or no landmarks at
/// all (the all-implicit path applies silently). `Err`: a head with landmarks that the cage
/// cannot use (the caller falls back with a warning).
/// How much larger than usual the head's nose pad is: its mass's half-width over the muzzle tip's,
/// against the largest share an ordinary nose takes (1.15), clamped to `1..1.4`.
/// With `vocabulary` (the face vocabulary set the nose's width) a narrower pad than usual narrows
/// the cage's pad too (down to 0.4).
fn nose_pad_scale(head: &thrum_gen_core::AnatomyNode, vocabulary: bool) -> f32 {
    let tip = head.segments.get(1).map_or(0.0, |s| s.radii_end[0]);
    let Some(nose) = head.blobs.iter().find(|b| b.name == "nose") else { return 1.0 };
    if !(tip > 0.0) {
        return 1.0;
    }
    (nose.radii[0] / (1.02 * tip) / 1.15).clamp(if vocabulary { 0.4 } else { 1.0 }, 1.4)
}

pub(crate) fn inputs(graph: &AnatomyGraph) -> Result<Option<HeadInputs>> {
    let Some(head) = graph.node_index("head") else { return Ok(None) };
    if graph.landmarks.is_empty() {
        return Ok(None);
    }
    let err = |m: String| OntogenError::new("mesh.head_cage", m);
    let lm = |name: &str| graph.landmarks.get(name).map(|l| Vec3::from_array(l.position));
    let need = |name: &str| lm(name).ok_or_else(|| err(format!("landmark `{name}` is missing")));
    let neck = graph.nodes[head].parent.as_deref().and_then(|p| graph.node_index(p)).ok_or_else(|| err("the head has no parent".into()))?;
    if graph.nodes[head].segments.len() < 2 {
        return Err(err("the head needs a skull and a muzzle segment".into()));
    }
    let eye_center = need("eye.left")?;
    let corner = need("mouth_corner.left")?;
    let lip_front = need("lip_front")?;
    let nose = need("nose")?;
    // The left eyeball: the eyeball part closest to the left eye landmark.
    let mut best: Option<(f32, f32, Vec3)> = None;
    for n in &graph.nodes {
        for p in n.parts.iter().filter(|p| p.kind == PartKind::Eyeball) {
            let c = Vec3::from_array(p.center);
            let d = (c - eye_center).length();
            if best.is_none_or(|b| d < b.0) {
                // A bulging cornea stretches the eyeball along the gaze; the lids sit on its sphere.
                let r = if p.size[1] == p.size[0] { (p.size[0] + p.size[1] + p.size[2]) / 3.0 } else { p.size[0] };
                best = Some((d, r, Vec3::from_array(p.axes[1])));
            }
        }
    }
    let (d, eye_radius, gaze) = best.ok_or_else(|| err("the head has no eyeball part".into()))?;
    // A gaze offset turns the eyeball part (iris and pupil); the lids follow the eye's own gaze, the
    // head's eye anchor.
    let offset = ["offset_yaw", "offset_pitch"].iter().any(|n| thrum_gen_design::face::art_value(&graph.art, "pupil", n).is_some());
    let gaze = match graph.nodes[head].anchors.get("eye.left") {
        Some(a) if offset => Vec3::from_array(a.direction),
        _ => gaze,
    };
    if !(eye_radius > 0.0) || d > eye_radius {
        return Err(err("no eyeball part sits at the left eye landmark".into()));
    }
    let lid = |id: &str| -> f32 {
        graph
            .node(id)
            .and_then(|n| n.parts.iter().find(|p| matches!(p.kind, PartKind::EyelidUpper | PartKind::EyelidLower)))
            .map(|p| p.params[0])
            .filter(|c| c.is_finite())
            .unwrap_or(0.25)
    };
    let jaw = graph.nodes.iter().position(|n| n.kind == thrum_gen_core::StructureKind::Jaw && n.parent.as_deref() == Some("head"));
    Ok(Some(HeadInputs {
        head,
        neck,
        jaw,
        eye_center,
        eye_radius,
        gaze,
        closure_upper: lid("lid.upper.left"),
        closure_lower: lid("lid.lower.left"),
        corner,
        lip_front,
        nose,
    }))
}

/// Positions as `DVec3`, for the subdivision stencils.
pub(crate) fn as_dvec(p: &[Vec3]) -> Vec<DVec3> {
    p.iter().map(|v| v.as_dvec3()).collect()
}
