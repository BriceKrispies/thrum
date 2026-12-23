//! Face-topology head cage `face.round.v2` (docs/head-sculpt.md): the round-mammal head
//! archetype.
//!
//! The cage has a fixed topology, generated here:
//!
//! * a tube of 13 rings of 20 columns from the neck seam (ring 0, the ring `body.v1` joins) over
//!   the cranium to the muzzle root (ring 12), with concentric loops around each eye (orbit rim →
//!   socket → lid crease → lid rim on the eyeball → sack behind it) inset in the 4 × 4 block
//!   between rings 6 and 10 and columns 2 and 6; rings 10 to 12 are the blend band where the
//!   face meets the muzzle (brow line, stop, muzzle root);
//! * the muzzle's front, a patch layout filling ring 12: a 4 × 6 front grid (the ring's four
//!   grid corners are its poles) with two insets, the nose pad (8-loops: skin around the pad, pad
//!   edge, pad, a centre, and a nostril loop pair on each side) and the mouth (12-loops: the
//!   muzzle around the mouth, the lip band, the lip edge through both corners, and below it the
//!   lower lip edge, closed by a three-row pocket that fans into the corners).
//!
//! Positions are never projected onto the anatomy's mass field. They come from closed-form
//! primary volumes computed from the anatomy (cranium, muzzle, lower jaw, cheeks, neck), blended
//! with smooth unions ([`Primaries`]): landmark loops (eyes, lips, nose pad, the stop and brow on
//! the midline) are placed on the primaries, the rest is relaxed between them on the primaries'
//! surface, and the cage is then fitted so that its subdivided surface lies on that surface.
//! Concavities, planes and edges are the sculpt stack's work ([`default_stack`]).

use crate::cage::{self, loop_angle, Cage, Frame, HeadInputs, Key, Seam, VClass, COLS, CREASE, MARGIN, RIM, SACK, SOCKET};
use crate::field::MeshField;
use crate::sculpt::{self, LevelMesh, SculptRun};
use crate::subdiv::{self, PolyMesh};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::PI;
use thrum_gen_core::sculpt::{Falloff, FalloffKind, SculptKind, SculptOp, SculptRegion, SculptSide, SculptStack};
use thrum_gen_core::{AnatomyGraph, OntogenError, Result};
use thrum_gen_design::head_form::{self, HeadForm};

/// The lid rim's distance from the eye's centre (eye radii): just off the ball inside the socket
/// (the head form's lid margin stands the lid's thickness off the socket), so no skin comes within
/// 1.01 eye radii of the ball's centre.
pub(crate) const RIM_RADIUS: f32 = 1.02;
/// Crease weights of the lid's margin (a lip all round) and of the upper lid's crease at its
/// fullest turn.
const LID_MARGIN_CREASE: f32 = 2.0;
const LID_CREASE_CREASE: f32 = 2.0;
/// The share of the upper crease's fullest turn from which its seam is declared sharp.
const LID_CREASE_FROM: f32 = 0.75;
/// How far beyond the ball (face units, from the gaze axis) the orbit's boundary lies: its front half
/// (towards the nose and the muzzle) and the rest, and how much further at the block's corners.
const ORBIT_BEYOND: [f32; 4] = [0.31, 0.62, 0.11, 0.25];
/// Where the socket's skirt lies between the crease and the orbit's boundary.
const SKIRT_AT: f32 = 0.45;
/// Half the least room (eye radii from the gaze axis) between the lid's crease and the orbit's
/// boundary: the socket's skirt lies in it.
const BOUNDARY_GAP: f32 = 0.15;
/// The most the orbit's boundary lies along the form beyond the lid's crease, over its distance out
/// from the gaze axis (where the skin falls away steeply round a lateral eye).
const BOUNDARY_ARC: f32 = 1.5;
/// Topology id of the round-mammal face cage.
pub const FACE_ID: &str = head_form::FACE_CAGE;
const EYE_RING: usize = 8;
const BLOCK_R0: usize = 6;
const BLOCK_C0: usize = 2;
const BOTTOM: usize = 10;
/// The ring in front of the eyes (the brow line on the midline).
const BROW_RING: usize = 10;
/// The stop row.
const STOP_RING: usize = 11;
/// The muzzle root: the ring the front grid fills.
const ROOT_RING: usize = 12;
/// How close the muzzle's root loop may come to the eye: beyond the ball, in face units (the face
/// round the eye keeps its size when the eye grows).
const ROOT_EYE_CLEAR: f32 = 0.94;
const ROOT_EYE_ROOM: f32 = 1.0;
/// The nearest the eye's loops come to the midline, as a share of the eye's own distance from it.
const DECAL_MIDLINE: f32 = 0.3;
/// How deep the philtrum's groove sinks per unit of `philtrum.depth`, in face units.
const PHILTRUM_SINK: f32 = 0.3;
/// Crease weight of the nose pad's edge: a crisp outline.
const PAD_EDGE_CREASE: f32 = 2.0;
/// How far from the head form (face units) a final vertex may lie and still be in a junction's
/// band (`form_groups`).
const BAND_ON_FORM: f32 = 0.1;
/// How far (in steps of the mouth corner's fan) the cheek's and the blend band's rings stay from
/// the corner.
const CHEEK_FAN_CLEAR: f32 = 7.0;
/// Rows of the front grid (vertex rows `0..=FRONT_ROWS`; row 0 and the last are on ring 12).
const FRONT_ROWS: u8 = 6;
/// The eye's loops inside the orbit's boundary, outside in: the socket's skirt on the form, the
/// lid's crease, the lid's front (the margin's outer edge), the lid rim on the ball, the sack.
const EYE_LOOPS: [u8; 5] = [SOCKET, CREASE, MARGIN, RIM, SACK];
const BLOCK: [(usize, usize); 16] =
    [(6, 2), (6, 3), (6, 4), (6, 5), (6, 6), (7, 6), (8, 6), (9, 6), (10, 6), (10, 5), (10, 4), (10, 3), (10, 2), (9, 2), (8, 2), (7, 2)];
/// The nose block boundary on the front grid as (column, row), from the top midline towards the
/// left: the skin around the pad.
const NOSE_B: [(i8, u8); 8] = [(0, 1), (1, 1), (1, 2), (1, 3), (0, 3), (-1, 3), (-1, 2), (-1, 1)];
/// The mouth block boundary on the front grid as (column, row), from under the nose towards the
/// left: index 3 (9) is the left (right) side, towards the corner.
const MOUTH_B: [(i8, u8); 12] = [(0, 3), (1, 3), (2, 3), (2, 4), (2, 5), (1, 5), (0, 5), (-1, 5), (-2, 5), (-2, 4), (-2, 3), (-1, 3)];
/// The closed mouth: how far the upper lip's edge is tucked under the skin (with no upper lip
/// fullness) and how far below it the lower lip's edge sits at the front, as shares of the lip
/// line's length.
const LIP_TUCK: f32 = 0.006;
const LIP_SLIT: f32 = 0.02;
/// The tallest the lip bands above and below the lip edges stand, in face units.
const LIP_BAND_MAX: f32 = 0.5;
/// Mouth loops: around the mouth (`M1`), the lip band (`M2`), the lip edge (`SLIT`).
const M1: u8 = 0;
const M2: u8 = 1;
const SLIT: u8 = 2;
/// The left corner's index on the mouth loops.
const CORNER_K: u8 = 3;

/// A head design's cage builder.
pub(crate) type CageBuilder = fn(&AnatomyGraph, &HeadInputs, &MeshField, Seam) -> Result<Cage>;

/// The cage builder of the head design the graph's archetype selects (the registry,
/// `thrum_gen_design::head_form::HEAD_DESIGNS`, names the designs; this maps each to its builder).
pub(crate) fn builder(graph: &AnatomyGraph) -> Option<CageBuilder> {
    match head_form::design(graph)?.id {
        FACE_ID => Some(build as CageBuilder),
        _ => None,
    }
}

/// True when the graph's archetype selects a head design with a face cage.
pub(crate) fn selected(graph: &AnatomyGraph) -> bool {
    builder(graph).is_some()
}

fn err(m: impl Into<String>) -> OntogenError {
    OntogenError::new("mesh.face_cage", m.into())
}

/// The muzzle root loop's vertex beside the mouth's corner (column 6 and its mirror): placed beyond
/// the corner's fan, it is neither untangled nor fitted (either pulled it back in front of the
/// corner on a short muzzle).
fn corner_root(i: u8, j: u8, wide: bool) -> bool {
    let side = if j as usize > BOTTOM { mirror_col(j as usize) } else { j as usize };
    // (With the root loop's floor under a long jaw, `wide`, its neighbour below as well:
    // fitted or untangled it was drawn forward over the lower lip beside the corner.)
    i as usize == ROOT_RING && (side == 6 || wide && side == 7)
}

fn mirror_col(j: usize) -> usize {
    (COLS - j) % COLS
}

fn block_face(i: usize, c: usize) -> bool {
    let rows = (BLOCK_R0..BLOCK_R0 + 4).contains(&i);
    rows && ((BLOCK_C0..BLOCK_C0 + 4).contains(&c) || (BLOCK_C0..BLOCK_C0 + 4).contains(&(COLS - 1 - c)))
}

fn block_boundary_index(p: usize, q: usize) -> Option<usize> {
    BLOCK.iter().position(|&(r, c)| r == BLOCK_R0 + p && c == BLOCK_C0 + q)
}

/// Key of front-grid vertex at column `u` (`-2..=2`, positive left) and row `r`: the boundary
/// lies on ring 12.
fn fg(u: i8, r: u8) -> Key {
    let ring = ROOT_RING as u8;
    let ua = u.unsigned_abs();
    let col = if r == 0 {
        Some(ua as usize)
    } else if r == FRONT_ROWS {
        Some(10 - ua as usize)
    } else if ua == 2 {
        Some(2 + r as usize)
    } else {
        None
    };
    match col {
        Some(c) => Key::Grid(ring, if u < 0 { mirror_col(c) } else { c } as u8),
        None => Key::Front(r, u),
    }
}

fn nose_cell(u: i8, r: u8) -> bool {
    (-1..=0).contains(&u) && (1..=2).contains(&r)
}

fn mouth_cell(_u: i8, r: u8) -> bool {
    (3..=4).contains(&r)
}

/// The lip-edge vertex of mouth-loop index `k`: the upper edge and the corners are
/// `Mouth(SLIT, k)`, the lower edge `Lower(0, k)`.
fn slit_key(k: u8) -> Key {
    if (4..=8).contains(&k) {
        Key::Lower(0, k)
    } else {
        Key::Mouth(SLIT, k)
    }
}

/// Mouth-loop index of the upper (`lower` false) or lower lip edge at signed lip index `m`
/// (`-2..=2`, positive left).
fn lip_k(m: i8, lower: bool) -> u8 {
    if lower {
        (6 - m) as u8
    } else {
        m.rem_euclid(12) as u8
    }
}

fn mirror_key(k: Key) -> Key {
    match k {
        Key::Grid(i, j) => Key::Grid(i, mirror_col(j as usize) as u8),
        Key::Lower(i, k) => Key::Lower(i, ((12 - k as usize) % 12) as u8),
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

fn is_primary(k: Key) -> bool {
    match k {
        Key::Grid(_, j) => j as usize <= BOTTOM,
        Key::Lower(_, k) | Key::Mouth(_, k) => k <= 6,
        Key::Loop(s, ..) | Key::Back(s, ..) | Key::Nostril(s, ..) => s == 0,
        Key::Pocket(_, m) => m >= 0,
        Key::Cap(p, q) => p >= q,
        Key::Front(_, u) => u >= 0,
        Key::Nose(l, k) => k <= 4 || l == 2,
    }
}

fn on_midline(k: Key) -> bool {
    match k {
        Key::Grid(_, j) => j == 0 || j as usize == BOTTOM,
        Key::Lower(_, k) | Key::Mouth(_, k) => k == 0 || k == 6,
        Key::Pocket(_, m) => m == 0,
        Key::Cap(p, q) => p == q,
        Key::Front(_, u) => u == 0,
        Key::Nose(l, k) => l == 2 || k == 0 || k == 4,
        Key::Loop(..) | Key::Back(..) | Key::Nostril(..) => false,
    }
}

/// The cage's faces as symbolic keys.
fn topology() -> Vec<Vec<Key>> {
    let mut faces_k: Vec<Vec<Key>> = Vec::new();
    let g = |i: usize, j: usize| Key::Grid(i as u8, (j % COLS) as u8);
    // The tube, the eye blocks left open.
    for i in 0..ROOT_RING {
        for c in 0..COLS {
            if !block_face(i, c) {
                faces_k.push(vec![g(i, c), g(i, c + 1), g(i + 1, c + 1), g(i + 1, c)]);
            }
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
                    mirror_key(k)
                }
            })
            .collect();
        let mut loops: Vec<Vec<Key>> = vec![boundary];
        for l in EYE_LOOPS {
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
    // The front grid, the nose and mouth blocks left open.
    for r in 0..FRONT_ROWS {
        for u in -2i8..=1 {
            if nose_cell(u, r) || mouth_cell(u, r) {
                continue;
            }
            faces_k.push(vec![fg(u, r), fg(u + 1, r), fg(u + 1, r + 1), fg(u, r + 1)]);
        }
    }
    // Nose: skin → pad edge → pad, closed by four quads round the centre; the two lower ones
    // carry the nostrils.
    let nb: Vec<Key> = NOSE_B.iter().map(|&(u, r)| fg(u, r)).collect();
    let nl = |l: u8| -> Vec<Key> { (0..8u8).map(|k| Key::Nose(l, k)).collect() };
    let rings = [nb, nl(0), nl(1)];
    for w in rings.windows(2) {
        for k in 0..8 {
            let k1 = (k + 1) % 8;
            faces_k.push(vec![w[0][k], w[0][k1], w[1][k1], w[1][k]]);
        }
    }
    let n1 = |k: u8| Key::Nose(1, k % 8);
    let x = Key::Nose(2, 0);
    faces_k.push(vec![n1(0), n1(1), n1(2), x]);
    faces_k.push(vec![n1(6), n1(7), n1(0), x]);
    for (side, base) in [(0u8, [n1(2), n1(3), n1(4), x]), (1u8, [n1(6), n1(5), n1(4), x])] {
        let rim: Vec<Key> = (0..4u8).map(|k| Key::Nostril(side, 0, k)).collect();
        let deep: Vec<Key> = (0..4u8).map(|k| Key::Nostril(side, 1, k)).collect();
        for k in 0..4 {
            let k1 = (k + 1) % 4;
            faces_k.push(vec![base[k], base[k1], rim[k1], rim[k]]);
            faces_k.push(vec![rim[k], rim[k1], deep[k1], deep[k]]);
        }
        faces_k.push(deep.clone());
    }
    // Mouth: around the mouth → lip band → lip edges.
    let mb: Vec<Key> = MOUTH_B.iter().map(|&(u, r)| fg(u, r)).collect();
    let ml = |l: u8| -> Vec<Key> { (0..12u8).map(|k| Key::Mouth(l, k)).collect() };
    let slit: Vec<Key> = (0..12u8).map(slit_key).collect();
    let rings = [mb, ml(M1), ml(M2), slit];
    for w in rings.windows(2) {
        for k in 0..12 {
            let k1 = (k + 1) % 12;
            faces_k.push(vec![w[0][k], w[0][k1], w[1][k1], w[1][k]]);
        }
    }
    // The pocket: upper edge → three rows → lower edge, fanning into the corners.
    let corner = |m: i8| Key::Mouth(SLIT, if m > 0 { CORNER_K } else { 12 - CORNER_K });
    let row = |f: &dyn Fn(i8) -> Key| -> Vec<Key> { (-3i8..=3).map(|m| if m.abs() == 3 { corner(m) } else { f(m) }).collect() };
    let rows = [
        row(&|m| slit_key(lip_k(m, false))),
        row(&|m| Key::Pocket(0, m)),
        row(&|m| Key::Pocket(1, m)),
        row(&|m| Key::Pocket(2, m)),
        row(&|m| slit_key(lip_k(m, true))),
    ];
    for w in rows.windows(2) {
        let (r0, r1) = (&w[0], &w[1]);
        faces_k.push(vec![r0[0], r0[1], r1[1]]);
        for k in 1..5 {
            faces_k.push(vec![r0[k], r0[k + 1], r1[k + 1], r1[k]]);
        }
        faces_k.push(vec![r0[5], r0[6], r1[5]]);
    }
    faces_k
}

/// Build the face cage of one head. `proj` is used only to find the neck ring (ring 0) when the
/// head is not joined to a designed body; nothing of the face is projected onto it.
pub(crate) fn build(graph: &AnatomyGraph, inp: &HeadInputs, proj: &MeshField, seam: Seam) -> Result<Cage> {
    let _ = proj;
    // The head's primary form: the one definition of the head surface the anatomy measures too.
    let an = HeadForm::from_graph(graph).ok_or_else(|| err("the head has no primary form (skull, muzzle, left eye and neck)"))?;
    let frame = Frame { o: an.frame.o, x: an.frame.x, y: an.frame.y, z: an.frame.z };
    let h = |p: Vec3| frame.to_head(p);
    let y = frame.y;
    let (hw, hr) = (an.hw, an.hr);
    let prim = &an.prim;
    let re = inp.eye_radius;
    let eye = an.eye;
    let eps = an.eps();
    let neck = &graph.nodes[inp.neck];
    let r_neck = neck.segments.last().map_or(0.5 * hw, |s| 0.5 * (s.radii_end[0] + s.radii_end[1]));

    // ------------------------------------------------------------ topology
    let faces_k = topology();
    let keyset: BTreeSet<Key> = faces_k.iter().flatten().copied().collect();
    let keys: Vec<Key> = keyset.iter().copied().collect();
    let index: BTreeMap<Key, u32> = keys.iter().enumerate().map(|(i, k)| (*k, i as u32)).collect();
    let id = |k: Key| index[&k];
    let mut faces: Vec<Vec<u32>> = faces_k.iter().map(|f| f.iter().map(|k| id(*k)).collect()).collect();
    let mirror: Vec<u32> = keys.iter().map(|k| index.get(&mirror_key(*k)).copied().unwrap_or(index[k])).collect();
    cage::orient_consistently(&mut faces)?;

    // ------------------------------------------------------------ positions (head frame, left half)
    let mut hp: BTreeMap<Key, Vec3> = BTreeMap::new();
    let mut pinned: BTreeSet<Key> = BTreeSet::new();

    // Ring 0: the neck seam, on the neck's own section (the designed body overwrites it).
    let sn = seam.normal;
    let ring_up = {
        let u = frame.z - sn * frame.z.dot(sn);
        u.try_normalize().unwrap_or(frame.z)
    };
    let ring_x = sn.cross(ring_up).normalize_or_zero();
    let ring_x = if ring_x.dot(frame.x) < 0.0 { -ring_x } else { ring_x };
    for j in 0..=BOTTOM {
        let phi = 2.0 * PI * j as f32 / COLS as f32;
        let d = ring_up * phi.cos() + ring_x * phi.sin();
        hp.insert(Key::Grid(0, j as u8), h(seam.origin + d * r_neck));
        pinned.insert(Key::Grid(0, j as u8));
    }

    // The muzzle's axis.
    let (m_dir, m_len) = (an.m_dir(), an.m_len());
    let axis_at = |t: f32| an.axis_at(t);
    let t_stop = an.t_stop();
    // The mouth's front sits under the nose, where the muzzle's front dome begins.
    let t_lip = 1.0f32.max(t_stop + 0.3);
    let reach = an.reach();
    // Eyes (left). The tissue round the eye is the head form's ocular unit (its lid band, crease
    // and the face pressed round them); the eye's loops are laid on it at the places its data names
    // and fitted to it with the rest of the skin: the lid rim on the ball under the margin, the
    // lid's front on the band's margin, the crease where the band meets the face, the socket's skirt
    // and the orbit's boundary on the face round them.
    let ce = eye;
    let orb = prim.orbit.clone().ok_or_else(|| err("the head form has no ocular unit"))?;
    let (g, tp, up) = (orb.g, orb.tp, orb.up);
    let alpha_h = 1.1f32;
    let shape = an.eye_shape();
    let (alpha_up, alpha_lo) = (shape.alpha_up, shape.alpha_lo);
    let fv = |k: &str, n: &str| thrum_gen_design::face::art_value(&graph.art, k, n);
    // (The eye's outline, its rim and the lining behind it are written in the eye's own frame
    // round its gaze; the tissue round it in the ocular unit's, round the middle of the opening.)
    let dir_at = |alpha: f32, ps: f32| -> Vec3 { an.eye_dir(alpha, ps) };
    // A point at in-plane angle `psi` and distance `rho` from the eye's axis, dropped onto the
    // form along the gaze from the ocular skin's height there (out to half an eye radius beyond
    // where it joins the face, along the face's slope there; from the eye's centre further out), so
    // where the skin falls away steeply behind a lateral eye the drop does not run on down the head's
    // side. Medially it stays clear of the midline.
    let decal_raw = |psi: f32, rho: f32| -> Vec3 {
        let t = (tp * psi.cos() + up * psi.sin()).normalize();
        let mut off = t * rho;
        let min_x = DECAL_MIDLINE * ce.x;
        if ce.x + off.x < min_x && off.x < 0.0 {
            off *= (min_x - ce.x) / off.x;
        }
        let h0 = {
            let m = orb.meridian(psi);
            let r = off.length();
            if r <= m.rho_j {
                orb.skin_height(&m, r, true).0
            } else if r <= m.rho_j + 0.5 * re {
                m.h_j + m.s_j * (r - m.rho_j)
            } else {
                0.0
            }
        };
        let base = ce + off + g * h0;
        let inside0 = prim.sdf(base) < 0.0;
        if inside0 {
            let n = 60;
            let dt = 2.0 * re / n as f32;
            for i in 1..=n {
                let t = i as f32 * dt;
                if prim.sdf(base + g * t) >= 0.0 {
                    let (mut lo, mut hi) = (t - dt, t);
                    for _ in 0..30 {
                        let mid = 0.5 * (lo + hi);
                        if prim.sdf(base + g * mid) >= 0.0 {
                            hi = mid;
                        } else {
                            lo = mid;
                        }
                    }
                    return base + g * (0.5 * (lo + hi));
                }
            }
            return prim.project(base, eps, false);
        }
        let steps = 120;
        let dt = 4.0 * re / steps as f32;
        let mut prev = 0.0f32;
        for i in 1..=steps {
            let tt = i as f32 * dt;
            if prim.sdf(base - g * tt) < 0.0 {
                let (mut lo, mut hi) = (prev, tt);
                for _ in 0..30 {
                    let mid = 0.5 * (lo + hi);
                    if prim.sdf(base - g * mid) < 0.0 {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                return base - g * (0.5 * (lo + hi));
            }
            prev = tt;
        }
        prim.project(base, eps, false)
    };
    let decal = |psi: f32, rho: f32| -> Vec3 {
        let p = decal_raw(psi, rho);
        let t = (tp * psi.cos() + up * psi.sin()).normalize();
        let base = ce + t * rho + g * (0.45 * re);
        if p.x < 0.0 {
            base
        } else {
            p
        }
    };
    let radial = |p: Vec3| {
        let d = p - ce;
        d - g * d.dot(g)
    };
    let rb_angle = |p: Vec3| {
        let r = radial(p);
        r.dot(up).atan2(r.dot(tp))
    };
    // Each loop vertex's place round the gaze: the rim's own (the outline's corners move the lid
    // loops round the eye, away from the block's angles) and the lid band there.
    let lid_at: Vec<(f32, f32, f32, head_form::Meridian)> = (0..16usize)
        .map(|k| {
            let psi = loop_angle(k);
            let (a, pk) = if shape.is_legacy() { (shape.legacy(psi), psi) } else { shape.rim(psi) };
            let mk = orb.local(ce + dir_at(a, pk)).0;
            (a, pk, mk, orb.meridian(mk))
        })
        .collect();
    // The orbit's boundary (the eye block's loop) on the form, beyond the lid's crease; its front
    // half (towards the nose and the muzzle) stays closer to the eye, so the blend band in front of
    // it keeps its width, and is relaxed with the blend band between the eye and the muzzle's root.
    let mut rho_b = [0.0f32; 16];
    for k in 0..16usize {
        let psi = loop_angle(k);
        let (r, c) = BLOCK[k];
        let front = r == 10 || (r == 9 && c == 6);
        // (Beyond the ball in face units: a larger eye leaves the blend band and the muzzle's root
        // their room; and beyond the lid's crease by twice `BOUNDARY_GAP`.)
        let beyond = if front {
            ORBIT_BEYOND[0] + if k % 4 == 0 { ORBIT_BEYOND[2] } else { 0.0 }
        } else {
            ORBIT_BEYOND[1] + if k % 4 == 0 { ORBIT_BEYOND[3] } else { 0.0 }
        };
        // (Where the skin falls away steeply behind a lateral eye, its distance beyond the lid's
        // crease is laid along the falling form, at most `BOUNDARY_ARC` times the distance out from the
        // gaze axis, so the boundary stays near the eye instead of far down the head's side.)
        let target = re + beyond * an.fu;
        let rho_c = lid_at[k].3.rho_c;
        let b = if target <= rho_c {
            decal(psi, target)
        } else {
            let step = 0.05 * re;
            let (mut rho, mut prev, mut arc) = (rho_c, decal(psi, rho_c), 0.0f32);
            loop {
                let next_rho = (rho + step).min(target);
                let next = decal(psi, next_rho);
                // (Only skin falling away from the eye counts along the form; where it rises into a
                // cheek or a muzzle the distance is the one out from the gaze axis.)
                let d = next - prev;
                arc += if d.dot(g) < 0.0 { d.length() } else { next_rho - rho };
                rho = next_rho;
                prev = next;
                if arc >= BOUNDARY_ARC * (target - rho_c) || rho >= target {
                    break prev;
                }
            }
        };
        // (Where the midline leaves less room, `decal` holds the boundary short of it.)
        rho_b[k] = radial(b).length();
        hp.insert(Key::Grid(r as u8, c as u8), b);
        if !front {
            pinned.insert(Key::Grid(r as u8, c as u8));
        }
    }
    // The lid loops: the rim on the ball, the lid's front on the band's margin over it, the crease
    // where the band meets the face (no further out than the room to the boundary leaves), the sack
    // behind the rim and the lining behind it.
    for (k, &(a, pk, mk, m)) in lid_at.iter().enumerate() {
        let rho_c = m.rho_c.min(m.rho_m + 0.8 * (rho_b[k] - m.rho_m).max(0.0));
        let (h_c, _) = orb.skin_height(&m, rho_c, true);
        let crease = ce + orb.radial_dir(mk) * rho_c + g * h_c;
        let keys = [
            (RIM, ce + dir_at(a, pk) * (RIM_RADIUS * re)),
            // (Straight out from the rim along the aperture's cone: the form's margin face.)
            (MARGIN, ce + dir_at(a, pk) * m.r_m),
            (CREASE, crease),
            (SACK, ce + dir_at(0.5 * (a + PI), pk) * (1.02 * re)),
        ];
        for (l, p) in keys {
            hp.insert(Key::Loop(0, l, k as u8), p);
            pinned.insert(Key::Loop(0, l, k as u8));
        }
    }
    let a_back = 0.5 * (shape.legacy(0.0) + PI);
    for p in 1..4usize {
        for q in 1..4usize {
            let (dr, dc) = (p as f32 - 2.0, q as f32 - 2.0);
            let lam = dr.abs().max(dc.abs()) / 2.0;
            let ang = PI - (PI - a_back) * lam;
            let ps = (-dc).atan2(dr);
            let d = if lam == 0.0 { -g } else { dir_at(ang, ps) };
            hp.insert(Key::Back(0, p as u8, q as u8), ce + d * (1.03 * re));
            pinned.insert(Key::Back(0, p as u8, q as u8));
        }
    }
    // The socket's skirt: on the face between the crease and the orbit's boundary, in the crease's
    // own direction round the gaze.
    let skirt = |crease: Vec3, rho_b: f32| -> Vec3 {
        let rc = radial(crease);
        let rho_s = rc.length() + SKIRT_AT * (rho_b - rc.length());
        decal(rc.dot(up).atan2(rc.dot(tp)), rho_s)
    };
    for k in 0..16u8 {
        hp.insert(Key::Loop(0, SOCKET, k), skirt(hp[&Key::Loop(0, CREASE, k)], rho_b[k as usize]));
        pinned.insert(Key::Loop(0, SOCKET, k));
    }
    let mut secondary: BTreeMap<Key, Vec3> = BTreeMap::new();

    // Midline pins: the brow line over the eyes (ring 10) and the stop (ring 11).
    let brow_z = ce.z + 1.25 * re;
    let brow = prim.ray(Vec3::new(0.0, prim.cranium.c.y, brow_z), Vec3::Y, reach).map(|t| Vec3::new(0.0, prim.cranium.c.y + t, brow_z));
    if let Some(b) = brow {
        hp.insert(Key::Grid(BROW_RING as u8, 0), b);
        pinned.insert(Key::Grid(BROW_RING as u8, 0));
    }
    // The stop: the anatomy's `stop` landmark (the top of the muzzle at its own root), so the
    // landmark the fit and the measures read is where the cage puts the stop.
    let stop_p = an.stop_surface();
    hp.insert(Key::Grid(STOP_RING as u8, 0), stop_p);
    pinned.insert(Key::Grid(STOP_RING as u8, 0));

    // ------------------------------------------------------------ mouth
    let on_surface = |p: Vec3| prim.project(p, eps, false);
    // The lip line's front and corner from the head form: neutral values for the first pass,
    // the face vocabulary's for the second (the anatomy's `lip_front` and `mouth_corner.*`).
    let (f_h, c_h) = (an.lip_front(false), an.corner(false));
    let span = (c_h - f_h).length();
    let lip_loops = |vocab: bool| -> BTreeMap<Key, Vec3> {
        let mut out = BTreeMap::new();
        let (f_h, c_h) = if vocab { (an.lip_front(true), an.corner(true)) } else { (f_h, c_h) };
        let rise = match fv("mouth.line", "curve").filter(|_| vocab) {
            Some(c) if c >= 0.0 => 0.5 - 0.35 * c.min(1.0),
            Some(c) => 0.5 - 0.5 * c.max(-1.0),
            None if c_h.z > f_h.z => 0.15,
            None => 0.5,
        };
        let kctl = Vec3::new(0.9 * c_h.x, f_h.y, f_h.z + rise * (c_h.z - f_h.z));
        let bez = |u: f32| f_h * ((1.0 - u) * (1.0 - u)) + kctl * (2.0 * u * (1.0 - u)) + c_h * (u * u);
        let span = (c_h - f_h).length();
        let front_drop = fv("mouth.line", "front_drop").filter(|_| vocab);
        let mut lip: Vec<Vec3> = Vec::with_capacity(4);
        for m in 0..4usize {
            let q = match m {
                0 => f_h,
                1 => bez(0.3),
                2 => bez(0.64),
                _ => c_h,
            };
            let mut q = if m == 0 || m == 3 { q } else { on_surface(q) };
            if let Some(d) = front_drop {
                q.z += d * span * [0.03, -0.08, -0.03, 0.0][m];
            }
            lip.push(q);
        }
        lip[0].x = 0.0;
        let hh = hr;
        let lip_gap = 0.07 * span;
        let lv = |k: &str, n: &str| fv(k, n).filter(|_| vocab);
        let (lip_overhang, lower_visible, lower_full) = (lv("lip.upper", "overhang"), lv("lip.lower", "visible"), lv("lip.lower", "fullness"));
        let pocket = lv("mouth.interior", "depth");
        let philtrum_sink = lv("philtrum", "depth").map_or(0.0, |d| d.max(0.0) * PHILTRUM_SINK * an.fu);
        let zh = Vec3::Z;
        let margin = 0.08 * span;
        let inside = |p: Vec3| prim.sdf(p) < -margin;
        let depth_inside = |from: Vec3, dir: Vec3, limit: f32| -> f32 {
            const STEPS: usize = 24;
            (0..=STEPS).map(|k| limit * k as f32 / STEPS as f32).find(|&t| inside(from + dir * t)).unwrap_or(limit)
        };
        // How far along `dir` from the lip's line the inside of the muzzle reaches before it comes
        // within the margin of the surface again (the lip's own skin crossed first).
        let room_inside = |from: Vec3, dir: Vec3, limit: f32| -> f32 {
            const STEPS: usize = 48;
            let mut entered = None;
            let mut last = 0.0f32;
            for k in 0..=STEPS {
                let t = 2.0 * limit * k as f32 / STEPS as f32;
                let deep = inside(from + dir * t);
                match (entered, deep) {
                    (None, true) => {
                        entered = Some(t);
                        last = t;
                    }
                    (Some(_), true) => last = t,
                    (Some(_), false) => break,
                    _ => {}
                }
            }
            last
        };
        // Surface normal and the surface's "up" across the lip line at each lip point.
        let frame_at = |m: usize| -> (Vec3, Vec3) {
            let p = lip[m];
            let mut n = prim.grad(p, eps).normalize_or_zero();
            if m == 0 {
                n.x = 0.0;
            }
            let n = n.try_normalize().unwrap_or(Vec3::Y);
            let along = if m == 0 { Vec3::X } else { (lip[(m + 1).min(3)] - lip[m - 1]).normalize_or_zero() };
            let mut upv = n.cross(along).normalize_or_zero();
            if upv.z < 0.0 {
                upv = -upv;
            }
            (n, upv)
        };
        // The lip bands' heights: a share of the line's length, but no more than the room
        // between the lip line and the skin loop round the pad above it, and the chin below.
        let pad = an.pad(vocab);
        let skin_at = |k: usize| an.pad_skin(&pad, k, vocab);
        let above = (skin_at(4).z - f_h.z).max(0.0);
        let below = (f_h.z - an.chin.z).max(0.0);
        // (No taller than `LIP_BAND_MAX` face units: along a long mouth line a band sized from
        // the line's length reached past the root loop beside the corner.)
        let band_up = (0.13 * span).min(0.4 * above).min(LIP_BAND_MAX * an.fu);
        let band_lo = (0.11 * span).min(0.3 * below).min(LIP_BAND_MAX * an.fu);
        for m in 0..3usize {
            let p = lip[m];
            let (n, upv) = frame_at(m);
            let w = 0.35 + 0.65 * (1.0 - (m as f32 / 3.0).powi(2));
            let ax_p = axis_at(((p - an.m_a).dot(m_dir) / m_len.max(1.0e-6)).clamp(0.0, 1.0));
            let toward = Vec3::new(0.0, ax_p.y, ax_p.z - 0.5 * an.r1[1]) - p;
            let dist = toward.length().min(0.5 * span);
            let inward = (-n * 0.8 + toward.normalize_or_zero() * 0.2).try_normalize().unwrap_or(-n);
            let gap = lip_gap * w;
            let taper = 1.0 - (m as f32 / 3.0).powi(2);
            // The upper lip's edge at the line, tucked a little under the skin, so the whisker pads
            // above round over it into the line instead of standing on it as a band; a fuller upper
            // lip (`lip.upper.fullness`) tucks less, and from 0.5 on stands proud.
            let full_up = lv("lip.upper", "fullness").unwrap_or(0.3);
            let mut upper = p + n * (LIP_TUCK * (2.0 * full_up - 1.0) * span * taper);
            // The lower lip's edge is on the lower face, under the upper lip: a slit's height below
            // the upper edge, where the form's surface is at that height (behind the upper lip
            // when the jaw is set back under it, so the upper lip overhangs a thin dark line; flush
            // when it is not). The slit closes towards the corner.
            let slit = LIP_SLIT * span * taper.sqrt();
            let drop = lip_overhang.map_or(0.0, |o| o * hh * taper);
            let low_at = p - upv * (slit + drop);
            // (Never in front of the upper lip's line, and set back no further than the lower lip's
            // own setback, which closes towards the corner.)
            let back = (low_at - an.onto(low_at, n)).dot(n).clamp(0.0, an.lower_lip_setback() * taper * taper);
            let mut lower = low_at - n * (back + 0.003 * span * taper);
            // An overhanging upper lip hangs down in front of the lower one.
            upper += (n * 0.5 - upv) * (0.5 * drop);
            if let Some(v) = lower_visible {
                lower += (n * 0.6 - zh) * (v * 0.05 * span * taper);
            }
            if let Some(fl) = lower_full {
                lower += n * (fl * 0.04 * span * taper);
            }
            let wd = 0.6 + 0.4 * taper;
            // The pocket goes no deeper than the room inside the muzzle along its direction: past
            // the lip's own skin, and short of the far side (on a short muzzle with a shallow jaw
            // the jaw's underside lies close behind the lower lip, and a pocket sized from the
            // muzzle's axis came out through it).
            let ps = 0.5 * (upper + lower);
            let room = room_inside(ps, inward, dist);
            let want = (pocket.unwrap_or(0.35) * dist * wd).min(0.7 * room);
            let lim = (0.8 * dist).min(room);
            // Each lip turns straight in from its own edge: the upper's underside back from the upper
            // edge, the lower's top back from the lower edge, the middle row deepest between them
            // (rows that rose and fell from the slit folded each lip back onto its band where the
            // band has little room, as on a short muzzle).
            let step_back = (upper - lower).dot(n).max(0.0);
            let t0 = (0.4 * want).max(depth_inside(upper, inward, lim)).max(step_back + 0.3 * gap).min(lim.max(step_back + 0.3 * gap));
            let t2 = (0.4 * want).max(depth_inside(lower, inward, lim)).min(lim);
            let t1 = want.max(1.25 * t0.max(t2)).min(lim.max(1.1 * t0.max(t2)));
            let mi = m as i8;
            out.insert(slit_key(lip_k(mi, false)), upper);
            out.insert(slit_key(lip_k(mi, true)), lower);
            let vh = (upper - lower).dot(upv).max(0.0);
            out.insert(Key::Pocket(0, mi), upper - upv * (0.25 * vh) + inward * t0);
            out.insert(Key::Pocket(1, mi), ps + inward * t1);
            out.insert(Key::Pocket(2, mi), lower + upv * (0.25 * vh) + inward * t2);
            // The lip band: a row above the upper edge and one below the lower edge, on the surface.
            let mut bu = on_surface(upper + upv * band_up + n * (0.01 * span));
            let mut bl = on_surface(lower - upv * band_lo);
            if m == 0 {
                bu.x = 0.0;
                bl.x = 0.0;
            }
            out.insert(Key::Mouth(M2, lip_k(mi, false)), bu);
            out.insert(Key::Mouth(M2, lip_k(mi, true)), bl);
            // Under the pad the loop round the mouth lies halfway between the lip band and the
            // pad's skin loop (a harmonic fill there, with a short philtrum, put it above the skin).
            if m < 2 {
                let mut q = on_surface(bu.lerp(skin_at(4 - m), 0.5));
                if m == 0 {
                    q.x = 0.0;
                    // The philtrum: the midline column under the pad (this loop and the pad's skin
                    // loop) sinks into a groove between the whisker pads, its neighbours left where
                    // they are (a groove operator moved the whole short philtrum back together, so
                    // no groove showed; the lip band and the lip's edge stay, for the pocket's sake).
                    q -= n * philtrum_sink;
                }
                out.insert(Key::Mouth(M1, lip_k(mi, false)), q);
            }
            // Under the lower lip the loop round the mouth continues the lip band's step down the
            // face (a fill there came up over the band beside the corner and, with the chin close
            // under the lip, on the midline).
            out.insert(Key::Mouth(M1, lip_k(mi, true)), {
                let mut q = on_surface(bl + (bl - lower) * 0.8);
                if m == 0 {
                    q.x = 0.0;
                }
                q
            });
        }
        // The corner, and the band beyond it (out along the line, so the lip loops fan round it).
        let out_dir = (lip[3] - lip[2]).normalize_or_zero();
        out.insert(Key::Mouth(SLIT, CORNER_K), c_h);
        // (No further than a quarter eye radius: on a long muzzle the line runs far back and a
        // span-sized step would carry the band behind the muzzle's root.)
        let step = (0.12 * span).min(0.25 * an.fu);
        out.insert(Key::Mouth(M2, CORNER_K), on_surface(c_h + out_dir * step));
        // The loop round the mouth beyond it, a second step out: the corner's loops stay in order
        // outward from the corner however little room a short muzzle leaves (a fill there could
        // land on the lip's edge).
        out.insert(Key::Mouth(M1, CORNER_K), on_surface(c_h + out_dir * (2.0 * step)));
        out
    };
    for (k, p) in lip_loops(false) {
        hp.insert(k, p);
        pinned.insert(k);
    }
    secondary.extend(lip_loops(true));

    // ------------------------------------------------------------ nose pad
    // The pad sits on the muzzle's front, tilted up: a rounded heart standing proud of the skin,
    // the skin loop round it on the surface, two nostril pockets in its lower half.
    let pad_loops = |vocab: bool| -> BTreeMap<Key, Vec3> {
        let mut out = BTreeMap::new();
        let pad = an.pad(vocab);
        for k in 0..=4usize {
            let (u, r) = NOSE_B[k];
            let mut skin = an.pad_skin(&pad, k, vocab);
            if k % 4 == 0 {
                skin.x = 0.0;
            }
            // The philtrum's groove reaches up to the pad's notch.
            if let (4, true, Some(d)) = (k, vocab, fv("philtrum", "depth")) {
                skin -= pad.n * (0.7 * d.max(0.0) * PHILTRUM_SINK * an.fu);
            }
            out.insert(fg(u, r), skin);
            out.insert(Key::Nose(0, k as u8), an.pad_point(&pad, k, 1.0));
            out.insert(Key::Nose(1, k as u8), an.pad_point(&pad, k, 0.55));
        }
        let centre = an.nose_tip(vocab);
        out.insert(Key::Nose(2, 0), centre);
        // Left nostril on the lower outer quad of the pad: a rim and a pocket, set towards the
        // pad's lower outer edge so the opening curls round like a comma.
        let base = [out[&Key::Nose(1, 2)], out[&Key::Nose(1, 3)], out[&Key::Nose(1, 4)], centre];
        let mid = (base[0] + base[1] + base[2] + base[3]) * 0.25 + (base[1] - centre) * 0.12;
        for (k, b) in base.iter().enumerate() {
            out.insert(Key::Nostril(0, 0, k as u8), b.lerp(mid, 0.5) - pad.n * (0.15 * pad.height));
            // (Without a pad, `nose.pad` below 1, the pocket still sinks into the snout: a slit.)
            let sink = (0.9 * pad.height).max((1.0 - an.pad_share()) * 0.12 * pad.pw);
            out.insert(Key::Nostril(0, 1, k as u8), b.lerp(mid, 0.78) - pad.n * sink + pad.ey * (0.1 * pad.ph));
        }
        out
    };
    for (k, p) in pad_loops(false) {
        hp.insert(k, p);
        pinned.insert(k);
    }
    secondary.extend(pad_loops(true));

    // ------------------------------------------------------------ the rest
    // A first guess: rings swept along a curve from the seam over the cranium to the stop, the
    // muzzle root and the front grid by rays from inside the muzzle; the free vertices are then
    // relaxed between the pinned ones on the primaries' surface.
    let cc = prim.cranium.c;
    let seam_c = h(seam.origin);
    let stop_axis = axis_at(t_stop.max(0.0));
    for i in 1..=ROOT_RING {
        let t = i as f32 / STOP_RING as f32;
        let c = seam_c * ((1.0 - t) * (1.0 - t)) + cc * (2.0 * t * (1.0 - t)) + stop_axis * (t * t);
        let tan = (seam_c * (-2.0 * (1.0 - t)) + cc * (2.0 - 4.0 * t) + stop_axis * (2.0 * t)).normalize_or_zero();
        let tan = Vec3::new(0.0, tan.y, tan.z).normalize_or_zero();
        let rup = Vec3::X.cross(tan).normalize_or_zero();
        let rup = if rup.z < 0.0 && t > 0.5 { -rup } else { rup };
        for j in 0..=BOTTOM {
            let k = Key::Grid(i as u8, j as u8);
            if !index.contains_key(&k) || hp.contains_key(&k) {
                continue;
            }
            let phi = 2.0 * PI * j as f32 / COLS as f32;
            let d = rup * phi.cos() + Vec3::X * phi.sin();
            let r = prim.first_exit(c, d, reach).unwrap_or(0.4 * hw);
            let mut q = c + d * r;
            if j == 0 || j == BOTTOM {
                q.x = 0.0;
            }
            hp.insert(k, q);
        }
    }
    // The muzzle's front. Ring 12, the muzzle root, lies in a plane through a point between the
    // stop and the nose pad (its top) and the underside of the chin (its bottom), set back so the
    // pad, the lips and the corners are all in front of it with a margin; each of its vertices
    // is where a ray in that plane from the plane's centre leaves the muzzle's own mass, dropped
    // onto the head's surface. The front grid and
    // the loop round the mouth fill it: a harmonic fill in the plane's own coordinates between
    // the pinned loops, each point then sent forward along the plane's normal to the surface.
    let (m_up, m_side) = (an.m_up(), an.m_side());
    let _ = (m_up, m_side);
    let top0 = prim.project(stop_p.lerp(hp[&fg(0, 1)], 0.45), eps, true);
    // (`muzzle.root_floor`: on a long jaw the loop's bottom goes back under the jaw toward the
    // mouth's corner, so the lower lip runs inside it to the corner; unset, under the chin.)
    let floor = an.f("muzzle.root_floor", 0.0).clamp(0.0, 1.0);
    let bot_y = an.chin.y + floor * (c_h.y.min(an.chin.y) - an.chin.y);
    let bot0 = if floor > 0.0 {
        // Straight down from the lip line's height there, onto the jaw's underside.
        let o = Vec3::new(0.0, bot_y, c_h.z);
        prim.first_exit(o, Vec3::NEG_Z, reach).map_or_else(|| prim.project(Vec3::new(0.0, bot_y, an.chin.z), eps, true), |t| o - Vec3::Z * t)
    } else {
        prim.project(Vec3::new(0.0, an.chin.y, an.chin.z), eps, true)
    };
    let pu = (top0 - bot0).normalize_or_zero();
    let mut pn = Vec3::X.cross(pu).normalize_or_zero();
    if pn.dot(m_dir) < 0.0 {
        pn = -pn;
    }
    let pc = 0.5 * (top0 + bot0);
    // How far back the loop's sides go so the mouth's corners (and the lip band round them) lie
    // in front of it with a margin; the top and the bottom stay at the stop and under the chin.
    let side_back = {
        let margin = 0.6 * an.fu;
        let nearest = [c_h, hp[&Key::Mouth(M2, CORNER_K)], hp[&Key::Mouth(M2, 4)], hp[&Key::Mouth(M2, 2)]]
            .iter()
            .map(|p| (*p - pc).dot(pn))
            .fold(f32::INFINITY, f32::min);
        (margin - nearest).max(0.0)
    };
    let phi_c = {
        let d = c_h - pc;
        d.x.atan2(d.dot(pu)).clamp(0.3 * PI, 0.75 * PI)
    };
    let to_chart = |p: Vec3| -> [f32; 2] {
        let d = p - pc;
        [d.x, d.dot(pu)]
    };
    let from_chart = |c: [f32; 2]| -> Vec3 {
        let o = pc + Vec3::X * c[0] + pu * c[1];
        match prim.first_exit(o, pn, reach) {
            Some(t) if prim.sdf(o) < 0.0 => o + pn * t,
            _ => prim.project(o, eps, c[0] == 0.0),
        }
    };
    let mouth_reach: Vec<(f32, f32)> = [c_h, hp[&Key::Mouth(M2, CORNER_K)], hp[&Key::Mouth(M1, CORNER_K)], hp[&Key::Mouth(M2, 2)], hp[&Key::Mouth(M2, 4)]]
        .iter()
        .map(|p| {
            let c = to_chart(*p);
            ((c[0] * c[0] + c[1] * c[1]).sqrt(), c[0].atan2(c[1]))
        })
        .collect();
    // Clear of the eye: beyond the ball by `ROOT_EYE_CLEAR` face units, and as seen along the gaze
    // (from the gaze axis) by `ROOT_EYE_ROOM`, so the orbit's boundary and the blend band keep
    // their rows in front of a large eye.
    let clear_of_eye = |p: Vec3| {
        let q = p - ce;
        q.length() > re + ROOT_EYE_CLEAR * an.fu && (q - g * q.dot(g)).length() > re + ROOT_EYE_ROOM * an.fu
    };
    for j in 0..=BOTTOM {
        let k = Key::Grid(ROOT_RING as u8, j as u8);
        // Column 6 (the mouth block's side) points at the mouth's corner; the columns above it
        // keep their distance from it (the corner's fan needs the room).
        let phi = if j <= 6 { phi_c * (j as f32 / 6.0).powf(1.6) } else { phi_c + (PI - phi_c) * (j - 6) as f32 / 4.0 };
        let d = pu * phi.cos() + Vec3::X * phi.sin();
        let pc = pc - pn * (side_back * phi.sin() * phi.sin());
        // The muzzle mass's own section in the plane (upper muzzle and jaw), then onto the head's
        // surface: a loop the size of the muzzle, where it meets the face.
        let n_steps = 200;
        let dt = reach / n_steps as f32;
        let mut t = 0.0f32;
        // Under the jaw the jaw's mass runs on back to the throat: the loop's bottom stays under
        // the chin.
        let limit = if phi.cos() < 0.0 { 1.05 * (bot0 - pc).length() } else { reach };
        // The loop stays clear of the eye (the orbit's rim and the band under it lie between the
        // two): where broad whisker pads and the cheeks carry the muzzle's mass out under the eye,
        // the muzzle's root stays inside the rings round the eye instead of crossing them.
        while t < limit && prim.masses(pc + d * t).1 < 0.0 && clear_of_eye(pc + d * t) {
            t += dt;
        }
        // Seen along the plane's normal the loop goes round the mouth's corner and the lip band
        // and loop beyond it with a margin (on a short muzzle the muzzle's mass ends before them).
        for (r, a) in &mouth_reach {
            let off = (phi - a).abs();
            let w = if off < 0.15 * PI { 1.0 } else { (1.0 - (off - 0.15 * PI) / (0.25 * PI)).max(0.0) };
            t = t.max(w * (r + 0.35 * an.fu));
        }
        // Onto the surface forward along the plane's normal, as the front grid inside it (the
        // nearest point would slide the loop's sides out onto the cheeks).
        let o = pc + d * t;
        let mut q = match prim.first_exit(o, pn, reach) {
            Some(tf) if prim.sdf(o) < 0.0 => o + pn * tf,
            _ => on_surface(o),
        };
        // Round the corner the loop lies beyond the corner's fan (the corner, the lip band and
        // the loop round the mouth, a step apart out along the line), by both passes' corners:
        // on a short muzzle the side of the muzzle faces out, and a point sent forward along the
        // plane's normal landed in front of the corner, folding the fan under the root loop.
        if (5..=7).contains(&j) {
            let need = if j == 6 { 3.0 } else { 2.2 };
            for fan in [&hp] {
                let (Some(c), Some(m1)) = (fan.get(&Key::Mouth(SLIT, CORNER_K)), fan.get(&Key::Mouth(M1, CORNER_K))) else { continue };
                let out = *m1 - *c;
                let step = 0.5 * out.length();
                let dir = out.normalize_or_zero();
                let short = need * step - (q - *c).dot(dir);
                if short > 0.0 {
                    q = on_surface(q + dir * short);
                }
            }
        }
        if j == 0 || j == BOTTOM {
            q.x = 0.0;
        }
        hp.insert(k, q);
        pinned.insert(k);
    }
    let chart_free: Vec<Key> =
        keys.iter().copied().filter(|k| is_primary(*k) && matches!(k, Key::Front(..) | Key::Mouth(M1, _)) && !pinned.contains(k)).collect();
    let fill = |pins: &dyn Fn(Key) -> Option<Vec3>| -> BTreeMap<Key, Vec3> {
        let nbrs = sculpt::neighbours(keys.len(), &faces);
        let mut ch: BTreeMap<Key, [f32; 2]> = BTreeMap::new();
        for k in &keys {
            if let Some(p) = pins(*k).filter(|_| is_primary(*k)) {
                ch.insert(*k, to_chart(p));
            }
        }
        for k in &chart_free {
            ch.insert(*k, [0.0, 0.0]);
        }
        let get = |ch: &BTreeMap<Key, [f32; 2]>, k: Key| -> Option<[f32; 2]> {
            if is_primary(k) {
                ch.get(&k).copied()
            } else {
                ch.get(&mirror_key(k)).map(|c| [-c[0], c[1]])
            }
        };
        for _ in 0..600 {
            let snap = ch.clone();
            for &k in &chart_free {
                let v = id(k) as usize;
                let (mut acc, mut n) = ([0.0f32; 2], 0.0f32);
                for &u in &nbrs[v] {
                    if let Some(c) = get(&snap, keys[u as usize]) {
                        acc[0] += c[0];
                        acc[1] += c[1];
                        n += 1.0;
                    }
                }
                if n > 0.0 {
                    let mut c = [acc[0] / n, acc[1] / n];
                    if on_midline(k) {
                        c[0] = 0.0;
                    }
                    ch.insert(k, c);
                }
            }
        }
        chart_free
            .iter()
            .map(|k| {
                let mut q = from_chart(ch[k]);
                if on_midline(*k) {
                    q.x = 0.0;
                }
                (*k, q)
            })
            .collect()
    };
    // The fill follows the secondary loops too (its own offsets, inside the muzzle's front), so
    // the lip band, the loop round the mouth and the pad's skin keep their order.
    let primary_fill = fill(&|k| hp.get(&k).copied());
    let secondary_fill = fill(&|k| secondary.get(&k).or_else(|| hp.get(&k)).copied());
    for (k, q) in primary_fill {
        hp.insert(k, q);
        pinned.insert(k);
    }
    secondary.extend(secondary_fill);
    for j in 0..=BOTTOM {
        pinned.insert(Key::Grid(0, j as u8));
    }
    // Relax: every free left/midline vertex moves to the average of its neighbours (mirrored
    // where they are on the right) and back onto the surface.
    let free: Vec<Key> = keys.iter().copied().filter(|k| is_primary(*k) && !pinned.contains(k) && matches!(k, Key::Grid(..))).collect();
    let nbrs = sculpt::neighbours(keys.len(), &faces);
    let get = |hp: &BTreeMap<Key, Vec3>, k: Key| -> Vec3 {
        if is_primary(k) {
            hp[&k]
        } else {
            let p = hp[&mirror_key(k)];
            Vec3::new(-p.x, p.y, p.z)
        }
    };
    for _ in 0..80 {
        let snapshot = hp.clone();
        for &k in &free {
            let v = id(k) as usize;
            let mut acc = Vec3::ZERO;
            for &u in &nbrs[v] {
                acc += get(&snapshot, keys[u as usize]);
            }
            let avg = acc / nbrs[v].len().max(1) as f32;
            let mid = on_midline(k);
            let mut q = snapshot[&k].lerp(avg, 0.6);
            if mid {
                q.x = 0.0;
            }
            // The blend band in front of the eyes and under the jaw lies between pinned loops on
            // several masses: the nearest surface point keeps its rows apart. Elsewhere the ray
            // from the cranium's centre (a nearest point would slide out of the junctions).
            let near = matches!(k, Key::Grid(i, _) if i as usize >= BROW_RING - 1);
            let (origin, under) = (cc, matches!(k, Key::Grid(_, j) if j >= 8));
            let dir = (q - origin).normalize_or_zero();
            let hit = if near {
                None
            } else if under {
                prim.ray(origin, dir, reach)
            } else {
                prim.first_exit(origin, dir, reach)
            };
            let q = match hit {
                Some(t) => origin + dir * t,
                None => prim.project(q, eps, mid),
            };
            hp.insert(k, q);
        }
    }
    // The face's rings beside the corner (the cheek under the eye and the blend band, rings 9 to
    // 11) keep out of the corner's fan: on a short muzzle the corner comes up under the eye and the
    // relaxed rows ran down over it. Each is sent out from the corner, along the surface, to
    // `CHEEK_FAN_CLEAR` steps of the fan.
    for i in 9..=STOP_RING {
        for j in 5usize..=8 {
            let k = Key::Grid(i as u8, j as u8);
            if pinned.contains(&k) {
                continue;
            }
            let Some(mut q) = hp.get(&k).copied() else { continue };
            for fan in [&hp] {
                let (Some(c), Some(m1)) = (fan.get(&Key::Mouth(SLIT, CORNER_K)), fan.get(&Key::Mouth(M1, CORNER_K))) else { continue };
                let step = 0.5 * (*m1 - *c).length();
                let reach = CHEEK_FAN_CLEAR * step;
                let d = q - *c;
                if d.length() < reach {
                    let away = d.try_normalize().unwrap_or(Vec3::Z);
                    q = prim.project(*c + away * reach, eps, false);
                }
            }
            hp.insert(k, q);
        }
    }
    // Ring 1 halfway between the seam and ring 2 (the body overwrites it when joined).
    for j in 0..=BOTTOM {
        let k = Key::Grid(1, j as u8);
        let a = hp[&Key::Grid(0, j as u8)];
        let b = hp[&Key::Grid(2, j as u8)];
        hp.insert(k, a.lerp(b, 0.5));
    }
    for (k, p) in hp.iter_mut() {
        if on_midline(*k) {
            p.x = 0.0;
        }
    }
    let mut positions_h: Vec<Vec3> = Vec::with_capacity(keys.len());
    for k in &keys {
        let p = if is_primary(*k) { hp.get(k).copied() } else { hp.get(&mirror_key(*k)).map(|p| Vec3::new(-p.x, p.y, p.z)) };
        positions_h.push(p.ok_or_else(|| err(format!("cage vertex {k:?} has no position")))?);
    }
    // Untangle the face's skin: where loops placed from different constructions (the rings swept
    // over the skull, the muzzle's root loop, the front grid filled inside it) cross, as they do
    // on a short muzzle whose root lies almost in the plane of the eyes, the quads between them
    // fold. Every vertex of a folded quad that is free to move goes to the average of its
    // neighbours and back onto the form, until nothing folds.
    let skin_free: Vec<bool> = keys
        .iter()
        .map(|&k| match k {
            Key::Grid(i, j) => {
                i >= 2
                    && !corner_root(i, j, floor > 0.0)
                    && !BLOCK.iter().any(|&(r, c)| r != 10 && r == i as usize && (c == j as usize || mirror_col(c) == j as usize))
            }
            Key::Front(..) | Key::Mouth(M1, _) => chart_free.contains(&k) || chart_free.contains(&mirror_key(k)),
            _ => false,
        })
        .collect();
    untangle_skin(&keys, &faces, &mirror, &skin_free, prim, eps, &mut positions_h);
    // The orbit's boundary stays outside the lid's crease: its relaxed front half (pulled towards
    // the eye by the untangling) is sent back out, along the form at its own angle round the gaze, to
    // twice `BOUNDARY_GAP` eye radii beyond the crease; then the socket's skirt is laid again between
    // the crease and where the boundary ended, so the loops round the eye keep their order.
    for (k, &(r, c)) in BLOCK.iter().enumerate() {
        let (b, cr) = (id(Key::Grid(r as u8, c as u8)) as usize, positions_h[id(Key::Loop(0, CREASE, k as u8)) as usize]);
        let rho_c = radial(cr).length();
        let room = radial(decal(rb_angle(positions_h[b]), 10.0 * re)).length();
        let need = (rho_c + 2.0 * BOUNDARY_GAP * re).min(room);
        let rb = radial(positions_h[b]);
        if !pinned.contains(&Key::Grid(r as u8, c as u8)) && rb.length() < need {
            positions_h[b] = decal(rb.dot(up).atan2(rb.dot(tp)), need);
        }
        let sk = id(Key::Loop(0, SOCKET, k as u8)) as usize;
        positions_h[sk] = skirt(cr, radial(positions_h[b]).length());
        for v in [b, sk] {
            let m = mirror[v] as usize;
            let p = positions_h[v];
            positions_h[m] = Vec3::new(-p.x, p.y, p.z);
        }
    }

    // ------------------------------------------------------------ attributes
    // The upper lid's crease turns from the face by the crease's angle (its share of the fullest
    // turn, per loop vertex).
    let turn_max = orb.turn.iter().copied().fold(0.0f32, f32::max);
    let turn_at = |k: usize| if turn_max > 0.0 { head_form::round_spline(&orb.turn, lid_at[k].2) / turn_max } else { 0.0 };
    let mut creases: BTreeMap<(u32, u32), f32> = BTreeMap::new();
    {
        let mut crease = |a: Key, b: Key, s: f32| {
            let (ia, ib) = (id(a), id(b));
            creases.insert((ia.min(ib), ia.max(ib)), s);
        };
        // The lids' declared seams (the ocular unit's junctions): the rim and the margin all round
        // (the margin is a lip, `lid.eye`), and the upper lid's crease where the lid band meets the
        // brow side at the crease's turn (`lid.face`), fading with the turn into the corners.

        for side in 0..2u8 {
            for k in 0..16u8 {
                let k1 = (k + 1) % 16;
                crease(Key::Loop(side, RIM, k), Key::Loop(side, RIM, k1), 2.0);
                crease(Key::Loop(side, MARGIN, k), Key::Loop(side, MARGIN, k1), LID_MARGIN_CREASE);
                // (Sharp wherever the crease turns by at least three quarters of its fullest turn.)
                if turn_at(k as usize).min(turn_at(k1 as usize)) > LID_CREASE_FROM {
                    crease(Key::Loop(side, CREASE, k), Key::Loop(side, CREASE, k1), LID_CREASE_CREASE);
                }
            }
        }
        // The lip edges, both through the corners.
        for k in 0..12u8 {
            crease(slit_key(k), slit_key((k + 1) % 12), 2.0);
        }
        // The pad's edge and the nostril rims.
        for k in 0..8u8 {
            // (No crisp outline where there is no pad.)
            let s = PAD_EDGE_CREASE * an.pad_share();
            if s > 0.0 {
                crease(Key::Nose(0, k), Key::Nose(0, (k + 1) % 8), s);
            }
        }
        for s in 0..2u8 {
            for k in 0..4u8 {
                crease(Key::Nostril(s, 0, k), Key::Nostril(s, 0, (k + 1) % 4), 1.0);
            }
        }
    }
    let class: Vec<VClass> = keys
        .iter()
        .map(|k| match *k {
            Key::Loop(s, RIM, _) => VClass::Rim(s),
            Key::Loop(s, SACK, _) | Key::Back(s, ..) => VClass::Sack(s),
            Key::Grid(0, _) => VClass::Neck,
            _ => VClass::Fixed,
        })
        .collect();

    // Fit: move the cage so its subdivided surface lies on the form (the face grid with the orbit's
    // boundary, the front grid, the loop round the mouth, and the eye's loops on the skin: the lid's
    // front, its crease and the socket's skirt; never the rim and lining on the ball, the lips, the
    // pocket, the nose pad or the neck rings).
    let fit: Vec<bool> = keys
        .iter()
        .map(|k| match *k {
            Key::Grid(i, j) => i >= 2 && !corner_root(i, j, floor > 0.0),
            Key::Front(..) => chart_free.contains(k) || chart_free.contains(&mirror_key(*k)),
            Key::Mouth(M1, _) => true,
            // The socket's skirt lies on the ocular unit's skin, and so does the crease where it
            // is the declared upper crease (the fit holds the turn on the tagged line). The lid's
            // front is laid on the margin's edge (a declared lip) and the lower lid's crease where
            // the band runs into the cheek, and both keep their places there.
            Key::Loop(_, SOCKET, _) => true,
            Key::Loop(_, CREASE, kk) => turn_at(kk as usize) > 0.5,
            _ => false,
        })
        .collect();
    let mesh0 = PolyMesh { vertex_count: keys.len(), faces: faces.clone(), creases: creases.clone() };
    let l1 = subdiv::subdivide(&mesh0);
    let l2 = subdiv::subdivide(&l1.mesh);
    let st = subdiv::compose(&l2.stencils, &l1.stencils);
    for _ in 0..5 {
        let mut delta = vec![Vec3::ZERO; keys.len()];
        for (v, d) in delta.iter_mut().enumerate() {
            if !fit[v] || !is_primary(keys[v]) {
                continue;
            }
            let p2 = st[v].iter().fold(Vec3::ZERO, |acc, &(c, w)| acc + positions_h[c as usize] * w);
            let target = prim.project(p2, eps, on_midline(keys[v]));
            *d = (target - p2).clamp_length_max(0.25 * an.fu);
        }
        for (v, d) in delta.iter().enumerate() {
            if !fit[v] || !is_primary(keys[v]) {
                continue;
            }
            positions_h[v] += *d;
            if on_midline(keys[v]) {
                positions_h[v].x = 0.0;
            }
            let m = mirror[v] as usize;
            if m != v {
                let p = positions_h[v];
                positions_h[m] = Vec3::new(-p.x, p.y, p.z);
            }
        }
    }
    // Nothing but the eye's own loops inside the eyeball.
    for (v, k) in keys.iter().enumerate() {
        if matches!(k, Key::Loop(_, l, _) if *l != SOCKET) || matches!(k, Key::Back(..)) {
            continue;
        }
        for c in [ce, Vec3::new(-ce.x, ce.y, ce.z)] {
            let d = positions_h[v] - c;
            if d.length() < 1.15 * re {
                positions_h[v] = c + d.normalize_or_zero() * (1.15 * re);
            }
        }
    }

    let mut positions: Vec<Vec3> = positions_h.iter().map(|p| frame.to_world(*p)).collect();
    // Outward orientation.
    let rel = |v: u32, positions: &[Vec3]| (positions[v as usize] - seam.origin).as_dvec3();
    let mut volume = 0.0f64;
    for f in &faces {
        for i in 1..f.len() - 1 {
            volume += rel(f[0], &positions).dot(rel(f[i], &positions).cross(rel(f[i + 1], &positions)));
        }
    }
    if volume < 0.0 {
        for f in faces.iter_mut() {
            f.reverse();
        }
    }
    let mut directed: BTreeSet<(u32, u32)> = BTreeSet::new();
    for f in &faces {
        for i in 0..f.len() {
            directed.insert((f[i], f[(i + 1) % f.len()]));
        }
    }
    if directed.iter().filter(|(a, b)| !directed.contains(&(*b, *a))).count() != COLS {
        return Err(err("the face cage is open somewhere other than the neck"));
    }

    let zones: Vec<&'static str> = keys.iter().map(|k| zone_of(*k)).collect();
    let flow: Vec<Vec3> = keys
        .iter()
        .map(|k| match *k {
            Key::Grid(i, _) if i as usize >= ROOT_RING => frame.to_world(m_dir) - frame.o,
            Key::Front(..) | Key::Mouth(..) | Key::Lower(..) | Key::Pocket(..) | Key::Nose(..) | Key::Nostril(..) => frame.to_world(m_dir) - frame.o,
            _ => y,
        })
        .collect();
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
    let eyes = [(frame.to_world(ce), re), (frame.to_world(Vec3::new(-ce.x, ce.y, ce.z)), re)];
    let lip_pairs: Vec<(u32, u32)> = (-2i8..=2).map(|m| (id(slit_key(lip_k(m, false))), id(slit_key(lip_k(m, true))))).collect();
    let lower_lip: Vec<u32> = (0i8..=2).map(|m| id(slit_key(lip_k(m, true)))).collect();
    let mut groups = build_groups(&keys, &index);
    // `crease`: the cage vertices of the deliberate creases (lid rims, lip edges, the pad's edge,
    // the nostril rims). Through the subdivision stencils a final vertex has weight 1 exactly
    // when it lies on one of those creases.
    let mut on_crease: Vec<u32> = creases.keys().flat_map(|&(a, b)| [a, b]).collect();
    on_crease.sort_unstable();
    on_crease.dedup();
    groups.insert("crease".into(), on_crease.into_iter().map(|v| (v, 1.0)).collect());
    let jaw_hinge = frame.to_world(Vec3::new(0.0, c_h.y - (2.0 * an.fu).max(0.35 * span), c_h.z));

    // Landmarks for the stack, and the stack itself (defaults, then the design's edits).
    let mut landmarks: BTreeMap<String, Vec3> = graph.landmarks.iter().map(|(k, l)| (k.clone(), Vec3::from_array(l.position))).collect();
    landmarks.insert("face.stop".into(), frame.to_world(stop_p));
    landmarks.insert("face.brow".into(), frame.to_world(brow.unwrap_or(stop_p)));
    let mut stack = default_stack(&an);
    let notes = stack.apply_edits(&graph.sculpt);
    let run = SculptRun { stack, hw, frame, groups: groups.clone(), landmarks, notes };

    // Level 0 operators on the cage (not the eye's loops: the skirt is laid with the lids, and an
    // operator moving it alone stood it up as a step beside the crease).
    {
        let movable: Vec<bool> = keys.iter().map(|k| !matches!(k, Key::Grid(0, _) | Key::Grid(1, _) | Key::Back(..) | Key::Loop(..))).collect();
        let lm0 = LevelMesh { faces: &faces, stencils: None, movable: &movable };
        let before = positions.clone();
        let _ = sculpt::apply_level(&run, 0, &mut positions, &lm0);
        // The lips move as one: each lip's upper and lower edge, its pocket rows and the corner
        // take the mean of the two edges' displacements. An operator's push at the slit (along a
        // normal the pocket folds across the lips, or with a falloff that reaches the upper edge
        // round the corner sooner than the lower) moved one edge past the other.
        let moved: Vec<Vec3> = positions.iter().zip(&before).map(|(a, b)| *a - *b).collect();
        let d_of = |k: Key| index.get(&k).map_or(Vec3::ZERO, |&i| moved[i as usize]);
        for (v, k) in keys.iter().enumerate() {
            let m = match *k {
                Key::Mouth(SLIT, kk) if kk == CORNER_K => Some(2),
                Key::Mouth(SLIT, kk) if kk == 12 - CORNER_K => Some(-2),
                Key::Mouth(SLIT, kk) => Some(if kk > 6 { kk as i8 - 12 } else { kk as i8 }),
                Key::Lower(_, kk) => Some(6 - kk as i8),
                Key::Pocket(_, m) => Some(m),
                _ => None,
            };
            if let Some(m) = m {
                let d = 0.5 * (d_of(slit_key(lip_k(m, false))) + d_of(slit_key(lip_k(m, true))));
                positions[v] = before[v] + d;
            }
        }
        if run.one_sided_from().is_none_or(|l| l > 0) {
            for v in 0..positions.len() {
                let m = mirror[v] as usize;
                if is_primary(keys[v]) {
                    let mut p = frame.to_head(positions[v]);
                    if on_midline(keys[v]) {
                        p.x = 0.0;
                        positions[v] = frame.to_world(p);
                    } else if m != v {
                        positions[m] = frame.to_world(Vec3::new(-p.x, p.y, p.z));
                    }
                }
            }
        }
    }
    // The secondary loops from the face vocabulary, as offsets from their primary-only places.
    for (vi, k) in keys.iter().enumerate() {
        let (src, sx) = if is_primary(*k) { (*k, 1.0) } else { (mirror_key(*k), -1.0) };
        let (Some(v), Some(l)) = (secondary.get(&src), hp.get(&src)) else { continue };
        let d = *v - *l;
        if d != Vec3::ZERO {
            positions[vi] += frame.x * (d.x * sx) + frame.y * d.y + frame.z * d.z;
        }
    }
    // The open mouth turns about the jaw bone's own hinge (its start) when the head has a jaw.
    let hinge = inp.jaw.and_then(|j| graph.nodes[j].segments.first()).map_or(jaw_hinge, |s| Vec3::from_array(s.start));
    let mouth = mouth_rig(graph, &index, hw, an.fu, hinge);
    if let Some(rig) = &mouth {
        crate::mouth::shape_cavity(rig, frame, &mut positions, &|p| prim.sdf(p));
    }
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
        ring0_up: ring_up,
        uv_flipped,
        projected: 0,
        missed: 0,
        keys,
        // (The blink turns the lids round the eye's own frame, in which the outline is written.)
        eye_gaze: frame.to_world(an.eye_frame().0) - frame.o,
        eye_up: frame.to_world(an.eye_frame().2) - frame.o,
        aperture: [alpha_up, alpha_lo, alpha_h],
        jaw_hinge,
        tip_axis: (frame.to_world(axis_at(t_lip)), frame.to_world(an.m_b)),
        lip_pairs,
        adjusted: false,
        id: FACE_ID,
        lower_lip,
        sculpt: Some(run),
        mouth,
    })
}

/// The head form's region membership and junction bands on the final head vertices (`positions`,
/// model space; docs/sculptural-anatomy.md section 9, step 1): `region.<id>` (weight 1 where the
/// region's term dominates the form) and `junction.<id>` (the band weight `h`), sided ids with
/// `.left` / `.right`. The evaluation harness's junctions read the bands of the same names
/// (`cheek_muzzle`, `muzzle_cranium`, `orbit_face` (the ocular presses' bands), `orbit_brow`,
/// `orbit_cheek`, `orbit_bridge`, `orbit_temple` (each press), `jaw_throat`, `head_neck`) from the
/// junctions they correspond to. No geometry reads these groups.
pub(crate) fn form_groups(graph: &AnatomyGraph, positions: &[Vec3]) -> BTreeMap<String, Vec<(u32, f32)>> {
    let Some(an) = HeadForm::from_graph(graph) else { return BTreeMap::new() };
    let comp = an.prim.composition().clone();
    let mut acc: BTreeMap<String, BTreeMap<u32, f32>> = BTreeMap::new();
    let mut put = |name: String, v: u32, w: f32| {
        let e = acc.entry(name).or_default().entry(v).or_insert(0.0);
        *e = e.max(w.min(1.0));
    };
    for (v, p) in positions.iter().enumerate() {
        let v = v as u32;
        let q = an.frame.to_head(*p);
        let side = if q.x >= 0.0 { "left" } else { "right" };
        let e = comp.explain(q);
        let name = |r: usize| {
            let reg = &comp.regions[r];
            if reg.sided {
                format!("{}.{side}", reg.id)
            } else {
                reg.id.to_string()
            }
        };
        if let Some(r) = e.region {
            put(format!("region.{}", name(r)), v, 1.0);
        }
        // Bands are of the form's surface: skin the cage holds off the form (the mouth's pocket,
        // the lips' and the nose pad's loops) is in no junction's band.
        if e.value.abs() > BAND_ON_FORM * an.fu {
            continue;
        }
        for b in &e.bands {
            let j = &comp.junctions[b.junction];
            let sided = comp.regions[b.a].sided || comp.regions[b.b].sided;
            let id = if sided { format!("{}.{side}", j.spec.id) } else { j.spec.id.clone() };
            put(format!("junction.{id}"), v, b.h);
            let (ra, rb) = (comp.regions[b.a].id, comp.regions[b.b].id);
            let mut aliases: Vec<String> = Vec::new();
            match j.spec.id.as_str() {
                "face.cheek" if ["muzzle", "whisker_pad", "jaw"].contains(&ra) => aliases.push(format!("cheek_muzzle.{side}")),
                "face.muzzle" => aliases.push("muzzle_cranium".into()),
                "neck.throat" if ra == "jaw" || rb == "jaw" => aliases.push("jaw_throat".into()),
                "head.neck" => aliases.push("head_neck".into()),
                // The ocular unit's presses are where the orbit meets the face round it, each
                // its sector round the gaze.
                "orbit.bridge" | "orbit.brow" | "orbit.temple" | "orbit.cheek" => {
                    aliases.push(format!("orbit_face.{side}"));
                    aliases.push(format!("{}.{side}", j.spec.id.replace('.', "_")));
                }
                _ => {}
            }
            for a in aliases {
                put(format!("junction.{a}"), v, b.h);
            }
        }
    }
    acc.into_iter().map(|(k, m)| (k, m.into_iter().collect())).collect()
}

/// The open mouth's interface on this cage: one column per lip index across the mouth (lip
/// edges, the pocket's three rows as palate, throat and floor), the corners. `None` when the face
/// sets no open mouth.
fn mouth_rig(graph: &AnatomyGraph, index: &BTreeMap<Key, u32>, hw: f32, fu: f32, hinge: Vec3) -> Option<crate::mouth::MouthRig> {
    let spec = crate::mouth::MouthSpec::from_art(&graph.art)?;
    let id = |k: Key| index.get(&k).copied();
    let columns = (-2i8..=2)
        .map(|m| {
            Some(crate::mouth::Column {
                m,
                upper: id(slit_key(lip_k(m, false)))?,
                palate: id(Key::Pocket(0, m))?,
                throat: id(Key::Pocket(1, m))?,
                floor: id(Key::Pocket(2, m))?,
                lower: id(slit_key(lip_k(m, true)))?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let corners = [id(Key::Mouth(SLIT, CORNER_K))?, id(Key::Mouth(SLIT, 12 - CORNER_K))?];
    let mut jaw_member = vec![0.0f32; index.len()];
    for (k, &v) in index {
        jaw_member[v as usize] = jaw_member_of(*k);
    }
    Some(crate::mouth::MouthRig { spec, columns, corners, hw, fu, jaw_member, hinge })
}

/// How much of the lower jaw a cage vertex is, for the open mouth's turn: the lower lip edge, the
/// pocket's throat and floor rows, the lower halves of the lip band and of the loop round the
/// mouth, the chin row, the bottom of the muzzle's root ring and the jaw's underside behind it,
/// fading over rings 10 to 8 toward the throat. The corners and everything above the lip line stay.
fn jaw_member_of(k: Key) -> f32 {
    let side = |j: u8| {
        let j = j as usize;
        if j > BOTTOM {
            mirror_col(j)
        } else {
            j
        }
    };
    match k {
        Key::Lower(..) | Key::Pocket(1, _) | Key::Pocket(2, _) => 1.0,
        Key::Mouth(M1 | M2, kk) if (4..=8).contains(&kk) => 1.0,
        Key::Front(r, _) if r >= 5 => 1.0,
        Key::Grid(i, j) if i as usize == ROOT_RING => match side(j) {
            8..=10 => 1.0,
            7 => 0.75,
            6 => 0.2,
            _ => 0.0,
        },
        Key::Grid(i, j) if i as usize == STOP_RING => match side(j) {
            8..=10 => 1.0,
            7 => 0.6,
            6 => 0.2,
            _ => 0.0,
        },
        // Under the jaw back toward the throat the membership fades ring by ring.
        Key::Grid(i, j) if (6..BROW_RING as u8 + 1).contains(&i) => {
            let fade = match i as usize {
                BROW_RING => 1.0,
                9 => 0.8,
                8 => 0.5,
                7 => 0.25,
                _ => 0.1,
            };
            fade * match side(j) {
                9 | 10 => 1.0,
                8 => 0.7,
                7 => 0.3,
                _ => 0.0,
            }
        }
        _ => 0.0,
    }
}

fn zone_of(k: Key) -> &'static str {
    match k {
        Key::Grid(i, j) => {
            let (i, j) = (i as usize, j as usize);
            let jl = if j > BOTTOM { mirror_col(j) } else { j };
            if i <= 1 {
                "neck"
            } else if i >= ROOT_RING {
                "muzzle"
            } else if jl <= 2 && i <= 9 {
                "crown"
            } else {
                "face"
            }
        }
        Key::Front(..) | Key::Mouth(M1, _) | Key::Mouth(M2, _) => "muzzle",
        Key::Mouth(..) | Key::Lower(..) => "lips",
        Key::Loop(_, SOCKET, _) => "face",
        Key::Loop(..) | Key::Back(..) => "eyelid",
        Key::Pocket(..) => "mouth",
        Key::Cap(..) | Key::Nose(..) | Key::Nostril(..) => "nose",
    }
}

fn uv_grid(ri: f32, cj: f32) -> [f32; 2] {
    let phi = 2.0 * PI * cj / COLS as f32;
    let rho = 0.48 - 0.30 * ri / ROOT_RING as f32;
    [0.5 + rho * phi.sin(), 0.5 - rho * phi.cos()]
}

fn scale_uv(c: [f32; 2], p: [f32; 2], s: f32) -> [f32; 2] {
    [c[0] + (p[0] - c[0]) * s, c[1] + (p[1] - c[1]) * s]
}

/// The front grid's chart (column `u`, row `r`) in the UV disc inside ring 12.
fn front_uv(u: f32, r: f32) -> [f32; 2] {
    let (cu, cv) = (u / 2.0, 1.0 - r / 3.0);
    let (dx, dy) = (cu * (1.0 - 0.5 * cv * cv).sqrt(), cv * (1.0 - 0.5 * cu * cu).sqrt());
    let rho = 0.48 - 0.30;
    [0.5 + rho * dx, 0.5 - rho * dy]
}

/// Fixed UV layout: one disc seen from the front, the muzzle at the centre, the neck ring on
/// the rim, the eye, nose and mouth loops scaled about their centres.
fn layout_uv(k: Key) -> [f32; 2] {
    if !is_primary(k) {
        let p = layout_uv(mirror_key(k));
        return [1.0 - p[0], p[1]];
    }
    let nose_c = front_uv(0.0, 2.0);
    let mouth_c = front_uv(0.0, 4.0);
    let nb = |k: u8| {
        let (u, r) = NOSE_B[(k % 8) as usize];
        front_uv(u as f32, r as f32)
    };
    let mb = |k: u8| {
        let (u, r) = MOUTH_B[(k % 12) as usize];
        front_uv(u as f32, r as f32)
    };
    let mut uv = match k {
        Key::Grid(i, j) => uv_grid(i as f32, j as f32),
        Key::Front(r, u) => front_uv(u as f32, r as f32),
        Key::Nose(2, _) => nose_c,
        Key::Nose(l, kk) => scale_uv(nose_c, nb(kk), [0.7, 0.45][l as usize]),
        Key::Nostril(_, l, kk) => {
            let base = [scale_uv(nose_c, nb(2), 0.45), scale_uv(nose_c, nb(3), 0.45), scale_uv(nose_c, nb(4), 0.45), nose_c];
            let c = [0.25 * (base[0][0] + base[1][0] + base[2][0] + base[3][0]), 0.25 * (base[0][1] + base[1][1] + base[2][1] + base[3][1])];
            scale_uv(c, base[kk as usize], [0.5, 0.25][l as usize])
        }
        Key::Mouth(l, kk) => scale_uv(mouth_c, mb(kk), [0.75, 0.5, 0.3][l as usize]),
        Key::Lower(_, kk) => scale_uv(mouth_c, mb(kk), 0.3),
        Key::Pocket(r, m) => {
            let a = scale_uv(mouth_c, mb(lip_k(m, false)), 0.3);
            let b = scale_uv(mouth_c, mb(lip_k(m, true)), 0.3);
            let t = 0.25 * (r as f32 + 1.0);
            [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
        }
        Key::Loop(_, l, kk) => {
            let (r, c) = BLOCK[kk as usize];
            let center = uv_grid(EYE_RING as f32, 4.0);
            let s = match l {
                SOCKET => 0.72,
                CREASE => 0.55,
                MARGIN => 0.43,
                RIM => 0.36,
                _ => 0.22,
            };
            scale_uv(center, uv_grid(r as f32, c as f32), s)
        }
        Key::Back(_, p, q) => {
            let center = uv_grid(EYE_RING as f32, 4.0);
            scale_uv(center, uv_grid((BLOCK_R0 + p as usize) as f32, (BLOCK_C0 + q as usize) as f32), 0.1)
        }
        Key::Cap(..) => nose_c,
    };
    if on_midline(k) {
        uv[0] = 0.5;
    }
    uv
}

/// Named weighted groups on the cage's own loops and patches. Sided groups are defined on the
/// left and mirrored exactly to the right.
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
    let grid = |i: usize, j: usize| Key::Grid(i as u8, j as u8);
    let mouth = |l: u8, k: u8| Key::Mouth(l, k % 12);
    // Lids (as head.v1: rim, crease, socket in falling weights).
    for (side, name) in [(0u8, "left"), (1u8, "right")] {
        for k in 0..16u8 {
            let s = loop_angle(k as usize).sin();
            let (wu, wl) = ((2.0 * s).clamp(0.0, 1.0), (-2.0 * s).clamp(0.0, 1.0));
            for (lp, f) in [(RIM, 1.0), (MARGIN, 0.8), (CREASE, 0.5), (SOCKET, 0.15)] {
                set(&format!("lid.upper.{name}"), Key::Loop(side, lp, k), wu * f);
                set(&format!("lid.lower.{name}"), Key::Loop(side, lp, k), wl * f);
            }
            // The lid loops themselves, for the response probes (docs/sculptural-anatomy.md 8.8):
            // the rim's upper and lower halves and the upper lid's crease.
            if s.abs() > 0.2 {
                let lid = if s > 0.0 { "upper" } else { "lower" };
                set(&format!("lid.{lid}.rim.{name}"), Key::Loop(side, RIM, k), 1.0);
                set(&format!("lid.{lid}.crease.{name}"), Key::Loop(side, CREASE, k), 1.0);
            }
        }
    }
    // Lips and the lower jaw, on the mouth loops (both sides at once).
    let jw = |m: i8| 1.0 - 0.5 * (m as f32 / 2.0).powi(2);
    for m in -2i8..=2 {
        let (ku, kl) = (lip_k(m, false), lip_k(m, true));
        set("lip.upper", slit_key(ku), 1.0);
        set("lip.lower", slit_key(kl), 1.0);
        set("lip.upper", Key::Pocket(0, m), 0.7);
        set("lip.upper", Key::Pocket(1, m), 0.35);
        set("lip.lower", Key::Pocket(2, m), 0.7);
        set("lip.lower", Key::Pocket(1, m), 0.35);
        set("lip.upper", mouth(M2, ku), 0.4);
        set("lip.upper.band", mouth(M2, ku), 1.0);
        set("lip.lower", mouth(M2, kl), 0.4);
        set("lip.lower.band", mouth(M2, kl), 1.0);
        set("lip.lower", mouth(M1, kl), 0.3);
        set("jaw", slit_key(kl), jw(m));
        set("jaw", Key::Pocket(2, m), jw(m));
        set("jaw", Key::Pocket(1, m), 0.5 * jw(m));
        set("jaw", mouth(M2, kl), jw(m));
        set("jaw", mouth(M1, kl), jw(m));
    }
    for k in [CORNER_K, 12 - CORNER_K] {
        set("lip.upper", mouth(SLIT, k), 0.5);
        set("lip.lower", mouth(SLIT, k), 0.5);
    }
    // The chin and the jaw underside: the mouth block's lower edge, the front grid's last row
    // and the rings under the jaw.
    for u in -2i8..=2 {
        let w = if u.abs() == 2 { 0.5 } else { 1.0 };
        set("jaw", fg(u, 5), w);
        set("jaw", fg(u, FRONT_ROWS), 0.8 * w);
    }
    for j in [9usize, 10, 11] {
        set("jaw", grid(STOP_RING, j), 0.4);
    }
    set("chin", Key::Front(5, 0), 1.0);
    set("chin", Key::Front(5, 1), 0.7);
    set("chin", Key::Front(5, -1), 0.7);
    set("chin", mouth(M1, 6), 0.6);
    set("chin", grid(ROOT_RING, 10), 0.6);
    set("chin", grid(ROOT_RING, 9), 0.3);
    set("chin", grid(ROOT_RING, 11), 0.3);
    // Nose: the pad, the skin round it a little.
    for k in keys {
        match *k {
            Key::Nose(..) | Key::Nostril(..) => set("nose", *k, 1.0),
            _ => {}
        }
    }
    for (u, r) in NOSE_B {
        set("nose", fg(u, r), 0.4);
    }
    for j in [0usize, 1, 19] {
        set("nose", grid(ROOT_RING, j), 0.1);
    }
    // Philtrum: the midline column under the nose.
    set("philtrum", mouth(M1, 0), 1.0);
    set("philtrum", mouth(M2, 0), 0.5);
    set("philtrum", Key::Front(3, 0), 0.7);
    set("philtrum", mouth(M1, 1), 0.3);
    set("philtrum", mouth(M1, 11), 0.3);
    // Sided regions, by loops and patches of this cage.
    let mut sided: Vec<(&str, Key, f32)> = Vec::new();
    for k in 0..16usize {
        let s = loop_angle(k).sin();
        let (r, c) = BLOCK[k];
        sided.push(("orbit_rim", grid(r, c), 1.0));
        sided.push(("socket", Key::Loop(0, SOCKET, k as u8), 1.0));
        sided.push(("brow", grid(r, c), (2.0 * s).clamp(0.0, 1.0)));
        sided.push(("brow", Key::Loop(0, SOCKET, k as u8), 0.3 * (2.0 * s).clamp(0.0, 1.0)));
        sided.push(("under_orbit", Key::Loop(0, SOCKET, k as u8), (-2.0 * s).clamp(0.0, 1.0)));
        sided.push(("under_orbit", grid(r, c), 0.5 * (-2.0 * s).clamp(0.0, 1.0)));
        sided.push(("cheek", Key::Loop(0, SOCKET, k as u8), 0.25 * (-2.0 * s).clamp(0.0, 1.0)));
        let a = loop_angle(k);
        if a.sin().abs() < 0.45 {
            let name = if a.cos() > 0.0 { "canthus.inner" } else { "canthus.outer" };
            for l in [RIM, MARGIN, CREASE] {
                sided.push((name, Key::Loop(0, l, k as u8), 1.0));
            }
        }
    }
    for i in BLOCK_R0 + 1..=BROW_RING - 1 {
        sided.push(("brow", grid(i, 1), 0.6));
    }
    // The cheek mass: below the eye, columns 6 to 8 of the rings beside it and the blend band.
    for (i, w7, w6, w8) in [(6, 0.6, 0.3, 0.3), (7, 1.0, 0.6, 0.5), (8, 1.0, 0.6, 0.6), (9, 1.0, 0.5, 0.6), (10, 0.8, 0.4, 0.5), (11, 0.4, 0.2, 0.3)] {
        sided.push(("cheek", grid(i, 7), w7));
        sided.push(("cheek", grid(i, 6), w6));
        sided.push(("cheek", grid(i, 8), w8));
    }
    sided.push(("cheek", grid(5, 7), 0.3));
    // Under the orbit: the blend band in front of the lower lid.
    for j in 4..=6 {
        sided.push(("under_orbit", grid(STOP_RING, j), 0.4));
    }
    // Temple behind the eye; the ear's base above and behind it.
    for i in 4..=6 {
        for j in 3..=6 {
            sided.push(("temple", grid(i, j), if i == 5 { 1.0 } else { 0.6 }));
        }
    }
    for (k, w) in [(grid(4, 3), 1.0), (grid(3, 3), 0.6), (grid(4, 2), 0.6), (grid(4, 4), 0.6), (grid(5, 3), 0.3), (grid(3, 2), 0.3), (grid(3, 4), 0.3)] {
        sided.push(("ear_base", k, w));
    }
    // Mouth corner: the corner, its fan of loops and the pocket behind it.
    sided.push(("mouth_corner", mouth(SLIT, CORNER_K), 1.0));
    sided.push(("mouth_corner", mouth(M2, CORNER_K), 0.6));
    sided.push(("mouth_corner", mouth(M1, CORNER_K), 0.3));
    sided.push(("mouth_corner", slit_key(2), 0.4));
    sided.push(("mouth_corner", slit_key(4), 0.4));
    for r in 0..3u8 {
        sided.push(("mouth_corner", Key::Pocket(r, 2), 0.6));
    }
    // Muzzle: the side plane (the muzzle root ring and the blend ring behind it), the whisker
    // pad above the lip line, the nasolabial line from the nose's wing down to the corner.
    for j in 3..=7 {
        sided.push(("muzzle_side", grid(ROOT_RING, j), 1.0));
        sided.push(("muzzle_side", grid(STOP_RING, j), 0.5));
    }
    for (k, w) in [
        (mouth(M1, 1), 0.8),
        (mouth(M1, 2), 1.0),
        (mouth(M1, 3), 0.6),
        (mouth(M2, 2), 0.5),
        (Key::Front(3, 1), 0.7),
        (grid(ROOT_RING, 5), 0.7),
        (grid(ROOT_RING, 4), 0.5),
        (Key::Front(2, 1), 0.4),
    ] {
        sided.push(("whisker_pad", k, w));
    }
    for (k, w) in [(Key::Front(2, 1), 0.5), (Key::Front(3, 1), 1.0), (mouth(M1, 2), 1.0), (mouth(M1, 3), 0.6)] {
        sided.push(("nasolabial", k, w));
    }
    for k in 0..4u8 {
        sided.push(("nostril", Key::Nostril(0, 0, k), 1.0));
        sided.push(("nostril", Key::Nostril(0, 1, k), 1.0));
    }
    sided.push(("nostril", Key::Nose(1, 3), 0.5));
    for (name, k, w) in sided {
        set(&format!("{name}.left"), k, w);
        set(&format!("{name}.right"), mirror_key(k), w);
    }
    // Centre parts on the midline and both sides of it.
    let both = |j: usize| [j, mirror_col(j)];
    let mut centre: Vec<(&str, Key, f32)> = Vec::new();
    for i in 2..=4 {
        for j in [0, 1, 2] {
            centre.extend(both(j).map(|c| ("occiput", grid(i, c), 1.0)));
        }
    }
    for i in 4..=7 {
        for j in [0, 1] {
            centre.extend(both(j).map(|c| ("crown", grid(i, c), 1.0)));
        }
    }
    for i in BLOCK_R0..=BROW_RING - 1 {
        for j in [0, 1] {
            centre.extend(both(j).map(|c| ("forehead", grid(i, c), if i == BLOCK_R0 { 0.5 } else { 1.0 })));
        }
    }
    for j in [0, 1] {
        centre.extend(both(j).map(|c| ("stop", grid(STOP_RING, c), 1.0)));
        centre.extend(both(j).map(|c| ("stop", grid(BROW_RING, c), 0.4)));
    }
    for j in [0, 1, 2] {
        centre.extend(both(j).map(|c| ("bridge", grid(ROOT_RING, c), if j == 2 { 0.6 } else { 1.0 })));
    }
    centre.push(("bridge", Key::Front(1, 0), 0.5));
    for j in [9, 10] {
        for i in 2..=STOP_RING {
            centre.extend(both(j).map(|c| ("throat", grid(i, c), 1.0)));
        }
    }
    for (name, k, w) in centre {
        set(name, k, w);
    }
    g.into_iter().map(|(k, m)| (k, m.into_iter().collect())).collect()
}

fn op(name: &str, level: u8, kind: SculptKind, groups: &[&str], radius: f32) -> SculptOp {
    SculptOp {
        name: name.to_string(),
        level,
        kind,
        region: SculptRegion { groups: groups.iter().map(|s| s.to_string()).collect(), landmarks: Vec::new(), radius: 0.0 },
        falloff: Falloff { kind: FalloffKind::Geodesic, radius },
        side: SculptSide::Both,
        enabled: true,
    }
}

/// Unfold the face cage's skin quads (head frame): see the call in [`build`].
fn untangle_skin(keys: &[Key], faces: &[Vec<u32>], mirror: &[u32], free: &[bool], prim: &head_form::Primaries, eps: f32, pos: &mut [Vec3]) {
    let nb = sculpt::neighbours(keys.len(), faces);
    let normal = |pos: &[Vec3], f: &[u32]| -> Vec3 {
        let mut n = Vec3::ZERO;
        for i in 0..f.len() {
            n += pos[f[i] as usize].cross(pos[f[(i + 1) % f.len()] as usize]);
        }
        n
    };
    let centre = |pos: &[Vec3], f: &[u32]| f.iter().fold(Vec3::ZERO, |a, &v| a + pos[v as usize]) / f.len() as f32;
    // The faces' orientation against the form's outward direction, by majority.
    let sense: f32 = faces.iter().map(|f| normal(pos, f).dot(prim.grad(centre(pos, f), eps)).signum()).sum::<f32>().signum();
    for _ in 0..30 {
        let mut flagged = vec![false; keys.len()];
        let mut any = false;
        for f in faces.iter().filter(|f| f.len() == 4 && f.iter().all(|&v| is_face_skin(keys[v as usize]))) {
            let g = prim.grad(centre(pos, f), eps);
            let q = |k: usize| pos[f[k] as usize];
            let tri = |a: usize, b: usize, d: usize| (q(b) - q(a)).cross(q(d) - q(a)).dot(g) * sense;
            if tri(0, 1, 2) < 0.0 || tri(0, 2, 3) < 0.0 || tri(1, 2, 3) < 0.0 || tri(0, 1, 3) < 0.0 {
                for &v in f.iter() {
                    let v = if is_primary(keys[v as usize]) { v as usize } else { mirror[v as usize] as usize };
                    if free[v] {
                        flagged[v] = true;
                        any = true;
                    }
                }
            }
        }
        if !any {
            return;
        }
        let start = pos.to_vec();
        for v in 0..keys.len() {
            if !flagged[v] || nb[v].is_empty() {
                continue;
            }
            let avg = nb[v].iter().fold(Vec3::ZERO, |a, &u| a + start[u as usize]) / nb[v].len() as f32;
            let mid = on_midline(keys[v]);
            let mut p = prim.project(start[v].lerp(avg, 0.7), eps, mid);
            if mid {
                p.x = 0.0;
            }
            pos[v] = p;
            let m = mirror[v] as usize;
            if m != v {
                pos[m] = Vec3::new(-p.x, p.y, p.z);
            }
        }
    }
}

/// The face's skin quads the cage untangles: the grid (not the neck rings), the muzzle's front
/// grid and the loops round the mouth outside the lips.
fn is_face_skin(k: Key) -> bool {
    matches!(k, Key::Grid(i, _) if i >= 2) || matches!(k, Key::Front(..) | Key::Mouth(M1, _) | Key::Mouth(M2, _))
}

/// The round-mammal default stack, from the anatomy's face values (docs/head-sculpt.md lists it).
fn default_stack(a: &HeadForm) -> SculptStack {
    use SculptKind::*;
    let f = |k: &str, d: f32| a.f(k, d);
    let ops = vec![
        // Level 0: primary and secondary masses and planes.
        op("cheek.mass", 0, Inflate { amount: 0.025 * (0.5 + f("cheek.fullness", 0.3)) }, &["cheek"], 0.10),
        op("brow.mass", 0, Inflate { amount: 0.012 * (0.5 + f("brow.prominence", 0.25)) }, &["brow"], 0.06),
        op("stop.groove", 0, Groove { depth: 0.10 * f("stop.depth", 0.1).max(0.0) }, &["stop"], 0.07),
        op("muzzle.side_plane", 0, Flatten { amount: 0.25, normal: None }, &["muzzle_side"], 0.07),
        op("bridge.plane", 0, Flatten { amount: 0.2 + 0.4 * f("bridge.flatness", 0.2), normal: None }, &["bridge"], 0.07),
        op("whisker_pad.mass", 0, Inflate { amount: 0.05 * f("whisker_pad.fullness", 0.18) }, &["whisker_pad"], 0.07),
        op("chin.mass", 0, Inflate { amount: 0.03 * f("chin.prominence", 0.2) }, &["chin"], 0.05),
        // Level 1: edges and grooves between the masses.
        op("nasolabial.groove", 1, Groove { depth: 0.003 }, &["nasolabial"], 0.05),
        // Level 2: the philtrum. (The lips are closed by construction: rolls on the lip bands and a
        // groove along the line stood the bands up as ridges round a notch.)
        op("philtrum.groove", 2, Groove { depth: 0.008 * f("philtrum.depth", 0.3) }, &["philtrum"], 0.025),
    ];
    SculptStack::new(FACE_ID, ops)
}
