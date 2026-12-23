//! The analysis of a synthesised bridge shared by `relate.inspect`, `relate.compare`,
//! `relate.try` and `graph.coverage diagnose`: it samples the compiled bridge, measures every
//! switch with `thrum_gen_observe::continuity` and turns the measures and the synthesis report
//! into findings with stable ids.

use super::graph_support::Body;
use super::motion_support::Compiled;
use crate::session::Session;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_core::Result;
use thrum_gen_observe::continuity::{boundary, finding_id, ik_stability, judge, judge_ik, Boundary, Frame, RelationFinding};
use thrum_gen_perform::{observe, sample, snapshot_at, CompiledPerformance, ContactPhase, SIM_DT};
use thrum_gen_relate::{observe_channels, Bridge, RelateContext, RootFrame};

/// PROVISIONAL: a bridge ends settled when no landmark moves faster than this, `L/s`.
pub(super) const ARRIVAL_SETTLED_LEN_S: f32 = 0.35;
/// PROVISIONAL: the arrival is the destination when the mean landmark distance is within this, `L`.
pub(super) const ARRIVAL_DISTANCE_LEN: f32 = 0.04;

#[derive(Clone, Debug, Serialize)]
pub(super) struct ContactSpan {
    pub support: String,
    pub state: String,
    pub from_s: f32,
    pub to_s: f32,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct BoundaryRow {
    pub kind: String,
    pub switch_t: f32,
    pub measures: Boundary,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Analysis {
    pub duration_s: f32,
    pub frames: usize,
    pub boundaries: Vec<BoundaryRow>,
    pub findings: Vec<RelationFinding>,
    pub contacts: Vec<ContactSpan>,
    pub ik_worst_joint_step_deg: f32,
    pub ik_worst_at_s: f32,
    pub swivel_rate_dps: f32,
    /// Mean landmark distance of the last frame from the destination, `L`.
    pub arrival_distance_len: f32,
    pub arrival_speed_len_s: f32,
}

/// The frames of a compiled performance from 0 to its end at the simulation step.
pub(super) fn frames_of(c: &CompiledPerformance, from: f32, to: f32) -> Vec<Frame> {
    let n = ((to - from) / SIM_DT).round().max(1.0) as usize;
    (0..=n)
        .map(|k| {
            let t = (from + k as f32 * SIM_DT).min(to);
            let f = sample(c, t);
            let obs = observe(c, &f);
            Frame { t, channels: snapshot_at(c, t).channels, obs }
        })
        .collect()
}

fn letter(s: &thrum_gen_perform::SupportObserved) -> &'static str {
    match (s.state, s.resting) {
        (ContactPhase::Planted, false) => "planted",
        (ContactPhase::Planted, true) => "resting",
        (ContactPhase::Swing, _) => "swing",
        _ => "free",
    }
}

/// Contact states over time as spans per support.
pub(super) fn contact_spans(frames: &[Frame]) -> Vec<ContactSpan> {
    let mut out: Vec<ContactSpan> = Vec::new();
    let mut open: BTreeMap<String, usize> = BTreeMap::new();
    for f in frames {
        for s in &f.obs.supports {
            let st = letter(s).to_string();
            match open.get(&s.effector) {
                Some(&i) if out[i].state == st => out[i].to_s = f.t,
                _ => {
                    out.push(ContactSpan { support: s.effector.clone(), state: st, from_s: f.t, to_s: f.t });
                    open.insert(s.effector.clone(), out.len() - 1);
                }
            }
        }
    }
    out
}

/// Analyse a bridge that has been compiled. `pre` are frames of what ran before it (a splice),
/// whose last frame is the one before the bridge's first; without them `BridgeStart` is not measured.
#[allow(clippy::too_many_arguments)]
pub(super) fn analyse(ctx: &RelateContext, compiled: &Compiled, bridge: &Bridge, relationship: &str, start_class: &str, pre: Option<&[Frame]>) -> Analysis {
    let c = &*compiled.compiled;
    let dur = bridge.duration_s.min(c.duration());
    let frames = frames_of(c, 0.0, dur);
    let l = ctx.l;
    let root = RootFrame { origin: [0.0; 3], heading_deg: 0.0 };
    let dest_ch = thrum_gen_relate::expanded_channels(ctx, &bridge.destination.control);
    let dest_obs = observe_channels(ctx, &dest_ch, &bridge.destination.root, false);
    let neutral_obs = observe_channels(ctx, &BTreeMap::new(), &root, true);
    let mut boundaries = Vec::new();
    let mut findings: Vec<RelationFinding> = Vec::new();
    // Bridge start against what ran before.
    if let Some(pre) = pre.filter(|p| p.len() >= 2) {
        let mut joined: Vec<Frame> = pre.to_vec();
        let k = joined.len();
        let t0 = joined.last().map_or(0.0, |f| f.t);
        joined.extend(frames.iter().take(24).map(|f| Frame { t: t0 + SIM_DT + f.t, channels: f.channels.clone(), obs: f.obs.clone() }));
        if let Some(b) = boundary(&joined, k, &dest_obs, &neutral_obs, l, SIM_DT) {
            findings.extend(judge(&b, relationship, None, start_class, false, true));
            boundaries.push(BoundaryRow { kind: "bridge_start".into(), switch_t: b.t, measures: b });
        }
    }
    // Joins between phases.
    for (i, ph) in bridge.phases.iter().enumerate().filter(|(_, p)| p.skipped.is_none()) {
        let k = (ph.from_s / SIM_DT).round() as usize;
        if i == 0 || k < 2 || k + 2 >= frames.len() {
            continue;
        }
        let Some(b) = boundary(&frames, k, &dest_obs, &neutral_obs, l, SIM_DT) else { continue };
        findings.extend(judge(&b, relationship, Some(&ph.phase), start_class, false, false));
        boundaries.push(BoundaryRow { kind: format!("phase_join:{}", ph.phase), switch_t: b.t, measures: b });
    }
    let (ik_worst, ik_at, swivel) = ik_stability(&frames);
    findings.extend(judge_ik(&frames, relationship, start_class));
    // Arrival.
    let last = frames.last();
    let (mut arrival_distance, mut arrival_speed) = (0.0f32, 0.0f32);
    if let (Some(f), true) = (last, frames.len() >= 3) {
        let (n, mut s) = (f.obs.landmarks.len().max(1) as f32, 0.0f32);
        for (k, p) in &f.obs.landmarks {
            if let Some(q) = dest_obs.landmarks.get(k) {
                s += ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
            }
        }
        arrival_distance = s / n / l;
        let prev = &frames[frames.len() - 3];
        for (k, p) in &f.obs.landmarks {
            if let Some(q) = prev.obs.landmarks.get(k) {
                let d = ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt() / (2.0 * SIM_DT) / l;
                arrival_speed = arrival_speed.max(d);
            }
        }
        if arrival_speed > ARRIVAL_SETTLED_LEN_S {
            findings.push(RelationFinding {
                id: finding_id("relation.arrival_not_settled", relationship, None, "arrival", start_class),
                validator: "relation.arrival_not_settled".into(),
                severity: "warning".into(),
                summary: format!("a landmark still moves at {arrival_speed:.2} L/s when the bridge ends"),
                relationship: relationship.into(),
                phase: None,
                at_s: f.t,
                value: arrival_speed,
                limit: ARRIVAL_SETTLED_LEN_S,
                start_class: start_class.into(),
            });
        }
        if arrival_distance > ARRIVAL_DISTANCE_LEN {
            findings.push(RelationFinding {
                id: finding_id("relation.arrival_off_destination", relationship, None, "arrival", start_class),
                validator: "relation.arrival_off_destination".into(),
                severity: "warning".into(),
                summary: format!("the bridge ends {arrival_distance:.3} L (mean over landmarks) from `{}`", bridge.destination.posture),
                relationship: relationship.into(),
                phase: None,
                at_s: f.t,
                value: arrival_distance,
                limit: ARRIVAL_DISTANCE_LEN,
                start_class: start_class.into(),
            });
        }
    }
    // The synthesis report.
    for w in &bridge.report.warnings {
        findings.push(RelationFinding {
            id: finding_id("relation.synthesis_warning", relationship, None, w.split(':').next().unwrap_or(w), start_class),
            validator: "relation.synthesis_warning".into(),
            severity: "warning".into(),
            summary: w.clone(),
            relationship: relationship.into(),
            phase: None,
            at_s: 0.0,
            value: 0.0,
            limit: 0.0,
            start_class: start_class.into(),
        });
    }
    for ck in bridge.report.checks.iter().filter(|c| !c.passed) {
        findings.push(RelationFinding {
            id: finding_id("relation.check_failed", relationship, None, &ck.name, start_class),
            validator: "relation.check_failed".into(),
            severity: "error".into(),
            summary: format!("{}: {:.3} against {:.3}", ck.name, ck.value, ck.limit),
            relationship: relationship.into(),
            phase: None,
            at_s: 0.0,
            value: ck.value,
            limit: ck.limit,
            start_class: start_class.into(),
        });
    }
    findings.sort_by(|a, b| a.id.cmp(&b.id));
    findings.dedup_by(|a, b| a.id == b.id);
    Analysis {
        duration_s: dur,
        frames: frames.len(),
        boundaries,
        findings,
        contacts: contact_spans(&frames),
        ik_worst_joint_step_deg: ik_worst,
        ik_worst_at_s: ik_at,
        swivel_rate_dps: swivel,
        arrival_distance_len: arrival_distance,
        arrival_speed_len_s: arrival_speed,
    }
}

/// The findings as JSON, worst first, bounded.
pub(super) fn findings_value(f: &[RelationFinding], limit: usize) -> (Value, usize) {
    let mut v: Vec<&RelationFinding> = f.iter().collect();
    v.sort_by(|a, b| (a.severity != "error").cmp(&(b.severity != "error")).then(a.id.cmp(&b.id)));
    let cut = v.len().saturating_sub(limit);
    (json!(v.into_iter().take(limit).collect::<Vec<_>>()), cut)
}

/// Counts of findings by validator.
pub(super) fn counts_by_validator(f: &[RelationFinding]) -> Value {
    let mut m: BTreeMap<&str, u32> = BTreeMap::new();
    for x in f {
        *m.entry(x.validator.as_str()).or_default() += 1;
    }
    json!(m)
}

/// A synthesised bridge compiled and analysed from a state.
pub(super) fn compile_and_analyse(
    session: &mut Session,
    body: &Body,
    ctx: &RelateContext,
    bridge: &Bridge,
    relationship: &str,
    start_class: &str,
    pre: Option<&[Frame]>,
) -> Result<(Compiled, Analysis)> {
    let compiled = super::relate_state::compile_bridge(session, body, &bridge.performance)?;
    let a = analyse(ctx, &compiled, bridge, relationship, start_class, pre);
    Ok((compiled, a))
}
