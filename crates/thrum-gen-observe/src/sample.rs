//! Sample sets (docs/observatory.md section 3.2): a uniform grid plus every declared instant,
//! with the frames and the landmark positions of every sample computed once and shared by
//! every analysis.

use crate::constants::{Thresholds, STEP_S};
use crate::context::{unknown_landmark, Declarations};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::Performance;
use thrum_gen_perform::{sample, CompiledPerformance, Frame};
use thrum_gen_rig::LandmarkDef;

/// What an analysis looks at.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    /// Landmark ids or `@group` selectors.
    #[serde(default)]
    pub landmarks: Vec<String>,
    /// Control or channel ids.
    #[serde(default)]
    pub controls: Vec<String>,
    /// An anatomy node id (deformation and capture).
    #[serde(default)]
    pub region: Option<String>,
}

/// The frame positions and their derivatives are taken in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TrailFrame {
    World {},
    Root {},
    /// The frame of the named control's (last) bone.
    Parent {
        control: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SampleRequest {
    pub from: f32,
    pub to: f32,
    pub step: f32,
    /// Requested times; their `t` and `origin` are used.
    #[serde(default)]
    pub extra: Vec<SampleTime>,
}

impl SampleRequest {
    /// The whole performance at `step_s`.
    pub fn whole(c: &CompiledPerformance) -> SampleRequest {
        SampleRequest { from: 0.0, to: c.duration(), step: Thresholds::defaults().get(STEP_S), extra: Vec::new() }
    }

    /// The whole performance at the given step.
    pub fn with_step(c: &CompiledPerformance, step: f32) -> SampleRequest {
        SampleRequest { from: 0.0, to: c.duration(), step, extra: Vec::new() }
    }

    /// A requested time.
    pub fn requested(t: f32) -> SampleTime {
        SampleTime { t, index: None, origin: TimeOrigin::Requested {}, beat: String::new(), beat_at: 0.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SampleTime {
    pub t: f32,
    /// Grid index, when the sample is (or replaced) a grid sample.
    pub index: Option<u32>,
    pub origin: TimeOrigin,
    pub beat: String,
    pub beat_at: f32,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimeOrigin {
    Grid {},
    PoseKey { id: String },
    BeatStart { id: String },
    BeatEnd { id: String },
    ConstraintEdge { id: String },
    Footfall { support: String, down: bool },
    SourceEdge { id: String },
    Requested {},
}

impl Default for TrailFrame {
    fn default() -> Self {
        TrailFrame::World {}
    }
}

/// Which samples an analysis reads: the uniform grid, or every sample of the set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Grid,
    All,
}

/// How a landmark is evaluated from bone matrices.
#[derive(Clone, Debug)]
enum LandmarkEval {
    Bone(usize, Vec3),
    Com(Vec<(usize, Vec3, f32)>),
    Missing,
}

/// One evaluated sample.
#[derive(Debug)]
pub(crate) struct SampleData {
    pub t: f32,
    pub frame: Arc<Frame>,
    /// World from model (root frame).
    pub root: Mat4,
    /// Model-space bone matrices.
    pub mats: Vec<Mat4>,
    /// Model-space landmark positions, by landmark index.
    pub model: Vec<Vec3>,
}

/// A sampled performance.
#[derive(Clone, Debug)]
pub struct SampleSet {
    pub from: f32,
    pub to: f32,
    pub step: f32,
    pub times: Vec<SampleTime>,
    pub frames: Vec<Arc<Frame>>,
    landmark_names: Vec<String>,
    evals: Arc<Vec<LandmarkEval>>,
    samples: Vec<Arc<SampleData>>,
    grid: Vec<Arc<SampleData>>,
    grid_t: Vec<f32>,
    compiled: Arc<CompiledPerformance>,
    performance: Arc<Performance>,
    decl: Arc<Declarations>,
}

fn time_range(t: f32, duration: f32) -> OntogenError {
    OntogenError::new("observe.time_range", format!("time {t} s is outside the performance (0..={duration} s)"))
        .subject(format!("{t}"))
        .hint("give times inside the performance")
}

fn landmark_evals(c: &CompiledPerformance, names: &[String]) -> Vec<LandmarkEval> {
    let art = c.articulation();
    let rig = c.rig();
    let bone = |id: &str| rig.bones.iter().position(|b| b.id == id);
    names
        .iter()
        .map(|n| match art.landmarks.get(n) {
            Some(LandmarkDef::Bone(b)) => bone(&b.bone).map_or(LandmarkEval::Missing, |i| LandmarkEval::Bone(i, Vec3::from_array(b.offset))),
            Some(LandmarkDef::Com(m)) => {
                LandmarkEval::Com(m.masses.iter().filter_map(|pm| bone(&pm.bone).map(|i| (i, Vec3::from_array(pm.offset), pm.mass))).collect())
            }
            None => LandmarkEval::Missing,
        })
        .collect()
}

fn evaluate(c: &CompiledPerformance, evals: &[LandmarkEval], t: f32, frame: Arc<Frame>) -> SampleData {
    let mats: Vec<Mat4> = thrum_gen_rig::world_matrices(c.rig(), &frame.pose).iter().map(Mat4::from_cols_array).collect();
    let r = &frame.root;
    let q = Quat::from_array(r.rotation);
    let q = if q.length_squared() > 1e-12 { q.normalize() } else { Quat::IDENTITY };
    let root = Mat4::from_scale_rotation_translation(Vec3::from_array(r.scale), q, Vec3::from_array(r.translation));
    let model = evals
        .iter()
        .map(|e| match e {
            LandmarkEval::Bone(b, off) => mats.get(*b).map_or(Vec3::ZERO, |m| m.transform_point3(*off)),
            LandmarkEval::Com(list) => {
                let mut acc = Vec3::ZERO;
                let mut total = 0.0f32;
                for (b, off, m) in list {
                    if let Some(mat) = mats.get(*b) {
                        acc += mat.transform_point3(*off) * *m;
                        total += *m;
                    }
                }
                if total > 0.0 {
                    acc / total
                } else {
                    Vec3::ZERO
                }
            }
            LandmarkEval::Missing => Vec3::ZERO,
        })
        .collect();
    SampleData { t, frame, root, mats, model }
}

fn origin_rank(o: &TimeOrigin) -> u8 {
    match o {
        TimeOrigin::PoseKey { .. } => 0,
        TimeOrigin::BeatStart { .. } => 1,
        TimeOrigin::BeatEnd { .. } => 2,
        TimeOrigin::ConstraintEdge { .. } => 3,
        TimeOrigin::Footfall { .. } => 4,
        TimeOrigin::SourceEdge { .. } => 5,
        TimeOrigin::Requested {} => 6,
        TimeOrigin::Grid {} => 7,
    }
}

/// Sample `compiled` (compiled from `perf`) on the grid of `req` plus every declared instant
/// inside `[from, to]`.
pub fn sample_set(perf: &Performance, compiled: &CompiledPerformance, req: &SampleRequest) -> Result<SampleSet> {
    sample_set_shared(Arc::new(perf.clone()), Arc::new(compiled.clone()), req)
}

/// [`sample_set`] for a performance and compiled performance already shared.
pub fn sample_set_shared(perf: Arc<Performance>, compiled: Arc<CompiledPerformance>, req: &SampleRequest) -> Result<SampleSet> {
    let duration = compiled.duration();
    let eps = 1e-5;
    if !(req.from.is_finite() && req.from >= -eps && req.from <= duration + eps) {
        return Err(time_range(req.from, duration));
    }
    if !(req.to.is_finite() && req.to >= -eps && req.to <= duration + eps) {
        return Err(time_range(req.to, duration));
    }
    if req.to < req.from {
        return Err(OntogenError::new("observe.time_range", format!("`to` {} precedes `from` {}", req.to, req.from)).hint("give from <= to"));
    }
    if !(req.step.is_finite() && req.step > 1e-4) {
        return Err(
            OntogenError::new("observe.step", format!("step {} s is not a usable grid step", req.step)).hint("use a positive step of at least 0.0001 s")
        );
    }
    let from = req.from.clamp(0.0, duration);
    let to = req.to.clamp(0.0, duration);
    let decl = Declarations::new(&perf, &compiled)?;
    // A tolerance of 1e-4 steps absorbs the rounding of an `f32` step (1/60 is slightly more
    // than a sixtieth), so a grid that should end at `to` does.
    let n = ((to as f64 - from as f64) / req.step as f64 + 1e-4).floor() as usize;
    let grid_t: Vec<f32> = (0..=n).map(|i| crate::util::grid_time(from, req.step, i).min(to)).collect();

    // Declared instants.
    let mut inserted: Vec<(f32, TimeOrigin)> = Vec::new();
    for k in &decl.pose_keys {
        inserted.push((k.t, TimeOrigin::PoseKey { id: k.id.clone() }));
    }
    for b in &decl.beats {
        inserted.push((b.from_s, TimeOrigin::BeatStart { id: b.id.clone() }));
        inserted.push((b.to_s, TimeOrigin::BeatEnd { id: b.id.clone() }));
    }
    for c in &decl.constraints {
        for t in [c.from_s, c.from_s + c.blend_in, c.to_s - c.blend_out, c.to_s] {
            inserted.push((t, TimeOrigin::ConstraintEdge { id: c.id.clone() }));
        }
    }
    for f in crate::contact::plan_footfalls(&compiled).iter().map(|p| &p.footfall) {
        inserted.push((f.touch_down, TimeOrigin::Footfall { support: f.support.clone(), down: true }));
        inserted.push((f.lift_off, TimeOrigin::Footfall { support: f.support.clone(), down: false }));
    }
    for s in &decl.sources {
        inserted.push((s.from_s, TimeOrigin::SourceEdge { id: s.id.clone() }));
        inserted.push((s.to_s, TimeOrigin::SourceEdge { id: s.id.clone() }));
    }
    for e in &req.extra {
        if !(e.t.is_finite() && e.t >= -eps && e.t <= duration + eps) {
            return Err(time_range(e.t, duration));
        }
        inserted.push((e.t.clamp(0.0, duration), e.origin.clone()));
    }
    inserted.retain(|(t, _)| t.is_finite() && *t >= from - 1e-6 && *t <= to + 1e-6);
    inserted.sort_by(|a, b| a.0.total_cmp(&b.0).then(origin_rank(&a.1).cmp(&origin_rank(&b.1))).then(a.1.cmp(&b.1)));

    // Merge: grid entries, replaced by an inserted time closer than 1e-4 s.
    let mut entries: Vec<(f32, Option<u32>, TimeOrigin)> = grid_t.iter().enumerate().map(|(i, &t)| (t, Some(i as u32), TimeOrigin::Grid {})).collect();
    let mut replaced = vec![false; entries.len()];
    let mut extra: Vec<(f32, Option<u32>, TimeOrigin)> = Vec::new();
    for (t, o) in inserted {
        let i = grid_t.partition_point(|&g| g < t);
        let near = [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter(|&j| j < grid_t.len())
            .min_by(|&a, &b| (grid_t[a] - t).abs().total_cmp(&(grid_t[b] - t).abs()));
        match near {
            Some(j) if (grid_t[j] - t).abs() < 1e-4 => {
                if !replaced[j] {
                    entries[j] = (t, Some(j as u32), o);
                    replaced[j] = true;
                }
            }
            _ => {
                if !extra.iter().any(|(x, _, _)| (x - t).abs() < 1e-4) {
                    extra.push((t, None, o));
                }
            }
        }
    }
    if grid_t.last().is_none_or(|&l| (l - to).abs() >= 1e-4) && !extra.iter().any(|(x, _, _)| (x - to).abs() < 1e-4) {
        extra.push((to, None, TimeOrigin::Grid {}));
    }
    entries.extend(extra);
    entries.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

    let names: Vec<String> = compiled.articulation().landmarks.keys().cloned().collect();
    let evals = landmark_evals(&compiled, &names);
    let mut times = Vec::with_capacity(entries.len());
    let mut samples: Vec<Arc<SampleData>> = Vec::with_capacity(entries.len());
    for (t, index, origin) in &entries {
        let (beat, beat_at) = decl.beat_at(*t).map(|(b, f)| (b.id.clone(), f)).unwrap_or_default();
        times.push(SampleTime { t: *t, index: *index, origin: origin.clone(), beat, beat_at });
        let frame = Arc::new(sample(&compiled, *t));
        samples.push(Arc::new(evaluate(&compiled, &evals, *t, frame)));
    }
    let mut grid: Vec<Arc<SampleData>> = Vec::with_capacity(grid_t.len());
    for (i, &t) in grid_t.iter().enumerate() {
        let shared = times.iter().position(|s| s.index == Some(i as u32)).filter(|&k| times[k].t == t).map(|k| samples[k].clone());
        match shared {
            Some(s) => grid.push(s),
            None => {
                let frame = Arc::new(sample(&compiled, t));
                grid.push(Arc::new(evaluate(&compiled, &evals, t, frame)));
            }
        }
    }
    let frames = samples.iter().map(|s| s.frame.clone()).collect();
    Ok(SampleSet {
        from,
        to,
        step: req.step,
        times,
        frames,
        landmark_names: names,
        evals: Arc::new(evals),
        samples,
        grid,
        grid_t,
        compiled,
        performance: perf,
        decl: Arc::new(decl),
    })
}

impl SampleSet {
    pub fn compiled(&self) -> &CompiledPerformance {
        &self.compiled
    }
    pub fn compiled_shared(&self) -> Arc<CompiledPerformance> {
        self.compiled.clone()
    }
    pub fn performance(&self) -> &Performance {
        &self.performance
    }
    pub fn performance_shared(&self) -> Arc<Performance> {
        self.performance.clone()
    }
    pub fn declarations(&self) -> &Declarations {
        &self.decl
    }
    /// The creature's reference length in metres.
    pub fn reference_length(&self) -> f32 {
        self.compiled.articulation().reference_length.max(1e-6)
    }
    /// Times of the pure grid.
    pub fn grid_times(&self) -> &[f32] {
        &self.grid_t
    }
    /// The frame of grid sample `i`.
    pub fn grid_frame(&self, i: usize) -> Option<&Frame> {
        self.grid.get(i).map(|s| s.frame.as_ref())
    }
    /// Landmark ids of the articulation, in order.
    pub fn landmark_names(&self) -> &[String] {
        &self.landmark_names
    }
    pub(crate) fn data(&self, which: Which) -> &[Arc<SampleData>] {
        match which {
            Which::Grid => &self.grid,
            Which::All => &self.samples,
        }
    }
    /// Times of the chosen samples.
    pub fn times_of(&self, which: Which) -> Vec<f32> {
        self.data(which).iter().map(|s| s.t).collect()
    }
    /// The index of the sample of the whole set nearest to `t`.
    pub fn nearest(&self, t: f32) -> usize {
        let i = self.times.partition_point(|s| s.t < t);
        match (i.checked_sub(1), self.times.get(i)) {
            (Some(a), Some(b)) => {
                if (self.times[a].t - t).abs() <= (b.t - t).abs() {
                    a
                } else {
                    i
                }
            }
            (Some(a), None) => a,
            _ => 0,
        }
    }

    pub(crate) fn landmark_index(&self, name: &str) -> Option<usize> {
        self.landmark_names.binary_search_by(|n| n.as_str().cmp(name)).ok()
    }

    /// The bone index a frame's `parent` control resolves to.
    pub(crate) fn frame_bone(&self, frame: &TrailFrame) -> Result<Option<usize>> {
        match frame {
            TrailFrame::Parent { control } => {
                let art = self.compiled.articulation();
                let rig = self.compiled.rig();
                let bone = match art.control(control) {
                    Some(c) => c.bones.last().cloned(),
                    None => rig.bones.iter().find(|b| b.id == *control).map(|b| b.id.clone()),
                };
                match bone.and_then(|b| rig.bones.iter().position(|x| x.id == b)) {
                    Some(i) => Ok(Some(i)),
                    None => Err(OntogenError::new("observe.unknown_control", format!("`{control}` names no control with a bone"))
                        .subject(control.as_str())
                        .hint("a parent frame names a control (or bone) of the articulation")),
                }
            }
            _ => Ok(None),
        }
    }

    /// A model-space point of a sample expressed in `frame`.
    pub(crate) fn express(s: &SampleData, p_model: Vec3, frame: &TrailFrame, bone: Option<usize>) -> Vec3 {
        match frame {
            TrailFrame::World {} => s.root.transform_point3(p_model),
            TrailFrame::Root {} => p_model,
            TrailFrame::Parent { .. } => match bone.and_then(|b| s.mats.get(b)) {
                Some(m) => m.inverse().transform_point3(p_model),
                None => p_model,
            },
        }
    }

    /// Evaluate the performance at any time, outside the set's samples.
    pub(crate) fn evaluate_at(&self, t: f32) -> SampleData {
        let frame = Arc::new(sample(&self.compiled, t));
        evaluate(&self.compiled, &self.evals, t, frame)
    }

    /// The position of a landmark (or `root`) in one sample.
    pub(crate) fn position_of(&self, s: &SampleData, landmark: &str, frame: &TrailFrame) -> Result<Vec3> {
        let bone = self.frame_bone(frame)?;
        if landmark == "root" {
            return Ok(match frame {
                TrailFrame::World {} => s.root.w_axis.truncate(),
                _ => Self::express(s, Vec3::ZERO, frame, bone),
            });
        }
        let li = self.landmark_index(landmark).ok_or_else(|| unknown_landmark(landmark))?;
        Ok(Self::express(s, s.model[li], frame, bone))
    }

    /// Positions of a landmark (or `root`) over the chosen samples in `frame`.
    pub(crate) fn positions(&self, which: Which, landmark: &str, frame: &TrailFrame) -> Result<Vec<Vec3>> {
        let bone = self.frame_bone(frame)?;
        if landmark == "root" {
            return Ok(self
                .data(which)
                .iter()
                .map(|s| match frame {
                    TrailFrame::World {} => s.root.w_axis.truncate(),
                    _ => Self::express(s, Vec3::ZERO, frame, bone),
                })
                .collect());
        }
        let li = self.landmark_index(landmark).ok_or_else(|| unknown_landmark(landmark))?;
        Ok(self.data(which).iter().map(|s| Self::express(s, s.model[li], frame, bone)).collect())
    }

    /// World positions of a landmark over the chosen samples.
    pub fn landmark_path(&self, which: Which, landmark: &str, frame: &TrailFrame) -> Result<Vec<[f32; 3]>> {
        Ok(self.positions(which, landmark, frame)?.iter().map(|p| p.to_array()).collect())
    }

    /// Values of a channel over the chosen samples.
    pub fn channel_series(&self, which: Which, channel: &str) -> Result<Vec<f32>> {
        let id = self
            .compiled
            .channel_id(channel)
            .ok_or_else(|| OntogenError::new("observe.unknown_channel", format!("the body has no channel `{channel}`")).subject(channel))?;
        Ok(self.data(which).iter().map(|s| s.frame.channels.get(id.index()).copied().unwrap_or(0.0)).collect())
    }
}
