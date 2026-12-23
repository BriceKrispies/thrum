//! What the stage samples: node instances (a node's template, instantiated and compiled once),
//! the still performance of a realised posture, and synthesized bridges; the channels each one
//! writes and the channels each claim covers (docs/stage.md sections 4.5 and 4.7).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_graph::{Claim, ClaimMode, Node, ResolveEnv, Selector, Want};
use thrum_gen_motion::{instantiate, Performance, TemplateStore};
use thrum_gen_perform::{compile, sample_channels_into, ChannelId, ChannelMask, CompileOptions, CompiledPerformance, ControlFrame, Subject};
use thrum_gen_relate::{posture_performance, RealisedPosture, RelateContext};

/// Samples taken over a template to find the channels it writes.
const WRITE_SAMPLES: usize = 33;
/// A channel whose value departs from neutral by less than this is not written.
const WRITE_EPS: f32 = 1e-6;

/// One beat of an instance: id, start and end in seconds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BeatTime {
    pub id: String,
    pub start: f32,
    pub end: f32,
}

/// A claim with the channels it covers on this body.
#[derive(Clone, Debug)]
pub(crate) struct ClaimChannels {
    pub claim: Claim,
    /// Resource ids the selector resolves to (controls, supports, `posture`, `goal:*`).
    pub resources: BTreeSet<String>,
    /// Dense channel indices of those resources (a support's effector channels included).
    pub channels: Vec<usize>,
}

/// A node's template, instantiated with its defaults and the first entry's bind, compiled once.
pub(crate) struct NodeInstance {
    pub cp: Arc<CompiledPerformance>,
    pub written: Vec<usize>,
    pub beats: Vec<BeatTime>,
    pub looping: bool,
    pub duration: f32,
    pub claims: Vec<ClaimChannels>,
}

impl NodeInstance {
    /// The beat at local time `t` (the last one at the end).
    pub fn beat_at(&self, t: f32) -> Option<&BeatTime> {
        self.beats.iter().find(|b| t >= b.start - 1e-6 && t < b.end - 1e-6).or(self.beats.last())
    }

    /// Local time of the template at `ticks`, wrapped into the loop for a looping template.
    pub fn time_at(&self, ticks: u64) -> f32 {
        let t = ticks as f64 * f64::from(thrum_gen_perform::SIM_DT);
        if self.looping && self.duration > 1e-4 {
            let span = f64::from(self.duration);
            (t % span) as f32
        } else {
            (t as f32).min(self.duration)
        }
    }

    /// True when a claim is live at local time `t`: it names no beats, or the current beat is one of them.
    pub fn claim_live(&self, c: &ClaimChannels, t: f32) -> bool {
        c.claim.beats.is_empty() || self.beat_at(t).is_some_and(|b| c.claim.beats.contains(&b.id))
    }
}

/// The dense channel names of the body, from any compiled performance (they all share the table).
pub(crate) fn channel_names(cp: &CompiledPerformance) -> Vec<String> {
    (0..cp.channel_count()).map(|i| cp.channel_name(ChannelId(i as u32)).to_string()).collect()
}

/// The control a channel belongs to (`neck` of `neck:bend`).
pub(crate) fn control_of(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(c, _)| c)
}

/// Resolve a claim's resource on the body and the channels it covers.
pub(crate) fn claim_channels(ctx: &RelateContext, names: &[String], claim: &Claim) -> ClaimChannels {
    let env = ResolveEnv::new(ctx.art).with_rests(ctx.graph.rest_ids());
    let resources: BTreeSet<String> = claim.resource.resolve(&env, Want::Resources).ids.into_iter().collect();
    let channels = if matches!(claim.mode, ClaimMode::Shared | ClaimMode::SupportPlanted | ClaimMode::SupportResting) {
        Vec::new()
    } else {
        names.iter().enumerate().filter(|(_, n)| resources.contains(control_of(n))).map(|(i, _)| i).collect()
    };
    ClaimChannels { claim: claim.clone(), resources, channels }
}

/// Compile a performance against the subject.
pub(crate) fn compile_perf(subject: &Subject, perf: &Performance, what: &str) -> Result<Arc<CompiledPerformance>> {
    compile(perf, subject, &CompileOptions::default())
        .map(Arc::new)
        .map_err(|e| OntogenError::new("stage.compile", format!("`{what}` failed to compile: [{}] {}", e.code, e.message)).subject(what.to_string()))
}

/// The channels a compiled template moves away from neutral at any of its samples.
fn written_channels(cp: &CompiledPerformance, neutral: &[f32]) -> Vec<usize> {
    let mask = ChannelMask::all(cp);
    let mut frame = ControlFrame::default();
    let mut out: BTreeSet<usize> = BTreeSet::new();
    let d = cp.duration().max(1e-3);
    for k in 0..WRITE_SAMPLES {
        let t = d * k as f32 / (WRITE_SAMPLES - 1) as f32;
        sample_channels_into(&mut frame, cp, t, &mask);
        for (i, v) in frame.values.iter().enumerate() {
            if (v - neutral.get(i).copied().unwrap_or(0.0)).abs() > WRITE_EPS {
                out.insert(i);
            }
        }
    }
    out.into_iter().collect()
}

/// Instantiate and compile a node's template (docs/stage.md section 4.5): parameter defaults,
/// then the first entry's bind.
pub(crate) fn node_instance(
    ctx: &RelateContext,
    subject: &Subject,
    templates: &TemplateStore,
    node: &Node,
    names: &[String],
    neutral: &[f32],
) -> Result<NodeInstance> {
    let template = match &node.performance {
        thrum_gen_motion::PerformanceRef::Inline { template } => template.as_ref(),
        thrum_gen_motion::PerformanceRef::File { path, .. } => templates
            .get(path)
            .ok_or_else(|| OntogenError::new("stage.unbound", format!("node `{}`: template `{path}` is not loaded", node.id)).subject(node.id.clone()))?,
    };
    let mut values: BTreeMap<String, f32> = template.params.iter().map(|(k, d)| (k.clone(), d.default)).collect();
    if let Some(e) = node.contract.entry.first() {
        for (k, v) in &e.bind {
            values.insert(k.clone(), *v);
        }
    }
    let perf = instantiate(template, &values, &BTreeMap::new()).map_err(|e| {
        OntogenError::new("stage.unbound", format!("node `{}`: its template does not instantiate: {}", node.id, e.message)).subject(node.id.clone())
    })?;
    let cp = compile_perf(subject, &perf, &node.id)?;
    let written = written_channels(&cp, neutral);
    let beats = cp.beats().into_iter().map(|b| BeatTime { id: b.id, start: b.start, end: b.end }).collect();
    let claims = node.contract.claims.iter().map(|c| claim_channels(ctx, names, c)).collect();
    Ok(NodeInstance { looping: cp.looping(), duration: cp.duration(), cp, written, beats, claims })
}

/// The still performance of a realised posture, compiled.
pub(crate) fn posture_instance(ctx: &RelateContext, subject: &Subject, r: &RealisedPosture) -> Result<Arc<CompiledPerformance>> {
    let perf = posture_performance(ctx, r)?;
    compile_perf(subject, &perf, &format!("posture {}", r.posture))
}

/// The selector of a support by its effector id.
pub(crate) fn support_selector(effector: &str) -> Option<Selector> {
    Selector::parse(effector).ok()
}
