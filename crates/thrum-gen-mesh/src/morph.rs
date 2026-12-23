//! Face blend shapes (docs/organism.md, section 12.4), mesh side.
//!
//! The face rig is a small table of operators on cage vertex groups in the
//! head frame: lids rotate about the eye centre (so they slide over the
//! eyeball), the jaw rotates about its hinge, lips, mouth corners, brows,
//! cheeks and the nose translate. Deltas are computed on the cage of the left
//! (or centre) version, mirrored for the right, and pushed through the linear
//! subdivision stencils to the final head vertices. A last step keeps every
//! moved vertex outside the eyeballs at the distance it had at rest, since a
//! linear blend of a rotation cuts chords through the sphere. Normal deltas
//! come from recomputing the head's vertex normals with the morph applied.

use crate::cage::{loop_angle, Cage, Key, CREASE, MARGIN, RIM, SACK, SOCKET};
use crate::head::EYE_CLEARANCE;
use crate::mouth::JawPose;
use crate::subdiv::Stencil;
use glam::Vec3;

/// Position deltas below this length (metres) are not stored.
const EPS_POS: f32 = 1.0e-7;
/// Normal deltas below this length are not stored.
const EPS_NRM: f32 = 1.0e-5;

/// One operator of a blend shape.
#[derive(Clone, Copy, Debug)]
enum Op {
    /// Rotate the left upper (or lower) lid about the eye centre, closing, by
    /// `up · α_up + lo · α_lo + add` radians times the vertex weight.
    Lid { upper: bool, up: f32, lo: f32, add: f32 },
    /// Translate a group by `d` eye radii in the head frame (+X left, +Y forward, +Z up).
    /// `{s}` in the group name is the side; with `both`, the op also applies mirrored on the
    /// right side (centre shapes such as `smile`).
    Move { group: &'static str, d: [f32; 3], both: bool, half: Half },
    /// Open the jaw: the lower lip, the lower pocket and the lower jaw rotate about the jaw
    /// hinge (head-frame X) by `angle` radians times a weight that is a smooth function of the
    /// final vertex's arc length along the lower lip from the mouth corner (flat at 0 near the
    /// corner, 1 from 75% of the way to the front on), relaxed over the mesh so neighbours never
    /// move apart by more than 60% of the edge between them. Applied to final vertices.
    Jaw { angle: f32 },
}

/// Restrict a group to one half of the face (for one-sided shapes on centre groups).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Half {
    All,
    Left,
}

const fn mv(group: &'static str, d: [f32; 3]) -> Op {
    Op::Move { group, d, both: false, half: Half::All }
}
const fn mv_both(group: &'static str, d: [f32; 3]) -> Op {
    Op::Move { group, d, both: true, half: Half::All }
}
const fn mv_half(group: &'static str, d: [f32; 3]) -> Op {
    Op::Move { group, d, both: false, half: Half::Left }
}

/// A blend shape: sided shapes are defined for the left and mirrored for the right.
struct Def {
    name: &'static str,
    sided: bool,
    ops: &'static [Op],
}

/// The face rig. Every name the emotions write into `Pose.morphs` is here.
const RIG: &[Def] = &[
    Def { name: "blink", sided: true, ops: &[Op::Lid { upper: true, up: 1.0, lo: 0.7, add: 0.0 }, Op::Lid { upper: false, up: 0.0, lo: 0.3, add: 0.0 }] },
    Def {
        name: "squint",
        sided: true,
        ops: &[
            Op::Lid { upper: true, up: 0.25, lo: 0.0, add: 0.0 },
            Op::Lid { upper: false, up: 0.0, lo: 0.45, add: 0.0 },
            mv("cheek.{s}", [0.0, 0.0, 0.25]),
            mv("brow.{s}", [0.0, 0.0, -0.12]),
        ],
    },
    Def {
        name: "wide",
        sided: true,
        ops: &[Op::Lid { upper: true, up: 0.0, lo: 0.0, add: -0.3 }, Op::Lid { upper: false, up: 0.0, lo: 0.0, add: -0.12 }, mv("brow.{s}", [0.0, 0.0, 0.2])],
    },
    Def { name: "brow_up", sided: true, ops: &[mv("brow.{s}", [0.05, 0.05, 0.45])] },
    Def { name: "brow_down", sided: true, ops: &[mv("brow.{s}", [-0.12, 0.05, -0.35])] },
    Def { name: "sneer", sided: true, ops: &[mv_half("lip.upper", [0.0, -0.05, 0.4]), mv_half("nose", [0.0, -0.05, 0.15])] },
    Def { name: "jaw_open", sided: false, ops: &[Op::Jaw { angle: 0.35 }] },
    Def { name: "smile", sided: false, ops: &[mv_both("mouth_corner.{s}", [0.15, -0.2, 0.35]), mv_both("cheek.{s}", [0.05, 0.0, 0.15])] },
    Def { name: "frown", sided: false, ops: &[mv_both("mouth_corner.{s}", [0.05, 0.0, -0.3]), mv("lip.lower", [0.0, 0.05, -0.08])] },
    Def {
        name: "snarl",
        sided: false,
        ops: &[mv("lip.upper", [0.0, -0.05, 0.35]), mv("nose", [0.0, -0.08, 0.12]), mv_both("mouth_corner.{s}", [0.0, -0.05, 0.12])],
    },
    Def {
        name: "pucker",
        sided: false,
        ops: &[mv("lip.upper", [0.0, 0.3, -0.05]), mv("lip.lower", [0.0, 0.3, 0.05]), mv_both("mouth_corner.{s}", [-0.25, 0.1, 0.0])],
    },
    Def { name: "cheek_puff", sided: false, ops: &[mv_both("cheek.{s}", [0.35, 0.05, -0.05])] },
];

/// Names of every face blend shape, in output order.
pub fn morph_names() -> Vec<String> {
    let mut out = Vec::new();
    for d in RIG {
        if d.sided {
            out.push(format!("{}.left", d.name));
            out.push(format!("{}.right", d.name));
        } else {
            out.push(d.name.to_string());
        }
    }
    out
}

/// A blend shape on head vertex indices.
pub(crate) struct HeadMorph {
    pub name: String,
    pub indices: Vec<u32>,
    pub d_pos: Vec<[f32; 3]>,
    pub d_nrm: Vec<[f32; 3]>,
}

/// Rotate `v` about the unit `axis` by `angle` (right hand).
fn rotate(v: Vec3, axis: Vec3, angle: f32) -> Vec3 {
    let (s, c) = angle.sin_cos();
    v * c + axis.cross(v) * s + axis * (axis.dot(v) * (1.0 - c))
}

struct Rig<'a> {
    cage: &'a Cage,
    /// Eye radius: the unit of translations.
    r: f32,
    /// Head-frame x of the left mouth corner (half the mouth width).
    half_mouth: f32,
}

impl Rig<'_> {
    fn group(&self, name: &str) -> Vec<(u32, f32)> {
        self.cage.groups.get(name).cloned().unwrap_or_default()
    }

    /// Weights of the left upper or lower lid: the rim and the lining behind it move fully, the
    /// crease less, the socket a little; the corners stay.
    fn lid(&self, upper: bool) -> Vec<(u32, f32)> {
        let mut out = Vec::new();
        for (v, k) in self.cage.keys.iter().enumerate() {
            let Key::Loop(0, l, i) = *k else { continue };
            let s = loop_angle(i as usize).sin();
            let w = if upper { (2.0 * s).clamp(0.0, 1.0) } else { (-2.0 * s).clamp(0.0, 1.0) };
            let f = match l {
                RIM | SACK => 1.0,
                MARGIN => 0.9,
                CREASE => 0.75,
                SOCKET => 0.2,
                _ => 0.0,
            };
            if w * f > 0.0 {
                out.push((v as u32, w * f));
            }
        }
        out
    }

    /// Head-frame direction to model space.
    fn dir(&self, h: [f32; 3]) -> Vec3 {
        let f = &self.cage.frame;
        f.x * h[0] + f.y * h[1] + f.z * h[2]
    }

    /// Mirror a model-space vector in the head's midplane.
    fn mirror_vec(&self, d: Vec3) -> Vec3 {
        let x = self.cage.frame.x;
        d - x * (2.0 * d.dot(x))
    }

    /// Cage deltas of the left (or one-sided centre) operators of a shape.
    fn deltas(&self, ops: &[Op], side: &str) -> Vec<Vec3> {
        let c = self.cage;
        let n = c.positions.len();
        let mut d = vec![Vec3::ZERO; n];
        let (ce, _) = c.eyes[0];
        let [a_up, a_lo, _] = c.aperture;
        for op in ops {
            match *op {
                Op::Lid { upper, up, lo, add } => {
                    let angle = up * a_up + lo * a_lo + add;
                    let axis = if upper { c.eye_up.cross(c.eye_gaze) } else { c.eye_gaze.cross(c.eye_up) };
                    let Some(axis) = axis.try_normalize() else { continue };
                    for (v, w) in self.lid(upper) {
                        let p = c.positions[v as usize] + d[v as usize];
                        d[v as usize] += ce + rotate(p - ce, axis, angle * w) - p;
                    }
                }
                Op::Move { group, d: dh, both, half } => {
                    let step = self.dir(dh) * self.r;
                    let left = group.replace("{s}", side);
                    for (v, w) in self.group(&left) {
                        let w = match half {
                            Half::All => w,
                            Half::Left => {
                                let x = c.frame.to_head(c.positions[v as usize]).x;
                                w * smoothstep(x / self.half_mouth.max(1.0e-6))
                            }
                        };
                        d[v as usize] += step * w;
                    }
                    if both {
                        let right = group.replace("{s}", if side == "left" { "right" } else { "left" });
                        let step = self.mirror_vec(step);
                        for (v, w) in self.group(&right) {
                            d[v as usize] += step * w;
                        }
                    }
                }
                // Applied to the final vertices (see `jaw_deltas`).
                Op::Jaw { .. } => {}
            }
        }
        d
    }
}

/// Final-vertex deltas of the jaw operators of a shape. With the open mouth's jaw pose the
/// shape turns the jaw `angle` further than its rest gape, with the pose's own weights.
fn jaw_deltas(cage: &Cage, stencils: &[Stencil], head: &[Vec3], tris: &[[u32; 3]], ops: &[Op], jaw: Option<&JawPose>) -> Vec<Vec3> {
    let mut out = vec![Vec3::ZERO; head.len()];
    let Some(angle) = ops.iter().find_map(|op| if let Op::Jaw { angle } = op { Some(*angle) } else { None }) else { return out };
    if let Some(j) = jaw {
        for k in 0..head.len().min(j.weights.len()).min(j.closed.len()) {
            if j.weights[k] > 0.0 {
                out[k] = j.at(k, j.gape + angle) - head[k];
            }
        }
        return out;
    }
    let Some(w) = jaw_weights(cage, stencils, head, tris, angle) else { return out };
    let f = cage.frame;
    for k in 0..w.len() {
        if w[k] > 0.0 {
            let p = head[k];
            out[k] = cage.jaw_hinge + rotate(p - cage.jaw_hinge, f.x, angle * w[k]) - p;
        }
    }
    out
}

/// The lower jaw's share of a turn of `angle` radians about the hinge, per final vertex of the
/// head `head` (the shape `jaw_open` and the open mouth's rest gape both use it): a smooth
/// function of the vertex's arc length along the lower lip from the mouth corner (flat at 0 near
/// the corner, 1 from 75% of the way to the front on), relaxed over the mesh so neighbours never
/// move apart by more than 60% of the edge between them. `None` when the cage has no lower lip.
pub(crate) fn jaw_weights(cage: &Cage, stencils: &[Stencil], head: &[Vec3], tris: &[[u32; 3]], angle: f32) -> Option<Vec<f32>> {
    // What belongs to the lower jaw, on the cage: the lower lip, the lower inner lip edge, the
    // pocket's middle row, and the jaw region.
    let jaw: std::collections::BTreeSet<u32> = cage.groups.get("jaw").map(|g| g.iter().map(|x| x.0).collect()).unwrap_or_default();
    let member: Vec<f64> = cage
        .keys
        .iter()
        .enumerate()
        .map(|(v, k)| match *k {
            // The pocket's middle row goes with the jaw too, so the lower lip roll turns as one
            // piece and the pocket opens between its middle and upper rows.
            Key::Lower(..) | Key::Pocket(2, _) | Key::Pocket(1, _) => 1.0,
            Key::Grid(..) if jaw.contains(&(v as u32)) => 1.0,
            _ => 0.0,
        })
        .collect();
    let f = cage.frame;
    // The left lower lip edge as a polyline from the corner to the front midline.
    let corner = cage.groups.get("mouth_corner.left").and_then(|g| g.iter().find(|x| x.1 >= 1.0)).map(|x| x.0 as usize)?;
    let mut line: Vec<Vec3> = vec![cage.positions[corner]];
    if cage.lower_lip.is_empty() {
        return None;
    }
    for &v in cage.lower_lip.iter().rev() {
        line.push(cage.positions[v as usize]);
    }
    let mut arc = vec![0.0f32; line.len()];
    for k in 1..line.len() {
        arc[k] = arc[k - 1] + (line[k] - line[k - 1]).length();
    }
    let total = arc[arc.len() - 1];
    if !(total > 0.0) {
        return None;
    }
    // Arc length from the corner of the point of the line closest to `p` (mirrored to the left).
    let along = |p: Vec3| -> f32 {
        let mut h = f.to_head(p);
        h.x = h.x.abs();
        let q = f.to_world(h);
        let mut best = (f32::INFINITY, 0.0f32);
        for k in 1..line.len() {
            let (a, b) = (line[k - 1], line[k]);
            let ab = b - a;
            let t = if ab.length_squared() > 0.0 { ((q - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
            let d = (a + ab * t - q).length_squared();
            if d < best.0 {
                best = (d, arc[k - 1] + t * (arc[k] - arc[k - 1]));
            }
        }
        best.1
    };
    let n = head.len().min(stencils.len());
    let member_of: Vec<f32> =
        (0..n).map(|k| stencils[k].iter().map(|&(v, w)| member.get(v as usize).copied().unwrap_or(0.0) * w as f64).sum::<f64>() as f32).collect();
    let param: Vec<f32> = (0..n).map(|k| along(head[k]) / total).collect();
    // A weight that starts flat at the corner and stays low near it: smoothstep(0.15, 0.75, s)^2.
    let ramp = |s: f32| smoothstep((s - 0.15) / 0.6).powi(2);
    let mut w: Vec<f32> = (0..n).map(|k| if member_of[k] > 0.0 { (2.0 * member_of[k]).min(1.0) * ramp(param[k]) } else { 0.0 }).collect();
    // On the lower jaw itself (at least half member) the weights are relaxed over the mesh so
    // they vary smoothly from face to face: fixed at 0 next to the corner and 1 at the front.
    let jaw_side: Vec<bool> = member_of.iter().map(|&m| m >= 0.5).collect();
    let fixed: Vec<Option<f32>> = (0..n)
        .map(|k| {
            if !jaw_side[k] {
                Some(w[k])
            } else if param[k] <= 0.05 {
                Some(0.0)
            } else if param[k] >= 0.75 {
                Some(1.0)
            } else {
                None
            }
        })
        .collect();
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for t in tris {
        for e in 0..3 {
            let (a, b) = (t[e], t[(e + 1) % 3]);
            if (a as usize) < n && (b as usize) < n && jaw_side[a as usize] && jaw_side[b as usize] {
                edges.push((a.min(b), a.max(b)));
            }
        }
    }
    edges.sort_unstable();
    edges.dedup();
    let mut nbrs: Vec<Vec<u32>> = vec![Vec::new(); n];
    for &(a, b) in &edges {
        nbrs[a as usize].push(b);
        nbrs[b as usize].push(a);
    }
    for k in 0..n {
        if let Some(v) = fixed[k] {
            w[k] = v;
        }
    }
    for _ in 0..12 {
        let prev = w.clone();
        for k in 0..n {
            if fixed[k].is_some() || nbrs[k].is_empty() {
                continue;
            }
            let avg = nbrs[k].iter().map(|&u| prev[u as usize]).sum::<f32>() / nbrs[k].len() as f32;
            w[k] = 0.5 * prev[k] + 0.5 * avg;
        }
    }
    // Neighbouring vertices never move apart by more than 60% of the edge between them: the
    // larger weight of an edge is lowered until its extra travel fits.
    let reach_of = |k: usize| (head[k] - cage.jaw_hinge).length().max(1.0e-6);
    for _ in 0..24 {
        let mut changed = false;
        for &(a, b) in &edges {
            let (a, b) = (a as usize, b as usize);
            let allowed = 0.6 * (head[a] - head[b]).length() / (angle.abs().max(1.0e-6) * reach_of(a).max(reach_of(b)));
            let (hi, lo) = if w[a] >= w[b] { (a, b) } else { (b, a) };
            if w[hi] - w[lo] > allowed + 1.0e-6 {
                w[hi] = w[lo] + allowed;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    Some(w)
}

fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Vertex normals of the head chart: area-weighted face normals over `tris`, whose vertices
/// `>= head.len()` are `extra` positions (the body's seam loop), for head vertices only.
pub(crate) fn head_normals(head: &[Vec3], extra: &[Vec3], tris: &[[u32; 3]], center: Vec3) -> Vec<Vec3> {
    let nh = head.len();
    let at = |v: u32| if (v as usize) < nh { head[v as usize] } else { extra[v as usize - nh] };
    let mut acc = vec![Vec3::ZERO; nh];
    for t in tris {
        let fn_ = (at(t[1]) - at(t[0])).cross(at(t[2]) - at(t[0]));
        for &v in t {
            if (v as usize) < nh {
                acc[v as usize] += fn_;
            }
        }
    }
    acc.iter().zip(head.iter()).map(|(n, p)| n.try_normalize().unwrap_or((*p - center).normalize_or_zero())).collect()
}

/// Every blend shape of a caged head.
pub(crate) fn face_morphs(
    cage: &Cage,
    stencils: &[Stencil],
    head: &[Vec3],
    normals: &[Vec3],
    extra: &[Vec3],
    tris: &[[u32; 3]],
    jaw: Option<&JawPose>,
) -> Vec<HeadMorph> {
    // Translations are in eye radii, never less than 5% of the head's length, so small-eyed
    // heads still get visible shapes.
    let (lo, hi) = cage.positions.iter().map(|p| cage.frame.to_head(*p).y).fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), y| (a.min(y), b.max(y)));
    let head_len = if hi > lo { hi - lo } else { 0.0 };
    let r = cage.eyes[0].1.max(0.05 * head_len);
    let lm = cage.groups.get("mouth_corner.left").and_then(|g| {
        g.iter().copied().fold(None, |b: Option<(u32, f32)>, x| match b {
            Some(b) if b.1 >= x.1 => Some(b),
            _ => Some(x),
        })
    });
    let half_mouth = lm.map(|(v, _)| cage.frame.to_head(cage.positions[v as usize]).x.abs()).filter(|x| *x > 0.0).unwrap_or(2.0 * r);
    let rig = Rig { cage, r, half_mouth };
    let mut out = Vec::new();
    for def in RIG {
        let left = rig.deltas(def.ops, "left");
        let mut shapes: Vec<(String, Vec<Vec3>)> = Vec::new();
        if def.sided {
            let mut right = vec![Vec3::ZERO; left.len()];
            for (v, d) in left.iter().enumerate() {
                right[cage.mirror[v] as usize] = rig.mirror_vec(*d);
            }
            shapes.push((format!("{}.left", def.name), left));
            shapes.push((format!("{}.right", def.name), right));
        } else {
            shapes.push((def.name.to_string(), left));
        }
        let direct = jaw_deltas(cage, stencils, head, tris, def.ops, jaw);
        for (name, cage_d) in shapes {
            out.push(push_through(&name, cage, stencils, head, normals, extra, tris, &cage_d, &direct));
        }
    }
    // An open rest gape: `jaw_close` returns the head to the closed construction it was turned from.
    if let Some(j) = jaw.filter(|j| j.gape > 0.0) {
        let direct: Vec<Vec3> = (0..head.len())
            .map(|k| match (j.closed.get(k), j.weights.get(k)) {
                (Some(c), Some(w)) if *w > 0.0 => *c - head[k],
                _ => Vec3::ZERO,
            })
            .collect();
        let zero = vec![Vec3::ZERO; cage.positions.len()];
        out.push(push_through("jaw_close", cage, stencils, head, normals, extra, tris, &zero, &direct));
    }
    out
}

/// Cage deltas to final head deltas: the stencils, then eyeball clearance, then normals.
fn push_through(
    name: &str,
    cage: &Cage,
    stencils: &[Stencil],
    head: &[Vec3],
    normals: &[Vec3],
    extra: &[Vec3],
    tris: &[[u32; 3]],
    cage_d: &[Vec3],
    direct: &[Vec3],
) -> HeadMorph {
    let mut moved: Vec<Vec3> = head.to_vec();
    let mut delta = vec![Vec3::ZERO; head.len()];
    for (k, s) in stencils.iter().enumerate().take(head.len()) {
        let d = s.iter().fold(glam::DVec3::ZERO, |acc, &(v, w)| acc + cage_d.get(v as usize).copied().unwrap_or(Vec3::ZERO).as_dvec3() * w as f64).as_vec3()
            + direct[k];
        if d == Vec3::ZERO {
            continue;
        }
        let p0 = head[k];
        let mut p1 = p0 + d;
        for &(ce, re) in &cage.eyes {
            let rho0 = (p0 - ce).length();
            let keep = if rho0 < 1.3 * re { rho0.min(1.15 * re) } else { 0.0 }.max(EYE_CLEARANCE * re);
            let e = p1 - ce;
            if e.length() < keep {
                p1 = ce + e.try_normalize().unwrap_or((p0 - ce).normalize_or_zero()) * keep;
            }
        }
        moved[k] = p1;
        delta[k] = p1 - p0;
    }
    let center = cage.frame.o;
    let n1 = head_normals(&moved, extra, tris, center);
    let mut m = HeadMorph { name: name.to_string(), indices: Vec::new(), d_pos: Vec::new(), d_nrm: Vec::new() };
    for k in 0..head.len() {
        let dn = n1[k] - normals[k];
        if delta[k].length() > EPS_POS || dn.length() > EPS_NRM {
            m.indices.push(k as u32);
            m.d_pos.push(delta[k].to_array());
            m.d_nrm.push(dn.to_array());
        }
    }
    m
}
