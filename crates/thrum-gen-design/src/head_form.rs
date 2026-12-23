//! The head's primary form for archetypes with a face cage (docs/head-sculpt.md, section 3): the
//! one definition of the head surface that the anatomy (landmarks, attachment and seating checks,
//! ear roots) and the mesh's face cage (placement, fit) both use.
//!
//! The form is a set of closed-form volumes in the head frame (cranium, muzzle, lower jaw, cheeks,
//! neck) composed by a table of named junctions (`junction.rs`, docs/sculptural-anatomy.md section
//! 2), computed from the anatomy graph alone (the skull
//! and muzzle bones, the muzzle's own root, the left eye, the chin, the neck and the face
//! vocabulary values). Derived points (the stop, the nose pad, the lip line's front and corners,
//! crown, occiput, cheek peaks, ear roots) are measured on it.

use crate::junction::{self, Composition, JunctionSpec, Region, Scale, Shape};
use glam::Vec3;
use std::collections::BTreeMap;
use std::f32::consts::PI;
use thrum_gen_core::{AnatomyGraph, PartKind, StructureKind};

/// The mouth the neutral (primary) pass assumes: width (of the head width), corner lift (of
/// the head height), rest smile; and the philtrum's length (of the muzzle length). A soft round
/// mammal's mouth, so the face vocabulary's own values move the lips only a little.
const NEUTRAL_MOUTH: [f32; 3] = [0.4, 0.12, 0.6];
const NEUTRAL_PHILTRUM: f32 = 0.03;
/// The steepest the closed mouth's line rises from the lip's front to a corner (rise over run).
const MOUTH_SLOPE: f32 = 0.6;
/// The skin loop round the nose pad, as a scale of the pad's outline.
pub const PAD_SKIN: f32 = 1.3;
/// The least gap between the pad's lower edge and the lip line, in face units, and the share of
/// that gap the skin loop round the pad takes below the pad.
const PHILTRUM_ROOM: f32 = 0.2;
const SKIN_SHARE: f32 = 0.35;
/// How far back along the muzzle (from the lip's front towards the muzzle's root) a mouth
/// corner may sit: a wide smile reaches back under the front of the eye.
const CORNER_REACH: f32 = 0.4;
/// The nose's patch without a pad (`nose.pad` 0), as a share of the pad's size.
const PATCH_SHRINK: f32 = 0.6;
/// How far the stop's groove sinks the stop, in head widths per unit of `stop.depth`.
pub const STOP_SINK: f32 = 0.06;
/// The muzzle's visible half-width over the muzzle section's (which also carries the whisker
/// pads' masses in the anatomy): a soft round muzzle narrower than its bony section.
const MUZZLE_FLESH: f32 = 0.8;
/// How far the cranium's front face lies in front of the skull bone's end, in head widths.
const CRANIUM_FRONT: f32 = 0.11;
/// The face's own unit of length, in head widths: the sizes of the cheeks, the jaw's reach behind
/// the corners, the blends between the volumes and the steps of the mouth's construction. It is
/// a share of the head, not the eye's radius, so the eye's size reshapes its orbit and lids and
/// leaves the cheeks, muzzle and mouth alone.
pub const FACE_UNIT: f32 = 0.1365;

/// How much `skull.dome` raises the cranium's top (of the head's height per unit of dome).
const DOME_RISE: f32 = 0.16;
/// The cranium's superellipsoid exponent below its centre, and above it for a flat (0) and a
/// spherical (1) `skull.dome`: a boxy base under a round dome.
const CRANIUM_N: f32 = 2.6;
const CRANIUM_N_DOME: [f32; 2] = [2.6, 2.0];
/// Where (of the upper half-height) the round dome's exponent starts to take over.
const DOME_FROM: f32 = 0.4;
/// The cranium's depth (front to back) over its height, before `skull.occiput`.
const CRANIUM_DEPTH: f32 = 1.0;
/// How much narrower the cranium is at its front (the brow) than across its middle.
const CRANIUM_TAPER: f32 = 0.2;
/// The ocular unit (docs/sculptural-anatomy.md section 5; docs/head-sculpt.md section 3). The
/// lids when the face does not set them (eye radii): the lid's thickness at the margin (upper,
/// lower), the lid band's width from the margin to the crease (upper, lower), and both at the
/// eye's corners (weight `cos⁴` of the meridian), where the lids close onto the ball.
pub const LID_THICK: [f32; 2] = [0.12, 0.08];
pub const LID_PLANE: [f32; 2] = [0.3, 0.18];
pub const CANTHUS_THICK: f32 = 0.05;
pub const CANTHUS_PLANE: f32 = 0.12;
/// The upper lid's crease: how sharply (degrees) the brow side turns from the lid band (its chord
/// from the margin), at no `lid.upper.crease_depth` and per unit of it. (The face cage carries the
/// band as one row of faces between the margin and the crease, so the mesh keeps a little more
/// than half of the form's turn: 40° holds the declared crease's 25° on the mesh.)
const CREASE_TURN: [f32; 2] = [40.0, 200.0];
/// The steepest the ocular skin rises or falls from the margin to the crease (rise over run): the
/// lid band follows the ball's curvature out from the margin until it is this steep, then runs on
/// straight. (A band following the ball past this would turn down the ball's side behind the
/// equator, and the dome could not leave it without a fold.)
const BAND_STEEP: f32 = 2.5;
/// How far beyond the join with the face (share of the dome's width) the dome's band reaches.
const DOME_BAND_PAST: f32 = 0.1;
/// The dome's width (eye radii) where no sector junction sets it, and the least it is brought in to
/// where the face turns away along the gaze.
const DOME_WIDTH: f32 = 0.5;
const DOME_LEAST: f32 = 0.12;
/// Over how much (eye radii) of the face's height at the crease against the lid's shell the lid
/// standing proud eases into the face standing in front.
const RISE_EASE: f32 = 0.3;
/// The lid sheet beyond the skin's join with the face falls away (per eye radius squared) under
/// the face; its thickness behind its front; how far beyond the join it reaches at all (eye radii).
const SHEET_DROP: f32 = 2.0;
const SHEET_DEPTH: f32 = 1.5;
const SHEET_REACH: f32 = 0.05;
/// The lids' clearance: the aperture's reach from the eye's centre, and the ceiling's rise beyond
/// the crease (per eye radius squared) and its depth (eye radii).
const CUT_REACH: f32 = 2.2;
const CUT_RISE: f32 = 3.0;
const CUT_DEPTH: f32 = 1.5;
/// The socket's radius round the eye's centre and how far behind the centre it closes.
pub const ORBIT_SOCKET: f32 = 1.03;
const SOCKET_BACK: f32 = 0.35;
/// The junction of the table that is the face before the ocular unit: the ocular skin is joined
/// to it, and the stop and what is built from it are measured on it.
pub const FACE_JUNCTION: &str = "neck.throat";
/// How far beside the eye's centre (eye radii, outward) the temple's mass is centred.
const TEMPLE_OUT: f32 = 0.75;

/// The jaw's angle: how far in front of the eye's centre (eye radii) and how far down the cheek's
/// lower half-height it sits.
const JAW_ANGLE: [f32; 2] = [0.6, 0.5];

/// Where the neck's end enters the cranium (head frame, from the cranium's centre): back by this
/// share of the cranium's back half-depth and down by this share of its lower half-height. The
/// head sits on the neck at the base of the skull, the neck running up into the back of it, not
/// into the middle of its underside.
pub const NECK_SEAT: [f32; 2] = [0.2, 0.55];
/// Largest half-width and half-height of the head form's neck where it enters the skull, over the
/// neck's own radius at its end (a thick neck is held by the skull's size instead).
const NECK_FLARE: [f32; 2] = [1.4, 1.15];

/// The cranium's placement and size in the head frame (the skull bone from the origin along +Y):
/// half-heights below and above its centre, the centre's height, its depth (front to back), its
/// back half-depth and the centre's place along the skull.
#[derive(Clone, Copy, Debug)]
pub struct CraniumDims {
    pub az: [f32; 2],
    pub zc: f32,
    pub depth: f32,
    pub ay_back: f32,
    pub yc: f32,
}

impl CraniumDims {
    /// From the realized skull width and height, the skull bone's length, `skull.dome` and
    /// `skull.occiput`.
    pub fn new(hw: f32, hr: f32, skull_len: f32, dome: f32, occiput: f32) -> CraniumDims {
        // `skull.dome` (0 flat .. 1 spherical brain case) raises the top: a domed skull stands well
        // above the eyes.
        let az = [0.30 * hr, (0.36 + DOME_RISE * dome) * hr];
        // The cranium hangs on the skull bone alone (an edit of the eyes never moves the skull):
        // its centre a little above the bone, its front face `CRANIUM_FRONT` head widths in
        // front of the bone's end, where the eyes sit half sunk.
        let zc = 0.036 * hr;
        // A round dome: the cranium is about as deep (front to back) as it is tall, a little
        // deeper with a fuller occiput; the front holds a little less of it than the back.
        // (Half the dome's rise deepens the skull: a domed skull is rounder, not just taller.)
        let depth = (az[0] + az[1] - 0.5 * (DOME_RISE - 0.08) * dome * hr) * (CRANIUM_DEPTH + 0.3 * (occiput - 0.5));
        let yc = skull_len + CRANIUM_FRONT * hw - 0.45 * depth;
        CraniumDims { az, zc, depth, ay_back: 0.55 * depth, yc }
    }

    /// Where the neck's end enters the cranium, head frame `(y, z)`.
    pub fn neck_seat(&self) -> (f32, f32) {
        self.neck_seat_at(NECK_SEAT)
    }

    /// The neck seat for `skull.neck_back` and `skull.neck_down` (`NECK_SEAT` unset).
    pub fn neck_seat_at(&self, seat: [f32; 2]) -> (f32, f32) {
        (self.yc - seat[0] * self.ay_back, self.zc - seat[1] * self.az[0])
    }
}

/// Topology id of the round-mammal face cage; an archetype selects it with
/// `"designs": { "head": "face.round.v2" }`.
pub const FACE_CAGE: &str = "face.round.v2";

/// A head design an archetype can select with `designs.head`: a representation built on this head
/// form. The anatomy asks the registry whether a head is on the form (its landmarks, ear and horn
/// seats, the muzzle realized by the form, the neck seat); the mesh stage maps the design's id to
/// its cage builder (`thrum_gen_mesh::face_cage`). Every shape difference between heads of one
/// design is data (the face vocabulary), not a branch on the design.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadDesign {
    /// The `designs.head` value and the cage's topology id.
    pub id: &'static str,
}

/// Every head design on the head form. A head whose archetype names none of them keeps `head.v1`.
pub const HEAD_DESIGNS: &[HeadDesign] = &[HeadDesign { id: FACE_CAGE }];

/// The head design named `name`, when it is registered.
pub fn design_named(name: &str) -> Option<&'static HeadDesign> {
    HEAD_DESIGNS.iter().find(|d| d.id == name)
}

/// The head design an archetype's part designs select (its `head` entry).
pub fn design_in(designs: Option<&BTreeMap<String, String>>) -> Option<&'static HeadDesign> {
    designs.and_then(|d| d.get("head")).and_then(|h| design_named(h))
}

/// The head design the graph's archetype selects.
pub fn design(graph: &AnatomyGraph) -> Option<&'static HeadDesign> {
    design_in(graph.design.as_ref().map(|d| &d.designs))
}

/// True when the graph's archetype selects a head design on the head form.
pub fn selected(graph: &AnatomyGraph) -> bool {
    design(graph).is_some()
}

/// Head frame: origin at the start of the skull, +Y along the skull, +Z up (the skull's up made
/// perpendicular), +X the creature's left (`Z × Y`).
#[derive(Clone, Copy, Debug)]
pub struct Frame {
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
    /// A model-space direction in the head frame.
    pub fn dir_head(self, d: Vec3) -> Vec3 {
        Vec3::new(d.dot(self.x), d.dot(self.y), d.dot(self.z))
    }
    /// A head-frame direction in model space.
    pub fn dir_world(self, d: Vec3) -> Vec3 {
        self.x * d.x + self.y * d.y + self.z * d.z
    }
}

/// A superellipsoid with separate half-axes on each side of its centre (head frame).
#[derive(Clone, Copy, Debug)]
pub struct Egg {
    pub c: Vec3,
    /// Half-axes: x, then -y / +y, then -z / +z.
    pub ax: f32,
    pub ay: [f32; 2],
    pub az: [f32; 2],
    /// Exponent below the centre and at the top (blended by height above the centre).
    pub n: f32,
    pub n_top: f32,
    /// How much narrower the front half is at its front than at the centre (`0..1`): a skull
    /// narrowing from the cheekbones to the brow.
    pub taper_front: f32,
}

impl Egg {
    pub fn sdf(&self, p: Vec3) -> f32 {
        let d = p - self.c;
        let ay = if d.y < 0.0 { self.ay[0] } else { self.ay[1] };
        let az = if d.z < 0.0 { self.az[0] } else { self.az[1] };
        let f = if d.y > 0.0 { (d.y / ay).min(1.0) } else { 0.0 };
        let ax = self.ax * (1.0 - self.taper_front * f * f);
        let n = if d.z > 0.0 && self.n_top != self.n {
            // The blend starts above the eyes' band, so the face keeps its breadth.
            let t = ((d.z / az - DOME_FROM) / (1.0 - DOME_FROM)).clamp(0.0, 1.0);
            self.n + (self.n_top - self.n) * t * t * (3.0 - 2.0 * t)
        } else {
            self.n
        };
        let s = ((d.x / ax).abs().powf(n) + (d.y / ay).abs().powf(n) + (d.z / az).abs().powf(n)).powf(1.0 / n);
        (s - 1.0) * ax.min(ay).min(az)
    }
}

/// A rounded box swept from `a` to `b` with half-width and half-height interpolated, closed by
/// domes of the given depths at both ends.
#[derive(Clone, Copy, Debug)]
pub struct Snout {
    pub a: Vec3,
    pub b: Vec3,
    pub up: Vec3,
    pub w: [f32; 2],
    pub h: [f32; 2],
    /// Offset of the section centre above the axis, at each end.
    pub lift: [f32; 2],
    pub n: f32,
    pub caps: [f32; 2],
    /// How much narrower the top of the section is than its middle (`0..1`).
    pub taper_top: f32,
}

impl Snout {
    pub fn sdf(&self, p: Vec3) -> f32 {
        let ab = self.b - self.a;
        let l = ab.length().max(1.0e-6);
        let t_axis = ab / l;
        let side = self.up.cross(t_axis).normalize_or_zero();
        let up = t_axis.cross(side).normalize_or_zero();
        let t = (p - self.a).dot(t_axis) / l;
        let tc = t.clamp(0.0, 1.0);
        let w = self.w[0] + (self.w[1] - self.w[0]) * tc;
        let h = self.h[0] + (self.h[1] - self.h[0]) * tc;
        let lift = self.lift[0] + (self.lift[1] - self.lift[0]) * tc;
        let d = p - (self.a + ab * tc + up * lift);
        let v = d.dot(up) / h;
        let u = d.dot(side) / (w * (1.0 - self.taper_top * v.clamp(0.0, 1.0)));
        let sec = ((u.abs()).powf(self.n) + (v.abs()).powf(self.n)).powf(1.0 / self.n);
        let along = if t > 1.0 {
            (t - 1.0) * l / self.caps[1].max(1.0e-6)
        } else if t < 0.0 {
            -t * l / self.caps[0].max(1.0e-6)
        } else {
            0.0
        };
        let s = (sec * sec + along * along).sqrt();
        (s - 1.0) * w.min(h)
    }
}

/// The left ocular unit (the right is its mirror; docs/sculptural-anatomy.md section 5): the lid
/// sheet over the eyeball, the clearance in front of it, the socket and the press of the face round
/// it, all in the eye's own frame and given per meridian round the gaze (`OPEN_N` even angles from
/// `tp` towards `up`, read between them by a periodic Catmull-Rom spline).
///
/// The ocular unit round one eye, per meridian round its gaze (docs/sculptural-anatomy.md section
/// 5): the lid sheet on the ball and the dome of skin round it down to the face. The lid band runs
/// from the margin (on the aperture's cone, the lid's thickness off the ball) out to the crease
/// following the ball's curvature; beyond the crease the dome falls (or, where the face stands in
/// front of the ball, rises) to the face and joins it tangentially. The face itself is not moved:
/// the lid tissue comes down to it. Heights are along the gaze from the eye's centre.
#[derive(Clone, Debug)]
pub struct Orbit {
    /// Eye centre and gaze (unit).
    pub c: Vec3,
    pub g: Vec3,
    /// Round the gaze (unit, square to it and to each other): towards the nose along the head
    /// (meridian 0) and up (a quarter turn); the face cage's loop frame.
    pub tp: Vec3,
    pub up: Vec3,
    /// The eyeball's radius and the face's unit of length.
    pub re: f32,
    pub fu: f32,
    /// Per meridian: the aperture (the lid margin's polar angle from the gaze), the lid's thickness
    /// at the margin (eye radii), the lid band's width from the margin to the crease (metres, from
    /// the gaze axis), the band's slope leaving the margin, the crease's height and the band's slope
    /// arriving there.
    pub aperture: [f32; OPEN_N],
    pub thick: [f32; OPEN_N],
    pub width: [f32; OPEN_N],
    pub margin_slope: [f32; OPEN_N],
    pub crease_h: [f32; OPEN_N],
    pub crease_slope: [f32; OPEN_N],
    /// Per meridian: the skin's slope leaving the crease (the band's arriving slope turned by the
    /// crease's angle), the dome's width from the crease to where the skin joins the face (metres),
    /// the face's height and slope there, and the dome's profile (the shares of the quadratic,
    /// cubic and circular profiles of the sector junctions round the eye).
    pub leave_slope: [f32; OPEN_N],
    pub dome: [f32; OPEN_N],
    pub join_h: [f32; OPEN_N],
    pub join_slope: [f32; OPEN_N],
    pub profile: [[f32; 3]; OPEN_N],
    /// Per meridian: the dome's height, the share of the lid band's height over the face the crease
    /// keeps (1 the band on the ball's shell, 0 the band brought down to the face).
    pub rise: [f32; OPEN_N],
    /// The crease's turn from the face (radians, 0 where the band runs into the face).
    pub turn: [f32; OPEN_N],
    /// Socket: radius round the eye's centre and how far behind the centre it closes.
    pub socket: f32,
    pub socket_back: f32,
}

/// Meridians of the ocular unit's tables.
pub const OPEN_N: usize = 32;

/// One meridian of the ocular skin: the aperture, the margin (its distance from the eye's centre
/// and from the gaze axis, its height along the gaze), the crease, the band's slopes at both ends,
/// the skin leaving the crease, the join with the face and the dome's profile shares.
#[derive(Clone, Copy, Debug)]
pub struct Meridian {
    pub alpha: f32,
    pub r_m: f32,
    pub rho_m: f32,
    pub h_m: f32,
    pub rho_c: f32,
    pub h_c: f32,
    pub s_m: f32,
    pub s_c: f32,
    /// The skin leaving the crease (slope), and where it joins the face (distance from the gaze
    /// axis, height, slope).
    pub s_l: f32,
    pub rho_j: f32,
    pub h_j: f32,
    pub s_j: f32,
    pub profile: [f32; 3],
}

/// A periodic Catmull-Rom spline through `t` at even angles round the circle, read at `psi`.
pub fn round_spline(t: &[f32; OPEN_N], psi: f32) -> f32 {
    let x = psi.rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU * OPEN_N as f32;
    let i = (x.floor() as usize).min(OPEN_N - 1);
    let f = x - i as f32;
    let at = |k: isize| t[(i as isize + k).rem_euclid(OPEN_N as isize) as usize];
    let (p0, p1, p2, p3) = (at(-1), at(0), at(1), at(2));
    let f2 = f * f;
    0.5 * (2.0 * p1 + (p2 - p0) * f + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * f2 + (3.0 * (p1 - p2) + p3 - p0) * f2 * f)
}

/// The cubic Hermite from `(r0, h0, s0)` to `(r1, h1, s1)` at `rho`: height and slope.
fn hermite3(rho: f32, r0: f32, h0: f32, s0: f32, r1: f32, h1: f32, s1: f32) -> (f32, f32) {
    let l = r1 - r0;
    let u = (rho - r0) / l;
    let (u2, u3) = (u * u, u * u * u);
    let h = (2.0 * u3 - 3.0 * u2 + 1.0) * h0 + (u3 - 2.0 * u2 + u) * l * s0 + (-2.0 * u3 + 3.0 * u2) * h1 + (u3 - u2) * l * s1;
    let dh = ((6.0 * u2 - 6.0 * u) * h0 + (3.0 * u2 - 4.0 * u + 1.0) * l * s0 + (-6.0 * u2 + 6.0 * u) * h1 + (3.0 * u2 - 2.0 * u) * l * s1) / l;
    (h, dh)
}

/// The dome of meridian `m` at `rho`, from the crease (`rho_c`, `h_c`, leaving at `s_l`) to the join
/// with the face (`rho_j`, `h_j`, `s_j`), as the shares `m.profile` of three profiles mix: the cubic Hermite (`quadratic`), the quintic Hermite with no
/// curvature at either end (`cubic`: a longer shoulder and a softer foot), and a cosine ease from
/// the crease's tangent line to the face's (`circular`).
fn dome_profile(rho: f32, m: &Meridian) -> (f32, f32) {
    let (r0, h0, s0, r1, h1, s1, w) = (m.rho_c, m.h_c, m.s_l, m.rho_j, m.h_j, m.s_j, m.profile);
    let l = r1 - r0;
    let u = ((rho - r0) / l).clamp(0.0, 1.0);
    let mut out = (0.0f32, 0.0f32);
    if w[0] > 0.0 {
        let (h, d) = hermite3(rho, r0, h0, s0, r1, h1, s1);
        out = (out.0 + w[0] * h, out.1 + w[0] * d);
    }
    if w[1] > 0.0 {
        let (u2, u3) = (u * u, u * u * u);
        let (u4, u5) = (u3 * u, u3 * u2);
        let b = [1.0 - 10.0 * u3 + 15.0 * u4 - 6.0 * u5, u - 6.0 * u3 + 8.0 * u4 - 3.0 * u5, -4.0 * u3 + 7.0 * u4 - 3.0 * u5, 10.0 * u3 - 15.0 * u4 + 6.0 * u5];
        let db = [
            -30.0 * u2 + 60.0 * u3 - 30.0 * u4,
            1.0 - 18.0 * u2 + 32.0 * u3 - 15.0 * u4,
            -12.0 * u2 + 28.0 * u3 - 15.0 * u4,
            30.0 * u2 - 60.0 * u3 + 30.0 * u4,
        ];
        let h = b[0] * h0 + b[1] * l * s0 + b[2] * l * s1 + b[3] * h1;
        let d = (db[0] * h0 + db[1] * l * s0 + db[2] * l * s1 + db[3] * h1) / l;
        out = (out.0 + w[1] * h, out.1 + w[1] * d);
    }
    if w[2] > 0.0 {
        let k = 0.5 * (1.0 - (PI * u).cos());
        let dk = 0.5 * PI * (PI * u).sin() / l;
        let (a, b) = (h0 + s0 * (rho - r0), h1 + s1 * (rho - r1));
        out = (out.0 + w[2] * ((1.0 - k) * a + k * b), out.1 + w[2] * ((1.0 - k) * s0 + k * s1 + dk * (b - a)));
    }
    out
}

impl Orbit {
    /// An ocular unit that is nowhere (a head without an eye): its regions are absent.
    pub fn idle(re: f32, fu: f32) -> Orbit {
        Orbit {
            c: Vec3::ZERO,
            g: Vec3::Y,
            tp: Vec3::X,
            up: Vec3::Z,
            re,
            fu,
            aperture: [1.0; OPEN_N],
            thick: [0.1; OPEN_N],
            width: [0.2 * re; OPEN_N],
            margin_slope: [0.0; OPEN_N],
            crease_h: [0.5 * re; OPEN_N],
            crease_slope: [0.0; OPEN_N],
            leave_slope: [0.0; OPEN_N],
            dome: [0.5 * re; OPEN_N],
            join_h: [0.5 * re; OPEN_N],
            join_slope: [0.0; OPEN_N],
            profile: [[1.0, 0.0, 0.0]; OPEN_N],
            rise: [1.0; OPEN_N],
            turn: [0.0; OPEN_N],
            socket: ORBIT_SOCKET * re,
            socket_back: SOCKET_BACK * re,
        }
    }
    /// The unit direction round the gaze at meridian `psi`.
    pub fn radial_dir(&self, psi: f32) -> Vec3 {
        (self.tp * psi.cos() + self.up * psi.sin()).normalize()
    }
    /// A point's meridian, distance from the gaze axis, height along the gaze and distance from
    /// the eye's centre.
    pub fn local(&self, p: Vec3) -> (f32, f32, f32, f32) {
        let q = p - self.c;
        let h = q.dot(self.g);
        let radial = q - self.g * h;
        (radial.dot(self.up).atan2(radial.dot(self.tp)), radial.length(), h, q.length())
    }
    /// The ocular skin at meridian `psi`.
    pub fn meridian(&self, psi: f32) -> Meridian {
        let alpha = round_spline(&self.aperture, psi);
        // (The lid's thickness off the socket, where the lid rim lies on the ball.)
        let r_m = (ORBIT_SOCKET + round_spline(&self.thick, psi)) * self.re;
        let (rho_m, h_m) = (r_m * alpha.sin(), r_m * alpha.cos());
        let rho_c = rho_m + round_spline(&self.width, psi).max(0.02 * self.re);
        let profile = {
            let p = [0, 1, 2].map(|i| round_spline(&std::array::from_fn(|k| self.profile[k][i]), psi).max(0.0));
            let s = (p[0] + p[1] + p[2]).max(1.0e-6);
            p.map(|x| x / s)
        };
        Meridian {
            alpha,
            r_m,
            rho_m,
            h_m,
            rho_c,
            h_c: round_spline(&self.crease_h, psi),
            s_m: round_spline(&self.margin_slope, psi),
            s_c: round_spline(&self.crease_slope, psi),
            s_l: round_spline(&self.leave_slope, psi),
            rho_j: rho_c + round_spline(&self.dome, psi).max(0.05 * self.re),
            h_j: round_spline(&self.join_h, psi),
            s_j: round_spline(&self.join_slope, psi),
            profile,
        }
    }
    /// The ocular skin's height along the gaze and its slope at distance `rho` from the gaze axis:
    /// the lid band from the margin to the crease (a cubic between its ends' heights and slopes;
    /// inside the margin it runs on), then the dome from the crease to where it joins the face (the
    /// sector junctions' profile). Beyond the join the sheet (`fill`) falls away under the face and
    /// the ceiling rises above it.
    pub fn skin_height(&self, m: &Meridian, rho: f32, fill: bool) -> (f32, f32) {
        if rho <= m.rho_m {
            (m.h_m + m.s_m * (rho - m.rho_m), m.s_m)
        } else if rho <= m.rho_c {
            hermite3(rho, m.rho_m, m.h_m, m.s_m, m.rho_c, m.h_c, m.s_c)
        } else if rho <= m.rho_j {
            dome_profile(rho, m)
        } else {
            let d = rho - m.rho_j;
            let k = if fill { -SHEET_DROP } else { CUT_RISE };
            (m.h_j + m.s_j * d + k * d * d / self.re, m.s_j + 2.0 * k * d / self.re)
        }
    }
    /// Signed distance-like value to the aperture's cone (negative inside it, in front of the ball
    /// where the lids leave it open).
    fn cone(rho: f32, h: f32, r: f32, alpha: f32) -> f32 {
        let d = rho.atan2(h) - alpha;
        if d.abs() < std::f32::consts::FRAC_PI_2 {
            r * d.sin()
        } else {
            r * d.signum()
        }
    }
    /// The lid sheet: the solid under the ocular skin, outside the aperture's cone, within the
    /// join's distance from the eye's centre (where the skin falls steeply behind a lateral eye the
    /// sheet does not hang down behind it).
    pub fn lid(&self, p: Vec3) -> f32 {
        let (psi, rho, h, r) = self.local(p);
        let m = self.meridian(psi);
        let (hh, dh) = self.skin_height(&m, rho, true);
        let slab = (h - hh) / (1.0 + dh * dh).sqrt();
        let reach = (m.rho_j * m.rho_j + m.h_j * m.h_j).sqrt() + SHEET_REACH * self.re;
        slab.max(hh - SHEET_DEPTH * self.re - h).max(rho - (m.rho_j + SHEET_REACH * self.re)).max(r - reach).max(-Self::cone(rho, h, r, m.alpha))
    }
    /// The lids' clearance (negative inside): the aperture's cone in front of the ball, inside the
    /// margin's distance from the gaze axis.
    pub fn clearance(&self, p: Vec3) -> f32 {
        let (psi, rho, h, r) = self.local(p);
        let m = self.meridian(psi);
        let re = self.re;
        Self::cone(rho, h, r, m.alpha).max(0.97 * re - r).max(r - CUT_REACH * re).max(rho - m.rho_m)
    }
    /// The ceiling over the ocular skin (negative inside): above the skin's height from the margin
    /// out to where it joins the face, rising steeply beyond so it cuts nothing of the face there.
    pub fn ceiling(&self, p: Vec3) -> f32 {
        let (psi, rho, h, r) = self.local(p);
        let m = self.meridian(psi);
        let re = self.re;
        let (fl, dfl) = self.skin_height(&m, rho, false);
        ((fl - h) / (1.0 + dfl * dfl).sqrt()).max(h - (fl + CUT_DEPTH * re)).max(rho - (m.rho_j + re)).max(m.rho_m - rho).max(0.97 * re - r)
    }
    /// The socket's distance (negative inside the cavity).
    pub fn socket(&self, p: Vec3) -> f32 {
        let d = p - self.c;
        (d.length() - self.socket).max(-d.dot(self.g) - self.socket_back)
    }
    /// The dome's band weight at `p` in the sector centred on meridian `about` (degrees): from the
    /// crease (0) to where the skin joins the face (1) and a third of the dome beyond it (0), on the
    /// skin (within a quarter eye radius of it along the gaze), times the sector's `cos²` share.
    pub fn dome_band(&self, p: Vec3, about: Option<f32>) -> f32 {
        let (psi, rho, h, _) = self.local(p);
        let wt = about.map_or(1.0, |deg| {
            let d = (psi - deg.to_radians() + PI).rem_euclid(std::f32::consts::TAU) - PI;
            if d.abs() < std::f32::consts::FRAC_PI_2 {
                d.cos() * d.cos()
            } else {
                0.0
            }
        });
        if wt <= 0.0 {
            return 0.0;
        }
        let m = self.meridian(psi);
        let d = m.rho_j - m.rho_c;
        if rho <= m.rho_c || rho >= m.rho_j + DOME_BAND_PAST * d {
            return 0.0;
        }
        if (h - self.skin_height(&m, rho, true).0).abs() > 0.25 * self.re {
            return 0.0;
        }
        let x = if rho <= m.rho_j { (rho - m.rho_c) / d } else { 1.0 - (rho - m.rho_j) / (DOME_BAND_PAST * d) };
        wt * x
    }
}

/// The head's regions in the head frame and the junction table composing them.
#[derive(Clone, Debug)]
pub struct Primaries {
    pub cranium: Egg,
    pub muzzle: Snout,
    pub jaw: Snout,
    pub cheek: Egg,
    /// The left whisker pad (the upper lip's cushion beside the nose, mirrored): part of the muzzle.
    pub pad: Egg,
    /// The left cheek's run forward into the whisker pad (mirrored): the zygomatic and cheek mass
    /// under the eye that carries the face into the muzzle without a waist.
    pub bridge: Snout,
    /// The left temple and zygomatic arch beside the eye's outer side (mirrored): the face's
    /// breadth at eye level, standing forward beside the eye so the eye sits in the face.
    pub temple: Egg,
    pub neck: Snout,
    /// The throat: the neck's front carried up from the neck to the jaw's angle under the eye, so the
    /// profile's underside turns down into the neck just behind the jaw instead of running on level
    /// under the skull.
    pub throat: Snout,
    /// The left brow ridge over the eye (mirrored), when the face sets `brow.ridge`.
    pub brow: Option<Egg>,
    /// Whether the cheeks (with their run) and the whisker pads are part of the form
    /// (`cheek.mass`, `whisker_pad.mass` above zero).
    pub has_cheek: bool,
    pub has_pad: bool,
    pub orbit: Option<Orbit>,
    /// The junction table the regions are composed by (docs/sculptural-anatomy.md section 2.3),
    /// and the composition it builds.
    pub table: Vec<JunctionSpec>,
    pub comp: Composition,
    /// The face's unit of length and the eyeball's radius (junction widths are written in them).
    pub fu: f32,
    pub re: f32,
}

impl Primaries {
    /// The form's regions (docs/sculptural-anatomy.md section 2.1): every volume, with its side,
    /// scale and whether data has it in the form.
    pub fn regions(&self) -> Vec<Region> {
        let r = |id: &'static str, shape: Shape, sided: bool, present: bool, scale: Scale| Region { id, shape, sided, present, scale, object: false };
        let orbit = std::sync::Arc::new(self.orbit.clone().unwrap_or_else(|| Orbit::idle(self.re, self.fu)));
        let has_orbit = self.orbit.is_some();
        vec![
            r("cranium", Shape::Egg(self.cranium), false, true, Scale::Primary),
            r("muzzle", Shape::Snout(self.muzzle), false, true, Scale::Primary),
            r("jaw", Shape::Snout(self.jaw), false, true, Scale::Primary),
            r("neck", Shape::Snout(self.neck), false, true, Scale::Primary),
            r("throat", Shape::Snout(self.throat), false, true, Scale::Primary),
            r("cheek", Shape::Egg(self.cheek), true, self.has_cheek, Scale::Secondary),
            r("whisker_pad", Shape::Egg(self.pad), true, self.has_pad, Scale::Secondary),
            r("cheek_run", Shape::Snout(self.bridge), true, self.has_cheek, Scale::Secondary),
            r("temple", Shape::Egg(self.temple), true, true, Scale::Secondary),
            r("brow", Shape::Egg(self.brow.unwrap_or(self.temple)), true, self.brow.is_some(), Scale::Secondary),
            r("lid", Shape::Lid(orbit.clone()), true, has_orbit, Scale::Tertiary),
            r("socket", Shape::Socket(orbit.clone()), true, has_orbit, Scale::Secondary),
            r("clearance", Shape::Clearance(orbit.clone()), true, has_orbit, Scale::Tertiary),
            r("ceiling", Shape::Ceiling(orbit), true, has_orbit, Scale::Tertiary),
        ]
    }

    /// The form's regions composed by its junction table (docs/sculptural-anatomy.md section 2):
    /// the one composition every query of the form reads.
    pub fn composition(&self) -> &Composition {
        &self.comp
    }

    /// The surface: every region composed by the table.
    pub fn sdf(&self, p: Vec3) -> f32 {
        self.comp.eval_bits(p, u32::MAX)
    }

    /// The upper muzzle with its whisker pads (cut down to the lids' clearance) alone.
    pub fn muzzle_pads(&self, p: Vec3, _mirrored: Vec3) -> f32 {
        self.comp.eval_bits(p, self.comp.bits(&["muzzle", "whisker_pad"]))
    }

    /// The head's volume with its eye sockets filled (by the eyes they hold): what the anatomy's
    /// attachment and seating checks measure. The surface itself is [`Self::sdf`].
    pub fn sdf_solid(&self, p: Vec3) -> f32 {
        self.comp.eval_bits(p, !self.comp.bits(&["socket"]))
    }

    /// The two masses the face is made of: the face (every region but the muzzle's) and the
    /// muzzle (upper muzzle, whisker pads and lower jaw), each composed by the same table. Where
    /// they are equal is the seam the face's junction with the muzzle fills: the muzzle's root.
    pub fn masses(&self, p: Vec3) -> (f32, f32) {
        let muzzle = self.comp.bits(&["muzzle", "whisker_pad", "jaw"]);
        (self.comp.eval_bits(p, !muzzle), self.comp.eval_bits(p, muzzle))
    }
    pub fn grad(&self, p: Vec3, eps: f32) -> Vec3 {
        let dx = Vec3::X * eps;
        let dy = Vec3::Y * eps;
        let dz = Vec3::Z * eps;
        Vec3::new(self.sdf(p + dx) - self.sdf(p - dx), self.sdf(p + dy) - self.sdf(p - dy), self.sdf(p + dz) - self.sdf(p - dz)) / (2.0 * eps)
    }

    /// Closest point on the surface by Newton steps along the gradient (`midline`: kept on x = 0).
    pub fn project(&self, mut p: Vec3, eps: f32, midline: bool) -> Vec3 {
        for _ in 0..24 {
            let f = self.sdf(p);
            if f.abs() < 1.0e-6 {
                break;
            }
            let mut g = self.grad(p, eps);
            if midline {
                g.x = 0.0;
            }
            let g2 = g.length_squared();
            if g2.is_nan() || g2 <= 1.0e-12 {
                break;
            }
            p -= g * (f / g2);
            if midline {
                p.x = 0.0;
            }
        }
        p
    }

    /// First surface crossing out of the head along `o + d·t` from an inside point `o`.
    pub fn first_exit(&self, o: Vec3, d: Vec3, len: f32) -> Option<f32> {
        const STEPS: usize = 160;
        let dt = len / STEPS as f32;
        for k in 1..=STEPS {
            let t = k as f32 * dt;
            if self.sdf(o + d * t) >= 0.0 {
                let (mut lo, mut hi) = (t - dt, t);
                for _ in 0..30 {
                    let mid = 0.5 * (lo + hi);
                    if self.sdf(o + d * mid) >= 0.0 {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                return Some(0.5 * (lo + hi));
            }
        }
        None
    }

    /// Outermost surface crossing along `o + d·t`, `t` in `0..len`.
    pub fn ray(&self, o: Vec3, d: Vec3, len: f32) -> Option<f32> {
        Self::ray_on(&|p| self.sdf(p), o, d, len)
    }

    /// [`Self::ray`] on the face before the ocular unit (junction [`FACE_JUNCTION`]): where the
    /// primary landmarks (crown, cranium points, cheek peaks, the jaw's angle) and the muzzle's
    /// (the nose pad, the points laid onto the muzzle, the lip front) are measured, so the tissue
    /// round the eyes never moves them (docs/sculptural-anatomy.md section 3, downward propagation
    /// only).
    pub fn face_ray(&self, o: Vec3, d: Vec3, len: f32) -> Option<f32> {
        Self::ray_on(&|p| self.comp.eval_through(p, FACE_JUNCTION), o, d, len)
    }

    fn ray_on(sdf: &dyn Fn(Vec3) -> f32, o: Vec3, d: Vec3, len: f32) -> Option<f32> {
        const STEPS: usize = 96;
        let dt = len / STEPS as f32;
        if sdf(o + d * len) < 0.0 {
            return None;
        }
        for k in (0..STEPS).rev() {
            let t = k as f32 * dt;
            if sdf(o + d * t) < 0.0 {
                let (mut lo, mut hi) = (t, t + dt);
                for _ in 0..30 {
                    let mid = 0.5 * (lo + hi);
                    if sdf(o + d * mid) < 0.0 {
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
}

/// The nose pad's frame on the muzzle's front: centre on the surface, outward normal (tilted
/// up), lateral and pad-up axes, half-width, half-height and how far its centre stands proud.
#[derive(Clone, Copy, Debug)]
pub struct Pad {
    pub p0: Vec3,
    pub n: Vec3,
    pub ex: Vec3,
    pub ey: Vec3,
    pub pw: f32,
    pub ph: f32,
    pub height: f32,
    shape: Option<f32>,
    notch: Option<f32>,
}

impl Pad {
    /// Height above the skin of the pad at relative radius `s` (0 centre, 1 edge).
    pub fn dome(&self, s: f32) -> f32 {
        self.height * (0.45 + 0.55 * (1.0 - (s * s).min(1.0)).sqrt())
    }

    /// The pad outline's point `k` of 8 (0 top, 2 left side, 4 bottom) scaled by `s`, in the
    /// pad's plane.
    pub fn outline(&self, k: usize, s: f32) -> Vec3 {
        let th = k as f32 * PI / 4.0;
        // A rounded heart: broad lobes at the top either side of a shallow notch, narrowing to a
        // soft point below.
        let wide = 1.0 + 0.22 * th.cos() + self.shape.map_or(0.0, |v| 0.2 * v * th.cos());
        let mut yy = self.ph * th.cos();
        match k % 8 {
            0 => yy *= 1.0 - 0.25 * self.notch.unwrap_or(0.3),
            1 | 7 => yy *= 1.12,
            4 => yy *= 1.12,
            _ => {}
        }
        self.p0 + self.ex * (self.pw * th.sin() * wide * s) + self.ey * (yy * s)
    }
}

/// What a head form is built from (model space).
#[derive(Clone, Debug)]
pub struct FormParts {
    /// The skull and muzzle bones.
    pub skull: thrum_gen_core::Segment,
    pub muzzle: thrum_gen_core::Segment,
    /// The left eyeball's centre, radius and gaze.
    pub eye: Vec3,
    pub eye_radius: f32,
    pub gaze: Vec3,
    /// The neck's end, its direction there and its radius.
    pub neck_end: Vec3,
    pub neck_dir: Vec3,
    pub neck_radius: f32,
    /// The anatomy's `nose`, `chin` and `muzzle.root` points, when it has them.
    pub nose: Option<Vec3>,
    pub chin: Option<Vec3>,
    pub muzzle_root: Option<Vec3>,
    pub nose_radii: Option<[f32; 3]>,
    /// Resolved face vocabulary values and the set ones (`face.<kind>.<param>`).
    pub face: BTreeMap<String, f32>,
    pub art: BTreeMap<String, f32>,
    /// The head's growth (0 newborn, 1 grown): the face's `muzzle.length` is an adult's.
    pub growth: f32,
    /// Edits of the head form's junctions, by junction or relation id (the graph's `junctions`).
    pub junctions: BTreeMap<String, thrum_gen_core::sculpt::JunctionEdit>,
    /// The lids' rest closures (upper, lower), the eyelid parts' construction closures (0.25 when
    /// the head has none).
    pub lid_closure: [f32; 2],
}

/// The head form of one creature.
#[derive(Clone, Debug)]
pub struct HeadForm {
    pub frame: Frame,
    pub prim: Primaries,
    /// Realized skull width and height (head widths are `hw`).
    pub hw: f32,
    pub hr: f32,
    /// Left eye centre (head frame) and eyeball radius.
    pub eye: Vec3,
    pub re: f32,
    /// The face's unit of length (`FACE_UNIT` head widths).
    pub fu: f32,
    /// The left eye's gaze (head frame, unit, pointing out to the left side).
    pub gaze: Vec3,
    /// The anatomy's nose landmark and chin (head frame, on the midline).
    pub nose: Vec3,
    pub chin: Vec3,
    /// Muzzle: its own root, the bone's end, section half-sizes at both ends.
    pub m_a: Vec3,
    pub m_b: Vec3,
    pub r1: [f32; 2],
    pub r2: [f32; 2],
    /// The nose mass's radii, when the head has one.
    pub nose_radii: Option<[f32; 3]>,
    /// Length of the skull bone (its end's head-frame `y`).
    pub skull_len: f32,
    /// The head's junction table (docs/sculptural-anatomy.md section 2.3): the default table with
    /// the graph's junction edits applied.
    pub table: Vec<JunctionSpec>,
    /// The lids' rest closures (upper, lower: the eyelid parts' construction closures).
    pub lid_closure: [f32; 2],
    /// Whether the ocular unit is measured onto the face (only the finished form does it).
    ocular: bool,
    face: BTreeMap<String, f32>,
    art: BTreeMap<String, f32>,
}

fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

impl HeadForm {
    /// The form of the graph's head, for any archetype (callers check [`selected`]); `None`
    /// without a head with a skull and a muzzle, a left eye, or a neck.
    pub fn from_graph(graph: &AnatomyGraph) -> Option<HeadForm> {
        let head = graph.nodes.iter().find(|n| n.kind == StructureKind::Head)?;
        let skull = head.segments.first()?;
        let muzzle = head.segments.get(1)?;
        let lmw = |name: &str| graph.landmarks.get(name).map(|l| v3(l.position));
        // The left eyeball: the one nearest the left eye landmark.
        let eye_w = lmw("eye.left")?;
        let mut best: Option<(f32, f32, Vec3, Vec3)> = None;
        for n in &graph.nodes {
            for p in n.parts.iter().filter(|p| p.kind == PartKind::Eyeball) {
                let c = v3(p.center);
                let d = (c - eye_w).length();
                if best.is_none_or(|b| d < b.0) {
                    let r = if p.size[1] == p.size[0] { (p.size[0] + p.size[1] + p.size[2]) / 3.0 } else { p.size[0] };
                    best = Some((d, r, c, v3(p.axes[1])));
                }
            }
        }
        let (_, re, _, axis) = best?;
        // The eye's gaze: the head's eye anchor (the lids follow it), else the eyeball's axis.
        let gaze = head.anchors.get("eye.left").map_or(axis, |a| v3(a.direction));
        let neck = head.parent.as_deref().and_then(|p| graph.node(p))?;
        let ns = neck.segments.last()?;
        HeadForm::from_parts(&FormParts {
            skull: skull.clone(),
            muzzle: muzzle.clone(),
            eye: eye_w,
            eye_radius: re,
            gaze,
            neck_end: v3(ns.end),
            neck_dir: (v3(ns.end) - v3(ns.start)).normalize_or_zero(),
            neck_radius: 0.5 * (ns.radii_end[0] + ns.radii_end[1]),
            nose: lmw("nose"),
            // The anatomy's own chin (`chin.bone`), not the `chin` landmark the form itself writes.
            chin: lmw("chin.bone").or_else(|| lmw("chin")),
            muzzle_root: lmw("muzzle.root"),
            nose_radii: head.blobs.iter().find(|b| b.name == "nose").map(|b| b.radii),
            face: graph.face.clone(),
            art: graph.art.clone(),
            growth: head.growth,
            junctions: graph.junctions.clone(),
            lid_closure: ["lid.upper.left", "lid.lower.left"].map(|id| {
                graph
                    .node(id)
                    .and_then(|n| n.parts.iter().find(|p| matches!(p.kind, PartKind::EyelidUpper | PartKind::EyelidLower)))
                    .map(|p| p.params[0])
                    .filter(|c| c.is_finite())
                    .unwrap_or(0.25)
            }),
        })
    }

    /// The form from its inputs (model space), for a head that is not yet in a graph: the
    /// anatomy's head builder measures its own muzzle on it.
    pub fn from_parts(parts: &FormParts) -> Option<HeadForm> {
        let (skull, muzzle) = (&parts.skull, &parts.muzzle);
        let o = v3(skull.start);
        let y = (v3(skull.end) - o).try_normalize()?;
        let up0 = v3(skull.up);
        let z = (up0 - y * up0.dot(y)).try_normalize()?;
        let x = z.cross(y).normalize();
        let frame = Frame { o, x, y, z };
        let lm = |p: Option<Vec3>| p.map(|p| frame.to_head(p));
        let face = parts.face.clone();
        let hw = face.get("skull.width").copied().filter(|v| *v > 0.0).unwrap_or(4.0 * skull.radii_start[0]);
        let hr = hw * face.get("skull.height").copied().filter(|v| *v > 0.0).unwrap_or(1.0);
        let re = parts.eye_radius;
        if re.is_nan() || re <= 0.0 {
            return None;
        }
        let mut eye = frame.to_head(parts.eye);
        eye.x = eye.x.abs();
        let mut gaze = frame.dir_head(parts.gaze).try_normalize().unwrap_or(Vec3::Y);
        gaze.x = gaze.x.abs();
        let r_neck = parts.neck_radius;
        let neck_c = frame.to_head(parts.neck_end);
        let neck_n = frame.dir_head(parts.neck_dir).normalize_or_zero();
        let mut nose = lm(parts.nose).unwrap_or_else(|| frame.to_head(v3(muzzle.end)));
        nose.x = 0.0;
        let mut chin = lm(parts.chin).unwrap_or_else(|| frame.to_head(v3(muzzle.end)) - Vec3::Z * (FACE_UNIT * hw));
        chin.x = 0.0;
        let mut m_a = lm(parts.muzzle_root).unwrap_or_else(|| frame.to_head(v3(muzzle.start)));
        m_a.x = 0.0;
        let mut m_b = frame.to_head(v3(muzzle.end));
        m_b.x = 0.0;
        let nose_radii = parts.nose_radii;
        let mut form = HeadForm {
            frame,
            prim: Primaries {
                cranium: Egg { c: Vec3::ZERO, ax: 1.0, ay: [1.0; 2], az: [1.0; 2], n: 2.0, n_top: 2.0, taper_front: 0.0 },
                muzzle: Snout { a: Vec3::ZERO, b: Vec3::Y, up: Vec3::Z, w: [1.0; 2], h: [1.0; 2], lift: [0.0; 2], n: 2.0, caps: [1.0; 2], taper_top: 0.0 },
                jaw: Snout { a: Vec3::ZERO, b: Vec3::Y, up: Vec3::Z, w: [1.0; 2], h: [1.0; 2], lift: [0.0; 2], n: 2.0, caps: [1.0; 2], taper_top: 0.0 },
                cheek: Egg { c: Vec3::ZERO, ax: 1.0, ay: [1.0; 2], az: [1.0; 2], n: 2.0, n_top: 2.0, taper_front: 0.0 },
                pad: Egg { c: Vec3::ZERO, ax: 1.0, ay: [1.0; 2], az: [1.0; 2], n: 2.0, n_top: 2.0, taper_front: 0.0 },
                bridge: Snout { a: Vec3::ZERO, b: Vec3::Y, up: Vec3::Z, w: [1.0; 2], h: [1.0; 2], lift: [0.0; 2], n: 2.0, caps: [1.0; 2], taper_top: 0.0 },
                neck: Snout { a: Vec3::ZERO, b: Vec3::Y, up: Vec3::Z, w: [1.0; 2], h: [1.0; 2], lift: [0.0; 2], n: 2.0, caps: [1.0; 2], taper_top: 0.0 },
                temple: Egg { c: Vec3::ZERO, ax: 1.0, ay: [1.0; 2], az: [1.0; 2], n: 2.0, n_top: 2.0, taper_front: 0.0 },
                throat: Snout { a: Vec3::ZERO, b: Vec3::Y, up: Vec3::Z, w: [1.0; 2], h: [1.0; 2], lift: [0.0; 2], n: 2.0, caps: [1.0; 2], taper_top: 0.0 },
                brow: None,
                has_cheek: true,
                has_pad: true,
                orbit: None,
                table: Vec::new(),
                comp: Composition::default(),
                fu: FACE_UNIT * hw,
                re,
            },
            hw,
            hr,
            eye,
            re,
            fu: FACE_UNIT * hw,
            gaze,
            nose,
            chin,
            m_a,
            m_b,
            r1: muzzle.radii_start,
            r2: muzzle.radii_end,
            nose_radii,
            skull_len: (v3(skull.end) - o).dot(y),
            face,
            art: parts.art.clone(),
            // (An edit the table refuses was refused when the anatomy resolved it.)
            table: junction::table_with(&parts.junctions).unwrap_or_else(|_| junction::default_table()),
            lid_closure: parts.lid_closure,
            ocular: false,
        };
        form.prim = form.primaries(neck_c, neck_n, r_neck);
        // `muzzle.length`, when the face sets it, is realized here: the visible muzzle (its end,
        // with the anatomy's nose and chin points) runs on along the muzzle's axis until the
        // form measures the set ratio. The bones keep the proportions' length.
        if let Some(t_set) = form.set_value("muzzle", "length").filter(|t| *t > 0.0 && *t < 0.9) {
            // The young keep the muzzle their proportions give and reach the face's as they grow
            // (by the square of growth, as the muzzle itself grows).
            let t = form.muzzle_length() + (t_set - form.muzzle_length()) * (parts.growth * parts.growth).clamp(0.0, 1.0);
            let (b0, n0, c0) = (form.m_b, form.nose, form.chin);
            let dir = form.m_dir();
            let len0 = form.m_len();
            let at = |form: &mut HeadForm, ext: f32| -> f32 {
                let d = dir * ext;
                form.m_b = b0 + d;
                form.nose = n0 + d;
                form.chin = c0 + d;
                form.prim = form.primaries(neck_c, neck_n, r_neck);
                form.muzzle_length() - t
            };
            let (mut x0, mut f0) = (0.0f32, form.muzzle_length() - t);
            let mut x1 = 0.25 * len0 * (-f0).signum();
            for _ in 0..if f0.abs() < 1.0e-3 { 0 } else { 12 } {
                let f1 = at(&mut form, x1);
                if f1.abs() < 1.0e-3 || (f1 - f0).abs() < 1.0e-7 {
                    break;
                }
                let x2 = (x1 - f1 * (x1 - x0) / (f1 - f0)).clamp(-0.6 * len0, 3.0 * len0);
                (x0, f0, x1) = (x1, f1, x2);
            }
        }
        // The lower face is seated on the upper lip: the lip's front (on the upper muzzle with its
        // whisker pads, from the primary lip line, so a nose or mouth value never moves the jaw),
        // the lower lip set back under it and the chin directly below (`chin.prominence`, of the
        // head's height, is the chin's depth below the lip line), sized from the room the muzzle
        // leaves, not from where the mandible's bone ends.
        let lf = form.upper_lip_front();
        let drop = form.f("chin.prominence", 0.15).max(0.02) * form.hr;
        let setback = form.lower_lip_setback();
        form.chin = Vec3::new(0.0, lf.y - setback - 0.35 * drop, lf.z - drop);
        // The finished form: the ocular unit measured onto it.
        form.ocular = true;
        form.prim = form.primaries(neck_c, neck_n, r_neck);
        Some(form)
    }

    /// The eye's outline (docs/face-vocabulary.md, `lid.*` and `canthus.*`): the lid rims' rest
    /// polar angles from the eyelids' closures and the outline values. The aperture of the ocular
    /// unit and the face cage's lid rim both read it, so the rim lies on the aperture.
    pub fn eye_shape(&self) -> crate::face::EyeShape {
        let [cu, cl] = self.lid_closure;
        let up = 1.0 + (0.45 - 1.0) * cu.clamp(0.0, 1.0 / 0.55);
        let lo = 0.9 + (0.5 - 0.9) * cl.clamp(0.0, 2.25);
        crate::face::EyeShape::from_art(&self.art, up, lo, 1.1)
    }

    /// The eye's frame round its gaze (head frame, left eye): the gaze, towards the nose along the
    /// head (loop angle 0) and up; the eye's outline (`EyeShape`) is written in it.
    pub fn eye_frame(&self) -> (Vec3, Vec3, Vec3) {
        let g = self.gaze;
        let tp = (Vec3::Y - g * g.y).try_normalize().unwrap_or(Vec3::Y);
        let up = (Vec3::Z - g * g.z - tp * (Vec3::Z - g * g.z).dot(tp)).try_normalize().unwrap_or(Vec3::Z);
        (g, tp, up)
    }

    /// The unit direction from the eye's centre at polar angle `alpha` from the gaze, loop angle
    /// `psi` round it, in the eye's frame ([`Self::eye_frame`]).
    pub fn eye_dir(&self, alpha: f32, psi: f32) -> Vec3 {
        let (g, tp, up) = self.eye_frame();
        g * alpha.cos() + (tp * psi.cos() + up * psi.sin()).normalize() * alpha.sin()
    }

    /// The lid rim's direction at loop angle `psi` (the outline's corners move a rim point round
    /// the eye, away from its loop angle).
    pub fn rim_dir(&self, psi: f32) -> Vec3 {
        let shape = self.eye_shape();
        let (a, q) = if shape.is_legacy() { (shape.legacy(psi), psi) } else { shape.rim(psi) };
        self.eye_dir(a, q)
    }

    /// The ocular unit's frame and its aperture: the eye's frame ([`Self::eye_frame`]) and per
    /// `OPEN_N` even meridians round the gaze the outline's polar angle, where a ray from the axis
    /// at the meridian leaves the outline.
    pub fn opening(&self) -> (Vec3, Vec3, Vec3, [f32; OPEN_N]) {
        use std::f32::consts::TAU;
        const N: usize = 96;
        let dirs: Vec<Vec3> = (0..N).map(|i| self.rim_dir(TAU * i as f32 / N as f32)).collect();
        // (Round the eye's gaze: an axis through the middle of the opening, under the gaze where the
        // corners are low, turned the ocular unit's tissue down with it and folded the face between
        // the eye and the muzzle; measured, it did not bring the brow side's tissue forward.)
        let (g, tp, up) = self.eye_frame();
        let pts: Vec<[f32; 2]> = dirs
            .iter()
            .map(|d| {
                let a = d.dot(g).clamp(-1.0, 1.0).acos();
                let q = d.dot(up).atan2(d.dot(tp));
                [a * q.cos(), a * q.sin()]
            })
            .collect();
        // Where a ray from the disc's centre at each meridian leaves the outline (the furthest
        // crossing, should the outline fold).
        let aperture = std::array::from_fn(|j| {
            let th = TAU * j as f32 / OPEN_N as f32;
            let d = [th.cos(), th.sin()];
            let mut best = 0.0f32;
            for i in 0..N {
                let (p, q) = (pts[i], pts[(i + 1) % N]);
                let e = [q[0] - p[0], q[1] - p[1]];
                let den = d[0] * e[1] - d[1] * e[0];
                if den.abs() < 1.0e-9 {
                    continue;
                }
                let t = (p[0] * e[1] - p[1] * e[0]) / den;
                let u = (p[0] * d[1] - p[1] * d[0]) / den;
                if t > 0.0 && (0.0..=1.0).contains(&u) {
                    best = best.max(t);
                }
            }
            if best > 0.0 {
                best
            } else {
                1.0
            }
        });
        (g, tp, up, aperture)
    }

    pub fn f(&self, key: &str, default: f32) -> f32 {
        self.face.get(key).copied().unwrap_or(default)
    }

    /// A face value that was set on the archetype (`face.<kind>.<param>` art keys).
    pub fn set_value(&self, kind: &str, param: &str) -> Option<f32> {
        crate::face::art_value(&self.art, kind, param)
    }

    /// The mouth line's height (the underside of the upper muzzle) a fraction `t` along the
    /// muzzle, from the muzzle alone.
    fn mouth_z(&self, t: f32) -> f32 {
        let c = self.m_a.lerp(self.m_b, t);
        c.z - 0.7 * (self.r1[1] + (self.r2[1] - self.r1[1]) * t)
    }

    fn primaries(&self, neck_c: Vec3, neck_n: Vec3, r_neck: f32) -> Primaries {
        let (hw, hr, re, fu) = (self.hw, self.hr, self.re, self.fu);
        // Cranium: a broad, round, slightly boxy egg whose front face carries the eyes: its surface
        // in front of the eye centre lies 0.85 eye radii ahead of it, so the eyeball sits half
        // sunk in the face and the orbit is carved around it.
        let temple = self.f("skull.temple_width", 0.92);
        let dome = self.f("skull.dome", 0.5).clamp(0.0, 1.0);
        let n_top = CRANIUM_N_DOME[0] + (CRANIUM_N_DOME[1] - CRANIUM_N_DOME[0]) * dome;
        let ax = 0.5 * hw * temple;
        let cd = CraniumDims::new(hw, hr, self.skull_len, self.f("skull.dome", 0.5), self.f("skull.occiput", 0.5));
        let (az, zc, depth, ay_b, yc) = (cd.az, cd.zc, cd.depth, cd.ay_back, cd.yc);
        // The forehead stands back from the orbits' rims between the eyes (a steep puppy forehead
        // over the stop), less so for a fuller forehead; the dome's centre stays.
        let ay_f = 0.45 * depth - (0.12 - 0.08 * self.f("forehead.fullness", 0.5)).max(0.0) * hw;
        let cranium = Egg { c: Vec3::new(0.0, yc, zc), ax, ay: [ay_b, ay_f], az, n: CRANIUM_N, n_top, taper_front: CRANIUM_TAPER };
        // Upper muzzle: the muzzle bone's sections, squarer for a less round muzzle; it reaches
        // back into the face.
        let round = self.f("muzzle.roundness", 0.6);
        let mn = 2.0 + 2.2 * (1.0 - round);
        let dir = (self.m_b - self.m_a).normalize_or_zero();
        let len = (self.m_b - self.m_a).length();
        let back = self.m_a - dir * (0.15 * len);
        let muzzle = Snout {
            a: back,
            b: self.m_b,
            up: Vec3::Z,
            w: [self.flesh() * self.r1[0], self.flesh() * self.r2[0]],
            h: [0.9 * self.r1[1], 0.9 * self.r2[1]],
            lift: [0.15 * self.r1[1], 0.15 * self.r2[1]],
            n: mn,
            caps: [0.8 * self.r1[1], 0.9 * self.r2[1]],
            taper_top: 0.35 * (1.0 - 0.5 * self.f("bridge.flatness", 0.2)),
        };
        // Cheeks: round masses below the eyes and a little behind them, beside the muzzle (their
        // front stays behind the muzzle's root, so the muzzle reads as its own mass).
        let full = self.f("cheek.fullness", 0.3);
        let cheek_mass = self.f("cheek.mass", 1.0).clamp(0.0, 1.0);
        let kc = (0.8 + 0.6 * full) * if cheek_mass < 1.0 { cheek_mass.max(0.05) } else { 1.0 };
        // (Under the eye's lower edge, so a larger eye drops the cheek by its extra radius only.)
        let cheek = Egg {
            c: Vec3::new(self.eye.x, self.eye.y - 0.2 * fu, self.eye.z - re - 0.4 * fu),
            ax: 1.15 * fu * kc,
            ay: [1.4 * fu * kc, 0.9 * fu * kc],
            az: [1.0 * fu * kc, 0.9 * fu * kc],
            n: 2.0,
            n_top: 2.0,
            taper_front: 0.0,
        };
        // The jaw's angle: on the midline under the eye's centre, at the height of the cheek's lower
        // edge (the jowl sits on it). The jaw line runs from the chin up to it and the throat turns
        // down from it into the neck.
        let angle = self.jaw_angle_from(&cheek);
        // Lower jaw: under the lip line, from the jaw's angle to the chin. Its back is raised to the
        // angle, so its underside rises from the chin into the jowl instead of running back level.
        let lip_z = self.mouth_z(0.9);
        let jh0 = 0.5 * (lip_z - self.chin.z).max(0.3 * self.r2[1]);
        let pc = self.muzzle_corner();
        let jaw_b = Vec3::new(0.0, self.chin.y + 0.2 * jh0, lip_z - 0.9 * jh0);
        // (`jaw.ramus`: a deep bar at the back for a long jaw hinged behind the eye.)
        let ha = 0.9 * jh0 * self.f("jaw.ramus", 1.0);
        let jaw_a = Vec3::new(0.0, angle.y.min(jaw_b.y - fu), angle.z + ha);
        let jaw = Snout {
            a: jaw_a,
            b: jaw_b,
            up: Vec3::Z,
            // (`chin.width`, when set, is the jaw's front half-width over the visible muzzle's.)
            w: [
                self.f("jaw.back_width", 0.6) * pc.x.max(0.5 * self.r1[0]),
                self.set_value("chin", "width").map_or(0.75 * self.r2[0], |c| c * self.flesh() * self.r2[0]),
            ],
            h: [ha, jh0],
            lift: [0.0, 0.0],
            n: 2.3,
            caps: [0.8 * jh0, jh0],
            taper_top: 0.0,
        };
        // Whisker pads: the upper lip's cushions either side of the nose, `whisker_pad.forward` of
        // the way along the muzzle, beside its axis (`whisker_pad.height` of its half-depth above
        // it), as wide as `whisker_pad.fullness` of the muzzle's width: a broad, soft muzzle front.
        let wt = self.f("whisker_pad.forward", 0.72);
        let w_full = self.f("whisker_pad.fullness", 0.18);
        let rx_t = self.flesh() * (self.r1[0] + (self.r2[0] - self.r1[0]) * wt);
        let rz_t = self.r1[1] + (self.r2[1] - self.r1[1]) * wt;
        let pad_c = self.axis_at(wt) + Vec3::X * (0.55 * rx_t) + self.m_up() * (self.f("whisker_pad.height", -0.15) * rz_t);
        let pr = [(0.45 + w_full) * rx_t, 0.3 * len, 0.75 * rz_t];
        // (`whisker_pad.mass` sizes the pads' own volume; the cheek's run keeps the full pad's size at
        // its front, so with no pads the face still grows into the muzzle with no waist.)
        let pad_mass = self.f("whisker_pad.mass", 1.0).clamp(0.0, 1.0);
        let pm = if pad_mass < 1.0 { pr.map(|r| r * pad_mass.max(0.05)) } else { pr };
        let pad = Egg { c: pad_c, ax: pm[0], ay: [1.2 * pm[1], pm[1]], az: [pm[2], 0.85 * pm[2]], n: 2.0, n_top: 2.0, taper_front: 0.0 };
        // The cheek's run into the whisker pad: from the cheek's mass under the eye forward and down
        // to the pad, as broad as the cheek at its back and the pad at its front, so the face grows
        // into the muzzle with no waist; fuller with `cheek.fullness` and `zygomatic.prominence`.
        let zyg = self.f("zygomatic.prominence", 0.35);
        let kb = 0.75 + 0.5 * full + 0.3 * zyg;
        let bridge = Snout {
            a: cheek.c + Vec3::new(-0.15 * cheek.ax, 0.2 * cheek.ay[1], 0.1 * cheek.az[1]),
            b: pad_c - Vec3::Y * (0.4 * pr[1]),
            up: Vec3::Z,
            w: [0.7 * cheek.ax * kb, pr[0]],
            h: [0.75 * cheek.az[1] * kb, 0.9 * pr[2]],
            lift: [0.0, 0.0],
            n: 2.0,
            caps: [0.7 * cheek.ay[1], 0.6 * pr[1]],
            taper_top: 0.25,
        };
        // Temple and zygomatic arch: a mass beside the eye's outer side, a little behind its centre,
        // reaching forward beside the ball (`zygomatic.prominence`), so the face is broad at eye
        // level and the eye sits in it rather than on the skull's side.
        let kt = 0.5 + zyg;
        let t_ax = 0.35 * re * kt;
        // Inside the cranium's side at eye level: it brings the skin beside the eye forward, it does
        // not widen the head.
        let side = {
            let o = Vec3::new(0.0, self.eye.y - 0.35 * re, self.eye.z);
            let n = 400;
            (0..=n).map(|k| k as f32 * hw / n as f32).find(|&t| cranium.sdf(o + Vec3::X * t) >= 0.0).unwrap_or(0.5 * hw)
        };
        let temple = Egg {
            c: Vec3::new((self.eye.x + TEMPLE_OUT * re).min(side - t_ax), self.eye.y - 0.35 * re, self.eye.z + 0.05 * re),
            ax: t_ax,
            ay: [1.3 * re, 0.8 * re * kt],
            az: [1.0 * re, 1.05 * re],
            n: 2.0,
            n_top: 2.0,
            taper_front: 0.0,
        };
        // Neck: a round cone from beyond the neck bone's end into the cranium. It flares into the
        // skull base by at most `NECK_FLARE` of its own radius, so a neck that narrows to the poll
        // stays narrower than the skull and leaves a nape above and a throat below it.
        let neck = Snout {
            a: neck_c - neck_n * (0.5 * r_neck),
            b: Vec3::new(0.0, yc - 0.3 * ay_b, zc - 0.3 * az[0]),
            up: Vec3::Z,
            w: [r_neck, (0.55 * hw).min(NECK_FLARE[0] * r_neck)],
            h: [r_neck, (0.4 * hr).min(NECK_FLARE[1] * r_neck)],
            lift: [0.0, 0.0],
            n: 2.0,
            caps: [0.2 * r_neck, 0.2 * hr],
            taper_top: 0.0,
        };
        // Throat: the neck's front carried up to the jaw's angle. Its outer side is the straight
        // line from the neck's front, a neck radius and a half down from the neck's end, to the
        // angle; `throat.fullness` swells it out of that line. It ends at the angle with a small cap,
        // so the profile turns there from the jaw line into the throat.
        let front = Vec3::new(0.0, neck_n.z, -neck_n.y).normalize_or_zero();
        let front = if front.y < 0.0 { -front } else { front };
        let low = neck_c - neck_n * (2.5 * r_neck) + front * (0.9 * r_neck);
        let line = (angle - low).normalize_or_zero();
        // Outward (forward and down) normal of the throat's line in the midline plane.
        let out = Vec3::new(0.0, line.z, -line.y);
        let out = if out.z > 0.0 { -out } else { out };
        let swell = self.f("throat.fullness", 0.1).max(0.0) * hr;
        let th = [0.5 * r_neck, 0.9 * jh0.max(0.25 * fu)];
        let throat = Snout {
            a: low - out * (th[0] - 0.5 * swell),
            b: angle - out * th[1],
            up: Vec3::Z,
            w: [0.85 * r_neck, 0.8 * jaw.w[0].max(0.6 * r_neck)],
            h: th,
            lift: [0.0, 0.0],
            n: 2.0,
            caps: [0.5 * r_neck, 0.3 * th[1]],
            taper_top: 0.0,
        };
        // The ocular unit: round the eye's opening, its lids from the face's lid values; the press
        // and the lid band's crease are measured on the composed face afterwards
        // (`HeadForm::ocular`), once the rest of the form is settled.
        let (g, _, up_g) = self.eye_frame();
        let orbit = self.lids();
        // The brow ridge: a crest over each eye, along the head above the orbit, from in front of the
        // eye back over it (`brow.ridge`).
        let ridge = self.f("brow.ridge", 0.0).clamp(0.0, 1.0);
        let brow = (ridge > 0.0).then(|| {
            let r = re * (0.45 + 0.35 * ridge);
            Egg {
                c: self.eye + up_g * (1.05 * re) + g * (0.15 * re) + Vec3::Y * (0.1 * re),
                ax: 0.75 * r,
                ay: [1.6 * r, 1.25 * r],
                az: [0.55 * r, 0.6 * r],
                n: 2.0,
                n_top: 2.0,
                taper_front: 0.0,
            }
        });
        let mut prim = Primaries {
            cranium,
            muzzle,
            jaw,
            cheek,
            pad,
            bridge,
            temple,
            neck,
            throat,
            brow,
            has_cheek: cheek_mass > 0.0,
            has_pad: pad_mass > 0.0,
            orbit: Some(orbit),
            table: self.table.clone(),
            comp: Composition::default(),
            fu,
            re,
        };
        // Every region composed by the head's junction table: the one nesting of the form.
        prim.comp = Composition::new(prim.regions(), &prim.table, fu, re).unwrap_or_else(|e| panic!("the head's junction table: {e}"));
        if self.ocular {
            self.ocular(&mut prim);
        }
        prim
    }

    /// The lids of the ocular unit from the face's lid values, before anything is measured: per
    /// meridian the aperture (the eye's outline), the lid's thickness at the margin, the lid band
    /// following the ball's curvature from the margin out to the crease, the crease's turn, and the
    /// dome's width, height and profile from the sector junctions round the eye (`orbit.*`); the
    /// crease's height and the join wait for the face ([`Self::ocular`]).
    fn lids(&self) -> Orbit {
        let re = self.re;
        let tau = std::f32::consts::TAU;
        let v = |k: &str, n: &str, d: f32| self.set_value(k, n).unwrap_or(d);
        let thick = [v("lid.upper", "thickness", LID_THICK[0]), v("lid.lower", "thickness", LID_THICK[1])];
        let plane = [v("lid.upper", "crease_height", LID_PLANE[0]), v("lid.lower", "plane", LID_PLANE[1])];
        let corner_t = [v("canthus.inner", "thickness", CANTHUS_THICK), v("canthus.outer", "thickness", CANTHUS_THICK)];
        let overhang = v("lid.upper", "overhang", 0.0);
        let turn_up = (CREASE_TURN[0] + CREASE_TURN[1] * v("lid.upper", "crease_depth", 0.0)).clamp(0.0, 60.0).to_radians();
        let (g, tp, up, aperture) = self.opening();
        let per = |f: &dyn Fn(f32) -> f32| -> [f32; OPEN_N] { std::array::from_fn(|k| f(tau * k as f32 / OPEN_N as f32)) };
        let thick_t = per(&|psi| {
            let s = psi.sin();
            let lid = if s > 0.0 { 0 } else { 1 };
            let corner = psi.cos().powi(4);
            let side = if psi.cos() > 0.0 { 0 } else { 1 };
            thick[lid] + (corner_t[side] - thick[lid]) * corner + overhang * s.max(0.0).powi(2)
        });
        // The band's width along the ball (arc length from the margin to the crease).
        let arc = per(&|psi| {
            let lid = if psi.sin() > 0.0 { 0 } else { 1 };
            let corner = psi.cos().powi(4);
            (plane[lid] + (CANTHUS_PLANE - plane[lid]) * corner) * re
        });
        let turn = per(&|psi| if psi.sin() > 0.0 { turn_up * (1.0 - psi.cos().powi(4)) } else { 0.0 });
        // The dome round the eye, sector by sector (the `follow` junctions with an `about`): its
        // width from the crease to the face, its height (the junction's strength: the share of the
        // lid band's height over the face the crease keeps) and its profile, each sector weighted by
        // `cos²` of the meridian's angle from it.
        let sectors: Vec<(f32, f32, f32, junction::Profile)> = self
            .table
            .iter()
            .filter(|j| j.op == junction::Op::Follow)
            .filter_map(|j| {
                let unit = if j.unit == junction::Unit::Fu { self.fu } else { re };
                j.about.map(|deg| (deg.to_radians(), j.width * unit, j.strength, j.profile))
            })
            .collect();
        let share = |psi: f32, about: f32| {
            let d = (psi - about + PI).rem_euclid(tau) - PI;
            if d.abs() < std::f32::consts::FRAC_PI_2 {
                d.cos() * d.cos()
            } else {
                0.0
            }
        };
        type Sector = (f32, f32, f32, junction::Profile);
        let mixed = |psi: f32, f: &dyn Fn(&Sector) -> f32, none: f32| {
            let (sum, wt) = sectors.iter().fold((0.0, 0.0), |(s, w), x| (s + share(psi, x.0) * f(x), w + share(psi, x.0)));
            if wt > 1.0e-6 {
                sum / wt
            } else {
                none
            }
        };
        let dome = per(&|psi| mixed(psi, &|x| x.1, DOME_WIDTH * re));
        let rise = per(&|psi| mixed(psi, &|x| x.2, 1.0));
        let profile: [[f32; 3]; OPEN_N] = std::array::from_fn(|k| {
            let psi = tau * k as f32 / OPEN_N as f32;
            [0u8, 1, 2].map(|i| mixed(psi, &|x| if x.3.index() == i { 1.0 } else { 0.0 }, if i == 0 { 1.0 } else { 0.0 }))
        });
        let mut o = Orbit {
            c: self.eye,
            g,
            tp,
            up,
            re,
            fu: self.fu,
            aperture,
            thick: thick_t,
            width: arc,
            margin_slope: [0.0; OPEN_N],
            crease_h: [0.0; OPEN_N],
            crease_slope: [0.0; OPEN_N],
            leave_slope: [0.0; OPEN_N],
            dome,
            join_h: [0.0; OPEN_N],
            join_slope: [0.0; OPEN_N],
            profile,
            rise,
            turn,
            socket: ORBIT_SOCKET * re,
            socket_back: SOCKET_BACK * re,
        };
        // The lid band follows the ball's curvature (a shell at the margin's distance from the eye's
        // centre) for its width from the margin, until it is `BAND_STEEP` steep; from there it runs
        // on straight. Its radial width, the crease's height and the band's slope there.
        let steepest = BAND_STEEP.atan();
        for k in 0..OPEN_N {
            let alpha = aperture[k];
            let r_m = (ORBIT_SOCKET + thick_t[k]) * re;
            let th1 = alpha + arc[k] / r_m;
            let (rho_c, h_c, s_c) = if th1 <= steepest {
                (r_m * th1.sin(), r_m * th1.cos(), -th1.tan())
            } else {
                let th0 = alpha.max(steepest).min(th1);
                let rest = (arc[k] - r_m * (th0 - alpha)).max(0.0);
                let n = (1.0 + BAND_STEEP * BAND_STEEP).sqrt();
                (r_m * th0.sin() + rest / n, r_m * th0.cos() - rest * BAND_STEEP / n, -BAND_STEEP)
            };
            let rho_m = r_m * alpha.sin();
            o.width[k] = (rho_c - rho_m).max(0.02 * re);
            o.margin_slope[k] = (-alpha.tan()).max(-BAND_STEEP);
            o.crease_h[k] = h_c;
            o.crease_slope[k] = s_c;
            let leave = (s_c.atan() + turn[k]).tan();
            o.leave_slope[k] = leave;
            o.join_h[k] = h_c + leave * o.dome[k];
            o.join_slope[k] = leave;
        }
        o
    }

    /// The ocular unit measured on the face before it (docs/sculptural-anatomy.md section 5): per
    /// meridian, the crease where the lid band stands (on the ball's shell, or where the face stands
    /// in front of the ball, on the face: the band rises into it), the skin leaving it (the band's
    /// slope turned by the crease's angle) and the dome down (or up) to the face, joining it
    /// tangentially the dome's width further out. The face is not moved.
    fn ocular(&self, prim: &mut Primaries) {
        let Some(mut o) = prim.orbit.clone() else { return };
        let re = self.re;
        let tau = std::f32::consts::TAU;
        let psi_k = |k: usize| tau * k as f32 / OPEN_N as f32;
        // The foremost crossing of the face along the gaze on the line at `rho` from the gaze axis
        // at meridian `psi`, as a height along the gaze.
        let comp = prim.comp.clone();
        let (c, g) = (o.c, o.g);
        let shell = o.clone();
        let turn_full = o.turn.iter().copied().fold(0.0f32, f32::max);
        let crossing = |psi: f32, rho: f32| -> Option<f32> {
            let base = c + shell.radial_dir(psi) * rho;
            let f = |h: f32| comp.eval_through(base + g * h, FACE_JUNCTION);
            let (top, n) = (2.5 * re, 100);
            let dh = 5.0 * re / n as f32;
            if f(top) < 0.0 {
                return None;
            }
            for i in 1..=n {
                let h = top - dh * i as f32;
                if f(h) < 0.0 {
                    let (mut lo, mut hi) = (h, h + dh);
                    for _ in 0..18 {
                        let mid = 0.5 * (lo + hi);
                        if f(mid) < 0.0 {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                    return Some(hi);
                }
            }
            None
        };
        let d = 0.05 * re;
        let slope_at = |psi: f32, rho: f32| match (crossing(psi, rho - d), crossing(psi, rho + d)) {
            (Some(a), Some(b)) => Some((b - a) / (2.0 * d)),
            _ => None,
        };
        for k in 0..OPEN_N {
            let psi = psi_k(k);
            let m = shell.meridian(psi);
            let w = m.rho_c - m.rho_m;
            let (h_sh, s_sh) = (shell.crease_h[k], shell.crease_slope[k]);
            let turn = o.turn[k];
            // The join: the dome's width beyond the crease, brought in where the face there turns
            // away along the gaze (the side of a narrowing head behind a lateral eye), so the skin
            // always joins a face it can reach.
            let mut proud_dome = shell.dome[k];
            while proud_dome >= DOME_LEAST * re {
                let rho = m.rho_c + proud_dome;
                if let (Some(_), Some(s)) = (crossing(psi, rho), slope_at(psi, rho)) {
                    if s >= -BAND_STEEP {
                        break;
                    }
                }
                proud_dome *= 0.8;
            }
            let proud_dome = proud_dome.max(DOME_LEAST * re);
            let (face_c, s_fc) = (crossing(psi, m.rho_c), slope_at(psi, m.rho_c));
            // How far the face stands in front of the lid's shell at the crease, as a share from the
            // lid standing proud of it (0) to the face standing in front (1), eased over
            // `RISE_EASE` eye radii so neighbouring meridians on either side agree.
            let t = face_c.map_or(0.0, |fc| {
                let x = ((fc - h_sh) / (RISE_EASE * re) + 0.5).clamp(0.0, 1.0);
                x * x * (3.0 - 2.0 * x)
            });
            // The lid stands proud of the face: the crease keeps the dome's height share of the
            // band's height over the face, and the skin leaves it turned by the crease's angle from
            // the band (from its chord, the margin to the crease: the band rounds over the ball, so it
            // arrives steeper still).
            let proud = {
                let (fc, s_f) = (face_c.unwrap_or(h_sh).min(h_sh), s_fc.unwrap_or(s_sh));
                let rise = o.rise[k];
                let s_arrive = s_f + rise * (s_sh - s_f);
                let h_c = fc + rise * (h_sh - fc);
                // (Where the crease's turn fades into the corners, so does the chord's share: no turn
                // there, the skin leaves at the band's own slope.)
                let chord = (h_c - m.h_m) / w;
                let share = if turn_full > 0.0 { turn / turn_full } else { 0.0 };
                let lift = (chord.atan() + turn - s_arrive.atan()).max(0.0);
                (h_c, s_arrive, (s_arrive.atan() + share * lift).tan())
            };
            // The face stands in front of the lid's shell (the cheek under a forward eye, the muzzle
            // beside it): the band rises from the margin into the face, no steeper than
            // `BAND_STEEP`, and the skin leaves the crease along the face.
            let (rising, rise_dome) = match face_c {
                Some(fc) if t > 0.0 => {
                    let h_c = fc.max(h_sh).min(m.h_m + BAND_STEEP * w);
                    let leave = if h_c == fc {
                        s_fc.unwrap_or(0.0)
                    } else {
                        crossing(psi, m.rho_c + proud_dome).map_or(0.0, |hj| ((hj - h_c) / proud_dome).clamp(-BAND_STEEP, BAND_STEEP))
                    };
                    ((h_c, (leave.atan() - turn).tan(), leave), proud_dome)
                }
                _ => (proud, proud_dome),
            };
            let mix = |a: f32, b: f32| a + t * (b - a);
            let dome = mix(proud_dome, rise_dome);
            let (h_c, s_arrive, leave) = (mix(proud.0, rising.0), mix(proud.1, rising.1), mix(proud.2, rising.2));
            let join = match (crossing(psi, m.rho_c + dome), slope_at(psi, m.rho_c + dome)) {
                (Some(h), Some(s)) => Some((h, s)),
                _ => None,
            };
            let (h_j, s_j) = join.unwrap_or((h_c - BAND_STEEP * dome, -BAND_STEEP));
            // Neither piece overshoots its ends: the dome never rises again after the crease where it
            // falls to the face (a collar round the eye) nor dips under the face (a trench), and the
            // band runs monotonically from the margin to the crease (slopes within three chords).
            let within = |s: f32, chord: f32| if chord < 0.0 { s.clamp(3.0 * chord, 0.0) } else { s.clamp(0.0, 3.0 * chord) };
            let leave_c = within(leave, (h_j - h_c) / dome);
            let s_arrive = if leave_c != leave { (leave_c.atan() - turn).tan() } else { s_arrive };
            let chord = (h_c - m.h_m) / w;
            // (A band rising from the margin into the face leaves the margin rising, along its chord:
            // flat at the margin and steep at the crease it folded where the face stands far in front
            // of the ball.)
            let s_margin = if chord > 0.0 { chord } else { shell.margin_slope[k] };
            o.margin_slope[k] = within(s_margin, chord);
            o.crease_slope[k] = within(s_arrive, chord);
            o.crease_h[k] = h_c;
            o.leave_slope[k] = leave_c;
            o.dome[k] = dome;
            o.join_h[k] = h_j;
            o.join_slope[k] = s_j;
        }
        // (Round the eye the tables are eased twice with their neighbours, so the meridians' own
        // readings of the face leave no ripple in the skin, nor a corner where the band turns from
        // standing proud of the face to rising into it.)
        let smooth = |t: &mut [f32; OPEN_N]| {
            for _ in 0..2 {
                let a = *t;
                for k in 0..OPEN_N {
                    t[k] = 0.25 * a[(k + OPEN_N - 1) % OPEN_N] + 0.5 * a[k] + 0.25 * a[(k + 1) % OPEN_N];
                }
            }
        };
        for t in [&mut o.margin_slope, &mut o.crease_h, &mut o.crease_slope, &mut o.leave_slope, &mut o.dome, &mut o.join_h, &mut o.join_slope] {
            smooth(t);
        }
        prim.orbit = Some(o);
        prim.comp = Composition::new(prim.regions(), &prim.table, prim.fu, prim.re).unwrap_or_else(|e| panic!("the head's junction table: {e}"));
    }

    /// Signed distance to the head surface (negative inside), head frame.
    pub fn sdf(&self, p: Vec3) -> f32 {
        self.prim.sdf(p)
    }

    /// The dominant region and the junction bands at a head-frame point (docs/sculptural-anatomy.md
    /// section 9, step 1). For many points build [`Primaries::composition`] once and call its
    /// `explain`.
    pub fn explain(&self, p: Vec3) -> junction::Explain {
        self.prim.composition().explain(p)
    }

    /// Signed distance to the head surface (negative inside), model space.
    pub fn sdf_world(&self, p: Vec3) -> f32 {
        self.prim.sdf(self.frame.to_head(p))
    }

    /// Signed distance to the head's volume with the eye sockets filled, model space: what a
    /// part's attachment to the head is measured against (an eye sits in its socket).
    pub fn solid_world(&self, p: Vec3) -> f32 {
        self.prim.sdf_solid(self.frame.to_head(p))
    }

    /// Small step for gradients.
    pub fn eps(&self) -> f32 {
        0.02 * self.fu
    }

    /// Longest ray the form's queries cast.
    pub fn reach(&self) -> f32 {
        2.0 * self.hw
    }

    // ---------------------------------------------------------------- the muzzle's axis

    pub fn m_dir(&self) -> Vec3 {
        (self.m_b - self.m_a).normalize_or_zero()
    }
    pub fn m_up(&self) -> Vec3 {
        let d = self.m_dir();
        (Vec3::Z - d * d.z).normalize_or_zero()
    }
    pub fn m_side(&self) -> Vec3 {
        let s = self.m_up().cross(self.m_dir()).normalize_or_zero();
        if s.x < 0.0 {
            -s
        } else {
            s
        }
    }
    pub fn m_len(&self) -> f32 {
        (self.m_b - self.m_a).length()
    }
    /// The muzzle's axis a fraction `t` along it (a little above the bone, as its volume).
    pub fn axis_at(&self, t: f32) -> Vec3 {
        self.m_a + self.m_dir() * (t * self.m_len()) + self.m_up() * (0.15 * (self.r1[1] + (self.r2[1] - self.r1[1]) * t.clamp(0.0, 1.0)))
    }
    /// The top of the muzzle a fraction `t` along it.
    pub fn top_at(&self, t: f32) -> Vec3 {
        self.axis_at(t) + self.m_up() * (0.75 * (self.r1[1] + (self.r2[1] - self.r1[1]) * t.clamp(0.0, 1.0)))
    }
    /// Where along the muzzle its top comes out of the cranium.
    pub fn t_stop(&self) -> f32 {
        for k in 0..=200 {
            let t = -0.3 + 1.3 * k as f32 / 200.0;
            if self.prim.cranium.sdf(self.top_at(t)) > 0.0 {
                return t;
            }
        }
        0.0
    }

    /// The jaw's angle on the midline (the throat's top): under the eye, a little in front of its
    /// centre, where the cheek's round lower edge wraps it, but never above the lip line nor below
    /// the chin.
    fn jaw_angle_from(&self, cheek: &Egg) -> Vec3 {
        let lip_z = self.mouth_z(0.3);
        let (ahead, drop) = (self.f("jaw.angle_ahead", JAW_ANGLE[0]), self.f("jaw.angle_drop", JAW_ANGLE[1]));
        let z = (cheek.c.z - drop * cheek.az[0]).min(lip_z).max(self.chin.z);
        Vec3::new(0.0, self.eye.y + ahead * self.re, z)
    }

    /// The visible muzzle's half-width over its section's (`muzzle.flesh`).
    fn flesh(&self) -> f32 {
        self.f("muzzle.flesh", MUZZLE_FLESH)
    }

    /// True when the face sets `mouth.corner.reach`: the corner (the face's mouth width and its
    /// reach back along the muzzle) is then primary, a long jaw's mouth line being structure.
    pub fn corner_primary(&self) -> bool {
        self.set_value("mouth.corner", "reach").is_some()
    }

    /// How far the nose pad stands out, 1 a pad .. 0 none (`nose.pad`; structural, both passes).
    pub fn pad_share(&self) -> f32 {
        self.f("nose.pad", 1.0).clamp(0.0, 1.0)
    }

    /// The jaw's angle on the midline: where the jaw line from the chin turns into the throat.
    pub fn jaw_angle(&self) -> Vec3 {
        self.jaw_angle_from(&self.prim.cheek)
    }

    /// The left jaw angle on the side of the face: the jowl's lower back corner, one and a half eye radii
    /// behind the eye's centre at the height of the midline angle, on the surface straight out.
    pub fn jaw_angle_side(&self) -> Vec3 {
        let j = self.jaw_angle();
        let o = Vec3::new(0.0, self.eye.y - 1.5 * self.re, j.z);
        o + Vec3::X * self.prim.face_ray(o, Vec3::X, self.reach()).unwrap_or(self.prim.cheek.c.x)
    }

    /// A muzzle-only mouth corner (the primary pass of the cage and the jaw volume).
    fn muzzle_corner(&self) -> Vec3 {
        let t = 0.3;
        let c = self.m_a.lerp(self.m_b, t);
        Vec3::new(0.85 * (self.r1[0] + (self.r2[0] - self.r1[0]) * t), c.y, self.mouth_z(t))
    }

    // ---------------------------------------------------------------- derived points (head frame)

    /// The stop on the primary surface: on the midline where the muzzle's top leaves the cranium,
    /// on the face before the ocular unit ([`FACE_JUNCTION`]): the stop is the muzzle's root, and
    /// the tissue round the eyes (which on a short face reaches the bridge) does not move it, nor
    /// the lip line, chin and jaw built from it.
    pub fn stop_surface(&self) -> Vec3 {
        let p = self.top_at(self.t_stop());
        let comp = self.prim.composition();
        let f = |q: Vec3| comp.eval_through(q, FACE_JUNCTION);
        let mut q = Vec3::new(0.0, p.y, p.z);
        let eps = self.eps();
        for _ in 0..24 {
            let v = f(q);
            if v.abs() < 1.0e-6 {
                break;
            }
            let g = Vec3::new(0.0, f(q + Vec3::Y * eps) - f(q - Vec3::Y * eps), f(q + Vec3::Z * eps) - f(q - Vec3::Z * eps)) / (2.0 * eps);
            let g2 = g.length_squared();
            if g2.is_nan() || g2 <= 1.0e-12 {
                break;
            }
            q -= g * (v / g2);
            q.x = 0.0;
        }
        q
    }

    /// The stop as the sculpted head has it: [`Self::stop_surface`] sunk by the stop's groove.
    pub fn stop(&self) -> Vec3 {
        let p = self.stop_surface();
        // The stop's groove (the face cage's `stop.groove` operator) sinks it (along the face's
        // normal before the ocular unit, as the stop itself).
        let comp = self.prim.composition();
        let (e, f) = (self.eps(), |q: Vec3| comp.eval_through(q, FACE_JUNCTION));
        let n = Vec3::new(0.0, f(p + Vec3::Y * e) - f(p - Vec3::Y * e), f(p + Vec3::Z * e) - f(p - Vec3::Z * e)).normalize_or_zero();
        p - n * (STOP_SINK * self.f("stop.depth", 0.1).max(0.0) * self.hw)
    }

    /// The point of the surface along `n` through `p` (outermost crossing near `p`).
    pub fn onto(&self, p: Vec3, n: Vec3) -> Vec3 {
        let a = 0.6 * self.r2[0];
        match self.prim.face_ray(p - n * a, n, 2.0 * a) {
            Some(t) => p - n * a + n * t,
            None => self.prim.project(p, self.eps(), false),
        }
    }

    /// The nose pad's frame, from the face vocabulary (`vocab`) or neutral defaults.
    pub fn pad(&self, vocab: bool) -> Pad {
        let nv = |n: &str| self.set_value("nose", n).filter(|_| vocab);
        let tip = self.r2[0];
        let pw = match (vocab, self.nose_radii) {
            (true, Some(r)) => (1.0 * r[0]).clamp(0.35 * tip, 1.1 * tip),
            _ => 0.8 * tip,
        };
        // `nose.height` is the pad's height over the muzzle tip's depth, when the face sets it.
        let ph = nv("height").map_or(0.72 * pw, |h| (h * self.r2[1]).clamp(0.3 * pw, 1.2 * pw));
        let c_n = self.axis_at(0.75);
        let d = if vocab {
            ((self.nose - c_n).normalize_or_zero() + self.m_up() * 0.25).normalize_or_zero()
        } else {
            (self.m_dir() + self.m_up() * 0.45).normalize_or_zero()
        };
        // Without a pad (`nose.pad` below 1) the nose's patch turns up onto the top of the snout's
        // tip: the nostrils open there as slits.
        let share = self.pad_share();
        let d = if share < 1.0 { d.lerp((self.m_up() + self.m_dir() * 0.7).normalize_or_zero(), 1.0 - share).normalize_or_zero() } else { d };
        // (A smaller patch, so on a short snout it stays clear of the stop.)
        let (pw, ph) = if share < 1.0 {
            let k = PATCH_SHRINK + (1.0 - PATCH_SHRINK) * share;
            (pw * k, ph * k)
        } else {
            (pw, ph)
        };
        let n = Vec3::new(0.0, d.y, d.z).normalize_or_zero();
        let p0 = c_n + n * self.prim.face_ray(c_n, n, self.reach()).unwrap_or(tip);
        let ex = Vec3::X;
        let ey = n.cross(ex).normalize_or_zero();
        let ey = if ey.z < 0.0 { -ey } else { ey };
        // How far the pad stands proud of the muzzle: `nose.protrusion` of the stop-to-tip length
        // when the face sets it, else from the pad's size and roundness.
        let round = 1.0 + 0.6 * (nv("roundness").unwrap_or(0.5) - 0.5);
        let height = match nv("protrusion") {
            Some(t) => t.max(0.0) * (self.m_b - self.top_at(self.t_stop())).length() * round,
            None => 0.5 * ph * round,
        };
        let height = if share < 1.0 { height * share } else { height };
        Pad { p0, n, ex, ey, pw, ph, height, shape: nv("shape"), notch: nv("top_notch") }
    }

    /// A point of the pad: outline point `k` at scale `s` dropped onto the skin and raised by
    /// the pad's dome.
    pub fn pad_point(&self, pad: &Pad, k: usize, s: f32) -> Vec3 {
        let mut p = self.onto(pad.outline(k, s), pad.n) + pad.n * pad.dome(s);
        if k % 4 == 0 {
            p.x = 0.0;
        }
        p
    }

    /// The front of the pad, its top and its bottom.
    pub fn nose_tip(&self, vocab: bool) -> Vec3 {
        let pad = self.pad(vocab);
        let mut p = self.onto(pad.p0, pad.n) + pad.n * pad.dome(0.0);
        p.x = 0.0;
        p
    }
    pub fn nose_top(&self, vocab: bool) -> Vec3 {
        self.pad_point(&self.pad(vocab), 0, 1.0)
    }
    pub fn nose_bottom(&self, vocab: bool) -> Vec3 {
        self.pad_point(&self.pad(vocab), 4, 1.0)
    }

    /// A nostril on the pad: the anatomy's nostril point (`at`, head frame) laid onto the pad's
    /// dome at its place across the pad, a little into it, so it never stands in front of the
    /// pad's tip.
    pub fn nostril_on_pad(&self, at: Vec3) -> Vec3 {
        let pad = self.pad(true);
        let d = at - pad.p0;
        let (u, v) = (d.dot(pad.ex), d.dot(pad.ey));
        let s = ((u / pad.pw).powi(2) + (v / pad.ph).powi(2)).sqrt().min(1.0);
        self.onto(pad.p0 + pad.ex * u + pad.ey * v, pad.n) + pad.n * (pad.dome(s) - 0.15 * pad.height)
    }

    /// The gap between the pad's lower edge and the lip line under it: the philtrum's length
    /// (`philtrum.length`, of the stop-to-nose-tip length) and the least room the face cage's rows
    /// between them need (the skin round the pad, the loop round the mouth and the lip band).
    pub fn philtrum_gap(&self, vocab: bool) -> f32 {
        let ml = (self.nose_tip(vocab) - self.stop()).length();
        // (Without a pad the philtrum's length places the lip line under the snout's tip: primary.)
        let vocab = vocab || self.pad_share() < 1.0;
        let phil = if vocab { self.set_value("philtrum", "length").unwrap_or(NEUTRAL_PHILTRUM) } else { NEUTRAL_PHILTRUM };
        phil.max(0.0) * ml + PHILTRUM_ROOM * self.fu
    }

    /// The pad's skin loop point `k` (of 8, 0 the top): `PAD_SKIN` pad outlines, but below the pad
    /// (points 3 to 5) at a share of the philtrum's gap, so a short philtrum keeps the rows between
    /// the pad and the lip in order.
    pub fn pad_skin(&self, pad: &Pad, k: usize, vocab: bool) -> Vec3 {
        let s = match k % 8 {
            3..=5 => {
                let drop = SKIN_SHARE * self.philtrum_gap(vocab);
                let s4 = (1.0 + drop / (1.12 * pad.ph).max(1.0e-6)).clamp(1.06, PAD_SKIN);
                if k % 8 == 4 {
                    s4
                } else {
                    0.5 * (s4 + PAD_SKIN)
                }
            }
            _ => PAD_SKIN,
        };
        self.onto(pad.outline(k, s), pad.n)
    }

    /// The front of the lip line under the nose: the philtrum's gap below the pad's lowest point
    /// (`nose.bottom`), on the front of the face.
    pub fn lip_front(&self, vocab: bool) -> Vec3 {
        let pad = self.pad(vocab);
        let edge = self.pad_point(&pad, 4, 1.0);
        let z = edge.z - self.philtrum_gap(vocab);
        let o = Vec3::new(0.0, self.m_a.y, z);
        let t = self.prim.face_ray(o, Vec3::Y, self.reach()).unwrap_or(0.0);
        Vec3::new(0.0, o.y + t, z)
    }

    /// How far the lower lip sits behind the upper lip's front: a quarter of the face unit, more
    /// with an overhanging upper lip (`lip.upper.overhang`, of the head's height).
    pub fn lower_lip_setback(&self) -> f32 {
        0.25 * self.fu + self.f("lip.upper.overhang", 0.0).max(0.0) * self.hr
    }

    /// The primary lip line's front measured on the upper muzzle and its whisker pads alone (the
    /// lower jaw is seated under it): the neutral philtrum below the pad's skin loop, but never
    /// below the upper muzzle's underside there.
    fn upper_lip_front(&self) -> Vec3 {
        let pad = self.pad(false);
        let edge = self.pad_point(&pad, 4, 1.0);
        let upper = |p: Vec3| self.prim.muzzle_pads(p, Vec3::new(p.x.abs(), p.y, p.z));
        let reach = self.reach();
        let front_at = |z: f32| -> Option<f32> {
            let o = Vec3::new(0.0, self.m_a.y, z);
            if upper(o) >= 0.0 {
                return None;
            }
            let n = 200;
            let dt = reach / n as f32;
            (1..=n).map(|k| k as f32 * dt).find(|&t| upper(o + Vec3::Y * t) >= 0.0).map(|t| o.y + t)
        };
        let mut z = edge.z - self.philtrum_gap(false);
        // Up to the upper muzzle where the line would fall under it (a thin muzzle).
        for _ in 0..40 {
            if front_at(z).is_some_and(|y| y > self.m_b.y - 0.5 * self.r2[1]) {
                break;
            }
            z += 0.05 * self.fu;
        }
        let y = front_at(z).unwrap_or(self.m_b.y);
        Vec3::new(0.0, y, z)
    }

    /// The left mouth corner: `mouth.line.width` apart (of the head width), `corner_lift` (of the
    /// head height) above the lip front plus the rest smile, on the side of the muzzle; tucked
    /// back by `mouth.corner.tuck` eye radii.
    pub fn corner(&self, vocab: bool) -> Vec3 {
        let lf = self.lip_front(vocab);
        let vocab_mouth = vocab || self.corner_primary();
        let v = |k: &str, n: &str, d: f32| if vocab_mouth { self.set_value(k, n).unwrap_or(d) } else { d };
        let half = 0.5 * v("mouth.line", "width", NEUTRAL_MOUTH[0]) * self.hw;
        let lift = v("mouth.line", "corner_lift", NEUTRAL_MOUTH[1]) * self.hr + 0.04 * v("mouth.line", "curve", NEUTRAL_MOUTH[2]).max(0.0) * self.hr;
        // Back along the muzzle from its front until its side is as wide as the mouth, at the
        // height `z`.
        let width_at = |y: f32, z: f32| -> f32 {
            let o = Vec3::new(0.0, y, z);
            if self.prim.sdf(o) >= 0.0 {
                return 0.0;
            }
            self.prim.first_exit(o, Vec3::X, self.reach()).unwrap_or(0.0)
        };
        // Never further back than `CORNER_REACH` of the way to the muzzle's root: the corners
        // stay on the muzzle, however wide the mouth.
        let y_min = lf.y - self.f("mouth.corner.reach", CORNER_REACH) * (lf.y - self.m_a.y).max(0.0);
        let back_to = |z: f32| -> f32 {
            let step = 0.05 * half;
            let mut y = lf.y;
            let mut prev = y;
            for _ in 0..200 {
                if width_at(y, z) >= half || y - step < y_min {
                    break;
                }
                prev = y;
                y -= step;
            }
            let (mut lo, mut hi) = (y, prev);
            for _ in 0..30 {
                let mid = 0.5 * (lo + hi);
                if width_at(mid, z) >= half {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        // The line rises from the lip's front to the corner no steeper than `MOUTH_SLOPE`: on a
        // short muzzle the corner lifts less.
        let y = back_to(lf.z + lift);
        let z = lf.z + lift.min(MOUTH_SLOPE * (lf.y - y).max(0.0));
        let y = back_to(z);
        // Where the muzzle is narrower than the mouth there, the corner rides out onto the
        // nearest skin towards the mouth's width.
        let w = width_at(y, z);
        let mut c = if w < half { self.prim.project(Vec3::new(half, y, z), self.eps(), false) } else { Vec3::new(w, y, z) };
        let tuck = v("mouth.corner", "tuck", 0.0);
        if tuck != 0.0 {
            c -= (self.m_dir() + Vec3::X * 0.3) * (tuck * self.fu);
        }
        c
    }

    /// The `muzzle.length` measure on this form (docs/face-vocabulary.md): stop to nose tip over
    /// occiput to nose tip, on the primary form alone (a plain pad, the stop before its groove), so
    /// a secondary face value (the nose, the stop's depth, brows, cheeks) never moves the muzzle the
    /// anatomy solves from it. The occiput is already the skin's back: no soft tissue is added.
    pub fn muzzle_length(&self) -> f32 {
        let tip = self.nose_tip(false);
        // The stop where the muzzle's top leaves the cranium, before it is dropped onto the surface
        // (which near the eyes would feel the orbits, a secondary value's neighbourhood).
        let stop = self.top_at(self.t_stop());
        (tip - stop).length() / (tip - self.occiput()).length().max(1.0e-6)
    }

    /// The crown and the occiput: the surface straight up and straight back from the cranium's
    /// centre.
    pub fn crown(&self) -> Vec3 {
        let c = self.prim.cranium.c;
        c + Vec3::Z * self.prim.face_ray(c, Vec3::Z, self.reach()).unwrap_or(self.prim.cranium.az[1])
    }
    /// The occiput is the cranium's own back (the neck's volume behind it is the nape, not the
    /// skull).
    pub fn occiput(&self) -> Vec3 {
        let c = self.prim.cranium.c;
        let cr = self.prim.cranium;
        let t = (0..=400).map(|k| k as f32 * self.reach() / 400.0).find(|&t| cr.sdf(c - Vec3::Y * t) >= 0.0).unwrap_or(cr.ay[0]);
        c - Vec3::Y * t
    }

    /// The left cheek's peak: the surface straight out from the cheek's centre.
    pub fn cheek_peak(&self) -> Vec3 {
        let c = self.prim.cheek.c;
        c + Vec3::X * self.prim.face_ray(c, Vec3::X, self.reach()).unwrap_or(self.prim.cheek.ax)
    }

    /// A point on the cranium seen from its centre at `elevation` (radians above the eye line's
    /// level) and `back` (radians behind straight out to the left), sunk `sink` below the surface.
    pub fn cranium_point(&self, elevation: f32, back: f32, sink: f32) -> Vec3 {
        let c = self.prim.cranium.c;
        let d = Vec3::new(elevation.cos() * back.cos(), -elevation.cos() * back.sin(), elevation.sin());
        let t = self.prim.face_ray(c, d, self.reach()).unwrap_or(self.prim.cranium.ax);
        c + d * (t - sink)
    }
}
