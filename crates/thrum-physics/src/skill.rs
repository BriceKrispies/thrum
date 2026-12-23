//! Goals and skills (docs/physics.md, layer 3).
//!
//! A [`Goal`] is a score over a simulated trajectory, never a motion. A [`Skill`] is learnt for
//! one body and one goal by a deterministic CMA-ES search over a small open-loop
//! parameterisation of servo targets (a few keyframes per joint group, interpolated by a smooth
//! spline and held at the end), each candidate evaluated by a rollout of the physical body from
//! the same settled start: servos and gravity feed-forward on, no balance layer, no external
//! force. A skill is only an input to the servos, so it never contains anything the body cannot
//! do.
//!
//! **Parameterisation.** Joints are grouped by the skeleton's chains:
//! * *Axial* joints (spine, neck and tail chains, or every joint of a body without chains) are
//!   ordered from head to tail by their rest position along the model's forward axis, `s` in
//!   `[0, 1]`. At each keyframe and for each of three axes (pitch about the lateral axis, yaw
//!   about the vertical, roll about the bone) the angle of the joint at `s` is a combination of a
//!   few spatial modes, `1`, `2s - 1`, `sin 2 pi s`, `cos 2 pi s` (the last two dropped to three
//!   modes when the body also has limbs). A travelling wave is a low-dimensional option: the sine
//!   and cosine modes turning over the keyframes.
//! * *Limb* joints (leg and arm chains) get one pitch angle per depth in the chain (first three
//!   joints) and keyframe, the same for a left and right chain pair (mirrored) unless the goal is
//!   asymmetric.
//! * Other joints (jaw, ears, eyes) hold their rest pose.
//!
//! One parameter unit is `AXIAL_AMPLITUDE` (or `LIMB_AMPLITUDE`) radians; every joint's swing and
//! twist are kept within 90% of its limits. Keyframe `k` of `K` is at `(k + 1) T / K`; the
//! motion starts from rest at 0 and is a Catmull-Rom spline through the keyframes, held after
//! `T`.
use crate::body::{PhysicalBody, SUBSTEPS, SUBSTEP_DT};
use crate::desc::PhysicalBodyDesc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_core::hash::hash_json;
use thrum_core::math::Xf;
use thrum_core::rng::Rng;
use thrum_core::skeleton::{ChainKind, Side, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};

/// Radians per parameter unit for axial joints.
pub const AXIAL_AMPLITUDE: f32 = 0.5;
/// Radians per parameter unit for limb joints.
pub const LIMB_AMPLITUDE: f32 = 0.7;
/// Joints of a limb chain that get their own parameters (from the limb's root).
pub const LIMB_DEPTH: usize = 3;
/// Search parameters are clamped to this many units before they become angles.
pub const PARAM_LIMIT: f32 = 3.0;

const TICK_DT: f32 = SUBSTEPS as f32 * SUBSTEP_DT;

/// What a skill is for: a score over a simulated trajectory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    /// Turn the trunk over: the largest rotation about any horizontal axis (roll about the long
    /// axis counts), a bonus for reaching inverted and for the time spent so, the apex height of
    /// the centre of mass, and landing upright and at rest after a rotation.
    Flip,
    /// Stay upright: the fraction of the rollout spent upright.
    Stand,
    /// Bring a named segment to a world point: minus its distance (the closest and the final).
    Reach { segment: String, point: Vec3 },
}

impl Goal {
    /// Parse `flip`, `stand` or `reach=<segment>@x,y,z`.
    pub fn parse(text: &str) -> Result<Goal, String> {
        match text {
            "flip" | "backflip" => Ok(Goal::Flip),
            "stand" => Ok(Goal::Stand),
            _ => {
                let rest = text.strip_prefix("reach=").ok_or_else(|| format!("unknown goal `{text}` (flip, stand, reach=<segment>@x,y,z)"))?;
                let (segment, at) = rest.split_once('@').ok_or("reach needs <segment>@x,y,z")?;
                let v: Vec<f32> = at.split(',').map(|x| x.trim().parse::<f32>().map_err(|e| format!("bad coordinate `{x}`: {e}"))).collect::<Result<_, _>>()?;
                if v.len() != 3 {
                    return Err("reach needs three coordinates".into());
                }
                Ok(Goal::Reach { segment: segment.to_string(), point: Vec3::new(v[0], v[1], v[2]) })
            }
        }
    }

    /// A short name for file names and cache keys.
    pub fn name(&self) -> String {
        match self {
            Goal::Flip => "flip".into(),
            Goal::Stand => "stand".into(),
            Goal::Reach { segment, .. } => format!("reach-{segment}"),
        }
    }

    /// Whether the goal is the same for a mirrored body (left and right limbs can share
    /// parameters).
    pub fn symmetric(&self) -> bool {
        !matches!(self, Goal::Reach { .. })
    }
}

/// How much of a goal a rollout achieved, in the goal's own terms.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Achievement {
    /// One line in plain words and numbers.
    pub summary: String,
    /// Largest rotation of the trunk about a horizontal axis (degrees).
    pub rotation_deg: f32,
    /// `long axis`, `lateral axis` or `oblique axis`: which horizontal axis of the trunk (at the
    /// start) that rotation was about.
    pub rotation_axis: String,
    /// Whether the trunk's up-vector went below the horizon, and for how long (s).
    pub inverted: bool,
    pub inverted_s: f32,
    /// Highest rise of the centre of mass above its start height (m).
    pub apex_m: f32,
    /// Whether the whole body left the ground at some point, and for how long (s).
    pub airborne: bool,
    pub airborne_s: f32,
    /// Time upright (s) and the rollout's length (s).
    pub upright_s: f32,
    pub duration_s: f32,
    /// How it ended: `upright`, `on its side` or `belly-up`, and the fastest segment speed then.
    pub ended: String,
    pub end_speed: f32,
    /// Peak total positive mechanical power of the muscles (W).
    pub peak_power_w: f32,
    /// For `reach`: the closest and the final distance (m).
    pub reach_min_m: Option<f32>,
    pub reach_final_m: Option<f32>,
}

/// Search settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LearnConfig {
    /// Keyframes over the skill.
    pub keyframes: usize,
    /// Length of the motion (s); the targets hold the last keyframe afterwards.
    pub duration: f32,
    /// Time simulated after the motion, holding its end (s): the landing.
    pub tail: f32,
    /// Time the body settles at rest before every rollout (s), once.
    pub settle: f32,
    /// Rollouts the search may spend (the first is the rest pose).
    pub budget: usize,
    /// Candidates per generation (0 for CMA-ES's default `4 + 3 ln n`).
    pub population: usize,
    /// Initial step size, in parameter units.
    pub sigma: f32,
    pub seed: u64,
}

impl Default for LearnConfig {
    fn default() -> Self {
        Self { keyframes: 4, duration: 2.5, tail: 1.0, settle: 0.5, budget: 240, population: 0, sigma: 0.6, seed: 1 }
    }
}

/// A learnt skill: what the search found for one body and one goal, and how to play it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub goal: Goal,
    pub seed: u64,
    pub budget: usize,
    /// Rollouts actually spent.
    pub evaluations: usize,
    /// Hash of the body description the skill was learnt for.
    pub desc_hash: u64,
    pub keyframes: usize,
    pub duration: f32,
    pub tail: f32,
    pub settle: f32,
    /// The search parameters of the best rollout.
    pub params: Vec<f32>,
    pub score: f32,
    pub achievement: Achievement,
    /// The score of holding the rest pose, for comparison.
    pub rest_score: f32,
    /// Servo targets at every keyframe: per keyframe, per joint, the rotation relative to rest
    /// as a scaled axis in the joint's parent frame (`Quat::from_scaled_axis`).
    pub keys: Vec<Vec<Vec3>>,
}

impl Skill {
    /// Servo targets at time `t` (s) since the skill started, one per joint: the rest pose at 0,
    /// the spline through the keyframes, the last keyframe after `duration`.
    pub fn targets_at(&self, t: f32) -> Vec<Quat> {
        keys_at(&self.keys, self.duration, t).into_iter().map(Quat::from_scaled_axis).collect()
    }

    /// Ticks of a full playback: the motion and the tail.
    pub fn ticks(&self) -> usize {
        ((self.duration + self.tail) / TICK_DT).round() as usize
    }

    /// Whether the skill was learnt for this body description.
    pub fn fits(&self, desc: &PhysicalBodyDesc) -> bool {
        self.desc_hash == hash_json(desc)
    }
}

/// Learnt skills by body description and goal. A body edit changes the hash, so its skills no
/// longer match.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillCache {
    pub skills: BTreeMap<String, Skill>,
}

impl SkillCache {
    pub fn key(desc_hash: u64, goal: &Goal) -> String {
        format!("{desc_hash:016x}:{}", serde_json::to_string(goal).unwrap_or_default())
    }

    pub fn get(&self, desc: &PhysicalBodyDesc, goal: &Goal) -> Option<&Skill> {
        self.skills.get(&Self::key(hash_json(desc), goal))
    }

    pub fn insert(&mut self, skill: Skill) {
        self.skills.insert(Self::key(skill.desc_hash, &skill.goal), skill);
    }

    /// Read a cache file; a missing file is an empty cache.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("bad skill cache {}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }
}

/// The body on flat ground, servos holding the rest pose with gravity feed-forward, after
/// `settle` seconds: the start of every rollout and of a playback.
pub fn settled_body(desc: &PhysicalBodyDesc, settle: f32) -> PhysicalBody {
    let root = Xf::from_t(Vec3::new(0.0, 0.01 - desc.lowest_point_y(), 0.0));
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, root);
    body.set_servos(true);
    body.set_gravity_compensation(1.0);
    for _ in 0..(settle / TICK_DT).round() as usize {
        body.step_tick();
    }
    body
}

/// Catmull-Rom interpolation through `0` at time 0 and `keys[k]` at `(k + 1) T / K`, held after
/// `T`.
fn keys_at(keys: &[Vec<Vec3>], duration: f32, t: f32) -> Vec<Vec3> {
    let kf = keys.len();
    let nj = keys.first().map(|k| k.len()).unwrap_or(0);
    if kf == 0 || t <= 0.0 {
        return vec![Vec3::ZERO; nj];
    }
    if t >= duration {
        return keys[kf - 1].clone();
    }
    // Knot i is 0 for i <= 0 and keys[min(i, K) - 1] otherwise.
    let knot = |i: isize, j: usize| -> Vec3 {
        if i <= 0 {
            Vec3::ZERO
        } else {
            keys[(i as usize).min(kf) - 1][j]
        }
    };
    let u = t / duration * kf as f32;
    let i = (u.floor() as isize).min(kf as isize - 1);
    let f = u - i as f32;
    let (f2, f3) = (f * f, f * f * f);
    (0..nj)
        .map(|j| {
            let (p0, p1, p2, p3) = (knot(i - 1, j), knot(i, j), knot(i + 1, j), knot(i + 2, j));
            (p1 * 2.0 + (p2 - p0) * f + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * f2 + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * f3) * 0.5
        })
        .collect()
}

// ------------------------------------------------------------------ parameterisation

struct AxialJoint {
    joint: usize,
    s: f32,
    /// Pitch, yaw and roll axes in the parent frame.
    axes: [Vec3; 3],
    swing: f32,
    twist: f32,
}

struct LimbJoint {
    joint: usize,
    axis: Vec3,
    swing: f32,
}

/// The mapping from search parameters to keyframe targets.
struct Layout {
    joints: usize,
    keyframes: usize,
    modes: usize,
    axial: Vec<AxialJoint>,
    /// Per limb group (a mirrored pair, or one chain), per depth, the joints moved together.
    limbs: Vec<Vec<Vec<LimbJoint>>>,
    dims: usize,
}

fn mode(m: usize, s: f32) -> f32 {
    match m {
        0 => 1.0,
        1 => 2.0 * s - 1.0,
        2 => (std::f32::consts::TAU * s).sin(),
        _ => (std::f32::consts::TAU * s).cos(),
    }
}

impl Layout {
    fn new(desc: &PhysicalBodyDesc, skeleton: &Skeleton, keyframes: usize, mirror: bool) -> Self {
        let nb = skeleton.bones.len();
        let mut chain_of = vec![None; nb];
        for (ci, c) in skeleton.chains.iter().enumerate() {
            for b in &c.bones {
                if (*b as usize) < nb && chain_of[*b as usize].is_none() {
                    chain_of[*b as usize] = Some(ci);
                }
            }
        }
        let parent_frame = |ji: usize, w: Vec3| desc.segments[desc.joints[ji].parent].rest.r.inverse() * w;
        let mut axial_ids: Vec<usize> = Vec::new();
        let mut limb_chains: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (ji, j) in desc.joints.iter().enumerate() {
            let bone = desc.segments[j.child].bone;
            match chain_of.get(bone).copied().flatten().map(|c| skeleton.chains[c].kind) {
                Some(ChainKind::Spine | ChainKind::Neck | ChainKind::Tail) => axial_ids.push(ji),
                Some(ChainKind::Leg | ChainKind::Arm) => limb_chains.entry(chain_of[bone].unwrap_or(0)).or_default().push(ji),
                Some(ChainKind::Ear) => {}
                None if skeleton.chains.is_empty() => axial_ids.push(ji),
                None => {}
            }
        }
        // Axial joints from head (s = 0) to tail (s = 1) along the model's forward axis.
        let z: Vec<f32> = axial_ids.iter().map(|ji| desc.segments[desc.joints[*ji].child].rest.t.z).collect();
        let (zmin, zmax) = z.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |a, v| (a.0.min(*v), a.1.max(*v)));
        let axial: Vec<AxialJoint> = axial_ids
            .iter()
            .zip(&z)
            .map(|(&ji, &zj)| {
                let j = &desc.joints[ji];
                let bone = (desc.segments[j.child].rest.r * Vec3::Y).normalize_or(Vec3::Z);
                let pitch = Vec3::Y.cross(bone).normalize_or(Vec3::X);
                let yaw = bone.cross(pitch).normalize_or(Vec3::Y);
                AxialJoint {
                    joint: ji,
                    s: if zmax > zmin { (zmax - zj) / (zmax - zmin) } else { 0.5 },
                    axes: [parent_frame(ji, pitch), parent_frame(ji, yaw), parent_frame(ji, bone)],
                    swing: j.swing,
                    twist: j.twist,
                }
            })
            .collect();
        // Limb groups: a left chain paired with the right chain of the same kind and order.
        let limb_joint = |ji: usize| LimbJoint { joint: ji, axis: parent_frame(ji, Vec3::X), swing: desc.joints[ji].swing };
        let depths = |c: &[usize]| -> Vec<Vec<LimbJoint>> { c.iter().take(LIMB_DEPTH).map(|ji| vec![limb_joint(*ji)]).collect() };
        let mut limbs: Vec<Vec<Vec<LimbJoint>>> = Vec::new();
        let mut used: Vec<usize> = Vec::new();
        for (&ci, joints) in &limb_chains {
            if used.contains(&ci) {
                continue;
            }
            used.push(ci);
            let c = &skeleton.chains[ci];
            let partner = if mirror && c.side == Side::Left {
                let order = skeleton.chains.iter().take(ci).filter(|o| o.kind == c.kind && o.side == Side::Left).count();
                limb_chains
                    .keys()
                    .copied()
                    .filter(|o| !used.contains(o) && skeleton.chains[*o].kind == c.kind && skeleton.chains[*o].side == Side::Right)
                    .find(|o| skeleton.chains.iter().take(*o).filter(|x| x.kind == c.kind && x.side == Side::Right).count() == order)
            } else {
                None
            };
            let mut group = depths(joints);
            if let Some(p) = partner {
                used.push(p);
                for (d, ji) in limb_chains[&p].iter().take(LIMB_DEPTH).enumerate() {
                    match group.get_mut(d) {
                        Some(g) => g.push(limb_joint(*ji)),
                        None => group.push(vec![limb_joint(*ji)]),
                    }
                }
            }
            limbs.push(group);
        }
        let modes = if limbs.is_empty() { 4 } else { 3 };
        let axial_dims = if axial.is_empty() { 0 } else { 3 * keyframes * modes };
        let limb_dims: usize = limbs.iter().map(|g| g.len() * keyframes).sum();
        Layout { joints: desc.joints.len(), keyframes, modes, axial, limbs, dims: axial_dims + limb_dims }
    }

    /// Keyframe targets (per keyframe, per joint, scaled axis in the parent frame).
    fn keys(&self, params: &[f32]) -> Vec<Vec<Vec3>> {
        let p = |i: usize| params.get(i).copied().unwrap_or(0.0).clamp(-PARAM_LIMIT, PARAM_LIMIT);
        let (kf, m) = (self.keyframes, self.modes);
        let axial_dims = if self.axial.is_empty() { 0 } else { 3 * kf * m };
        (0..kf)
            .map(|k| {
                let mut out = vec![Vec3::ZERO; self.joints];
                for aj in &self.axial {
                    let mut angle = [0.0f32; 3];
                    for (axis, a) in angle.iter_mut().enumerate() {
                        for mi in 0..m {
                            *a += p((axis * kf + k) * m + mi) * mode(mi, aj.s);
                        }
                        *a *= AXIAL_AMPLITUDE;
                    }
                    // Swing (pitch and yaw) within 90% of the cone, roll within 90% of the twist.
                    let sw = (angle[0] * angle[0] + angle[1] * angle[1]).sqrt();
                    let cap = 0.9 * aj.swing;
                    let k_sw = if sw > cap && sw > 0.0 { cap / sw } else { 1.0 };
                    let roll = angle[2].clamp(-0.9 * aj.twist, 0.9 * aj.twist);
                    out[aj.joint] = aj.axes[0] * (angle[0] * k_sw) + aj.axes[1] * (angle[1] * k_sw) + aj.axes[2] * roll;
                }
                let mut off = axial_dims;
                for group in &self.limbs {
                    for depth in group {
                        let a = p(off + k) * LIMB_AMPLITUDE;
                        for lj in depth {
                            out[lj.joint] = lj.axis * a.clamp(-0.9 * lj.swing, 0.9 * lj.swing);
                        }
                        off += kf;
                    }
                }
                out
            })
            .collect()
    }
}

// ------------------------------------------------------------------ rollouts and scores

#[derive(Default)]
struct Trajectory {
    rotation: f32,
    rotation_vec: Vec3,
    long_axis: Vec3,
    inverted_s: f32,
    apex: f32,
    airborne_s: f32,
    upright_s: f32,
    duration_s: f32,
    end_up: f32,
    end_speed: f32,
    peak_power: f32,
    reach_min: f32,
    reach_final: f32,
    external: u32,
}

/// Runs rollouts of one body from one settled start.
pub struct SkillLearner {
    desc: PhysicalBodyDesc,
    desc_hash: u64,
    goal: Goal,
    cfg: LearnConfig,
    layout: Layout,
    body: PhysicalBody,
    start: Vec<u8>,
    reach_segment: Option<usize>,
}

impl SkillLearner {
    pub fn new(desc: &PhysicalBodyDesc, skeleton: &Skeleton, goal: &Goal, cfg: &LearnConfig) -> Result<Self, String> {
        let reach_segment = match goal {
            Goal::Reach { segment, .. } => Some(desc.segments.iter().position(|s| &s.name == segment).ok_or_else(|| format!("no segment `{segment}`"))?),
            _ => None,
        };
        let layout = Layout::new(desc, skeleton, cfg.keyframes.max(1), goal.symmetric());
        if layout.dims == 0 {
            return Err("the body has no joints a skill can move".into());
        }
        let body = settled_body(desc, cfg.settle);
        let start = body.snapshot();
        Ok(Self { desc: desc.clone(), desc_hash: hash_json(desc), goal: goal.clone(), cfg: cfg.clone(), layout, body, start, reach_segment })
    }

    /// Number of search parameters.
    pub fn dims(&self) -> usize {
        self.layout.dims
    }

    /// Keyframe targets for parameters.
    pub fn keys(&self, params: &[f32]) -> Vec<Vec<Vec3>> {
        self.layout.keys(params)
    }

    /// Score and achievement of the rollout of `keys` from the settled start.
    pub fn evaluate_keys(&mut self, keys: &[Vec<Vec3>]) -> Result<(f32, Achievement), String> {
        let tr = self.rollout(keys)?;
        Ok(self.score(&tr))
    }

    /// Score and achievement of parameters.
    pub fn evaluate(&mut self, params: &[f32]) -> Result<(f32, Achievement), String> {
        let keys = self.layout.keys(params);
        self.evaluate_keys(&keys)
    }

    /// Score and achievement of a learnt skill played from the settled start.
    pub fn replay(&mut self, skill: &Skill) -> Result<(f32, Achievement), String> {
        self.evaluate_keys(&skill.keys)
    }

    fn rollout(&mut self, keys: &[Vec<Vec3>]) -> Result<Trajectory, String> {
        self.body.restore(&self.start)?;
        let ns = self.desc.segments.len();
        let all = vec![true; ns];
        let ticks = ((self.cfg.duration + self.cfg.tail) / TICK_DT).round() as usize;
        let com0 = self.body.center_of_mass();
        let fwd = self.body.root_transform().r * Vec3::Z;
        let mut tr = Trajectory {
            long_axis: Vec3::new(fwd.x, 0.0, fwd.z).normalize_or(Vec3::Z),
            reach_min: f32::INFINITY,
            duration_s: ticks as f32 * TICK_DT,
            ..Default::default()
        };
        let mut turned = Vec3::ZERO;
        for tick in 0..ticks {
            let t = tick as f32 * TICK_DT;
            let targets: Vec<Quat> = keys_at(keys, self.cfg.duration, t).into_iter().map(Quat::from_scaled_axis).collect();
            self.body.set_targets(&targets)?;
            self.body.step_tick();
            if !self.body.is_finite() {
                return Err(format!("the rollout became non-finite at tick {tick}"));
            }
            let d = self.body.diagnostics();
            tr.peak_power = tr.peak_power.max(d.servo_positive_power);
            tr.external += d.servo_external_forces;
            // Rotation of the trunk (the whole body's mean angular velocity, from its angular
            // momentum) about horizontal axes, accumulated so that a full turn reads 360 degrees.
            let (_, omega) = self.body.group_motion(&all);
            turned += Vec3::new(omega.x, 0.0, omega.z) * TICK_DT;
            if turned.length() > tr.rotation {
                tr.rotation = turned.length();
                tr.rotation_vec = turned;
            }
            let up = self.mean_up();
            if up.y < 0.0 {
                tr.inverted_s += TICK_DT;
            }
            if up.y > 30f32.to_radians().cos() {
                tr.upright_s += TICK_DT;
            }
            let com = self.body.center_of_mass();
            tr.apex = tr.apex.max(com.y - com0.y);
            let grounded = self.body.contacts().iter().any(|c| c.other.is_none() && (c.impulse > 0.0 || c.depth < 0.003));
            if !grounded {
                tr.airborne_s += TICK_DT;
            }
            if let (Some(seg), Goal::Reach { point, .. }) = (self.reach_segment, &self.goal) {
                let p = self.body.segment_world(seg).point(self.desc.segments[seg].com);
                let dist = (p - *point).length();
                tr.reach_min = tr.reach_min.min(dist);
                tr.reach_final = dist;
            }
            tr.end_up = up.y;
        }
        tr.end_speed = self.body.max_segment_speed();
        Ok(tr)
    }

    /// The body's mass-weighted mean up-vector: every segment's rest up direction carried by its
    /// current rotation.
    fn mean_up(&self) -> Vec3 {
        let mut up = Vec3::ZERO;
        for (i, s) in self.desc.segments.iter().enumerate() {
            up += (self.body.segment_world(i).r * s.rest.r.inverse() * Vec3::Y) * s.mass;
        }
        up.normalize_or(Vec3::Y)
    }

    fn score(&self, tr: &Trajectory) -> (f32, Achievement) {
        let extent = self.desc.extent().max(1e-3);
        let along = if tr.rotation > 1e-6 { (tr.rotation_vec / tr.rotation).dot(tr.long_axis).abs() } else { 0.0 };
        let axis = if along > 0.8 {
            "long axis"
        } else if along < 0.4 {
            "lateral axis"
        } else {
            "oblique axis"
        };
        let ended = if tr.end_up > 0.7 {
            "upright"
        } else if tr.end_up < 0.0 {
            "belly-up"
        } else {
            "on its side"
        };
        let mut a = Achievement {
            summary: String::new(),
            rotation_deg: tr.rotation.to_degrees(),
            rotation_axis: axis.to_string(),
            inverted: tr.inverted_s > 0.0,
            inverted_s: tr.inverted_s,
            apex_m: tr.apex,
            airborne: tr.airborne_s > 0.0,
            airborne_s: tr.airborne_s,
            upright_s: tr.upright_s,
            duration_s: tr.duration_s,
            ended: ended.to_string(),
            end_speed: tr.end_speed,
            peak_power_w: tr.peak_power,
            reach_min_m: None,
            reach_final_m: None,
        };
        let inverted = if a.inverted { format!("inverted for {:.2} s", a.inverted_s) } else { "never inverted".to_string() };
        let airborne = if a.airborne { format!("airborne for {:.2} s", a.airborne_s) } else { "never airborne".to_string() };
        let common = format!(
            "turned {:.0}° about the {axis}, {inverted}, COM rose {:.3} m, {airborne}, ended {ended} (fastest segment {:.2} m/s), peak power {:.1} W",
            a.rotation_deg, a.apex_m, a.end_speed, a.peak_power_w
        );
        let score = match &self.goal {
            Goal::Flip => {
                // Half-turns of rotation, a bonus for inverting and for the time inverted, the
                // apex in body lengths, and a landing (upright, then also still) that only counts
                // in proportion to how far the body turned.
                let half_turns = tr.rotation / std::f32::consts::PI;
                let inverted = if a.inverted { 0.5 + tr.inverted_s } else { 0.0 };
                let apex = 2.0 * tr.apex.max(0.0) / extent;
                let landing = if tr.end_up > 0.7 { (if tr.end_speed < 0.2 { 0.5 } else { 0.25 }) * half_turns.min(2.0) * 0.5 } else { 0.0 };
                a.summary = common;
                half_turns + inverted + apex + landing
            }
            Goal::Stand => {
                a.summary = format!("upright for {:.2} s of {:.2} s; {common}", tr.upright_s, tr.duration_s);
                tr.upright_s / tr.duration_s.max(1e-6)
            }
            Goal::Reach { segment, .. } => {
                a.reach_min_m = Some(tr.reach_min);
                a.reach_final_m = Some(tr.reach_final);
                a.summary = format!("`{segment}` came within {:.3} m of the point and ended {:.3} m from it; {common}", tr.reach_min, tr.reach_final);
                -(0.5 * tr.reach_min + 0.5 * tr.reach_final) / extent
            }
        };
        if tr.external > 0 {
            // Never happens (the servos only make torque pairs); a skill that needed one is void.
            return (f32::NEG_INFINITY, a);
        }
        (score, a)
    }

    /// Search with CMA-ES for the parameters that score highest. The rest pose is evaluated
    /// first; the best rollout seen (never worse than rest) becomes the skill.
    pub fn learn(&mut self) -> Result<Skill, String> {
        let n = self.layout.dims;
        let (rest_score, rest_ach) = self.evaluate(&vec![0.0; n])?;
        let mut best = (vec![0.0f32; n], rest_score, rest_ach);
        let mut evaluations = 1usize;
        let lambda = if self.cfg.population >= 4 { self.cfg.population } else { 4 + (3.0 * (n as f64).ln()).floor() as usize };
        let mut es = Cmaes::new(n, lambda, self.cfg.sigma as f64, Rng::fork(self.cfg.seed, "skill.cmaes"));
        let generations = (self.cfg.budget.saturating_sub(1) / lambda).max(1);
        for _ in 0..generations {
            let pop = es.ask();
            let mut scores = Vec::with_capacity(pop.len());
            for x in &pop {
                let params: Vec<f32> = x.iter().map(|v| *v as f32).collect();
                let (s, ach) = self.evaluate(&params)?;
                evaluations += 1;
                if s > best.1 {
                    best = (params, s, ach);
                }
                scores.push(s as f64);
            }
            es.tell(&pop, &scores);
        }
        let keys = self.layout.keys(&best.0);
        Ok(Skill {
            goal: self.goal.clone(),
            seed: self.cfg.seed,
            budget: self.cfg.budget,
            evaluations,
            desc_hash: self.desc_hash,
            keyframes: self.layout.keyframes,
            duration: self.cfg.duration,
            tail: self.cfg.tail,
            settle: self.cfg.settle,
            params: best.0,
            score: best.1,
            achievement: best.2,
            rest_score,
            keys,
        })
    }
}

/// Learn a skill for `goal` (see [`SkillLearner::learn`]).
pub fn learn(desc: &PhysicalBodyDesc, skeleton: &Skeleton, goal: &Goal, cfg: &LearnConfig) -> Result<Skill, String> {
    SkillLearner::new(desc, skeleton, goal, cfg)?.learn()
}

// ------------------------------------------------------------------ CMA-ES

/// Deterministic (mu/mu_w, lambda) CMA-ES (Hansen's tutorial formulation), maximising.
struct Cmaes {
    n: usize,
    lambda: usize,
    mu: usize,
    weights: Vec<f64>,
    mueff: f64,
    cs: f64,
    ds: f64,
    cc: f64,
    c1: f64,
    cmu: f64,
    chin: f64,
    mean: Vec<f64>,
    sigma: f64,
    /// Covariance (row-major), its eigenvectors (columns of `b`) and the square roots of its
    /// eigenvalues.
    c: Vec<f64>,
    b: Vec<f64>,
    d: Vec<f64>,
    ps: Vec<f64>,
    pc: Vec<f64>,
    generation: usize,
    rng: Rng,
}

impl Cmaes {
    fn new(n: usize, lambda: usize, sigma: f64, rng: Rng) -> Self {
        let nf = n as f64;
        let mu = lambda / 2;
        let raw: Vec<f64> = (0..mu).map(|i| ((mu as f64) + 0.5).ln() - ((i + 1) as f64).ln()).collect();
        let sum: f64 = raw.iter().sum();
        let weights: Vec<f64> = raw.iter().map(|w| w / sum).collect();
        let mueff = 1.0 / weights.iter().map(|w| w * w).sum::<f64>();
        let cs = (mueff + 2.0) / (nf + mueff + 5.0);
        let ds = 1.0 + 2.0 * (((mueff - 1.0) / (nf + 1.0)).sqrt() - 1.0).max(0.0) + cs;
        let cc = (4.0 + mueff / nf) / (nf + 4.0 + 2.0 * mueff / nf);
        let c1 = 2.0 / ((nf + 1.3).powi(2) + mueff);
        let cmu = (1.0 - c1).min(2.0 * (mueff - 2.0 + 1.0 / mueff) / ((nf + 2.0).powi(2) + mueff));
        let chin = nf.sqrt() * (1.0 - 1.0 / (4.0 * nf) + 1.0 / (21.0 * nf * nf));
        let mut c = vec![0.0; n * n];
        let mut b = vec![0.0; n * n];
        for i in 0..n {
            c[i * n + i] = 1.0;
            b[i * n + i] = 1.0;
        }
        Self {
            n,
            lambda,
            mu,
            weights,
            mueff,
            cs,
            ds,
            cc,
            c1,
            cmu,
            chin,
            mean: vec![0.0; n],
            sigma,
            c,
            b,
            d: vec![1.0; n],
            ps: vec![0.0; n],
            pc: vec![0.0; n],
            generation: 0,
            rng,
        }
    }

    /// A standard normal sample (Box-Muller).
    fn gauss(&mut self) -> f64 {
        let u1 = (self.rng.f32() as f64 + 1.0 / (1u64 << 25) as f64).min(1.0);
        let u2 = self.rng.f32() as f64;
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }

    fn ask(&mut self) -> Vec<Vec<f64>> {
        let n = self.n;
        (0..self.lambda)
            .map(|_| {
                let z: Vec<f64> = (0..n).map(|_| self.gauss()).collect();
                let dz: Vec<f64> = (0..n).map(|i| self.d[i] * z[i]).collect();
                (0..n).map(|i| self.mean[i] + self.sigma * (0..n).map(|k| self.b[i * n + k] * dz[k]).sum::<f64>()).collect()
            })
            .collect()
    }

    #[allow(clippy::needless_range_loop)]
    fn tell(&mut self, xs: &[Vec<f64>], scores: &[f64]) {
        let n = self.n;
        let mut order: Vec<usize> = (0..xs.len()).collect();
        // Best first; ties broken by index so the ranking is deterministic.
        order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]).then(a.cmp(b)));
        let old = self.mean.clone();
        let ys: Vec<Vec<f64>> = order.iter().take(self.mu).map(|i| (0..n).map(|k| (xs[*i][k] - old[k]) / self.sigma).collect()).collect();
        let mut yw = vec![0.0; n];
        for (w, y) in self.weights.iter().zip(&ys) {
            for k in 0..n {
                yw[k] += w * y[k];
            }
        }
        for k in 0..n {
            self.mean[k] = old[k] + self.sigma * yw[k];
        }
        // C^-1/2 yw = B D^-1 B^T yw.
        let bt_yw: Vec<f64> = (0..n).map(|j| (0..n).map(|i| self.b[i * n + j] * yw[i]).sum::<f64>() / self.d[j].max(1e-300)).collect();
        let cinv_yw: Vec<f64> = (0..n).map(|i| (0..n).map(|j| self.b[i * n + j] * bt_yw[j]).sum()).collect();
        let a = (self.cs * (2.0 - self.cs) * self.mueff).sqrt();
        for k in 0..n {
            self.ps[k] = (1.0 - self.cs) * self.ps[k] + a * cinv_yw[k];
        }
        let ps_norm = self.ps.iter().map(|v| v * v).sum::<f64>().sqrt();
        let gen = (self.generation + 1) as f64;
        let hsig = ps_norm / (1.0 - (1.0 - self.cs).powf(2.0 * gen)).sqrt() < (1.4 + 2.0 / (n as f64 + 1.0)) * self.chin;
        let hs = if hsig { 1.0 } else { 0.0 };
        let ac = (self.cc * (2.0 - self.cc) * self.mueff).sqrt();
        for k in 0..n {
            self.pc[k] = (1.0 - self.cc) * self.pc[k] + hs * ac * yw[k];
        }
        let keep = 1.0 - self.c1 - self.cmu + (1.0 - hs) * self.c1 * self.cc * (2.0 - self.cc);
        for i in 0..n {
            for j in 0..n {
                let rank_mu: f64 = self.weights.iter().zip(&ys).map(|(w, y)| w * y[i] * y[j]).sum();
                self.c[i * n + j] = keep * self.c[i * n + j] + self.c1 * self.pc[i] * self.pc[j] + self.cmu * rank_mu;
            }
        }
        self.sigma *= ((self.cs / self.ds) * (ps_norm / self.chin - 1.0)).exp();
        self.sigma = self.sigma.clamp(1e-6, 10.0);
        self.generation += 1;
        let (vals, vecs) = jacobi_eigen(&self.c, n);
        self.d = vals.iter().map(|v| v.max(1e-20).sqrt()).collect();
        self.b = vecs;
    }
}

/// Eigen-decomposition of a symmetric `n x n` matrix (row-major) by cyclic Jacobi rotations:
/// the eigenvalues and the eigenvectors as the columns of a row-major matrix.
#[allow(clippy::needless_range_loop)]
fn jacobi_eigen(m: &[f64], n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut a = m.to_vec();
    // Symmetrise against rounding.
    for i in 0..n {
        for j in (i + 1)..n {
            let s = 0.5 * (a[i * n + j] + a[j * n + i]);
            a[i * n + j] = s;
            a[j * n + i] = s;
        }
    }
    let mut v = vec![0.0; n * n];
    for i in 0..n {
        v[i * n + i] = 1.0;
    }
    let scale: f64 = (0..n).map(|i| a[i * n + i].abs()).sum::<f64>().max(1e-300);
    for _ in 0..64 {
        let off: f64 = (0..n).flat_map(|i| ((i + 1)..n).map(move |j| (i, j))).map(|(i, j)| a[i * n + j] * a[i * n + j]).sum();
        if off.sqrt() < 1e-14 * scale {
            break;
        }
        for p in 0..n {
            for q in (p + 1)..n {
                let apq = a[p * n + q];
                if apq.abs() < 1e-300 {
                    continue;
                }
                let theta = (a[q * n + q] - a[p * n + p]) / (2.0 * apq);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..n {
                    let (akp, akq) = (a[k * n + p], a[k * n + q]);
                    a[k * n + p] = c * akp - s * akq;
                    a[k * n + q] = s * akp + c * akq;
                }
                for k in 0..n {
                    let (apk, aqk) = (a[p * n + k], a[q * n + k]);
                    a[p * n + k] = c * apk - s * aqk;
                    a[q * n + k] = s * apk + c * aqk;
                }
                for k in 0..n {
                    let (vkp, vkq) = (v[k * n + p], v[k * n + q]);
                    v[k * n + p] = c * vkp - s * vkq;
                    v[k * n + q] = s * vkp + c * vkq;
                }
            }
        }
    }
    ((0..n).map(|i| a[i * n + i]).collect(), v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jacobi_reconstructs_a_symmetric_matrix() {
        let m = vec![4.0, 1.0, 0.5, 1.0, 3.0, 0.2, 0.5, 0.2, 2.0];
        let (vals, vecs) = jacobi_eigen(&m, 3);
        for i in 0..3 {
            for j in 0..3 {
                let r: f64 = (0..3).map(|k| vecs[i * 3 + k] * vals[k] * vecs[j * 3 + k]).sum();
                assert!((r - m[i * 3 + j]).abs() < 1e-9, "entry ({i},{j}) is {r}, expected {}", m[i * 3 + j]);
            }
        }
    }

    #[test]
    fn spline_starts_at_rest_passes_the_keyframes_and_holds() {
        let keys = vec![vec![Vec3::new(1.0, 0.0, 0.0)], vec![Vec3::new(0.0, 2.0, 0.0)]];
        assert_eq!(keys_at(&keys, 2.0, 0.0)[0], Vec3::ZERO);
        assert!((keys_at(&keys, 2.0, 1.0)[0] - keys[0][0]).length() < 1e-6);
        assert!((keys_at(&keys, 2.0, 2.0)[0] - keys[1][0]).length() < 1e-6);
        assert!((keys_at(&keys, 2.0, 5.0)[0] - keys[1][0]).length() < 1e-6);
    }
}
