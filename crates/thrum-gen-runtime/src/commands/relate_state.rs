//! State references of the relate commands (docs/relationship-observatory.md section 1.4): a
//! string that names the physical state a command starts from.
//!
//! ```text
//! state ::= "posture:" id | "pose:" (json-object | path) | "performance:" path ["@" seconds]
//!         | "node:" id | "bridge:" relationship [":" variant] ">>" target "@" fraction
//! ```
//!
//! `snapshot:` and `run:` belong to the Stage and are refused here with the forms that exist.

use super::graph_support::{unknown, Body};
use super::motion_support::{compile_cached, parse_select, read_doc, select_doc};
use super::Params;
use crate::session::Session;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_graph::{DestinationOverrides, PerformanceGraph, StateOrigin as GraphOrigin};
use thrum_gen_motion::{Performance, Placement, StartStateDoc, SupportStartDoc, SupportStateDoc};
use thrum_gen_perform::{start_state_doc_at, SIM_DT};
use thrum_gen_relate::{
    capture, capture_realised, classify_plain, observe_channels, realise_attempt, synthesize, PhysicalState, RelateContext, RootFrame, StateOrigin,
};

/// A state read from a reference.
pub(super) struct StateRef {
    pub reference: String,
    pub kind: &'static str,
    pub state: PhysicalState,
    pub origin: GraphOrigin,
    /// The time in the source, when it has one.
    pub t_s: Option<f32>,
    /// `exact` when frames before the state exist, `extrapolated` otherwise.
    pub history: &'static str,
    pub warnings: Vec<String>,
}

fn invalid(text: &str, why: impl Into<String>) -> OntogenError {
    OntogenError::new("relate.state", format!("`{text}`: {}", why.into())).subject(text.to_string()).hint(
        "states: `posture:<id>`, `pose:<json or path>`, `performance:<file>@<seconds>`, `node:<id>`, `bridge:<relationship>[:<variant>]>><target>@<fraction>`",
    )
}

/// The posture a relationship's `from` selector names first (the canonical start of a `bridge:` reference).
pub(super) fn first_from_posture<'a>(graph: &'a PerformanceGraph, rel: &thrum_gen_graph::Relationship) -> Option<&'a thrum_gen_graph::Posture> {
    graph.postures.iter().find(|p| rel.from.matches_named(&p.id, Some(&p.family)))
}

/// The state of a body standing in a posture at the origin.
pub(super) fn posture_state(ctx: &RelateContext, graph: &PerformanceGraph, id: &str) -> Result<PhysicalState> {
    let posture = graph.posture(id).ok_or_else(|| unknown("posture", id, &graph.postures.iter().map(|p| p.id.clone()).collect::<Vec<_>>()))?;
    let root = Placement { position: [0.0; 3], heading_deg: 0.0 };
    let a = realise_attempt(ctx, posture, &DestinationOverrides::default(), &root);
    if !a.reasons.is_empty() {
        return Err(OntogenError::new(
            "relate.state",
            format!("posture `{id}` cannot be realised on this body: {}", a.reasons.iter().take(3).map(|r| r.detail.clone()).collect::<Vec<_>>().join("; ")),
        )
        .subject(id.to_string()));
    }
    Ok(capture_realised(ctx, &a.realised))
}

/// Compile a bridge's performance on the body.
pub(super) fn compile_bridge(session: &mut Session, body: &Body, perf: &Performance) -> Result<super::motion_support::Compiled> {
    let select = parse_select(None, perf)?;
    compile_cached(session, &body.prep, perf, &select)
}

pub(super) fn parse_state(session: &mut Session, body: &Body, ctx: &RelateContext, graph: &PerformanceGraph, text: &str, p: &Params) -> Result<StateRef> {
    let text = text.trim();
    let (kind, rest) = text.split_once(':').ok_or_else(|| invalid(text, "no `<kind>:` prefix"))?;
    let mut warnings = Vec::new();
    match kind {
        "posture" => {
            let state = posture_state(ctx, graph, rest)?;
            Ok(StateRef { reference: text.into(), kind: "posture", state, origin: GraphOrigin::Free, t_s: None, history: "extrapolated", warnings })
        }
        "node" => {
            let (id, _) = rest.split_once('@').unwrap_or((rest, ""));
            let node = graph.node(id).ok_or_else(|| unknown("node", id, &graph.performances.iter().map(|n| n.id.clone()).collect::<Vec<_>>()))?;
            let posture = node
                .contract
                .holds
                .as_ref()
                .and_then(|h| graph.postures.iter().find(|x| h.matches_named(&x.id, Some(&x.family))))
                .or_else(|| node.contract.entry.iter().find_map(|e| graph.postures.iter().find(|x| e.posture.matches_named(&x.id, Some(&x.family)))))
                .ok_or_else(|| invalid(text, format!("node `{id}` holds and enters no posture; use `posture:<id>`")))?;
            warnings.push(format!("`node:{id}` is read as its posture `{}` realised on the body (templates are not sampled)", posture.id));
            let state = posture_state(ctx, graph, &posture.id)?;
            Ok(StateRef { reference: text.into(), kind: "node", state, origin: GraphOrigin::Free, t_s: None, history: "extrapolated", warnings })
        }
        "pose" => {
            let v: Value = if rest.trim_start().starts_with('{') {
                serde_json::from_str(rest).map_err(|e| invalid(text, format!("not JSON: {e}")))?
            } else {
                let t = std::fs::read_to_string(rest).map_err(|e| invalid(text, format!("cannot read the file: {e}")))?;
                serde_json::from_str(&t).map_err(|e| invalid(text, format!("not JSON: {e}")))?
            };
            let channels: BTreeMap<String, f32> = serde_json::from_value(v.get("channels").cloned().unwrap_or(v.clone()))
                .map_err(|e| invalid(text, format!("a pose is an object of channel names to numbers: {e}")))?;
            let root = RootFrame { origin: [0.0; 3], heading_deg: 0.0 };
            let obs = observe_channels(ctx, &channels, &root, true);
            let expanded = thrum_gen_relate::expanded_channels(ctx, &channels);
            let supports = obs
                .supports
                .iter()
                .map(|s| {
                    let clr = s.contact[1] - ctx.scene.height(s.contact[0], s.contact[2]);
                    let on = clr <= thrum_gen_relate::SUPPORT_TOUCH_LEN * ctx.l;
                    SupportStartDoc {
                        support: s.effector.clone(),
                        state: if on {
                            SupportStateDoc::Planted { position: [s.contact[0], ctx.scene.height(s.contact[0], s.contact[2]), s.contact[2]] }
                        } else {
                            SupportStateDoc::Free { position: s.contact }
                        },
                    }
                })
                .collect();
            let start = StartStateDoc {
                channels: expanded,
                rates: BTreeMap::new(),
                root: Placement { position: [0.0; 3], heading_deg: 0.0 },
                root_velocity: [0.0; 3],
                yaw_rate_deg: 0.0,
                supports,
                gait: None,
                clocks: BTreeMap::new(),
            };
            warnings.push("a `pose:` has no history: rates are zero and the measures before the switch are extrapolated".into());
            Ok(StateRef {
                reference: "pose".into(),
                kind: "pose",
                state: capture(ctx, start, StateOrigin::Pose {}),
                origin: GraphOrigin::Free,
                t_s: None,
                history: "extrapolated",
                warnings,
            })
        }
        "performance" => {
            let (path, t) = match rest.rsplit_once('@') {
                Some((a, b)) if b.parse::<f32>().is_ok() => (a, b.parse::<f32>().unwrap_or(0.0)),
                _ => (rest, 0.0),
            };
            let sel = select_doc(read_doc(path)?, p)?;
            let select = parse_select(None, &sel.perf)?;
            let compiled = compile_cached(session, &body.prep, &sel.perf, &select)?;
            let dur = compiled.compiled.duration();
            if t < 0.0 || t > dur + 1e-4 {
                return Err(
                    OntogenError::new("relate.state_time", format!("`{text}`: {t} s is outside the performance (0 to {dur:.2} s)")).subject(text.to_string())
                );
            }
            let doc = start_state_doc_at(&compiled.compiled, t);
            Ok(StateRef {
                reference: text.into(),
                kind: "performance",
                state: capture(ctx, doc, StateOrigin::Pose {}),
                origin: GraphOrigin::Free,
                t_s: Some(t),
                history: "exact",
                warnings,
            })
        }
        "bridge" => {
            let (head, tail) =
                rest.split_once(">>").ok_or_else(|| invalid(text, "a `bridge:` reference needs `>>target` (a relationship can reach several destinations)"))?;
            let (target, frac) = tail.rsplit_once('@').ok_or_else(|| invalid(text, "a `bridge:` reference needs `@fraction`"))?;
            let frac: f32 = frac.trim_end_matches('%').parse().map_err(|_| invalid(text, format!("`{frac}` is not a fraction")))?;
            let frac = if frac > 1.0 { frac / 100.0 } else { frac };
            let (rid, variant) = head.split_once(':').map_or((head, None), |(a, b)| (a, Some(b)));
            let rel =
                graph.relationship(rid).ok_or_else(|| unknown("relationship", rid, &graph.relationships.iter().map(|r| r.id.clone()).collect::<Vec<_>>()))?;
            let target = target.strip_prefix("posture:").unwrap_or(target);
            let dest = graph.posture(target).ok_or_else(|| unknown("posture", target, &graph.postures.iter().map(|x| x.id.clone()).collect::<Vec<_>>()))?;
            let from_state = match p.str("bridge_from") {
                Some(f) => parse_state(session, body, ctx, graph, f, p)?.state,
                None => {
                    let fp = first_from_posture(graph, rel)
                        .ok_or_else(|| invalid(text, format!("`from` of `{rid}` names no posture to start from; give `bridge_from`")))?;
                    posture_state(ctx, graph, &fp.id)?
                }
            };
            let bridge = synthesize(ctx, &from_state, rel, variant, dest).map_err(|r| {
                OntogenError::new(
                    "relate.synthesis_failed",
                    format!("`{text}`: the bridge cannot be synthesised: {}", r.first().map_or(String::new(), |x| x.detail.clone())),
                )
                .subject(rid.to_string())
            })?;
            let compiled = compile_bridge(session, body, &bridge.performance)?;
            let t = (frac.clamp(0.0, 1.0) * bridge.duration_s / SIM_DT).round() * SIM_DT;
            let doc = start_state_doc_at(&compiled.compiled, t);
            let phase = bridge.phases.iter().find(|ph| ph.skipped.is_none() && ph.from_s <= t && t < ph.to_s).map(|ph| ph.phase.clone());
            let origin = match phase {
                Some(ph) => GraphOrigin::Phase { relationship: rid.to_string(), phase: ph },
                None => GraphOrigin::Bridge { relationship: rid.to_string() },
            };
            Ok(StateRef {
                reference: text.into(),
                kind: "bridge",
                state: capture(ctx, doc, StateOrigin::Pose {}),
                origin,
                t_s: Some(t),
                history: "exact",
                warnings,
            })
        }
        "snapshot" | "run" => Err(invalid(text, "`snapshot:` and `run:` are states of the Stage and are read by `stage.*`")),
        other => Err(invalid(text, format!("`{other}:` is not a state kind"))),
    }
}

/// The state, as the header of a result shows it.
pub(super) fn state_json(ctx: &RelateContext, s: &StateRef) -> Value {
    let matches = classify_plain(ctx, &s.state.measured);
    json!({
        "ref": s.reference, "kind": s.kind, "t_s": s.t_s, "history": s.history,
        "origin": s.origin_json(),
        "measured": super::graph_cmds::measured_summary(&s.state.measured),
        "matches": matches.iter().take(3).map(|m| json!({ "posture": m.posture, "inside": m.inside, "distance": m.distance, "misses": m.misses })).collect::<Vec<_>>(),
        "warnings": s.warnings, "start_state_class": start_class_of(&s.state, &matches.first().map_or("none".to_string(), |m| m.posture.clone()), &s.origin),
    })
}

impl StateRef {
    fn origin_json(&self) -> Value {
        serde_json::to_value(&self.origin).unwrap_or(Value::Null)
    }
}

/// `<best posture>:<P/R/F per support>:<origin>` (docs/relationship-observatory.md section 1.3).
pub(super) fn start_class_of(state: &PhysicalState, posture: &str, origin: &GraphOrigin) -> String {
    use thrum_gen_graph::SupportState;
    let letters: String = state
        .measured
        .supports
        .iter()
        .map(|s| match s.state {
            SupportState::Planted => 'P',
            SupportState::Resting => 'R',
            SupportState::Free => 'F',
        })
        .collect();
    let o = match origin {
        GraphOrigin::Free => "free".to_string(),
        GraphOrigin::Bridge { relationship } => format!("bridge.{relationship}"),
        GraphOrigin::Phase { relationship, phase } => format!("phase.{relationship}.{phase}"),
    };
    format!("{posture}:{letters}:{o}")
}
