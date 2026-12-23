//! Designed body cage `body.v1` (docs/organism.md, section 13.3).
//!
//! The body is one closed quad cage built from the anatomy's designed form
//! (`AnatomyGraph.form`), not from the mass field:
//!
//! * Every chain is a tube of rings with a fixed column count per chain kind
//!   ([`TRUNK_COLUMNS`], [`LIMB_COLUMNS`], [`TAIL_COLUMNS`]) and a fixed ring
//!   count per chain ([`TRUNK_RINGS`], [`LIMB_RINGS`], [`TAIL_RINGS`]). Rings are
//!   placed by arc length on the chain's centre curve (Catmull-Rom through the
//!   section centres); section extents and exponents are interpolated with a
//!   monotone cubic, frames with quaternion slerp, so the ring count never
//!   depends on how many sections the anatomy emitted.
//! * Column `j` of a ring sits at the fixed parametric angle `angles[j]` of the
//!   section's superellipse pair, measured from the section's up towards
//!   `up × tangent` (the creature's left on the trunk), so column 0 is dorsal
//!   (anterior on limbs). The tables put a column exactly on each 45° turn of
//!   the outline; the section's `plane` becomes semi-sharp crease weights on the
//!   longitudinal cage edges along those columns.
//! * Each limb joins the trunk through a junction: a fixed patch of trunk quads
//!   ([`LIMB_PATCH`] rings × columns, or [`LIMB_PATCH_ALT`] where patches would
//!   touch; both remove the same quads and vertices) around the place where the
//!   limb's surface leaves the trunk is removed, and its boundary loop (as many
//!   vertices as the limb has columns) is bridged to the limb's first ring by
//!   two quad bands. The middle ring of the bridge is a blend of the trunk
//!   surface, the footprint where the limb leaves the trunk and the limb's first
//!   ring, kept outside both surfaces, so the junction flares like a shoulder or
//!   haunch. The limb's first ring is the first one clear of the trunk. Trunk
//!   rings and columns near a patch are redistributed along the trunk (arc
//!   length) and around it (angle) so the patch opens over the whole footprint;
//!   vertices stay on the designed outline. Patches may lie on the rear rings
//!   (a biped's legs leave from the bottom of the pelvis).
//! * The trunk's rear end closes over [`REAR_RINGS`] rings and a 5 × 5 quad
//!   grid. With a tail the rings close only to the tail's size and lean towards
//!   it, and the grid's inner 3 × 3 faces are the tail's opening: the tail's
//!   first ring bridges to the grid's inner loop, so the tail continues the
//!   spine. Limb tips close with a short cap the foot part overlaps, the tail tip
//!   with a rounded cap. The trunk's front end is the head cage's neck ring
//!   (shared vertices) when the head is caged, or a dome otherwise.
//!
//! Counts depend only on the chains present (the body plan). Which trunk rings
//! and columns a junction patch occupies is chosen from the form (the trunk
//! ring and column nearest the footprint's centre), so connectivity around a
//! junction can differ between individuals of very different proportions.

use crate::cage::{Cage, Key, VClass, COLS};
use crate::field::any_perpendicular;
use glam::{Mat3, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use thrum_gen_core::{AnatomyGraph, BodyForm, FormSection, OntogenError, Result, StructureKind};

/// Topology id of the body cage.
pub const BODY_ID: &str = "body.v1";
/// Columns of every trunk ring: the head cage's neck ring count, so the two join ring to ring.
pub const TRUNK_COLUMNS: usize = COLS;
/// Columns of every limb ring.
pub const LIMB_COLUMNS: usize = 12;
/// Columns of every tail ring.
pub const TAIL_COLUMNS: usize = 12;
/// Trunk rings from the root section to the neck ring (the rear dome excluded).
pub const TRUNK_RINGS: usize = 28;
/// Limb rings from the first ring clear of the trunk to the tip (bridge and cap excluded).
pub const LIMB_RINGS: usize = 14;
/// Tail rings from the first ring clear of the trunk to the tip (bridge and cap excluded).
pub const TAIL_RINGS: usize = 12;
/// Rings of the dome closing an open trunk end, before its quad grid.
pub const END_DOME_RINGS: usize = 3;
/// Rings closing the trunk's rear end progressively, before its quad grid. Limb junctions may
/// open on them (a biped's legs leave from the bottom of the pelvis); the tail leaves through the
/// grid's centre.
pub const REAR_RINGS: usize = 5;
/// Trunk quads (rings × columns) a limb junction removes: its boundary has `LIMB_COLUMNS` vertices.
pub const LIMB_PATCH: (usize, usize) = (2, 4);
/// The other patch shape (same quad and vertex counts) used where [`LIMB_PATCH`] would touch
/// another junction.
pub const LIMB_PATCH_ALT: (usize, usize) = (4, 2);

/// Dome rings of a trunk end, as fractions of the dome's quarter turn, outermost (the grid's
/// boundary) first.
const DOME_U: [f32; END_DOME_RINGS] = [0.88, 0.6, 0.3];
/// Rear closing rings without a tail, outermost (the grid's boundary) first.
const REAR_U: [f32; REAR_RINGS] = [0.88, 0.72, 0.55, 0.37, 0.18];
/// Tangent length of the bridge's Hermite fillet, as a fraction of the opening-to-ring distance.
const FILLET_TANGENT: f32 = 0.6;
/// Least clearance of a branch's first ring from the trunk, as a fraction of the branch's radius.
const FIRST_RING_CLEARANCE: f32 = 0.35;
/// Latest start of a branch's first ring, as a fraction of its length.
const MAX_START: f32 = 0.85;
/// Level of the end grid's inner loop that a tail bridges to.
const TAIL_LOOP: f32 = 0.6;
/// Rear boundary ring of a trunk whose tail continues it, as a fraction of the rear section.
const CONTINUED_REAR: f32 = 0.97;
/// Largest scale of the tail's loop on that ring.
const CONTINUED_LOOP: f32 = 0.98;
/// Cap rings beyond a limb tip and a tail tip, towards the tip.
const LIMB_CAP_U: [f32; 1] = [0.6];
const TAIL_CAP_U: [f32; 2] = [0.4, 0.75];
/// Dome depths as fractions of the end section's mean radius.
const TRUNK_DOME_DEPTH: f32 = 0.55;
const LIMB_CAP_DEPTH: f32 = 0.45;
const TAIL_CAP_DEPTH: f32 = 0.9;
/// Dense centre-curve samples per section span (arc-length table).
const DENSE: usize = 24;
/// Smallest angular gap between neighbouring columns after a junction warp.
const MIN_COLUMN_GAP: f32 = 4.0 * PI / 180.0;

const TRUNK_ANGLES: [f32; 20] =
    [0.0, 22.5, 45.0, 60.0, 75.0, 90.0, 105.0, 120.0, 135.0, 157.5, 180.0, 202.5, 225.0, 240.0, 255.0, 270.0, 285.0, 300.0, 315.0, 337.5];
const LIMB_ANGLES: [f32; 12] = [0.0, 45.0, 67.5, 90.0, 112.5, 135.0, 180.0, 225.0, 247.5, 270.0, 292.5, 315.0];

fn fail(m: impl Into<String>) -> OntogenError {
    OntogenError::new("mesh.body_cage", m.into())
}

/// What a chain is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChainKind {
    Trunk,
    Limb,
    Tail,
}

impl ChainKind {
    pub fn columns(self) -> usize {
        match self {
            ChainKind::Trunk => TRUNK_COLUMNS,
            ChainKind::Limb => LIMB_COLUMNS,
            ChainKind::Tail => TAIL_COLUMNS,
        }
    }
    fn tube_rings(self) -> usize {
        match self {
            ChainKind::Trunk => TRUNK_RINGS,
            ChainKind::Limb => LIMB_RINGS,
            ChainKind::Tail => TAIL_RINGS,
        }
    }
    fn angles(self) -> Vec<f32> {
        let t: &[f32] = match self {
            ChainKind::Trunk => &TRUNK_ANGLES,
            ChainKind::Limb | ChainKind::Tail => &LIMB_ANGLES,
        };
        t.iter().map(|d| d.to_radians()).collect()
    }
    /// Columns on the 45° turns of the outline (side-to-top and side-to-bottom).
    fn crease_columns(self) -> &'static [usize] {
        match self {
            ChainKind::Trunk => &[2, 8, 12, 18],
            ChainKind::Limb | ChainKind::Tail => &[1, 5, 7, 11],
        }
    }
    fn cap_u(self) -> &'static [f32] {
        match self {
            ChainKind::Trunk => &DOME_U,
            ChainKind::Limb => &LIMB_CAP_U,
            ChainKind::Tail => &TAIL_CAP_U,
        }
    }
    fn cap_depth(self) -> f32 {
        match self {
            ChainKind::Trunk => TRUNK_DOME_DEPTH,
            ChainKind::Limb => LIMB_CAP_DEPTH,
            ChainKind::Tail => TAIL_CAP_DEPTH,
        }
    }
}

// ------------------------------------------------------------------ sections

/// A sanitised designed section with its frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sec {
    pub c: Vec3,
    pub t: Vec3,
    pub up: Vec3,
    /// `up × t`: the creature's left on the trunk.
    pub left: Vec3,
    pub hw: f32,
    pub top: f32,
    pub bottom: f32,
    pub rt: f32,
    pub rb: f32,
    pub tt: f32,
    pub tb: f32,
    pub plane: f32,
}

impl Sec {
    fn from_form(f: &FormSection) -> Option<Sec> {
        let vals = [f.half_width, f.top, f.bottom, f.round_top, f.round_bottom, f.taper_top, f.taper_bottom, f.plane];
        let fin = |v: &[f32]| v.iter().all(|x| x.is_finite());
        if !(fin(&f.center) && fin(&f.tangent) && fin(&f.up) && fin(&vals)) {
            return None;
        }
        let t = Vec3::from_array(f.tangent).try_normalize()?;
        let up0 = Vec3::from_array(f.up);
        let up = (up0 - t * up0.dot(t)).try_normalize().unwrap_or_else(|| any_perpendicular(t));
        if !(f.half_width > 0.0 && f.top > 0.0 && f.bottom > 0.0) {
            return None;
        }
        Some(Sec {
            c: Vec3::from_array(f.center),
            t,
            up,
            left: up.cross(t),
            hw: f.half_width.max(1.0e-4),
            top: f.top.max(1.0e-4),
            bottom: f.bottom.max(1.0e-4),
            rt: f.round_top.clamp(1.0, 12.0),
            rb: f.round_bottom.clamp(1.0, 12.0),
            tt: f.taper_top.clamp(0.05, 3.0),
            tb: f.taper_bottom.clamp(0.05, 3.0),
            plane: f.plane.clamp(0.0, 1.0),
        })
    }

    pub fn to_form(self) -> FormSection {
        FormSection {
            center: self.c.to_array(),
            tangent: self.t.to_array(),
            up: self.up.to_array(),
            half_width: self.hw,
            top: self.top,
            bottom: self.bottom,
            round_top: self.rt,
            round_bottom: self.rb,
            taper_top: self.tt,
            taper_bottom: self.tb,
            plane: self.plane,
        }
    }

    /// The outline point at parametric angle `phi` (0 at `up`, increasing towards `left`):
    /// `y = h |cos φ|^(2/r)`, `x = w(y) |sin φ|^(2/r)` with `w` blending from `hw` at the centre
    /// line to `hw · taper` at the top (bottom) edge.
    pub fn point(&self, phi: f32) -> Vec3 {
        let (s, c) = phi.sin_cos();
        let (h, r, tp) = if c >= 0.0 { (self.top, self.rt, self.tt) } else { (self.bottom, self.rb, self.tb) };
        let e = 2.0 / r;
        let yr = c.abs().powf(e);
        let w = self.hw * (1.0 + (tp - 1.0) * yr);
        let x = w * s.abs().powf(e);
        self.c + self.up * (h * yr).copysign(c) + self.left * x.copysign(s)
    }

    fn local(&self, p: Vec3) -> (f32, f32) {
        let d = p - self.c;
        (d.dot(self.left), d.dot(self.up))
    }

    /// Superellipse level of `p` projected into the section plane: below 1 inside.
    pub fn level(&self, p: Vec3) -> f32 {
        let (x, y) = self.local(p);
        let (h, r, tp) = if y >= 0.0 { (self.top, self.rt, self.tt) } else { (self.bottom, self.rb, self.tb) };
        let yn = y.abs() / h.max(1.0e-9);
        let w = (self.hw * (1.0 + (tp - 1.0) * yn.min(1.0))).max(1.0e-9);
        (x.abs() / w).powf(r) + yn.powf(r)
    }

    /// Parametric angle of the outline point in the direction of `p`, in `(-π, π]`.
    pub fn angle_of(&self, p: Vec3) -> f32 {
        let (x, y) = self.local(p);
        let (h, r, tp) = if y >= 0.0 { (self.top, self.rt, self.tt) } else { (self.bottom, self.rb, self.tb) };
        let yn = y.abs() / h.max(1.0e-9);
        let w = (self.hw * (1.0 + (tp - 1.0) * yn.min(1.0))).max(1.0e-9);
        let a = (x.abs() / w).powf(0.5 * r);
        let b = yn.powf(0.5 * r);
        a.copysign(x).atan2(b.copysign(y))
    }

    fn scaled(&self, k: f32) -> Sec {
        Sec { hw: self.hw * k, top: self.top * k, bottom: self.bottom * k, ..*self }
    }

    pub fn mean_radius(&self) -> f32 {
        0.5 * (self.hw + 0.5 * (self.top + self.bottom))
    }
}

// ------------------------------------------------------------------ tubes

/// A chain's sections as a continuous swept outline parameterised by arc length.
pub(crate) struct Tube {
    secs: Vec<Sec>,
    quats: Vec<Quat>,
    slopes: Vec<[f32; 8]>,
    table_u: Vec<f32>,
    table_s: Vec<f32>,
    table_p: Vec<Vec3>,
    pub length: f32,
}

fn scalars(s: &Sec) -> [f32; 8] {
    [s.hw, s.top, s.bottom, s.rt, s.rb, s.tt, s.tb, s.plane]
}

fn hermite(y0: f32, y1: f32, m0: f32, m1: f32, f: f32) -> f32 {
    let (f2, f3) = (f * f, f * f * f);
    (2.0 * f3 - 3.0 * f2 + 1.0) * y0 + (f3 - 2.0 * f2 + f) * m0 + (-2.0 * f3 + 3.0 * f2) * y1 + (f3 - f2) * m1
}

impl Tube {
    fn new(secs: Vec<Sec>) -> Result<Tube> {
        let n = secs.len();
        if n < 2 {
            return Err(fail("a chain has fewer than two sections"));
        }
        let mut quats: Vec<Quat> = Vec::with_capacity(n);
        for s in &secs {
            let mut q = Quat::from_mat3(&Mat3::from_cols(s.left, s.up, s.t)).normalize();
            if let Some(p) = quats.last() {
                if q.dot(*p) < 0.0 {
                    q = -q;
                }
            }
            quats.push(q);
        }
        // Monotone cubic slopes (harmonic mean, zero at extrema) per scalar field.
        let vals: Vec<[f32; 8]> = secs.iter().map(scalars).collect();
        let mut slopes = vec![[0.0f32; 8]; n];
        for k in 0..8 {
            let d: Vec<f32> = (0..n - 1).map(|i| vals[i + 1][k] - vals[i][k]).collect();
            slopes[0][k] = d[0];
            slopes[n - 1][k] = d[n - 2];
            for i in 1..n - 1 {
                let (a, b) = (d[i - 1], d[i]);
                slopes[i][k] = if a * b <= 0.0 { 0.0 } else { 2.0 / (1.0 / a + 1.0 / b) };
            }
        }
        let mut tube = Tube { secs, quats, slopes, table_u: Vec::new(), table_s: Vec::new(), table_p: Vec::new(), length: 0.0 };
        let mut s_acc = 0.0f32;
        for k in 0..=(n - 1) * DENSE {
            let u = k as f32 / DENSE as f32;
            let p = tube.centre(u);
            if let Some(&q) = tube.table_p.last() {
                s_acc += (p - q).length();
            }
            tube.table_u.push(u);
            tube.table_s.push(s_acc);
            tube.table_p.push(p);
        }
        tube.length = s_acc;
        if !(s_acc > 1.0e-5) || !s_acc.is_finite() {
            return Err(fail("a chain has no length"));
        }
        Ok(tube)
    }

    fn centre(&self, u: f32) -> Vec3 {
        let n = self.secs.len();
        let i = (u.floor().max(0.0) as usize).min(n - 2);
        let f = (u - i as f32).clamp(0.0, 1.0);
        let p = |k: isize| -> Vec3 {
            if k < 0 {
                self.secs[0].c * 2.0 - self.secs[1].c
            } else if k as usize >= n {
                self.secs[n - 1].c * 2.0 - self.secs[n - 2].c
            } else {
                self.secs[k as usize].c
            }
        };
        let (p0, p1, p2, p3) = (p(i as isize - 1), p(i as isize), p(i as isize + 1), p(i as isize + 2));
        let (f2, f3) = (f * f, f * f * f);
        (p1 * 2.0 + (p2 - p0) * f + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * f2 + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * f3) * 0.5
    }

    fn u_at(&self, s: f32) -> f32 {
        let k = self.table_s.partition_point(|a| *a < s).clamp(1, self.table_s.len() - 1);
        let (a0, a1) = (self.table_s[k - 1], self.table_s[k]);
        let f = if a1 > a0 { ((s - a0) / (a1 - a0)).clamp(0.0, 1.0) } else { 0.0 };
        self.table_u[k - 1] + f * (self.table_u[k] - self.table_u[k - 1])
    }

    fn eval(&self, u: f32) -> Sec {
        let n = self.secs.len();
        let i = (u.floor().max(0.0) as usize).min(n - 2);
        let f = (u - i as f32).clamp(0.0, 1.0);
        let q = self.quats[i].slerp(self.quats[i + 1], f).normalize();
        let m = Mat3::from_quat(q);
        let (a, b) = (scalars(&self.secs[i]), scalars(&self.secs[i + 1]));
        let v: Vec<f32> = (0..8).map(|k| hermite(a[k], b[k], self.slopes[i][k], self.slopes[i + 1][k], f)).collect();
        Sec {
            c: self.centre(u),
            t: m.z_axis,
            up: m.y_axis,
            left: m.x_axis,
            hw: v[0].max(1.0e-4),
            top: v[1].max(1.0e-4),
            bottom: v[2].max(1.0e-4),
            rt: v[3].clamp(1.0, 12.0),
            rb: v[4].clamp(1.0, 12.0),
            tt: v[5].clamp(0.05, 3.0),
            tb: v[6].clamp(0.05, 3.0),
            plane: v[7].clamp(0.0, 1.0),
        }
    }

    /// The section at arc length `s`; beyond either end the end section is carried along its
    /// tangent.
    pub fn at(&self, s: f32) -> Sec {
        if s <= 0.0 {
            let mut e = self.eval(0.0);
            e.c += e.t * s;
            e
        } else if s >= self.length {
            let mut e = self.eval((self.secs.len() - 1) as f32);
            e.c += e.t * (s - self.length);
            e
        } else {
            self.eval(self.u_at(s))
        }
    }

    /// Arc length of the original section `i`.
    fn section_s(&self, i: usize) -> f32 {
        self.table_s[(i * DENSE).min(self.table_s.len() - 1)]
    }

    /// Arc length of the centre-curve point closest to `p`.
    pub fn closest_s(&self, p: Vec3) -> f32 {
        let mut best = (f32::INFINITY, 0.0f32);
        for k in 1..self.table_p.len() {
            let (a, b) = (self.table_p[k - 1], self.table_p[k]);
            let ab = b - a;
            let t = if ab.length_squared() > 0.0 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
            let d = (a + ab * t - p).length_squared();
            if d < best.0 {
                best = (d, self.table_s[k - 1] + t * (self.table_s[k] - self.table_s[k - 1]));
            }
        }
        best.1
    }
}

/// The section of a dome closing a tube end (`dir` −1 at the root, +1 at the tip) at quarter-turn
/// fraction `u`: shrunk by `cos(u π/2)`, moved out by `depth · sin(u π/2)`.
fn dome_sec(end: &Sec, dir: f32, depth: f32, u: f32) -> Sec {
    let a = u.clamp(0.0, 1.0) * FRAC_PI_2;
    let mut s = end.scaled(a.cos().max(0.0));
    s.c = end.c + end.t * (dir * depth * a.sin());
    s
}

// ------------------------------------------------------------------ chains

/// Where a ring lies on its chain.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Tube(f32),
    /// Dome ring at an end (0 root, 1 tip) at quarter-turn fraction `u`.
    Dome(u8, f32),
}

pub(crate) struct Chain {
    pub id: String,
    pub kind: ChainKind,
    pub nodes: Vec<usize>,
    pub tube: Tube,
    /// +1 left, −1 right, 0 on the midline.
    pub side: i8,
    pub mirror: usize,
    /// Named stations by arc length.
    pub stations: Vec<(String, f32)>,
    places: Vec<Place>,
    angles: Vec<Vec<f32>>,
    /// Arc lengths of the two ends the domes close (root, tip).
    pub ends: [f32; 2],
    depth: [f32; 2],
    /// Column the cylindrical chart is cut along (ventral or medial).
    pub seam_col: usize,
    /// Offset of the root dome's rings towards the tail, reached at quarter-turn fraction `.1`.
    lean: (Vec3, f32),
    /// The chain continues the trunk (a tail as thick as the hips): the rear end opens to it.
    pub continues: bool,
}

impl Chain {
    fn sec(&self, place: Place) -> Sec {
        match place {
            Place::Tube(s) => self.tube.at(s),
            Place::Dome(e, u) => {
                let end = self.tube.at(self.ends[e as usize]);
                let mut s = dome_sec(&end, if e == 0 { -1.0 } else { 1.0 }, self.depth[e as usize], u);
                if e == 0 {
                    let f = (u / self.lean.1.max(1.0e-6)).min(1.0);
                    s.c += self.lean.0 * (f * f);
                }
                s
            }
        }
    }
    fn arc(&self, place: Place) -> f32 {
        match place {
            Place::Tube(s) => s,
            Place::Dome(0, u) => self.ends[0] - self.depth[0] * u,
            Place::Dome(_, u) => self.ends[1] + self.depth[1] * u,
        }
    }
}

/// The trunk as a continuous closed surface: rear dome, tube up to `s_end`, front dome or the
/// open neck. `z` is arc length on the tube and continues as `∓ depth · u` over the domes.
struct TrunkGeo<'a> {
    tube: &'a Tube,
    s_end: f32,
    rear: f32,
    front: Option<f32>,
    /// The rear dome's lean towards the tail (see `Chain::lean`).
    lean: (Vec3, f32),
}

impl TrunkGeo<'_> {
    fn place(&self, z: f32) -> Place {
        if z < 0.0 {
            Place::Dome(0, (-z / self.rear).min(1.0))
        } else if z > self.s_end {
            match self.front {
                Some(f) => Place::Dome(1, ((z - self.s_end) / f).min(1.0)),
                None => Place::Tube(self.s_end),
            }
        } else {
            Place::Tube(z)
        }
    }
    fn sec(&self, z: f32) -> Sec {
        match self.place(z) {
            Place::Tube(s) => self.tube.at(s),
            Place::Dome(0, u) => {
                let mut s = dome_sec(&self.tube.at(0.0), -1.0, self.rear, u);
                s.c += self.lean.0 * self.lean_f(u);
                s
            }
            Place::Dome(_, u) => dome_sec(&self.tube.at(self.s_end), 1.0, self.front.unwrap_or(0.0), u),
        }
    }
    /// `(z, angle, level)` of `p`; level below 1 inside the trunk.
    fn param(&self, p: Vec3) -> (f32, f32, f32) {
        let s = self.tube.closest_s(p).min(self.s_end);
        let e0 = self.tube.at(0.0);
        if s <= 1.0e-6 && (p - e0.c).dot(e0.t) < 0.0 {
            // Undo the lean at this depth first.
            let d = -(p - e0.c).dot(e0.t);
            let u = if self.rear > 0.0 { (d / self.rear).clamp(0.0, 1.0).asin() / FRAC_PI_2 } else { 1.0 };
            return Self::dome_param(&e0, -1.0, self.rear, p - self.lean.0 * self.lean_f(u));
        }
        let e1 = self.tube.at(self.s_end);
        if s >= self.s_end - 1.0e-6 && (p - e1.c).dot(e1.t) > 0.0 {
            return match self.front {
                Some(f) => {
                    let (z, a, l) = Self::dome_param(&e1, 1.0, f, p);
                    (self.s_end - z, a, l)
                }
                None => (self.s_end, e1.angle_of(p), 1.0e3),
            };
        }
        let sec = self.tube.at(s);
        (s, sec.angle_of(p), sec.level(p))
    }
    fn lean_f(&self, u: f32) -> f32 {
        let f = (u / self.lean.1.max(1.0e-6)).min(1.0);
        f * f
    }
    /// Dome parameters; `z` is returned as `−depth · u` (the caller shifts the front dome).
    fn dome_param(end: &Sec, dir: f32, depth: f32, p: Vec3) -> (f32, f32, f32) {
        let d = dir * (p - end.c).dot(end.t);
        if depth <= 0.0 || d >= depth {
            return (-depth, end.angle_of(p), 1.0e3);
        }
        let ratio = (d / depth).clamp(0.0, 1.0);
        let k = (1.0 - ratio * ratio).max(0.0).sqrt();
        let u = ratio.asin() / FRAC_PI_2;
        let q = p - end.t * (dir * d);
        let s2 = end.scaled(k);
        (-depth * u, s2.angle_of(q), s2.level(q))
    }
}

/// A trunk junction.
struct Junction {
    chain: usize,
    /// Arc length of the limb's first ring.
    s0: f32,
    /// Where each limb column leaves the trunk.
    foot: Vec<Vec3>,
    /// Whether that point lies inside the opening (only those pull the bridge towards them).
    foot_in: Vec<bool>,
    /// Patch: first ring and first (unwrapped) column, rings × columns.
    k: usize,
    c0: i32,
    p: usize,
    q: usize,
    /// Target arc-length and angle spans of the patch.
    z_span: (f32, f32),
    a_span: (f32, f32),
}

impl Junction {
    fn covers_vertex(&self, r: usize, c: usize, n: usize) -> bool {
        r >= self.k && r <= self.k + self.p && (0..=self.q as i32).any(|j| (self.c0 + j).rem_euclid(n as i32) as usize == c)
    }
    fn removes_quad(&self, r: usize, c: usize, n: usize) -> bool {
        r >= self.k && r < self.k + self.p && (0..self.q as i32).any(|j| (self.c0 + j).rem_euclid(n as i32) as usize == c)
    }
    fn is_interior(&self, r: usize, c: usize, n: usize) -> bool {
        r > self.k && r < self.k + self.p && (1..self.q as i32).any(|j| (self.c0 + j).rem_euclid(n as i32) as usize == c)
    }
    /// Boundary loop of the patch, `(ring, column)`, in a fixed order.
    fn boundary(&self, n: usize) -> Vec<(usize, usize)> {
        let col = |c: i32| c.rem_euclid(n as i32) as usize;
        let (k, c0, p, q) = (self.k, self.c0, self.p, self.q as i32);
        let mut v = Vec::with_capacity(2 * (self.p + self.q));
        for j in 0..q {
            v.push((k, col(c0 + j)));
        }
        for i in 0..p {
            v.push((k + i, col(c0 + q)));
        }
        for j in (1..=q).rev() {
            v.push((k + p, col(c0 + j)));
        }
        for i in (1..=p).rev() {
            v.push((k + i, col(c0)));
        }
        v
    }
}

/// Symbolic body cage vertex.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BKey {
    /// Ring vertex: chain, ring (−1 is a bridge's middle ring), column.
    Ring(u16, i16, u16),
    /// Interior of an end grid: chain, end (0 root, 1 tip), p, q.
    Cap(u16, u8, u8, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum V {
    Head(u32),
    B(BKey),
}

/// Chart id of the head's faces.
pub(crate) const HEAD_CHART: u16 = u16::MAX;
/// Chain id of head cage vertices.
pub(crate) const HEAD_CHAIN: u16 = u16::MAX;

/// Per-chart metric scale of the fixed layout (metres per column and per row).
pub(crate) struct ChartScale {
    pub node: usize,
    pub u_unit: f64,
    pub v_unit: f64,
}

/// The joined cage (head first, then body) with everything the mesh needs.
pub(crate) struct Built {
    pub positions: Vec<Vec3>,
    pub faces: Vec<Vec<u32>>,
    /// Fixed layout coordinates of every face corner, in its chart's index units.
    pub face_uv: Vec<Vec<[f64; 2]>>,
    pub face_chart: Vec<u16>,
    pub creases: BTreeMap<(u32, u32), f32>,
    pub class: Vec<VClass>,
    pub mirror: Vec<u32>,
    /// Chain of every cage vertex ([`HEAD_CHAIN`] for the head).
    pub vchain: Vec<u16>,
    /// Arc parameter along its chain of every body cage vertex.
    pub arc: Vec<f32>,
    pub flow: Vec<Vec3>,
    /// Cage vertices of a junction: openings, bridges and the first two rings of each branch.
    pub junction: Vec<bool>,
    pub chains: Vec<Chain>,
    pub charts: Vec<ChartScale>,
    pub public: BodyCage,
}

/// Public view of the body cage, for packages and tests that work on it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyCage {
    /// Topology id (`body.v1`).
    pub id: String,
    /// Cage vertex positions (model space): the head cage's vertices first, then the body's.
    pub positions: Vec<[f32; 3]>,
    /// Faces, outward wound.
    pub faces: Vec<Vec<u32>>,
    /// Crease edges `(a, b, sharpness)` with `a < b`.
    pub creases: Vec<(u32, u32, f32)>,
    /// Number of leading vertices that belong to the head cage.
    pub head_vertices: u32,
    pub chains: Vec<BodyChainCage>,
    pub junctions: Vec<BodyJunction>,
    /// The trunk's last ring (empty when the trunk ends in a dome).
    pub neck_ring: Vec<u32>,
    /// The head cage's neck ring in joined indices (empty without a head).
    pub head_neck_ring: Vec<u32>,
}

/// One chain of the body cage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyChainCage {
    pub id: String,
    pub columns: u32,
    /// Tube rings root to tip (end domes, caps and bridges excluded): the vertex of each
    /// column, or `u32::MAX` where a junction opening removed it.
    pub rings: Vec<Vec<u32>>,
    /// The designed section each ring lies on (resampled from the form).
    pub sections: Vec<FormSection>,
    /// Parametric outline angle of each column of each ring.
    pub angles: Vec<Vec<f32>>,
}

/// A limb or tail junction on the trunk.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyJunction {
    pub chain: String,
    /// Boundary loop of the removed trunk patch, in the limb's column order.
    pub patch: Vec<u32>,
    /// The bridge's middle ring, in the limb's column order.
    pub middle: Vec<u32>,
    /// The limb's first ring.
    pub root: Vec<u32>,
    /// Trunk rings `[first, last]` and columns `[first, last]` (mod the column count) of the patch.
    pub patch_rings: [u32; 2],
    pub patch_columns: [u32; 2],
}

fn wrap_angle(a: f32) -> f32 {
    let mut a = a % TAU;
    if a > PI {
        a -= TAU;
    } else if a < -PI {
        a += TAU;
    }
    a
}

/// Unwrapped angle of column `c` of a table (`A[c + n] = A[c] + 2π`).
fn unwrapped(table: &[f32], c: i32) -> f32 {
    let n = table.len() as i32;
    table[c.rem_euclid(n) as usize] + TAU * c.div_euclid(n) as f32
}

/// Angle at fractional column `cj` of a ring's angle list (cyclic).
fn angle_at(a: &[f32], cj: f32) -> f32 {
    let n = a.len();
    let i = (cj.floor().max(0.0) as usize).min(n - 1);
    let w = cj - i as f32;
    let a0 = a[i];
    let a1 = if i + 1 == n { a[0] + TAU } else { a[i + 1] };
    a0 + (a1 - a0) * w
}

fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Grid vertex `(p, q)` of an `m × m` end grid to its boundary column, if on the boundary.
fn cap_boundary(m: usize, p: usize, q: usize) -> Option<usize> {
    if q == 0 {
        Some(p)
    } else if p == m {
        Some(m + q)
    } else if q == m {
        Some(2 * m + (m - p))
    } else if p == 0 {
        Some((3 * m + (m - q)) % (4 * m))
    } else {
        None
    }
}

/// Level (`1` on the boundary, `0` at the centre) and fractional boundary column of an interior
/// grid vertex: concentric squares map to concentric rings.
fn cap_interior(m: usize, p: usize, q: usize) -> (f32, f32) {
    let d = p.min(q).min(m - p).min(m - q);
    let l = m - 2 * d;
    if l == 0 {
        return (0.0, 0.0);
    }
    let lf = l as f32;
    let f = if q == d {
        (p - d) as f32 / lf
    } else if p == m - d {
        1.0 + (q - d) as f32 / lf
    } else if q == m - d {
        2.0 + (m - d - p) as f32 / lf
    } else {
        3.0 + (m - d - q) as f32 / lf
    };
    (lf / m as f32, f * m as f32)
}

/// The inner loop (level [`TAIL_LOOP`]) of an `m × m` end grid, in increasing column order from
/// the vertex on column 0.
fn tail_loop(m: usize) -> Vec<(usize, usize)> {
    let l = m - 2;
    (0..4 * l)
        .map(|f| {
            let (side, t) = (f / l, f % l);
            match side {
                0 => (1 + t, 1),
                1 => (m - 1, 1 + t),
                2 => (m - 1 - t, m - 1),
                _ => (1, m - 1 - t),
            }
        })
        .collect()
}

/// Head integration: the head cage (its neck ring is overwritten with the trunk's last ring).
pub(crate) struct HeadJoin<'a> {
    pub cage: &'a mut Cage,
}

/// Build the joined cage of a graph's body form.
pub(crate) fn build(graph: &AnatomyGraph, form: &BodyForm, head: Option<HeadJoin>) -> Result<Built> {
    // ---------------------------------------------------------------- chains
    let mut trunk_i: Option<usize> = None;
    for (i, c) in form.chains.iter().enumerate() {
        if c.parent.is_none() {
            if trunk_i.is_some() {
                return Err(fail("the form has more than one trunk"));
            }
            trunk_i = Some(i);
        }
    }
    let trunk_i = trunk_i.ok_or_else(|| fail("the form has no trunk"))?;
    let trunk_id = form.chains[trunk_i].id.clone();
    // Trunk first, then branches in form order.
    let order: Vec<usize> = std::iter::once(trunk_i).chain((0..form.chains.len()).filter(|&i| i != trunk_i)).collect();
    let mut chains: Vec<Chain> = Vec::new();
    for &fi in &order {
        let fc = &form.chains[fi];
        if fi != trunk_i && fc.parent.as_deref() != Some(trunk_id.as_str()) {
            return Err(fail(format!("chain `{}` branches from `{:?}`, not from the trunk", fc.id, fc.parent)));
        }
        let secs: Vec<Sec> =
            fc.sections.iter().map(Sec::from_form).collect::<Option<Vec<_>>>().ok_or_else(|| fail(format!("chain `{}` has a malformed section", fc.id)))?;
        let nodes: Vec<usize> = fc.nodes.iter().filter_map(|n| graph.node_index(n)).collect();
        let kind = if fi == trunk_i {
            ChainKind::Trunk
        } else if fc.id.starts_with("tail") || nodes.iter().any(|&n| graph.nodes[n].kind == StructureKind::Tail) {
            ChainKind::Tail
        } else {
            ChainKind::Limb
        };
        let tube = Tube::new(secs).map_err(|e| fail(format!("chain `{}`: {}", fc.id, e.message)))?;
        let stations: Vec<(String, f32)> = fc.stations.iter().map(|(k, &i)| (k.clone(), tube.section_s(i as usize))).collect();
        let side = if fc.id.contains("left") {
            1
        } else if fc.id.contains("right") {
            -1
        } else {
            0
        };
        chains.push(Chain {
            id: fc.id.clone(),
            kind,
            nodes,
            tube,
            side,
            mirror: 0,
            stations,
            places: Vec::new(),
            angles: Vec::new(),
            ends: [0.0, 0.0],
            depth: [0.0, 0.0],
            seam_col: 0,
            lean: (Vec3::ZERO, 1.0),
            continues: fc.continues,
        });
    }
    for i in 0..chains.len() {
        let id = &chains[i].id;
        let other = if id.contains("left") {
            Some(id.replace("left", "right"))
        } else if id.contains("right") {
            Some(id.replace("right", "left"))
        } else {
            None
        };
        chains[i].mirror = other.and_then(|o| chains.iter().position(|c| c.id == o)).unwrap_or(i);
    }

    // ---------------------------------------------------------------- trunk extent
    let mut head = head;
    let (s_end, front) = {
        let t = &chains[0].tube;
        match &head {
            Some(h) => {
                let seam = h.cage.seam;
                // Where the trunk's centre curve crosses the seam plane, searched from the head end.
                let f = |s: f32| (t.at(s).c - seam.origin).dot(seam.normal);
                let steps = 400;
                let mut found: Option<f32> = None;
                for k in (0..steps).rev() {
                    let (a, b) = (t.length * k as f32 / steps as f32, t.length * (k + 1) as f32 / steps as f32);
                    if f(a) <= 0.0 && f(b) > 0.0 {
                        let (mut lo, mut hi) = (a, b);
                        for _ in 0..30 {
                            let mid = 0.5 * (lo + hi);
                            if f(mid) <= 0.0 {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        found = Some(0.5 * (lo + hi));
                        break;
                    }
                }
                // A trunk that stops short of the seam is carried on along its last tangent.
                let s = found.unwrap_or_else(|| if f(t.length) <= 0.0 { t.length - f(t.length) } else { t.closest_s(seam.origin) });
                (s, None)
            }
            None => (t.length, Some(t.at(t.length).mean_radius() * TRUNK_DOME_DEPTH)),
        }
    };
    if !(s_end > 0.2 * chains[0].tube.length) {
        return Err(fail("the neck seam lies too close to the trunk's root"));
    }
    let rear = chains[0].tube.at(0.0).mean_radius() * TRUNK_DOME_DEPTH;
    let nt = TRUNK_COLUMNS;
    let tails: Vec<usize> = (1..chains.len()).filter(|&i| chains[i].kind == ChainKind::Tail).collect();
    if tails.len() > 1 {
        return Err(fail("the form has more than one tail"));
    }
    let tail = tails.first().copied();
    let limbs: Vec<usize> = (1..chains.len()).filter(|&i| chains[i].kind == ChainKind::Limb).collect();
    // The body plan decides how the rear end is built, never the individual's measurements: an
    // upright plan's legs leave from the bottom of the pelvis (they take the rear rings), so its
    // rear end closes fully and its tail leaves through a patch on the back like a limb; other
    // plans' tails continue the spine through the rear grid.
    // An upright plan is read from the skeleton, never from a family or species name: the shared
    // definition of `thrum_gen_core::body_plan` (its pelvis bone rises at least 45 degrees).
    let rear_legs = thrum_gen_core::body_plan::stands_upright(graph);
    let tail_grid = if rear_legs { None } else { tail };
    // With a tail the rear rings close only down to a loop the tail's root fits through, so the
    // tail continues the spine.
    // A tail that continues the trunk opens the rear end almost fully: the rear rings barely
    // close and the tail's loop lies near the boundary ring, so the rump runs into the tail
    // without a step.
    let mut tail_loop_scale: Option<f32> = None;
    let rear_u: Vec<f32> = match tail_grid {
        Some(ti) if chains[ti].continues => {
            let r0 = chains[0].tube.at(0.0).mean_radius().max(1.0e-4);
            let rt = chains[ti].tube.at(0.0).mean_radius();
            let k = CONTINUED_REAR;
            tail_loop_scale = Some((1.1 * rt / (k * r0)).clamp(TAIL_LOOP, CONTINUED_LOOP));
            let ub = k.acos() / FRAC_PI_2;
            (0..REAR_RINGS).map(|i| ub * (REAR_RINGS - i) as f32 / REAR_RINGS as f32).collect()
        }
        Some(ti) => {
            let r0 = chains[0].tube.at(0.0).mean_radius().max(1.0e-4);
            let rt = chains[ti].tube.at(0.0).mean_radius();
            let k = (1.15 * rt / (TAIL_LOOP * r0)).clamp(0.19, 0.8);
            let ub = k.acos() / FRAC_PI_2;
            (0..REAR_RINGS).map(|i| ub * (REAR_RINGS - i) as f32 / REAR_RINGS as f32).collect()
        }
        None => REAR_U.to_vec(),
    };
    let nr_trunk = REAR_RINGS + TRUNK_RINGS + if front.is_some() { END_DOME_RINGS } else { 0 };
    let mut z_def: Vec<f32> = Vec::with_capacity(nr_trunk);
    for &u in &rear_u {
        z_def.push(-rear * u);
    }
    for b in 0..TRUNK_RINGS {
        z_def.push(s_end * b as f32 / (TRUNK_RINGS - 1) as f32);
    }
    if let Some(f) = front {
        for &u in DOME_U.iter().rev() {
            z_def.push(s_end + f * u);
        }
    }
    let body_gap = s_end / (TRUNK_RINGS - 1) as f32;
    let table_t = ChainKind::Trunk.angles();

    // ---------------------------------------------------------------- junctions
    let mut junctions: Vec<Junction> = Vec::new();
    let mut tail_exit: Option<Exit> = None;
    {
        let geo = TrunkGeo { tube: &chains[0].tube, s_end, rear, front, lean: chains[0].lean };
        if let Some(ti) = tail_grid {
            tail_exit = Some(exit_of(&chains[ti], &geo)?);
        }
        let patched: Vec<usize> = limbs.iter().copied().chain(tail.filter(|_| tail_grid.is_none())).collect();
        for &ci in &patched {
            let ch = &chains[ci];
            let ex = exit_of(ch, &geo)?;
            // The footprint in trunk parameters.
            let (ss, cs) = ex.params.iter().fold((0.0f32, 0.0f32), |(s, c), (_, a)| (s + a.sin(), c + a.cos()));
            let mean = ss.atan2(cs);
            let un: Vec<f32> = ex.params.iter().map(|(_, a)| mean + wrap_angle(a - mean)).collect();
            let (zlo, zhi) = ex.params.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), (z, _)| (a.min(*z), b.max(*z)));
            let (alo, ahi) = un.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)));
            let zc = 0.5 * (zlo + zhi);
            let ac = 0.5 * (alo + ahi);
            let r_trunk = geo.sec(zc).mean_radius().max(1.0e-4);
            let margin = 0.35 * ex.r_exit;
            let side = if ch.kind == ChainKind::Tail { 0 } else { ch.side };
            let half = (nt / 2) as i32;
            // Target spans of a patch: the footprint with a margin, never smaller than the default
            // patch, at most a few times it, inside the patch's side.
            let make = |k: usize, c0: i32, p: usize, q: usize| -> Junction {
                let qi = q as i32;
                let d0z = z_def[k + p] - z_def[k];
                let want_z = (zhi - zlo + 2.0 * margin).clamp(d0z, 3.0 * d0z);
                let gz = 0.3 * body_gap.min(z_def[1] - z_def[0]);
                let zlb = z_def[0] + k as f32 * gz;
                let zhb = z_def[nr_trunk - 1] - (nr_trunk - 1 - k - p) as f32 * gz;
                let mut z_span = (zc - 0.5 * want_z, zc + 0.5 * want_z);
                if z_span.0 < zlb {
                    z_span = (zlb, zlb + want_z);
                }
                if z_span.1 > zhb {
                    z_span = (zhb - want_z, zhb);
                }
                z_span.0 = z_span.0.max(zlb);
                let (a_lo0, a_hi0) = (unwrapped(&table_t, c0), unwrapped(&table_t, c0 + qi));
                let d0a = a_hi0 - a_lo0;
                let want_a = (ahi - alo + 2.0 * margin / r_trunk).clamp(d0a, 2.5 * d0a);
                let acu = 0.5 * (a_lo0 + a_hi0) + wrap_angle(ac - 0.5 * (a_lo0 + a_hi0));
                let (alb, ahb) = match side {
                    1 => (c0 as f32 * MIN_COLUMN_GAP, PI - (half - c0 - qi) as f32 * MIN_COLUMN_GAP),
                    -1 => (PI + (c0 - half) as f32 * MIN_COLUMN_GAP, TAU - (nt as i32 - c0 - qi) as f32 * MIN_COLUMN_GAP),
                    _ => (a_lo0 - 0.5 * PI, a_hi0 + 0.5 * PI),
                };
                let mut a_span = (acu - 0.5 * want_a, acu + 0.5 * want_a);
                if a_span.0 < alb {
                    a_span = (alb, alb + want_a);
                }
                if a_span.1 > ahb {
                    a_span = (ahb - want_a, ahb);
                }
                a_span.0 = a_span.0.max(alb);
                let foot_in = ex
                    .params
                    .iter()
                    .map(|&(z, a)| {
                        let au = acu + wrap_angle(a - acu);
                        z >= z_span.0 && z <= z_span.1 && au >= a_span.0 && au <= a_span.1
                    })
                    .collect();
                Junction { chain: ci, s0: ex.s0, foot: ex.foot.clone(), foot_in, k, c0, p, q, z_span, a_span }
            };
            let mut chosen: Option<Junction> = None;
            // The mirror image of the partner's patch, when the partner is placed and it fits:
            // symmetric forms give symmetric cages.
            if let Some(o) = junctions.iter().find(|o| o.chain == ch.mirror && ch.mirror != ci) {
                let cand = make(o.k, nt as i32 - o.c0 - o.q as i32, o.p, o.q);
                if !clash(&cand, &junctions, nt) {
                    chosen = Some(cand);
                }
            }
            if chosen.is_none() {
                // The trunk ring and column nearest the footprint's centre, then the nearest
                // free neighbours (along and around the trunk), then the other patch shape.
                'search: for (p, q) in [LIMB_PATCH, LIMB_PATCH_ALT] {
                    let qi = q as i32;
                    let k_lo = 1usize;
                    if nr_trunk < 2 + p + k_lo {
                        continue;
                    }
                    let k_hi = nr_trunk - 2 - p;
                    let base_k = (k_lo..=k_hi)
                        .min_by(|&a, &b| {
                            let da = (0.5 * (z_def[a] + z_def[a + p]) - zc).abs();
                            let db = (0.5 * (z_def[b] + z_def[b + p]) - zc).abs();
                            da.total_cmp(&db).then(a.cmp(&b))
                        })
                        .unwrap_or(k_lo);
                    let cols: Vec<i32> = match side {
                        1 => (1..=half - 1 - qi).collect(),
                        -1 => (half + 1..=nt as i32 - 1 - qi).rev().collect(),
                        // The tail leaves through the back (dorsal) midline: a patch covering column 0.
                        _ => (-qi..=0).collect(),
                    };
                    let mid = |c: i32| 0.5 * (unwrapped(&table_t, c) + unwrapped(&table_t, c + qi));
                    let mut base_c: Option<(f32, i32)> = None;
                    for &c in &cols {
                        let d = wrap_angle(mid(c) - ac).abs();
                        if base_c.is_none_or(|b| d < b.0) {
                            base_c = Some((d, c));
                        }
                    }
                    let Some((_, base_c)) = base_c else { continue };
                    let mut offsets: Vec<(i32, i32)> = Vec::new();
                    for dk in -6i32..=6 {
                        for dc in -3i32..=3 {
                            offsets.push((dk, dc));
                        }
                    }
                    // Nearest first; forward before backward; around the trunk, the right side
                    // steps the mirror way of the left.
                    let mirror_dc = if side < 0 { -1 } else { 1 };
                    offsets.sort_by_key(|&(dk, dc)| (dk.abs() + dc.abs(), dk.abs(), -dk, dc));
                    for (dk, dc) in offsets {
                        let k = base_k as i32 + dk;
                        let c = base_c + dc * mirror_dc;
                        if k < k_lo as i32 || k > k_hi as i32 || !cols.contains(&c) {
                            continue;
                        }
                        let cand = make(k as usize, c, p, q);
                        if !clash(&cand, &junctions, nt) {
                            chosen = Some(cand);
                            break 'search;
                        }
                    }
                }
            }
            let j = chosen.ok_or_else(|| fail(format!("no room on the trunk for the junction of `{}`", ch.id)))?;
            junctions.push(j);
        }
    }

    // ---------------------------------------------------------------- trunk warp
    // Along the trunk: anchors (ring → z) from each patch, kept only while the ring sequence
    // stays strictly increasing with room between rings.
    let mut anchors: BTreeMap<usize, f32> = BTreeMap::new();
    anchors.insert(0, z_def[0]);
    anchors.insert(nr_trunk - 1, z_def[nr_trunk - 1]);
    let min_step = 0.25 * body_gap.min(z_def[1] - z_def[0]);
    let monotone = |a: &BTreeMap<usize, f32>| {
        let v: Vec<(usize, f32)> = a.iter().map(|(k, z)| (*k, *z)).collect();
        v.windows(2).all(|w| (w[1].1 - w[0].1) / (w[1].0 - w[0].0) as f32 >= min_step)
    };
    let mut z_anchored = vec![false; junctions.len()];
    for (ji, j) in junctions.iter().enumerate() {
        let mut trial = anchors.clone();
        let lo = trial.get(&j.k).map_or(j.z_span.0, |z| z.min(j.z_span.0));
        let hi = trial.get(&(j.k + j.p)).map_or(j.z_span.1, |z| z.max(j.z_span.1));
        if j.k == 0 || j.k + j.p == nr_trunk - 1 {
            continue;
        }
        trial.insert(j.k, lo);
        trial.insert(j.k + j.p, hi);
        if monotone(&trial) {
            anchors = trial;
            z_anchored[ji] = true;
        }
    }
    let av: Vec<(usize, f32)> = anchors.iter().map(|(k, z)| (*k, *z)).collect();
    let mut z = vec![0.0f32; nr_trunk];
    for w in av.windows(2) {
        let ((i0, z0), (i1, z1)) = (w[0], w[1]);
        for i in i0..=i1 {
            z[i] = z0 + (z1 - z0) * (i - i0) as f32 / (i1 - i0) as f32;
        }
    }
    // Around the trunk: per ring, column deltas from every patch near it, interpolated cyclically
    // between anchors; the dorsal and ventral midline columns stay put unless a patch covers them.
    let mut ang_t: Vec<Vec<f32>> = Vec::with_capacity(nr_trunk);
    for r in 0..nr_trunk {
        let mut anc: Vec<(f32, f32)> = Vec::new();
        let mut covered: BTreeSet<usize> = BTreeSet::new();
        for j in &junctions {
            let dist = if r < j.k {
                j.k - r
            } else if r > j.k + j.p {
                r - j.k - j.p
            } else {
                0
            };
            let w = if dist == 0 { 1.0 } else { smoothstep(1.0 - dist as f32 / 3.0) };
            if w <= 0.0 {
                continue;
            }
            let qi = j.q as i32;
            let (a0, a1) = (unwrapped(&table_t, j.c0), unwrapped(&table_t, j.c0 + qi));
            for cc in 0..=qi {
                let col = j.c0 + cc;
                let def = unwrapped(&table_t, col);
                let target = j.a_span.0 + (j.a_span.1 - j.a_span.0) * (def - a0) / (a1 - a0);
                let cm = col.rem_euclid(nt as i32) as usize;
                covered.insert(cm);
                anc.push((cm as f32, w * (target - def)));
            }
        }
        for fc in [0usize, nt / 2] {
            if !covered.contains(&fc) {
                anc.push((fc as f32, 0.0));
            }
        }
        anc.sort_by(|a, b| a.0.total_cmp(&b.0));
        anc.dedup_by(|a, b| a.0 == b.0);
        let m = anc.len();
        let mut a = vec![0.0f32; nt];
        for c in 0..nt {
            let cf = c as f32;
            let hi = anc.partition_point(|x| x.0 < cf);
            let delta = if hi < m && anc[hi].0 == cf {
                anc[hi].1
            } else {
                let (lo_a, hi_a) = (if hi == 0 { anc[m - 1] } else { anc[hi - 1] }, if hi == m { anc[0] } else { anc[hi] });
                let lo_c = if hi == 0 { lo_a.0 - nt as f32 } else { lo_a.0 };
                let hi_c = if hi == m { hi_a.0 + nt as f32 } else { hi_a.0 };
                let w = if hi_c > lo_c { (cf - lo_c) / (hi_c - lo_c) } else { 0.0 };
                lo_a.1 + (hi_a.1 - lo_a.1) * w
            };
            a[c] = delta;
        }
        // Where openings crowd a ring, its columns move less (in the end not at all).
        let mut ring_angles = table_t.clone();
        for scale in [1.0f32, 0.75, 0.5, 0.25] {
            let cand: Vec<f32> = (0..nt).map(|c| table_t[c] + scale * a[c]).collect();
            let ok = (0..nt).all(|c| {
                let next = if c + 1 == nt { cand[0] + TAU } else { cand[c + 1] };
                next - cand[c] >= MIN_COLUMN_GAP * 0.5
            });
            if ok {
                ring_angles = cand;
                break;
            }
        }
        ang_t.push(ring_angles);
    }
    for i in 1..nr_trunk {
        if !(z[i] > z[i - 1]) {
            return Err(fail("the trunk rings are out of order"));
        }
    }

    // ---------------------------------------------------------------- ring placement
    {
        let t = &mut chains[0];
        t.ends = [0.0, s_end];
        t.depth = [rear, front.unwrap_or(0.0)];
        let geo_places: Vec<Place> = {
            let geo = TrunkGeo { tube: &t.tube, s_end, rear, front, lean: t.lean };
            z.iter().map(|&zz| geo.place(zz)).collect()
        };
        t.places = geo_places;
        t.angles = ang_t;
        t.seam_col = nt / 2;
    }
    // With a tail, the rear rings lean towards where the tail leaves, so the rump runs into it.
    if let (Some(ti), Some(ex)) = (tail_grid, tail_exit.as_ref()) {
        let u_b = rear_u[0];
        let e0 = chains[0].tube.at(0.0);
        let sb = dome_sec(&e0, -1.0, rear, u_b);
        let d = chains[ti].tube.at(ex.s0).c - sb.c;
        let d = d - e0.t * d.dot(e0.t);
        let r0 = e0.mean_radius();
        // A tail that continues the trunk runs on along its axis: leaning the barely closing
        // rear rings toward it would fold them into a crest.
        let lean = if chains[ti].continues {
            Vec3::ZERO
        } else if d.length() > 0.5 * r0 {
            d * (0.5 * r0 / d.length())
        } else {
            d
        };
        chains[0].lean = (lean, u_b);
    }
    let junction_of: BTreeMap<usize, usize> = junctions.iter().enumerate().map(|(i, j)| (j.chain, i)).collect();
    for ci in 1..chains.len() {
        let ch = &mut chains[ci];
        let n = ch.kind.columns();
        let s0 = match junction_of.get(&ci) {
            Some(&j) => junctions[j].s0,
            None => tail_exit.as_ref().filter(|_| Some(ci) == tail_grid).map_or(0.0, |e| e.s0),
        };
        let len = ch.tube.length;
        let rings = ch.kind.tube_rings();
        let mut places: Vec<Place> = (0..rings).map(|r| Place::Tube(s0 + (len - s0) * r as f32 / (rings - 1) as f32)).collect();
        for &u in ch.kind.cap_u() {
            places.push(Place::Dome(1, u));
        }
        ch.ends = [s0, len];
        ch.depth = [0.0, ch.tube.at(len).mean_radius() * ch.kind.cap_depth()];
        ch.angles = vec![ch.kind.angles(); places.len()];
        ch.places = places;
        ch.seam_col = match (ch.kind, ch.side) {
            (ChainKind::Tail, _) | (_, 0) => n / 2,
            (_, 1) => 3 * n / 4,
            _ => n / 4,
        };
    }

    // ---------------------------------------------------------------- vertices
    let head_count = head.as_ref().map_or(0, |h| h.cage.positions.len());
    let head_ring: Vec<u32> = match &head {
        Some(h) => (0..COLS)
            .map(|j| h.cage.keys.iter().position(|k| *k == Key::Grid(0, j as u8)).map(|i| i as u32).ok_or_else(|| fail("the head cage has no neck ring")))
            .collect::<Result<Vec<u32>>>()?,
        None => Vec::new(),
    };
    let last_trunk = nr_trunk - 1;
    let joined = head.is_some();
    let tv = |r: usize, c: usize| -> V {
        if joined && r == last_trunk {
            V::Head(head_ring[c])
        } else {
            V::B(BKey::Ring(0, r as i16, c as u16))
        }
    };
    let mut pos: BTreeMap<BKey, Vec3> = BTreeMap::new();
    let mut meta: BTreeMap<BKey, (u16, f32, Vec3)> = BTreeMap::new();
    for (ci, ch) in chains.iter().enumerate() {
        for (r, &pl) in ch.places.iter().enumerate() {
            let sec = ch.sec(pl);
            let arc = ch.arc(pl);
            let flow = ch.tube.at(arc.clamp(0.0, ch.ends[1])).t;
            for c in 0..ch.kind.columns() {
                let k = BKey::Ring(ci as u16, r as i16, c as u16);
                pos.insert(k, sec.point(ch.angles[r][c]));
                meta.insert(k, (ci as u16, arc, flow));
            }
        }
    }
    // Consecutive rings never cross: where a chain bends more tightly than its girth (a hock, the
    // withers), the inner side of each ring is kept a little ahead of the ring behind it and
    // behind the ring ahead, like skin folding at a joint.
    for (ci, ch) in chains.iter().enumerate() {
        let n = ch.kind.columns();
        let secs: Vec<Sec> = ch.places.iter().map(|&pl| ch.sec(pl)).collect();
        for _ in 0..2 {
            for r in 0..secs.len().saturating_sub(1) {
                let gap = 0.25 * (ch.arc(ch.places[r + 1]) - ch.arc(ch.places[r])).abs().max(1.0e-5);
                let (a, b) = (&secs[r], &secs[r + 1]);
                for c in 0..n {
                    let kb = BKey::Ring(ci as u16, (r + 1) as i16, c as u16);
                    if let Some(v) = pos.get_mut(&kb) {
                        // Along the ring's own tangent, so its outline stays exact in projection.
                        let d = (*v - a.c).dot(a.t);
                        if d < gap {
                            *v += b.t * ((gap - d) / b.t.dot(a.t).max(0.3));
                        }
                    }
                    let ka = BKey::Ring(ci as u16, r as i16, c as u16);
                    if let Some(v) = pos.get_mut(&ka) {
                        let d = (*v - b.c).dot(b.t);
                        if d > -gap {
                            *v -= a.t * ((d + gap) / a.t.dot(b.t).max(0.3));
                        }
                    }
                }
            }
        }
        // Any two rings, not only neighbours: where compressed rings run round a tight bend (a
        // short leg's stifle), a later ring's inner side can reach behind an earlier ring inside
        // that ring's outline. Such vertices draw in towards their own ring's centre (the crease at
        // the back of a knee) and, if that is not enough, move ahead along their ring's tangent.
        for r in 0..secs.len() {
            for q in 0..secs.len() {
                if q + 1 >= r && r + 1 >= q {
                    continue;
                }
                let (own, other) = (&secs[r], &secs[q]);
                // Later rings stay ahead of an earlier ring's plane, earlier rings behind a later one's.
                let ahead = r > q;
                let gap = 0.1 * own.mean_radius().min(other.mean_radius());
                let bad = |v: Vec3| {
                    let d = (v - other.c).dot(other.t);
                    let behind = if ahead { d < gap } else { d > -gap };
                    behind && other.level(v) < 1.3
                };
                for c in 0..n {
                    let k = BKey::Ring(ci as u16, r as i16, c as u16);
                    let Some(v) = pos.get_mut(&k) else { continue };
                    if !bad(*v) {
                        continue;
                    }
                    let mut f = 1.0f32;
                    while bad(*v) && f > 0.45 {
                        f -= 0.05;
                        let d = *v - own.c;
                        let along = own.t * d.dot(own.t);
                        *v = own.c + along + (d - along) * (f / (f + 0.05));
                    }
                    for _ in 0..40 {
                        if !bad(*v) {
                            break;
                        }
                        let step = 0.05 * own.mean_radius();
                        *v += own.t * if ahead { step } else { -step };
                    }
                }
            }
        }
    }
    // The trunk's last ring is the head's neck ring. The head's next ring is halfway between its
    // projection onto the head and the designed neck continued past the seam, and keeps that
    // position, so the surface runs smoothly from the body into the head.
    if let Some(h) = head.as_mut() {
        for (c, &hv) in head_ring.iter().enumerate() {
            let p = pos[&BKey::Ring(0, last_trunk as i16, c as u16)];
            h.cage.positions[hv as usize] = p;
            h.cage.class[hv as usize] = VClass::Body;
        }
        let ring1: Vec<usize> = (0..COLS).filter_map(|j| h.cage.keys.iter().position(|k| *k == Key::Grid(1, j as u8))).collect();
        if ring1.len() == COLS {
            let c0 = head_ring.iter().fold(Vec3::ZERO, |a, &v| a + h.cage.positions[v as usize]) / COLS as f32;
            let c1 = ring1.iter().fold(Vec3::ZERO, |a, &v| a + h.cage.positions[v]) / COLS as f32;
            let sec = chains[0].tube.at(s_end + (c1 - c0).length());
            let angles = &chains[0].angles[last_trunk];
            for (j, &v) in ring1.iter().enumerate() {
                h.cage.positions[v] = h.cage.positions[v].lerp(sec.point(angles[j]), 0.5);
                h.cage.class[v] = VClass::Body;
            }
        }
    }

    // ---------------------------------------------------------------- faces
    struct Face {
        v: Vec<V>,
        uv: Vec<[f64; 2]>,
        chart: u16,
        /// 0 for tube and bridge faces, 1 + end for an end grid (its own region of the chart).
        region: u8,
    }
    let mut faces: Vec<Face> = Vec::new();
    let mut creases: Vec<(V, V, f32)> = Vec::new();
    let u_of = |c: usize, seam: usize, n: usize| ((c + n - seam) % n) as f64;
    // Rows of quads between rings.
    let ring_faces = |faces: &mut Vec<Face>, rows: &[Vec<V>], v0: f64, n: usize, seam: usize, chart: u16, skip: &dyn Fn(usize, usize) -> bool| {
        for r in 0..rows.len() - 1 {
            for c in 0..n {
                if skip(r, c) {
                    continue;
                }
                let c1 = (c + 1) % n;
                let ua = u_of(c, seam, n);
                let ub = ua + 1.0;
                let (va, vb) = (v0 + r as f64, v0 + r as f64 + 1.0);
                faces.push(Face {
                    v: vec![rows[r][c], rows[r][c1], rows[r + 1][c1], rows[r + 1][c]],
                    uv: vec![[ua, va], [ub, va], [ub, vb], [ua, vb]],
                    chart,
                    region: 0,
                });
            }
        }
    };
    // End grid closing ring `boundary` (one vertex per column); chart offset `(u0, v0)`.
    let mut cap_keys: Vec<(BKey, u16, f32, Vec3, Vec3)> = Vec::new();
    let end_grid = |faces: &mut Vec<Face>,
                    cap_keys: &mut Vec<(BKey, u16, f32, Vec3, Vec3)>,
                    ch: &Chain,
                    ci: usize,
                    end: u8,
                    boundary: &[V],
                    ring: usize,
                    u0: f64,
                    v0: f64,
                    hole: Option<Option<f32>>| {
        let n = boundary.len();
        let m = n / 4;
        let gv = |p: usize, q: usize| -> V {
            match cap_boundary(m, p, q) {
                Some(c) => boundary[c],
                None => V::B(BKey::Cap(ci as u16, end, p as u8, q as u8)),
            }
        };
        let place_b = ch.places[ring];
        let u_b = match place_b {
            Place::Dome(_, u) => u,
            Place::Tube(_) => 0.0,
        };
        let end_s = ch.ends[end as usize];
        let end_sec = ch.tube.at(end_s);
        let dir = if end == 0 { -1.0 } else { 1.0 };
        let in_hole = |p: usize, q: usize| hole.is_some() && (1..m - 1).contains(&p) && (1..m - 1).contains(&q);
        for p in 1..m {
            for q in 1..m {
                let (rho, cj) = cap_interior(m, p, q);
                if hole.is_some() {
                    // The opening's loop: the boundary ring shrunk to the tail's size, a little
                    // further out. Vertices inside it are not built.
                    if rho < TAIL_LOOP - 1.0e-3 {
                        continue;
                    }
                    let sb = ch.sec(place_b);
                    let mut s2 = sb.scaled(hole.flatten().unwrap_or(rho));
                    s2.c = sb.c + end_sec.t * (dir * 0.15 * ch.depth[end as usize]);
                    let point = s2.point(angle_at(&ch.angles[ring], cj));
                    let arc = end_s + dir * ch.depth[end as usize] * u_b;
                    cap_keys.push((BKey::Cap(ci as u16, end, p as u8, q as u8), ci as u16, arc, point, end_sec.t));
                    continue;
                }
                let u = u_b + (1.0 - u_b) * (1.0 - rho);
                let sec = dome_sec(&end_sec, dir, ch.depth[end as usize], u);
                let point = if rho == 0.0 { end_sec.c + end_sec.t * (dir * ch.depth[end as usize]) } else { sec.point(angle_at(&ch.angles[ring], cj)) };
                let arc = end_s + dir * ch.depth[end as usize] * u;
                cap_keys.push((BKey::Cap(ci as u16, end, p as u8, q as u8), ci as u16, arc, point, end_sec.t));
            }
        }
        for p in 0..m {
            for q in 0..m {
                if in_hole(p, q) {
                    continue;
                }
                let (pf, qf) = (p as f64, q as f64);
                faces.push(Face {
                    v: vec![gv(p, q), gv(p + 1, q), gv(p + 1, q + 1), gv(p, q + 1)],
                    uv: vec![[u0 + pf, v0 + qf], [u0 + pf + 1.0, v0 + qf], [u0 + pf + 1.0, v0 + qf + 1.0], [u0 + pf, v0 + qf + 1.0]],
                    chart: ci as u16,
                    region: 1 + end,
                });
            }
        }
    };

    // Trunk.
    let trunk_rows: Vec<Vec<V>> = (0..nr_trunk).map(|r| (0..nt).map(|c| tv(r, c)).collect()).collect();
    {
        let skip = |r: usize, c: usize| junctions.iter().any(|j| j.removes_quad(r, c, nt));
        ring_faces(&mut faces, &trunk_rows, 0.0, nt, nt / 2, 0, &skip);
        let m = nt / 4;
        end_grid(&mut faces, &mut cap_keys, &chains[0], 0, 0, &trunk_rows[0], 0, (nt + 1) as f64, 0.0, tail_grid.map(|_| tail_loop_scale));
        if front.is_some() {
            end_grid(&mut faces, &mut cap_keys, &chains[0], 0, 1, &trunk_rows[last_trunk], last_trunk, (nt + 1) as f64, (m + 1) as f64, None);
        }
    }
    for (k, ci, arc, p, flow) in cap_keys.drain(..) {
        pos.insert(k, p);
        meta.insert(k, (ci, arc, flow));
    }
    // Trunk creases along the body rings.
    let crease_rows = |ch: &Chain, rows: &[Vec<V>], first: usize, last: usize, blocked: &dyn Fn(usize, usize) -> bool, out: &mut Vec<(V, V, f32)>| {
        for r in first..last {
            let (pa, pb) = (ch.sec(ch.places[r]).plane, ch.sec(ch.places[r + 1]).plane);
            let s = (pa + pb).clamp(0.0, 2.5);
            if s < 0.05 {
                continue;
            }
            for &c in ch.kind.crease_columns() {
                if blocked(r, c) || blocked(r + 1, c) {
                    continue;
                }
                out.push((rows[r][c], rows[r + 1][c], s));
            }
        }
    };
    {
        let blocked = |r: usize, c: usize| junctions.iter().any(|j| j.covers_vertex(r, c, nt));
        crease_rows(&chains[0], &trunk_rows, REAR_RINGS, REAR_RINGS + TRUNK_RINGS - 1, &blocked, &mut creases);
    }

    // Branches.
    let mut public_junctions: Vec<(usize, Vec<V>, Vec<V>, Vec<V>, [u32; 2], [u32; 2])> = Vec::new();
    // Each limb's patch boundary in its column order, `(ring, column)`, for its mirror partner.
    let mut maps: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    for ci in 1..chains.len() {
        let ch = &chains[ci];
        let n = ch.kind.columns();
        let mut rows: Vec<Vec<V>> = (0..ch.places.len()).map(|r| (0..n).map(|c| V::B(BKey::Ring(ci as u16, r as i16, c as u16))).collect()).collect();
        let lpos: Vec<Vec3> = (0..n).map(|c| pos[&BKey::Ring(ci as u16, 0, c as u16)]).collect();
        let cl = lpos.iter().fold(Vec3::ZERO, |a, p| a + *p) / n as f32;
        // The opening: its vertices and positions in the branch's column order.
        let (row2, b_of_col, _foot, s0, z_mid, pr, pc): (Vec<V>, Vec<Vec3>, Vec<Option<Vec3>>, f32, f32, [u32; 2], [u32; 2]) =
            if let Some(&ji) = junction_of.get(&ci) {
                let j = &junctions[ji];
                let lp = j.boundary(nt);
                if lp.len() != n {
                    return Err(fail(format!("the junction of `{}` does not match its columns", ch.id)));
                }
                let mirrored = maps.get(&ch.mirror).filter(|_| ch.mirror != ci).and_then(|m| {
                    let o = junctions.iter().find(|o| o.chain == ch.mirror)?;
                    let same = o.k == j.k && o.p == j.p && o.q == j.q && (nt as i32 - o.c0 - o.q as i32).rem_euclid(nt as i32) == j.c0.rem_euclid(nt as i32);
                    same.then(|| {
                        (0..n)
                            .map(|jc| {
                                let (r, c) = m[(n - jc) % n];
                                (r, (nt - c) % nt)
                            })
                            .collect::<Vec<(usize, usize)>>()
                    })
                });
                let map: Vec<(usize, usize)> = match mirrored {
                    Some(m) => m,
                    None => {
                        let bpos: Vec<Vec3> = lp.iter().map(|&(r, c)| pos[&BKey::Ring(0, r as i16, c as u16)]).collect();
                        let cb = bpos.iter().fold(Vec3::ZERO, |a, p| a + *p) / n as f32;
                        let axis = (cl - cb).try_normalize().unwrap_or(ch.tube.at(0.0).t);
                        let e1 = any_perpendicular(axis);
                        let e2 = axis.cross(e1);
                        let ang = |p: Vec3, o: Vec3| {
                            let d = p - o;
                            d.dot(e2).atan2(d.dot(e1))
                        };
                        let alpha: Vec<f32> = bpos.iter().map(|p| ang(*p, cb)).collect();
                        let beta: Vec<f32> = lpos.iter().map(|p| ang(*p, cl)).collect();
                        let mut best = (f32::INFINITY, 0usize, 1i32);
                        for dir in [1i32, -1] {
                            for s in 0..n {
                                let cost: f32 = (0..n)
                                    .map(|i| {
                                        let jj = (s as i32 + dir * i as i32).rem_euclid(n as i32) as usize;
                                        wrap_angle(alpha[i] - beta[jj]).powi(2)
                                    })
                                    .sum();
                                if cost < best.0 {
                                    best = (cost, s, dir);
                                }
                            }
                        }
                        let (_, shift, dir) = best;
                        let mut m = vec![(0usize, 0usize); n];
                        for (i, &rc) in lp.iter().enumerate() {
                            m[(shift as i32 + dir * i as i32).rem_euclid(n as i32) as usize] = rc;
                        }
                        m
                    }
                };
                let row2: Vec<V> = map.iter().map(|&(r, c)| tv(r, c)).collect();
                let b: Vec<Vec3> = map.iter().map(|&(r, c)| pos[&BKey::Ring(0, r as i16, c as u16)]).collect();
                maps.insert(ci, map);
                let lo_c = j.c0.rem_euclid(nt as i32) as u32;
                let hi_c = (j.c0 + j.q as i32).rem_euclid(nt as i32) as u32;
                let foot: Vec<Option<Vec3>> = (0..n).map(|c| j.foot_in[c].then_some(j.foot[c])).collect();
                (row2, b, foot, j.s0, 0.5 * (j.z_span.0 + j.z_span.1), [j.k as u32, (j.k + j.p) as u32], [lo_c, hi_c])
            } else if Some(ci) == tail_grid {
                let ex = tail_exit.as_ref().ok_or_else(|| fail("the tail has no exit"))?;
                // The rear grid's inner loop, dorsal vertex first, matched to the tail's columns
                // (dorsal to dorsal) in the direction that does not twist.
                let lp = tail_loop(nt / 4);
                let lpb: Vec<Vec3> = lp.iter().map(|&(p, q)| pos[&BKey::Cap(0, 0, p as u8, q as u8)]).collect();
                let cb = lpb.iter().fold(Vec3::ZERO, |a, p| a + *p) / n as f32;
                let axis = (cl - cb).try_normalize().unwrap_or(ch.tube.at(0.0).t);
                let e1 = any_perpendicular(axis);
                let e2 = axis.cross(e1);
                let ang = |p: Vec3, o: Vec3| {
                    let d = p - o;
                    d.dot(e2).atan2(d.dot(e1))
                };
                let cost = |dir: i32| -> f32 {
                    (0..n)
                        .map(|i| {
                            let jj = (dir * i as i32).rem_euclid(n as i32) as usize;
                            wrap_angle(ang(lpb[i], cb) - ang(lpos[jj], cl)).powi(2)
                        })
                        .sum()
                };
                let dir = if cost(-1) <= cost(1) { -1 } else { 1 };
                let mut row2 = vec![V::Head(0); n];
                let mut b = vec![Vec3::ZERO; n];
                for (i, &(p, q)) in lp.iter().enumerate() {
                    let jj = (dir * i as i32).rem_euclid(n as i32) as usize;
                    row2[jj] = V::B(BKey::Cap(0, 0, p as u8, q as u8));
                    b[jj] = lpb[i];
                }
                (row2, b, ex.foot.iter().map(|f| Some(*f)).collect(), ex.s0, chains[0].places.first().map_or(0.0, |pl| chains[0].arc(*pl)), [0, 0], [0, 0])
            } else {
                return Err(fail(format!("chain `{}` has no junction", ch.id)));
            };
        // The middle ring: a fillet from the opening to the first ring.
        let geo = TrunkGeo { tube: &chains[0].tube, s_end, rear, front, lean: chains[0].lean };
        let r_l = ch.tube.at(s0).mean_radius();
        let r_t = geo.sec(z_mid).mean_radius();
        let tab = ch.kind.angles();
        let ring1: Vec<Vec3> = (0..n).map(|c| pos[&BKey::Ring(ci as u16, 1, c as u16)]).collect();
        let axis1 = (ring1.iter().fold(Vec3::ZERO, |a, p| a + *p) / n as f32 - cl).try_normalize().unwrap_or(ch.tube.at(s0).t);
        let radial = |p: Vec3| {
            let d = p - cl;
            d - axis1 * d.dot(axis1)
        };
        let t_first = ch.tube.at(s0).t;
        let mut mids: Vec<Vec3> = Vec::with_capacity(n);
        for c in 0..n {
            // A cubic Hermite fillet from the opening's vertex (leaving along the trunk's normal)
            // to the first ring's vertex (arriving along the branch): its midpoint lies between
            // the two and cannot overshoot the ring.
            let n_b = trunk_normal(&geo, b_of_col[c]);
            let (p0, p1) = (b_of_col[c], lpos[c]);
            let d = (p1 - p0).length();
            let (t0, t1) = (n_b * (FILLET_TANGENT * d), t_first * (FILLET_TANGENT * d));
            let mut m = (p0 + p1) * 0.5 + (t0 - t1) * 0.125;
            // Safeguards only: clear of the branch, of the trunk and of the first ring's outline,
            // and rising off the trunk from the opening.
            for _ in 0..20 {
                let s = ch.tube.closest_s(m).min(s0);
                let sec = ch.tube.at(s);
                if sec.level(m) >= 1.02 {
                    break;
                }
                let dd = m - sec.c;
                let dd = (dd - sec.t * dd.dot(sec.t)).try_normalize().unwrap_or_else(|| (sec.point(tab[c]) - sec.c).normalize_or_zero());
                m += dd * (0.02 * r_l);
            }
            let want = 1.02 * radial(p1).length();
            for _ in 0..20 {
                let rd = radial(m);
                if rd.length() >= want {
                    break;
                }
                m += rd.try_normalize().unwrap_or_else(|| radial(p1).normalize_or_zero()) * (0.02 * r_l);
            }
            for _ in 0..20 {
                let (_, _, lvl) = geo.param(m);
                let up = (m - p0).dot(n_b) >= 0.1 * (m - p0).length();
                if lvl >= 1.02 && up {
                    break;
                }
                m += n_b * (0.02 * r_t.min(r_l));
            }
            // The rise along the trunk's normal must not draw the vertex back inside the first
            // ring's outline (the tail, leaving through the rear grid, rises sideways to its axis).
            for _ in 0..40 {
                let rd = radial(m);
                if rd.length() >= want {
                    break;
                }
                m += rd.try_normalize().unwrap_or_else(|| radial(p1).normalize_or_zero()) * (0.02 * r_l);
            }
            // A limb's bridge stays on its own side of the midplane, clear of its partner's.
            if ch.kind == ChainKind::Limb && ch.side != 0 {
                let st = geo.sec(z_mid);
                let x = (m - st.c).dot(st.left);
                let side = ch.side as f32;
                let margin = 0.05 * r_t;
                if side * x < margin {
                    m += st.left * (side * margin - x);
                }
            }
            mids.push(m);
        }
        let flow0 = ch.tube.at(0.0).t;
        let mid_row: Vec<V> = (0..n).map(|c| V::B(BKey::Ring(ci as u16, -1, c as u16))).collect();
        for c in 0..n {
            let k = BKey::Ring(ci as u16, -1, c as u16);
            pos.insert(k, mids[c]);
            meta.insert(k, (ci as u16, 0.5 * s0, flow0));
        }
        public_junctions.push((ci, row2.clone(), mid_row.clone(), rows[0].clone(), pr, pc));
        let mut all = vec![row2, mid_row];
        all.append(&mut rows);
        let rows = all;
        ring_faces(&mut faces, &rows, 0.0, n, ch.seam_col, ci as u16, &|_, _| false);
        let last = rows.len() - 1;
        end_grid(&mut faces, &mut cap_keys, ch, ci, 1, &rows[last], ch.places.len() - 1, (n + 1) as f64, 0.0, None);
        crease_rows(ch, &rows[2..], 0, ch.kind.tube_rings() - 1, &|_, _| false, &mut creases);
    }
    for (k, ci, arc, p, flow) in cap_keys.drain(..) {
        pos.insert(k, p);
        meta.insert(k, (ci, arc, flow));
    }

    // ---------------------------------------------------------------- indexing
    let used: BTreeSet<BKey> = faces.iter().flat_map(|f| f.v.iter()).filter_map(|v| if let V::B(k) = v { Some(*k) } else { None }).collect();
    let body_keys: Vec<BKey> = used.into_iter().collect();
    let index: BTreeMap<BKey, u32> = body_keys.iter().enumerate().map(|(i, k)| (*k, (head_count + i) as u32)).collect();
    let id = |v: V| -> u32 {
        match v {
            V::Head(i) => i,
            V::B(k) => index[&k],
        }
    };
    let total = head_count + body_keys.len();
    let mut positions: Vec<Vec3> = Vec::with_capacity(total);
    let mut class: Vec<VClass> = Vec::with_capacity(total);
    let mut mirror: Vec<u32> = Vec::with_capacity(total);
    let mut vchain: Vec<u16> = Vec::with_capacity(total);
    let mut arc: Vec<f32> = Vec::with_capacity(total);
    let mut flow: Vec<Vec3> = Vec::with_capacity(total);
    let mut junction: Vec<bool> = vec![false; head_count];
    let tail_loop_keys: BTreeSet<(u8, u8)> =
        if tail_grid.is_some() { tail_loop(nt / 4).iter().map(|&(p, q)| (p as u8, q as u8)).collect() } else { BTreeSet::new() };
    let mut all_faces: Vec<Vec<u32>> = Vec::new();
    let mut face_uv: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut face_chart: Vec<u16> = Vec::new();
    let mut face_region: Vec<u8> = Vec::new();
    let mut crease_map: BTreeMap<(u32, u32), f32> = BTreeMap::new();
    if let Some(h) = &head {
        let c = &h.cage;
        positions.extend(c.positions.iter().copied());
        class.extend(c.class.iter().copied());
        mirror.extend(c.mirror.iter().copied());
        vchain.extend(std::iter::repeat_n(HEAD_CHAIN, head_count));
        arc.extend(std::iter::repeat_n(0.0, head_count));
        flow.extend(c.flow.iter().copied());
        for f in &c.faces {
            all_faces.push(f.clone());
            face_uv.push(f.iter().map(|&v| [c.uvs[v as usize][0] as f64, c.uvs[v as usize][1] as f64]).collect());
            face_chart.push(HEAD_CHART);
            face_region.push(0);
        }
        crease_map.extend(c.creases.iter().map(|(k, v)| (*k, *v)));
        // The neck ring belongs to the trunk.
        for (j, &hv) in head_ring.iter().enumerate() {
            let k = BKey::Ring(0, last_trunk as i16, j as u16);
            if let Some(&(ci, a, fl)) = meta.get(&k) {
                vchain[hv as usize] = ci;
                arc[hv as usize] = a;
                flow[hv as usize] = fl;
            }
        }
    }
    let mirror_key = |k: BKey| -> BKey {
        match k {
            BKey::Ring(ci, r, c) => {
                let ch = &chains[ci as usize];
                let n = ch.kind.columns() as u16;
                BKey::Ring(ch.mirror as u16, r, (n - c) % n)
            }
            BKey::Cap(ci, e, p, q) => BKey::Cap(chains[ci as usize].mirror as u16, e, q, p),
        }
    };
    for k in &body_keys {
        positions.push(pos[k]);
        class.push(VClass::Body);
        let mk = mirror_key(*k);
        mirror.push(index.get(&mk).copied().unwrap_or(index[k]));
        let (ci, a, fl) = meta[k];
        junction.push(match *k {
            BKey::Ring(0, r, c) => junctions.iter().any(|j| j.covers_vertex(r as usize, c as usize, nt)),
            BKey::Ring(_, r, _) => r <= 1,
            BKey::Cap(0, 0, p, q) => tail_loop_keys.contains(&(p, q)),
            BKey::Cap(..) => false,
        });
        vchain.push(ci);
        arc.push(a);
        flow.push(fl);
    }
    for f in &faces {
        all_faces.push(f.v.iter().map(|v| id(*v)).collect());
        face_uv.push(f.uv.clone());
        face_chart.push(f.chart);
        face_region.push(f.region);
    }
    for (a, b, s) in &creases {
        let (ia, ib) = (id(*a), id(*b));
        crease_map.insert((ia.min(ib), ia.max(ib)), *s);
    }

    // ---------------------------------------------------------------- orientation
    let flips = orientation(&all_faces)?;
    for (fi, fl) in flips.iter().enumerate() {
        if *fl {
            all_faces[fi].reverse();
            face_uv[fi].reverse();
        }
    }
    let centre = positions.iter().fold(Vec3::ZERO, |a, p| a + *p) / positions.len().max(1) as f32;
    let mut volume = 0.0f64;
    for f in &all_faces {
        let rel = |v: u32| (positions[v as usize] - centre).as_dvec3();
        for i in 1..f.len() - 1 {
            volume += rel(f[0]).dot(rel(f[i]).cross(rel(f[i + 1])));
        }
    }
    if volume < 0.0 {
        for (f, uv) in all_faces.iter_mut().zip(face_uv.iter_mut()) {
            f.reverse();
            uv.reverse();
        }
    }
    // Each region of a chart turns the same way as its faces: mirror u about 0 where it does not
    // (regions lie on either side of u = 0, so they never overlap).
    let mut regions: Vec<(u16, u8)> = face_chart.iter().copied().zip(face_region.iter().copied()).collect();
    regions.sort_unstable();
    regions.dedup();
    for reg in regions {
        let area: f64 = face_uv
            .iter()
            .zip(face_chart.iter().zip(face_region.iter()))
            .filter(|(_, (c, r))| (**c, **r) == reg)
            .map(|(uv, _)| (0..uv.len()).map(|i| uv[i][0] * uv[(i + 1) % uv.len()][1] - uv[(i + 1) % uv.len()][0] * uv[i][1]).sum::<f64>())
            .sum();
        if area < 0.0 {
            for (uv, (c, r)) in face_uv.iter_mut().zip(face_chart.iter().zip(face_region.iter())) {
                if (*c, *r) == reg {
                    for x in uv.iter_mut() {
                        x[0] = -x[0];
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------- charts and public view
    let charts: Vec<ChartScale> = chains
        .iter()
        .map(|ch| {
            let n = ch.kind.columns();
            let samples = 8;
            let mut circ = 0.0f64;
            for k in 0..samples {
                let s = ch.ends[0] + (ch.ends[1] - ch.ends[0]) * (k as f32 + 0.5) / samples as f32;
                let sec = ch.tube.at(s);
                let pts: Vec<Vec3> = (0..n).map(|c| sec.point(ch.angles[0][c])).collect();
                circ += (0..n).map(|c| (pts[(c + 1) % n] - pts[c]).length() as f64).sum::<f64>();
            }
            circ /= samples as f64;
            let rows = ch.places.len().max(2) as f64;
            ChartScale {
                node: ch.nodes.first().copied().unwrap_or(0),
                u_unit: (circ / n as f64).max(1.0e-5),
                v_unit: ((ch.ends[1] - ch.ends[0]) as f64 / rows).max(1.0e-5),
            }
        })
        .collect();
    let lookup = |v: V| -> u32 {
        match v {
            V::Head(i) => i,
            V::B(k) => index.get(&k).copied().unwrap_or(u32::MAX),
        }
    };
    let public_chains: Vec<BodyChainCage> = chains
        .iter()
        .enumerate()
        .map(|(ci, ch)| {
            let n = ch.kind.columns();
            let tube_rings: Vec<usize> = if ci == 0 { (REAR_RINGS..REAR_RINGS + TRUNK_RINGS).collect() } else { (0..ch.kind.tube_rings()).collect() };
            BodyChainCage {
                id: ch.id.clone(),
                columns: n as u32,
                rings: tube_rings
                    .iter()
                    .map(|&r| {
                        (0..n)
                            .map(|c| {
                                if ci == 0 {
                                    if junctions.iter().any(|j| j.is_interior(r, c, nt)) {
                                        u32::MAX
                                    } else {
                                        lookup(tv(r, c))
                                    }
                                } else {
                                    lookup(V::B(BKey::Ring(ci as u16, r as i16, c as u16)))
                                }
                            })
                            .collect()
                    })
                    .collect(),
                sections: tube_rings.iter().map(|&r| ch.sec(ch.places[r]).to_form()).collect(),
                angles: tube_rings.iter().map(|&r| ch.angles[r].clone()).collect(),
            }
        })
        .collect();
    let public_junctions: Vec<BodyJunction> = public_junctions
        .into_iter()
        .map(|(ci, patch, middle, root, pr, pc)| BodyJunction {
            chain: chains[ci].id.clone(),
            patch: patch.iter().map(|v| lookup(*v)).collect(),
            middle: middle.iter().map(|v| lookup(*v)).collect(),
            root: root.iter().map(|v| lookup(*v)).collect(),
            patch_rings: pr,
            patch_columns: pc,
        })
        .collect();
    let public = BodyCage {
        id: BODY_ID.to_string(),
        positions: positions.iter().map(|p| p.to_array()).collect(),
        faces: all_faces.clone(),
        creases: crease_map.iter().map(|(&(a, b), &s)| (a, b, s)).collect(),
        head_vertices: head_count as u32,
        chains: public_chains,
        junctions: public_junctions,
        neck_ring: if joined { (0..nt).map(|c| lookup(tv(last_trunk, c))).collect() } else { Vec::new() },
        head_neck_ring: head_ring.clone(),
    };
    Ok(Built { positions, faces: all_faces, face_uv, face_chart, creases: crease_map, class, mirror, vchain, arc, flow, junction, chains, charts, public })
}

/// Where a branch leaves the trunk.
struct Exit {
    /// Arc length of the branch's first ring, clear of the trunk.
    s0: f32,
    /// Where each column's surface leaves the trunk, and its trunk parameters `(z, angle)`.
    foot: Vec<Vec3>,
    params: Vec<(f32, f32)>,
    r_exit: f32,
}

fn exit_of(ch: &Chain, geo: &TrunkGeo) -> Result<Exit> {
    let n = ch.kind.columns();
    let tab = ch.kind.angles();
    let len = ch.tube.length;
    let reach = len;
    let steps = 200;
    let mut s_exit = vec![0.0f32; n];
    let mut foot = vec![Vec3::ZERO; n];
    for j in 0..n {
        let at = |s: f32| ch.tube.at(s).point(tab[j]);
        let inside = |s: f32| geo.param(at(s)).2 < 1.0;
        let mut sj = 0.0f32;
        if inside(0.0) {
            // A branch buried to its tip (a stub) leaves at its tip.
            let k = (1..=steps).find(|&k| !inside(reach * k as f32 / steps as f32)).unwrap_or(steps);
            let (mut lo, mut hi) = (reach * (k - 1) as f32 / steps as f32, reach * k as f32 / steps as f32);
            for _ in 0..20 {
                let mid = 0.5 * (lo + hi);
                if inside(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            sj = hi;
        }
        s_exit[j] = sj;
        foot[j] = at(sj);
    }
    let smax = s_exit.iter().copied().fold(0.0f32, f32::max);
    let r_exit = ch.tube.at(smax).mean_radius();
    let mut s0 = smax + 0.5 * r_exit;
    for _ in 0..40 {
        // Every vertex clear of the trunk by a share of the branch's radius (distance estimated
        // from the outline level, which grows about as the square of the radial distance).
        let clear = (0..n).all(|j| {
            let p = ch.tube.at(s0).point(tab[j]);
            let (z, _, lvl) = geo.param(p);
            let dist = (lvl.max(0.0).sqrt() - 1.0) * geo.sec(z).mean_radius();
            lvl >= 1.15 && dist >= FIRST_RING_CLEARANCE * r_exit
        });
        if clear {
            break;
        }
        s0 += 0.1 * r_exit;
    }
    // A short branch keeps its fixed ring count on the part outside the trunk (rings closer
    // together); one buried almost to its tip is a stub that starts near its tip.
    let s0 = s0.min(MAX_START * len);
    let params = foot
        .iter()
        .map(|p| {
            let (z, a, _) = geo.param(*p);
            (z, a)
        })
        .collect();
    Ok(Exit { s0, foot, params, r_exit })
}

/// True when a quad folds over itself: for one of its diagonal splits the two triangles face
/// opposite ways.
fn quad_folds(p: &[Vec3], f: &[u32]) -> bool {
    if f.len() != 4 {
        return false;
    }
    let q = |k: usize| p[f[k] as usize];
    let split = |a: usize, b: usize, c: usize, d: usize| {
        let n1 = (q(b) - q(a)).cross(q(c) - q(a));
        let n2 = (q(c) - q(a)).cross(q(d) - q(a));
        n1.dot(n2) < 0.0
    };
    split(0, 1, 2, 3) || split(1, 2, 3, 0)
}

/// Relax the `movable` vertices of folded quads towards the average of their neighbours, up to
/// six passes. Deterministic and order-independent within a pass, so mirror-symmetric input stays
/// symmetric.
pub(crate) fn untangle_folds(p: &mut [Vec3], faces: &[Vec<u32>], movable: &[bool]) {
    let mut nbrs: Vec<Vec<u32>> = vec![Vec::new(); p.len()];
    for f in faces {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            nbrs[a as usize].push(b);
            nbrs[b as usize].push(a);
        }
    }
    for n in nbrs.iter_mut() {
        n.sort_unstable();
        n.dedup();
    }
    for _ in 0..6 {
        let mut flagged = vec![false; p.len()];
        let mut any = false;
        for f in faces.iter().filter(|f| quad_folds(p, f)) {
            for &v in f.iter() {
                if movable.get(v as usize).copied().unwrap_or(false) {
                    flagged[v as usize] = true;
                    any = true;
                }
            }
        }
        if !any {
            return;
        }
        let before = p.to_vec();
        for v in 0..p.len() {
            if flagged[v] && !nbrs[v].is_empty() {
                p[v] = nbrs[v].iter().fold(Vec3::ZERO, |a, &u| a + before[u as usize]) / nbrs[v].len() as f32;
            }
        }
    }
}

/// Outward normal of the trunk's outline at `p` (the gradient of its superellipse level in the
/// section plane).
fn trunk_normal(geo: &TrunkGeo, p: Vec3) -> Vec3 {
    let (z, _, _) = geo.param(p);
    let sec = geo.sec(z);
    let e = 1.0e-3 * sec.mean_radius().max(1.0e-4);
    let g = sec.left * (sec.level(p + sec.left * e) - sec.level(p - sec.left * e)) + sec.up * (sec.level(p + sec.up * e) - sec.level(p - sec.up * e));
    g.try_normalize().or_else(|| (p - sec.c - sec.t * (p - sec.c).dot(sec.t)).try_normalize()).unwrap_or(sec.up)
}

/// True when `j`'s patch shares a vertex with any of `others`.
fn clash(j: &Junction, others: &[Junction], nt: usize) -> bool {
    others.iter().any(|o| (o.k..=o.k + o.p).any(|r| (0..=o.q as i32).any(|cc| j.covers_vertex(r, (o.c0 + cc).rem_euclid(nt as i32) as usize, nt))))
}

/// Which faces to reverse so that every shared edge is traversed both ways. Fails unless the
/// faces form a closed, orientable 2-manifold.
fn orientation(faces: &[Vec<u32>]) -> Result<Vec<bool>> {
    let mut edges: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
    for (fi, f) in faces.iter().enumerate() {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            if a == b {
                return Err(fail("a cage face repeats a vertex"));
            }
            edges.entry((a.min(b), a.max(b))).or_default().push(fi);
        }
    }
    if let Some(((a, b), fs)) = edges.iter().find(|(_, v)| v.len() != 2) {
        return Err(fail(format!("cage edge {a}-{b} has {} faces", fs.len())));
    }
    let directed = |f: &[u32], flip: bool, a: u32, b: u32| {
        (0..f.len()).any(|i| {
            let (x, y) = (f[i], f[(i + 1) % f.len()]);
            if flip {
                y == a && x == b
            } else {
                x == a && y == b
            }
        })
    };
    let mut flip = vec![false; faces.len()];
    let mut done = vec![false; faces.len()];
    for s in 0..faces.len() {
        if done[s] {
            continue;
        }
        done[s] = true;
        let mut queue = VecDeque::from([s]);
        while let Some(fi) = queue.pop_front() {
            let f = &faces[fi];
            for i in 0..f.len() {
                let (a0, b0) = (f[i], f[(i + 1) % f.len()]);
                let (a, b) = if flip[fi] { (b0, a0) } else { (a0, b0) };
                for &g in &edges[&(a.min(b), a.max(b))] {
                    if g == fi {
                        continue;
                    }
                    if done[g] {
                        if directed(&faces[g], flip[g], a, b) {
                            return Err(fail("the cage is not orientable"));
                        }
                        continue;
                    }
                    flip[g] = directed(&faces[g], false, a, b);
                    done[g] = true;
                    queue.push_back(g);
                }
            }
        }
    }
    Ok(flip)
}
