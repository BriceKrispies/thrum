//! Derivatives and events (docs/observatory.md section 7.4): displacement, velocity,
//! acceleration and jerk on the pure grid, the discontinuities the continuity and loop
//! validators test, and the context and label of each event.

use crate::constants::*;
use crate::context::{channel_range, resolve_channels, resolve_landmarks, subject_matches};
use crate::finding::exception_covers;
use crate::sample::{SampleSet, TrailFrame, Watch, Which};
use crate::util::{diff1, diff1_scalar, diff2, diff2_scalar, inside, median, runs, short_hash};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use thrum_gen_core::Result;
use thrum_gen_motion::{EmotionKey, PoseRole};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    Landmark,
    Channel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DerivativeSeries {
    pub subject: String,
    pub kind: SubjectKind,
    pub frame: TrailFrame,
    /// Unit of `displacement`: `L` for landmarks, the component's unit for channels.
    pub unit: String,
    pub t: Vec<f32>,
    /// `|p_i - p_0|` (landmarks, in L) or `|v_i - v_0|` (channels).
    pub displacement: Vec<f32>,
    /// Magnitudes per second (L/s for landmarks).
    pub velocity: Vec<f32>,
    pub acceleration: Vec<f32>,
    pub jerk: Vec<f32>,
    /// Channel values (empty for landmarks).
    pub value: Vec<f32>,
    /// Landmark positions in metres in `frame` (empty for channels).
    pub positions: Vec<[f32; 3]>,
    /// Velocity and acceleration vectors in L units (channels: `[rate, 0, 0]`).
    pub velocity_vectors: Vec<[f32; 3]>,
    pub acceleration_vectors: Vec<[f32; 3]>,
    /// Normalisation of channel thresholds (`max - min`); the reference length for landmarks.
    pub range: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    VelocityJump,
    AccelerationSpike,
    ValueSnap,
    LoopMismatchValue,
    LoopMismatchVelocity,
}

impl EventKind {
    pub fn validator(self) -> &'static str {
        match self {
            EventKind::VelocityJump => "continuity.velocity",
            EventKind::AccelerationSpike => "continuity.acceleration",
            EventKind::ValueSnap => "continuity.snap",
            EventKind::LoopMismatchValue | EventKind::LoopMismatchVelocity => "loop.mismatch",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventLabel {
    Intended,
    Unexplained,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BeatRef {
    pub id: String,
    pub purpose: String,
    pub emotion: Option<EmotionKey>,
    pub beat_at: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyRef {
    pub id: String,
    pub role: PoseRole,
    pub dt: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KeyContext {
    pub before: Option<KeyRef>,
    pub after: Option<KeyRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventContext {
    pub beat: BeatRef,
    pub keys: KeyContext,
    /// Ids of the exceptions that cover the event.
    pub exceptions: Vec<String>,
    /// Layers with a source active at the event's time.
    pub layers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotionEvent {
    pub id: String,
    pub kind: EventKind,
    pub validator: String,
    pub subject: String,
    pub t: f32,
    pub interval: [f32; 2],
    pub measure: f32,
    pub limit: f32,
    pub ratio: f32,
    pub unit: String,
    pub cluster: Option<String>,
    pub context: EventContext,
    pub label: EventLabel,
    pub basis: Vec<String>,
    /// The exception that covers the event, when one does.
    pub covered_by: Option<String>,
    /// True when the event lies at a key that leaves with a `step`.
    pub at_step: bool,
    /// The declared lift-off, touch-down or plant edge of the subject's limb within
    /// `CONTACT_SETTLE` of the event (`contact:<origin>` in `basis`).
    #[serde(default)]
    pub contact: Option<String>,
    /// The cycle source that dominates the subject's motion at the event (`cycle:<id>`).
    #[serde(default)]
    pub cycle: Option<String>,
}

/// The cycle source writing most of the change of the channel that changes most among those
/// driving `subject` over `interval`, from the recorded contributions of `explain`.
pub fn dominant_cycle(set: &SampleSet, subject: &str, interval: [f32; 2], cache: &mut std::collections::BTreeMap<String, Vec<f32>>) -> Option<String> {
    let c = set.compiled();
    let art = c.articulation();
    let grid = set.grid_times();
    let last = grid.len().checked_sub(1)?;
    // One grid sample of margin on either side, and the total variation over the samples rather
    // than the end-to-end change: at the peak of a twitch the value returns to where it was.
    let ia = grid.partition_point(|&x| x < interval[0] - 1e-6).min(last).saturating_sub(1);
    let ib = (grid.partition_point(|&x| x < interval[1] - 1e-6) + 1).min(last);
    if ib <= ia {
        return None;
    }
    let mut best: Option<(f32, String)> = None;
    for ch in crate::context::driving_channels(art, c.rig(), subject) {
        if !cache.contains_key(&ch) {
            let Ok(v) = set.channel_series(Which::Grid, &ch) else { continue };
            cache.insert(ch.clone(), v);
        }
        let v = &cache[&ch];
        let d = (ia..ib).map(|i| (v[i + 1] - v[i]).abs()).sum::<f32>() / channel_range(art, &ch);
        if d > 1e-9 && best.as_ref().is_none_or(|(x, _)| d > *x) {
            best = Some((d, ch));
        }
    }
    let (_, ch) = best?;
    // The source whose recorded contribution to that channel varies most over the samples.
    let mut variation: std::collections::BTreeMap<(String, String), (f32, String)> = std::collections::BTreeMap::new();
    let mut prev: Option<Vec<thrum_gen_perform::Contribution>> = None;
    for &t in &grid[ia..=ib] {
        let e = thrum_gen_perform::explain(c, &ch, t).ok()?;
        let now: Vec<thrum_gen_perform::Contribution> = e.contributions.into_iter().filter(|k| !k.source.is_empty()).collect();
        if let Some(p) = &prev {
            for k in &now {
                let before = p.iter().find(|x| x.layer == k.layer && x.source == k.source).map_or(0.0, |x| x.value);
                let slot = variation.entry((k.layer.clone(), k.source.clone())).or_insert((0.0, k.kind.clone()));
                slot.0 += (k.value - before).abs();
            }
            for k in p.iter().filter(|k| !now.iter().any(|x| x.layer == k.layer && x.source == k.source)) {
                let slot = variation.entry((k.layer.clone(), k.source.clone())).or_insert((0.0, k.kind.clone()));
                slot.0 += k.value.abs();
            }
        }
        prev = Some(now);
    }
    let top = variation.into_iter().filter(|(_, v)| v.0 > 0.0).max_by(|a, b| a.1 .0.total_cmp(&b.1 .0).then(b.0.cmp(&a.0)))?;
    (top.1 .1 == "cycle").then_some(top.0 .1)
}

fn arr(v: Vec3) -> [f32; 3] {
    v.to_array()
}

/// Derivative series of the watched landmarks and channels in `frame`, on the pure grid.
pub fn derivatives(set: &SampleSet, watch: &Watch, frame: &TrailFrame) -> Result<Vec<DerivativeSeries>> {
    let art = set.compiled().articulation();
    let t = set.times_of(Which::Grid);
    let h = set.step;
    let l = set.reference_length();
    let mut out = Vec::new();
    for lm in resolve_landmarks(art, &watch.landmarks)? {
        let p = set.positions(Which::Grid, &lm, frame)?;
        let pl: Vec<Vec3> = p.iter().map(|x| *x / l).collect();
        let v = diff1(&pl, h);
        let a = diff2(&pl, h);
        let j = diff1(&a, h);
        out.push(DerivativeSeries {
            subject: lm,
            kind: SubjectKind::Landmark,
            frame: frame.clone(),
            unit: "L".into(),
            t: t.clone(),
            displacement: pl.iter().map(|x| (*x - pl.first().copied().unwrap_or(Vec3::ZERO)).length()).collect(),
            velocity: v.iter().map(|x| x.length()).collect(),
            acceleration: a.iter().map(|x| x.length()).collect(),
            jerk: j.iter().map(|x| x.length()).collect(),
            value: Vec::new(),
            positions: p.iter().map(|x| arr(*x)).collect(),
            velocity_vectors: v.iter().map(|x| arr(*x)).collect(),
            acceleration_vectors: a.iter().map(|x| arr(*x)).collect(),
            range: l,
        });
    }
    for ch in resolve_channels(art, &watch.controls)? {
        let values = set.channel_series(Which::Grid, &ch)?;
        let v = diff1_scalar(&values, h);
        let a = diff2_scalar(&values, h);
        let j = diff1_scalar(&a, h);
        let unit = art
            .channel(&ch)
            .map(|(_, k)| serde_json::to_value(k.unit).ok().and_then(|x| x.as_str().map(str::to_string)).unwrap_or_default())
            .unwrap_or_default();
        let v0 = values.first().copied().unwrap_or(0.0);
        out.push(DerivativeSeries {
            subject: ch.clone(),
            kind: SubjectKind::Channel,
            frame: frame.clone(),
            unit,
            t: t.clone(),
            displacement: values.iter().map(|x| (x - v0).abs()).collect(),
            velocity: v.iter().map(|x| x.abs()).collect(),
            acceleration: a.iter().map(|x| x.abs()).collect(),
            jerk: j.iter().map(|x| x.abs()).collect(),
            positions: Vec::new(),
            velocity_vectors: v.iter().map(|x| [*x, 0.0, 0.0]).collect(),
            acceleration_vectors: a.iter().map(|x| [*x, 0.0, 0.0]).collect(),
            value: values,
            range: channel_range(art, &ch),
        });
    }
    Ok(out)
}

/// A detected discontinuity before merging and labelling.
struct Raw {
    kind: EventKind,
    subject: String,
    t: f32,
    interval: [f32; 2],
    measure: f32,
    limit: f32,
    unit: &'static str,
}

/// The median of `v` over the samples within `half` seconds of sample `i`.
fn local_median(t: &[f32], v: &[f32], i: usize, half: f32) -> f32 {
    let lo = t.partition_point(|&x| x < t[i] - half);
    let hi = t.partition_point(|&x| x <= t[i] + half).max(lo + 1).min(v.len());
    median(&v[lo.min(hi - 1)..hi])
}

/// Detect, merge, cluster and label the events of the given series.
pub fn detect_events(set: &SampleSet, series: &[DerivativeSeries], th: &Thresholds) -> Vec<MotionEvent> {
    let decl = set.declarations();
    let art = set.compiled().articulation();
    let h = set.step;
    let min_run = th.samples(MIN_RUN);
    let factor = th.get(JUMP_MEDIAN_FACTOR);
    let window = th.get(JUMP_MEDIAN_WINDOW);
    let steps: Vec<f32> = decl.step_boundaries.iter().map(|s| s.0).collect();
    let near_step = |a: f32, b: f32, pad: f32| steps.iter().any(|&s| s >= a - pad && s <= b + pad);
    let mut raw: Vec<Raw> = Vec::new();
    for s in series {
        let t = &s.t;
        let n = t.len();
        if n < 2 {
            continue;
        }
        let pairs = n - 1;
        // Value snaps.
        let snap: Vec<f32> = match s.kind {
            SubjectKind::Landmark => (0..pairs).map(|i| (Vec3::from_array(s.positions[i + 1]) - Vec3::from_array(s.positions[i])).length() / s.range).collect(),
            SubjectKind::Channel => (0..pairs).map(|i| (s.value[i + 1] - s.value[i]).abs() / s.range.max(1e-9)).collect(),
        };
        let (snap_lim, snap_unit) = match s.kind {
            SubjectKind::Landmark => (th.get(SNAP_LANDMARK_MAX), "L"),
            SubjectKind::Channel => (th.get(SNAP_CHANNEL_MAX), "range"),
        };
        let mut snapped: Vec<usize> = Vec::new();
        for (i, d) in snap.iter().enumerate() {
            if *d > snap_lim {
                snapped.push(i);
                raw.push(Raw {
                    kind: EventKind::ValueSnap,
                    subject: s.subject.clone(),
                    t: t[i + 1],
                    interval: [t[i], t[i + 1]],
                    measure: *d,
                    limit: snap_lim,
                    unit: snap_unit,
                });
            }
        }
        if s.kind == SubjectKind::Landmark && n >= 3 {
            let excluded = |i: usize, pad: f32| snapped.iter().any(|&k| k.abs_diff(i) <= 2) || near_step(t[i.saturating_sub(1)], t[(i + 1).min(n - 1)], pad);
            let p: Vec<Vec3> = s.positions.iter().map(|x| Vec3::from_array(*x) / s.range).collect();
            // Velocity jump at sample i: the one-sided velocities on either side differ by more
            // than the larger of the floor and JUMP_MEDIAN_FACTOR times the subject's median speed.
            let vmin = th.get(VELOCITY_JUMP_MIN);
            for i in 1..n - 1 {
                let jump = ((p[i + 1] - p[i]) - (p[i] - p[i - 1])).length() / h;
                if jump <= vmin {
                    continue;
                }
                let limit = vmin.max(factor * local_median(t, &s.velocity, i, 0.5 * window));
                if jump > limit && !excluded(i, 2.0 * h) {
                    raw.push(Raw {
                        kind: EventKind::VelocityJump,
                        subject: s.subject.clone(),
                        t: t[i],
                        interval: [t[i - 1], t[i + 1]],
                        measure: jump,
                        limit,
                        unit: "L/s",
                    });
                }
            }
            // Acceleration jump: the one-sided second differences differ by more than the larger
            // of the floor and JUMP_MEDIAN_FACTOR times the median acceleration magnitude.
            let amin = th.get(ACCELERATION_JUMP_MIN);
            let mut over = vec![false; n];
            let mut meas = vec![(0.0f32, 0.0f32); n];
            for i in 2..n.saturating_sub(2) {
                let am = (p[i] - 2.0 * p[i - 1] + p[i - 2]) / (h * h);
                let ap = (p[i + 2] - 2.0 * p[i + 1] + p[i]) / (h * h);
                let jump = (ap - am).length();
                if jump <= amin {
                    continue;
                }
                let limit = amin.max(factor * local_median(t, &s.acceleration, i, 0.5 * window));
                if jump > limit && !excluded(i, 3.0 * h) {
                    over[i] = true;
                    meas[i] = (jump, limit);
                }
            }
            for (a, b) in runs(&over) {
                if b - a + 1 < min_run {
                    continue;
                }
                let k = (a..=b).max_by(|&x, &y| meas[x].0.total_cmp(&meas[y].0)).unwrap_or(a);
                raw.push(Raw {
                    kind: EventKind::AccelerationSpike,
                    subject: s.subject.clone(),
                    t: t[k],
                    interval: [t[a.saturating_sub(1)], t[(b + 1).min(n - 1)]],
                    measure: meas[k].0,
                    limit: meas[k].1,
                    unit: "L/s^2",
                });
            }
        }
    }
    // Loop mismatches, in the root frame with the root's own displacement excluded.
    if decl.looping {
        let grid = set.times_of(Which::Grid);
        if grid.len() >= 2 {
            let tn = grid[grid.len() - 1];
            let interval = [grid[grid.len() - 2], tn];
            for s in series {
                match s.kind {
                    SubjectKind::Landmark if s.subject != "root" => {
                        let Ok(p) = set.positions(Which::Grid, &s.subject, &TrailFrame::Root {}) else { continue };
                        let l = set.reference_length();
                        let n = p.len();
                        let dp = (p[n - 1] - p[0]).length() / l;
                        let lim = th.get(LOOP_LANDMARK_MAX);
                        if dp > lim {
                            raw.push(Raw {
                                kind: EventKind::LoopMismatchValue,
                                subject: s.subject.clone(),
                                t: tn,
                                interval,
                                measure: dp,
                                limit: lim,
                                unit: "L",
                            });
                        }
                        let v = diff1(&p, set.step);
                        let dv = (v[n - 1] - v[0]).length() / l;
                        let vlim = th.get(LOOP_VELOCITY_MAX);
                        if dv > vlim {
                            raw.push(Raw {
                                kind: EventKind::LoopMismatchVelocity,
                                subject: s.subject.clone(),
                                t: tn,
                                interval,
                                measure: dv,
                                limit: vlim,
                                unit: "L/s",
                            });
                        }
                    }
                    SubjectKind::Channel if !s.subject.starts_with("root:") => {
                        let n = s.value.len();
                        let d = (s.value[n - 1] - s.value[0]).abs() / s.range.max(1e-9);
                        let lim = th.get(LOOP_CHANNEL_MAX);
                        if d > lim {
                            raw.push(Raw {
                                kind: EventKind::LoopMismatchValue,
                                subject: s.subject.clone(),
                                t: tn,
                                interval,
                                measure: d,
                                limit: lim,
                                unit: "range",
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    // Merge events of one subject and kind within 0.1 s.
    raw.sort_by(|a, b| a.subject.cmp(&b.subject).then(a.kind.cmp(&b.kind)).then(a.t.total_cmp(&b.t)));
    let mut merged: Vec<Raw> = Vec::new();
    for r in raw {
        match merged.last_mut() {
            Some(m) if m.subject == r.subject && m.kind == r.kind && r.t - m.t <= 0.1 + 1e-6 => {
                m.interval[1] = m.interval[1].max(r.interval[1]);
                if r.measure / r.limit > m.measure / m.limit {
                    m.measure = r.measure;
                    m.limit = r.limit;
                }
            }
            _ => merged.push(r),
        }
    }
    let margin = th.key_margin(h);
    let contact_events = crate::context::contact_events(set);
    let settle = th.get(CONTACT_SETTLE);
    let mut channel_cache: std::collections::BTreeMap<String, Vec<f32>> = std::collections::BTreeMap::new();
    let mut cycles: Vec<Option<String>> = Vec::new();
    for r in &merged {
        cycles.push(if matches!(r.kind, EventKind::LoopMismatchValue | EventKind::LoopMismatchVelocity) {
            None
        } else {
            dominant_cycle(set, &r.subject, r.interval, &mut channel_cache)
        });
    }
    let mut events: Vec<MotionEvent> = merged
        .into_iter()
        .zip(cycles)
        .map(|(r, cycle)| {
            let validator = r.kind.validator();
            let loop_kind = matches!(r.kind, EventKind::LoopMismatchValue | EventKind::LoopMismatchVelocity);
            let subjects = vec![r.subject.clone()];
            let covering: Vec<String> = if loop_kind {
                Vec::new()
            } else {
                decl.exceptions
                    .iter()
                    .filter(|e| {
                        exception_covers(e.kind, validator)
                            && subject_matches(art, &subjects, &e.subjects)
                            && inside(r.interval[0], r.interval[1], e.from_s, e.to_s)
                    })
                    .map(|e| e.id.clone())
                    .collect()
            };
            let mut basis: Vec<String> = covering.iter().map(|id| format!("exception:{id}")).collect();
            let (a, b) = (r.interval[0] - margin, r.interval[1] + margin);
            for k in &decl.pose_keys {
                let role_ok = matches!(k.role, PoseRole::Key | PoseRole::Overshoot | PoseRole::Settle | PoseRole::Anticipation);
                if role_ok && k.t >= a && k.t <= b && !loop_kind {
                    basis.push(format!("key:{}", k.id));
                }
            }
            if !loop_kind {
                for lp in &decl.leaps {
                    let within = |ph: [f32; 2]| r.interval[0] >= ph[0] - margin && r.interval[1] <= ph[1] + margin;
                    if within(lp.takeoff_phase) || within(lp.landing_phase) {
                        basis.push(format!("leap:{}", lp.id));
                    }
                }
            }
            let mut contact = None;
            if !loop_kind {
                if let Some(limb) = crate::context::limb_of(art, set.compiled().rig(), &r.subject) {
                    for (ct, eff, origin) in &contact_events {
                        if *eff == limb && *ct >= r.interval[0] - settle && *ct <= r.interval[1] + settle {
                            let tag = format!("contact:{origin}");
                            if !basis.contains(&tag) {
                                basis.push(tag);
                            }
                            contact.get_or_insert_with(|| origin.clone());
                        }
                    }
                }
                if let Some(c) = &cycle {
                    basis.push(format!("cycle:{c}"));
                }
            }
            let mut at_step = false;
            for (st, elem) in &decl.step_boundaries {
                if *st >= a && *st <= b {
                    at_step = true;
                    if !loop_kind {
                        let tag = format!("step:{elem}");
                        if !basis.contains(&tag) {
                            basis.push(tag);
                        }
                    }
                }
            }
            let beat = match decl.beat_at(r.t) {
                Some((bi, f)) => BeatRef { id: bi.id.clone(), purpose: bi.purpose.clone(), emotion: bi.emotion.clone(), beat_at: f },
                None => BeatRef { id: String::new(), purpose: String::new(), emotion: None, beat_at: 0.0 },
            };
            let (kb, ka) = decl.keys_around(r.t, &[]);
            let keys = KeyContext {
                before: kb.map(|k| KeyRef { id: k.id.clone(), role: k.role, dt: k.t - r.t }),
                after: ka.map(|k| KeyRef { id: k.id.clone(), role: k.role, dt: k.t - r.t }),
            };
            let q = (r.t / h).round() as i64;
            let id = format!("ev-{}", short_hash(&serde_json::json!({ "validator": validator, "subject": r.subject, "kind": r.kind, "q": q }), 8));
            MotionEvent {
                id,
                kind: r.kind,
                validator: validator.to_string(),
                subject: r.subject.clone(),
                t: r.t,
                interval: r.interval,
                measure: r.measure,
                limit: r.limit,
                ratio: if r.limit > 0.0 { r.measure / r.limit } else { 0.0 },
                unit: r.unit.to_string(),
                cluster: None,
                context: EventContext { beat, keys, exceptions: covering.clone(), layers: decl.active_layers(r.t) },
                label: if basis.is_empty() { EventLabel::Unexplained } else { EventLabel::Intended },
                basis,
                covered_by: covering.first().cloned(),
                at_step,
                contact,
                cycle,
            }
        })
        .collect();
    events.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.subject.cmp(&b.subject)).then(a.kind.cmp(&b.kind)));
    // Clusters: events of different subjects in one beat within two steps.
    let mut i = 0;
    while i < events.len() {
        let mut j = i + 1;
        while j < events.len() && events[j].context.beat.id == events[i].context.beat.id && events[j].t - events[j - 1].t <= 2.0 * h + 1e-6 {
            j += 1;
        }
        let distinct = events[i..j].iter().map(|e| e.subject.as_str()).collect::<std::collections::BTreeSet<_>>().len();
        if distinct >= 2 {
            let cid = format!("cl-{}", short_hash(&events[i].id, 8));
            for e in &mut events[i..j] {
                e.cluster = Some(cid.clone());
            }
        }
        i = j;
    }
    events
}
