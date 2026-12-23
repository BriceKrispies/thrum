//! The time grammar of `docs/motion-api.md` section 1.4: one parser from text, numbers and objects
//! to seconds or to a stored `TimeRef`, and the time sets (`uniform:12`, `keys`, ...) built on it.

use super::pose_support::nearest;
use super::Params;
use serde_json::{json, Value};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::{Anchor, Performance, PoseRole, Source, TimeRef, Timeline};
use thrum_gen_perform::CompiledPerformance;

/// Most times a time set resolves to.
pub(crate) const MAX_TIMES: usize = 64;

/// A time as written, before it is turned into seconds or a stored `TimeRef`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TimeExpr {
    Seconds(f32),
    Beat { id: String, at: f32, end: bool, offset: f32 },
    Key { source: Option<String>, id: String },
    Frame { n: f64, fps: Option<f64> },
    Ref(TimeRef),
}

/// A pose key with the time it sits at.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeyTime {
    pub source: String,
    pub id: String,
    pub role: PoseRole,
    pub t: f32,
}

/// What time forms are read against: the performance and its resolved beats.
pub(crate) struct TimeCtx<'a> {
    pub perf: &'a Performance,
    pub timeline: Timeline,
}

fn time_form(message: String, hint: String) -> OntogenError {
    OntogenError::new("observe.time_form", message).hint(hint)
}

impl<'a> TimeCtx<'a> {
    /// The context of `perf`, with the beats of the compiled performance when there is one (derived
    /// durations need it) and otherwise the fixed ones.
    pub fn new(perf: &'a Performance, compiled: Option<&CompiledPerformance>) -> Result<TimeCtx<'a>> {
        let timeline = match compiled {
            Some(c) => c.timeline().clone(),
            None => Timeline::fixed(&perf.timing, &perf.style)?,
        };
        Ok(TimeCtx { perf, timeline })
    }

    pub fn duration(&self) -> f32 {
        self.timeline.total
    }

    /// The frame rate times are counted in: the performance's, else 24.
    pub fn fps(&self) -> f32 {
        self.perf.timing.fps.filter(|f| *f > 0.0).unwrap_or(24.0)
    }

    fn beat_hint(&self) -> String {
        format!(
            "beats: {}; forms: `1.25`, `beat:<id>[:<at>|:end][+/-seconds]`, `key:<source>/<pose id>`, `frame:<n>[@fps]`",
            self.timeline.beats.iter().map(|b| b.id.as_str()).collect::<Vec<_>>().join(", ")
        )
    }

    /// Every pose key of the performance with its time, by time then id.
    pub fn keys(&self) -> Vec<KeyTime> {
        let mut out = Vec::new();
        for s in self.perf.sources() {
            if let Source::Poses(ps) = s {
                for k in &ps.keys {
                    if let Ok(t) = self.timeline.seconds_unchecked(&k.at) {
                        out.push(KeyTime { source: ps.id.clone(), id: k.id.clone(), role: k.role, t });
                    }
                }
            }
        }
        out.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.id.cmp(&b.id)));
        out
    }

    /// Parse the text form of a time.
    pub fn parse(&self, text: &str) -> Result<TimeExpr> {
        let s = text.trim();
        if let Ok(v) = s.parse::<f32>() {
            if v.is_finite() {
                return Ok(TimeExpr::Seconds(v));
            }
        }
        if let Some(rest) = s.strip_prefix("beat:") {
            return self.parse_beat(rest, s);
        }
        if let Some(rest) = s.strip_prefix("key:") {
            return Ok(match rest.split_once('/') {
                Some((source, id)) if !source.is_empty() && !id.is_empty() => TimeExpr::Key { source: Some(source.to_string()), id: id.to_string() },
                _ if !rest.is_empty() => TimeExpr::Key { source: None, id: rest.to_string() },
                _ => return Err(time_form(format!("`{s}` names no pose key"), self.beat_hint())),
            });
        }
        if let Some(rest) = s.strip_prefix("frame:") {
            let (n, fps) = match rest.split_once('@') {
                Some((n, f)) => (n, Some(f)),
                None => (rest, None),
            };
            let n = n.trim().parse::<f64>().map_err(|_| time_form(format!("`{s}`: the frame number is not a number"), self.beat_hint()))?;
            let fps = match fps {
                Some(f) => Some(
                    f.trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|v| *v > 0.0)
                        .ok_or_else(|| time_form(format!("`{s}`: the rate is not a positive number"), self.beat_hint()))?,
                ),
                None => None,
            };
            return Ok(TimeExpr::Frame { n, fps });
        }
        Err(time_form(format!("`{s}` is not a time"), self.beat_hint()))
    }

    fn parse_beat(&self, rest: &str, whole: &str) -> Result<TimeExpr> {
        // Beat ids may hold `-` and `.`, so the id is the longest known beat id the text starts with.
        let id = self
            .timeline
            .beats
            .iter()
            .map(|b| b.id.as_str())
            .filter(|id| rest.strip_prefix(id).is_some_and(|tail| tail.is_empty() || tail.starts_with([':', '+', '-'])))
            .max_by_key(|id| id.len())
            .ok_or_else(|| {
                time_form(
                    format!("`{whole}` names no beat of this performance"),
                    format!(
                        "nearest beats: {}; {}",
                        nearest(self.timeline.beats.iter().map(|b| b.id.clone()), rest.split([':', '+']).next().unwrap_or(rest), 5).join(", "),
                        self.beat_hint()
                    ),
                )
            })?;
        let mut tail = &rest[id.len()..];
        let (mut at, mut end) = (0.0f32, false);
        if let Some(after) = tail.strip_prefix(':') {
            if let Some(more) = after.strip_prefix("end") {
                end = true;
                tail = more;
            } else {
                let len = after.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(after.len());
                at = after[..len]
                    .parse::<f32>()
                    .map_err(|_| time_form(format!("`{whole}`: `{}` is not a fraction of the beat", &after[..len]), self.beat_hint()))?;
                if !(0.0..=1.0).contains(&at) {
                    return Err(time_form(format!("`{whole}`: the fraction {at} is outside 0..=1"), self.beat_hint()));
                }
                tail = &after[len..];
            }
        }
        let offset = if tail.is_empty() {
            0.0
        } else {
            tail.parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && (tail.starts_with('+') || tail.starts_with('-')))
                .ok_or_else(|| time_form(format!("`{whole}`: `{tail}` is not an offset like `+0.05` or `-0.1`"), self.beat_hint()))?
        };
        Ok(TimeExpr::Beat { id: id.to_string(), at, end, offset })
    }

    /// Parse a time given as JSON: text, a number, a `TimeRef` object or `{"frame": n, "fps": f}`.
    pub fn parse_value(&self, v: &Value) -> Result<TimeExpr> {
        match v {
            Value::String(s) => self.parse(s),
            Value::Number(n) => n.as_f64().map(|f| TimeExpr::Seconds(f as f32)).ok_or_else(|| time_form(format!("`{v}` is not a time"), self.beat_hint())),
            Value::Object(m) if m.contains_key("frame") => {
                let n = m["frame"].as_f64().ok_or_else(|| time_form("`frame` must be a number".into(), self.beat_hint()))?;
                Ok(TimeExpr::Frame { n, fps: m.get("fps").and_then(Value::as_f64) })
            }
            Value::Object(m) if m.contains_key("beat") => {
                serde_json::from_value::<TimeRef>(v.clone()).map(TimeExpr::Ref).map_err(|e| time_form(format!("`{v}` is not a TimeRef: {e}"), self.beat_hint()))
            }
            other => Err(time_form(format!("`{other}` is not a time"), self.beat_hint())),
        }
    }

    fn key_time(&self, source: &Option<String>, id: &str) -> Result<KeyTime> {
        let keys = self.keys();
        let found: Vec<&KeyTime> = keys.iter().filter(|k| k.id == id && source.as_ref().is_none_or(|s| *s == k.source)).collect();
        match found.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(time_form(
                format!("no pose key `{}{id}`", source.as_ref().map(|s| format!("{s}/")).unwrap_or_default()),
                format!("nearest keys: {}", nearest(keys.iter().map(|k| format!("{}/{}", k.source, k.id)), id, 5).join(", ")),
            )),
            many => Err(time_form(
                format!("`key:{id}` is in several sources"),
                format!("write `key:<source>/{id}` with one of: {}", many.iter().map(|k| k.source.as_str()).collect::<Vec<_>>().join(", ")),
            )),
        }
    }

    fn frame_seconds(&self, n: f64, fps: Option<f64>) -> Result<f32> {
        let fps = match fps.or(self.perf.timing.fps.map(f64::from)) {
            Some(f) if f > 0.0 => f,
            _ => return Err(time_form("the performance has no `timing.fps`, so a frame number needs a rate".into(), "write `frame:<n>@<fps>`".into())),
        };
        Ok((n / fps) as f32)
    }

    /// The stored reference of a time.
    pub fn time_ref(&self, e: &TimeExpr) -> Result<TimeRef> {
        Ok(match e {
            TimeExpr::Ref(r) => r.clone(),
            TimeExpr::Seconds(s) => self.timeline.to_time_ref(*s)?,
            TimeExpr::Frame { n, fps } => self.timeline.to_time_ref(self.frame_seconds(*n, *fps)?)?,
            TimeExpr::Key { source, id } => {
                let k = self.key_time(source, id)?;
                match self.perf.pose_source(&k.source).and_then(|s| s.key(&k.id)) {
                    Some(key) => key.at.clone(),
                    None => self.timeline.to_time_ref(k.t)?,
                }
            }
            TimeExpr::Beat { id, at, end, offset } => match (*end, *offset) {
                (false, o) => TimeRef { beat: id.clone(), at: *at, offset_s: o, anchor: Anchor::Start },
                (true, 0.0) => TimeRef { beat: id.clone(), at: 1.0, offset_s: 0.0, anchor: Anchor::End },
                (true, o) if o < 0.0 => TimeRef { beat: id.clone(), at: 1.0, offset_s: -o, anchor: Anchor::End },
                (true, o) => TimeRef { beat: id.clone(), at: 1.0, offset_s: o, anchor: Anchor::Start },
            },
        })
    }

    /// Seconds of a time, not range checked.
    pub fn seconds(&self, e: &TimeExpr) -> Result<f32> {
        match e {
            TimeExpr::Seconds(s) => Ok(*s),
            TimeExpr::Frame { n, fps } => self.frame_seconds(*n, *fps),
            TimeExpr::Key { source, id } => Ok(self.key_time(source, id)?.t),
            other => self.timeline.seconds_unchecked(&self.time_ref(other)?),
        }
    }

    /// Seconds of the text `text`, which must lie in `0..=duration` (`observe.time_range`).
    pub fn at(&self, text: &str) -> Result<f32> {
        let e = self.parse(text)?;
        self.in_range(self.seconds(&e)?, text)
    }

    /// Seconds of a JSON time, range checked.
    pub fn at_value(&self, v: &Value) -> Result<f32> {
        let e = self.parse_value(v)?;
        self.in_range(self.seconds(&e)?, &v.to_string())
    }

    pub fn in_range(&self, t: f32, what: &str) -> Result<f32> {
        const EPS: f32 = 1e-4;
        if !t.is_finite() || t < -EPS || t > self.timeline.total + EPS {
            return Err(OntogenError::new("observe.time_range", format!("time {t} s (`{what}`) is outside the performance 0..{} s", self.timeline.total))
                .subject(what)
                .hint(format!("the performance lasts {} s; beats: {}", self.timeline.total, self.beat_hint())));
        }
        Ok(t.clamp(0.0, self.timeline.total))
    }

    /// The beat containing `t` and the fraction of the beat (through its warp) `t` is at.
    pub fn beat_at(&self, t: f32) -> (String, f32) {
        let beat = self.timeline.beats.iter().find(|b| t < b.start + b.duration).or(self.timeline.beats.last());
        match beat {
            Some(b) => (b.id.clone(), b.warp.invert(((t - b.start) / b.duration).clamp(0.0, 1.0))),
            None => (String::new(), 0.0),
        }
    }

    /// The pose key `t` is at (within half a frame), if any.
    pub fn key_at(&self, t: f32) -> Option<KeyTime> {
        let tol = (0.5 / self.fps()).min(0.0209);
        self.keys().into_iter().filter(|k| (k.t - t).abs() <= tol).min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))
    }

    /// `{t, frame, beat, beat_at, key}`: the facts about a time that images label.
    pub fn info(&self, t: f32) -> Value {
        let (beat, beat_at) = self.beat_at(t);
        json!({ "t": t, "frame": (f64::from(t) * f64::from(self.fps())).round() as i64, "fps": self.fps(), "beat": beat, "beat_at": beat_at,
            "key": self.key_at(t).map(|k| k.id) })
    }

    // -------------------------------------------------------------- time sets

    /// The times of a time set over `from..=to`, at most [`MAX_TIMES`].
    pub fn time_set(&self, v: &Value, from: f32, to: f32) -> Result<Vec<f32>> {
        let bad = |what: String| {
            OntogenError::new("observe.times", what).subject("times").hint("`uniform:12`, `every:0.1`, `every:3@24`, `step:0.2`, `keys`, `keys:key,anticipation`, `beats:start`, a list `0,key:blk/takeoff,beat:land`, or an object tagged by `kind`")
        };
        let mut out: Vec<f32> = match v {
            Value::Array(items) => items.iter().map(|x| self.at_value(x)).collect::<Result<_>>()?,
            Value::Object(m) => {
                let kind = m.get("kind").and_then(Value::as_str).ok_or_else(|| bad("a time set object needs a `kind`".into()))?;
                let num = |k: &str| m.get(k).and_then(Value::as_f64);
                match kind {
                    "uniform" => self.uniform(num("count").unwrap_or(0.0) as usize, from, to)?,
                    "every" => self.every(num("frames").unwrap_or(1.0) / num("fps").unwrap_or(f64::from(self.fps())), from, to)?,
                    "step" => self.every(num("seconds").unwrap_or(0.0), from, to)?,
                    "at_keys" => {
                        let roles: Vec<String> = m
                            .get("roles")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(|r| r.as_str().map(str::to_string)).collect())
                            .unwrap_or_default();
                        self.at_keys(&roles, from, to)
                    }
                    "at_beats" => self.at_beats(m.get("which").and_then(Value::as_str).unwrap_or("both"), from, to)?,
                    "list" => m
                        .get("times")
                        .and_then(Value::as_array)
                        .ok_or_else(|| bad("a `list` needs `times`".into()))?
                        .iter()
                        .map(|x| self.at_value(x))
                        .collect::<Result<_>>()?,
                    other => return Err(bad(format!("unknown time set kind `{other}`"))),
                }
            }
            Value::String(s) => {
                let s = s.trim();
                let (head, arg) = s.split_once(':').map_or((s, ""), |(h, a)| (h, a));
                match head {
                    "uniform" => self.uniform(arg.trim().parse::<usize>().map_err(|_| bad(format!("`{s}`: the count is not a whole number")))?, from, to)?,
                    "every" => match arg.split_once('@') {
                        Some((frames, fps)) => {
                            let (frames, fps) = (frames.trim().parse::<f64>().ok(), fps.trim().parse::<f64>().ok());
                            match (frames, fps) {
                                (Some(a), Some(b)) if a > 0.0 && b > 0.0 => self.every(a / b, from, to)?,
                                _ => return Err(bad(format!("`{s}` is not `every:<frames>@<fps>`"))),
                            }
                        }
                        None => self.every(arg.trim().parse::<f64>().map_err(|_| bad(format!("`{s}`: the interval is not a number of seconds")))?, from, to)?,
                    },
                    "step" => self.every(arg.trim().parse::<f64>().map_err(|_| bad(format!("`{s}`: the step is not a number of seconds")))?, from, to)?,
                    "keys" => self.at_keys(&arg.split(',').map(str::trim).filter(|r| !r.is_empty()).map(str::to_string).collect::<Vec<_>>(), from, to),
                    "beats" => self.at_beats(if arg.is_empty() { "both" } else { arg.trim() }, from, to)?,
                    _ => s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(|x| self.at(x)).collect::<Result<_>>()?,
                }
            }
            Value::Number(_) => vec![self.at_value(v)?],
            other => return Err(bad(format!("`{other}` is not a time set"))),
        };
        out.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        if out.is_empty() {
            return Err(bad("the time set is empty over this interval".into()));
        }
        if out.len() > MAX_TIMES {
            return Err(OntogenError::new("observe.times", format!("the time set has {} times, at most {MAX_TIMES} are allowed", out.len()))
                .subject("times")
                .hint("use fewer times, a larger step or a narrower interval"));
        }
        Ok(out)
    }

    fn uniform(&self, count: usize, from: f32, to: f32) -> Result<Vec<f32>> {
        if count == 0 {
            return Err(OntogenError::new("observe.times", "`uniform` needs a count of at least 1").subject("times"));
        }
        if count == 1 {
            return Ok(vec![from]);
        }
        Ok((0..count).map(|i| (f64::from(from) + (f64::from(to) - f64::from(from)) * i as f64 / (count - 1) as f64) as f32).collect())
    }

    fn every(&self, seconds: f64, from: f32, to: f32) -> Result<Vec<f32>> {
        if !(seconds.is_finite() && seconds > 0.0) {
            return Err(OntogenError::new("observe.times", "the step must be a positive number of seconds").subject("times"));
        }
        let n = ((f64::from(to) - f64::from(from)) / seconds + 1e-9).floor() as usize;
        if n >= MAX_TIMES * 4 {
            return Err(OntogenError::new("observe.times", format!("a step of {seconds} s gives more than {MAX_TIMES} times over {} s", to - from))
                .subject("times")
                .hint("use a larger step or a narrower interval"));
        }
        let mut v: Vec<f32> = (0..=n).map(|i| (f64::from(from) + seconds * i as f64) as f32).collect();
        if v.last().is_some_and(|l| (*l - to).abs() > 1e-5) {
            v.push(to);
        }
        Ok(v)
    }

    fn at_keys(&self, roles: &[String], from: f32, to: f32) -> Vec<f32> {
        let wanted = |r: PoseRole| {
            roles.is_empty() || roles.iter().any(|n| serde_json::to_value(r).ok().and_then(|v| v.as_str().map(str::to_string)).is_some_and(|s| s == *n))
        };
        let mut ts: Vec<f32> = self.keys().into_iter().filter(|k| wanted(k.role) && k.t >= from - 1e-5 && k.t <= to + 1e-5).map(|k| k.t).collect();
        ts.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        ts
    }

    fn at_beats(&self, which: &str, from: f32, to: f32) -> Result<Vec<f32>> {
        if !["start", "end", "both"].contains(&which) {
            return Err(OntogenError::new("observe.times", format!("`beats:{which}`: expected start, end or both")).subject("times"));
        }
        let mut ts = Vec::new();
        for b in &self.timeline.beats {
            if which != "end" {
                ts.push(b.start);
            }
            if which != "start" {
                ts.push(b.start + b.duration);
            }
        }
        ts.retain(|t| *t >= from - 1e-5 && *t <= to + 1e-5);
        ts.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        Ok(ts)
    }

    /// The interval of `from`, `to` and `beat` parameters, default the whole performance.
    pub fn interval(&self, p: &Params) -> Result<(f32, f32)> {
        if let Some(beat) = p.str("beat") {
            if p.has("from") || p.has("to") {
                return Err(OntogenError::new("command.invalid_param", "`beat` excludes `from` and `to`").subjects(["beat", "from", "to"]));
            }
            let b = self.timeline.beat(beat).ok_or_else(|| time_form(format!("no beat `{beat}`"), self.beat_hint()))?;
            return Ok((b.start, b.start + b.duration));
        }
        let from = match p.str("from") {
            Some(t) => self.at(t)?,
            None => 0.0,
        };
        let to = match p.str("to") {
            Some(t) => self.at(t)?,
            None => self.duration(),
        };
        if to < from {
            return Err(OntogenError::new("observe.time_range", format!("`to` ({to} s) is before `from` ({from} s)")).subjects(["from", "to"]));
        }
        Ok((from, to))
    }
}

/// Convert every time written as text or a `{frame}` object inside an op to a stored `TimeRef`, and
/// a bare number for a `Duration` to a fixed duration (`docs/motion-api.md` section 1.4). Each
/// conversion is appended to `log` as `{op, field, requested, ref, seconds}`.
pub(crate) fn convert_op_times(ctx: &TimeCtx, op: &mut Value, index: usize, log: &mut Vec<Value>) -> Result<()> {
    const TIME_FIELDS: [&str; 6] = ["at", "from", "to", "takeoff", "time", "hold_until"];
    fn walk(ctx: &TimeCtx, v: &mut Value, index: usize, log: &mut Vec<Value>) -> Result<()> {
        match v {
            Value::Object(m) => {
                for (k, child) in m.iter_mut() {
                    let textual = matches!(child, Value::String(_)) || child.as_object().is_some_and(|o| o.contains_key("frame"));
                    if TIME_FIELDS.contains(&k.as_str()) && textual {
                        let requested = child.clone();
                        let e = ctx.parse_value(child)?;
                        let r = ctx.time_ref(&e)?;
                        let seconds = ctx.timeline.seconds_unchecked(&r).ok();
                        *child = serde_json::to_value(&r)?;
                        log.push(json!({ "op": index, "field": k, "requested": requested, "ref": child, "seconds": seconds }));
                    } else {
                        walk(ctx, child, index, log)?;
                    }
                }
            }
            Value::Array(a) => {
                for child in a {
                    walk(ctx, child, index, log)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let name = op.get("op").and_then(Value::as_str).unwrap_or("").to_string();
    // `copy_pose` names poses in `from` and `to`; `split_beat` and `retime_range` carry plain numbers.
    if name != "copy_pose" {
        walk(ctx, op, index, log)?;
    }
    let fixed = |d: &mut Value| {
        if let Some(seconds) = d.as_f64() {
            *d = json!({ "kind": "fixed", "seconds": seconds });
        }
    };
    if name == "set_beat" {
        if let Some(d) = op.get_mut("duration") {
            fixed(d);
        }
    }
    if name == "insert_beat" {
        if let Some(d) = op.pointer_mut("/beat/duration") {
            fixed(d);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use thrum_gen_motion::Anchor;

    /// Beats a (1 s), b (2 s) and long-id (1 s), a pose key `k1` at the middle of `b`, 24 fps.
    fn performance() -> Performance {
        thrum_gen_motion::from_value(json!({
            "id": "t", "name": "t",
            "intent": { "brief": "", "qualities": {}, "must_read": [] },
            "timing": { "looping": false, "fps": 24, "beats": [
                { "id": "a", "label": "a", "duration": { "kind": "fixed", "seconds": 1.0 }, "purpose": "" },
                { "id": "b", "label": "b", "duration": { "kind": "fixed", "seconds": 2.0 }, "purpose": "", "warp": { "kind": "out", "power": 2.0 } },
                { "id": "long-id", "label": "l", "duration": { "kind": "fixed", "seconds": 1.0 }, "purpose": "" } ] },
            "layers": [ { "id": "body", "label": "body", "mode": "base", "level": "primary", "mask": [], "sources": [
                { "kind": "poses", "id": "blk", "span": null, "keys": [
                    { "id": "k1", "at": { "beat": "a", "at": 0.5 }, "role": "key", "pose": {}, "interp": { "kind": "step" }, "note": "" } ] } ] } ],
            "constraints": [], "dynamics": [],
            "style": { "id": "default", "values": {}, "notes": "" },
            "policies": { "limits": [], "exceptions": [] },
            "scene": { "id": "s", "ground": { "kind": "flat", "height": 0 }, "surfaces": [], "targets": [] },
            "start": { "position": [0, 0, 0], "heading_deg": 0 },
            "binding": { "signature": null, "proportion_key": null, "reference_length": null, "requires": [] },
            "seed": 1
        }))
        .unwrap()
    }

    fn seconds(ctx: &TimeCtx, text: &str) -> f32 {
        ctx.at(text).unwrap_or_else(|e| panic!("`{text}`: {e}"))
    }

    #[test]
    fn every_time_form_reads_as_the_api_says() {
        let perf = performance();
        let ctx = TimeCtx::new(&perf, None).unwrap();
        assert_eq!(seconds(&ctx, "1.25"), 1.25);
        assert_eq!(seconds(&ctx, "beat:b"), 1.0);
        assert_eq!(seconds(&ctx, "beat:b:end"), 3.0);
        assert!((seconds(&ctx, "beat:b:end-0.5") - 2.5).abs() < 1e-6);
        assert!((seconds(&ctx, "beat:a:0.5+0.25") - 0.75).abs() < 1e-6);
        assert!((seconds(&ctx, "beat:b-0.1") - 0.9).abs() < 1e-6 || ctx.at("beat:b-0.1").is_err());
        // The beat's warp applies to the fraction: `out` power 2 gives 0.75 of the beat at 0.5.
        assert!((seconds(&ctx, "beat:b:0.5") - (1.0 + 2.0 * 0.75)).abs() < 1e-5);
        // A beat id may hold a hyphen.
        assert_eq!(seconds(&ctx, "beat:long-id"), 3.0);
        assert!((seconds(&ctx, "beat:long-id:end-0.25") - 3.75).abs() < 1e-6);
        assert_eq!(seconds(&ctx, "key:blk/k1"), 0.5);
        assert_eq!(seconds(&ctx, "key:k1"), 0.5);
        assert_eq!(seconds(&ctx, "frame:24"), 1.0);
        assert!((seconds(&ctx, "frame:12@48") - 0.25).abs() < 1e-6);
        assert_eq!(ctx.at_value(&json!({ "frame": 30, "fps": 24 })).unwrap(), 1.25);
        assert_eq!(ctx.at_value(&json!({ "beat": "b", "at": 0.0, "offset_s": 0.5 })).unwrap(), 1.5);
        assert_eq!(ctx.at_value(&json!(2)).unwrap(), 2.0);
    }

    #[test]
    fn times_become_the_stored_reference_an_op_needs() {
        let perf = performance();
        let ctx = TimeCtx::new(&perf, None).unwrap();
        let r = |t: &str| ctx.time_ref(&ctx.parse(t).unwrap()).unwrap();
        assert_eq!(r("beat:b:end"), TimeRef { beat: "b".into(), at: 1.0, offset_s: 0.0, anchor: Anchor::End });
        assert_eq!(r("beat:b:end-0.1"), TimeRef { beat: "b".into(), at: 1.0, offset_s: 0.1, anchor: Anchor::End });
        assert_eq!(r("beat:b:end+0.1"), TimeRef { beat: "b".into(), at: 1.0, offset_s: 0.1, anchor: Anchor::Start });
        assert_eq!(r("beat:a:0.4-0.05"), TimeRef { beat: "a".into(), at: 0.4, offset_s: -0.05, anchor: Anchor::Start });
        assert_eq!(r("key:blk/k1"), TimeRef::new("a", 0.5));
        // A plain second goes into the beat that holds it, through the inverse of the warp.
        let in_b = r("2.5");
        assert_eq!(in_b.beat, "b");
        // 2.5 s is 0.75 of the way through `b`, which the `out` warp reaches at half the beat.
        assert!((in_b.at - 0.5).abs() < 1e-4, "{}", in_b.at);
        assert_eq!(r("frame:12"), TimeRef::new("a", 0.5));
    }

    #[test]
    fn a_time_that_does_not_parse_or_lies_outside_names_the_alternatives() {
        let perf = performance();
        let ctx = TimeCtx::new(&perf, None).unwrap();
        let e = ctx.at("beat:nope").unwrap_err();
        assert_eq!(e.code, "observe.time_form");
        assert!(e.hint.unwrap().contains("long-id"));
        assert_eq!(ctx.at("key:nope").unwrap_err().code, "observe.time_form");
        assert_eq!(ctx.at("sideways").unwrap_err().code, "observe.time_form");
        assert_eq!(ctx.at("99").unwrap_err().code, "observe.time_range");
        let mut no_fps = performance();
        no_fps.timing.fps = None;
        let ctx = TimeCtx::new(&no_fps, None).unwrap();
        assert_eq!(ctx.at("frame:3").unwrap_err().code, "observe.time_form");
        assert!(ctx.at("frame:3@24").is_ok());
    }

    #[test]
    fn time_sets_resolve_to_the_times_the_api_lists() {
        let perf = performance();
        let ctx = TimeCtx::new(&perf, None).unwrap();
        let set = |v: Value, from: f32, to: f32| ctx.time_set(&v, from, to).unwrap();
        assert_eq!(set(json!("uniform:3"), 0.0, 2.0), vec![0.0, 1.0, 2.0]);
        assert_eq!(set(json!("every:0.5"), 0.0, 1.0), vec![0.0, 0.5, 1.0]);
        assert_eq!(set(json!("every:3@24"), 0.0, 0.25), vec![0.0, 0.125, 0.25]);
        assert_eq!(set(json!("step:0.4"), 0.0, 1.0), vec![0.0, 0.4, 0.8, 1.0]);
        assert_eq!(set(json!("keys"), 0.0, 4.0), vec![0.5]);
        assert_eq!(set(json!("beats:start"), 0.0, 4.0), vec![0.0, 1.0, 3.0]);
        assert_eq!(set(json!("0,key:blk/k1,beat:b"), 0.0, 4.0), vec![0.0, 0.5, 1.0]);
        assert_eq!(set(json!({ "kind": "uniform", "count": 2 }), 1.0, 2.0), vec![1.0, 2.0]);
        assert_eq!(ctx.time_set(&json!("uniform:65"), 0.0, 2.0).unwrap_err().code, "observe.times");
        assert_eq!(ctx.time_set(&json!("keys:settle"), 0.0, 2.0).unwrap_err().code, "observe.times");
    }
}
