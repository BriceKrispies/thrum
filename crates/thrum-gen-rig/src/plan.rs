//! The solve plan: everything [`solve_pose_planned`] needs from an articulation and a rig,
//! resolved once (bone and channel indices, limit keys, limb geometry, attitude and driver
//! tables), so that solving a dense state formats no strings and looks nothing up by name.

use crate::articulate::{face_bone, Articulation, ControlKind, LandmarkDef, Unit};
use crate::axes::JointAxes;
use crate::control::{limit_angle, limit_swing, range_map, range_unmap, swing_twist_q, ChannelTable, DenseState};
use crate::expand::arch_channels;
use crate::ik::{solve_dls, LimbGeom};
use crate::solve::{ClampNote, ConflictNote, Goal, SolveNote, SolveOptions, Solved, UnboundNote, UnreachableNote};
use crate::{forward_into, quat_of, v3, BindFrames};
use glam::{Mat4, Quat, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::{JointKind, Pose, RigData, Transform};

/// A rotation changed by more than this (degrees) by the limit policy is noted.
const CLAMP_NOTE_DEG: f32 = 0.5;
/// A goal missed by more than this (metres) is noted as unreachable.
const REACH_NOTE_M: f32 = 5e-4;

type Ch = Option<usize>;

#[inline]
fn val(d: &DenseState, i: Ch) -> f32 {
    i.and_then(|i| d.0.get(i).copied()).unwrap_or(0.0)
}

#[inline]
fn val_or(d: &DenseState, i: Ch, fallback: f32) -> f32 {
    i.and_then(|i| d.0.get(i).copied()).unwrap_or(fallback)
}

/// `add` of the map expansion: a zero or non-finite delta changes nothing.
#[inline]
fn add(d: &mut DenseState, i: usize, delta: f32) {
    if delta == 0.0 || !delta.is_finite() {
        return;
    }
    if let Some(x) = d.0.get_mut(i) {
        *x += delta;
    }
}

struct ChainPlan {
    /// `(joint index in the chain, bone, axes)` for every joint whose bone exists.
    joints: Vec<(usize, usize, JointAxes)>,
    n: usize,
    /// bend, sway, twist, bias, curl, curl.side, lift, turn, wave.amp, wave.phase, wave.count, stretch
    ch: [Ch; 12],
    stretch_range: (f32, f32),
}

struct OrientPlan {
    bone: usize,
    axes: JointAxes,
    pitch: Ch,
    yaw: Ch,
    roll: Ch,
}

#[derive(Clone, Copy, PartialEq)]
enum EyeSide {
    Left,
    Right,
    Center,
}

struct GazePlan {
    yaw: Ch,
    pitch: Ch,
    converge: Ch,
    left: (Ch, Ch),
    right: (Ch, Ch),
    eyes: Vec<(usize, EyeSide, JointAxes)>,
}

enum FaceTarget {
    Bone(usize),
    Morph(String),
}

struct FacePlan {
    ch: Ch,
    /// The blink channel of a lid's side.
    blink: Option<Ch>,
    range: (f32, f32),
    /// `shape.*` components write their morph unconditionally.
    shape: bool,
    target: FaceTarget,
}

struct JointPlan {
    bone: usize,
    /// Rotation channels on the X, Y (twist) and Z axes.
    rot: [Ch; 3],
    t: [Ch; 3],
    s: [Ch; 3],
}

struct BodyPlan {
    bone: usize,
    mv: [Ch; 3],
    pitch: Ch,
    yaw: Ch,
    roll: Ch,
    squash: Ch,
    pitch_range: (f32, f32),
    roll_range: (f32, f32),
    squash_range: (f32, f32),
}

struct EffectorPlan {
    id: String,
    bones: Vec<usize>,
    complete: bool,
    end: usize,
    contact_local: Vec3,
    rest: Vec3,
    /// ik, follow, pos.x, pos.y, pos.z, pitch, roll, roll.toe, swivel, stretch
    ch: [Ch; 10],
    stretch_range: (f32, f32),
    stretch_key: String,
    roll_channel: String,
    end_ball: bool,
    end_len: f32,
    geom: Option<LimbGeom>,
}

struct ChainGoalPlan {
    id: String,
    bones: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum GoalTarget {
    Effector(usize),
    Chain(usize),
}

/// Attitude expansion tables (section 4.3) on channel indices.
struct ExpandPlan {
    attitudes: Vec<usize>,
    tuck: Ch,
    posture: Ch,
    crouch: Ch,
    lean: Ch,
    shift: Ch,
    stance: Ch,
    arch: Ch,
    tuck_targets: Vec<(usize, f32)>,
    posture_targets: Vec<(usize, f32)>,
    move_x: Ch,
    move_y: Ch,
    move_z: Ch,
    body_pitch: Ch,
    body_roll: Ch,
    raise_limit: Option<f32>,
    drop_limit: Option<f32>,
    height: f32,
    l: f32,
    half_stance: f32,
    stance_targets: Vec<(usize, f32)>,
    /// `(channel, sine weight, min, max, share of the lift direction)` of every trunk joint axis.
    arch_targets: Vec<(usize, f32, f32, f32, f32)>,
    arch_max: f32,
    look_pitch: Ch,
    look_yaw: Ch,
    neck_bend: Vec<usize>,
    neck_sway: Vec<usize>,
    /// `(channel, min, max)` of the head's pitch and yaw.
    head_pitch: Option<(usize, f32, f32)>,
    head_yaw: Option<(usize, f32, f32)>,
}

struct DriverPlan {
    source: usize,
    target: usize,
    neutral: f32,
    scale: f32,
    factor: f32,
    offset: f32,
}

/// Reusable buffers of [`solve_pose_planned`].
#[derive(Default)]
pub struct SolveScratch {
    norm: Vec<[f32; 3]>,
    trans: Vec<Vec3>,
    scale: Vec<Vec3>,
    mats: Vec<Mat4>,
    rots: Vec<Quat>,
    goals: Vec<Option<GoalTarget>>,
}

impl SolveScratch {
    pub fn new() -> Self {
        SolveScratch::default()
    }
}

/// An articulation and a rig resolved for solving (build once, keep next to the caller's state).
pub struct SolvePlan {
    /// The channel table dense states are indexed by.
    pub table: ChannelTable,
    n: usize,
    l: f32,
    bind: Vec<Transform>,
    bind_q: Vec<Quat>,
    frames: BindFrames,
    kinds: Vec<JointKind>,
    swing_key: Vec<String>,
    twist_key: Vec<String>,
    rx_key: Vec<String>,
    chains: Vec<ChainPlan>,
    orients: Vec<OrientPlan>,
    gaze: Option<GazePlan>,
    face: Vec<FacePlan>,
    joints: Vec<JointPlan>,
    body: Option<BodyPlan>,
    effectors: Vec<EffectorPlan>,
    /// Chain goal targets, sorted by chain id.
    chain_goals: Vec<ChainGoalPlan>,
    /// Goal targets by control id, sorted by id.
    targets: Vec<(String, GoalTarget)>,
    expand: ExpandPlan,
    drivers: Vec<DriverPlan>,
}

fn sq(v: f32) -> f32 {
    v * v
}

impl SolvePlan {
    pub fn new(art: &Articulation, rig: &RigData) -> SolvePlan {
        let table = ChannelTable::new(art);
        let ch = |name: &str| table.index(name).map(|i| i as usize);
        let range = |name: &str| art.channel(name).map_or((0.0, 0.0), |(_, k)| (k.min, k.max));
        let bix: BTreeMap<&str, usize> = rig.bones.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect();
        let bone = |id: &str| bix.get(id).copied();
        let frames = BindFrames::of(rig);
        let l = art.reference_length.max(1e-6);
        let axes_of = |id: &str| art.axes.get(id).copied().unwrap_or(JointAxes::RAW);

        let chains = art
            .chains
            .iter()
            .map(|c| {
                let id = &c.control;
                let names = ["bend", "sway", "twist", "bias", "curl", "curl.side", "lift", "turn", "wave.amp", "wave.phase", "wave.count", "stretch"];
                ChainPlan {
                    joints: c.joints.iter().enumerate().filter_map(|(j, id)| bone(id).map(|b| (j, b, axes_of(id)))).collect(),
                    n: c.joints.len(),
                    ch: names.map(|k| ch(&format!("{id}:{k}"))),
                    stretch_range: range(&format!("{id}:stretch")),
                }
            })
            .collect();

        let orients = art
            .controls
            .iter()
            .filter(|c| c.kind == ControlKind::Orient)
            .filter_map(|c| {
                let id = c.bones.first()?;
                let b = bone(id)?;
                Some(OrientPlan {
                    bone: b,
                    axes: axes_of(id),
                    pitch: ch(&format!("{}:pitch", c.id)),
                    yaw: ch(&format!("{}:yaw", c.id)),
                    roll: ch(&format!("{}:roll", c.id)),
                })
            })
            .collect();

        let gaze = art.control("gaze").map(|g| GazePlan {
            yaw: ch("gaze:yaw"),
            pitch: ch("gaze:pitch"),
            converge: ch("gaze:converge"),
            left: (ch("gaze:left.yaw"), ch("gaze:left.pitch")),
            right: (ch("gaze:right.yaw"), ch("gaze:right.pitch")),
            eyes: g
                .bones
                .iter()
                .filter_map(|id| bone(id).map(|b| (b, axes_of(id))))
                .map(|(b, ax)| {
                    let x = frames.pos[b].x;
                    let side = if x > 1e-4 {
                        EyeSide::Left
                    } else if x < -1e-4 {
                        EyeSide::Right
                    } else {
                        EyeSide::Center
                    };
                    (b, side, ax)
                })
                .collect(),
        });

        let mut face = Vec::new();
        if let Some(f) = art.control("face") {
            for k in &f.components {
                let c = ch(&format!("face:{}", k.name));
                if let Some(m) = k.name.strip_prefix("shape.") {
                    face.push(FacePlan { ch: c, blink: None, range: (k.min, k.max), shape: true, target: FaceTarget::Morph(m.to_string()) });
                    continue;
                }
                let blink = k.name.starts_with("lid.").then(|| {
                    let side = k.name.rsplit('.').next().unwrap_or("");
                    ch(&format!("face:blink.{side}"))
                });
                let target = match (k.name.starts_with("blink."), face_bone(rig, &k.name)) {
                    (false, Some(b)) => FaceTarget::Bone(b),
                    _ => FaceTarget::Morph(k.name.clone()),
                };
                face.push(FacePlan { ch: c, blink, range: (k.min, k.max), shape: false, target });
            }
        }

        let joints = art
            .controls
            .iter()
            .filter(|c| c.kind == ControlKind::Joint)
            .filter_map(|c| {
                let b = c.bones.first().and_then(|id| bone(id))?;
                let g = |k: &str| ch(&format!("{}:{k}", c.id));
                let rot = match rig.bones[b].joint.kind {
                    JointKind::Ball => [g("swing.x"), g("twist"), g("swing.z")],
                    JointKind::Hinge => [g("rx"), None, None],
                    JointKind::Fixed => [None, None, None],
                };
                Some(JointPlan { bone: b, rot, t: [g("tx"), g("ty"), g("tz")], s: [g("sx"), g("sy"), g("sz")] })
            })
            .collect();

        let body = bone(&art.body.bone).map(|b| BodyPlan {
            bone: b,
            mv: [ch("body:move.x"), ch("body:move.y"), ch("body:move.z")],
            pitch: ch("body:pitch"),
            yaw: ch("body:yaw"),
            roll: ch("body:roll"),
            squash: ch("body:squash"),
            pitch_range: range("body:pitch"),
            roll_range: range("body:roll"),
            squash_range: range("body:squash"),
        });

        let effectors = art
            .controls
            .iter()
            .filter(|c| c.kind == ControlKind::Effector)
            .map(|c| {
                let id = c.id.clone();
                let bones: Vec<usize> = c.bones.iter().filter_map(|b| bone(b)).collect();
                let complete = !bones.is_empty() && bones.len() == c.bones.len();
                let end = bones.last().copied().unwrap_or(0);
                let end_len = rig.bones.get(end).map_or(0.0, |b| b.length);
                let contact_local = match art.landmarks.get(&id) {
                    Some(LandmarkDef::Bone(bl)) => v3(bl.offset),
                    _ => Vec3::new(0.0, end_len, 0.0),
                };
                let bind_contact = frames.pos[end] + frames.rot[end] * contact_local;
                let names = ["ik", "follow", "pos.x", "pos.y", "pos.z", "pitch", "roll", "roll.toe", "swivel", "stretch"];
                EffectorPlan {
                    rest: art.support(&id).map_or(bind_contact, |s| v3(s.rest)),
                    ch: names.map(|k| ch(&format!("{id}:{k}"))),
                    stretch_range: range(&format!("{id}:stretch")),
                    stretch_key: format!("{id}:stretch"),
                    roll_channel: format!("{id}:roll"),
                    end_ball: rig.bones.get(end).is_some_and(|b| b.joint.kind == JointKind::Ball),
                    end_len,
                    geom: if complete { LimbGeom::new(rig, &bones, contact_local) } else { None },
                    contact_local,
                    bones,
                    complete,
                    end,
                    id,
                }
            })
            .collect::<Vec<_>>();

        let mut chain_goals: Vec<ChainGoalPlan> =
            art.chains.iter().map(|c| ChainGoalPlan { id: c.control.clone(), bones: c.joints.iter().filter_map(|b| bone(b)).collect() }).collect();
        chain_goals.sort_by(|a, b| a.id.cmp(&b.id));
        let mut targets: Vec<(String, GoalTarget)> = Vec::new();
        for (k, e) in effectors.iter().enumerate() {
            targets.push((e.id.clone(), GoalTarget::Effector(k)));
        }
        for (k, c) in chain_goals.iter().enumerate() {
            if art.control(&c.id).is_some_and(|x| x.kind == ControlKind::Chain) {
                targets.push((c.id.clone(), GoalTarget::Chain(k)));
            }
        }
        targets.sort_by(|a, b| a.0.cmp(&b.0));
        targets.dedup_by(|a, b| a.0 == b.0);

        let expand = expand_plan(art, &table);
        let drivers = art
            .drivers
            .iter()
            .filter_map(|d| {
                let (_, src) = art.channel(&d.source)?;
                art.channel(&d.target)?;
                let scale = match src.unit {
                    Unit::Deg | Unit::Range => {
                        let s = (src.max - src.neutral).max(src.neutral - src.min);
                        if s.is_finite() && s > 0.0 {
                            s
                        } else {
                            1.0
                        }
                    }
                    _ => 1.0,
                };
                Some(DriverPlan { source: ch(&d.source)?, target: ch(&d.target)?, neutral: src.neutral, scale, factor: d.factor, offset: d.offset })
            })
            .collect();

        SolvePlan {
            n: rig.bones.len(),
            l,
            bind: rig.bones.iter().map(|b| b.bind_local).collect(),
            bind_q: rig.bones.iter().map(|b| quat_of(b.bind_local.rotation)).collect(),
            kinds: rig.bones.iter().map(|b| b.joint.kind).collect(),
            swing_key: rig.bones.iter().map(|b| format!("joint:{}:swing.x", b.id)).collect(),
            twist_key: rig.bones.iter().map(|b| format!("joint:{}:twist", b.id)).collect(),
            rx_key: rig.bones.iter().map(|b| format!("joint:{}:rx", b.id)).collect(),
            frames,
            table,
            chains,
            orients,
            gaze,
            face,
            joints,
            body,
            effectors,
            chain_goals,
            targets,
            expand,
            drivers,
        }
    }

    fn target(&self, name: &str) -> Option<GoalTarget> {
        self.targets.binary_search_by(|t| t.0.as_str().cmp(name)).ok().map(|i| self.targets[i].1)
    }
}

fn expand_plan(art: &Articulation, table: &ChannelTable) -> ExpandPlan {
    let ch = |name: &str| table.index(name).map(|i| i as usize);
    let l = art.reference_length.max(1e-6);
    let mut attitudes: Vec<usize> = Vec::new();
    for id in ["attitude", "look"] {
        if let Some(c) = art.control(id) {
            attitudes.extend(c.components.iter().filter_map(|k| ch(&format!("{id}:{}", k.name))));
        }
    }
    let trunk = art.trunk().map(str::to_string);
    let head = art.head().map(|c| c.id.clone());
    let necks: Vec<String> = art.group("spine").iter().filter(|id| Some(id.as_str()) != trunk.as_deref()).cloned().collect();
    let mut tuck_targets = Vec::new();
    for id in art.group("tail") {
        tuck_targets.extend(ch(&format!("{id}:lift")).map(|i| (i, -1.0)));
    }
    for id in art.group("ears") {
        tuck_targets.extend(ch(&format!("{id}:lift")).map(|i| (i, -0.6)));
    }
    if let Some(h) = &head {
        tuck_targets.extend(ch(&format!("{h}:pitch")).map(|i| (i, -10.0)));
    }
    let mut posture_targets = Vec::new();
    if let Some(t) = &trunk {
        posture_targets.extend(ch(&format!("{t}:bend")).map(|i| (i, 0.25)));
    }
    for n in &necks {
        posture_targets.extend(ch(&format!("{n}:lift")).map(|i| (i, 0.5)));
    }
    if let Some(h) = &head {
        posture_targets.extend(ch(&format!("{h}:pitch")).map(|i| (i, 8.0)));
    }
    let raise_limit = art
        .supports
        .iter()
        .map(|s| {
            let w = v3(s.attach) - v3(s.rest);
            let h2 = w.x * w.x + w.z * w.z;
            let r2 = sq(s.reach_max);
            if r2 > h2 {
                ((r2 - h2).sqrt() - w.y) / l
            } else {
                -w.y / l
            }
        })
        .reduce(f32::min);
    let drop_limit = art
        .supports
        .iter()
        .filter_map(|s| {
            let w = v3(s.attach) - v3(s.rest);
            let h2 = w.x * w.x + w.z * w.z;
            let r2 = sq(s.reach_min);
            (r2 > h2).then(|| -(w.y - (r2 - h2).sqrt()).max(0.0) / l)
        })
        .reduce(f32::max);
    let ns = art.supports.len();
    let half_stance = if ns == 0 { 0.0 } else { art.supports.iter().map(|s| s.rest[0].abs()).sum::<f32>() / ns as f32 };
    let stance_targets =
        art.supports.iter().filter(|s| s.rest[0].abs() > 1e-6).filter_map(|s| ch(&format!("{}:pos.x", s.effector)).map(|i| (i, s.rest[0].signum()))).collect();
    let mut arch_targets = Vec::new();
    let mut arch_max = 1e-6f32;
    if let Some(chain) = trunk.as_deref().and_then(|t| art.chain(t)) {
        let n = chain.joints.len();
        let raw: Vec<f32> = (0..n).map(|j| (std::f32::consts::PI * (j as f32 + 0.5) / n as f32).sin()).collect();
        arch_max = raw.iter().copied().fold(0.0f32, f32::max).max(1e-6);
        for (j, bone) in chain.joints.iter().enumerate() {
            for (name, ak) in arch_channels(art, bone) {
                if let (Some((_, k)), Some(i)) = (art.channel(&name), ch(&name)) {
                    arch_targets.push((i, raw[j], k.min, k.max, ak));
                }
            }
        }
    }
    let head_comp = |comp: &str| {
        let name = format!("{}:{comp}", head.as_deref()?);
        let (_, k) = art.channel(&name)?;
        Some((ch(&name)?, k.min, k.max))
    };
    let neck_list = |comp: &str| necks.iter().filter_map(|n| ch(&format!("{n}:{comp}"))).collect::<Vec<_>>();
    ExpandPlan {
        attitudes,
        tuck: ch("attitude:tuck"),
        posture: ch("attitude:posture"),
        crouch: ch("attitude:crouch"),
        lean: ch("attitude:lean"),
        shift: ch("attitude:shift"),
        stance: ch("attitude:stance_width"),
        arch: ch("attitude:arch"),
        tuck_targets,
        posture_targets,
        move_x: ch("body:move.x"),
        move_y: ch("body:move.y"),
        move_z: ch("body:move.z"),
        body_pitch: ch("body:pitch"),
        body_roll: ch("body:roll"),
        raise_limit,
        drop_limit,
        height: art.body.height,
        l,
        half_stance,
        stance_targets,
        arch_targets,
        arch_max,
        look_pitch: ch("look:pitch"),
        look_yaw: ch("look:yaw"),
        neck_bend: neck_list("bend"),
        neck_sway: neck_list("sway"),
        head_pitch: head_comp("pitch"),
        head_yaw: head_comp("yaw"),
    }
}

/// [`crate::expand_attitudes`] on a dense state indexed by `plan.table`: the attitude channels
/// are returned to neutral and their contributions added onto the lower channels.
pub fn expand_attitudes_dense(plan: &SolvePlan, dense: &mut DenseState) {
    let e = &plan.expand;
    let t = &plan.table;
    let att = |d: &DenseState, i: Ch| i.map_or(0.0, |i| d.0.get(i).copied().unwrap_or(t.neutral[i]) - t.neutral[i]);
    let tuck = att(dense, e.tuck);
    let posture = att(dense, e.posture);
    let crouch = att(dense, e.crouch) + 0.2 * tuck;
    let lean = att(dense, e.lean);
    let shift = att(dense, e.shift);
    let stance = att(dense, e.stance);
    let arch = att(dense, e.arch);
    let look_pitch = att(dense, e.look_pitch);
    let look_yaw = att(dense, e.look_yaw);
    for &i in &e.attitudes {
        if let Some(x) = dense.0.get_mut(i) {
            *x = t.neutral[i];
        }
    }
    if tuck != 0.0 {
        for &(i, f) in &e.tuck_targets {
            add(dense, i, f * tuck);
        }
    }
    if posture != 0.0 {
        for &(i, f) in &e.posture_targets {
            add(dense, i, f * posture);
        }
        if let Some(my) = e.move_y {
            let cur = val(dense, Some(my));
            let mut target = cur + 0.04 * posture;
            if let Some(limit) = e.raise_limit {
                if target > cur {
                    target = target.min(cur.max(limit));
                }
            }
            add(dense, my, target - cur);
        }
    }
    if crouch != 0.0 {
        if let Some(my) = e.move_y {
            let cur = val(dense, Some(my));
            let mut target = cur - 0.45 * crouch * e.height / e.l;
            if let Some(limit) = e.drop_limit {
                if target < cur {
                    target = target.max(cur.min(limit));
                }
            }
            add(dense, my, target - cur);
        }
    }
    if lean != 0.0 {
        if let Some(i) = e.move_z {
            add(dense, i, 0.12 * lean);
        }
        if let Some(i) = e.body_pitch {
            add(dense, i, 6.0 * lean);
        }
    }
    if shift != 0.0 {
        if let Some(i) = e.move_x {
            add(dense, i, shift * e.half_stance / e.l);
        }
        if let Some(i) = e.body_roll {
            add(dense, i, -3.0 * shift);
        }
    }
    if stance != 0.0 {
        for &(i, sign) in &e.stance_targets {
            add(dense, i, 0.15 * stance * sign);
        }
    }
    if arch != 0.0 {
        for &(i, raw, lo, hi, ak) in &e.arch_targets {
            let d = -(arch * raw / e.arch_max) * ak;
            let cur = val(dense, Some(i));
            let next = range_map(range_unmap(cur, lo, hi) + d, lo, hi);
            add(dense, i, next - cur);
        }
    }
    for (v, necks, head) in [(look_pitch, &e.neck_bend, e.head_pitch), (look_yaw, &e.neck_sway, e.head_yaw)] {
        if v == 0.0 {
            continue;
        }
        for &i in necks {
            add(dense, i, v);
        }
        if let Some((i, lo, hi)) = head {
            add(dense, i, v * if v >= 0.0 { hi } else { -lo });
        }
    }
}

/// [`crate::apply_drivers`] on a dense state: every driver in list order adds its contribution
/// to its target. `contributions` is cleared and receives one value per resolved driver.
pub fn apply_drivers_dense(plan: &SolvePlan, dense: &mut DenseState, contributions: &mut Vec<f32>) {
    contributions.clear();
    for d in &plan.drivers {
        let v = val(dense, Some(d.source));
        let c = d.factor * (v - d.neutral) / d.scale + d.offset;
        add(dense, d.target, c);
        contributions.push(c);
    }
}

fn note_clamp(notes: &mut Vec<SolveNote>, channel: &str, wanted: f32, got: f32) {
    if (wanted - got).abs() > CLAMP_NOTE_DEG {
        notes.push(SolveNote::Clamp(ClampNote { channel: channel.to_string(), wanted, got }));
    }
}

/// Weighted goals on one target combined with its unconstrained end pose (normalised weights).
fn blend_goals<'a, I>(pos: Vec3, rot: Quat, goals: I, bind_end: Quat, id: &str, notes: &mut Vec<SolveNote>) -> (Vec3, Quat)
where
    I: Iterator<Item = &'a Goal> + Clone,
{
    let raw: f32 = goals.clone().map(|g| g.weight.max(0.0)).sum();
    if raw > 1.0 + 1e-6 {
        notes.push(SolveNote::Conflict(ConflictNote { effector: id.to_string(), weight: raw }));
    }
    let norm = raw.max(1.0);
    let mut p = pos * (1.0 - raw / norm);
    let mut q = rot;
    for g in goals {
        let w = g.weight.max(0.0) / norm;
        p += v3(g.position) * w;
        if let Some(pitch) = g.pitch {
            q = q.slerp(Quat::from_rotation_x(pitch.to_radians()) * bind_end, w);
        }
    }
    (p, q)
}

impl SolvePlan {
    #[inline]
    fn add_norm(&self, norm: &mut [[f32; 3]], b: usize, x: f32, y: f32, z: f32) {
        match self.kinds[b] {
            JointKind::Ball => {
                norm[b][0] += x;
                norm[b][1] += y;
                norm[b][2] += z;
            }
            JointKind::Hinge => norm[b][0] += x,
            JointKind::Fixed => {}
        }
    }
}

/// Solve a dense state (indexed by `plan.table`, already through attitude expansion) to a pose,
/// in the published order of application. Allocates only the output pose and the notes; the
/// buffers live in `scratch`. Goals are resolved by id once per goal.
pub fn solve_pose_planned(plan: &SolvePlan, rig: &RigData, dense: &DenseState, opts: &SolveOptions, scratch: &mut SolveScratch) -> Solved {
    if plan.table.is_neutral(dense) && opts.goals.is_empty() {
        return Solved { pose: Pose { locals: plan.bind.clone(), morphs: BTreeMap::new() }, notes: Vec::new() };
    }
    let n = plan.n;
    let l = plan.l;
    let limits = opts.limits;
    let SolveScratch { norm, trans, scale, mats, rots, goals: goal_targets } = scratch;
    norm.clear();
    norm.resize(n, [0.0; 3]);
    trans.clear();
    trans.resize(n, Vec3::ZERO);
    scale.clear();
    scale.resize(n, Vec3::ONE);
    let mut morphs: BTreeMap<String, f32> = BTreeMap::new();
    let mut notes: Vec<SolveNote> = Vec::new();
    let j_of = |b: usize| &rig.bones[b].joint;

    // Stage 2: chains.
    for c in &plan.chains {
        let g = |k: usize| val(dense, c.ch[k]);
        let (bend, sway, twist, bias, curl, curl_side, lift, turn) = (g(0), g(1), g(2), g(3), g(4), g(5), g(6), g(7));
        let (amp, phase, count) = (g(8), g(9), g(10));
        let stretch = g(11).clamp(c.stretch_range.0, c.stretch_range.1);
        let nj = c.n;
        let span = nj.saturating_sub(1).max(1) as f32;
        let raw_u = |j: usize| (1.0 + bias * (2.0 * j as f32 / span - 1.0)).max(0.0);
        let mut m = 0.0f32;
        if nj > 1 {
            for j in 0..nj {
                m = m.max(raw_u(j));
            }
        }
        for &(j, b, ax) in &c.joints {
            let uniform = if nj <= 1 || m <= 0.0 { 1.0 } else { raw_u(j) / m };
            let curl_w = if nj == 1 { 1.0 } else { j as f32 / span };
            let base_w = if j == 0 { 1.0 } else { 0.0 };
            let wave = if amp != 0.0 { amp * (std::f32::consts::TAU * (count * j as f32 / span - phase)).sin() } else { 0.0 };
            let up = bend * uniform + curl * curl_w + lift * base_w;
            let side = sway * uniform + curl_side * curl_w + turn * base_w + wave;
            let x = up * ax.lift[0] + side * ax.yaw[0];
            let z = up * ax.lift[1] + side * ax.yaw[1];
            let y = twist * uniform;
            plan.add_norm(norm, b, x, y, z);
            if stretch != 0.0 {
                let f = 1.0 + stretch;
                let c = 1.0 / f.sqrt();
                scale[b] *= Vec3::new(c, f, c);
            }
        }
    }

    // Orients.
    for o in &plan.orients {
        let j = j_of(o.bone);
        let (p, w) = (val(dense, o.pitch), val(dense, o.yaw));
        let x = range_unmap(p * o.axes.lift[0] + w * o.axes.yaw[0], j.min_deg[0], j.max_deg[0]);
        let z = range_unmap(p * o.axes.lift[1] + w * o.axes.yaw[1], j.min_deg[2], j.max_deg[2]);
        let y = range_unmap(val(dense, o.roll), j.min_deg[1], j.max_deg[1]);
        plan.add_norm(norm, o.bone, x, y, z);
    }

    // Gaze (stage 6).
    if let Some(gz) = &plan.gaze {
        let (yaw, pitch, converge) = (val(dense, gz.yaw), val(dense, gz.pitch), val(dense, gz.converge));
        for &(b, side, ax) in &gz.eyes {
            let j = j_of(b);
            let (mut ey, ep) = match side {
                EyeSide::Left => (val(dense, gz.left.0) + yaw + converge * j.min_deg[2], val(dense, gz.left.1) + pitch),
                EyeSide::Right => (val(dense, gz.right.0) + yaw + converge * j.max_deg[2], val(dense, gz.right.1) + pitch),
                EyeSide::Center => (yaw, pitch),
            };
            if !ey.is_finite() {
                ey = 0.0;
            }
            let sx = ep * ax.lift[0] + ey * ax.yaw[0];
            let sz = ep * ax.lift[1] + ey * ax.yaw[1];
            plan.add_norm(norm, b, range_unmap(sx, j.min_deg[0], j.max_deg[0]), 0.0, range_unmap(sz, j.min_deg[2], j.max_deg[2]));
        }
    }

    // Face.
    for f in &plan.face {
        let v = val(dense, f.ch);
        if f.shape {
            if v != 0.0 {
                if let FaceTarget::Morph(m) = &f.target {
                    morphs.insert(m.clone(), v);
                }
            }
            continue;
        }
        let eff = match f.blink {
            Some(blink) => {
                let b = if blink.is_some() { val(dense, blink) } else { 0.0 };
                (v + b * (1.0 - v)).clamp(f.range.0, f.range.1)
            }
            None => v,
        };
        if eff == 0.0 {
            continue;
        }
        match &f.target {
            FaceTarget::Bone(b) => plan.add_norm(norm, *b, eff, 0.0, 0.0),
            FaceTarget::Morph(m) => {
                morphs.insert(m.clone(), eff);
            }
        }
    }

    // Stage 3: joints.
    for jp in &plan.joints {
        let b = jp.bone;
        let j = j_of(b);
        match plan.kinds[b] {
            JointKind::Ball => plan.add_norm(
                norm,
                b,
                range_unmap(val(dense, jp.rot[0]), j.min_deg[0], j.max_deg[0]),
                range_unmap(val(dense, jp.rot[1]), j.min_deg[1], j.max_deg[1]),
                range_unmap(val(dense, jp.rot[2]), j.min_deg[2], j.max_deg[2]),
            ),
            JointKind::Hinge => plan.add_norm(norm, b, range_unmap(val(dense, jp.rot[0]), j.min_deg[0], j.max_deg[0]), 0.0, 0.0),
            JointKind::Fixed => {}
        }
        trans[b] += Vec3::new(val(dense, jp.t[0]), val(dense, jp.t[1]), val(dense, jp.t[2])) * l;
        scale[b] *= Vec3::new(val_or(dense, jp.s[0], 1.0), val_or(dense, jp.s[1], 1.0), val_or(dense, jp.s[2], 1.0));
    }

    // Summed excursions to angles, then the limit policy (stage 7).
    let mut locals: Vec<Transform> = plan.bind.clone();
    for b in 1..n {
        let j = j_of(b);
        let nv = norm[b];
        if nv != [0.0; 3] {
            let m = |k: usize| range_map(nv[k], j.min_deg[k], j.max_deg[k]);
            let r = match plan.kinds[b] {
                JointKind::Ball => {
                    let (sx, tw, sz) = (m(0), m(1), m(2));
                    let key = &plan.swing_key[b];
                    let (lx, lz) = limit_swing(sx, sz, j, limits(key));
                    note_clamp(&mut notes, key, sx.hypot(sz), lx.hypot(lz));
                    let key = &plan.twist_key[b];
                    let lt = limit_angle(tw, j.min_deg[1], j.max_deg[1], limits(key));
                    note_clamp(&mut notes, key, tw, lt);
                    swing_twist_q(lx, lz, lt)
                }
                JointKind::Hinge => {
                    let a = m(0);
                    let key = &plan.rx_key[b];
                    let la = limit_angle(a, j.min_deg[0], j.max_deg[0], limits(key));
                    note_clamp(&mut notes, key, a, la);
                    Quat::from_rotation_x(la.to_radians())
                }
                JointKind::Fixed => Quat::IDENTITY,
            };
            locals[b].rotation = (plan.bind_q[b] * r).normalize().to_array();
        }
        if trans[b] != Vec3::ZERO {
            locals[b].translation = (v3(plan.bind[b].translation) + trans[b]).to_array();
        }
        if scale[b] != Vec3::ONE {
            locals[b].scale = (v3(plan.bind[b].scale) * scale[b]).to_array();
        }
    }

    // Stage 4: body.
    let body_b = plan.body.as_ref().map(|bp| bp.bone);
    if let Some(bp) = &plan.body {
        let b = bp.bone;
        let mv = Vec3::new(val(dense, bp.mv[0]), val(dense, bp.mv[1]), val(dense, bp.mv[2]));
        let (pitch, yaw, roll, squash) = (val(dense, bp.pitch), val(dense, bp.yaw), val(dense, bp.roll), val(dense, bp.squash));
        if mv != Vec3::ZERO || pitch != 0.0 || yaw != 0.0 || roll != 0.0 || squash != 0.0 {
            let lp = limit_angle(pitch, bp.pitch_range.0, bp.pitch_range.1, limits("body:pitch"));
            note_clamp(&mut notes, "body:pitch", pitch, lp);
            let lr = limit_angle(roll, bp.roll_range.0, bp.roll_range.1, limits("body:roll"));
            note_clamp(&mut notes, "body:roll", roll, lr);
            let rb = Quat::from_rotation_z(lr.to_radians()) * Quat::from_rotation_x(lp.to_radians()) * Quat::from_rotation_y(yaw.to_radians());
            forward_into(rig, &locals, mats, rots);
            let parent = rig.bones[b].parent.map_or(Quat::IDENTITY, |p| rots[p as usize]);
            let local = quat_of(locals[b].rotation);
            locals[b].rotation = (parent.inverse() * rb * parent * local).normalize().to_array();
            locals[b].translation = (v3(locals[b].translation) + parent.inverse() * (mv * l)).to_array();
            let s = squash.clamp(bp.squash_range.0, bp.squash_range.1);
            if s != 0.0 {
                let f = 1.0 + s;
                let c = 1.0 / f.sqrt();
                let t = v3(locals[b].scale) * Vec3::new(c, f, c);
                locals[b].scale = t.to_array();
            }
        }
    }

    // Stage 5: effectors with ik > 0 and every goal.
    goal_targets.clear();
    for g in opts.goals {
        let t = plan.target(&g.effector);
        if t.is_none() {
            notes.push(SolveNote::Unbound(UnboundNote { channel: g.effector.clone() }));
        }
        goal_targets.push(t);
    }
    let goals_of = |t: GoalTarget| opts.goals.iter().zip(goal_targets.iter()).filter(move |(_, x)| **x == Some(t)).map(|(g, _)| g);
    for (k, e) in plan.effectors.iter().enumerate() {
        let g = |i: usize| val(dense, e.ch[i]);
        let ik = g(0).clamp(0.0, 1.0);
        let has_goals = goals_of(GoalTarget::Effector(k)).next().is_some();
        if ik <= 0.0 && !has_goals {
            continue;
        }
        if !e.complete {
            continue;
        }
        let end = e.end;
        forward_into(rig, &locals, mats, rots);
        let contact_fk = mats[end].transform_point3(e.contact_local);
        let follow = g(1).clamp(0.0, 1.0);
        let (d_rot, body_now, body_bind) = match body_b {
            Some(bb) => ((rots[bb] * plan.frames.rot[bb].inverse()).normalize(), mats[bb].w_axis.truncate(), plan.frames.pos[bb]),
            None => (Quat::IDENTITY, Vec3::ZERO, Vec3::ZERO),
        };
        let rest = e.rest.lerp(body_now + d_rot * (e.rest - body_bind), follow);
        let off = Vec3::new(g(2), g(3), g(4)) * l;
        let mut target = rest + off.lerp(d_rot * off, follow);
        let bind_end = plan.frames.rot[end];
        let mut q_goal = Quat::from_rotation_x(g(5).to_radians()) * bind_end * Quat::from_rotation_y(g(6).to_radians());
        if g(6) != 0.0 && !e.end_ball {
            // A hinged or fixed end segment cannot turn about its own axis.
            notes.push(SolveNote::Unbound(UnboundNote { channel: e.roll_channel.clone() }));
        }
        let toe = g(7);
        if toe != 0.0 {
            let distal = target + q_goal * (Vec3::new(0.0, e.end_len, 0.0) - e.contact_local);
            let r = Quat::from_rotation_x(toe.to_radians());
            target = distal + r * (target - distal);
            q_goal = r * q_goal;
        }
        let (mut pos, mut rot) = if ik >= 1.0 { (target, q_goal) } else { (contact_fk.lerp(target, ik), rots[end].slerp(q_goal, ik)) };
        if has_goals {
            (pos, rot) = blend_goals(pos, rot, goals_of(GoalTarget::Effector(k)), bind_end, &e.id, &mut notes);
        }
        let stretch = limit_angle(g(9), e.stretch_range.0, e.stretch_range.1, limits(&e.stretch_key));
        let got = match &e.geom {
            Some(geom) => {
                let hip = mats[geom.upper].w_axis.truncate();
                let sol = geom.solve(hip, pos, rot, g(8).to_radians(), stretch);
                let parent = rig.bones[geom.upper].parent.map_or(Quat::IDENTITY, |p| rots[p as usize]);
                geom.apply(&mut locals, parent, &sol, stretch);
                sol.contact
            }
            None => {
                if stretch != 0.0 {
                    let f = 1.0 + stretch;
                    let c = 1.0 / f.sqrt();
                    for &b in &e.bones {
                        let s = v3(locals[b].scale) * Vec3::new(c, f, c);
                        locals[b].scale = s.to_array();
                    }
                }
                solve_dls(rig, &mut locals, &e.bones, e.contact_local, pos, limits)
            }
        };
        let short = (got - pos).length();
        if short > REACH_NOTE_M {
            notes.push(SolveNote::Unreachable(UnreachableNote { effector: e.id.clone(), distance_short: short }));
        }
    }
    for (k, c) in plan.chain_goals.iter().enumerate() {
        if goals_of(GoalTarget::Chain(k)).next().is_none() {
            continue;
        }
        let Some(&end) = c.bones.last() else {
            continue;
        };
        let end_local = Vec3::new(0.0, rig.bones[end].length, 0.0);
        forward_into(rig, &locals, mats, rots);
        let tip = mats[end].transform_point3(end_local);
        let (pos, _) = blend_goals(tip, Quat::IDENTITY, goals_of(GoalTarget::Chain(k)), Quat::IDENTITY, &c.id, &mut notes);
        let got = solve_dls(rig, &mut locals, &c.bones, end_local, pos, limits);
        let short = (got - pos).length();
        if short > REACH_NOTE_M {
            notes.push(SolveNote::Unreachable(UnreachableNote { effector: c.id.clone(), distance_short: short }));
        }
    }

    Solved { pose: Pose { locals, morphs }, notes }
}
