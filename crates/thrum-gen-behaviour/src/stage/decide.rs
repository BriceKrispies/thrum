//! Accepting and deciding requests (docs/stage.md sections 3, 4.1 to 4.4, 6.1 and 7): the due
//! list in priority order, supersession, the pending queue with leave ticks and dwell windows,
//! compatibility of the candidate against the whole active set, and the outcome of each
//! request: compose, yield, accommodate, a hold change (continuous adoption or a bridge
//! synthesized from the captured state), or a refusal with reasons that changes nothing.

use super::body::support_selector;
use super::types::*;
use super::{Stage, Switch};
use std::collections::{BTreeMap, VecDeque};
use thrum_gen_core::Result;
use thrum_gen_graph::{
    compatibility, merge_claims, posture_claims, timeline_of, BeatSpan, ClaimTimeline, Compatibility, DestinationOverrides, InterruptPolicy, Node, NodeKind,
    Posture, ResolvedBeats, StateOrigin as GraphOrigin, SupportPlace, SupportState,
};
use thrum_gen_motion::{Placement, StartStateDoc, SupportStartDoc, SupportStateDoc};
use thrum_gen_perform::{start_state_doc_at, SIM_DT};
use thrum_gen_relate::{
    capture, classify_plain, match_posture, realise_attempt, resolve, state_of_realised, Outcome, PhysicalState, RealisedPosture, RequestInfo, Resolution,
    ResolveOptions, StateOrigin, Target,
};

/// What became of one decision.
enum Decided {
    Done,
    /// Wait in the queue until this tick.
    Defer(u64),
    Refused(Vec<StageReason>),
}

/// A bridge found for a target, with what was tried before it.
pub(crate) struct Found {
    pub bridge: thrum_gen_relate::Bridge,
    pub relationship: String,
    pub variant: Option<String>,
    pub settle_s: f32,
    pub considered: Vec<String>,
    /// The posture the path ends in when this bridge only reaches an intermediate one.
    pub onward: Option<String>,
}

fn ticks_of(s: f32) -> u64 {
    (s / SIM_DT).round().max(0.0) as u64
}

impl Stage<'_> {
    pub(crate) fn priority_of(&self, p: &Pending) -> i32 {
        let node = self.node_of(&p.request.perform).ok();
        p.request.priority.unwrap_or_else(|| node.and_then(|n| self.graph.node(&n)).map_or(0, |n| n.priority))
    }

    pub(crate) fn outcome_mut(&mut self, request: &str) -> Option<&mut RequestOutcome> {
        self.state.outcomes.iter_mut().rev().find(|o| o.request == request)
    }

    pub(crate) fn refuse(&mut self, request: &str, reasons: Vec<StageReason>) {
        if let Some(o) = self.outcome_mut(request) {
            if o.outcome == "pending" {
                o.outcome = "unsupported".into();
                o.reasons = reasons.clone();
            }
        }
        self.events.push(StageEvent::Unsupported { request: request.to_string(), reasons });
    }

    pub(crate) fn mark_started(&mut self, request: &str, node: &str, via: Option<String>) {
        let tick = self.state.tick;
        if let Some(o) = self.outcome_mut(request) {
            if o.started_tick.is_none() {
                o.started_tick = Some(tick);
                o.outcome = "started".into();
                o.via = via.clone();
            }
        }
        self.events.push(StageEvent::Started { request: request.to_string(), node: node.to_string(), via });
    }

    /// The posture the body is intended to be in: the running bridge's destination, else the
    /// hold's posture (docs/stage.md section 5.1).
    pub(crate) fn intended_posture(&self) -> &Posture {
        let id = self.state.bridge.as_ref().map_or(&self.state.hold.realised.posture, |b| &b.destination);
        self.graph.posture(id).unwrap_or(&self.graph.postures[0])
    }

    pub(crate) fn holds_true(node: &Node, p: &Posture) -> bool {
        node.contract.holds.as_ref().is_none_or(|h| h.matches_named(&p.id, Some(&p.family)))
    }

    fn entry_holds(node: &Node, p: &Posture) -> bool {
        node.contract.entry.is_empty() || node.contract.entry.iter().any(|e| e.posture.matches_named(&p.id, Some(&p.family)))
    }

    fn beats_of(&mut self, node: &str) -> ResolvedBeats {
        match self.instance(node) {
            Ok(i) => ResolvedBeats { beats: i.beats.iter().map(|b| BeatSpan { id: b.id.clone(), start_s: b.start, end_s: b.end }).collect() },
            Err(_) => ResolvedBeats::default(),
        }
    }

    /// The claim timeline of everything running: the hold (with the claims of its intended
    /// posture), every activity and every action, over the beats still to run.
    pub(crate) fn active_timeline(&mut self) -> ClaimTimeline {
        let now = self.state.tick as f32 * SIM_DT;
        let mut out = ClaimTimeline::default();
        let posture = self.intended_posture().clone();
        if let Some(h) = self.graph.node(&self.state.hold.node) {
            let claims = merge_claims(&h.contract.claims, &posture_claims(&posture));
            out = out.merged(timeline_of(h, &claims, &ResolvedBeats::default(), self.state.hold.entered_tick as f32 * SIM_DT, 0));
        }
        for a in self.state.activities.clone() {
            let Some(n) = self.graph.node(&a.node) else { continue };
            let beats = self.beats_of(&a.node);
            out = out.merged(timeline_of(n, &n.contract.claims, &beats, a.started_tick as f32 * SIM_DT, a.start_order));
        }
        for a in self.state.actions.clone() {
            let Some(n) = self.graph.node(&a.node) else { continue };
            let beats = self.beats_of(&a.node);
            let start = now - a.local_ticks as f32 * SIM_DT;
            out = out.merged(timeline_of(n, &n.contract.claims, &beats, start, a.start_order));
        }
        out
    }

    /// The verdict of `node` started now against the active set.
    pub(crate) fn verdict(&mut self, node: &Node) -> Compatibility {
        let active = self.active_timeline();
        let beats = self.beats_of(&node.id);
        let claims = if node.kind.governs_body() {
            let p = self.graph.postures.iter().find(|p| Self::holds_true(node, p)).cloned();
            merge_claims(&node.contract.claims, &p.map(|p| posture_claims(&p)).unwrap_or_default())
        } else {
            node.contract.claims.clone()
        };
        let cand = timeline_of(node, &claims, &beats, self.state.tick as f32 * SIM_DT, self.state.start_order);
        // A hold candidate replaces the hold: judge it against everything but the hold.
        let active = if node.kind.governs_body() {
            ClaimTimeline { claims: active.claims.into_iter().filter(|c| c.node != self.state.hold.node).collect() }
        } else {
            active
        };
        compatibility(self.graph, self.ctx.art, &active, &cand)
    }

    // ------------------------------------------------------------------ capture

    /// The physical state of the base layer now (docs/stage.md section 4.3): the hold or bridge
    /// without activities and offsets, with rates over the last three steps, the root and each
    /// support's contact state (a swing in progress from the running bridge).
    pub(crate) fn capture_state(&mut self) -> PhysicalState {
        let hist = &self.state.base_previous;
        let Some(last) = hist.last() else {
            let doc = state_of_realised(&self.ctx, &self.state.hold.realised);
            return capture(&self.ctx, doc, StateOrigin::Posture { posture: self.state.hold.realised.posture.clone() });
        };
        let dt = SIM_DT;
        let mut channels = BTreeMap::new();
        let mut rates = BTreeMap::new();
        for (i, name) in self.names.iter().enumerate() {
            let c = last[i];
            let r = if hist.len() >= 3 {
                let (a, b) = (hist[hist.len() - 3][i], hist[hist.len() - 2][i]);
                (3.0 * c - 4.0 * b + a) / (2.0 * dt)
            } else {
                0.0
            };
            // The last base sample is one step old: carry it to now.
            channels.insert(name.clone(), c + r * dt);
            if r.abs() > 1e-6 {
                rates.insert(name.clone(), r);
            }
        }
        let root = self.state.hold.realised.root;
        let supports: Vec<SupportStartDoc> = match (&self.state.bridge, &self.bridge_cp) {
            (Some(b), Some((_, cp))) => start_state_doc_at(cp, b.local_ticks as f32 * dt).supports,
            _ => self.state.contacts.clone(),
        };
        let doc = StartStateDoc {
            channels,
            rates,
            root: Placement { position: root.origin, heading_deg: root.heading_deg },
            root_velocity: [0.0; 3],
            yaw_rate_deg: 0.0,
            supports,
            gait: None,
            clocks: BTreeMap::new(),
        };
        capture(&self.ctx, doc, StateOrigin::Pose {})
    }

    /// `<best posture>:<support states>:<origin>` of a captured state.
    pub(crate) fn start_class(&self, state: &PhysicalState) -> String {
        let best = classify_plain(&self.ctx, &state.measured).first().map_or("none".to_string(), |m| m.posture.clone());
        let sup: String = state
            .start
            .supports
            .iter()
            .map(|s| match s.state {
                SupportStateDoc::Planted { .. } => 'P',
                SupportStateDoc::Resting { .. } => 'R',
                SupportStateDoc::Swinging { .. } => 'S',
                SupportStateDoc::Free { .. } => 'F',
            })
            .collect();
        let origin = self.state.bridge.as_ref().map_or("free".to_string(), |b| format!("bridge.{}", b.relationship));
        format!("{best}:{sup}:{origin}")
    }

    // ------------------------------------------------------------------ resolution

    /// Find and synthesize a bridge from `state` to `dest` (docs/motion-relationships.md section
    /// 4.1, steps 2 and 4): explicit relationships, then rules by specificity, each synthesized
    /// from the captured state; the first that synthesizes is used. A relationship from the
    /// destination to itself is an in-place performance, not a way to reach it, and is skipped.
    pub(crate) fn find_bridge(
        &mut self,
        state: &PhysicalState,
        dest: &Posture,
        target: Option<&str>,
        prefer: Option<&str>,
        reaction: bool,
    ) -> std::result::Result<Found, Vec<StageReason>> {
        let matches = classify_plain(&self.ctx, &state.measured);
        let mut postures: Vec<String> = matches.iter().filter(|m| m.inside).map(|m| m.posture.clone()).collect();
        if let Some(m) = matches.first() {
            if !postures.contains(&m.posture) {
                postures.push(m.posture.clone());
            }
        }
        let origin = match &self.state.bridge {
            Some(b) => {
                if !postures.contains(&b.destination) {
                    postures.push(b.destination.clone());
                }
                GraphOrigin::Bridge { relationship: b.relationship.clone() }
            }
            None => GraphOrigin::Free,
        };
        // The relate resolution (docs/motion-relationships.md section 4): explicit relationships, rules,
        // the generic reconfiguration and a path through intermediate stable postures. The
        // continuous blend is the stage's own (`continuous`), tried before this.
        let req = RequestInfo {
            id: target.unwrap_or(&dest.id).to_string(),
            kind: "hold".into(),
            priority: 0,
            reaction,
            manner: BTreeMap::new(),
            prefer: prefer.map(str::to_string),
            variant: None,
        };
        let opts = ResolveOptions { origin, analytic_only: false, extra_from: postures.clone(), skip_continuous: true, lenient_checks: true };
        self.cost.syntheses += 1;
        let resolved = resolve(&self.ctx, &mut self.resolve_cache, state, &Target::Posture { id: dest.id.clone() }, &req, &opts);
        let considered: Vec<String> = resolved
            .considered
            .iter()
            .map(|c| {
                format!(
                    "{}{}: {}",
                    c.relationship.clone().unwrap_or_else(|| format!("{:?}", c.origin)),
                    c.variant.as_ref().map_or(String::new(), |v| format!("/{v}")),
                    match &c.outcome {
                        Outcome::Chosen {} => "chosen".to_string(),
                        Outcome::Passed { reasons } => reasons.iter().take(2).map(|r| r.detail.clone()).collect::<Vec<_>>().join("; "),
                        Outcome::CachedNegative { .. } => "cached refusal".into(),
                        Outcome::NotTried { why } => why.clone(),
                    }
                )
            })
            .collect();
        let (plan, onward) = match &resolved.resolution {
            Resolution::Bridge { plan } => (plan.clone(), None),
            Resolution::Path { steps, .. } => (steps[0].clone(), Some(dest.id.clone())),
            Resolution::Unsupported { reasons } => {
                let mut out: Vec<StageReason> = vec![StageReason::new(
                    "stage.no_relationship",
                    format!("posture {}", dest.id),
                    format!("no relationship, generic reconfiguration or path leads from [{}] to `{}`", postures.join(", "), dest.id),
                )];
                out.extend(reasons.iter().map(StageReason::of_relate));
                return Err(out);
            }
            other => {
                return Err(vec![StageReason::new(
                    "stage.no_relationship",
                    format!("posture {}", dest.id),
                    format!("resolution `{}` gives no bridge", other.class()),
                )])
            }
        };
        let Some(bridge) = resolved.bridge else {
            return Err(vec![StageReason::new("stage.no_relationship", format!("posture {}", dest.id), "the resolution produced no bridge")]);
        };
        let rel_id = plan.relationship.clone().unwrap_or_else(|| "generic".to_string());
        let settle_s = plan
            .relationship
            .as_deref()
            .and_then(|r| self.graph.relationship(r))
            .and_then(|r| r.timing.settle_s)
            .unwrap_or(self.graph.defaults.inertial_settle_s);
        Ok(Found { settle_s, relationship: rel_id, variant: plan.variant.clone(), bridge, considered, onward })
    }

    /// The implicit continuous bridge (docs/motion-relationships.md section 4.2, reduced): the
    /// captured state is inside the destination posture, every support's touching class is the
    /// destination's and no support is swinging. The destination is realised with the touching
    /// supports pinned where they are, so nothing planted moves.
    pub(crate) fn continuous(&self, state: &PhysicalState, dest: &Posture) -> Option<RealisedPosture> {
        if !match_posture(&self.ctx, &state.measured, dest, 0.0).inside {
            return None;
        }
        let rp = self.ctx.resolved_posture(&dest.id)?;
        if state.start.supports.iter().any(|s| matches!(s.state, SupportStateDoc::Swinging { .. })) {
            return None;
        }
        let mut pins = Vec::new();
        for (i, m) in state.measured.supports.iter().enumerate() {
            let touching = matches!(m.state, SupportState::Planted | SupportState::Resting);
            match rp.state.get(i).copied().flatten() {
                Some(SupportState::Free) if touching => return None,
                Some(SupportState::Planted | SupportState::Resting) if !touching => return None,
                _ => {}
            }
            if touching {
                let sel = support_selector(&m.support)?;
                pins.push(SupportPlace {
                    select: sel,
                    fore_aft_len: [m.fore_aft_len - 0.001, m.fore_aft_len + 0.001],
                    lateral_len: [m.lateral_len - 0.001, m.lateral_len + 0.001],
                });
            }
        }
        let overrides = DestinationOverrides { placement: pins, ..Default::default() };
        let root = Placement { position: state.start.root.position, heading_deg: state.start.root.heading_deg };
        let a = realise_attempt(&self.ctx, dest, &overrides, &root);
        a.reasons.is_empty().then_some(a.realised)
    }

    // ------------------------------------------------------------------ the step's decisions

    /// Sub-steps (a) to (d) for every due request.
    pub(crate) fn accept_and_decide(&mut self) -> Result<()> {
        let tick = self.state.tick;
        let ttl = ticks_of(self.config.pending_ttl_s);
        // Expiry.
        let (expired, keep): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.state.pending).into_iter().partition(|p| p.accepted_tick + ttl < tick);
        self.state.pending = keep;
        for p in expired {
            self.refuse(&p.request.id, vec![StageReason::new("stage.expired", p.request.id.clone(), "waited longer than the pending time to live")]);
        }
        let (due, wait): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.state.pending).into_iter().partition(|p| p.not_before <= tick);
        self.state.pending = wait;
        let mut list: Vec<Pending> = std::mem::take(&mut self.state.inbox);
        list.extend(due);
        list.sort_by(|a, b| self.priority_of(b).cmp(&self.priority_of(a)).then(a.seq.cmp(&b.seq)));
        // Same node, same mode: the latest arrival of the highest priority wins.
        let mut kept: Vec<Pending> = Vec::new();
        for p in list {
            let node = self.node_of(&p.request.perform).unwrap_or_default();
            let pri = self.priority_of(&p);
            if let Some(i) = kept.iter().position(|k| self.node_of(&k.request.perform).unwrap_or_default() == node && k.request.mode == p.request.mode) {
                let kp = self.priority_of(&kept[i]);
                if pri == kp && p.seq > kept[i].seq {
                    let old = kept.remove(i);
                    self.supersede(&old.request.id);
                    kept.push(p);
                } else {
                    self.supersede(&p.request.id);
                }
                continue;
            }
            kept.push(p);
        }
        // Stops after starts of the same node.
        kept.sort_by_key(|p| p.request.mode == RequestMode::Stop);
        let mut queue: VecDeque<Pending> = kept.into();
        let mut resolutions = 0usize;
        while let Some(p) = queue.pop_front() {
            let node = match self.node_of(&p.request.perform) {
                Ok(n) => n,
                Err(e) => {
                    self.refuse(&p.request.id, vec![StageReason::new("no_node", p.request.id.clone(), e.message)]);
                    continue;
                }
            };
            let governs = self.graph.node(&node).is_some_and(|n| n.kind.governs_body());
            if governs && p.request.mode != RequestMode::Stop {
                if resolutions >= self.config.max_resolutions_per_tick {
                    self.push_pending(Pending { not_before: tick + 1, ..p });
                    continue;
                }
                resolutions += 1;
            }
            match self.decide(&p, &node, &mut queue)? {
                Decided::Done => {
                    if p.origin == RequestOrigin::Mind {
                        self.state.scheduler.mind_tick = Some(tick);
                    }
                }
                Decided::Defer(t) => self.push_pending(Pending { not_before: t, ..p }),
                Decided::Refused(r) => self.refuse(&p.request.id, r),
            }
        }
        Ok(())
    }

    fn supersede(&mut self, id: &str) {
        if let Some(o) = self.outcome_mut(id) {
            o.outcome = "superseded".into();
        }
        self.events.push(StageEvent::Unsupported {
            request: id.to_string(),
            reasons: vec![StageReason::new("stage.superseded", id.to_string(), "a later request for the same thing replaced it")],
        });
    }

    /// Put a request in the pending queue; a hold-changing request supersedes the hold-changing
    /// requests already waiting (docs/stage.md section 7.4); the queue is bounded.
    fn push_pending(&mut self, p: Pending) {
        let node = self.node_of(&p.request.perform).unwrap_or_default();
        let governs = self.graph.node(&node).is_some_and(|n| n.kind.governs_body());
        if governs && p.request.mode != RequestMode::Stop {
            let olds: Vec<String> = self
                .state
                .pending
                .iter()
                .filter(|q| {
                    q.seq != p.seq
                        && q.request.mode != RequestMode::Stop
                        && self.node_of(&q.request.perform).ok().and_then(|n| self.graph.node(&n)).is_some_and(|n| n.kind.governs_body())
                })
                .map(|q| q.request.id.clone())
                .collect();
            for id in olds {
                self.state.pending.retain(|q| q.request.id != id);
                self.supersede(&id);
            }
        }
        self.state.pending.retain(|q| q.seq != p.seq);
        self.state.pending.push(p);
        if self.state.pending.len() > self.config.max_pending {
            let mut worst = 0;
            for i in 1..self.state.pending.len() {
                let (a, b) = (&self.state.pending[i], &self.state.pending[worst]);
                if (self.priority_of(a), std::cmp::Reverse(a.seq)) < (self.priority_of(b), std::cmp::Reverse(b.seq)) {
                    worst = i;
                }
            }
            let d = self.state.pending.remove(worst);
            self.refuse(&d.request.id, vec![StageReason::new("stage.pending_full", d.request.id.clone(), "the pending queue is full")]);
        }
    }

    fn decide(&mut self, p: &Pending, node_id: &str, queue: &mut VecDeque<Pending>) -> Result<Decided> {
        let Some(node) = self.graph.node(node_id).cloned() else {
            return Ok(Decided::Refused(vec![StageReason::new("stage.unknown_node", node_id, "not in the graph")]));
        };
        if p.request.mode == RequestMode::Stop {
            return Ok(self.decide_stop(p, &node));
        }
        if node.kind.governs_body() {
            return self.decide_hold(p, &node);
        }
        self.decide_layer(p, &node, queue)
    }

    fn decide_stop(&mut self, p: &Pending, node: &Node) -> Decided {
        let id = &p.request.id;
        match node.kind {
            NodeKind::Hold | NodeKind::Travel => {
                Decided::Refused(vec![StageReason::new("stage.hold_required", node.id.clone(), "a hold cannot be stopped; request another hold")])
            }
            NodeKind::Activity => {
                if let Some(i) = self.state.activities.iter().position(|a| a.node == node.id) {
                    let a = self.state.activities.remove(i);
                    self.switch_node_channels(&a.node);
                    self.end_request(a.request.as_deref(), &a.node, false);
                    self.events.push(StageEvent::Ended { request: Some(id.clone()), node: node.id.clone(), satisfied: false });
                    self.end_request(Some(id), &node.id, false);
                } else {
                    self.events.push(StageEvent::Ended { request: Some(id.clone()), node: node.id.clone(), satisfied: true });
                    self.end_request(Some(id), &node.id, true);
                }
                Decided::Done
            }
            NodeKind::Action | NodeKind::Reaction => {
                if let Some(i) = self.state.actions.iter().position(|a| a.node == node.id) {
                    let theirs = self.state.actions[i].request.clone();
                    self.drop_action(i, id, "free", false);
                    self.events.push(StageEvent::Ended { request: Some(theirs.clone()), node: node.id.clone(), satisfied: false });
                    self.end_request(Some(&theirs), &node.id, false);
                    self.end_request(Some(id), &node.id, false);
                } else {
                    self.events.push(StageEvent::Ended { request: Some(id.clone()), node: node.id.clone(), satisfied: true });
                    self.end_request(Some(id), &node.id, true);
                }
                Decided::Done
            }
        }
    }

    pub(crate) fn end_request(&mut self, request: Option<&str>, _node: &str, satisfied: bool) {
        let tick = self.state.tick;
        if let Some(r) = request {
            if let Some(o) = self.outcome_mut(r) {
                o.ended_tick = Some(tick);
                if satisfied && o.started_tick.is_none() {
                    o.outcome = "satisfied".into();
                } else if o.outcome != "interrupted" {
                    o.outcome = "ended".into();
                }
            }
        }
    }

    /// Mark every channel a node's claims cover (or its template writes) as switched.
    pub(crate) fn switch_node_channels(&mut self, node: &str) {
        if let Ok(inst) = self.instance(node) {
            let mut ch: Vec<usize> = inst.claims.iter().flat_map(|c| c.channels.iter().copied()).collect();
            ch.extend(inst.written.iter().copied());
            self.switch.add(ch);
        }
    }

    /// Drop a running action (an interruption or a stop). An action that had the hold
    /// reorganised returns it: the return bridge is resolved from the state now.
    pub(crate) fn drop_action(&mut self, i: usize, by: &str, policy: &str, interrupted: bool) {
        let a = self.state.actions.remove(i);
        self.switch_node_channels(&a.node);
        if interrupted {
            let inst = self.instance(&a.node).ok();
            let (beat, frac) = inst.map_or((String::new(), 0.0), |inst| {
                let t = inst.time_at(a.local_ticks);
                (inst.beat_at(t).map_or(String::new(), |b| b.id.clone()), t / inst.duration.max(1e-3))
            });
            self.events.push(StageEvent::Interrupted {
                request: a.request.clone(),
                by: by.to_string(),
                policy: policy.to_string(),
                at_phase: beat,
                fraction: frac,
                latency_ticks: 0,
                cut: false,
            });
            let tick = self.state.tick;
            if let Some(o) = self.outcome_mut(&a.request) {
                o.outcome = "interrupted".into();
                o.ended_tick = Some(tick);
            }
        }
        let accommodated = self.state.accommodation.as_ref().is_some_and(|x| x.action == a.node);
        let returning_for = matches!(&self.state.bridge, Some(b) if matches!(&b.purpose, BridgePurpose::Accommodate { action } | BridgePurpose::Return { action } if *action == a.node));
        if accommodated || returning_for {
            // The body goes back to the hold's own posture.
            let prev = self.state.accommodation.as_ref().map(|x| x.previous.posture.clone());
            let back = prev.or_else(|| self.state.bridge.as_ref().map(|b| b.origin_posture.clone()));
            if let Some(posture) = back {
                self.state.accommodation = None;
                let hold = self.state.hold.node.clone();
                let state = self.capture_state();
                if let Some(dest) = self.graph.posture(&posture).cloned() {
                    match self.find_bridge(&state, &dest, None, None, false) {
                        Ok(f) => self.adopt_bridge(f, &state, BridgePurpose::Return { action: a.node.clone() }, &a.request, &posture, &hold),
                        Err(r) => self.events.push(StageEvent::Degraded { request: Some(a.request.clone()), issues: r }),
                    }
                }
            }
        }
    }

    /// Start running a synthesized bridge.
    pub(crate) fn adopt_bridge(&mut self, f: Found, state: &PhysicalState, purpose: BridgePurpose, request: &str, origin_posture: &str, origin_hold: &str) {
        let tick = self.state.tick;
        let duration_ticks = ticks_of(f.bridge.duration_s).max(1);
        if let Some(dir) = std::env::var_os("STAGE_DUMP_BRIDGES") {
            let path = std::path::Path::new(&dir).join(format!("bridge-{tick}-{}.performance.json", f.relationship));
            if let Ok(text) = serde_json::to_string_pretty(&f.bridge.performance) {
                let _ = std::fs::write(path, text);
            }
        }
        let cp = match super::body::compile_perf(&self.subject, &f.bridge.performance, &f.relationship) {
            Ok(cp) => cp,
            Err(e) => {
                self.refuse(request, vec![StageReason::new("stage.compile", f.relationship.clone(), e.message)]);
                return;
            }
        };
        self.cost.compiles += 1;
        let class = self.start_class(state);
        let purpose_name = match &purpose {
            BridgePurpose::Hold { node } => format!("hold:{node}"),
            BridgePurpose::Accommodate { action } => format!("accommodate:{action}"),
            BridgePurpose::Return { action } => format!("return:{action}"),
        };
        let m = &state.measured;
        self.state.bridges.push(BridgeRecord {
            tick,
            request: request.to_string(),
            relationship: f.relationship.clone(),
            variant: f.variant.clone(),
            destination: f.bridge.destination.posture.clone(),
            purpose: purpose_name,
            start_class: class.clone(),
            start_summary: serde_json::json!({
                "body_height": m.body_height, "pitch_deg": m.pitch_deg, "roll_deg": m.roll_deg, "balance_margin_len": m.balance_margin_len,
                "supports": m.supports.iter().map(|s| format!("{}:{:?}", s.support, s.state)).collect::<Vec<_>>(),
                "rests_touching": m.rests.iter().filter(|r| r.touching).map(|r| r.id.clone()).collect::<Vec<_>>(),
                "moving_channels": state.start.rates.len(),
            }),
            duration_s: f.bridge.duration_s,
            phases: f.bridge.phases.clone(),
            considered: f.considered.clone(),
        });
        let phases_now: Vec<String> = f.bridge.phases.iter().filter(|p| p.skipped.is_none() && p.from_s <= 0.5 * SIM_DT).map(|p| p.phase.clone()).collect();
        for ph in &phases_now {
            self.events.push(StageEvent::Phase { node: f.relationship.clone(), phase: ph.clone() });
        }
        self.state.bridge = Some(BridgeState {
            relationship: f.relationship.clone(),
            variant: f.variant.clone(),
            destination: f.bridge.destination.posture.clone(),
            purpose,
            start: state.start.clone(),
            start_class: class,
            local_ticks: 0,
            duration_ticks,
            phases: f.bridge.phases.clone(),
            phases_raised: phases_now,
            request: request.to_string(),
            started_tick: tick,
            origin_posture: origin_posture.to_string(),
            origin_hold: origin_hold.to_string(),
            settle_s: f.settle_s,
            realised: f.bridge.destination.clone(),
            onward: f.onward.clone(),
        });
        self.bridge_cp = Some((tick, cp));
        self.switch.all();
    }

    /// The interruption policy of the running bridge's current phase for a request.
    fn bridge_policy(&self, priority: i32, reaction: bool) -> (InterruptPolicy, String, u64, bool) {
        let Some(b) = &self.state.bridge else { return (InterruptPolicy::Free {}, String::new(), self.state.tick, false) };
        let rel = self.graph.relationship(&b.relationship);
        let t = b.local_ticks as f32 * SIM_DT;
        let phase = b.phases.iter().filter(|p| p.skipped.is_none() && p.from_s <= t + 1e-6 && t < p.to_s).max_by(|a, c| a.from_s.total_cmp(&c.from_s)).cloned();
        let name = phase.as_ref().map_or(String::new(), |p| p.phase.clone());
        let Some(rel) = rel else { return (InterruptPolicy::Free {}, name, self.state.tick, false) };
        if priority < rel.interrupts.min_priority {
            return (InterruptPolicy::Protect {}, name, u64::MAX, false);
        }
        let policy = rel.interrupts.at.get(&name).cloned().unwrap_or_else(|| rel.interrupts.default.clone());
        let now = self.state.tick;
        match &policy {
            InterruptPolicy::Finish {} if reaction => (InterruptPolicy::Free {}, name, now, false),
            InterruptPolicy::Finish {} | InterruptPolicy::Protect {} => {
                let bound = if matches!(policy, InterruptPolicy::Finish {}) { self.graph.defaults.max_finish_s } else { self.graph.defaults.max_protect_s };
                let end = phase.map_or(now, |p| b.started_tick + ticks_of(p.to_s));
                let cap = now + ticks_of(bound);
                (policy, name, end.min(cap), end > cap)
            }
            _ => (policy, name, now, false),
        }
    }

    fn decide_hold(&mut self, p: &Pending, node: &Node) -> Result<Decided> {
        let tick = self.state.tick;
        let id = p.request.id.clone();
        let priority = self.priority_of(p);
        let reaction = p.origin == RequestOrigin::Chain && p.request.id.ends_with("/then") && priority >= 10;
        // The destination: the hold's own posture when it holds there, else the first it holds.
        let intended = self.intended_posture().clone();
        let dest = if Self::holds_true(node, &intended) {
            intended.clone()
        } else {
            match self.graph.postures.iter().find(|q| Self::holds_true(node, q)) {
                Some(q) => q.clone(),
                None => return Ok(Decided::Refused(vec![StageReason::new("stage.unreachable", node.id.clone(), "the node holds no posture")])),
            }
        };
        // Already there or already going there.
        let going = self.state.bridge.as_ref().is_some_and(|b| matches!(&b.purpose, BridgePurpose::Hold { node: n } if *n == node.id));
        if (self.state.bridge.is_none() && self.state.hold.node == node.id) || going {
            self.events.push(StageEvent::Ended { request: Some(id.clone()), node: node.id.clone(), satisfied: true });
            self.end_request(Some(&id), &node.id, true);
            return Ok(Decided::Done);
        }
        // A running bridge decides by its table, the dwell window and the pending rules.
        let mut interrupted: Option<(String, String, f32, u32, bool)> = None;
        if let Some(b) = self.state.bridge.clone() {
            let dwell = ticks_of(self.graph.defaults.reversal_dwell_s);
            let reverses = dest.id == b.origin_posture || node.id == b.origin_hold;
            if reverses && tick < b.started_tick + dwell && !reaction {
                return Ok(Decided::Defer(b.started_tick + dwell));
            }
            let (policy, phase, leave, cut) = self.bridge_policy(priority, reaction);
            if leave == u64::MAX {
                return Ok(Decided::Defer(tick + 1));
            }
            if leave > tick {
                return Ok(Decided::Defer(leave));
            }
            let pname = match policy {
                InterruptPolicy::Free {} => "free",
                InterruptPolicy::Finish {} => "finish",
                InterruptPolicy::Protect {} => "protect",
                InterruptPolicy::Recover { .. } => "recover",
            };
            let frac = b.local_ticks as f32 / b.duration_ticks.max(1) as f32;
            interrupted = Some((b.request.clone(), format!("{pname}:{phase}"), frac, (tick - p.arrival_tick) as u32, cut));
        }
        // Actions that had the hold reorganised end with the hold change.
        let state = self.capture_state();
        // Continuous adoption: the body is already in the destination.
        if self.state.bridge.is_none() || interrupted.is_some() {
            let same = self.state.bridge.is_none() && dest.id == self.state.hold.realised.posture && self.state.accommodation.is_none();
            let realised = if same { Some(self.state.hold.realised.clone()) } else { self.continuous(&state, &dest) };
            if let Some(r) = realised {
                self.drop_accommodated_actions(&id);
                self.emit_interrupted(interrupted.take(), &id);
                let old = std::mem::replace(
                    &mut self.state.hold,
                    HoldState { node: node.id.clone(), realised: r, local_ticks: 0, entered_tick: tick, request: Some(id.clone()) },
                );
                self.state.bridge = None;
                self.bridge_cp = None;
                self.switch.all();
                self.mark_started(&id, &node.id, Some("continuous".into()));
                self.events.push(StageEvent::Arrived { posture: dest.id.clone(), node: node.id.clone() });
                if let Some(o) = self.outcome_mut(&id) {
                    o.arrived_tick = Some(tick);
                    o.outcome = "arrived".into();
                }
                if old.node != node.id {
                    self.events.push(StageEvent::Ended { request: old.request.clone(), node: old.node.clone(), satisfied: false });
                    self.end_request(old.request.as_deref(), &old.node, false);
                }
                return Ok(Decided::Done);
            }
        }
        match self.find_bridge(&state, &dest, Some(&node.id), p.request.prefer.as_deref(), reaction) {
            Ok(f) => {
                self.drop_accommodated_actions(&id);
                self.emit_interrupted(interrupted, &id);
                let via = Some(match &f.variant {
                    Some(v) => format!("{}/{v}", f.relationship),
                    None => f.relationship.clone(),
                });
                let origin_posture = self.state.hold.realised.posture.clone();
                let origin_hold = self.state.hold.node.clone();
                self.adopt_bridge(f, &state, BridgePurpose::Hold { node: node.id.clone() }, &id, &origin_posture, &origin_hold);
                if self.state.bridge.as_ref().is_some_and(|b| b.request == id) {
                    self.mark_started(&id, &node.id, via);
                }
                Ok(Decided::Done)
            }
            Err(reasons) => Ok(Decided::Refused(reasons)),
        }
    }

    fn emit_interrupted(&mut self, i: Option<(String, String, f32, u32, bool)>, by: &str) {
        let Some((request, policy_phase, fraction, latency, cut)) = i else { return };
        let (policy, phase) = policy_phase.split_once(':').map_or((policy_phase.clone(), String::new()), |(a, b)| (a.to_string(), b.to_string()));
        let tick = self.state.tick;
        if let Some(o) = self.outcome_mut(&request) {
            o.outcome = "interrupted".into();
            o.ended_tick = Some(tick);
        }
        self.events.push(StageEvent::Interrupted { request, by: by.to_string(), policy, at_phase: phase, fraction, latency_ticks: latency, cut });
    }

    /// A hold change ends every action that had the hold reorganised (its accommodation is part
    /// of the captured state the new bridge starts from).
    fn drop_accommodated_actions(&mut self, by: &str) {
        let accommodated: Vec<String> = self.state.accommodation.iter().map(|a| a.action.clone()).collect();
        let bridging: Vec<String> = match &self.state.bridge {
            Some(b) => match &b.purpose {
                BridgePurpose::Accommodate { action } | BridgePurpose::Return { action } => vec![action.clone()],
                _ => vec![],
            },
            None => vec![],
        };
        self.state.accommodation = None;
        for name in accommodated.iter().chain(bridging.iter()) {
            if let Some(i) = self.state.actions.iter().position(|a| &a.node == name) {
                let a = self.state.actions.remove(i);
                self.switch_node_channels(&a.node);
                self.events.push(StageEvent::Interrupted {
                    request: a.request.clone(),
                    by: by.to_string(),
                    policy: "free".into(),
                    at_phase: a.beat.clone().unwrap_or_default(),
                    fraction: 0.0,
                    latency_ticks: 0,
                    cut: false,
                });
                let tick = self.state.tick;
                if let Some(o) = self.outcome_mut(&a.request) {
                    o.outcome = "interrupted".into();
                    o.ended_tick = Some(tick);
                }
            }
        }
    }

    fn decide_layer(&mut self, p: &Pending, node: &Node, queue: &mut VecDeque<Pending>) -> Result<Decided> {
        let id = p.request.id.clone();
        let priority = self.priority_of(p);
        let running = self.state.activities.iter().any(|a| a.node == node.id) || self.state.actions.iter().any(|a| a.node == node.id);
        if running {
            self.events.push(StageEvent::Ended { request: Some(id.clone()), node: node.id.clone(), satisfied: true });
            self.end_request(Some(&id), &node.id, true);
            return Ok(Decided::Done);
        }
        if node.kind == NodeKind::Activity && self.state.activities.len() >= self.config.max_activities {
            return Ok(Decided::Refused(vec![StageReason::new("stage.too_many_activities", node.id.clone(), "the activity bound is reached")]));
        }
        if node.kind != NodeKind::Activity && self.state.actions.len() >= self.config.max_actions {
            return Ok(Decided::Refused(vec![StageReason::new("stage.too_many_actions", node.id.clone(), "the action bound is reached")]));
        }
        let intended = self.intended_posture().clone();
        if node.kind != NodeKind::Activity && !Self::entry_holds(node, &intended) {
            return Ok(Decided::Refused(vec![StageReason::new(
                "stage.entry",
                node.id.clone(),
                format!("no entry of `{}` holds in posture `{}`; reaching one through a relationship is not in this implementation", node.id, intended.id),
            )]));
        }
        if p.origin == RequestOrigin::Scheduler && !Self::holds_true(node, &intended) {
            return Ok(Decided::Refused(vec![StageReason::new("stage.holds", node.id.clone(), format!("does not hold in `{}`", intended.id))]));
        }
        let verdict = self.verdict(node);
        let mut accommodate = None;
        match &verdict {
            Compatibility::Compatible {} | Compatibility::Yielding { .. } => {}
            Compatibility::Accommodation { need } => {
                if node.kind == NodeKind::Activity || p.origin == RequestOrigin::Scheduler {
                    return Ok(Decided::Refused(vec![StageReason::new(
                        "stage.conflict",
                        node.id.clone(),
                        "needs the hold to reorganise, which an activity or a scheduled start may not ask",
                    )]));
                }
                if self.state.bridge.is_some() {
                    return Ok(Decided::Defer(self.state.tick + 1));
                }
                accommodate = Some(need.clone());
            }
            Compatibility::Exclusive { conflicts } => {
                let mut stronger = Vec::new();
                let mut displace = Vec::new();
                for c in conflicts {
                    let theirs = self
                        .state
                        .actions
                        .iter()
                        .find(|a| a.node == c.with)
                        .map(|a| a.priority)
                        .or_else(|| self.graph.node(&c.with).map(|n| n.priority))
                        .unwrap_or(i32::MAX);
                    let governs = self.graph.node(&c.with).is_some_and(|n| n.kind.governs_body());
                    let wins = if p.request.mode == RequestMode::Replace { priority >= theirs } else { priority > theirs };
                    if governs || !wins {
                        stronger.push(format!("`{}` on `{}` ({})", c.with, c.resource, c.why));
                    } else if !displace.contains(&c.with) {
                        displace.push(c.with.clone());
                    }
                }
                if !stronger.is_empty() {
                    return Ok(Decided::Refused(vec![StageReason::new("stage.conflict", node.id.clone(), format!("conflicts with {}", stronger.join("; ")))]));
                }
                for d in displace {
                    if let Some(i) = self.state.actions.iter().position(|a| a.node == d) {
                        self.drop_action(i, &id, "free", true);
                    } else if let Some(i) = self.state.activities.iter().position(|a| a.node == d) {
                        let a = self.state.activities.remove(i);
                        self.switch_node_channels(&a.node);
                        self.events.push(StageEvent::Ended { request: a.request.clone(), node: a.node.clone(), satisfied: false });
                    }
                }
            }
        }
        let tick = self.state.tick;
        let order = self.state.start_order;
        self.state.start_order += 1;
        if p.origin == RequestOrigin::Scheduler {
            let occ = self.state.scheduler.nodes.get(&node.id).map_or(0, |e| e.occurrence.saturating_sub(1));
            self.events.push(StageEvent::Scheduled { node: node.id.clone(), occurrence: occ });
        }
        if node.kind == NodeKind::Activity {
            let mut causes = std::collections::BTreeSet::new();
            if !Self::holds_true(node, &intended) {
                causes.insert("posture".to_string());
            }
            if let Some(c) = &node.clock {
                self.state.clocks.entry(c.clone()).or_insert(0);
            }
            self.state.activities.push(ActivityState {
                node: node.id.clone(),
                clock_ticks: 0,
                weight: p.request.manner.get("amplitude").copied().unwrap_or(1.0).clamp(0.0, 1.0),
                occurrence: 0,
                request: Some(id.clone()),
                start_order: order,
                started_tick: tick,
                suspended_since: (!causes.is_empty()).then_some(tick),
                causes,
            });
            self.switch_node_channels(&node.id);
            self.mark_started(&id, &node.id, None);
            return Ok(Decided::Done);
        }
        // An action or a reaction.
        let mut action = ActionState {
            node: node.id.clone(),
            kind: node.kind,
            local_ticks: 0,
            request: id.clone(),
            start_order: order,
            priority,
            stage: ActionStage::Running,
            beat: None,
            then: p.request.then.clone(),
            requested_tick: p.arrival_tick,
        };
        if let Some(need) = accommodate {
            // The hold reorganises: a posture in which the needed supports are free.
            let freed: Vec<String> = need
                .iter()
                .flat_map(|n| {
                    let env = thrum_gen_graph::ResolveEnv::new(self.ctx.art).with_rests(self.graph.rest_ids());
                    n.support.resolve(&env, thrum_gen_graph::Want::Supports).ids
                })
                .collect();
            let current = self.state.hold.realised.posture.clone();
            let family = self.graph.posture(&current).map(|q| q.family.clone()).unwrap_or_default();
            let target = self.graph.postures.iter().find(|q| {
                q.stable
                    && q.id != current
                    && q.family == family
                    && self.ctx.resolved_posture(&q.id).is_some_and(|rp| {
                        freed.iter().all(|s| {
                            self.ctx
                                .art
                                .supports
                                .iter()
                                .position(|x| &x.effector == s)
                                .is_some_and(|i| rp.state.get(i).copied().flatten() == Some(SupportState::Free))
                        })
                    })
            });
            let Some(target) = target.cloned() else {
                return Ok(Decided::Refused(vec![StageReason::new(
                    "stage.no_accommodation",
                    node.id.clone(),
                    format!(
                        "support conflict: `{}` needs [{}] free and the hold needs them planted; no posture of family `{family}` frees them",
                        node.id,
                        freed.join(", ")
                    ),
                )]));
            };
            let state = self.capture_state();
            match self.find_bridge(&state, &target, None, None, false) {
                Ok(f) => {
                    let via = Some(f.relationship.clone());
                    let hold = self.state.hold.node.clone();
                    self.adopt_bridge(f, &state, BridgePurpose::Accommodate { action: node.id.clone() }, &id, &current, &hold);
                    action.stage = ActionStage::Accommodating;
                    self.state.actions.push(action);
                    self.mark_started(&id, &node.id, via);
                    return Ok(Decided::Done);
                }
                Err(mut reasons) => {
                    reasons.insert(
                        0,
                        StageReason::new(
                            "stage.accommodation_failed",
                            node.id.clone(),
                            format!(
                                "support conflict detected: `{}` needs [{}] free; the hold cannot reorganise into `{}`",
                                node.id,
                                freed.join(", "),
                                target.id
                            ),
                        ),
                    );
                    return Ok(Decided::Refused(reasons));
                }
            }
        }
        let inst = self.instance(&node.id)?;
        action.beat = inst.beats.first().map(|b| b.id.clone());
        if let Some(b) = &action.beat {
            self.events.push(StageEvent::Phase { node: node.id.clone(), phase: b.clone() });
        }
        let then = action.then.clone();
        let is_reaction = node.kind == NodeKind::Reaction;
        self.state.actions.push(action);
        self.switch_node_channels(&node.id);
        self.mark_started(&id, &node.id, None);
        // A reaction whose chain names a hold: the hold is decided in the same step (section 7.6).
        if is_reaction {
            if let Some(t) = then {
                let governs = self.node_of(&t.perform).ok().and_then(|n| self.graph.node(&n)).is_some_and(|n| n.kind.governs_body());
                if governs {
                    if let Some(a) = self.state.actions.last_mut() {
                        a.then = None;
                    }
                    let mut r = *t;
                    r.id = format!("{id}/then");
                    r.priority = Some(r.priority.unwrap_or(priority));
                    self.state.seq += 1;
                    let seq = self.state.seq;
                    self.state.outcomes.push(RequestOutcome {
                        request: r.id.clone(),
                        node: self.node_of(&r.perform).unwrap_or_default(),
                        origin: RequestOrigin::Chain,
                        arrival_tick: self.state.tick,
                        started_tick: None,
                        arrived_tick: None,
                        ended_tick: None,
                        outcome: "pending".into(),
                        via: None,
                        reasons: Vec::new(),
                    });
                    queue.push_front(Pending { request: r, seq, origin: RequestOrigin::Chain, accepted_tick: tick, not_before: tick, arrival_tick: tick });
                }
            }
        }
        let _ = Switch::None;
        Ok(Decided::Done)
    }

    /// Resolve the return of an accommodation: from the state now to the posture the hold stood
    /// in before (docs/stage.md section 6.1 step 4).
    pub(crate) fn start_return(&mut self, action: &str) {
        let Some(acc) = self.state.accommodation.clone() else { return };
        let Some(dest) = self.graph.posture(&acc.previous.posture).cloned() else { return };
        let state = self.capture_state();
        let request = self.state.actions.iter().find(|a| a.node == action).map(|a| a.request.clone()).unwrap_or_default();
        let current = self.state.hold.realised.posture.clone();
        let hold = self.state.hold.node.clone();
        match self.find_bridge(&state, &dest, None, None, false) {
            Ok(f) => {
                self.adopt_bridge(f, &state, BridgePurpose::Return { action: action.to_string() }, &request, &current, &hold);
                if let Some(a) = self.state.actions.iter_mut().find(|a| a.node == action) {
                    a.stage = ActionStage::Returning;
                }
            }
            Err(r) => {
                let tick = self.state.tick;
                if let Some(acc) = self.state.accommodation.as_mut() {
                    acc.next_try = tick + RETURN_RETRY_TICKS;
                }
                self.events.push(StageEvent::Degraded { request: Some(request), issues: r });
            }
        }
    }

    /// What the stage would do with a request now (docs/stage.md section 12, `explain`): the
    /// node, the intended posture, the compatibility verdict against the whole active set with
    /// the claims that decide it, whether its `holds` is true, and the outcome: compose, yield,
    /// accommodate (to which posture, through which relationship), a hold change (continuous or
    /// through which relationship, synthesized from the captured state), or the refusal with its
    /// reasons. It changes no state.
    pub fn explain(&mut self, r: &StageRequest) -> Result<serde_json::Value> {
        use serde_json::json;
        let node_id = self.node_of(&r.perform)?;
        let node = self.graph.node(&node_id).cloned().ok_or_else(|| thrum_gen_core::OntogenError::new("stage.unknown_node", node_id.clone()))?;
        let intended = self.intended_posture().clone();
        let active = self.active_timeline();
        let verdict = self.verdict(&node);
        let holds = Self::holds_true(&node, &intended);
        let entry = Self::entry_holds(&node, &intended);
        let deciding: Vec<serde_json::Value> = match &verdict {
            Compatibility::Compatible {} => vec![],
            Compatibility::Yielding { suspended } => suspended.iter().map(|s| json!({"yields": s.node, "resource": s.resource.to_string()})).collect(),
            Compatibility::Accommodation { need } => {
                need.iter().map(|n| json!({"hold": n.hold, "needs_free": n.support.to_string(), "beat": n.beat})).collect()
            }
            Compatibility::Exclusive { conflicts } => {
                conflicts.iter().map(|c| json!({"with": c.with, "resource": c.resource.to_string(), "why": c.why})).collect()
            }
        };
        let snapshot = self.state.clone();
        let cost = self.cost;
        let would = if node.kind.governs_body() {
            let state = self.capture_state();
            let dest = if Self::holds_true(&node, &intended) {
                Some(intended.clone())
            } else {
                self.graph.postures.iter().find(|q| Self::holds_true(&node, q)).cloned()
            };
            match dest {
                None => json!({"outcome": "unsupported", "why": "the node holds no posture"}),
                Some(dest) => {
                    if self.state.bridge.is_none() && self.state.hold.node == node.id {
                        json!({"outcome": "already_satisfied"})
                    } else if let Some(_r) = self.continuous(&state, &dest) {
                        json!({"outcome": "continuous", "destination": dest.id})
                    } else {
                        match self.find_bridge(&state, &dest, Some(&node.id), r.prefer.as_deref(), false) {
                            Ok(f) => {
                                json!({"outcome": "bridge", "relationship": f.relationship, "variant": f.variant, "destination": dest.id,
                                            "duration_s": f.bridge.duration_s, "start_class": self.start_class(&state),
                                            "phases": f.bridge.phases, "considered_before": f.considered})
                            }
                            Err(reasons) => json!({"outcome": "unsupported", "destination": dest.id, "reasons": reasons}),
                        }
                    }
                }
            }
        } else {
            match &verdict {
                Compatibility::Compatible {} => json!({"outcome": "compose"}),
                Compatibility::Yielding { suspended } => {
                    json!({"outcome": "compose", "suspends": suspended.iter().map(|s| s.node.clone()).collect::<Vec<_>>()})
                }
                Compatibility::Accommodation { .. } => {
                    json!({"outcome": "accommodate", "detail": "the hold reorganises into a posture that frees the support, the action runs, the hold returns"})
                }
                Compatibility::Exclusive { conflicts } => {
                    let pri = r.priority.unwrap_or(node.priority);
                    let theirs: Vec<(String, i32)> =
                        conflicts.iter().map(|c| (c.with.clone(), self.graph.node(&c.with).map_or(i32::MAX, |n| n.priority))).collect();
                    if theirs.iter().all(|(w, p)| pri > *p && !self.graph.node(w).is_some_and(|n| n.kind.governs_body())) {
                        json!({"outcome": "displace", "displaces": theirs.iter().map(|t| t.0.clone()).collect::<Vec<_>>()})
                    } else {
                        json!({"outcome": "unsupported", "code": "stage.conflict"})
                    }
                }
            }
        };
        self.state = snapshot;
        self.cost = cost;
        Ok(json!({
            "node": node.id, "kind": node.kind, "intended_posture": intended.id, "holds": holds, "entry_holds": entry,
            "verdict": verdict, "deciding_claims": deciding,
            "active_claims": active.claims.iter().map(|c| json!({"node": c.node, "resource": c.resource.to_string(), "mode": c.mode, "beat": c.beat})).collect::<Vec<_>>(),
            "would": would,
        }))
    }
}

/// Ticks between attempts to resolve a failed accommodation return.
pub(crate) const RETURN_RETRY_TICKS: u64 = 30;
