//! The life layer: attention and gaze, a small internal state, and the face that state produces.
//!
//! Three small layers, each generic over the body:
//!
//! 1. [`attention`]: what the creature looks at (points of interest, where it is heading,
//!    glances), fixations held in the world between ballistic saccades, the eyes leading the head
//!    on large shifts, and blinks from a renewal process.
//! 2. [`state`]: arousal, comfort, fatigue and curiosity, from body effort, the creature's
//!    condition, its personality and what it attends to; a named emotion is a bias on it.
//! 3. [`face`]: continuous mappings from that state to the lids, brows, ears and jaw.
//!
//! Everything is a pure function of the request and of time: events come from a seeded schedule
//! laid out in independent blocks (live evaluation) or wrapped on the loop (baked clips).

mod attention;
mod face;
mod state;

pub(crate) use attention::Kind;
pub(crate) use face::Face;
pub(crate) use state::State;

use crate::channels::{side_x, Channels};
use crate::emotion::{deg_rad, frac_rad, mirror, range, side_of, Active, FaceTargets};
use crate::gait::Gait;
use crate::model::{Model, DEG};
use crate::params::P;
use crate::pose::{Built, LookState};
use attention::{Eyes, Fixation, Setup};
use glam::{Mat3, Mat4, Vec2, Vec3};
use state::{Impulse, Situation};
use std::collections::BTreeMap;
use std::f32::consts::TAU;
use thrum_gen_core::{AnimationRequest, Side};

/// How the layer's events are laid out in time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Clock {
    /// Live evaluation: a long, non-repeating schedule.
    Live,
    /// A baked looping clip of this period (s): the schedule wraps so the loop closes exactly.
    Loop(f32),
}

impl Clock {
    /// A frequency rounded to whole cycles of the loop, so a periodic term closes the loop.
    fn hz(self, hz: f32) -> f32 {
        match self {
            Clock::Loop(p) if p > 1e-3 => (hz * p).round().max(1.0) / p,
            _ => hz,
        }
    }
}

pub(crate) mod rng {
    /// A small deterministic generator (splitmix64): identical on every machine.
    pub(crate) struct Rng(u64);

    pub(crate) fn mix(mut x: u64) -> u64 {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }

    impl Rng {
        pub fn new(seed: u64, stream: u64) -> Rng {
            Rng(mix(seed ^ mix(stream)))
        }
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            mix(self.0)
        }
        /// Uniform in `[0, 1)`.
        pub fn unit(&mut self) -> f32 {
            (self.next() >> 40) as f32 / (1u64 << 24) as f32
        }
        pub fn range(&mut self, a: f32, b: f32) -> f32 {
            a + (b - a) * self.unit()
        }
        /// Log-normal with the given mean and log-standard deviation.
        pub fn lognormal(&mut self, mean: f32, sigma: f32) -> f32 {
            let u1 = self.unit().max(1e-7);
            let u2 = self.unit();
            let z = (-2.0 * u1.ln()).sqrt() * (std::f32::consts::TAU * u2).cos();
            mean * (sigma * z - 0.5 * sigma * sigma).exp()
        }
    }
}
use rng::{mix, Rng};

const STREAM_FIX: u64 = 1;
const STREAM_BLINK: u64 = 2;
const STREAM_DRIFT: u64 = 3;

/// The layer for one request.
pub(crate) struct Life<'a> {
    p: &'a P,
    clock: Clock,
    seed: u64,
    pub eyes: Eyes,
    situation: Situation,
    base: State,
    speed: f32,
    omega: f32,
    reach: f32,
    pois: &'a [thrum_gen_core::PointOfInterest],
    blink_rate: f32,
    blink_dur: f32,
    /// Fixational drift: frequencies (Hz) and phases.
    drift: [(f32, f32); 2],
}

/// What the layer asks of the pose at one time.
pub(crate) struct Frame {
    pub face: Face,
    /// Scheduled head turn (yaw, pitch up), radians.
    pub head: Vec2,
    /// Ear swivel toward the attended direction (rad, positive toward the creature's left).
    pub ears: f32,
    /// Aim point (model space) of each eye control and whether that eye fixates the target.
    pub eyes: Vec<(Vec3, bool)>,
    /// Lid closure of a blink, `0..1`.
    pub blink: f32,
    /// Phase (rad) of panting.
    pub pant_phase: f32,
}

/// Animations the layer runs on: everything but the bind pose and the static stance.
pub(crate) fn runs_on(animation: &str) -> bool {
    !matches!(animation, "bind" | "stance")
}

fn hash_request(p: &P, request: &AnimationRequest) -> u64 {
    let mut h = mix(u64::from(p.seed_raw.to_bits()));
    let mut eat = |v: u64| h = mix(h ^ v);
    for b in request.animation.bytes() {
        eat(u64::from(b));
    }
    eat(u64::from(request.speed.unwrap_or(-1.0).to_bits()));
    eat(u64::from(request.turn.to_bits()));
    for q in &request.points_of_interest {
        for v in q.position {
            eat(u64::from(v.to_bits()));
        }
        eat(u64::from(q.salience.to_bits()));
    }
    h
}

fn eyes_of(m: &Model) -> Option<Eyes> {
    let skull = m.skull;
    if m.controls.eyes.is_empty() && skull.is_none() {
        return None;
    }
    let pos: Vec<Vec3> = m.controls.eyes.iter().map(|c| m.bind_wp[c.bone]).collect();
    let rest: Vec<Vec3> = m.controls.eyes.iter().map(|c| (m.bind_wq[c.bone] * Vec3::Y).normalize()).collect();
    let range = m
        .controls
        .eyes
        .iter()
        .map(|c| {
            let j = &m.rig.bones[c.bone].joint;
            [j.min_deg[0], j.max_deg[0], j.min_deg[2], j.max_deg[2]].iter().map(|v| v.abs()).fold(f32::MAX, f32::min)
        })
        .fold(f32::MAX, f32::min);
    let range = if range == f32::MAX { 0.0 } else { range.to_radians() };
    let skull_fwd = skull.map_or(Vec3::Z, |s| (m.bind_wq[s] * Vec3::Y).normalize());
    let centre = if pos.is_empty() {
        let s = skull.unwrap_or(0);
        m.bind_wp[s] + skull_fwd * m.rig.bones[s].length
    } else {
        pos.iter().copied().sum::<Vec3>() / pos.len() as f32
    };
    let axis = rest.iter().copied().sum::<Vec3>().try_normalize().unwrap_or(skull_fwd);
    let spread = rest.iter().flat_map(|a| rest.iter().map(move |b| a.angle_between(*b))).fold(0.0, f32::max);
    let binocular = rest.len() <= 1 || spread <= 2.0 * 0.9 * range;
    let overlap = (0.9 * range - 0.5 * spread).max(0.0);
    Some(Eyes { pos, rest, range, centre, axis, binocular, overlap })
}

/// Body effort `0..1` of an animation: a walk about 0.3, a trot 0.55, a run 0.85, scaled by the
/// speed relative to the natural speed; standing near zero.
fn effort_of(animation: &str, gait: Option<&Gait>, natural_speed: f32) -> f32 {
    match (gait, animation) {
        (Some(g), _) => {
            let base = match g.kind {
                crate::gait::Kind::Walk => 0.3,
                crate::gait::Kind::Trot => 0.55,
                crate::gait::Kind::Run => 0.85,
            };
            let r = if natural_speed > 1e-4 { (g.speed / natural_speed).clamp(0.2, 3.0) } else { 1.0 };
            (base * r.powf(1.5)).clamp(0.0, 1.0)
        }
        (None, "express") => 0.2,
        (None, "sit") => 0.04,
        (None, "rest") => 0.0,
        _ => 0.08,
    }
}

impl<'a> Life<'a> {
    /// The layer for a request, or `None` for a body with neither a skull nor eyes.
    pub fn new(
        m: &Model,
        p: &'a P,
        request: &'a AnimationRequest,
        gait: Option<&Gait>,
        natural_speed: f32,
        emotion: Option<&Active>,
        clock: Clock,
    ) -> Option<Life<'a>> {
        let eyes = eyes_of(m)?;
        let effort = effort_of(&request.animation, gait, natural_speed);
        let situation = Situation { effort };
        let (name, w) = match (emotion, &request.emotion) {
            (Some(a), Some(e)) => (e.name.as_str(), a.i.min(1.0)),
            _ => ("neutral", 0.0),
        };
        let base = state::set_point(p, &situation, state::emotion_bias(name, w));
        let (zmin, zmax) = m.bind_wp.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v.z), b.max(v.z)));
        let body_len = (zmax - zmin).max(0.2);
        let (speed, omega) = gait.map_or((0.0, 0.0), |g| (g.speed, g.omega));
        let mut rate = 0.25 * (1.0 + base.fatigue) * (1.0 - 0.6 * (base.arousal - 0.35)) * (1.0 + 0.3 * (0.5 - p.calm));
        let mut dur = 0.18 * (1.0 + 0.7 * base.fatigue);
        if let Some(a) = emotion {
            rate *= (a.spec.blink_rate / 0.25).max(0.05).powf(w);
            dur *= (a.spec.blink_s / 0.18).max(0.1).powf(w);
        }
        let seed = hash_request(p, request);
        let mut r = Rng::new(seed, STREAM_DRIFT);
        let drift = [(r.range(0.4, 1.1), r.range(0.0, TAU)), (r.range(0.4, 1.1), r.range(0.0, TAU))];
        Some(Life {
            p,
            clock,
            seed,
            eyes,
            situation,
            base,
            speed,
            omega,
            reach: (3.0 * body_len).clamp(0.8, 15.0),
            pois: &request.points_of_interest,
            blink_rate: rate.clamp(0.05, 1.2),
            blink_dur: dur.clamp(0.1, 0.5),
            drift,
        })
    }

    fn setup(&self) -> Setup<'_> {
        let s = self.base;
        Setup {
            eyes: &self.eyes,
            pois: self.pois,
            speed: self.speed,
            omega: self.omega,
            reach: self.reach,
            fixation: (0.8 * (1.0 + 0.9 * (self.p.calm - 0.5)) * (1.0 - 0.5 * (s.arousal - 0.35)) * (1.0 + 0.6 * s.fatigue)).clamp(0.3, 2.5),
            glance: (0.12 + 0.4 * s.curiosity) * (1.0 - 0.5 * self.situation.effort),
            amplitude: 0.6 + 0.8 * s.curiosity,
            habituation: 2.0 * (1.0 + s.curiosity),
        }
    }

    /// The fixations of block `b` (live) or of the loop.
    fn block(&self, b: i64) -> Vec<Fixation> {
        let setup = self.setup();
        match self.clock {
            Clock::Loop(period) => setup.block(Rng::new(self.seed, STREAM_FIX), 0.0, period),
            Clock::Live => {
                let start = b as f32 * attention::BLOCK;
                setup.block(Rng::new(self.seed, STREAM_FIX ^ mix(b as u64)), start, start + attention::BLOCK)
            }
        }
    }

    /// Local time (wrapped on a loop), the current block, and the fixation before it.
    fn blocks(&self, t: f32) -> (f32, i64, Vec<Fixation>, Option<Fixation>, Vec<Fixation>) {
        match self.clock {
            Clock::Loop(period) => {
                let list = self.block(0);
                let before = list.last().cloned();
                (t.rem_euclid(period), 0, list, before, Vec::new())
            }
            Clock::Live => {
                let b = (t / attention::BLOCK).floor() as i64;
                let list = self.block(b);
                let prev_list = if b != 0 { self.block(b - 1) } else { Vec::new() };
                let before = prev_list.last().cloned();
                (t, b, list, before, prev_list)
            }
        }
    }

    fn drift(&self, t: f32) -> Vec2 {
        let [(f1, p1), (f2, p2)] = self.drift;
        Vec2::new(0.004 * (TAU * self.clock.hz(f1) * t + p1).sin(), 0.003 * (TAU * self.clock.hz(f2) * t + p2).sin())
    }

    /// The internal state at `t`.
    pub fn state_at(&self, t: f32) -> State {
        let (tt, _, list, _, prev_list) = self.blocks(t);
        let impulses: Vec<Impulse> = prev_list.iter().chain(list.iter()).filter(|f| f.drive > 0.0).map(|f| Impulse { time: f.start, drive: f.drive }).collect();
        state::at(self.p, &self.situation, self.base, &impulses, tt, self.clock)
    }

    /// The layer at time `t`. `forced` is a target the request imposes (`look_at`, or the `look`
    /// scan): it replaces the schedule, and the head is left to the caller.
    pub fn frame(&self, t: f32, forced: Option<Vec3>) -> Frame {
        let (tt, b, list, before, prev_list) = self.blocks(t);
        let impulses: Vec<Impulse> = prev_list.iter().chain(list.iter()).filter(|f| f.drive > 0.0).map(|f| Impulse { time: f.start, drive: f.drive }).collect();
        let st = state::at(self.p, &self.situation, self.base, &impulses, tt, self.clock);
        let d = self.drift(tt);
        let jitter = |pt: Vec3, from: Vec3| {
            let dist = (pt - from).length();
            pt + Vec3::new(d.x, d.y, 0.0) * dist
        };

        // Shifts (time, amplitude) for gaze-evoked blinks, the first joined to its predecessor.
        let mut shifts = Vec::new();
        for (k, f) in list.iter().enumerate() {
            let prev = if k > 0 { Some(&list[k - 1]) } else { before.as_ref() };
            if let Some(pv) = prev {
                let c = self.eyes.centre;
                shifts.push((f.start, (pv.target - c).angle_between(f.target - c).to_degrees()));
            }
        }
        let (bs, be) = match self.clock {
            Clock::Loop(period) => (0.0, period),
            Clock::Live => (b as f32 * attention::BLOCK, (b + 1) as f32 * attention::BLOCK),
        };
        let blink_list = attention::blinks(
            Rng::new(self.seed, STREAM_BLINK ^ mix(b as u64)),
            bs,
            be,
            self.blink_rate,
            self.blink_dur,
            if forced.is_some() { &[] } else { &shifts },
            self.clock,
        );
        let blink = attention::closure(&blink_list, tt);
        let face = face::from_state(st, self.situation.effort);
        let pant_phase = TAU * self.clock.hz(2.6) * tt;

        if let Some(target) = forced {
            let eyes = (0..self.eyes.pos.len())
                .map(|e| {
                    let (pt, att) = self.eyes.point(e, target, Kind::Forced, Vec2::ZERO);
                    (jitter(pt, self.eyes.pos[e]), att)
                })
                .collect();
            let dir = target - self.eyes.centre;
            let ears = (0.5 * dir.x.atan2(dir.z)).clamp(-0.44, 0.44);
            return Frame { face, head: Vec2::ZERO, ears, eyes, blink, pant_phase };
        }

        let w = attention::window(&list, before.as_ref(), tt);
        let head = attention::head_at(&w, tt);
        let ears = attention::ears_at(&w, tt);
        let (s, _) = attention::saccade_at(&w, &self.eyes, tt);
        let eyes = (0..self.eyes.pos.len())
            .map(|e| {
                let (a, att_a) = self.eyes.point(e, w.prev.target, w.prev.kind, w.prev.head);
                let (c, att_c) = self.eyes.point(e, w.cur.target, w.cur.kind, w.cur.head);
                let pt = attention::blend_point(self.eyes.pos[e], a, c, s);
                (jitter(pt, self.eyes.pos[e]), if s < 0.5 { att_a } else { att_c })
            })
            .collect();
        Frame { face, head, ears, eyes, blink, pant_phase }
    }
}

/// The world matrices of a built pose, as the skin will use them: squash and stretch on the neck
/// scales and shears everything below it, so an eye is aimed through these, not through the
/// rotations alone.
pub(crate) fn skin_matrices(m: &Model, built: &Built) -> Vec<Mat4> {
    let pose = thrum_gen_core::Pose { locals: built.locals.clone(), morphs: BTreeMap::new() };
    thrum_gen_rig::world_matrices(m.rig, &pose).iter().map(Mat4::from_cols_array).collect()
}

/// The linear map that carries an eye control's local frame (before its own rotation) to the
/// world, and the eye's position.
fn eye_frame(m: &Model, mats: &[Mat4], bone: usize) -> Option<(Mat3, Vec3)> {
    let parent = m.parent[bone]?;
    let a = Mat3::from_mat4(mats[parent]) * Mat3::from_quat(m.bind_q[bone]);
    Some((a, mats[bone].transform_point3(Vec3::ZERO)))
}

/// Euler angles `(x, z)` (rad) that turn an eye control's gaze (local +Y) onto `point` as
/// skinned. `Rx(a) * Rz(c)` carries +Y to `(-sin c, cos c cos a, cos c sin a)`.
pub(crate) fn eye_angles(m: &Model, mats: &[Mat4], bone: usize, point: Vec3) -> Option<(f32, f32)> {
    let (a, pos) = eye_frame(m, mats, bone)?;
    let dir = (point - pos).try_normalize()?;
    let d = (a.inverse() * dir).try_normalize()?;
    let cz = -d.x.clamp(-1.0, 1.0).asin();
    let ax = if d.y.abs() + d.z.abs() > 1e-6 { d.z.atan2(d.y) } else { 0.0 };
    Some((ax, cz))
}

/// The world direction of an eye control's skinned gaze for Euler angles `(x, z)`.
pub(crate) fn eye_direction(m: &Model, mats: &[Mat4], bone: usize, ax: f32, cz: f32) -> Option<Vec3> {
    let (a, _) = eye_frame(m, mats, bone)?;
    (a * (glam::Quat::from_rotation_x(ax) * glam::Quat::from_rotation_z(cz) * Vec3::Y)).try_normalize()
}

/// Yaw and elevation of a direction (rad).
pub(crate) fn yaw_elev(v: Vec3) -> Vec2 {
    Vec2::new(v.x.atan2(v.z), v.y.clamp(-1.0, 1.0).asin())
}

impl Life<'_> {
    /// Look-ahead distance (m): a few body lengths.
    pub fn reach(&self) -> f32 {
        self.reach
    }
}

/// Fraction of a control's range in degrees: positive fractions of the positive limit.
fn frac_deg(m: &Model, bone: usize, axis: usize, f: f32) -> f32 {
    let (lo, hi) = range(m, bone, axis);
    if f >= 0.0 {
        f * hi
    } else {
        -f * lo
    }
}

/// Brows, jaw and ears from the state, combined with an emotion's targets: the emotion's table
/// is the explicit say on the controls it names, so the state-driven face is weighted by
/// `1 - w` (`w` the emotion's intensity, at most 1). The ears always turn toward the attended
/// direction. Blinks drive the `blink.*` blend shapes and the jaw drives `jaw_open`.
pub(crate) fn write_face(m: &Model, ch: &mut Channels, f: &Frame, emo: Option<&FaceTargets>, w: f32, morphs: &mut BTreeMap<String, f32>) {
    let e = emo.copied().unwrap_or_default();
    let life = f.face.scaled(1.0 - w);
    for side in [Side::Left, Side::Right] {
        let lower = if side == Side::Left { e.brow_l } else { e.brow_r } + life.brow_lower;
        for c in side_of(&m.controls.brows, side) {
            ch.ctl[c.bone].x = frac_rad(m, c.bone, 0, lower);
            ch.ctl[c.bone].z = mirror(side) * frac_rad(m, c.bone, 2, e.brow_in + life.brow_inner);
        }
    }
    let jaw_open = (e.jaw + life.jaw + life.pant * f.pant_phase.sin()).max(0.0);
    if let Some(jaw) = m.controls.jaw {
        ch.ctl[jaw].x = frac_rad(m, jaw, 0, jaw_open);
    }
    for ear in &m.ears {
        let sx = side_x(ear.side);
        for (j, &b) in ear.bones.iter().enumerate() {
            let wj = if j == 0 { 1.0 } else { 0.6 };
            ch.rot[b].x += life.ear_fwd * DEG * wj;
            ch.rot[b].z -= sx * life.ear_out * DEG * wj;
            ch.rot[b].y += f.ears * wj;
        }
    }
    if jaw_open > 0.0 && !morphs.contains_key("jaw_open") {
        morphs.insert("jaw_open".to_string(), jaw_open.min(1.0));
    }
    for side in ["left", "right"] {
        let key = format!("blink.{side}");
        let held = morphs.get(&key).copied();
        if f.blink > 0.0 || held.is_some() {
            morphs.insert(key, held.unwrap_or(0.0).max(f.blink));
        }
    }
}

/// Lower `point` (seen from `from`) by `deg` degrees of pitch.
fn lowered(point: Vec3, from: Vec3, deg: f32) -> Vec3 {
    let d = point - from;
    let Some(axis) = d.cross(Vec3::Y).try_normalize() else {
        return point;
    };
    from + glam::Quat::from_axis_angle(axis, -deg.to_radians()) * d
}

/// Aim each eye at its point from the posed head, within its joint limits (an eye that cannot
/// reach its point waits at its limit; the schedule's head turn hands the remainder to the neck,
/// see `Eyes::head_for`). Then the lids are written: the upper lid rides the eye's pitch (down
/// closes it a little, up opens it), the lower lid drops a little as the eye looks down, and a
/// blink closes both.
pub(crate) fn aim_eyes(m: &Model, ch: &mut Channels, look: LookState, f: &Frame, emo: Option<&FaceTargets>, w: f32) {
    let gaze_down = emo.map_or(0.0, |e| e.gaze_down);
    let built = crate::pose::build(m, ch, look);
    let mats = skin_matrices(m, &built);
    let mut pitch_down: Vec<(Side, f32)> = Vec::new();
    for (k, c) in m.controls.eyes.iter().enumerate() {
        let Some(&(pt, _)) = f.eyes.get(k) else {
            continue;
        };
        let pt = if gaze_down != 0.0 { lowered(pt, mats[c.bone].transform_point3(Vec3::ZERO), gaze_down) } else { pt };
        let Some((ax, cz)) = eye_angles(m, &mats, c.bone, pt) else {
            continue;
        };
        let axc = deg_rad(m, c.bone, 0, ax.to_degrees());
        let czc = deg_rad(m, c.bone, 2, cz.to_degrees());
        if let (Some(got), Some(rest)) = (eye_direction(m, &mats, c.bone, axc, czc), eye_direction(m, &mats, c.bone, 0.0, 0.0)) {
            pitch_down.push((c.side, -(yaw_elev(got).y - yaw_elev(rest).y).to_degrees()));
        }
        ch.ctl[c.bone].x = axc;
        ch.ctl[c.bone].z = czc;
    }

    let e = emo.copied().unwrap_or_default();
    let life = f.face.scaled(1.0 - w);
    let follow = |side: Side| {
        // The lids follow the gaze as part of the life face: an emotion's lid targets are the
        // explicit say at full intensity.
        let v: Vec<f32> = pitch_down.iter().filter(|(s, _)| *s == side).map(|(_, p)| *p).collect();
        if v.is_empty() {
            0.0
        } else {
            (1.0 - w) * v.iter().sum::<f32>() / v.len() as f32
        }
    };
    for c in &m.controls.upper_lids {
        let (lo, hi) = range(m, c.bone, 0);
        let mut deg = frac_deg(m, c.bone, 0, e.lid_up + life.lid_up) + 0.7 * follow(c.side);
        deg += (0.97 * hi - deg) * f.blink;
        ch.ctl[c.bone].x = deg.clamp(0.97 * lo, 0.97 * hi).to_radians();
    }
    for c in &m.controls.lower_lids {
        let (lo, hi) = range(m, c.bone, 0);
        // The lower lid drops a little as the eye looks down; it is not raised when looking up.
        let deg = frac_deg(m, c.bone, 0, e.lid_lo + life.lid_lo) - 0.3 * follow(c.side).max(0.0) + 0.4 * hi * f.blink;
        ch.ctl[c.bone].x = deg.clamp(0.97 * lo, 0.97 * hi).to_radians();
    }
}
