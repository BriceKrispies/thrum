//! Overlay plans (docs/observatory.md sections 4.4, 6 and 7): world-space geometry the runtime
//! projects and draws (polylines with per-vertex time and speed, ticks, markers, labels, gaze
//! rays, the line of action, contact discs, the footfall map, ghost time lists) and plot data.
//! No pixels here.

use crate::constants::*;
use crate::contact::{plan_footfalls, ContactReport, ContactStatus};
use crate::derivative::{DerivativeSeries, MotionEvent};
use crate::sample::{SampleSet, TrailFrame, Which};
use crate::trajectory::Trajectory;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_perform::{sample, ContactPhase};

pub const COLOR_GHOST_BEFORE: [u8; 3] = [70, 130, 230];
pub const COLOR_GHOST_AFTER: [u8; 3] = [240, 150, 60];
pub const COLOR_PLANTED: [u8; 3] = [60, 200, 90];
pub const COLOR_SWING: [u8; 3] = [110, 150, 190];
pub const COLOR_FREE: [u8; 3] = [190, 190, 190];
pub const COLOR_VIOLATED: [u8; 3] = [230, 50, 50];
pub const COLOR_EXCEPTION: [u8; 3] = [240, 190, 40];
pub const COLOR_GAZE: [u8; 3] = [190, 110, 230];
pub const COLOR_LINE_OF_ACTION: [u8; 3] = [245, 245, 245];
pub const BEAT_COLORS: [[u8; 3]; 8] =
    [[230, 80, 70], [240, 160, 50], [230, 210, 60], [110, 200, 90], [60, 190, 190], [70, 130, 230], [150, 100, 220], [220, 100, 180]];
pub const REVISION_COLORS: [[u8; 3]; 6] = [[50, 120, 230], [240, 140, 40], [70, 180, 90], [200, 70, 170], [60, 180, 180], [150, 110, 70]];

/// The trail speed ramp over `0..speed_ref`.
pub fn speed_color(speed: f32, speed_ref: f32) -> [u8; 3] {
    let stops: [(f32, [f32; 3]); 4] =
        [(0.0, [40.0, 70.0, 200.0]), (1.0 / 3.0, [40.0, 200.0, 220.0]), (2.0 / 3.0, [250.0, 220.0, 50.0]), (1.0, [230.0, 50.0, 40.0])];
    let u = if speed_ref > 0.0 { (speed / speed_ref).clamp(0.0, 1.0) } else { 0.0 };
    let i = stops.iter().rposition(|s| s.0 <= u).unwrap_or(0).min(2);
    let (a, b) = (stops[i], stops[i + 1]);
    let f = (u - a.0) / (b.0 - a.0);
    [0, 1, 2].map(|k| (a.1[k] + (b.1[k] - a.1[k]) * f).round() as u8)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrailColor {
    #[default]
    Speed,
    Beat,
    Flat,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverlayVertex {
    pub p: [f32; 3],
    pub t: f32,
    /// Metres per second.
    pub speed: f32,
    pub color: [u8; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Polyline {
    pub id: String,
    /// `trail`, `line_of_action`, `footfall_link`, `plan_error`.
    pub kind: String,
    pub frame: TrailFrame,
    pub vertices: Vec<OverlayVertex>,
    pub width_px: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tick {
    pub trail: String,
    pub t: f32,
    pub p: [f32; 3],
    /// Unit tangent of the trail at the tick (the dash is drawn perpendicular on screen).
    pub tangent: [f32; 3],
    /// Every fifth tick carries its time.
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    /// `pose_key`, `cusp`, `beat_start`, `event`, `landmark_end`.
    pub kind: String,
    pub id: String,
    pub t: f32,
    pub p: [f32; 3],
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ray {
    pub id: String,
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub color: [u8; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactDisc {
    pub support: String,
    pub t: f32,
    pub center: [f32; 3],
    pub radius: f32,
    pub normal: [f32; 3],
    pub color: [u8; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FootfallDisc {
    pub support: String,
    pub index: u32,
    pub center: [f32; 3],
    pub radius: f32,
    pub color: [u8; 3],
    /// The planned position, drawn as a ring.
    pub planned: Option<[f32; 3]>,
    /// True when measured and planned differ by more than `PLANT_TOLERANCE_DEFAULT`.
    pub off_plan: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FootfallMap {
    pub discs: Vec<FootfallDisc>,
    /// Successive footfalls of a support joined.
    pub links: Vec<Polyline>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GhostTime {
    pub t: f32,
    pub rel: f32,
    /// `cool` (earlier) or `warm` (later).
    pub tint: String,
    pub alpha: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OverlayPlan {
    pub polylines: Vec<Polyline>,
    pub ticks: Vec<Tick>,
    pub markers: Vec<Marker>,
    pub rays: Vec<Ray>,
    pub discs: Vec<ContactDisc>,
    pub footfall_map: Option<FootfallMap>,
    pub ghosts: Vec<GhostTime>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrailOverlayOptions {
    pub color: TrailColor,
    /// Default 1/24 s.
    pub tick_s: f32,
    /// Default `speed_ref` (3 L/s), in L/s.
    pub speed_ref_l_s: f32,
    pub keys: bool,
    pub labels: bool,
}

impl Default for TrailOverlayOptions {
    fn default() -> Self {
        TrailOverlayOptions { color: TrailColor::Speed, tick_s: 1.0 / 24.0, speed_ref_l_s: 3.0, keys: true, labels: true }
    }
}

/// Position, tangent and speed of a trajectory at `t` by linear interpolation of its samples.
fn at(traj: &Trajectory, t: f32) -> Option<(Vec3, Vec3, f32)> {
    let n = traj.t.len();
    if n == 0 {
        return None;
    }
    let i = traj.t.partition_point(|&x| x < t);
    if i < n && traj.t[i] == t {
        return Some((Vec3::from_array(traj.p[i]), Vec3::from_array(traj.tangent[i]), traj.speed[i]));
    }
    if i == 0 {
        return Some((Vec3::from_array(traj.p[0]), Vec3::from_array(traj.tangent[0]), traj.speed[0]));
    }
    if i >= n {
        return Some((Vec3::from_array(traj.p[n - 1]), Vec3::from_array(traj.tangent[n - 1]), traj.speed[n - 1]));
    }
    let (a, b) = (i - 1, i);
    let f = ((t - traj.t[a]) / (traj.t[b] - traj.t[a]).max(1e-9)).clamp(0.0, 1.0);
    let p = Vec3::from_array(traj.p[a]).lerp(Vec3::from_array(traj.p[b]), f);
    let tan = Vec3::from_array(traj.tangent[a]).lerp(Vec3::from_array(traj.tangent[b]), f).try_normalize().unwrap_or(Vec3::ZERO);
    Some((p, tan, traj.speed[a] + (traj.speed[b] - traj.speed[a]) * f))
}

/// The overlay of one trail: the polyline (coloured per vertex), a tick every `tick_s`, rings at
/// pose keys, crosses at cusps, labels at beat starts and the landmark id at the last point.
pub fn trail_overlay(set: &SampleSet, traj: &Trajectory, opts: &TrailOverlayOptions) -> Result<OverlayPlan> {
    if !(opts.tick_s.is_finite() && opts.tick_s > 0.0) {
        return Err(OntogenError::new("observe.tick", format!("tick step {} s is not positive", opts.tick_s)).hint("give a positive tick_s"));
    }
    let decl = set.declarations();
    let l = set.reference_length();
    let speed_ref = opts.speed_ref_l_s * l;
    let beat_color = |t: f32| decl.beats.iter().position(|b| t < b.to_s).unwrap_or(decl.beats.len().saturating_sub(1)) % 8;
    let vertices = traj
        .t
        .iter()
        .enumerate()
        .map(|(i, &t)| OverlayVertex {
            p: traj.p[i],
            t,
            speed: traj.speed[i],
            color: match opts.color {
                TrailColor::Speed => speed_color(traj.speed[i], speed_ref),
                TrailColor::Beat => BEAT_COLORS[beat_color(t)],
                TrailColor::Flat => [255, 255, 255],
            },
        })
        .collect();
    let mut plan = OverlayPlan {
        polylines: vec![Polyline { id: traj.landmark.clone(), kind: "trail".into(), frame: traj.frame.clone(), vertices, width_px: 2 }],
        ..Default::default()
    };
    let (Some(&from), Some(&to)) = (traj.t.first(), traj.t.last()) else { return Ok(plan) };
    let count = ((to - from) as f64 / opts.tick_s as f64 + 1e-4).floor() as usize + 1;
    for k in 0..count {
        let t = (from as f64 + k as f64 * opts.tick_s as f64) as f32;
        if let Some((p, tan, _)) = at(traj, t) {
            let label = (opts.labels && k % 5 == 0).then(|| format!("{:.3}s", t));
            plan.ticks.push(Tick { trail: traj.landmark.clone(), t, p: p.to_array(), tangent: tan.to_array(), label });
        }
    }
    if opts.keys {
        for key in decl.pose_keys.iter().filter(|k| k.t >= from - 1e-6 && k.t <= to + 1e-6) {
            if let Some((p, _, _)) = at(traj, key.t) {
                plan.markers.push(Marker {
                    kind: "pose_key".into(),
                    id: key.id.clone(),
                    t: key.t,
                    p: p.to_array(),
                    label: opts.labels.then(|| key.id.clone()),
                });
            }
        }
    }
    for &c in &traj.cusps {
        if let Some((p, _, _)) = at(traj, c) {
            plan.markers.push(Marker { kind: "cusp".into(), id: format!("cusp@{:.3}", c), t: c, p: p.to_array(), label: None });
        }
    }
    for b in decl.beats.iter().filter(|b| b.from_s >= from - 1e-6 && b.from_s <= to + 1e-6) {
        if let Some((p, _, _)) = at(traj, b.from_s) {
            plan.markers.push(Marker { kind: "beat_start".into(), id: b.id.clone(), t: b.from_s, p: p.to_array(), label: Some(b.id.clone()) });
        }
    }
    if let Some(p) = traj.p.last() {
        plan.markers.push(Marker { kind: "landmark_end".into(), id: traj.landmark.clone(), t: to, p: *p, label: Some(traj.landmark.clone()) });
    }
    Ok(plan)
}

/// Event markers on a trail.
pub fn event_markers(traj: &Trajectory, events: &[MotionEvent]) -> Vec<Marker> {
    events
        .iter()
        .filter(|e| e.subject == traj.landmark)
        .filter_map(|e| {
            at(traj, e.t).map(|(p, _, _)| Marker { kind: "event".into(), id: e.id.clone(), t: e.t, p: p.to_array(), label: Some(e.validator.clone()) })
        })
        .collect()
}

/// Gaze rays at `t`: from the eyes (or head) to the target of the active `look_at` or `aim`
/// constraint, else 2 L along the gaze.
pub fn gaze_overlay(set: &SampleSet, t: f32) -> Result<Vec<Ray>> {
    let c = set.compiled();
    if !(t >= -1e-5 && t <= c.duration() + 1e-5) {
        return Err(OntogenError::new("observe.time_range", format!("time {t} s is outside the performance")));
    }
    let s = set.evaluate_at(t.clamp(0.0, c.duration()));
    let Some((o, d)) = thrum_gen_perform::gaze(c, &s.frame) else { return Ok(Vec::new()) };
    let origin = Vec3::from_array(o);
    let target = set
        .declarations()
        .constraints
        .iter()
        .filter(|ci| ci.effective(t) > 0.0)
        .find_map(|ci| match &ci.spec {
            thrum_gen_motion::ConstraintSpec::LookAt { target, .. } | thrum_gen_motion::ConstraintSpec::Aim { target, .. } => {
                crate::validators::target_world(set, &s, target)
            }
            _ => None,
        })
        .unwrap_or(origin + Vec3::from_array(d) * 2.0 * set.reference_length());
    Ok(vec![Ray { id: "gaze".into(), from: o, to: target.to_array(), color: COLOR_GAZE }])
}

fn catmull_rom(p: &[Vec3], segments: usize) -> Vec<Vec3> {
    if p.len() < 2 {
        return p.to_vec();
    }
    let mut out = Vec::new();
    for i in 0..p.len() - 1 {
        let p0 = if i == 0 { p[0] } else { p[i - 1] };
        let (p1, p2) = (p[i], p[i + 1]);
        let p3 = if i + 2 < p.len() { p[i + 2] } else { p[i + 1] };
        for s in 0..segments {
            let u = s as f32 / segments as f32;
            let (u2, u3) = (u * u, u * u * u);
            out.push(0.5 * ((2.0 * p1) + (p2 - p0) * u + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * u2 + (3.0 * p1 - p0 - 3.0 * p2 + p3) * u3));
        }
    }
    out.push(*p.last().unwrap_or(&Vec3::ZERO));
    out
}

/// The line of action at `t`: through the trunk, neck and head bones in articulation order, from
/// the trunk's base to the head tip, as a Catmull-Rom curve with 8 segments per span.
pub fn line_of_action(set: &SampleSet, t: f32) -> Result<Polyline> {
    let c = set.compiled();
    let art = c.articulation();
    let rig = c.rig();
    let s = set.evaluate_at(t.clamp(0.0, c.duration()));
    let mut bones: Vec<String> = vec![art.body.bone.clone()];
    if let Some(trunk) = art.trunk().and_then(|tr| art.chain(tr)) {
        bones.extend(trunk.joints.iter().cloned());
    }
    for n in art.group("spine") {
        if Some(n.as_str()) != art.trunk() {
            if let Some(ch) = art.chain(n) {
                bones.extend(ch.joints.iter().cloned());
            }
        }
    }
    let mut head_last = None;
    if let Some(h) = art.head() {
        bones.extend(h.bones.iter().cloned());
        if let Some(skull) = h.bones.last() {
            head_last = rig
                .bones
                .iter()
                .rposition(|b| b.parent.is_some_and(|p| rig.bones[p as usize].id == *skull))
                .or_else(|| rig.bones.iter().position(|b| b.id == *skull));
        }
    }
    bones.dedup();
    let mut pts: Vec<Vec3> =
        bones.iter().filter_map(|b| rig.bones.iter().position(|x| x.id == *b)).map(|i| s.root.transform_point3(s.mats[i].w_axis.truncate())).collect();
    if let Some(i) = head_last {
        let len = rig.bones[i].length;
        pts.push(s.root.transform_point3(s.mats[i].transform_point3(Vec3::new(0.0, len, 0.0))));
    }
    let vertices = catmull_rom(&pts, 8).iter().map(|p| OverlayVertex { p: p.to_array(), t, speed: 0.0, color: COLOR_LINE_OF_ACTION }).collect();
    Ok(Polyline { id: "line_of_action".into(), kind: "line_of_action".into(), frame: TrailFrame::World {}, vertices, width_px: 3 })
}

/// Contact discs at sample time `t` (nearest sample of the report), coloured by state and red
/// where a violation holds.
pub fn contact_discs(set: &SampleSet, report: &ContactReport, t: f32) -> Result<Vec<ContactDisc>> {
    let i = set.nearest(t);
    let art = set.compiled().articulation();
    let scene = &set.performance().scene;
    let mut out = Vec::new();
    for s in &report.supports {
        let p = set.positions(Which::All, &s.effector, &TrailFrame::World {})?;
        let Some(q) = p.get(i) else { continue };
        let ti = s.series.t[i];
        let violated = s
            .spans
            .iter()
            .flat_map(|sp| sp.violations.iter())
            .chain(s.free_violations.iter())
            .any(|v| v.kind != ContactStatus::Holds && ti >= v.from_s - 1e-6 && ti <= v.to_s + 1e-6);
        let color = if violated {
            COLOR_VIOLATED
        } else {
            match s.series.state[i] {
                ContactPhase::Planted => COLOR_PLANTED,
                ContactPhase::Swing => COLOR_SWING,
                ContactPhase::Free => COLOR_FREE,
            }
        };
        let ground = Vec3::new(q.x, scene.height(q.x, q.z), q.z);
        out.push(ContactDisc {
            support: s.effector.clone(),
            t: ti,
            center: ground.to_array(),
            radius: art.support(&s.effector).map_or(0.0, |x| x.contact_radius),
            normal: scene.normal(q.x, q.z),
            color,
        });
    }
    Ok(out)
}

/// The footfall map: a disc per planned footfall at its measured position, linked per support,
/// with the plan as a ring and off-plan footfalls flagged.
pub fn footfall_map(set: &SampleSet, report: &ContactReport, th: &Thresholds) -> Result<FootfallMap> {
    let c = set.compiled();
    let art = c.articulation();
    let tol = th.get(PLANT_TOLERANCE_DEFAULT) * set.reference_length();
    let mut map = FootfallMap::default();
    let supports: Vec<String> = art.supports.iter().map(|s| s.effector.clone()).collect();
    for (k, support) in supports.iter().enumerate() {
        let p = set.positions(Which::All, support, &TrailFrame::World {})?;
        let t = set.times_of(Which::All);
        let mut centers = Vec::new();
        for f in plan_footfalls(c).iter().map(|p| &p.footfall).filter(|f| f.support == *support) {
            let i = t.partition_point(|&x| x < f.touch_down - 1e-6).min(t.len().saturating_sub(1));
            let Some(m) = p.get(i) else { continue };
            let planned = Vec3::from_array(f.position);
            centers.push(*m);
            map.discs.push(FootfallDisc {
                support: support.clone(),
                index: f.index,
                center: m.to_array(),
                radius: art.support(support).map_or(0.0, |x| x.contact_radius),
                color: REVISION_COLORS[k % REVISION_COLORS.len()],
                planned: Some(f.position),
                off_plan: (Vec3::new(m.x, 0.0, m.z) - Vec3::new(planned.x, 0.0, planned.z)).length() > tol,
            });
        }
        if centers.len() >= 2 {
            map.links.push(Polyline {
                id: support.clone(),
                kind: "footfall_link".into(),
                frame: TrailFrame::World {},
                vertices: centers
                    .iter()
                    .map(|q| OverlayVertex { p: q.to_array(), t: 0.0, speed: 0.0, color: REVISION_COLORS[k % REVISION_COLORS.len()] })
                    .collect(),
                width_px: 1,
            });
        }
    }
    let _ = report;
    Ok(map)
}

/// Ghost times around `at`: `before` and `after` ghosts `interval` apart, with the tint and
/// opacity of section 6.1. Times outside the performance are returned as dropped.
pub fn ghost_times(at: f32, before: u32, after: u32, interval: f32, duration: f32) -> (Vec<GhostTime>, Vec<f32>) {
    let mut out = Vec::new();
    let mut dropped = Vec::new();
    for (n, sign, tint) in [(before, -1.0f32, "cool"), (after, 1.0f32, "warm")] {
        for k in (1..=n).rev() {
            let t = at + sign * k as f32 * interval;
            if t < -1e-6 || t > duration + 1e-6 {
                dropped.push(t);
                continue;
            }
            let alpha = 0.55 * (n - k + 1) as f32 / n as f32;
            out.push(GhostTime { t, rel: t - at, tint: tint.into(), alpha });
        }
    }
    out.sort_by(|a, b| b.rel.abs().total_cmp(&a.rel.abs()).then(a.t.total_cmp(&b.t)));
    dropped.sort_by(f32::total_cmp);
    (out, dropped)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quantity {
    Speed,
    Value,
    Velocity,
    Acceleration,
    Jerk,
    Displacement,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlotSeries {
    pub subject: String,
    pub quantity: Quantity,
    pub frame: TrailFrame,
    pub unit: String,
    pub t: Vec<f32>,
    pub v: Vec<f32>,
    pub color: [u8; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlotAxes {
    pub t_min: f32,
    pub t_max: f32,
    pub y_min: f32,
    pub y_max: f32,
    pub zero_in_range: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlotPanel {
    pub series: Vec<PlotSeries>,
    pub axes: PlotAxes,
    pub threshold: Option<f32>,
    /// Beat boundaries, pose key ticks and events as (time, label).
    pub beats: Vec<(f32, String)>,
    pub keys: Vec<(f32, String)>,
    pub events: Vec<(f32, String, bool)>,
}

/// One plot panel from derivative series: the y range is `[min, max]` padded by 5%.
pub fn plot_panel(set: &SampleSet, series: &[(&DerivativeSeries, Quantity)], threshold: Option<f32>, events: &[MotionEvent]) -> PlotPanel {
    let decl = set.declarations();
    let mut out = Vec::new();
    for (k, (s, q)) in series.iter().enumerate() {
        let v: Vec<f32> = match q {
            Quantity::Speed | Quantity::Velocity => s.velocity.clone(),
            Quantity::Value => {
                if s.value.is_empty() {
                    s.displacement.clone()
                } else {
                    s.value.clone()
                }
            }
            Quantity::Acceleration => s.acceleration.clone(),
            Quantity::Jerk => s.jerk.clone(),
            Quantity::Displacement => s.displacement.clone(),
        };
        let unit = match (s.kind, q) {
            (crate::derivative::SubjectKind::Landmark, Quantity::Speed | Quantity::Velocity) => "L/s".to_string(),
            (crate::derivative::SubjectKind::Landmark, Quantity::Acceleration) => "L/s^2".to_string(),
            (crate::derivative::SubjectKind::Landmark, Quantity::Jerk) => "L/s^3".to_string(),
            _ => s.unit.clone(),
        };
        out.push(PlotSeries {
            subject: s.subject.clone(),
            quantity: *q,
            frame: s.frame.clone(),
            unit,
            t: s.t.clone(),
            v,
            color: REVISION_COLORS[k % REVISION_COLORS.len()],
        });
    }
    let lo = out.iter().flat_map(|s| s.v.iter().copied()).chain(threshold).fold(f32::INFINITY, f32::min);
    let hi = out.iter().flat_map(|s| s.v.iter().copied()).chain(threshold).fold(f32::NEG_INFINITY, f32::max);
    let (lo, hi) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (0.0, 1.0) };
    let pad = 0.05 * (hi - lo).max(1e-6);
    let t_min = out.first().and_then(|s| s.t.first().copied()).unwrap_or(set.from);
    let t_max = out.first().and_then(|s| s.t.last().copied()).unwrap_or(set.to);
    PlotPanel {
        axes: PlotAxes { t_min, t_max, y_min: lo - pad, y_max: hi + pad, zero_in_range: lo - pad <= 0.0 && hi + pad >= 0.0 },
        threshold,
        beats: decl.beats.iter().map(|b| (b.from_s, b.id.clone())).collect(),
        keys: decl.pose_keys.iter().map(|k| (k.t, k.id.clone())).collect(),
        events: events
            .iter()
            .filter(|e| series.iter().any(|(s, _)| s.subject == e.subject))
            .map(|e| (e.t, e.id.clone(), e.label == crate::derivative::EventLabel::Intended))
            .collect(),
        series: out,
    }
}

/// The frame of the set nearest to `t`, sampled exactly at `t` when it is not a sample.
pub fn frame_at(set: &SampleSet, t: f32) -> thrum_gen_perform::Frame {
    sample(set.compiled(), t.clamp(0.0, set.compiled().duration()))
}
