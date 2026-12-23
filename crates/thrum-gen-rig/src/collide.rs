//! Self-collision proxies and pair rules (`docs/articulation.md` section 12).
//!
//! The proxies are derived from the anatomy, never from a mesh or a body-plan string: one tapered
//! capsule per bone sized by the segment's own radii, and one sphere per sizeable blob (haunch,
//! shoulder, chest). They are stored in bone-local bind coordinates with the articulation, so
//! transforming them to a pose is one matrix per bone. [`CollisionModel`] adds the pair table
//! (which proxies may touch, and how much overlap is allowed) and the broad and narrow phases.

use crate::articulate::Articulation;
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, Pose, RigData, StructureKind};

/// What a proxy belongs to, for per-class allowances.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartClass {
    Trunk,
    Neck,
    Head,
    Limb,
    Foot,
    Tail,
    Ear,
    Other,
}

impl PartClass {
    pub fn name(self) -> &'static str {
        match self {
            PartClass::Trunk => "trunk",
            PartClass::Neck => "neck",
            PartClass::Head => "head",
            PartClass::Limb => "limb",
            PartClass::Foot => "foot",
            PartClass::Tail => "tail",
            PartClass::Ear => "ear",
            PartClass::Other => "other",
        }
    }
}

/// A tapered capsule (a sphere when `a == b`) in the bind frame of its bone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proxy {
    /// The bone id, or `<bone>#<blob name>` for a blob.
    pub id: String,
    pub bone: String,
    pub node: String,
    pub class: PartClass,
    /// Capsule ends in the bone's bind frame (origin at the segment start, +Y along it).
    pub a: [f32; 3],
    pub b: [f32; 3],
    /// Radii at `a` and `b`, metres.
    pub ra: f32,
    pub rb: f32,
}

/// Blobs smaller than this share of the reference body width are details, not collision bodies.
const BLOB_MIN_RADIUS: f32 = 0.035;

fn eq_radius(r: [f32; 2]) -> f32 {
    (r[0].max(0.0) * r[1].max(0.0)).sqrt()
}

/// The proxies of an anatomy on a rig: a tapered capsule per segment of the torso, neck, head,
/// limb, digit, tail and ear nodes, and a sphere per additive blob of at least
/// [`BLOB_MIN_RADIUS`] metres. Eyes, lids, brows, jaw, horns and fins are details and get none.
pub fn derive_proxies(graph: &AnatomyGraph, rig: &RigData) -> Vec<Proxy> {
    let mut out = Vec::new();
    for node in &graph.nodes {
        let base = match node.kind {
            StructureKind::Torso => PartClass::Trunk,
            StructureKind::Neck => PartClass::Neck,
            StructureKind::Head => PartClass::Head,
            StructureKind::Limb => PartClass::Limb,
            StructureKind::Digit => PartClass::Foot,
            StructureKind::Tail => PartClass::Tail,
            StructureKind::Ear => PartClass::Ear,
            _ => continue,
        };
        let last = node.segments.len().saturating_sub(1);
        for (si, seg) in node.segments.iter().enumerate() {
            let Some(bi) = rig.bone_index(&seg.id) else { continue };
            let class = if base == PartClass::Limb && si == last && si > 0 { PartClass::Foot } else { base };
            let ra = eq_radius(seg.radii_start);
            let rb = eq_radius(seg.radii_end);
            out.push(Proxy {
                id: seg.id.clone(),
                bone: seg.id.clone(),
                node: node.id.clone(),
                class,
                a: [0.0; 3],
                b: [0.0, rig.bones[bi].length, 0.0],
                ra,
                rb,
            });
        }
        for blob in &node.blobs {
            if blob.subtract {
                continue;
            }
            let Some(seg) = node.segments.get(blob.segment as usize) else { continue };
            let Some(bi) = rig.bone_index(&seg.id) else { continue };
            let r = (blob.radii[0].max(0.0) * blob.radii[1].max(0.0) * blob.radii[2].max(0.0)).cbrt();
            if r < BLOB_MIN_RADIUS {
                continue;
            }
            let inv = Mat4::from_cols_array(&rig.bones[bi].inverse_bind);
            let c = inv.transform_point3(Vec3::from_array(blob.center)).to_array();
            let class = if base == PartClass::Limb && blob.segment as usize == last && last > 0 { PartClass::Foot } else { base };
            out.push(Proxy { id: format!("{}#{}", seg.id, blob.name), bone: seg.id.clone(), node: node.id.clone(), class, a: c, b: c, ra: r, rb: r });
        }
    }
    out
}

/// A per-pair allowance override. `a` and `b` each name a bone id, a node id, a bone-id prefix
/// (`leg.hind.left/`) or a part class; the override holds when one proxy matches `a` and the other
/// `b` (either way round). `frac` is a share of the smaller radius, `metres` an absolute amount.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairAllow {
    pub a: String,
    pub b: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frac: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metres: Option<f32>,
}

/// The collision options of a compile or a realisation (`docs/articulation.md` section 12.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CollideOptions {
    /// `0..1`: how much of the correction is applied. `0` is the plain solve.
    pub strength: f32,
    /// Allowed overlap as a share of the smaller proxy radius, added to the overlap the pair has
    /// at bind.
    pub allow_frac: f32,
    /// Allowance override by part class name; a pair takes the larger of its two classes' entries.
    pub class_allow: BTreeMap<String, f32>,
    pub pair_allow: Vec<PairAllow>,
    /// Cap of the swivel correction of a limb, degrees.
    pub swivel_cap_deg: f32,
    /// Cap of the abduction correction of a free limb, reference lengths.
    pub abduct_cap: f32,
    /// Cap of the base rotation of a free chain (neck, tail), range units of its `lift` and `turn`.
    pub chain_cap: f32,
    /// Width of the smooth onset of the correction: the demanded gain grows as `d^2 / (d + k)`
    /// with `k` this share of the smaller radius.
    pub onset: f32,
    /// Half-width of the time smoothing of the tabulated correction, seconds.
    pub smooth_s: f32,
}

impl Default for CollideOptions {
    fn default() -> Self {
        CollideOptions {
            strength: 1.0,
            allow_frac: 0.35,
            class_allow: BTreeMap::new(),
            pair_allow: Vec::new(),
            swivel_cap_deg: 10.0,
            abduct_cap: 0.05,
            chain_cap: 0.05,
            onset: 0.3,
            smooth_s: 0.12,
        }
    }
}

impl CollideOptions {
    /// True when the options change anything.
    pub fn active(&self) -> bool {
        self.strength > 0.0
    }
}

/// One candidate pair.
#[derive(Clone, Debug, PartialEq)]
pub struct PairInfo {
    pub a: u32,
    pub b: u32,
    /// Overlap allowed before the pair counts as penetrating, metres.
    pub allow: f32,
    /// Overlap the pair has at bind, metres.
    pub bind_depth: f32,
}

/// World-space proxies of one pose.
#[derive(Clone, Debug, Default)]
pub struct World {
    pub a: Vec<Vec3>,
    pub b: Vec<Vec3>,
    pub ra: Vec<f32>,
    pub rb: Vec<f32>,
    centre: Vec<Vec3>,
    reach: Vec<f32>,
}

/// A pair in contact beyond its allowance (or within `margin` of it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact {
    pub pair: u32,
    /// Overlap of the two shapes, metres (negative: apart).
    pub depth: f32,
    /// `depth - allow`: the penetration beyond the allowance (negative: clearance left).
    pub over: f32,
    /// Unit direction that moves proxy `a` away from `b`.
    pub n: Vec3,
    /// Closest point on `a` and on `b`.
    pub pa: Vec3,
    pub pb: Vec3,
}

/// The proxies, the candidate pairs and their allowances for one creature.
#[derive(Clone, Debug)]
pub struct CollisionModel {
    pub proxies: Vec<Proxy>,
    /// Rig bone index of each proxy.
    pub bone: Vec<usize>,
    pub pairs: Vec<PairInfo>,
    la: Vec<Vec3>,
    lb: Vec<Vec3>,
    /// Bone parents, for hop distances.
    parent: Vec<Option<usize>>,
}

fn hops(parent: &[Option<usize>], a: usize, b: usize) -> usize {
    let chain = |mut x: usize| {
        let mut v = vec![x];
        while let Some(p) = parent[x] {
            v.push(p);
            x = p;
        }
        v
    };
    let (ca, cb) = (chain(a), chain(b));
    for (i, x) in ca.iter().enumerate() {
        if let Some(j) = cb.iter().position(|y| y == x) {
            return i + j;
        }
    }
    usize::MAX
}

fn matches_name(p: &Proxy, name: &str) -> bool {
    p.bone == name || p.node == name || p.class.name() == name || (name.ends_with('/') && p.bone.starts_with(name)) || p.id == name
}

/// Closest points of segments `p1q1` and `p2q2`: parameters and points.
fn seg_seg(p1: Vec3, q1: Vec3, p2: Vec3, q2: Vec3) -> (f32, f32, Vec3, Vec3) {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let a = d1.length_squared();
    let e = d2.length_squared();
    let f = d2.dot(r);
    const EPS: f32 = 1e-10;
    let (s, t);
    if a <= EPS && e <= EPS {
        (s, t) = (0.0, 0.0);
    } else if a <= EPS {
        s = 0.0;
        t = (f / e).clamp(0.0, 1.0);
    } else {
        let c = d1.dot(r);
        if e <= EPS {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            let mut s0 = if denom > EPS * a * e { ((b * f - c * e) / denom).clamp(0.0, 1.0) } else { 0.0 };
            let mut t0 = (b * s0 + f) / e;
            if t0 < 0.0 {
                t0 = 0.0;
                s0 = (-c / a).clamp(0.0, 1.0);
            } else if t0 > 1.0 {
                t0 = 1.0;
                s0 = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t) = (s0, t0);
        }
    }
    (s, t, p1 + d1 * s, p2 + d2 * t)
}

impl CollisionModel {
    /// The model of a creature under `opts` (its allowances and overrides). Empty when the
    /// articulation carries no proxies.
    pub fn new(art: &Articulation, rig: &RigData, opts: &CollideOptions) -> CollisionModel {
        let proxies = art.proxies.clone();
        let bone: Vec<usize> = proxies.iter().map(|p| rig.bone_index(&p.bone).unwrap_or(0)).collect();
        let parent: Vec<Option<usize>> = rig.bones.iter().map(|b| b.parent.map(|p| p as usize)).collect();
        let la: Vec<Vec3> = proxies.iter().map(|p| Vec3::from_array(p.a)).collect();
        let lb: Vec<Vec3> = proxies.iter().map(|p| Vec3::from_array(p.b)).collect();
        let mut model = CollisionModel { proxies, bone, pairs: Vec::new(), la, lb, parent };
        let bind = bind_pose_of(rig);
        let w = model.world(rig, &bind);
        let n = model.proxies.len();
        for i in 0..n {
            for j in (i + 1)..n {
                if hops(&model.parent, model.bone[i], model.bone[j]) <= 2 {
                    continue;
                }
                let (pi, pj) = (&model.proxies[i], &model.proxies[j]);
                let rmin = pi.ra.min(pi.rb).min(pj.ra).min(pj.rb).max(1e-4);
                let mut frac = opts.allow_frac;
                // A class entry replaces the global share for the pair (the larger of the two).
                let classes: Vec<f32> = [pi.class, pj.class].iter().filter_map(|c| opts.class_allow.get(c.name()).copied()).collect();
                if !classes.is_empty() {
                    frac = classes.iter().copied().fold(f32::MIN, f32::max);
                }
                let bind_depth = model.pair_depth(&w, i, j).0.max(0.0);
                let mut allow = frac * rmin + bind_depth;
                for o in &opts.pair_allow {
                    let hit = (matches_name(pi, &o.a) && matches_name(pj, &o.b)) || (matches_name(pi, &o.b) && matches_name(pj, &o.a));
                    if hit {
                        if let Some(m) = o.metres {
                            allow = m + bind_depth;
                        } else if let Some(f) = o.frac {
                            allow = f * rmin + bind_depth;
                        }
                    }
                }
                model.pairs.push(PairInfo { a: i as u32, b: j as u32, allow, bind_depth });
            }
        }
        model
    }

    /// The proxies in world (model) space under a pose.
    pub fn world(&self, rig: &RigData, pose: &Pose) -> World {
        let mats: Vec<Mat4> = crate::world_matrices(rig, pose).iter().map(Mat4::from_cols_array).collect();
        let n = self.proxies.len();
        let mut w = World::default();
        for i in 0..n {
            let m = &mats[self.bone[i]];
            let (a, b) = (m.transform_point3(self.la[i]), m.transform_point3(self.lb[i]));
            // Radii follow the bone's cross scale (squash and stretch keep volume).
            let s = (m.x_axis.length() * m.z_axis.length()).sqrt().max(1e-3);
            let (ra, rb) = (self.proxies[i].ra * s, self.proxies[i].rb * s);
            w.centre.push((a + b) * 0.5);
            w.reach.push((b - a).length() * 0.5 + ra.max(rb));
            w.a.push(a);
            w.b.push(b);
            w.ra.push(ra);
            w.rb.push(rb);
        }
        w
    }

    /// Overlap of proxies `i` and `j` and the geometry of the closest approach.
    pub fn pair_depth(&self, w: &World, i: usize, j: usize) -> (f32, Vec3, Vec3, Vec3) {
        let (s, t, pa, pb) = seg_seg(w.a[i], w.b[i], w.a[j], w.b[j]);
        let ri = w.ra[i] + (w.rb[i] - w.ra[i]) * s;
        let rj = w.ra[j] + (w.rb[j] - w.ra[j]) * t;
        let d = pa - pb;
        let len = d.length();
        let n = if len > 1e-6 { d / len } else { (w.centre[i] - w.centre[j]).try_normalize().unwrap_or(Vec3::Y) };
        (ri + rj - len, n, pa, pb)
    }

    /// Every pair whose overlap is within `margin` metres of its allowance or beyond it. `skip`
    /// marks pairs exempt for this evaluation (a declared exception), by pair index.
    pub fn contacts(&self, w: &World, margin: f32, skip: Option<&[bool]>) -> Vec<Contact> {
        let mut out = Vec::new();
        for (k, p) in self.pairs.iter().enumerate() {
            if skip.is_some_and(|s| s.get(k).copied().unwrap_or(false)) {
                continue;
            }
            let (i, j) = (p.a as usize, p.b as usize);
            if w.centre[i].distance(w.centre[j]) > w.reach[i] + w.reach[j] + margin {
                continue;
            }
            let (depth, n, pa, pb) = self.pair_depth(w, i, j);
            let over = depth - p.allow;
            if over > -margin {
                out.push(Contact { pair: k as u32, depth, over, n, pa, pb });
            }
        }
        out
    }

    /// Pairs exempt under a `penetrate` exception that names the given subjects (empty: all).
    pub fn exempt(&self, subjects: &[String], out: &mut [bool]) {
        for (k, p) in self.pairs.iter().enumerate() {
            let (pi, pj) = (&self.proxies[p.a as usize], &self.proxies[p.b as usize]);
            let owned = |q: &Proxy| subjects.is_empty() || subjects.iter().any(|s| matches_name(q, s) || q.bone.starts_with(&format!("{s}/")));
            if owned(pi) && owned(pj) {
                out[k] = true;
            }
        }
    }

    /// Hops between two bones in the rig tree.
    pub fn bone_hops(&self, a: usize, b: usize) -> usize {
        hops(&self.parent, a, b)
    }

    /// The demand of a pair `over` metres beyond its allowance ([`demand_soft`]).
    pub fn pair_demand(&self, pair: usize, over: f32, onset: f32) -> f32 {
        let p = &self.pairs[pair];
        let (a, b) = (&self.proxies[p.a as usize], &self.proxies[p.b as usize]);
        let rmin = a.ra.min(a.rb).min(b.ra).min(b.rb).max(1e-4);
        demand_soft(over, (onset * rmin).max(1e-4), rmin)
    }

    /// Width of the smooth onset of a pair's demand: `onset` times its smaller radius.
    pub fn onset_width(&self, pair: usize, onset: f32) -> f32 {
        let p = &self.pairs[pair];
        let (a, b) = (&self.proxies[p.a as usize], &self.proxies[p.b as usize]);
        (onset * a.ra.min(a.rb).min(b.ra).min(b.rb)).max(1e-4)
    }

    /// Name of the pair, `a|b`, for reports.
    pub fn pair_name(&self, k: usize) -> (String, String) {
        let p = &self.pairs[k];
        (self.proxies[p.a as usize].id.clone(), self.proxies[p.b as usize].id.clone())
    }
}

/// The separation demanded of a pair `over` metres beyond its allowance: it grows from zero
/// smoothly (`over * smoothstep(over / k)`, no dead-band step), then follows the penetration so
/// the pair clears. Below zero it is the clearance the pair may still use up.
pub fn demand(over: f32, k: f32) -> f32 {
    if over <= 0.0 {
        return over;
    }
    let x = (over / k.max(1e-6)).clamp(0.0, 1.0);
    over * x * x * (3.0 - 2.0 * x)
}

/// [`demand`] that gives up smoothly on overlaps too deep to be soft tissue pressing together
/// (`over` beyond 0.6 of the smaller radius `rmin`, gone by 1.4): such a pair is a part the pose
/// deliberately tucks inside another, and pushing the limb about for it would distort the pose
/// for no visible gain.
pub fn demand_soft(over: f32, k: f32, rmin: f32) -> f32 {
    let d = demand(over, k);
    if over <= 0.0 {
        return d;
    }
    let x = ((over - 0.6 * rmin) / (0.8 * rmin).max(1e-6)).clamp(0.0, 1.0);
    d * (1.0 - x * x * (3.0 - 2.0 * x))
}

fn bind_pose_of(rig: &RigData) -> Pose {
    crate::bind_pose(rig)
}
