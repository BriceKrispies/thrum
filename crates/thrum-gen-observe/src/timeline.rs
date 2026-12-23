//! The machine-readable timeline (docs/observatory.md section 5.2) and the time forms of
//! section 2: seconds, time references, `key:`, `beat:` and frames.

use crate::context::Declarations;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::{Ease, EmotionKey, Interp, LayerMode, MotionLevel, Performance, PoseRole, Source, TimeRef};
use thrum_gen_perform::CompiledPerformance;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelineOptions {
    #[serde(default)]
    pub from: Option<f32>,
    #[serde(default)]
    pub to: Option<f32>,
    #[serde(default)]
    pub fps: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameGrid {
    pub fps: f32,
    pub first: i64,
    pub last: i64,
    pub count: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineBeat {
    pub id: String,
    pub label: String,
    pub from_s: f32,
    pub to_s: f32,
    pub purpose: String,
    pub emotion: Option<EmotionKey>,
    pub warp: Ease,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_frame: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_frame: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelineSpan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub from_s: f32,
    pub to_s: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_ref: Option<TimeRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_ref: Option<TimeRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_frame: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_frame: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inactive: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineMark {
    pub id: String,
    pub t: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<i64>,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub time_ref: Option<TimeRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<PoseRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interp: Option<Interp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hold {
    pub from_s: f32,
    pub to_s: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelineRow {
    /// `layer:<id>`, `constraint:<id>`, `dynamic:<id>`, `exception:<id>`, `plan:<support>`.
    pub row: String,
    /// `layer`, the constraint kind, `dynamic`, the exception kind, `footfall`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<MotionLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<LayerMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f32>,
    pub spans: Vec<TimelineSpan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<TimelineMark>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<Hold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance_m: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inactive: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineReport {
    pub duration: f32,
    pub looping: bool,
    pub fps: Option<f32>,
    pub frame_grid: Option<FrameGrid>,
    pub beats: Vec<TimelineBeat>,
    pub rows: Vec<TimelineRow>,
}

/// The nearest frame at `fps`, rounded half away from zero.
pub fn frame_of(t: f32, fps: f32) -> i64 {
    (t as f64 * fps as f64).round() as i64
}

/// The frames `ceil(from * fps) ..= floor(to * fps)`.
pub fn frame_grid(from: f32, to: f32, fps: f32) -> Result<FrameGrid> {
    if !(fps.is_finite() && fps > 0.0) {
        return Err(OntogenError::new("observe.fps", format!("fps {fps} is not a positive frame rate")).hint("give a positive fps"));
    }
    let first = (from as f64 * fps as f64 - 1e-6).ceil() as i64;
    let last = (to as f64 * fps as f64 + 1e-6).floor() as i64;
    Ok(FrameGrid { fps, first, last, count: (last - first + 1).max(0) })
}

fn framed(mut s: TimelineSpan, fps: Option<f32>) -> TimelineSpan {
    if let Some(f) = fps {
        let a = frame_of(s.from_s, f);
        let b = frame_of(s.to_s, f);
        s.from_frame = Some(a);
        s.to_frame = Some(b);
        s.frames = Some(b - a);
    }
    s
}

/// The timeline of a performance (compiled from it) over `[from, to]`.
pub fn timeline(perf: &Performance, compiled: &CompiledPerformance, opts: &TimelineOptions) -> Result<TimelineReport> {
    let decl = Declarations::new(perf, compiled)?;
    let from = opts.from.unwrap_or(0.0);
    let to = opts.to.unwrap_or(decl.duration);
    if from < -1e-5 || to > decl.duration + 1e-5 || to < from {
        return Err(OntogenError::new("observe.time_range", format!("{from}..{to} s is outside the performance (0..={} s)", decl.duration))
            .hint("give from <= to inside the performance"));
    }
    let fps = opts.fps;
    let frame_grid = match fps {
        Some(f) => Some(frame_grid(from, to, f)?),
        None => None,
    };
    let in_range = |a: f32, b: f32| b >= from - 1e-6 && a <= to + 1e-6;
    let beats = decl
        .beats
        .iter()
        .filter(|b| in_range(b.from_s, b.to_s))
        .map(|b| {
            let (ff, tf) = (fps.map(|f| frame_of(b.from_s, f)), fps.map(|f| frame_of(b.to_s, f)));
            TimelineBeat {
                id: b.id.clone(),
                label: b.label.clone(),
                from_s: b.from_s,
                to_s: b.to_s,
                purpose: b.purpose.clone(),
                emotion: b.emotion.clone(),
                warp: b.warp.clone(),
                from_frame: ff,
                to_frame: tf,
                frames: ff.zip(tf).map(|(a, b)| b - a),
            }
        })
        .collect();
    let mut rows = Vec::new();
    for l in &decl.layers {
        let mut spans = Vec::new();
        let mut marks = Vec::new();
        let mut holds = Vec::new();
        let layer_inactive = l.mute || l.weight == Some(0.0);
        for sid in &l.sources {
            let Some(s) = decl.sources.iter().find(|s| s.id == *sid) else { continue };
            if in_range(s.from_s, s.to_s) {
                let (fr, tr) = match perf.source(sid).and_then(|(_, src)| src.span_fields()).and_then(|(sp, _, _)| sp.clone()) {
                    Some(span) => (Some(span.from), Some(span.to)),
                    None => (None, None),
                };
                spans.push(framed(
                    TimelineSpan {
                        id: Some(s.id.clone()),
                        kind: Some(s.kind.clone()),
                        from_s: s.from_s.max(from),
                        to_s: s.to_s.min(to),
                        from_ref: fr,
                        to_ref: tr,
                        inactive: layer_inactive,
                        ..Default::default()
                    },
                    fps,
                ));
            }
            let keys: Vec<&crate::context::PoseKeyInfo> = decl.pose_keys.iter().filter(|k| k.source == *sid).collect();
            for k in &keys {
                if k.t >= from - 1e-6 && k.t <= to + 1e-6 {
                    marks.push(TimelineMark {
                        id: k.id.clone(),
                        t: k.t,
                        frame: fps.map(|f| frame_of(k.t, f)),
                        time_ref: Some(k.at.clone()),
                        role: Some(k.role),
                        interp: Some(k.interp.clone()),
                        source: Some(sid.clone()),
                    });
                }
            }
            for w in keys.windows(2) {
                if (w[0].step || w[0].values == w[1].values) && in_range(w[0].t, w[1].t) {
                    let (a, b) = (w[0].t.max(from), w[1].t.min(to));
                    holds.push(Hold { from_s: a, to_s: b, frames: fps.map(|f| frame_of(b, f) - frame_of(a, f)) });
                }
            }
            if let Some((_, Source::Keys(ks))) = perf.source(sid) {
                for (channel, _) in ks.tracks.iter() {
                    for k in decl.track_keys.iter().filter(|k| k.source == *sid && k.channel == *channel) {
                        if k.t >= from - 1e-6 && k.t <= to + 1e-6 {
                            marks.push(TimelineMark {
                                id: format!("{sid}/{channel}"),
                                t: k.t,
                                frame: fps.map(|f| frame_of(k.t, f)),
                                time_ref: Some(k.at.clone()),
                                role: None,
                                interp: None,
                                source: Some(sid.clone()),
                            });
                        }
                    }
                }
            }
        }
        marks.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.id.cmp(&b.id)));
        rows.push(TimelineRow {
            row: format!("layer:{}", l.id),
            kind: "layer".into(),
            level: Some(l.level),
            mode: Some(l.mode),
            weight: l.weight,
            spans,
            marks,
            holds,
            inactive: layer_inactive,
            ..Default::default()
        });
    }
    let mut cons: Vec<&crate::context::ConstraintInfo> = decl.constraints.iter().collect();
    cons.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.id.cmp(&b.id)));
    for c in cons {
        rows.push(TimelineRow {
            row: format!("constraint:{}", c.id),
            kind: c.kind.clone(),
            spans: vec![framed(
                TimelineSpan {
                    from_s: c.from_s,
                    to_s: c.to_s,
                    from_ref: Some(c.span.from.clone()),
                    to_ref: Some(c.span.to.clone()),
                    inactive: c.weight == 0.0,
                    ..Default::default()
                },
                fps,
            )],
            blend: Some([c.blend_in, c.blend_out]),
            tolerance_m: Some(c.tolerance),
            priority: Some(c.priority),
            weight: Some(c.weight),
            inactive: c.weight == 0.0,
            ..Default::default()
        });
    }
    for d in &decl.dynamics {
        rows.push(TimelineRow {
            row: format!("dynamic:{}", d.id),
            kind: "dynamic".into(),
            level: Some(d.level),
            chain: Some(d.target.clone()),
            spans: vec![framed(TimelineSpan { from_s: d.from_s, to_s: d.to_s, inactive: d.gain == 0.0, ..Default::default() }, fps)],
            inactive: d.gain == 0.0,
            ..Default::default()
        });
    }
    for (e, src) in decl.exceptions.iter().zip(compiled.exceptions()) {
        let kind = serde_json::to_value(e.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        rows.push(TimelineRow {
            row: format!("exception:{}", e.id),
            kind,
            subjects: e.subjects.clone(),
            reason: Some(e.reason.clone()),
            spans: vec![framed(
                TimelineSpan { from_s: e.from_s, to_s: e.to_s, from_ref: Some(src.span.from.clone()), to_ref: Some(src.span.to.clone()), ..Default::default() },
                fps,
            )],
            ..Default::default()
        });
    }
    let footfalls: Vec<thrum_gen_locomotion::Footfall> = crate::contact::plan_footfalls(compiled).into_iter().map(|p| p.footfall).collect();
    let mut supports: Vec<&str> = footfalls.iter().map(|f| f.support.as_str()).collect();
    supports.sort();
    supports.dedup();
    for s in supports {
        let spans = footfalls
            .iter()
            .filter(|f| f.support == s)
            .map(|f| framed(TimelineSpan { id: Some(format!("{}.{}", f.support, f.index)), from_s: f.touch_down, to_s: f.lift_off, ..Default::default() }, fps))
            .collect();
        rows.push(TimelineRow { row: format!("plan:{s}"), kind: "footfall".into(), spans, ..Default::default() });
    }
    for lp in &decl.leaps {
        rows.push(TimelineRow {
            row: format!("leap:{}", lp.id),
            kind: "leap".into(),
            spans: vec![framed(TimelineSpan { id: Some("flight".into()), from_s: lp.takeoff, to_s: lp.landing, ..Default::default() }, fps)],
            ..Default::default()
        });
    }
    Ok(TimelineReport { duration: decl.duration, looping: decl.looping, fps, frame_grid, beats, rows })
}

/// A time in any form of section 2: seconds, a `TimeRef` object, `"key:<id>"`, `"beat:<id>"`,
/// `"beat:<id>:end"`, `"beat:<id>:<fraction>"` or `{"frame": n, "fps": f}`. Outside
/// `0..=duration` is `observe.time_range`.
pub fn resolve_time(decl: &Declarations, timeline: &thrum_gen_motion::Timeline, value: &Value) -> Result<f32> {
    let bad =
        || OntogenError::new("observe.time", format!("`{value}` is not a time")).hint("give seconds, a time reference, key:<id>, beat:<id> or {frame, fps}");
    let t = match value {
        Value::Number(n) => n.as_f64().ok_or_else(bad)? as f32,
        Value::String(s) => {
            if let Some(id) = s.strip_prefix("key:") {
                decl.pose_key(id).map(|k| k.t).ok_or_else(|| OntogenError::new("observe.unknown_key", format!("there is no pose key `{id}`")).subject(id))?
            } else if let Some(rest) = s.strip_prefix("beat:") {
                let (id, tail) = match rest.split_once(':') {
                    Some((a, b)) => (a, Some(b)),
                    None => (rest, None),
                };
                let b = decl.beat(id).ok_or_else(|| OntogenError::new("observe.unknown_beat", format!("there is no beat `{id}`")).subject(id))?;
                match tail {
                    None => b.from_s,
                    Some("end") => b.to_s,
                    Some(f) => {
                        let at: f32 = f.parse().map_err(|_| bad())?;
                        timeline.seconds(&TimeRef::new(id, at))?
                    }
                }
            } else {
                return Err(bad());
            }
        }
        Value::Object(m) if m.contains_key("frame") => {
            let frame = m.get("frame").and_then(Value::as_f64).ok_or_else(bad)?;
            let fps = m.get("fps").and_then(Value::as_f64).ok_or_else(bad)?;
            if fps <= 0.0 {
                return Err(bad());
            }
            (frame / fps) as f32
        }
        Value::Object(_) => {
            let r: TimeRef = serde_json::from_value(value.clone()).map_err(|_| bad())?;
            timeline.seconds(&r)?
        }
        _ => return Err(bad()),
    };
    if !(t.is_finite() && t >= -1e-5 && t <= decl.duration + 1e-5) {
        return Err(OntogenError::new("observe.time_range", format!("time {t} s is outside the performance (0..={} s)", decl.duration)));
    }
    Ok(t.clamp(0.0, decl.duration))
}
