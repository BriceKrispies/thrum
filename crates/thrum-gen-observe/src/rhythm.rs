//! Rhythm signals (docs/observatory.md section 7.5): holds and moves per part, onset order
//! between parts in their parent frames, follower lag, move shape and the fast-to-slow
//! contrast, plus the pose-space twinning score of section 7.3. Signals, never verdicts.

use crate::constants::*;
use crate::context::{channel_range, landmark_bone, owning_control, parent_control};
use crate::sample::{SampleSet, TrailFrame, Which};
use crate::trajectory::move_runs;
use crate::util::{best_lag, diff1, percentile};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use thrum_gen_core::Result;
use thrum_gen_core::Side;
use thrum_gen_motion::PoseRole;
use thrum_gen_perform::CompiledPerformance;
use thrum_gen_rig::{Articulation, ControlKind};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartSpec {
    pub part: String,
    pub landmark: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RhythmOptions {
    /// Parts to measure; the default groups when `None`.
    #[serde(default)]
    pub parts: Option<Vec<PartSpec>>,
    /// One frame for the whole report instead of each part's parent frame.
    #[serde(default)]
    pub frame: Option<TrailFrame>,
    /// Extra (driver, follower) landmark pairs for follower lag.
    #[serde(default)]
    pub pairs: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub from_s: f32,
    pub to_s: f32,
    pub duration: f32,
    pub beat: String,
    #[serde(rename = "peak_speed_L_s")]
    pub peak_speed_l_s: Option<f32>,
    pub peak_t: Option<f32>,
    pub still: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BeatSpeed {
    pub beat: String,
    #[serde(rename = "peak_speed_L_s")]
    pub peak_speed_l_s: f32,
    pub peak_t: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartRhythm {
    pub part: String,
    pub landmark: String,
    /// The frame onsets were measured in.
    pub frame: TrailFrame,
    pub holds: Vec<Run>,
    pub moves: Vec<Run>,
    pub per_beat: Vec<BeatSpeed>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartOnset {
    pub part: String,
    pub onset_s: Option<f32>,
    pub lag_s: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OnsetOrder {
    pub from_key: String,
    pub to_key: String,
    pub purpose: String,
    pub parts: Vec<PartOnset>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FollowerLag {
    pub follower: String,
    pub driver: String,
    pub frame: TrailFrame,
    pub lag_s: Option<f32>,
    pub rho: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MoveShape {
    pub part: String,
    pub from_s: f32,
    pub to_s: f32,
    /// In L.
    pub anticipation_depth: f32,
    pub depth_fraction: f32,
    pub anticipation_lead: f32,
    /// In L.
    pub overshoot: f32,
    pub settle_time: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TwinningSummary {
    pub min: f32,
    pub t_min: f32,
    pub max: f32,
    pub t_max: f32,
    pub mean: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RhythmReport {
    pub parts: Vec<PartRhythm>,
    pub onsets: Vec<OnsetOrder>,
    pub followers: Vec<FollowerLag>,
    pub anticipation: Vec<MoveShape>,
    pub contrast: f32,
    pub twinning: Option<TwinningSummary>,
    /// Gait numbers, when some support plants more than once.
    #[serde(default)]
    pub walk: Option<WalkQuality>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SupportGait {
    pub support: String,
    /// Share of the samples the support is planted.
    pub duty_factor: f32,
    pub stances: usize,
    /// Mean distance between successive touch-downs, in L.
    #[serde(rename = "stride_L")]
    pub stride_l: Option<f32>,
    /// Mean time between successive touch-downs, s.
    pub cycle_s: Option<f32>,
    /// Touch-down phase relative to the first support, `0..1` of its cycle.
    pub phase: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WalkQuality {
    pub supports: Vec<SupportGait>,
    #[serde(rename = "stride_L")]
    pub stride_l: Option<f32>,
    pub cycle_s: Option<f32>,
    /// Touch-downs per second over all supports.
    pub cadence_hz: f32,
    #[serde(rename = "body_vertical_range_L")]
    pub body_vertical_range_l: f32,
    pub pitch_range_deg: f32,
    pub roll_range_deg: f32,
    /// Head vertical range over body vertical range (`None` when the body does not rise or fall).
    pub head_stabilisation: Option<f32>,
}

fn mean(v: &[f32]) -> Option<f32> {
    (!v.is_empty()).then(|| v.iter().sum::<f32>() / v.len() as f32)
}

/// Gait numbers measured from the planted contacts of the frames (plans, steps, leaps and
/// plants alike) and from the body and head landmarks, in L, seconds and degrees.
pub fn walk_quality(set: &SampleSet) -> Result<WalkQuality> {
    let c = set.compiled();
    let art = c.articulation();
    let l = set.reference_length();
    let t = set.times_of(Which::Grid);
    let n = t.len().max(1);
    let data = set.data(Which::Grid);
    let mut supports = Vec::new();
    let mut downs_all = 0usize;
    let mut first_down: Vec<Option<f32>> = Vec::new();
    for s in &art.supports {
        let id = c.effector_id(&s.effector);
        let planted: Vec<bool> = data
            .iter()
            .map(|d| id.is_some_and(|id| d.frame.contacts.iter().any(|k| k.effector == id && k.state == thrum_gen_perform::ContactPhase::Planted)))
            .collect();
        let p = set.positions(Which::Grid, &s.effector, &TrailFrame::World {})?;
        let stances = crate::util::runs(&planted);
        let downs: Vec<usize> = stances.iter().map(|r| r.0).filter(|&a| a > 0).collect();
        downs_all += downs.len();
        let strides: Vec<f32> = downs.windows(2).map(|w| Vec3::new(p[w[1]].x - p[w[0]].x, 0.0, p[w[1]].z - p[w[0]].z).length() / l).collect();
        let cycles: Vec<f32> = downs.windows(2).map(|w| t[w[1]] - t[w[0]]).collect();
        first_down.push(downs.first().map(|&i| t[i]));
        supports.push(SupportGait {
            support: s.effector.clone(),
            duty_factor: planted.iter().filter(|x| **x).count() as f32 / n as f32,
            stances: stances.len(),
            stride_l: mean(&strides),
            cycle_s: mean(&cycles),
            phase: None,
        });
    }
    let cycle_s = mean(&supports.iter().filter_map(|s| s.cycle_s).collect::<Vec<_>>());
    if let (Some(cyc), Some(Some(t0))) = (cycle_s, first_down.first()) {
        for (s, td) in supports.iter_mut().zip(&first_down) {
            if let Some(td) = td {
                s.phase = Some(((td - t0) / cyc).rem_euclid(1.0));
            }
        }
    }
    let range = |name: &str| -> Result<f32> {
        let p = set.positions(Which::Grid, name, &TrailFrame::World {})?;
        let (lo, hi) = p.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), q| (a.min(q.y), b.max(q.y)));
        Ok(if hi >= lo { hi - lo } else { 0.0 })
    };
    let body = range("body")?;
    let head = if art.landmarks.contains_key("head") { Some(range("head")?) } else { None };
    let bone = c.rig().bones.iter().position(|b| b.id == art.body.bone);
    let (mut pitch, mut roll) = ((f32::INFINITY, f32::NEG_INFINITY), (f32::INFINITY, f32::NEG_INFINITY));
    if let Some(b) = bone {
        for d in data {
            let m = d.root * d.mats[b];
            let fwd = m.transform_vector3(Vec3::Y).normalize_or_zero();
            let side = m.transform_vector3(Vec3::X).normalize_or_zero();
            let pa = fwd.y.clamp(-1.0, 1.0).asin().to_degrees();
            let ra = side.y.clamp(-1.0, 1.0).asin().to_degrees();
            pitch = (pitch.0.min(pa), pitch.1.max(pa));
            roll = (roll.0.min(ra), roll.1.max(ra));
        }
    }
    let span = |r: (f32, f32)| if r.1 >= r.0 { r.1 - r.0 } else { 0.0 };
    let duration = (set.to - set.from).max(1e-6);
    Ok(WalkQuality {
        stride_l: mean(&supports.iter().filter_map(|s| s.stride_l).collect::<Vec<_>>()),
        cycle_s,
        cadence_hz: downs_all as f32 / duration,
        body_vertical_range_l: body / l,
        pitch_range_deg: span(pitch),
        roll_range_deg: span(roll),
        head_stabilisation: head.filter(|_| body > 1e-6).map(|h| h / body),
        supports,
    })
}

/// The default parts: eyes, head, trunk, each foot, the tail tip and the ear tips.
pub fn default_parts(art: &Articulation) -> Vec<PartSpec> {
    let mut out = Vec::new();
    let has = |n: &str| art.landmarks.contains_key(n);
    if has("eye.left") {
        out.push(PartSpec { part: "eyes".into(), landmark: "eye.left".into() });
    } else if let Some(b) = art.control("gaze").and_then(|g| g.bones.first()) {
        out.push(PartSpec { part: "eyes".into(), landmark: format!("bone:{b}") });
    }
    if has("head") {
        out.push(PartSpec { part: "head".into(), landmark: "head".into() });
    }
    if has("body") {
        out.push(PartSpec { part: "trunk".into(), landmark: "body".into() });
    }
    for s in &art.supports {
        if has(&s.effector) {
            out.push(PartSpec { part: s.effector.clone(), landmark: s.effector.clone() });
        }
    }
    for t in art.group("tail") {
        let tip = format!("{t}.tip");
        if has(&tip) {
            out.push(PartSpec { part: t.clone(), landmark: tip });
        }
    }
    for e in art.group("ears") {
        let tip = format!("{e}.tip");
        if has(&tip) {
            out.push(PartSpec { part: e.clone(), landmark: tip });
        }
    }
    out
}

/// The parent frame of a landmark: the frame of the nearest ancestor control of the control
/// that owns its bone (the root frame when there is none).
pub fn part_frame(art: &Articulation, rig: &thrum_gen_core::RigData, landmark: &str) -> TrailFrame {
    let Some(bone) = landmark_bone(art, landmark) else { return TrailFrame::Root {} };
    let Some(own) = owning_control(art, &bone) else { return TrailFrame::Root {} };
    match parent_control(art, rig, &own.id) {
        Some((c, _)) => TrailFrame::Parent { control: c },
        None => TrailFrame::Root {},
    }
}

/// The frame follower lag is measured in for a chain: the parent frame of the control that
/// drives the chain's base.
fn follower_frame(art: &Articulation, rig: &thrum_gen_core::RigData, chain: &str) -> TrailFrame {
    match parent_control(art, rig, chain) {
        Some((driver, _)) => match parent_control(art, rig, &driver) {
            Some((p, _)) => TrailFrame::Parent { control: p },
            None => TrailFrame::Root {},
        },
        None => TrailFrame::Root {},
    }
}

/// Twinning of a control state (section 7.3): over mirror pairs, `1 - mean(d)` with
/// `d = |v_left - s v_right| / (max - min)`; components with both sides within 1% of neutral are
/// skipped. `None` when nothing is counted.
pub fn twinning(c: &CompiledPerformance, channels: &[f32]) -> Option<f32> {
    let art = c.articulation();
    let mut sum = 0.0f32;
    let mut n = 0usize;
    for ctl in art.controls.iter().filter(|c| c.side == Side::Left && c.kind != ControlKind::Joint) {
        let Some(partner) = ctl.mirror.as_deref() else { continue };
        for k in &ctl.components {
            let left = format!("{}:{}", ctl.id, k.name);
            let right = format!("{partner}:{}", k.name);
            let (Some(vl), Some(vr)) = (c.value_of(channels, &left), c.value_of(channels, &right)) else { continue };
            let range = channel_range(art, &left);
            if (vl - k.neutral).abs() <= 0.01 * range && (vr - k.neutral).abs() <= 0.01 * range {
                continue;
            }
            sum += ((vl - k.mirror_sign * vr).abs() / range).min(1.0);
            n += 1;
        }
    }
    (n > 0).then(|| 1.0 - sum / n as f32)
}

fn speed_l(set: &SampleSet, landmark: &str, frame: &TrailFrame) -> Result<(Vec<Vec3>, Vec<f32>)> {
    let p = set.positions(Which::Grid, landmark, frame)?;
    let l = set.reference_length();
    let s = diff1(&p, set.step).iter().map(|v| v.length() / l).collect();
    Ok((p, s))
}

/// The move shape of a run `[a, b]` of positions `p` on the grid `t`.
pub(crate) fn move_shape(part: &str, t: &[f32], p: &[Vec3], a: usize, b: usize, l: f32) -> Option<MoveShape> {
    let m = p[b] - p[a];
    let len = m.length();
    if len <= 1e-9 {
        return None;
    }
    let u = m / len;
    let h = if t.len() > 1 { t[1] - t[0] } else { 1.0 };
    let end = (b + (0.6 / h).round() as usize).min(p.len() - 1);
    let d: Vec<f32> = (a..=end).map(|i| (p[i] - p[a]).dot(u)).collect();
    let run = &d[..=b - a];
    let (imin, dmin) = run.iter().enumerate().fold((0, f32::INFINITY), |acc, (i, &x)| if x < acc.1 { (i, x) } else { acc });
    let (imax, _) = run.iter().enumerate().fold((0, f32::NEG_INFINITY), |acc, (i, &x)| if x > acc.1 { (i, x) } else { acc });
    let mut depth = (-dmin).max(0.0);
    let mut fraction = depth / len;
    if fraction < 0.05 {
        depth = 0.0;
        fraction = 0.0;
    }
    let mut lead = 0.0;
    if depth > 0.0 && imax > imin {
        let mut cross = None;
        for i in imin..imax {
            if d[i] <= 0.0 && d[i + 1] > 0.0 {
                let f = -d[i] / (d[i + 1] - d[i]);
                cross = Some(t[a + i] + f * (t[a + i + 1] - t[a + i]));
            }
        }
        if let Some(c) = cross {
            lead = c - t[a + imin];
        }
    }
    let overshoot = (d.iter().copied().fold(f32::NEG_INFINITY, f32::max) - len).max(0.0);
    let last = *d.last().unwrap_or(&0.0);
    let tol = (0.02 * len).max(0.005 * l);
    let mut settle = 0.0;
    for (k, x) in d.iter().enumerate().skip(b - a + 1) {
        if (x - last).abs() > tol {
            let next = (a + k + 1).min(p.len() - 1);
            settle = t[next] - t[b];
        }
    }
    Some(MoveShape {
        part: part.to_string(),
        from_s: t[a],
        to_s: t[b],
        anticipation_depth: depth / l,
        depth_fraction: fraction,
        anticipation_lead: lead,
        overshoot: overshoot / l,
        settle_time: settle,
    })
}

/// The rhythm report over the set's grid.
pub fn rhythm(set: &SampleSet, opts: &RhythmOptions, th: &Thresholds) -> Result<RhythmReport> {
    let c = set.compiled();
    let art = c.articulation();
    let rig = c.rig();
    let decl = set.declarations();
    let t = set.times_of(Which::Grid);
    let l = set.reference_length();
    let h = set.step;
    let parts = opts.parts.clone().unwrap_or_else(|| default_parts(art));
    let v_move = th.get(V_MOVE);
    let v_still = th.get(V_STILL);
    let hold_min = th.get(HOLD_MIN_S);
    let min_run = th.samples(MIN_RUN);
    let beat_of = |x: f32| decl.beat_at(x).map(|(b, _)| b.id.clone()).unwrap_or_default();
    let mut out_parts = Vec::new();
    let mut shapes = Vec::new();
    let mut peaks = Vec::new();
    let mut onset_speeds: Vec<(String, Vec<f32>)> = Vec::new();
    for part in &parts {
        let root_frame = opts.frame.clone().unwrap_or(TrailFrame::Root {});
        let (p, s) = speed_l(set, &part.landmark, &root_frame)?;
        let moves_idx = move_runs(&t, &s, th);
        let mut moves = Vec::new();
        for &(a, b) in &moves_idx {
            let k = (a..=b).max_by(|&i, &j| s[i].total_cmp(&s[j])).unwrap_or(a);
            peaks.push(s[k]);
            moves.push(Run {
                from_s: t[a],
                to_s: t[b],
                duration: t[b] - t[a],
                beat: beat_of(t[a]),
                peak_speed_l_s: Some(s[k]),
                peak_t: Some(t[k]),
                still: None,
            });
            if let Some(shape) = move_shape(&part.part, &t, &p, a, b, l) {
                shapes.push(shape);
            }
        }
        let mut holds = Vec::new();
        let mut gaps: Vec<(usize, usize)> = Vec::new();
        let mut prev_end: Option<usize> = None;
        for &(a, b) in &moves_idx {
            let start = prev_end.map_or(0, |e| e + 1);
            if a > start {
                gaps.push((start, a - 1));
            }
            prev_end = Some(b);
        }
        let start = prev_end.map_or(0, |e| e + 1);
        if start < t.len() {
            gaps.push((start, t.len() - 1));
        }
        for (a, b) in gaps {
            if b < a || b - a + 1 < min_run || t[b] - t[a] < hold_min - 1e-6 {
                continue;
            }
            let still = s[a..=b].iter().all(|x| *x < v_still);
            holds.push(Run { from_s: t[a], to_s: t[b], duration: t[b] - t[a], beat: beat_of(t[a]), peak_speed_l_s: None, peak_t: None, still: Some(still) });
        }
        let mut per_beat = Vec::new();
        for b in &decl.beats {
            let idx: Vec<usize> = (0..t.len()).filter(|&i| t[i] >= b.from_s - 1e-6 && t[i] <= b.to_s + 1e-6).collect();
            if let Some(&k) = idx.iter().max_by(|&&i, &&j| s[i].total_cmp(&s[j])) {
                per_beat.push(BeatSpeed { beat: b.id.clone(), peak_speed_l_s: s[k], peak_t: t[k] });
            }
        }
        let frame = opts.frame.clone().unwrap_or_else(|| part_frame(art, rig, &part.landmark));
        let (_, fs) = speed_l(set, &part.landmark, &frame)?;
        onset_speeds.push((part.part.clone(), fs));
        out_parts.push(PartRhythm { part: part.part.clone(), landmark: part.landmark.clone(), frame, holds, moves, per_beat });
    }
    // Onset order between consecutive key or hold poses.
    let mut keys: Vec<&crate::context::PoseKeyInfo> = decl.pose_keys.iter().filter(|k| matches!(k.role, PoseRole::Key | PoseRole::Hold)).collect();
    keys.dedup_by(|a, b| (a.t - b.t).abs() < 1e-6);
    let mut onsets = Vec::new();
    for w in keys.windows(2) {
        let (k0, k1) = (w[0], w[1]);
        let lo = t.partition_point(|&x| x < k0.t - 1e-6);
        let hi = t.partition_point(|&x| x <= k1.t + 1e-6);
        let mut list: Vec<PartOnset> = onset_speeds
            .iter()
            .map(|(part, s)| {
                let onset = (lo + 1..hi).find(|&i| s[i] > v_move && s[i - 1] <= v_move).map(|i| t[i]);
                PartOnset { part: part.clone(), onset_s: onset, lag_s: None }
            })
            .collect();
        list.sort_by(|a, b| match (a.onset_s, b.onset_s) {
            (Some(x), Some(y)) => x.total_cmp(&y).then(a.part.cmp(&b.part)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.part.cmp(&b.part),
        });
        let first = list.first().and_then(|p| p.onset_s);
        for p in &mut list {
            p.lag_s = match (p.onset_s, first) {
                (Some(x), Some(f)) => Some(x - f),
                _ => None,
            };
        }
        let purpose = decl.beat_at(k0.t).map(|(b, _)| b.purpose.clone()).unwrap_or_default();
        onsets.push(OnsetOrder { from_key: k0.id.clone(), to_key: k1.id.clone(), purpose, parts: list });
    }
    // Follower lag.
    let max_lag = (0.5 / h).round() as usize;
    let mut followers = Vec::new();
    let lag_of = |driver: &str, follower: &str, frame: TrailFrame, from: f32, to: f32| -> Result<FollowerLag> {
        let (_, a) = speed_l(set, driver, &frame)?;
        let (_, b) = speed_l(set, follower, &frame)?;
        let lo = t.partition_point(|&x| x < from - 1e-6);
        let hi = t.partition_point(|&x| x <= to + 1e-6).max(lo);
        let (k, rho) = best_lag(&a[lo..hi], &b[lo..hi], max_lag);
        Ok(FollowerLag { follower: follower.to_string(), driver: driver.to_string(), frame, lag_s: (rho >= 0.5).then_some(k as f32 * h), rho })
    };
    for d in &decl.dynamics {
        let Some(chain) = art.chain(&d.target) else { continue };
        let Some(base) = chain.joints.first() else { continue };
        let tip = format!("{}.tip", chain.control);
        if !art.landmarks.contains_key(&tip) {
            continue;
        }
        let frame = opts.frame.clone().unwrap_or_else(|| follower_frame(art, rig, &chain.control));
        followers.push(lag_of(&format!("bone:{base}"), &tip, frame, d.from_s, d.to_s)?);
    }
    for (driver, follower) in &opts.pairs {
        let frame = opts.frame.clone().unwrap_or(TrailFrame::Root {});
        followers.push(lag_of(driver, follower, frame, set.from, set.to)?);
    }
    let contrast = if peaks.is_empty() {
        1.0
    } else {
        let p10 = percentile(&peaks, 0.1);
        if p10 > 0.0 {
            percentile(&peaks, 0.9) / p10
        } else {
            0.0
        }
    };
    let mut tw: Option<TwinningSummary> = None;
    let mut acc = (0.0f32, 0usize);
    for (i, &ti) in t.iter().enumerate() {
        let Some(frame) = set.grid_frame(i) else { continue };
        if let Some(v) = twinning(c, &frame.channels) {
            acc.0 += v;
            acc.1 += 1;
            tw = Some(match tw {
                None => TwinningSummary { min: v, t_min: ti, max: v, t_max: ti, mean: 0.0 },
                Some(mut s) => {
                    if v < s.min {
                        s.min = v;
                        s.t_min = ti;
                    }
                    if v > s.max {
                        s.max = v;
                        s.t_max = ti;
                    }
                    s
                }
            });
        }
    }
    if let Some(s) = &mut tw {
        s.mean = acc.0 / acc.1.max(1) as f32;
    }
    let walk = walk_quality(set)?;
    let walk = walk.supports.iter().any(|s| s.stances >= 2).then_some(walk);
    Ok(RhythmReport { parts: out_parts, onsets, followers, anticipation: shapes, contrast, twinning: tw, walk })
}
