//! Control snapshots (docs/motion-evaluation.md section 2.2): the control state of a body at an
//! instant, after layers, style, drivers and attitude expansion, with its rates and the root, and
//! the opening state a performance takes from its document's `start_state`.

use crate::compiled::{CompiledPerformance, SourceBody};
use crate::types::ControlFrame;
use crate::util::SIM_DT;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_locomotion::{GaitState, StartState, SupportStart, SupportStartState};
use thrum_gen_motion::{GaitClocks, Placement, StartStateDoc, SupportStartDoc, SupportStateDoc};

/// The root's motion at the instant of a snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootRate {
    /// World velocity, m/s.
    pub velocity: [f32; 3],
    /// Heading rate, degrees per second.
    pub yaw_rate_deg: f32,
}

/// The control state at an instant: every channel's value (after layers, style, drivers and
/// attitude expansion) and rate, and the root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlSnapshot {
    pub channels: BTreeMap<String, f32>,
    /// Units per second; empty when taken from a single frame.
    pub rates: BTreeMap<String, f32>,
    /// World position (`position[1]` the root's world height) and heading.
    pub root: Placement,
    pub root_rate: RootRate,
}

fn heading_of(compiled: &CompiledPerformance, frame: &ControlFrame) -> f32 {
    match compiled.root_channels[2] {
        Some(c) => frame.values[c as usize],
        None => {
            let q = glam::Quat::from_array(frame.root.rotation);
            let f = q * glam::Vec3::Z;
            f.x.atan2(f.z).to_degrees()
        }
    }
}

/// The snapshot of one control frame (no rates).
pub fn snapshot_of(frame: &ControlFrame, compiled: &CompiledPerformance) -> ControlSnapshot {
    let channels = compiled.table.names().iter().cloned().zip(frame.values.iter().copied()).collect();
    ControlSnapshot {
        channels,
        rates: BTreeMap::new(),
        root: Placement { position: frame.root.translation, heading_deg: heading_of(compiled, frame) },
        root_rate: RootRate::default(),
    }
}

/// The snapshot of `now`, with rates from the difference to `prev` over `dt` seconds.
pub fn snapshot_between(prev: &ControlFrame, now: &ControlFrame, dt: f32, compiled: &CompiledPerformance) -> ControlSnapshot {
    let mut s = snapshot_of(now, compiled);
    if dt > 0.0 {
        s.rates = compiled.table.names().iter().zip(now.values.iter().zip(&prev.values)).map(|(n, (a, b))| (n.clone(), (a - b) / dt)).collect();
        let (a, b) = (now.root.translation, prev.root.translation);
        s.root_rate = RootRate {
            velocity: [(a[0] - b[0]) / dt, (a[1] - b[1]) / dt, (a[2] - b[2]) / dt],
            yaw_rate_deg: (heading_of(compiled, now) - heading_of(compiled, prev)) / dt,
        };
    }
    s
}

/// The snapshot of a compiled performance at `t`, rates by central difference over one
/// simulation step.
pub fn snapshot_at(compiled: &CompiledPerformance, t: f32) -> ControlSnapshot {
    let h = 0.5 * SIM_DT;
    let a = crate::sample_channels_extrapolated(compiled, t - h);
    let b = crate::sample_channels_extrapolated(compiled, t + h);
    let mut s = snapshot_between(&a, &b, SIM_DT, compiled);
    let now = crate::sample_channels(compiled, t);
    s.channels = compiled.table.names().iter().cloned().zip(now.values.iter().copied()).collect();
    s.root = Placement { position: now.root.translation, heading_deg: heading_of(compiled, &now) };
    s
}

impl ControlSnapshot {
    /// The document start state with this snapshot as its control state and `supports`.
    pub fn to_start_state(&self, supports: Vec<SupportStartDoc>, gait: Option<GaitClocks>) -> StartStateDoc {
        StartStateDoc {
            channels: self.channels.clone(),
            rates: self.rates.clone(),
            root: self.root.clone(),
            root_velocity: self.root_rate.velocity,
            yaw_rate_deg: self.root_rate.yaw_rate_deg,
            supports,
            gait,
            clocks: BTreeMap::new(),
        }
    }

    /// The snapshot a document start state holds.
    pub fn from_start_state(doc: &StartStateDoc) -> ControlSnapshot {
        ControlSnapshot {
            channels: doc.channels.clone(),
            rates: doc.rates.clone(),
            root: doc.root.clone(),
            root_rate: RootRate { velocity: doc.root_velocity, yaw_rate_deg: doc.yaw_rate_deg },
        }
    }
}

/// A support's document state as the locomotion planner's start state, one to one.
pub fn support_start(doc: &SupportStartDoc) -> SupportStart {
    let state = match &doc.state {
        SupportStateDoc::Planted { position } => SupportStartState::Planted { position: *position },
        SupportStateDoc::Resting { position } => SupportStartState::Resting { position: *position },
        SupportStateDoc::Swinging { from, to, progress, lift, duration } => {
            SupportStartState::Swinging { from: *from, to: *to, progress: *progress, lift: *lift, duration: *duration }
        }
        SupportStateDoc::Free { position } => SupportStartState::Free { position: *position },
    };
    SupportStart { support: doc.support.clone(), state }
}

/// The planner's support start state as a document support state, one to one.
pub fn support_doc(s: &SupportStart) -> SupportStartDoc {
    let state = match &s.state {
        SupportStartState::Planted { position } => SupportStateDoc::Planted { position: *position },
        SupportStartState::Resting { position } => SupportStateDoc::Resting { position: *position },
        SupportStartState::Swinging { from, to, progress, lift, duration } => {
            SupportStateDoc::Swinging { from: *from, to: *to, progress: *progress, lift: *lift, duration: *duration }
        }
        SupportStartState::Free { position } => SupportStateDoc::Free { position: *position },
    };
    SupportStartDoc { support: s.support.clone(), state }
}

/// The locomotion start state a document start state describes.
pub fn locomotion_start(doc: &StartStateDoc) -> StartState {
    StartState {
        root: doc.root.clone(),
        velocity: [doc.root_velocity[0], doc.root_velocity[2]],
        yaw_rate: doc.yaw_rate_deg.to_radians(),
        supports: doc.supports.iter().map(support_start).collect(),
        gait: doc.gait.as_ref().map(|g| GaitState { mode: g.mode.clone(), clocks: g.clocks.iter().map(|(k, v)| (k.clone(), *v)).collect() }),
    }
}

/// The full document start state of a compiled performance at `t`: the control snapshot, the
/// root's motion, each support's contact state and the gait clocks of a plan ending there.
pub fn start_state_doc_at(compiled: &CompiledPerformance, t: f32) -> StartStateDoc {
    let snap = snapshot_at(compiled, t);
    let st = crate::start_state_at(compiled, t);
    let gait = st.gait.as_ref().map(|g| GaitClocks { mode: g.mode.clone(), clocks: g.clocks.iter().cloned().collect() });
    snap.to_start_state(st.supports.iter().map(support_doc).collect(), gait)
}

/// The opening state of a compiled performance: per channel, the snapshot value, and the offset
/// and rate offset that decay from the normal state to nothing by the channel's first key.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Opening {
    /// Snapshot value per channel (`NaN` where the snapshot has none).
    pub values: Vec<f32>,
    pub offset: Vec<f32>,
    pub rate: Vec<f32>,
    /// Seconds until the offset is gone; infinite holds it.
    pub until: Vec<f32>,
}

/// Seconds over which an opening offset on a channel moved only by cycles or legacy sources
/// decays.
const CONTINUOUS_DECAY: f32 = 0.5;
/// Time constant over which the snapshot rate of a channel nothing moves comes to rest, seconds.
const CARRY: f32 = 0.25;

impl Opening {
    /// Apply at `t`: at the start the snapshot exactly, then the decaying offsets.
    pub fn apply(&self, t: f32, state: &mut [f32]) {
        for (c, s) in state.iter_mut().enumerate() {
            if self.values[c].is_nan() {
                continue;
            }
            if t <= 0.0 {
                *s = self.values[c];
                continue;
            }
            let (o, r, tt) = (self.offset[c], self.rate[c], self.until[c]);
            if o == 0.0 && r == 0.0 {
                continue;
            }
            if tt.is_infinite() {
                // Nothing moves the channel: it keeps the snapshot, its rate carried on and
                // brought to rest over `CARRY`.
                *s += o + r * CARRY * (1.0 - (-t / CARRY).exp());
                continue;
            }
            if t >= tt {
                continue;
            }
            let u = t / tt;
            let (u2, u3) = (u * u, u * u * u);
            let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
            let h10 = u3 - 2.0 * u2 + u;
            *s += h00 * o + h10 * tt * r;
        }
    }
}

/// Build the opening of a compiled performance from its document start state. The normal state
/// at the start and its rate are read from `compiled` (whose opening must be unset).
pub(crate) fn opening(compiled: &CompiledPerformance, doc: &StartStateDoc) -> Opening {
    let n = compiled.table.len();
    let ctx = crate::eval::EvalCtx::kinematic(compiled.fold_rank);
    let f0 = crate::eval::layers::control_frame(compiled, 0.0, None, &ctx).values;
    let f1 = crate::eval::layers::control_frame(compiled, SIM_DT, None, &ctx).values;
    let mut values = vec![f32::NAN; n];
    let mut offset = vec![0.0; n];
    let mut rate = vec![0.0; n];
    let mut until = vec![f32::INFINITY; n];
    // When the document's own keys and continuous sources first move each channel.
    let mut first_key = vec![f32::INFINITY; n];
    let mut continuous = vec![false; n];
    let mut attitude_key = f32::INFINITY;
    for layer in &compiled.layers {
        for src in &layer.sources {
            match &src.body {
                SourceBody::Tracks(tracks) => {
                    for (c, tr) in src.channels.iter().zip(tracks) {
                        if let Some(k) = tr.keys.iter().find(|k| k.t > 1e-6) {
                            let ci = *c as usize;
                            first_key[ci] = first_key[ci].min(k.t);
                            if compiled.table.name(*c).is_some_and(|nm| nm.starts_with("attitude:")) {
                                attitude_key = attitude_key.min(k.t);
                            }
                        }
                    }
                }
                _ => src.channels.iter().for_each(|c| continuous[*c as usize] = true),
            }
        }
    }
    for c in 0..n {
        let Some(name) = compiled.table.name(c as u32) else { continue };
        if name.starts_with("root:") {
            continue;
        }
        let Some(&s) = doc.channels.get(name) else { continue };
        values[c] = s;
        offset[c] = s - f0[c];
        let r = doc.rates.get(name).copied().unwrap_or(0.0);
        rate[c] = r - (f1[c] - f0[c]) / SIM_DT;
        let mut t = first_key[c].min(attitude_key);
        if continuous[c] {
            t = t.min(CONTINUOUS_DECAY);
        }
        until[c] = t;
    }
    Opening { values, offset, rate, until }
}
