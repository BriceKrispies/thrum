//! The cycle library (docs/motion-evaluation.md section 4.1): closed-form periodic functions
//! of a phase, irregular schedules and smooth noise drawn from seeded streams.
//!
//! The phase is the integral of the rate (times the style factor the cycle reads), tabulated
//! at `SIM_DT` when the rate or the style varies over the span, closed-form otherwise. Every
//! random value is addressed by its event or lattice index and computed at compile, so
//! sampling never advances a stream.

use crate::compile::time::{compile_track, CTrack, StyleAt, StyleField, ASYMMETRY, BLINK_RATE, ENERGY, GAZE_STEADY, TAIL_CARRIAGE};
use crate::types::OriginId;
use crate::util::{smoothstep, Window, SIM_DT, SIM_RATE};
use std::collections::BTreeMap;
use std::f32::consts::TAU;
use thrum_gen_core::{Result, StreamDomain};
use thrum_gen_motion::{CycleSource, ParamValue, Timeline};
use thrum_gen_rig::{Articulation, ChannelTable};

/// A parameter, constant or a track over time.
#[derive(Clone, Debug)]
pub(crate) enum Param {
    Const(f32),
    Track(CTrack),
}

impl Param {
    pub fn at(&self, t: f32) -> f32 {
        match self {
            Param::Const(v) => *v,
            Param::Track(tr) => tr.sample(t),
        }
    }
}

/// The phase in cycles since the span start.
#[derive(Clone, Debug)]
pub(crate) enum Phase {
    Linear { rate: f32 },
    Table { values: Vec<f32> },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Out {
    TrunkBend,
    BodyMoveX,
    BodyMoveY,
    BodySquash,
    BodyRoll,
    BodyYaw,
    NeckLift,
    Blink,
    Shift,
    EarTurn(usize),
    EarLift(usize),
    TailSway,
    TailCurlSide,
    TailWaveAmp,
    TailWavePhase,
    GazeYaw,
    GazePitch,
    Jaw,
    WaveAmp,
    WavePhase,
    WaveCount,
    Noise(usize),
}

/// One event of an irregular schedule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Event {
    pub t: f32,
    pub a: f32,
    pub b: f32,
    pub pick: u32,
}

type Put<'a> = dyn FnMut(&mut Vec<(u32, Out)>, String, Out) + 'a;

#[derive(Clone, Debug)]
pub(crate) struct CycleEval {
    pub cycle: String,
    pub t0: f32,
    pub phase: Phase,
    pub params: BTreeMap<String, Param>,
    pub outputs: Vec<Out>,
    pub events: Vec<Event>,
    pub lattice: Vec<Vec<f32>>,
    pub suppress: Vec<(f32, f32)>,
    pub ears: usize,
    pub exempt: u32,
}

/// Rate parameter, its default, and the style key and form of the factor the cycle reads.
fn rate_decl(cycle: &str) -> (&'static str, f32) {
    match cycle {
        "breathe" => ("rate", 0.3),
        "blink" => ("rate", 0.25),
        "weight_shift" => ("period", 4.0),
        "ear_twitch" => ("rate", 0.2),
        "tail_idle" => ("rate", 0.4),
        "tail_wag" => ("rate", 2.0),
        "eye_dart" => ("rate", 0.5),
        "pant" => ("rate", 2.5),
        "shiver" => ("rate", 11.0),
        "undulate" => ("rate", 1.0),
        _ => ("frequency", 0.5),
    }
}

fn param_default(cycle: &str, name: &str) -> f32 {
    match (cycle, name) {
        ("blink", "duration") => 0.14,
        ("undulate", "amplitude") => 0.5,
        _ => 1.0,
    }
}

/// The style factor on the rate.
fn style_factor(cycle: &str, s: &StyleAt, exempt: u32) -> f32 {
    match cycle {
        "breathe" | "weight_shift" | "ear_twitch" | "tail_idle" | "tail_wag" | "noise" => 1.0 + 0.5 * s.get(ENERGY, exempt),
        "blink" => s.get(BLINK_RATE, exempt),
        "eye_dart" => 1.5 - s.get(GAZE_STEADY, exempt),
        _ => 1.0,
    }
}

fn style_key_of(cycle: &str) -> Option<usize> {
    match cycle {
        "breathe" | "weight_shift" | "ear_twitch" | "tail_idle" | "tail_wag" | "noise" => Some(ENERGY),
        "blink" => Some(BLINK_RATE),
        "eye_dart" => Some(GAZE_STEADY),
        _ => None,
    }
}

/// Context needed to compile a cycle.
pub(crate) struct CycleInput<'a> {
    pub art: &'a Articulation,
    pub table: &'a ChannelTable,
    pub timeline: &'a Timeline,
    pub style: &'a StyleField,
    pub exempt: u32,
    pub window: Window,
    pub perf_id: &'a str,
    pub perf_seed: u64,
    pub origin: OriginId,
    /// Channels matched by `CycleSource.channels` (for `noise`).
    pub noise_channels: Vec<u32>,
}

fn stream(input: &CycleInput, src: &CycleSource, event: &str, path: &str) -> thrum_gen_core::RngStream {
    StreamDomain::new(input.perf_seed, input.perf_id, 0, "motion")
        .purpose(&format!("motion.cycle.{}", src.id))
        .trait_id(&src.seed.to_string())
        .path(path)
        .event(event)
        .stream()
}

impl CycleEval {
    /// Compile a cycle source. Returns the evaluator and the channels it writes.
    pub fn compile(src: &CycleSource, input: &CycleInput) -> Result<(CycleEval, Vec<u32>)> {
        let cycle = src.cycle.as_str();
        let (rate_name, rate_default) = rate_decl(cycle);
        let mut params = BTreeMap::new();
        for (name, v) in &src.params {
            let p = match v {
                ParamValue::Value { value } => Param::Const(*value),
                ParamValue::Track { track } => {
                    let times = track.key_times(input.timeline)?;
                    Param::Track(compile_track(track, &times, input.origin))
                }
            };
            params.insert(name.clone(), p);
        }
        let w = input.window;
        // The rate in cycles per second at t, before the style factor.
        let rate_param = params.get(rate_name).cloned().unwrap_or(Param::Const(rate_default));
        let as_rate = |v: f32| {
            if rate_name == "period" {
                if v > 0.0 {
                    1.0 / v
                } else {
                    0.0
                }
            } else {
                v.max(0.0)
            }
        };
        let constant_style = match style_key_of(cycle) {
            Some(k) => input.style.constant_over(k, w.from, w.to, input.exempt).is_some(),
            None => true,
        };
        let phase = match (&rate_param, constant_style) {
            (Param::Const(r), true) => {
                let f = style_factor(cycle, &input.style.at(w.from), input.exempt);
                Phase::Linear { rate: as_rate(*r) * f }
            }
            _ => {
                let n = ((w.to - w.from).max(0.0) * SIM_RATE).ceil() as usize + 2;
                let mut values = Vec::with_capacity(n + 1);
                let mut acc = 0.0f32;
                let rate_at = |t: f32| as_rate(rate_param.at(t)) * style_factor(cycle, &input.style.at(t), input.exempt);
                let mut prev = rate_at(w.from);
                values.push(0.0);
                for k in 1..=n {
                    let t = w.from + k as f32 * SIM_DT;
                    let r = rate_at(t);
                    acc += 0.5 * (prev + r) * SIM_DT;
                    values.push(acc);
                    prev = r;
                }
                Phase::Table { values }
            }
        };
        let mut eval = CycleEval {
            cycle: cycle.to_string(),
            t0: w.from,
            phase,
            params,
            outputs: Vec::new(),
            events: Vec::new(),
            lattice: Vec::new(),
            suppress: Vec::new(),
            ears: 0,
            exempt: input.exempt,
        };
        for s in &src.suppress {
            eval.suppress.push(input.timeline.span(s)?);
        }

        // Channels.
        let art = input.art;
        let idx = |name: String| input.table.index(&name);
        let trunk = art.trunk().map(str::to_string);
        let necks: Vec<String> = art.group("spine").iter().filter(|id| Some(id.as_str()) != trunk.as_deref()).cloned().collect();
        let ears: Vec<String> = art.group("ears").to_vec();
        let tails: Vec<String> = art.group("tail").to_vec();
        let mut chans: Vec<(u32, Out)> = Vec::new();
        let mut put = |chans: &mut Vec<(u32, Out)>, name: String, out: Out| {
            if let Some(i) = idx(name) {
                if !chans.iter().any(|(c, _)| *c == i) {
                    chans.push((i, out));
                }
            }
        };
        let ear_chan = |chans: &mut Vec<(u32, Out)>, put: &mut Put, comp: &str, turn: bool| {
            for (e, id) in ears.iter().enumerate() {
                let c = art.control(id);
                let is_orient = c.is_some_and(|c| c.kind == thrum_gen_rig::ControlKind::Orient);
                let name = match (is_orient, comp) {
                    (true, "turn") => format!("{id}:yaw"),
                    (true, _) => format!("{id}:pitch"),
                    _ => format!("{id}:{comp}"),
                };
                put(chans, name, if turn { Out::EarTurn(e) } else { Out::EarLift(e) });
            }
        };
        eval.ears = ears.len();
        match cycle {
            "breathe" => {
                if let Some(t) = &trunk {
                    put(&mut chans, format!("{t}:bend"), Out::TrunkBend);
                }
                put(&mut chans, "body:move.y".into(), Out::BodyMoveY);
                put(&mut chans, "body:squash".into(), Out::BodySquash);
                for n in &necks {
                    put(&mut chans, format!("{n}:lift"), Out::NeckLift);
                }
            }
            "blink" => {
                put(&mut chans, "face:blink.left".into(), Out::Blink);
                put(&mut chans, "face:blink.right".into(), Out::Blink);
            }
            "weight_shift" => {
                put(&mut chans, "attitude:shift".into(), Out::Shift);
                put(&mut chans, "body:roll".into(), Out::BodyRoll);
                put(&mut chans, "body:yaw".into(), Out::BodyYaw);
            }
            "ear_twitch" => {
                ear_chan(&mut chans, &mut put, "turn", true);
                ear_chan(&mut chans, &mut put, "lift", false);
            }
            "tail_idle" => {
                for t in &tails {
                    put(&mut chans, format!("{t}:sway"), Out::TailSway);
                    put(&mut chans, format!("{t}:curl.side"), Out::TailCurlSide);
                }
            }
            "tail_wag" => {
                for t in &tails {
                    put(&mut chans, format!("{t}:sway"), Out::TailSway);
                    put(&mut chans, format!("{t}:wave.amp"), Out::TailWaveAmp);
                    put(&mut chans, format!("{t}:wave.phase"), Out::TailWavePhase);
                }
                put(&mut chans, "body:yaw".into(), Out::BodyYaw);
            }
            "eye_dart" => {
                put(&mut chans, "gaze:yaw".into(), Out::GazeYaw);
                put(&mut chans, "gaze:pitch".into(), Out::GazePitch);
            }
            "pant" => {
                put(&mut chans, "face:jaw".into(), Out::Jaw);
                if let Some(t) = &trunk {
                    put(&mut chans, format!("{t}:bend"), Out::TrunkBend);
                }
            }
            "shiver" => {
                put(&mut chans, "body:roll".into(), Out::BodyRoll);
                put(&mut chans, "body:move.x".into(), Out::BodyMoveX);
                ear_chan(&mut chans, &mut put, "turn", true);
            }
            "undulate" => {
                let mut ids: Vec<String> = trunk.iter().cloned().collect();
                ids.extend(necks.iter().cloned());
                ids.extend(tails.iter().cloned());
                for id in ids {
                    put(&mut chans, format!("{id}:wave.amp"), Out::WaveAmp);
                    put(&mut chans, format!("{id}:wave.phase"), Out::WavePhase);
                    put(&mut chans, format!("{id}:wave.count"), Out::WaveCount);
                }
            }
            _ => {
                for (k, &c) in input.noise_channels.iter().enumerate() {
                    if !chans.iter().any(|(x, _)| *x == c) {
                        chans.push((c, Out::Noise(k)));
                    }
                }
            }
        }

        // Schedules and lattices, addressed by index.
        let phi_end = eval.phase_at(w.to).max(0.0);
        let count = phi_end.ceil() as usize + 2;
        match cycle {
            "blink" | "ear_twitch" | "eye_dart" => {
                for n in 0..count {
                    let mut s = stream(input, src, &n.to_string(), "");
                    let jitter = s.unit_f32();
                    let a = s.unit_f32();
                    let b = s.unit_f32();
                    let pick = (s.next_u64() % 3) as u32;
                    let phi = n as f32 + 0.5 + 0.6 * (jitter - 0.5);
                    if phi > phi_end + 1.0 {
                        break;
                    }
                    eval.events.push(Event { t: eval.time_of(phi), a, b, pick });
                }
            }
            "noise" => {
                for &c in &input.noise_channels {
                    let name = input.table.name(c).unwrap_or("");
                    let mut lat = Vec::with_capacity(count + 1);
                    for i in 0..=count {
                        lat.push(stream(input, src, &i.to_string(), name).unit_f32() * 2.0 - 1.0);
                    }
                    eval.lattice.push(lat);
                }
            }
            _ => {}
        }
        let channels = chans.iter().map(|(c, _)| *c).collect();
        eval.outputs = chans.into_iter().map(|(_, o)| o).collect();
        Ok((eval, channels))
    }

    /// The phase in cycles at `t`.
    pub fn phase_at(&self, t: f32) -> f32 {
        let dt = t - self.t0;
        match &self.phase {
            Phase::Linear { rate } => rate * dt,
            Phase::Table { values } => {
                if dt <= 0.0 || values.is_empty() {
                    return 0.0;
                }
                let x = dt * SIM_RATE;
                let k = x.floor() as usize;
                if k + 1 >= values.len() {
                    return *values.last().unwrap_or(&0.0);
                }
                let s = x - k as f32;
                values[k] * (1.0 - s) + values[k + 1] * s
            }
        }
    }

    /// The time at which the phase reaches `phi`.
    fn time_of(&self, phi: f32) -> f32 {
        match &self.phase {
            Phase::Linear { rate } => {
                if *rate > 0.0 {
                    self.t0 + phi / rate
                } else {
                    f32::INFINITY
                }
            }
            Phase::Table { values } => {
                let k = values.partition_point(|v| *v <= phi);
                if k == 0 {
                    return self.t0;
                }
                if k >= values.len() {
                    return f32::INFINITY;
                }
                let (a, b) = (values[k - 1], values[k]);
                let s = if b > a { (phi - a) / (b - a) } else { 0.0 };
                self.t0 + ((k - 1) as f32 + s) * SIM_DT
            }
        }
    }

    fn param(&self, name: &str, t: f32) -> f32 {
        self.params.get(name).map_or_else(|| param_default(&self.cycle, name), |p| p.at(t))
    }

    /// The suppression factor at `t`: 0 inside each span, smoothstep over 0.1 s on either side.
    pub fn suppression(&self, t: f32) -> f32 {
        let mut f = 1.0f32;
        for &(a, b) in &self.suppress {
            let g = if t >= a && t <= b {
                0.0
            } else if t < a {
                1.0 - smoothstep((t - (a - 0.1)) / 0.1)
            } else {
                smoothstep((t - b) / 0.1)
            };
            f = f.min(g);
        }
        f
    }

    /// The events whose interval of `length` seconds holds `t`.
    fn active_events(&self, t: f32, length: f32) -> impl Iterator<Item = &Event> {
        let end = self.events.partition_point(|e| e.t <= t);
        let start = self.events[..end].iter().rposition(|e| e.t + length < t).map_or(0, |i| i + 1);
        self.events[start..end].iter()
    }

    /// Deviations from neutral at `t`, one per output, before amplitude and suppression.
    pub fn eval(&self, t: f32, style: &StyleAt, out: &mut [f32]) {
        let phi = self.phase_at(t);
        let s = (TAU * phi).sin();
        let amount = self.param("amount", t);
        let ex = self.exempt;
        let blink = if self.cycle == "blink" {
            let d = self.param("duration", t).max(1e-3);
            self.active_events(t, d)
                .map(|e| {
                    let x = (t - e.t) / d;
                    if x < 0.4 {
                        (x / 0.4) * (x / 0.4)
                    } else {
                        let u = ((x - 0.4) / 0.6).clamp(0.0, 1.0);
                        (1.0 - u) * (1.0 - u)
                    }
                })
                .fold(0.0f32, f32::max)
        } else {
            0.0
        };
        let twitch = |ear: usize| -> (f32, f32) {
            let mut turn = 0.0;
            let mut lift = 0.0;
            for e in self.active_events(t, 0.25) {
                let x = (t - e.t) / 0.25;
                let shape = (std::f32::consts::PI * x.clamp(0.0, 1.0)).sin();
                let hits = match e.pick {
                    0 => ear == 0,
                    1 => ear == 1 || self.ears == 1,
                    _ => true,
                };
                if hits {
                    let sign = if e.a < 0.5 { -1.0 } else { 1.0 };
                    turn += 0.3 * amount * sign * shape;
                    lift += 0.15 * amount * shape;
                }
            }
            (turn, lift)
        };
        let dart = |which: usize| -> f32 {
            let amt = amount * 2.0 * (1.0 - style.get(GAZE_STEADY, ex));
            let end = self.events.partition_point(|e| e.t <= t);
            if end == 0 {
                return 0.0;
            }
            let target = |e: &Event| if which == 0 { (e.a * 2.0 - 1.0) * 10.0 * amt } else { (e.b * 2.0 - 1.0) * 5.0 * amt };
            let cur = &self.events[end - 1];
            let prev = if end >= 2 { target(&self.events[end - 2]) } else { 0.0 };
            let u = smoothstep((t - cur.t) / 0.05);
            prev * (1.0 - u) + target(cur) * u
        };
        for (o, slot) in self.outputs.iter().zip(out.iter_mut()) {
            *slot = match (self.cycle.as_str(), *o) {
                ("breathe", Out::TrunkBend) => 0.03 * self.param("depth", t) * s,
                ("breathe", Out::BodyMoveY) => 0.01 * self.param("depth", t) * s,
                ("breathe", Out::BodySquash) => 0.02 * self.param("depth", t) * s,
                ("breathe", Out::NeckLift) => 0.02 * self.param("depth", t) * s,
                ("blink", Out::Blink) => blink,
                ("weight_shift", Out::Shift) => amount * (0.3 * s + 0.15 * (style.get(ASYMMETRY, ex) - 0.3)),
                ("weight_shift", Out::BodyRoll) => amount * s,
                ("weight_shift", Out::BodyYaw) => amount * 1.5 * (TAU * phi + 0.5 * std::f32::consts::PI).sin(),
                ("ear_twitch", Out::EarTurn(e)) => twitch(e).0,
                ("ear_twitch", Out::EarLift(e)) => twitch(e).1,
                ("tail_idle", Out::TailSway) => 0.25 * amount * (1.0 + 0.5 * style.get(TAIL_CARRIAGE, ex)) * s,
                ("tail_idle", Out::TailCurlSide) => 0.15 * amount * (1.0 + 0.5 * style.get(TAIL_CARRIAGE, ex)) * (TAU * (phi - 0.25)).sin(),
                ("tail_wag", Out::TailSway) => 0.5 * amount * s,
                ("tail_wag", Out::TailWaveAmp) => 0.25 * amount,
                ("tail_wag", Out::TailWavePhase) => phi,
                ("tail_wag", Out::BodyYaw) => 2.0 * amount * s,
                ("eye_dart", Out::GazeYaw) => dart(0),
                ("eye_dart", Out::GazePitch) => dart(1),
                ("pant", Out::Jaw) => 0.15 * amount * (1.0 + s),
                ("pant", Out::TrunkBend) => 0.02 * amount * s,
                ("shiver", Out::BodyRoll) => 1.5 * amount * s,
                ("shiver", Out::BodyMoveX) => 0.005 * amount * (TAU * phi + 1.3).sin(),
                ("shiver", Out::EarTurn(_)) => 0.1 * amount * (TAU * phi + 0.7).sin(),
                ("undulate", Out::WaveAmp) => self.param("amplitude", t),
                ("undulate", Out::WavePhase) => phi,
                ("undulate", Out::WaveCount) => self.param("count", t) - 1.0,
                ("noise", Out::Noise(k)) => {
                    let lat = &self.lattice[k];
                    let x = phi.max(0.0);
                    let i = x.floor() as usize;
                    let u = x - i as f32;
                    let q = u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
                    let a = lat.get(i).copied().unwrap_or(0.0);
                    let b = lat.get(i + 1).copied().unwrap_or(a);
                    self.param("amplitude", t) * (a * (1.0 - q) + b * q)
                }
                _ => 0.0,
            };
        }
    }
}
