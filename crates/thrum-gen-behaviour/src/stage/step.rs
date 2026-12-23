//! One step after the decisions (docs/stage.md sections 4.6 to 4.12): suspensions, masked
//! sampling of every source, composition in layer order, inertialization of the switched
//! channels, the one solve, measurement and classification, then every clock advanced by one
//! tick with the arrivals, beats and ends that brings.

use super::types::*;
use super::{Stage, Switch};
use crate::core::{yaw_of, FollowerInput};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use thrum_gen_core::Result;
use thrum_gen_graph::{ClaimMode, NodeKind, PostureClass};
use thrum_gen_motion::Placement;
use thrum_gen_perform::{
    observe_pose, sample_channels_into, solve_into, ActiveGoal, ChannelId, ChannelMask, CompiledPerformance, ContactPhase, ControlFrame, ControlSnapshot,
    GoalKind, GoalSubject, RootRate, SIM_DT,
};
use thrum_gen_relate::{classify, inertialize, measure_state, InertialContext, RootFrame, StateView};

/// The composed sources of one instant.
pub(crate) struct Composed {
    pub base_cp: Arc<CompiledPerformance>,
    /// The base layer alone (bridge or hold), dense.
    pub base: Vec<f32>,
    /// Base plus activities and actions, before offsets.
    pub values: Vec<f32>,
    pub goals: Vec<ActiveGoal>,
    pub root: thrum_gen_core::Transform,
    /// Local time of the base performance (what its solve, limits and contacts are read at).
    pub base_t: f32,
}

/// Offsets whose value and rate are below this are dropped once they have decayed.
const OFFSET_DROP: f32 = 1e-6;

impl Stage<'_> {
    /// One step of `SIM_DT`.
    pub fn step(&mut self) -> Result<StageFrame> {
        self.events.clear();
        self.cost = StepCost::default();
        self.accept_and_decide()?;
        self.update_suspensions();
        self.compose_solve_measure()?;
        self.advance_clocks();
        if self.config.scheduler {
            self.schedule();
        }
        let mut events = std::mem::take(&mut self.events);
        events.sort_by_key(StageEvent::order);
        let tick = self.state.tick;
        for e in &events {
            self.all_events.push(TimedEvent { tick, event: e.clone() });
        }
        let frame = self.frame_view(events);
        self.state.tick += 1;
        self.last_frame = Some(frame.clone());
        Ok(frame)
    }

    /// The node's priority and layer key among layers (rank, priority, start order, id).
    fn layer_order(&self) -> Vec<(u8, i32, u64, String, bool)> {
        let mut v: Vec<(u8, i32, u64, String, bool)> = Vec::new();
        for a in &self.state.activities {
            let pri = self.graph.node(&a.node).map_or(0, |n| n.priority);
            v.push((1, pri, a.start_order, a.node.clone(), true));
        }
        for a in &self.state.actions {
            v.push((a.kind.rank(), a.priority, a.start_order, a.node.clone(), false));
        }
        v.sort();
        v
    }

    /// Sub-step 5.1: the causes of every activity's suspension, from the intended posture and
    /// the live exclusive claims of actions and reactions above it.
    pub(crate) fn update_suspensions(&mut self) {
        let intended = self.intended_posture().clone();
        // Live exclusive resources of every running action: (layer key, resources).
        let mut exclusive: Vec<(String, BTreeSet<String>)> = Vec::new();
        for a in self.state.actions.clone() {
            if a.stage == ActionStage::Accommodating {
                continue;
            }
            let Ok(inst) = self.instance(&a.node) else { continue };
            let t = inst.time_at(a.local_ticks);
            let mut res = BTreeSet::new();
            for c in &inst.claims {
                if matches!(c.claim.mode, ClaimMode::Exclusive | ClaimMode::SupportFree) && inst.claim_live(c, t) {
                    res.extend(c.resources.iter().cloned());
                }
            }
            if !res.is_empty() {
                exclusive.push((a.node.clone(), res));
            }
        }
        let tick = self.state.tick;
        for i in 0..self.state.activities.len() {
            let a = self.state.activities[i].clone();
            let Some(node) = self.graph.node(&a.node) else { continue };
            let mut causes = BTreeSet::new();
            if !Self::holds_true(node, &intended) {
                causes.insert("posture".to_string());
            }
            if let Ok(inst) = self.instance(&a.node) {
                let mine: BTreeSet<String> = inst.claims.iter().flat_map(|c| c.resources.iter().cloned()).collect();
                for (by, res) in &exclusive {
                    if !mine.is_disjoint(res) {
                        causes.insert(by.clone());
                    }
                }
            }
            let was = !a.causes.is_empty();
            let now = !causes.is_empty();
            if was != now {
                if now {
                    let by = causes.iter().next().cloned().unwrap_or_default();
                    self.events.push(StageEvent::Suspended { node: a.node.clone(), by });
                } else {
                    self.events.push(StageEvent::Resumed { node: a.node.clone() });
                }
                self.switch_node_channels(&a.node);
            }
            let act = &mut self.state.activities[i];
            act.suspended_since = if now { act.suspended_since.or(Some(tick)) } else { None };
            act.causes = causes;
        }
    }

    fn clock_of(&self, a: &ActivityState) -> u64 {
        self.graph.node(&a.node).and_then(|n| n.clock.as_ref()).and_then(|c| self.state.clocks.get(c).copied()).unwrap_or(a.clock_ticks)
    }

    /// Sample and compose every source at `ahead` ticks past now (docs/stage.md 4.7 and 4.8).
    pub(crate) fn compose(&mut self, ahead: u64) -> Result<Composed> {
        let mut frame = ControlFrame::default();
        // (1) The base layer: the bridge, else the hold's posture with its template's deltas.
        let (base_cp, mut values, mut goals, root, base_t) = if let (Some(b), Some((_, cp))) = (&self.state.bridge, &self.bridge_cp) {
            let t = ((b.local_ticks + ahead) as f64 * f64::from(SIM_DT)) as f32;
            let cp = cp.clone();
            sample_channels_into(&mut frame, &cp, t.min(cp.duration()), &ChannelMask::all(&cp));
            self.cost.sources += 1;
            self.cost.channels_sampled += frame.values.len() as u32;
            let tt = t.min(cp.duration());
            (cp, frame.values.clone(), std::mem::take(&mut frame.goals), frame.root, tt)
        } else {
            let realised = self.state.hold.realised.clone();
            let cp = self.posture_cp(&realised)?;
            sample_channels_into(&mut frame, &cp, 0.5 * cp.duration(), &ChannelMask::all(&cp));
            let mut values = frame.values.clone();
            let goals = std::mem::take(&mut frame.goals);
            let root = frame.root;
            self.cost.sources += 1;
            self.cost.channels_sampled += values.len() as u32;
            if let Ok(inst) = self.instance(&self.state.hold.node.clone()) {
                if !inst.written.is_empty() {
                    let t = inst.time_at(self.state.hold.local_ticks + ahead);
                    let mask = ChannelMask::of(&inst.cp, inst.written.iter().map(|&c| ChannelId(c as u32)));
                    sample_channels_into(&mut frame, &inst.cp, t, &mask);
                    for &c in &inst.written {
                        values[c] += frame.values[c] - self.neutral[c];
                    }
                    self.cost.sources += 1;
                    self.cost.channels_sampled += inst.written.len() as u32;
                }
            }
            let tt = 0.5 * cp.duration();
            (cp, values, goals, root, tt)
        };
        let base = values.clone();
        // (2) Activities and actions in layer order, each over the channels of its live claims.
        let mut freed: BTreeSet<String> = BTreeSet::new();
        for (_, _, _, node, is_activity) in self.layer_order() {
            let (ticks, weight) = if is_activity {
                let Some(a) = self.state.activities.iter().find(|a| a.node == node) else { continue };
                if !a.causes.is_empty() {
                    continue;
                }
                (self.clock_of(a) + ahead, a.weight)
            } else {
                let Some(a) = self.state.actions.iter().find(|a| a.node == node) else { continue };
                if a.stage == ActionStage::Accommodating {
                    continue;
                }
                (a.local_ticks + ahead, 1.0)
            };
            let Ok(inst) = self.instance(&node) else { continue };
            let t = inst.time_at(ticks);
            let mut modes: BTreeMap<usize, ClaimMode> = BTreeMap::new();
            for c in &inst.claims {
                if !inst.claim_live(c, t) {
                    continue;
                }
                if c.claim.mode == ClaimMode::SupportFree {
                    freed.extend(c.resources.iter().cloned());
                }
                let mode = match c.claim.mode {
                    ClaimMode::Additive => ClaimMode::Additive,
                    ClaimMode::Exclusive | ClaimMode::SupportFree => ClaimMode::Exclusive,
                    _ => continue,
                };
                for &ch in &c.channels {
                    let e = modes.entry(ch).or_insert(mode);
                    if mode == ClaimMode::Exclusive {
                        *e = ClaimMode::Exclusive;
                    }
                }
            }
            // Only what the template writes (an exclusive claim also holds what it does not move).
            let written: BTreeSet<usize> = inst.written.iter().copied().collect();
            modes.retain(|c, m| written.contains(c) || *m == ClaimMode::Exclusive && written.contains(c));
            if modes.is_empty() {
                continue;
            }
            let mask = ChannelMask::of(&inst.cp, modes.keys().map(|&c| ChannelId(c as u32)));
            sample_channels_into(&mut frame, &inst.cp, t, &mask);
            self.cost.sources += 1;
            self.cost.channels_sampled += modes.len() as u32;
            for (&c, m) in &modes {
                let v = frame.values[c];
                match m {
                    ClaimMode::Additive => values[c] += weight * (v - self.neutral[c]),
                    _ => values[c] += weight * (v - values[c]),
                }
            }
        }
        // Plants of supports an action frees are dropped while its claim is live.
        if !freed.is_empty() {
            goals.retain(|g| match (&g.kind, &g.subject) {
                (GoalKind::Plant | GoalKind::Stance | GoalKind::Swing, GoalSubject::Effector { id }) => !freed.contains(base_cp.effector_name(*id)),
                _ => true,
            });
        }
        Ok(Composed { base_cp, base, values, goals, root, base_t })
    }

    fn named(&self, values: &[f32], only: Option<&BTreeSet<usize>>) -> BTreeMap<String, f32> {
        self.names.iter().enumerate().filter(|(i, _)| only.is_none_or(|s| s.contains(i))).map(|(i, n)| (n.clone(), values[i])).collect()
    }

    /// Sub-steps (f) to (j).
    fn compose_solve_measure(&mut self) -> Result<()> {
        let tick = self.state.tick;
        let c = self.compose(0)?;
        // (h) Inertialization of the channels whose drivers changed.
        let switch = std::mem::take(&mut self.switch);
        if !matches!(switch, Switch::None) && self.state.previous.len() >= 3 {
            let set: BTreeSet<usize> = match switch {
                Switch::All => (0..self.names.len()).collect(),
                Switch::Some(s) => s,
                Switch::None => BTreeSet::new(),
            };
            let ahead = self.compose(1)?;
            let mut new = ControlSnapshot {
                channels: self.named(&c.values, Some(&set)),
                rates: BTreeMap::new(),
                root: self.state.previous[2].root.clone(),
                root_rate: RootRate::default(),
            };
            for &i in &set {
                new.rates.insert(self.names[i].clone(), (ahead.values[i] - c.values[i]) / SIM_DT);
            }
            // The previous outputs carried one step forward, so the offset is taken at this instant.
            let p = &self.state.previous;
            let mut next = p[2].clone();
            for (k, v) in next.channels.iter_mut() {
                let a = p[1].channels.get(k).copied().unwrap_or(*v);
                *v += *v - a;
            }
            let prev = [p[1].clone(), p[2].clone(), next];
            let settle = self.state.bridge.as_ref().map_or(self.graph.defaults.inertial_settle_s, |b| b.settle_s);
            let ictx =
                InertialContext { settle_s: settle, owned: Default::default(), limits: Default::default(), root_slack_m: 0.0, half_body_m: 0.5 * self.ctx.l };
            let off = inertialize(&prev, SIM_DT, &new, &ictx);
            for &i in &set {
                let name = &self.names[i];
                self.state.offsets.remove(name);
                if let Some(o) = off.channels.get(name) {
                    self.state.offsets.insert(name.clone(), OffsetEntry { offset: *o, since: tick });
                }
            }
        }
        let mut values = c.values.clone();
        let mut gone = Vec::new();
        for (name, e) in &self.state.offsets {
            let t = (tick - e.since) as f32 * SIM_DT;
            let x = e.offset.at(t);
            if t > 0.5 && x.abs() < OFFSET_DROP && e.offset.rate_at(t).abs() < OFFSET_DROP {
                gone.push(name.clone());
                continue;
            }
            if let Some(i) = self.names.iter().position(|n| n == name) {
                values[i] += x;
            }
        }
        for g in gone {
            self.state.offsets.remove(&g);
        }
        // The followers' display weight moves toward 1 while a bridge runs (and toward 0 over
        // the bridge's last `settle_s` and after it) at the rate of one `settle_s`, so a switch
        // between bridges or to a hold never shows or hides them in one step.
        let (target, settle) = match &self.state.bridge {
            Some(b) => {
                let settle_ticks = (b.settle_s / SIM_DT).max(1.0) as u64;
                (if b.local_ticks + settle_ticks < b.duration_ticks { 1.0 } else { 0.0 }, b.settle_s)
            }
            None => (0.0, self.graph.defaults.inertial_settle_s),
        };
        let step = SIM_DT / settle.max(SIM_DT);
        let fw = &mut self.state.follower_weight;
        *fw = if *fw < target { (*fw + step).min(target) } else { (*fw - step).max(target) };
        // (i) One solve on the base performance, then the follower bank.
        let cf = ControlFrame { time: c.base_t, values: values.clone(), root: c.root, goals: c.goals.clone(), followers: Vec::new() };
        let mut frame = std::mem::take(&mut self.out_frame);
        solve_into(&mut frame, &c.base_cp, &cf, &[]);
        self.cost.solves += 1;
        // The followers' source: the base when it has dynamics, else the last base that had
        // them while their weight fades out (a hold adopted mid-bridge has none of its own).
        if !c.base_cp.follower_params().dynamics.is_empty() {
            self.follower_cp = Some(c.base_cp.clone());
        }
        if self.state.follower_weight <= 0.0 && c.base_cp.follower_params().dynamics.is_empty() {
            self.follower_cp = None;
        }
        if let Some(fcp) = self.follower_cp.clone() {
            let params = fcp.follower_params();
            let w = self.state.follower_weight;
            let w = w * w * (3.0 - 2.0 * w);
            let weights = vec![w; params.dynamics.len()];
            let input = FollowerInput { params, from: None, weights: &weights, settle: 1.0 };
            let root = frame.root;
            self.followers.step(&fcp, self.ctx.rig, &input, &root, &mut frame.pose);
        }
        self.state.followers = self.followers.export();
        self.state.contacts = frame
            .contacts
            .iter()
            .filter_map(|ct| {
                let name = c.base_cp.effector_name(ct.effector).to_string();
                self.ctx.art.support(&name)?;
                let p = ct.position;
                let state = match ct.state {
                    ContactPhase::Planted if ct.resting => thrum_gen_motion::SupportStateDoc::Resting { position: p },
                    ContactPhase::Planted => thrum_gen_motion::SupportStateDoc::Planted { position: p },
                    _ => thrum_gen_motion::SupportStateDoc::Free { position: ct.position },
                };
                Some(thrum_gen_motion::SupportStartDoc { support: name, state })
            })
            .collect();
        // (j) Measure and classify with the stage's hysteresis memory.
        let obs = observe_pose(self.ctx.art, self.ctx.rig, &frame.pose, &frame.root, cf.time);
        let control: BTreeMap<String, f32> =
            self.names.iter().zip(&values).zip(&self.neutral).filter(|((_, v), n)| (**v - **n).abs() > 1e-6).map(|((k, v), _)| (k.clone(), *v)).collect();
        let root = RootFrame { origin: frame.root.translation, heading_deg: yaw_of(frame.root.rotation).to_degrees() };
        let view = StateView { observed: &obs, root, control: Some(&control), previous: None };
        let measured = measure_state(&self.ctx, &view, Some(&self.state.classify));
        let postures = classify(&self.ctx, &measured, &mut self.state.classify);
        self.state.posture = postures.first().map(|m| (m.posture.clone(), m.inside));
        // Histories for rates and offsets.
        let snap = ControlSnapshot {
            channels: self.named(&values, None),
            rates: BTreeMap::new(),
            root: Placement { position: frame.root.translation, heading_deg: root.heading_deg },
            root_rate: RootRate::default(),
        };
        self.state.previous.push(snap);
        if self.state.previous.len() > 3 {
            self.state.previous.remove(0);
        }
        self.state.base_previous.push(c.base.clone());
        if self.state.base_previous.len() > 3 {
            self.state.base_previous.remove(0);
        }
        self.out_values = values;
        self.out_goals = c.goals;
        self.out_frame = frame;
        self.out_observed = Some(obs);
        self.out_measured = Some(measured);
        self.out_postures = postures;
        self.out_base = Some(c.base_cp);
        Ok(())
    }

    /// Sub-step (e): every clock by one tick, with what that brings (arrivals, beats, ends).
    fn advance_clocks(&mut self) {
        // (1) The bridge.
        if let Some(b) = self.state.bridge.as_mut() {
            b.local_ticks += 1;
            let t = b.local_ticks as f32 * SIM_DT;
            let mut fresh = Vec::new();
            for p in &b.phases {
                if p.skipped.is_none() && p.from_s <= t + 0.5 * SIM_DT && !b.phases_raised.contains(&p.phase) {
                    fresh.push(p.phase.clone());
                }
            }
            b.phases_raised.extend(fresh.iter().cloned());
            let rel = b.relationship.clone();
            let done = b.local_ticks >= b.duration_ticks;
            for ph in fresh {
                self.events.push(StageEvent::Phase { node: rel.clone(), phase: ph });
            }
            if done {
                self.arrive();
            }
        }
        // (2) The hold.
        self.state.hold.local_ticks += 1;
        // (3) Clocks: shared ones once, own ones per activity; templates without a loop end.
        for v in self.state.clocks.values_mut() {
            *v += 1;
        }
        let mut ended = Vec::new();
        for a in self.state.activities.iter_mut() {
            a.clock_ticks += 1;
        }
        for a in self.state.activities.clone() {
            let Ok(inst) = self.instance(&a.node) else { continue };
            if !inst.looping && (self.clock_of(&a) as f32 * SIM_DT) >= inst.duration - 1e-6 {
                ended.push(a);
            }
        }
        for a in ended {
            self.state.activities.retain(|x| x.node != a.node);
            self.switch_node_channels(&a.node);
            self.events.push(StageEvent::Ended { request: a.request.clone(), node: a.node.clone(), satisfied: false });
            self.end_request(a.request.as_deref(), &a.node, false);
            if let Some(e) = self.state.scheduler.nodes.get_mut(&a.node) {
                let _ = e;
            }
        }
        // Shared clocks no active node names are removed.
        let used: BTreeSet<String> = self.state.activities.iter().filter_map(|a| self.graph.node(&a.node).and_then(|n| n.clock.clone())).collect();
        self.state.clocks.retain(|k, _| used.contains(k));
        // (4) Actions.
        let mut beat_switched: Vec<String> = Vec::new();
        for i in 0..self.state.actions.len() {
            if self.state.actions[i].stage == ActionStage::Accommodating {
                continue;
            }
            let node = self.state.actions[i].node.clone();
            let Ok(inst) = self.instance(&node) else { continue };
            let a = &mut self.state.actions[i];
            if (a.local_ticks as f32 * SIM_DT) < inst.duration {
                a.local_ticks += 1;
            }
            let t = inst.time_at(a.local_ticks);
            let beat = inst.beat_at(t).map(|b| b.id.clone());
            if beat != a.beat && t < inst.duration - 1e-6 {
                a.beat = beat.clone();
                if let Some(b) = beat {
                    self.events.push(StageEvent::Phase { node: node.clone(), phase: b });
                }
                // Claims limited to beats start or stop here: their channels change driver.
                beat_switched.push(node.clone());
            }
        }
        for n in beat_switched {
            self.switch_node_channels(&n);
        }
        // Returns of accommodations whose last support-free beat has passed.
        let returning: Vec<String> = self
            .state
            .actions
            .iter()
            .filter(|a| a.stage == ActionStage::Running && self.state.accommodation.as_ref().is_some_and(|x| x.action == a.node))
            .map(|a| a.node.clone())
            .collect();
        for node in returning {
            let Ok(inst) = self.instance(&node) else { continue };
            let last_free = inst
                .claims
                .iter()
                .filter(|c| c.claim.mode == ClaimMode::SupportFree)
                .flat_map(|c| {
                    if c.claim.beats.is_empty() {
                        vec![inst.duration]
                    } else {
                        inst.beats.iter().filter(|b| c.claim.beats.contains(&b.id)).map(|b| b.end).collect()
                    }
                })
                .fold(0.0f32, f32::max);
            let a = self.state.actions.iter().find(|a| a.node == node).cloned();
            if let Some(a) = a {
                let due = self.state.accommodation.as_ref().is_some_and(|x| x.next_try <= self.state.tick);
                if a.local_ticks as f32 * SIM_DT >= last_free - 1e-6 && self.state.bridge.is_none() && due {
                    self.start_return(&node);
                }
            }
        }
        // Actions at their end (not waiting for a return).
        let finished: Vec<ActionState> = self
            .state
            .actions
            .iter()
            .filter(|a| a.stage == ActionStage::Running && self.state.accommodation.as_ref().is_none_or(|x| x.action != a.node))
            .filter(|a| self.nodes.get(&a.node).is_some_and(|i| a.local_ticks as f32 * SIM_DT >= i.duration - 1e-6))
            .cloned()
            .collect();
        for a in finished {
            self.finish_action(&a);
        }
    }

    /// An action ends: removed, `ended`, effects, and its chained request admitted next step.
    fn finish_action(&mut self, a: &ActionState) {
        self.state.actions.retain(|x| x.node != a.node);
        self.switch_node_channels(&a.node);
        self.events.push(StageEvent::Ended { request: Some(a.request.clone()), node: a.node.clone(), satisfied: false });
        self.end_request(Some(&a.request), &a.node, false);
        if let Some(t) = &a.then {
            let mut r = (**t).clone();
            r.id = format!("{}/then", a.request);
            let _ = self.enqueue(r, RequestOrigin::Chain);
        }
    }

    /// The running bridge has reached its end.
    fn arrive(&mut self) {
        let Some(b) = self.state.bridge.take() else { return };
        self.bridge_cp = None;
        self.switch.all();
        let tick = self.state.tick;
        // A path: the body is at an intermediate posture; the next hop is resolved from this tick's state.
        if let (BridgePurpose::Hold { node }, Some(final_posture)) = (&b.purpose, &b.onward) {
            let state = self.capture_state();
            self.events.push(StageEvent::Phase { node: b.relationship.clone(), phase: format!("via:{}", b.destination) });
            match self.graph.posture(final_posture).cloned() {
                Some(dest) => match self.find_bridge(&state, &dest, Some(node), None, false) {
                    Ok(f) => {
                        self.adopt_bridge(f, &state, b.purpose.clone(), &b.request, &b.origin_posture, &b.origin_hold);
                        return;
                    }
                    Err(reasons) => {
                        self.refuse(&b.request, reasons);
                        self.state.hold.realised = b.realised.clone();
                        return;
                    }
                },
                None => return,
            }
        }
        match &b.purpose {
            BridgePurpose::Hold { node } => {
                let old = std::mem::replace(
                    &mut self.state.hold,
                    HoldState { node: node.clone(), realised: b.realised.clone(), local_ticks: 0, entered_tick: tick, request: Some(b.request.clone()) },
                );
                self.events.push(StageEvent::Arrived { posture: b.destination.clone(), node: node.clone() });
                if let Some(o) = self.outcome_mut(&b.request) {
                    o.arrived_tick = Some(tick);
                    o.outcome = "arrived".into();
                }
                if old.node != *node {
                    self.events.push(StageEvent::Ended { request: old.request.clone(), node: old.node.clone(), satisfied: false });
                    self.end_request(old.request.as_deref(), &old.node, false);
                }
            }
            BridgePurpose::Accommodate { action } => {
                let freed: Vec<String> =
                    b.realised.supports.iter().filter(|s| s.state == thrum_gen_graph::SupportState::Free).map(|s| s.support.clone()).collect();
                let previous = std::mem::replace(&mut self.state.hold.realised, b.realised.clone());
                self.state.accommodation = Some(Accommodation { action: action.clone(), supports_free: freed, previous, since: tick, next_try: tick });
                let first = self.nodes.get(action).and_then(|i| i.beats.first().map(|x| x.id.clone()));
                if let Some(a) = self.state.actions.iter_mut().find(|a| &a.node == action) {
                    a.stage = ActionStage::Running;
                    a.local_ticks = 0;
                    a.beat = first.clone();
                }
                if let Some(f) = first {
                    self.events.push(StageEvent::Phase { node: action.clone(), phase: f });
                }
            }
            BridgePurpose::Return { action } => {
                self.state.hold.realised = b.realised.clone();
                self.state.accommodation = None;
                self.events.push(StageEvent::Arrived { posture: b.destination.clone(), node: self.state.hold.node.clone() });
                if let Some(a) = self.state.actions.iter().find(|a| &a.node == action).cloned() {
                    self.finish_action(&a);
                }
            }
        }
    }

    /// The frame view of the last step.
    pub(crate) fn frame_view(&self, events: Vec<StageEvent>) -> StageFrame {
        let (posture, inside) = self.state.posture.clone().unwrap_or_else(|| (self.state.hold.realised.posture.clone(), true));
        let class = self.graph.posture(&posture).map_or(PostureClass::Other, |p| p.class);
        let mut active = vec![ActiveView {
            node: self.state.hold.node.clone(),
            kind: NodeKind::Hold,
            clock_s: 0.0,
            local_s: self.state.hold.local_ticks as f32 * SIM_DT,
            beat: None,
            weight: 1.0,
            suspended: if self.state.bridge.is_some() { vec!["bridge".into()] } else { vec![] },
        }];
        for (_, _, _, node, is_activity) in self.layer_order() {
            if is_activity {
                let Some(a) = self.state.activities.iter().find(|a| a.node == node) else { continue };
                active.push(ActiveView {
                    node: a.node.clone(),
                    kind: NodeKind::Activity,
                    clock_s: self.clock_of(a) as f32 * SIM_DT,
                    local_s: 0.0,
                    beat: None,
                    weight: a.weight,
                    suspended: a.causes.iter().cloned().collect(),
                });
            } else {
                let Some(a) = self.state.actions.iter().find(|a| a.node == node) else { continue };
                active.push(ActiveView {
                    node: a.node.clone(),
                    kind: a.kind,
                    clock_s: 0.0,
                    local_s: a.local_ticks as f32 * SIM_DT,
                    beat: a.beat.clone(),
                    weight: 1.0,
                    suspended: if a.stage == ActionStage::Accommodating { vec!["accommodating".into()] } else { vec![] },
                });
            }
        }
        let bridge = self.state.bridge.as_ref().map(|b| {
            let t = b.local_ticks as f32 * SIM_DT;
            BridgeView {
                relationship: b.relationship.clone(),
                variant: b.variant.clone(),
                phases: b.phases.iter().filter(|p| p.skipped.is_none() && p.from_s <= t && t < p.to_s).map(|p| p.phase.clone()).collect(),
                progress: b.local_ticks as f32 / b.duration_ticks.max(1) as f32,
                purpose: match &b.purpose {
                    BridgePurpose::Hold { node } => format!("hold:{node}"),
                    BridgePurpose::Accommodate { action } => format!("accommodate:{action}"),
                    BridgePurpose::Return { action } => format!("return:{action}"),
                },
            }
        });
        let contacts = match &self.out_base {
            Some(cp) => self
                .out_frame
                .contacts
                .iter()
                .filter(|c| self.ctx.art.support(cp.effector_name(c.effector)).is_some())
                .map(|c| ContactView {
                    support: cp.effector_name(c.effector).to_string(),
                    state: match c.state {
                        ContactPhase::Planted if c.resting => "resting".into(),
                        ContactPhase::Planted => "planted".into(),
                        ContactPhase::Swing => "swing".into(),
                        ContactPhase::Free => "free".into(),
                    },
                    position: c.position,
                })
                .collect(),
            None => Vec::new(),
        };
        StageFrame {
            tick: self.state.tick,
            hold: self.state.hold.node.clone(),
            hold_posture: self.state.hold.realised.posture.clone(),
            posture,
            inside,
            class,
            active,
            bridge,
            contacts,
            hold_misses: self.out_postures.iter().find(|m| m.posture == self.state.hold.realised.posture).map_or_else(Vec::new, |m| m.misses.clone()),
            cost: self.cost,
            events,
        }
    }

    /// The live claims of every layer that contributes now, as (node, resource id, mode): the
    /// hold (or the bridge in its place) on `posture`, every activity that is not suspended and
    /// every running action, each claim only in its beats.
    pub fn live_claims(&mut self) -> Vec<(String, String, ClaimMode)> {
        let mut out = Vec::new();
        let base = self.state.bridge.as_ref().map_or(self.state.hold.node.clone(), |b| format!("bridge:{}", b.relationship));
        out.push((base, "posture".to_string(), ClaimMode::Exclusive));
        for a in self.state.activities.clone() {
            if !a.causes.is_empty() {
                continue;
            }
            let Ok(inst) = self.instance(&a.node) else { continue };
            let t = inst.time_at(self.clock_of(&a));
            for c in inst.claims.iter().filter(|c| inst.claim_live(c, t)) {
                out.extend(c.resources.iter().map(|r| (a.node.clone(), r.clone(), c.claim.mode)));
            }
        }
        for a in self.state.actions.clone() {
            if a.stage == ActionStage::Accommodating {
                continue;
            }
            let Ok(inst) = self.instance(&a.node) else { continue };
            let t = inst.time_at(a.local_ticks);
            for c in inst.claims.iter().filter(|c| inst.claim_live(c, t)) {
                out.extend(c.resources.iter().map(|r| (a.node.clone(), r.clone(), c.claim.mode)));
            }
        }
        out
    }
}
