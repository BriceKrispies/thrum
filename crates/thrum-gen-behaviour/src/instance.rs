//! A running capability instance: its compiled performance, its clock and phases (entry, a
//! looping hold, exit), and the rigid placement that keeps its root continuous (docs/performer.md
//! sections 3.3, 7 and 9).

use crate::types::{CapabilityInstance, PhaseKind};
use glam::{Quat, Vec3};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;
use thrum_gen_core::Transform;
use thrum_gen_intent::Intention;
use thrum_gen_motion::{Capability, ConstraintSpec, HoldUntil, Performance, Source, TargetRef};
use thrum_gen_perform::{sample_channels, sample_channels_extrapolated, CompiledPerformance, ControlFrame, GoalKind, GoalParams, SIM_DT};

pub(crate) use crate::core::place::{yaw_of, Place};

/// Slack on local-time comparisons, seconds.
pub(crate) const EPS: f32 = 1e-5;

/// Where the phases of an instance lie in its local time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PhaseTimes {
    pub entry_end: f32,
    pub hold: Option<(f32, f32)>,
    pub exit_start: f32,
    pub total: f32,
    /// Every beat: id, start, end.
    pub beats: Vec<(String, f32, f32)>,
    pub entry: Vec<String>,
    pub hold_beats: Vec<String>,
}

impl PhaseTimes {
    pub fn new(cap: &Capability, cp: &CompiledPerformance) -> PhaseTimes {
        let beats: Vec<(String, f32, f32)> = cp.beats().into_iter().map(|b| (b.id, b.start, b.end)).collect();
        let span = |ids: &[String]| -> Option<(f32, f32)> {
            let found: Vec<&(String, f32, f32)> = beats.iter().filter(|b| ids.contains(&b.0)).collect();
            if found.is_empty() {
                return None;
            }
            Some((found.iter().map(|b| b.1).fold(f32::INFINITY, f32::min), found.iter().map(|b| b.2).fold(0.0, f32::max)))
        };
        let total = cp.duration();
        let hold = span(&cap.phases.hold).filter(|(a, b)| b - a > EPS);
        let entry_end = span(&cap.phases.entry).map_or(0.0, |s| s.1);
        let exit_start = span(&cap.phases.exit).map_or(total, |s| s.0);
        PhaseTimes { entry_end, hold, exit_start, total, beats, entry: cap.phases.entry.clone(), hold_beats: cap.phases.hold.clone() }
    }

    pub fn beat(&self, id: &str) -> Option<(f32, f32)> {
        self.beats.iter().find(|b| b.0 == id).map(|b| (b.1, b.2))
    }

    /// The beat holding `t` (the last one at the end).
    pub fn beat_at(&self, t: f32) -> Option<&(String, f32, f32)> {
        self.beats.iter().find(|b| t >= b.1 - EPS && t < b.2 - EPS).or(self.beats.last())
    }

    pub fn has_exit(&self) -> bool {
        self.exit_start < self.total - EPS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Entering,
    Holding,
    Exiting,
    Done,
}

/// What one step of an instance's clock did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Advance {
    /// The settled state was reached this step (the end of entry of a capability with a hold).
    pub settled: bool,
    /// The instance ended this step.
    pub finished: bool,
    /// The local time jumped (a loop or an early exit): the caller re-captures plants.
    pub jumped: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Instance {
    pub cap: usize,
    pub intention: Intention,
    pub data: CapabilityInstance,
    pub perf: Performance,
    pub cp: Arc<CompiledPerformance>,
    pub times: PhaseTimes,
    pub phase: Phase,
    pub local: f32,
    /// The local time before the last step.
    pub prev_local: f32,
    /// Local seconds per tick divided by `SIM_DT` (above 1 in a shortened exit).
    pub rate: f32,
    pub place: Place,
    pub hold_elapsed: f32,
    /// A released hold ends at the next step.
    pub release: bool,
    pub cut_tick: Option<u64>,
    /// The instance ends when its local time reaches this (a skip inside the exit).
    pub end_local: Option<f32>,
    pub reached: bool,
    pub settled: bool,
    pub start_tick: u64,
    /// Non-body slots: the channels the mask lets through.
    pub mask: Option<Vec<bool>>,
    /// Constraint id -> (scene target name, template slot), for live inputs.
    pub live: BTreeMap<String, (String, String)>,
    /// Template slot -> metres its target was raised by at binding (see `Bound::rise`).
    pub rise: BTreeMap<String, f32>,
    /// Template slot -> the target position the instance was compiled with.
    pub compiled_targets: BTreeMap<String, [f32; 3]>,
    /// The placed root at the last sample.
    pub last_root: Transform,
    pub hold_until: HoldUntil,
    /// Supports whose plant was reported as not holding (`perform.plant_slip`), by effector.
    pub slipped: BTreeSet<u32>,
    /// Leap sources of the performance: they do not count as travel.
    pub leaps: Vec<String>,
}

impl Instance {
    pub fn new(
        cap_index: usize,
        cap: &Capability,
        intention: Intention,
        data: CapabilityInstance,
        perf: Performance,
        cp: Arc<CompiledPerformance>,
    ) -> Instance {
        let times = PhaseTimes::new(cap, &cp);
        let slots: Vec<String> = data.targets.keys().cloned().collect();
        let mut live = BTreeMap::new();
        for c in &perf.constraints {
            let target = match &c.spec {
                ConstraintSpec::LookAt { target, .. } | ConstraintSpec::Reach { target, .. } | ConstraintSpec::Aim { target, .. } => target,
                _ => continue,
            };
            if let TargetRef::Scene { id } = target {
                if slots.contains(id) {
                    if let Some(thrum_gen_intent::IntentionTarget::Scene { name }) = data.targets.get(id) {
                        live.insert(c.id.clone(), (name.clone(), id.clone()));
                    }
                }
            }
        }
        let compiled_targets = perf.scene.targets.iter().filter(|t| slots.contains(&t.id)).map(|t| (t.id.clone(), t.position)).collect();
        let mask = (cap.slot != thrum_gen_motion::Slot::Body).then(|| {
            let mut m = vec![false; cp.channel_count()];
            for p in &cap.mask {
                for c in thrum_gen_rig::match_channels(cp.articulation(), p) {
                    if let Some(id) = cp.channel_id(&c) {
                        if let Some(x) = m.get_mut(id.index()) {
                            *x = true;
                        }
                    }
                }
            }
            m
        });
        let hold_until = cap.phases.until.clone().unwrap_or(HoldUntil::Released {});
        let leaps = cp.leaps().into_iter().map(|l| l.source).collect();
        Instance {
            cap: cap_index,
            intention,
            data,
            perf,
            cp,
            times,
            phase: Phase::Entering,
            local: 0.0,
            prev_local: 0.0,
            rate: 1.0,
            place: Place::IDENTITY,
            hold_elapsed: 0.0,
            release: false,
            cut_tick: None,
            end_local: None,
            reached: false,
            settled: false,
            start_tick: 0,
            mask,
            live,
            compiled_targets,
            rise: BTreeMap::new(),
            last_root: Transform::IDENTITY,
            hold_until,
            slipped: BTreeSet::new(),
            leaps,
        }
    }

    /// Start at `local` (a beat start for an amend), in the phase that holds it.
    pub fn start_at(&mut self, local: f32, tick: u64) {
        self.local = local.clamp(0.0, self.times.total);
        self.start_tick = tick;
        self.phase = match self.times.hold {
            Some((hs, he)) if self.local >= hs - EPS && self.local < he - EPS => Phase::Holding,
            _ if self.local >= self.times.exit_start - EPS && self.times.has_exit() => Phase::Exiting,
            _ => Phase::Entering,
        };
    }

    pub fn phase_kind(&self) -> PhaseKind {
        match self.phase {
            Phase::Entering => PhaseKind::Entering,
            Phase::Holding => PhaseKind::Holding,
            Phase::Exiting | Phase::Done => PhaseKind::Exiting,
        }
    }

    pub fn is_done(&self) -> bool {
        self.phase == Phase::Done
    }

    pub fn in_exit(&self) -> bool {
        self.phase == Phase::Exiting || (self.phase != Phase::Holding && self.times.has_exit() && self.local >= self.times.exit_start - EPS)
    }

    /// The compiled (unplaced) root at local `t`.
    pub fn compiled_root(&self, t: f32) -> Transform {
        sample_channels(&self.cp, t).root
    }

    /// Move the clock to `to` keeping the placed root where it is now.
    pub fn jump_to(&mut self, to: f32) {
        let real = self.place.after(Place::of_root(&self.compiled_root(self.local)));
        self.place = real.after(Place::of_root(&self.compiled_root(to)).inverse());
        self.local = to;
    }

    /// Place the instance so that its root at its current local time is `real`.
    pub fn place_at(&mut self, real: &Transform) {
        let c = Place::of_root(&self.compiled_root(self.local));
        self.place = Place::of_root(real).after(c.inverse());
    }

    /// Leave the hold or the entry for the exit, played at `scale` of its duration. Without exit
    /// beats the instance ends. Returns whether the clock jumped.
    pub fn start_exit(&mut self, scale: f32) -> bool {
        self.rate = 1.0 / scale.clamp(0.1, 1.0);
        if !self.times.has_exit() {
            self.phase = Phase::Done;
            return false;
        }
        let jumped = (self.local - self.times.exit_start).abs() > EPS;
        if jumped {
            self.jump_to(self.times.exit_start);
        }
        self.phase = Phase::Exiting;
        jumped
    }

    /// Metres on the ground plane from where the last travel plan of the performance ends
    /// (placed in the world) to `target`; `None` without travel.
    pub fn planned_stop(&self, target: [f32; 3]) -> Option<f32> {
        let plan = self.cp.plans().filter(|p| !self.leaps.contains(&p.source)).last()?;
        let end = self.place.point(plan.end.position);
        Some((target[0] - end[0]).hypot(target[2] - end[2]))
    }

    /// True when the next step of a hold that is not ending wraps back to the hold's start.
    pub fn wraps_next(&self) -> bool {
        match (self.phase, self.times.hold) {
            (Phase::Holding, Some((_, he))) => !self.release && self.local + SIM_DT >= he - EPS,
            _ => false,
        }
    }

    /// The end of the beat in progress, in local time.
    pub fn current_beat_end(&self) -> f32 {
        self.times.beat_at(self.local).map_or(self.times.total, |b| b.2)
    }

    /// One step of the clock. `reached` says whether the goal condition holds (for a hold that
    /// ends when reached).
    pub fn advance(&mut self, tick: u64, reached: bool) -> Advance {
        let mut out = Advance::default();
        self.prev_local = self.local;
        match self.phase {
            Phase::Done => return out,
            Phase::Entering => {
                self.local += SIM_DT;
                if let Some((hs, _)) = self.times.hold {
                    if self.local >= hs - EPS {
                        self.local = self.local.max(hs);
                        self.phase = Phase::Holding;
                        self.hold_elapsed = 0.0;
                        out.settled = true;
                    }
                } else if self.local >= self.times.total - EPS {
                    self.local = self.times.total;
                    self.phase = Phase::Done;
                } else if self.times.has_exit() && self.local >= self.times.exit_start - EPS {
                    self.phase = Phase::Exiting;
                }
            }
            Phase::Holding => {
                let (hs, he) = self.times.hold.unwrap_or((self.local, self.local + SIM_DT));
                let until = match &self.hold_until {
                    HoldUntil::Released {} => self.release,
                    HoldUntil::Reached {} => reached || self.release,
                    HoldUntil::DurationS { seconds } => self.hold_elapsed + 0.5 * SIM_DT >= *seconds || self.release,
                };
                if until {
                    out.jumped = self.start_exit(1.0 / self.rate);
                } else {
                    self.local += SIM_DT;
                    self.hold_elapsed += SIM_DT;
                    if self.local >= he - EPS {
                        let over = self.local - he;
                        let wrap = Place::of_root(&self.compiled_root(he)).after(Place::of_root(&self.compiled_root(hs)).inverse());
                        self.place = self.place.after(wrap);
                        self.local = hs + over.max(0.0);
                        out.jumped = true;
                    }
                }
            }
            Phase::Exiting => {
                self.local += SIM_DT * self.rate;
                if self.local >= self.times.total - EPS {
                    self.local = self.times.total;
                    self.phase = Phase::Done;
                }
            }
        }
        if let Some(end) = self.end_local {
            if self.local >= end - EPS {
                self.local = self.local.min(end);
                self.phase = Phase::Done;
            }
        }
        if self.cut_tick.is_some_and(|c| tick >= c) {
            self.phase = Phase::Done;
        }
        out.finished = self.phase == Phase::Done;
        out
    }

    /// The instance's control frame at its local time, placed in the world.
    pub fn sample(&mut self) -> ControlFrame {
        let mut cf = sample_channels(&self.cp, self.local);
        self.place_frame(&mut cf);
        self.last_root = cf.root;
        cf
    }

    /// The control frame at local `t` without moving the clock. Past the end (an outgoing
    /// instance during a transition) the tracks follow their extrapolation and plans hold their
    /// end state.
    pub fn sample_at(&self, t: f32) -> ControlFrame {
        let mut cf = if t > self.times.total + EPS { sample_channels_extrapolated(&self.cp, t) } else { sample_channels(&self.cp, t) };
        self.place_frame(&mut cf);
        cf
    }

    fn place_frame(&self, cf: &mut ControlFrame) {
        if self.place.is_identity() {
            return;
        }
        cf.root = self.place.transform(&cf.root);
        let pl = self.place;
        let yaw = Quat::from_rotation_y(pl.yaw);
        for g in cf.goals.iter_mut() {
            g.target = if g.kind == GoalKind::Aim { pl.dir(g.target) } else { pl.point(g.target) };
            // World data inside the goal's parameters moves with it.
            match &mut g.params {
                GoalParams::LookAt { neck, head, gaze, .. } => {
                    for part in [neck, head, gaze].into_iter().flatten() {
                        part.target = pl.point(part.target);
                    }
                }
                GoalParams::Release { offset } | GoalParams::Resting { release: Some(offset) } => *offset = pl.dir(*offset),
                GoalParams::Rest { hold: Some(h), .. } => *h = pl.point(*h),
                GoalParams::Resting { release: None } | GoalParams::Rest { hold: None, .. } => {}
                // A bone level's captured world rotation turns with the placement; a body level
                // compares with the heading channel, which stays in the compiled frame.
                GoalParams::Level { rotation, .. } => {
                    if let Some(q) = rotation {
                        *q = (yaw * Quat::from_array(*q)).normalize().to_array();
                    }
                }
                GoalParams::None {} | GoalParams::Aim { .. } | GoalParams::Balance { .. } => {}
            }
        }
    }

    /// True when a locomotion plan of the performance is running at local `t`.
    pub fn travelling_at(&self, t: f32) -> bool {
        self.cp
            .plans()
            .any(|p| !self.leaps.contains(&p.source) && p.root.first().is_some_and(|r| r.t <= t + EPS) && p.root.last().is_some_and(|r| t < r.t - EPS))
    }

    /// True when the performance has a travelling source.
    pub fn has_travel(&self) -> bool {
        self.perf.sources().any(|s| matches!(s, Source::Locomotion(_) | Source::Steps(_) | Source::Leap(_)))
    }

    /// True when the named beat has ended.
    pub fn beat_done(&self, beat: &str) -> bool {
        let Some((_, end)) = self.times.beat(beat) else { return false };
        if self.local >= end - EPS {
            return true;
        }
        match self.phase {
            Phase::Holding => self.times.entry.iter().any(|b| b == beat),
            Phase::Exiting | Phase::Done => !self.times.beats.iter().any(|b| b.0 == beat && b.1 >= self.times.exit_start - EPS),
            Phase::Entering => false,
        }
    }

    /// Where the root is now (placed), as a point.
    pub fn root_position(&self) -> Vec3 {
        Vec3::from_array(self.last_root.translation)
    }
}
