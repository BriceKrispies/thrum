//! The stage: the runtime of a performance graph on one creature (docs/stage.md).
//!
//! The stage keeps the body in a hold (a realised posture with the hold node's template over it),
//! layers activities, actions and reactions on it by their claims, builds the bridges that
//! relationships call for from the body's own captured state (`thrum_gen_relate::synthesize`),
//! and redirects from any instant. Every step is a pure function of the state, the graph and its
//! templates, the body and the timed requests: integer tick clocks, ordered maps, no wall time.
//!
//! A step runs, in order: accept the due requests (priority, then arrival; supersession; the
//! pending queue with leave ticks and dwell windows), decide each against the whole active set
//! (`thrum_gen_graph::compatibility` on claim timelines; compose, yield, accommodation, or a hold
//! change resolved and synthesized synchronously), re-evaluate suspensions, sample every source
//! with a mask limited to its live claims and compose them in layer order, inertialize the
//! channels whose drivers changed (`thrum_gen_relate::inertialize`), solve once, measure and
//! classify with hysteresis, advance every clock by one tick (arrivals, beats, ends), and let
//! the idle scheduler propose. Events are emitted in the fixed order of section 4.12.

mod body;
mod decide;
mod schedule;
mod step;
mod types;

pub use types::*;

use body::{channel_names, posture_instance, NodeInstance};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_graph::{DestinationOverrides, NodeKind, PerformanceGraph, Posture};
use thrum_gen_motion::{Placement, Scene, TemplateStore};
use thrum_gen_perform::{ActiveGoal, CompiledPerformance, Frame, Observed, Subject, SIM_DT};
use thrum_gen_relate::{realise_attempt, Measured, PostureMatch, RelateContext};

use crate::core::{Followers, Place};

/// Which channels changed driver this step and need an inertial offset.
#[derive(Clone, Debug, Default)]
pub(crate) enum Switch {
    #[default]
    None,
    Some(BTreeSet<usize>),
    All,
}

impl Switch {
    pub(crate) fn add(&mut self, channels: impl IntoIterator<Item = usize>) {
        match self {
            Switch::All => {}
            Switch::None => *self = Switch::Some(channels.into_iter().collect()),
            Switch::Some(s) => s.extend(channels),
        }
    }
    pub(crate) fn all(&mut self) {
        *self = Switch::All;
    }
}

/// What the last step solved, for callers that record a run.
pub struct StepOutput<'s> {
    /// The composed channels with offsets that were solved, dense.
    pub values: &'s [f32],
    /// The goals of the base layer (plants, steps, rests) the solve used.
    pub goals: &'s [ActiveGoal],
    pub frame: &'s Frame,
    pub observed: &'s Observed,
    pub measured: &'s Measured,
    pub postures: &'s [PostureMatch],
    /// The base compiled performance (bridge or posture) the solve ran on.
    pub base: &'s CompiledPerformance,
}

/// The runtime of a performance graph on one creature.
pub struct Stage<'a> {
    ctx: RelateContext<'a>,
    subject: Subject<'a>,
    templates: &'a TemplateStore,
    graph: &'a PerformanceGraph,
    config: StageConfig,
    seed: u64,
    state: StageState,
    names: Vec<String>,
    neutral: Vec<f32>,
    nodes: BTreeMap<String, Arc<NodeInstance>>,
    unbound: BTreeMap<String, String>,
    posture_cps: BTreeMap<String, Arc<CompiledPerformance>>,
    bridge_cp: Option<(u64, Arc<CompiledPerformance>)>,
    followers: Followers,
    follower_cp: Option<Arc<CompiledPerformance>>,
    switch: Switch,
    events: Vec<StageEvent>,
    cost: StepCost,
    resolve_cache: thrum_gen_relate::ResolveCache,
    // Outputs of the last step.
    out_values: Vec<f32>,
    out_goals: Vec<ActiveGoal>,
    out_frame: Frame,
    out_observed: Option<Observed>,
    out_measured: Option<Measured>,
    out_postures: Vec<PostureMatch>,
    out_base: Option<Arc<CompiledPerformance>>,
    last_frame: Option<StageFrame>,
    all_events: Vec<TimedEvent>,
}

fn placement(root: &Place) -> Placement {
    Placement { position: [root.t[0], 0.0, root.t[1]], heading_deg: root.yaw.to_degrees() }
}

impl<'a> Stage<'a> {
    /// A stage on a body (`subject`), a graph and the templates its nodes name, in a scene.
    pub fn new(
        subject: Subject<'a>,
        graph: &'a PerformanceGraph,
        templates: &'a TemplateStore,
        scene: &'a Scene,
        init: StageInit,
        config: StageConfig,
    ) -> Result<Stage<'a>> {
        if config.synthesis != SynthesisMode::Allow {
            return Err(OntogenError::new(
                "stage.unsupported_mode",
                format!("synthesis mode `{:?}` is not in this implementation; only `allow` is", config.synthesis),
            ));
        }
        let ctx = RelateContext::new(subject.articulation, subject.rig, scene, graph);
        // The start: the posture and the hold node.
        let (posture, node): (&Posture, String) = match &init.start {
            Start::Posture { id } => {
                let p = graph
                    .posture(id)
                    .ok_or_else(|| OntogenError::new("stage.start_unavailable", format!("the graph has no posture `{id}`")).subject(id.clone()))?;
                let n = graph
                    .performances
                    .iter()
                    .filter(|n| n.kind == NodeKind::Hold && n.contract.holds.as_ref().is_some_and(|h| h.matches_named(&p.id, Some(&p.family))))
                    .map(|n| n.id.clone())
                    .min()
                    .ok_or_else(|| OntogenError::new("stage.start_unavailable", format!("no hold node holds posture `{id}`")).subject(id.clone()))?;
                (p, n)
            }
            Start::Node { id } => {
                let n =
                    graph.node(id).ok_or_else(|| OntogenError::new("stage.start_unavailable", format!("the graph has no node `{id}`")).subject(id.clone()))?;
                let p =
                    graph.postures.iter().find(|p| n.contract.holds.as_ref().is_some_and(|h| h.matches_named(&p.id, Some(&p.family)))).ok_or_else(|| {
                        OntogenError::new("stage.start_unavailable", format!("node `{id}` holds no posture of the graph")).subject(id.clone())
                    })?;
                (p, id.clone())
            }
        };
        let root = placement(&init.root);
        let attempt = realise_attempt(&ctx, posture, &DestinationOverrides::default(), &root);
        if !attempt.reasons.is_empty() {
            return Err(OntogenError::new(
                "stage.start_unavailable",
                format!(
                    "posture `{}` does not realise on this body: {}",
                    posture.id,
                    attempt.reasons.iter().take(3).map(|r| r.detail.clone()).collect::<Vec<_>>().join("; ")
                ),
            )
            .subject(posture.id.clone()));
        }
        let realised = attempt.realised;
        let pcp = posture_instance(&ctx, &subject, &realised)?;
        let names = channel_names(&pcp);
        let neutral: Vec<f32> = (0..names.len()).map(|i| pcp.channel_neutral(thrum_gen_perform::ChannelId(i as u32))).collect();
        let state = StageState {
            tick: 0,
            seq: 0,
            start_order: 1,
            root: init.root,
            hold: HoldState { node: node.clone(), realised, local_ticks: 0, entered_tick: 0, request: Some(format!("init.{node}")) },
            activities: Vec::new(),
            actions: Vec::new(),
            bridge: None,
            accommodation: None,
            clocks: BTreeMap::new(),
            offsets: BTreeMap::new(),
            pending: Vec::new(),
            inbox: Vec::new(),
            previous: Vec::new(),
            base_previous: Vec::new(),
            classify: Default::default(),
            scheduler: SchedulerState::default(),
            log: Vec::new(),
            outcomes: Vec::new(),
            bridges: Vec::new(),
            posture: None,
            effects: BTreeMap::new(),
            followers: Vec::new(),
            follower_weight: 0.0,
            contacts: Vec::new(),
        };
        let mut stage = Stage {
            ctx,
            subject,
            templates,
            graph,
            config,
            seed: init.seed,
            state,
            names,
            neutral,
            nodes: BTreeMap::new(),
            unbound: BTreeMap::new(),
            posture_cps: BTreeMap::new(),
            bridge_cp: None,
            followers: Followers::new(),
            follower_cp: None,
            switch: Switch::None,
            events: Vec::new(),
            cost: StepCost::default(),
            resolve_cache: thrum_gen_relate::ResolveCache::new(),
            out_values: Vec::new(),
            out_goals: Vec::new(),
            out_frame: Frame::default(),
            out_observed: None,
            out_measured: None,
            out_postures: Vec::new(),
            out_base: None,
            last_frame: None,
            all_events: Vec::new(),
        };
        let key = stage.posture_key(&stage.state.hold.realised.clone());
        stage.posture_cps.insert(key, pcp);
        // Bind every node once; nodes that do not bind are unavailable and reported.
        for n in &graph.performances {
            if let Err(e) = stage.instance(&n.id) {
                stage.unbound.insert(n.id.clone(), e.message.clone());
            }
        }
        // The hold's own request, and the ambient activities.
        stage.state.outcomes.push(RequestOutcome {
            request: format!("init.{node}"),
            node: node.clone(),
            origin: RequestOrigin::Init,
            arrival_tick: 0,
            started_tick: Some(0),
            arrived_tick: Some(0),
            ended_tick: None,
            outcome: "arrived".into(),
            via: None,
            reasons: Vec::new(),
        });
        let ambient: Vec<String> = match &init.activities {
            Some(v) => v.clone(),
            None => graph
                .performances
                .iter()
                .filter(|n| n.kind == NodeKind::Activity && n.schedule.is_none() && n.serves.is_empty())
                .map(|n| n.id.clone())
                .collect(),
        };
        for a in ambient {
            let r = StageRequest::node(format!("init.{a}"), a);
            stage.enqueue(r, RequestOrigin::Init)?;
        }
        stage.init_scheduler();
        Ok(stage)
    }

    /// The node instance of `id`, compiled on first use.
    pub(crate) fn instance(&mut self, id: &str) -> Result<Arc<NodeInstance>> {
        if let Some(i) = self.nodes.get(id) {
            return Ok(i.clone());
        }
        let node =
            self.graph.node(id).ok_or_else(|| OntogenError::new("stage.unknown_node", format!("the graph has no node `{id}`")).subject(id.to_string()))?;
        let inst = Arc::new(body::node_instance(&self.ctx, &self.subject, self.templates, node, &self.names, &self.neutral)?);
        self.cost.compiles += 1;
        self.nodes.insert(id.to_string(), inst.clone());
        Ok(inst)
    }

    /// A cheap identity of a realised posture: its id, control state and support places.
    pub(crate) fn posture_key(&self, r: &thrum_gen_relate::RealisedPosture) -> String {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut put = |b: &[u8]| {
            for x in b {
                h ^= u64::from(*x);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        put(r.posture.as_bytes());
        for (k, v) in &r.control {
            put(k.as_bytes());
            put(&v.to_bits().to_le_bytes());
        }
        for s in &r.supports {
            for p in s.position {
                put(&p.to_bits().to_le_bytes());
            }
        }
        format!("{}:{h:016x}", r.posture)
    }

    /// The compiled still performance of a realised posture.
    pub(crate) fn posture_cp(&mut self, r: &thrum_gen_relate::RealisedPosture) -> Result<Arc<CompiledPerformance>> {
        let key = self.posture_key(r);
        if let Some(cp) = self.posture_cps.get(&key) {
            return Ok(cp.clone());
        }
        let cp = posture_instance(&self.ctx, &self.subject, r)?;
        self.cost.compiles += 1;
        self.posture_cps.insert(key, cp.clone());
        Ok(cp)
    }

    /// Submit a request. It is validated and logged; it is decided in the next step.
    pub fn request(&mut self, r: StageRequest) -> Result<usize> {
        self.enqueue(r, RequestOrigin::Mind)
    }

    pub(crate) fn enqueue(&mut self, r: StageRequest, origin: RequestOrigin) -> Result<usize> {
        let node = self.node_of(&r.perform)?;
        if let Some(why) = self.unbound.get(&node) {
            return Err(OntogenError::new("stage.unbound", format!("node `{node}` does not bind on this body: {why}")).subject(node));
        }
        if r.id.is_empty() {
            return Err(OntogenError::new("stage.request_invalid", "a request needs an id"));
        }
        self.state.seq += 1;
        let seq = self.state.seq;
        let tick = self.state.tick;
        self.state.log.push(AcceptedRequest { tick, seq, request: r.clone() });
        if self.state.log.len() > self.config.request_log_len {
            self.state.log.remove(0);
        }
        if origin != RequestOrigin::Scheduler && !self.state.outcomes.iter().any(|o| o.request == r.id) {
            self.state.outcomes.push(RequestOutcome {
                request: r.id.clone(),
                node: node.clone(),
                origin,
                arrival_tick: tick,
                started_tick: None,
                arrived_tick: None,
                ended_tick: None,
                outcome: "pending".into(),
                via: None,
                reasons: Vec::new(),
            });
        }
        self.state.inbox.push(Pending { request: r, seq, origin, accepted_tick: tick, not_before: tick, arrival_tick: tick });
        Ok(self.state.inbox.len() + self.state.pending.len())
    }

    /// The node a request names (docs/stage.md section 3.1).
    pub(crate) fn node_of(&self, p: &PerformRef) -> Result<String> {
        let pick = |ids: Vec<&thrum_gen_graph::Node>| -> Option<String> {
            ids.into_iter().max_by(|a, b| a.priority.cmp(&b.priority).then(b.id.cmp(&a.id))).map(|n| n.id.clone())
        };
        match p {
            PerformRef::Node { id } => self
                .graph
                .node(id)
                .map(|n| n.id.clone())
                .ok_or_else(|| OntogenError::new("stage.unknown_node", format!("the graph has no node `{id}`")).subject(id.clone())),
            PerformRef::Family { id } => pick(self.graph.performances.iter().filter(|n| n.family == *id).collect())
                .ok_or_else(|| OntogenError::new("stage.unknown_node", format!("no node of family `{id}`")).subject(id.clone())),
            PerformRef::Intention { intention: kind } => pick(self.graph.performances.iter().filter(|n| n.serves.contains(kind)).collect())
                .ok_or_else(|| OntogenError::new("stage.unknown_node", format!("no node serves `{kind}` (no_node)")).subject(kind.clone())),
        }
    }

    /// Run whole steps for `dt` seconds of ticks (at most `max_catchup_steps`), returning the
    /// frame of the last step with the events of every step run.
    pub fn advance(&mut self, dt: f32) -> Result<StageFrame> {
        if !dt.is_finite() || dt < 0.0 {
            return Err(OntogenError::new("stage.negative_dt", format!("`{dt}` is not a non-negative time")));
        }
        let n = ((dt / SIM_DT).round() as u32).min(self.config.max_catchup_steps);
        let mut events = Vec::new();
        for _ in 0..n {
            let f = self.step()?;
            events.extend(f.events);
        }
        let mut f = self.last_frame.clone().unwrap_or_else(|| self.frame_view(Vec::new()));
        f.events = events;
        Ok(f)
    }

    /// The state.
    pub fn state(&self) -> &StageState {
        &self.state
    }

    pub fn config(&self) -> &StageConfig {
        &self.config
    }

    /// Every event raised since the stage was made, with its tick.
    pub fn events(&self) -> &[TimedEvent] {
        &self.all_events
    }

    /// Nodes that do not bind on this body, with why.
    pub fn unbound(&self) -> &BTreeMap<String, String> {
        &self.unbound
    }

    /// The dense channel names of the body.
    pub fn channel_names(&self) -> &[String] {
        &self.names
    }

    pub fn channel_neutral(&self) -> &[f32] {
        &self.neutral
    }

    pub fn relate(&self) -> &RelateContext<'a> {
        &self.ctx
    }

    /// What the last step solved.
    pub fn output(&self) -> Option<StepOutput<'_>> {
        Some(StepOutput {
            values: &self.out_values,
            goals: &self.out_goals,
            frame: &self.out_frame,
            observed: self.out_observed.as_ref()?,
            measured: self.out_measured.as_ref()?,
            postures: &self.out_postures,
            base: self.out_base.as_deref()?,
        })
    }

    /// The state as a snapshot (docs/stage.md section 2.5): the bridge is kept as its plan and
    /// start state and re-synthesized on restore.
    pub fn snapshot(&self) -> StageSnapshot {
        StageSnapshot {
            schema: SNAPSHOT_SCHEMA.into(),
            graph_hash: thrum_gen_core::content_hash(self.graph).map(|h| h.0).unwrap_or_default(),
            signature: self.ctx.art.signature.clone(),
            state: self.state.clone(),
        }
    }

    /// Replace the state with a snapshot's; compiled sources are rebuilt from it (the bridge by
    /// synthesis from its stored start state).
    pub fn restore(&mut self, s: &StageSnapshot) -> Result<()> {
        if s.schema != SNAPSHOT_SCHEMA {
            return Err(OntogenError::new("stage.snapshot", format!("schema `{}` is not `{SNAPSHOT_SCHEMA}`", s.schema)));
        }
        if s.signature != self.ctx.art.signature {
            return Err(OntogenError::new("stage.snapshot", "the snapshot belongs to another articulation"));
        }
        self.state = s.state.clone();
        self.bridge_cp = None;
        self.followers = Followers::new();
        self.followers.import(&self.state.followers);
        self.switch = Switch::None;
        if self.state.bridge.is_some() {
            self.rebuild_bridge()?;
        }
        Ok(())
    }

    /// Re-synthesize the running bridge from its stored start state.
    fn rebuild_bridge(&mut self) -> Result<()> {
        let Some(b) = self.state.bridge.clone() else { return Ok(()) };
        let rel = self
            .graph
            .relationship(&b.relationship)
            .ok_or_else(|| OntogenError::new("stage.snapshot", format!("relationship `{}` is gone", b.relationship)))?;
        let dest = self.graph.posture(&b.destination).ok_or_else(|| OntogenError::new("stage.snapshot", format!("posture `{}` is gone", b.destination)))?;
        let state = thrum_gen_relate::capture(&self.ctx, b.start.clone(), thrum_gen_relate::StateOrigin::Pose {});
        let bridge = thrum_gen_relate::synthesize(&self.ctx, &state, rel, b.variant.as_deref(), dest).map_err(|r| {
            OntogenError::new("stage.snapshot", format!("the bridge does not re-synthesize: {}", r.first().map_or(String::new(), |x| x.detail.clone())))
        })?;
        let ticks = (bridge.duration_s / SIM_DT).round().max(1.0) as u64;
        if ticks != b.duration_ticks {
            return Err(OntogenError::new("stage.snapshot", "the re-synthesized bridge differs from the stored one"));
        }
        let cp = body::compile_perf(&self.subject, &bridge.performance, &b.relationship)?;
        self.bridge_cp = Some((b.started_tick, cp));
        Ok(())
    }
}
