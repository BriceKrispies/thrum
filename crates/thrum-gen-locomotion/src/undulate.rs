//! The `undulate` mechanism (docs/locomotion.md section 7): the root follows the path, and the
//! axial bones are placed by follow-the-leader on the root's trail displaced by a lateral wave
//! that is a function of ground arc length, so every body point follows one curve fixed in the
//! ground.

use crate::mechanism::{Mechanism, PlanRequest};
use crate::root::{self, resolve_path, PathGeom, ResolvedPath, RootSpec};
use crate::types::{heading_of, linear_track, root_to_world, sample_times, smooth, wrap_pi, GaitSummary, ModeInfo, MotionPlan, RootSample, StartState, G};
use glam::{Mat4, Vec3};
use std::collections::BTreeMap;
use std::f32::consts::TAU;
use thrum_gen_core::{OntogenError, Result, RigData};
use thrum_gen_motion::{Placement, Scene};
use thrum_gen_rig::Articulation;

/// Spacing of the joint tracks, seconds.
pub const JOINT_DT: f32 = 1.0 / 30.0;
/// Default number of waves along the body.
pub const DEFAULT_WAVES: f32 = 1.5;
/// Wave amplitude as a share of the body length (times `gait.amplitude`).
pub const AMPLITUDE_SHARE: f32 = 0.12;
const MARCH_STEPS: usize = 64;
const BISECT_STEPS: usize = 40;

pub struct Undulate;

/// A bone of the axial chain, with the indices of its two ends in the chain's point list.
#[derive(Clone, Debug)]
struct AxialBone {
    id: String,
    parent: Option<usize>,
    start: usize,
    end: usize,
}

/// The axial chain head to tail: neck, the root node's bones, tail.
struct Axial {
    /// Bind points `(x, z)`, head first.
    points: Vec<[f32; 2]>,
    /// Horizontal lengths between consecutive points.
    lengths: Vec<f32>,
    bones: Vec<AxialBone>,
    /// Index in `bones` of the body bone.
    body: usize,
}

fn bone_ends(rig: &RigData, i: usize) -> (Vec3, Vec3) {
    let m = Mat4::from_cols_array(&rig.bones[i].bind_world);
    let o = m.w_axis.truncate();
    (o, o + m.y_axis.truncate().normalize_or_zero() * rig.bones[i].length)
}

fn axial(art: &Articulation, rig: &RigData) -> Option<Axial> {
    let trunk_node = art.body.bone.split('/').next()?.to_string();
    let index = |id: &str| rig.bones.iter().position(|b| b.id == id);
    let chain_bones = |control: &str| -> Vec<usize> { art.chain(control).map(|c| c.joints.iter().filter_map(|j| index(j)).collect()).unwrap_or_default() };
    let trunk_id = art.trunk().map(str::to_string);
    let neck: Vec<usize> = art.group("spine").iter().filter(|id| Some(id.as_str()) != trunk_id.as_deref()).flat_map(|id| chain_bones(id)).collect();
    let tail: Vec<usize> = art.group("tail").first().map(|id| chain_bones(id)).unwrap_or_default();
    let trunk: Vec<usize> = (0..rig.bones.len()).filter(|&i| rig.bones[i].node == trunk_node).collect();
    // (bone, reversed): head to tail.
    let mut seq: Vec<(usize, bool)> = neck.iter().rev().map(|&b| (b, true)).collect();
    seq.extend(trunk.iter().rev().map(|&b| (b, true)));
    seq.extend(tail.iter().map(|&b| (b, false)));
    if seq.len() < 4 {
        return None;
    }
    let mut points: Vec<[f32; 2]> = Vec::new();
    let mut bones = Vec::new();
    let push = |p: Vec3, points: &mut Vec<[f32; 2]>| -> usize {
        let q = [p.x, p.z];
        if let Some(last) = points.last() {
            if (last[0] - q[0]).hypot(last[1] - q[1]) <= 1e-6 {
                return points.len() - 1;
            }
        }
        points.push(q);
        points.len() - 1
    };
    for &(b, rev) in &seq {
        let (s, e) = bone_ends(rig, b);
        let (front, back) = if rev { (e, s) } else { (s, e) };
        let fi = push(front, &mut points);
        let bi = push(back, &mut points);
        let (start, end) = if rev { (bi, fi) } else { (fi, bi) };
        bones.push(AxialBone { id: rig.bones[b].id.clone(), parent: rig.bones[b].parent.map(|p| p as usize), start, end });
    }
    // Parents as indices into `bones`.
    let ids: Vec<String> = seq.iter().map(|&(b, _)| rig.bones[b].id.clone()).collect();
    let rig_parent: Vec<Option<String>> = seq.iter().map(|&(b, _)| rig.bones[b].parent.map(|p| rig.bones[p as usize].id.clone())).collect();
    for (k, bone) in bones.iter_mut().enumerate() {
        bone.parent = rig_parent[k].as_ref().and_then(|p| ids.iter().position(|id| id == p));
    }
    let lengths: Vec<f32> = points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).collect();
    let body = ids.iter().position(|id| *id == art.body.bone)?;
    Some(Axial { points, lengths, bones, body })
}

impl Mechanism for Undulate {
    fn name(&self) -> &'static str {
        "undulate"
    }

    fn modes(&self, art: &Articulation) -> Vec<ModeInfo> {
        if !art.supports.is_empty() {
            return Vec::new();
        }
        let count: usize = art
            .chains
            .iter()
            .filter(|c| art.trunk() == Some(c.control.as_str()) || art.group("spine").contains(&c.control) || art.group("tail").contains(&c.control))
            .map(|c| c.joints.len())
            .sum::<usize>()
            + 1;
        if count < 4 {
            return Vec::new();
        }
        vec![ModeInfo { mechanism: "undulate".into(), mode: "slither".into(), reason: format!("no supports and an axial chain of {count} bones") }]
    }

    fn plan(&self, request: &PlanRequest, _mode: &str) -> Result<MotionPlan> {
        plan_undulate(request)
    }
}

/// The trail of the root and the wave on it: the curve every body point follows.
#[derive(Clone, Debug)]
pub struct Curve {
    path: PathGeom,
    start: [f32; 2],
    dir0: [f32; 2],
    /// Wave amplitude, metres.
    pub amplitude: f32,
    /// Wavelength, metres.
    pub wavelength: f32,
}

impl Curve {
    fn trail(&self, sigma: f32) -> ([f32; 2], [f32; 2]) {
        if sigma < 0.0 || self.path.length <= 1e-6 {
            let s = sigma.min(0.0);
            return ([self.start[0] + self.dir0[0] * s, self.start[1] + self.dir0[1] * s], self.dir0);
        }
        (self.path.at(sigma), self.path.tangent(sigma))
    }

    /// The point of the curve at trail arc length `sigma` (negative before the start, along the
    /// body's initial line).
    pub fn point(&self, sigma: f32) -> [f32; 2] {
        let (p, t) = self.trail(sigma);
        let w = self.wave(sigma);
        [p[0] + w * t[1], p[1] - w * t[0]]
    }

    /// The root's trail at `sigma`: the ground track the wave displaces.
    pub fn trail_point(&self, sigma: f32) -> [f32; 2] {
        self.trail(sigma).0
    }

    /// The lateral displacement `w(sigma) = A ramp(sigma) sin(2 pi sigma / lambda)`, toward the
    /// left of the trail when positive.
    pub fn wave(&self, sigma: f32) -> f32 {
        let ramp = if sigma <= 0.0 { 0.0 } else { smooth(sigma / self.wavelength) };
        self.amplitude * ramp * (TAU * sigma / self.wavelength).sin()
    }
}

/// The body traced over the plan: the axial chain's points at every root sample.
#[derive(Clone, Debug)]
pub struct Undulation {
    pub curve: Curve,
    pub times: Vec<f32>,
    /// Trail arc length of the root (the head end) at each time.
    pub sigma: Vec<f32>,
    /// Chain points head to tail at each time, `(x, z)`.
    pub points: Vec<Vec<[f32; 2]>>,
    /// The trail arc length of each of those points: `points[i][k] == curve.point(point_sigma[i][k])`.
    pub point_sigma: Vec<Vec<f32>>,
    /// Horizontal segment lengths between consecutive points.
    pub lengths: Vec<f32>,
    /// The length of the path.
    pub path_length: f32,
}

/// The point of `curve` at chord distance `len` behind the point at `sigma`, and its `sigma`.
fn march(curve: &Curve, sigma: f32, len: f32) -> (f32, [f32; 2]) {
    let p = curve.point(sigma);
    let dist = |s: f32| {
        let q = curve.point(s);
        (q[0] - p[0]).hypot(q[1] - p[1])
    };
    let step = (len / MARCH_STEPS as f32).max(1e-6);
    let mut a = sigma;
    let mut b = sigma - step;
    let mut guard = 0;
    while dist(b) < len && guard < 100 * MARCH_STEPS {
        a = b;
        b -= step;
        guard += 1;
    }
    for _ in 0..BISECT_STEPS {
        let m = 0.5 * (a + b);
        if dist(m) < len {
            a = m;
        } else {
            b = m;
        }
    }
    let s = 0.5 * (a + b);
    (s, curve.point(s))
}

struct Traced {
    und: Undulation,
    track: root::RootTrack,
    axial: Axial,
}

fn trace_inner(req: &PlanRequest) -> Result<Traced> {
    let art = req.articulation;
    let ax = axial(art, req.rig).ok_or_else(|| {
        OntogenError::new("locomotion.no_mode", "the body has no axial chain of four bones to undulate")
            .subject(req.source.id.clone())
            .hint("undulation needs a trunk chain with neck and tail of at least four bones")
    })?;
    let l = art.reference_length.max(1e-3);
    let body_len: f32 = ax.lengths.iter().sum::<f32>().max(1e-3);
    let param = |k: &str, d: f32| req.source.gait.get(k).copied().filter(|v| v.is_finite()).unwrap_or(d);
    let tempo = req.style.value("tempo").max(1e-3);
    let natural = 0.5 * (G * l).sqrt();
    let cruise = if req.source.speed.cruise > 0.0 { req.source.speed.cruise } else { natural } * tempo;
    let accel = if req.source.speed.accel > 0.0 { req.source.speed.accel * tempo } else { cruise };
    let decel = if req.source.speed.decel > 0.0 { req.source.speed.decel * tempo } else { cruise };
    let sh = req.start.root.heading_deg.to_radians();
    let spec = RootSpec {
        source: req.source,
        scene: req.scene,
        timeline: req.timeline,
        art,
        rig: req.rig,
        start_pos: req.start.root.position,
        start_heading: sh,
        start_velocity: req.start.velocity,
        t0: req.t0,
        t1: req.t1,
        l,
        hold: 0.0,
        cruise,
        accel,
        decel,
        turn_in_place: false,
    };
    let path: ResolvedPath = resolve_path(&spec)?;
    let track = root::simulate(&spec, &path)?;
    // The head end starts where the bind head lies under the start root frame.
    let head = ax.points[0];
    let start = root_to_world(req.start.root.position[0], req.start.root.position[2], sh, head[0], head[1]);
    let geom = if path.pivot {
        PathGeom::new(&[start], 0.0)
    } else {
        // The trail runs from the head's start along the planned path, shifted by the head's offset.
        let off = [start[0] - req.start.root.position[0], start[1] - req.start.root.position[2]];
        let n = 64usize.max((path.geom.length / (0.05 * l)).ceil() as usize).min(4000);
        let shifted: Vec<[f32; 2]> = (0..=n)
            .map(|k| {
                let p = path.geom.at(path.geom.length * k as f32 / n as f32);
                [p[0] + off[0], p[1] + off[1]]
            })
            .collect();
        PathGeom::new(&shifted, 1.0)
    };
    let curve = Curve {
        path: geom,
        start,
        dir0: [sh.sin(), sh.cos()],
        amplitude: AMPLITUDE_SHARE * body_len * param("amplitude", 1.0),
        wavelength: (body_len / param("waves", DEFAULT_WAVES).max(0.1)).max(1e-3),
    };
    let t_end = track.end_time();
    let times = sample_times(req.t0, t_end - req.t0);
    let mut sigma = Vec::with_capacity(times.len());
    let mut points = Vec::with_capacity(times.len());
    let mut point_sigma = Vec::with_capacity(times.len());
    for &t in &times {
        let (k, f) = track.locate(t);
        let s = if k + 1 < track.arc.len() { track.arc[k] + (track.arc[k + 1] - track.arc[k]) * f } else { track.arc[k] };
        let s = s.min(curve.path.length.max(0.0));
        let mut chain = vec![curve.point(s)];
        let mut sigmas = vec![s];
        let mut cur = s;
        for &len in &ax.lengths {
            let (ns, p) = march(&curve, cur, len);
            chain.push(p);
            sigmas.push(ns);
            cur = ns;
        }
        sigma.push(s);
        points.push(chain);
        point_sigma.push(sigmas);
    }
    let und = Undulation { curve, times, sigma, points, point_sigma, lengths: ax.lengths.clone(), path_length: path.geom.length };
    Ok(Traced { und, track, axial: ax })
}

/// Trace the body of a limbless creature over the plan of `request` (section 7).
pub fn trace(request: &PlanRequest) -> Result<Undulation> {
    Ok(trace_inner(request)?.und)
}

fn ground_pitch(scene: &Scene, a: [f32; 2], b: [f32; 2]) -> f32 {
    let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-6);
    (scene.height(b[0], b[1]) - scene.height(a[0], a[1])).atan2(len)
}

pub(crate) fn plan_undulate(req: &PlanRequest) -> Result<MotionPlan> {
    let Traced { und, track, axial: ax, .. } = trace_inner(req)?;
    let scene = req.scene;
    let bind = &ax.points;
    let bb = &ax.bones[ax.body];
    let bind_dir = heading_of(bind[bb.end][0] - bind[bb.start][0], bind[bb.end][1] - bind[bb.start][1]);
    let mut root = Vec::with_capacity(und.times.len());
    let mut prev_heading = req.start.root.heading_deg.to_radians();
    for (k, &t) in und.times.iter().enumerate() {
        let p = &und.points[k];
        let (s, e) = (p[bb.start], p[bb.end]);
        let world_dir = heading_of(e[0] - s[0], e[1] - s[1]);
        let heading = prev_heading + wrap_pi(world_dir - bind_dir - prev_heading);
        let bs = bind[bb.start];
        let o = root_to_world(0.0, 0.0, heading, bs[0], bs[1]);
        let (x, z) = (s[0] - o[0], s[1] - o[1]);
        let dt = if k > 0 { t - und.times[k - 1] } else { 0.0 };
        let yaw_rate = if dt > 1e-6 { (heading - prev_heading) / dt } else { req.start.yaw_rate };
        root.push(RootSample { t, position: [x, scene.height(s[0], s[1]), z], heading, speed: track.speed_at(t), yaw_rate, arc: und.sigma[k] });
        prev_heading = heading;
    }
    // Smooth the root height like H.
    let raw: Vec<f32> = root.iter().map(|r| r.position[1]).collect();
    let half = 9i64;
    let w: Vec<f32> = (-half..=half).map(|j| 1.0 + (std::f32::consts::PI * j as f32 / half as f32).cos()).collect();
    let total: f32 = w.iter().sum();
    let nr = raw.len() as i64;
    for k in 0..nr {
        let mut acc = 0.0;
        for (wi, j) in (-half..=half).enumerate() {
            acc += w[wi] * raw[(k + j).clamp(0, nr - 1) as usize];
        }
        root[k as usize].position[1] = acc / total;
    }

    let mut tracks = BTreeMap::new();
    let ts: Vec<f32> = root.iter().map(|r| r.t).collect();
    let col = |f: &dyn Fn(&RootSample) -> f32| root.iter().map(f).collect::<Vec<f32>>();
    tracks.insert("root:x".to_string(), linear_track(&ts, &col(&|r| r.position[0])));
    tracks.insert("root:y".to_string(), linear_track(&ts, &col(&|r| r.position[1])));
    tracks.insert("root:z".to_string(), linear_track(&ts, &col(&|r| r.position[2])));
    tracks.insert("root:heading".to_string(), linear_track(&ts, &col(&|r| r.heading.to_degrees())));

    // Joint tracks at 1/30 s from consecutive segment directions and the ground along the body.
    let duration = und.times.last().copied().unwrap_or(req.t0) - req.t0;
    let jt: Vec<f32> = {
        let n = (duration / JOINT_DT - 1e-4).ceil().max(0.0) as usize;
        let mut v: Vec<f32> = (0..n).map(|k| req.t0 + k as f32 * JOINT_DT).collect();
        v.push(req.t0 + duration);
        v
    };
    let near = |t: f32| -> usize { und.times.iter().position(|&x| x >= t - 1e-5).unwrap_or(und.times.len() - 1) };
    let dir = |p: &[[f32; 2]], b: &AxialBone| heading_of(p[b.end][0] - p[b.start][0], p[b.end][1] - p[b.start][1]);
    for b in &ax.bones {
        let Some(pi) = b.parent else {
            continue;
        };
        let parent = &ax.bones[pi];
        let bind_rel = wrap_pi(dir(bind, b) - dir(bind, parent));
        let mut yaw = Vec::with_capacity(jt.len());
        let mut pitch = Vec::with_capacity(jt.len());
        for &t in &jt {
            let p = &und.points[near(t)];
            yaw.push(wrap_pi(dir(p, b) - dir(p, parent) - bind_rel).to_degrees());
            pitch.push((ground_pitch(scene, p[b.start], p[b.end]) - ground_pitch(scene, p[parent.start], p[parent.end])).to_degrees());
        }
        tracks.insert(format!("joint:{}:swing.z", b.id), linear_track(&jt, &yaw));
        tracks.insert(format!("joint:{}:swing.x", b.id), linear_track(&jt, &pitch));
    }
    // The body bone's ground pitch relative to the root frame.
    let bp: Vec<f32> = jt.iter().map(|&t| -ground_pitch(scene, und.points[near(t)][bb.start], und.points[near(t)][bb.end]).to_degrees()).collect();
    tracks.insert("body:pitch".to_string(), linear_track(&jt, &bp));

    let last = root.last().cloned().unwrap_or(RootSample {
        t: req.t0,
        position: req.start.root.position,
        heading: req.start.root.heading_deg.to_radians(),
        speed: 0.0,
        yaw_rate: 0.0,
        arc: 0.0,
    });
    let travel = track.travel.last().copied().unwrap_or(last.heading);
    let cycle = if track.cruise > 1e-6 { und.curve.wavelength / track.cruise } else { 0.0 };
    Ok(MotionPlan {
        source: req.source.id.clone(),
        mechanism: "undulate".into(),
        mode: "slither".into(),
        gait: GaitSummary {
            pattern: "slither".into(),
            stride: und.curve.wavelength,
            cycle,
            duty: 1.0,
            speed: track.cruise,
            phases: Vec::new(),
            ..GaitSummary::default()
        },
        duration,
        root: root.clone(),
        footfalls: Vec::new(),
        tracks,
        issues: track.issues.clone(),
        distance: last.arc,
        end: last.clone(),
        slides: Vec::new(),
        end_state: StartState {
            root: Placement { position: last.position, heading_deg: last.heading.to_degrees() },
            velocity: [last.speed * travel.sin(), last.speed * travel.cos()],
            yaw_rate: last.yaw_rate,
            supports: Vec::new(),
            gait: None,
        },
    })
}
