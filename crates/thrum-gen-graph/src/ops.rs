//! Revision operations on a graph (docs/performance-graph.md section 8).
//!
//! [`GraphOp`] is the closed set of typed edits; there is no free-form path-and-value op, which
//! would bypass typed validation. Every op except `ImportRepertoire` and `Rollback` is primitive
//! and is applied by [`apply_primitive`]. `ImportRepertoire` is turned into the `AddNode` ops it
//! creates by [`expand`]; a rollback is applied by the log. Where an edit needs a path (a phase
//! of a relationship) the op carries `relationship` and `phase` and the pair is the path
//! `<relationship>/<phase>`.

use crate::model::{CompatRule, Defaults, PerformanceGraph, StyleSheet};
use crate::node::{BaseMode, BeatSync, Claim, Effect, Entry, Exit, InterruptPolicy, InterruptTable, Node, NodeKind, Resume, Schedule};
use crate::posture::{BodyBand, MotionBand, Posture, PostureClass, ReachBand, Rest, SupportBand, SupportPlace};
use crate::relationship::{
    AuthoredGate, BeatPhase, BridgePatch, Constraints, DestinationOverrides, Mechanism, PhaseOp, PhaseSpec, RelTiming, Relationship, Trigger, Variant,
};
use crate::selector::Selector;
use crate::util::double_option;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::revlog::RevisionOp;
use thrum_gen_core::{ContentHash, OntogenError, Result, RevisionId};
use thrum_gen_motion::{content_hash, nearest_ids, Bind, Binding, PerformanceRef, Posture as MotionPosture, Repertoire, Requirement, Slot};

/// A repertoire document by path and content hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepertoireRef {
    pub path: String,
    pub hash: String,
}

/// Supplies the repertoire an `ImportRepertoire` op names (the graph crate reads no files).
pub trait RepertoireSource {
    fn load(&self, r: &RepertoireRef) -> Result<Repertoire>;
}

fn is_none<T>(v: &Option<T>) -> bool {
    v.is_none()
}

fn no_values(v: &BTreeMap<String, f32>) -> bool {
    v.is_empty()
}

fn no_names(v: &[String]) -> bool {
    v.is_empty()
}

/// One edit of a graph. Tagged by `op`.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphOp {
    // ----- Postures -----
    AddPosture {
        posture: Posture,
    },
    RemovePosture {
        id: String,
    },
    SetPosture {
        id: String,
        #[serde(default, skip_serializing_if = "is_none")]
        family: Option<String>,
        #[serde(default, skip_serializing_if = "is_none")]
        class: Option<PostureClass>,
        #[serde(default, skip_serializing_if = "is_none")]
        stable: Option<bool>,
        #[serde(default, skip_serializing_if = "is_none")]
        notes: Option<String>,
    },
    /// Sets the given channels and removes the listed ones.
    SetPosturePose {
        id: String,
        #[serde(default, skip_serializing_if = "no_values")]
        values: BTreeMap<String, f32>,
        #[serde(default, skip_serializing_if = "no_names")]
        remove: Vec<String>,
    },
    SetBody {
        id: String,
        body: BodyBand,
    },
    SetMotion {
        id: String,
        motion: MotionBand,
    },
    SetSupportBands {
        id: String,
        bands: Vec<SupportBand>,
    },
    AddRest {
        posture: String,
        rest: Rest,
    },
    SetRest {
        posture: String,
        rest: Rest,
    },
    RemoveRest {
        posture: String,
        rest: String,
    },
    SetReachBands {
        id: String,
        bands: Vec<ReachBand>,
    },
    SetPlacement {
        id: String,
        places: Vec<SupportPlace>,
    },

    // ----- Performances -----
    AddNode {
        node: Node,
    },
    RemoveNode {
        id: String,
    },
    /// Sets each field that is given; `schedule` and `clock` take `null` to clear.
    SetNode {
        id: String,
        #[serde(default, skip_serializing_if = "is_none")]
        family: Option<String>,
        #[serde(default, skip_serializing_if = "is_none")]
        kind: Option<NodeKind>,
        #[serde(default, skip_serializing_if = "is_none")]
        priority: Option<i32>,
        #[serde(default, skip_serializing_if = "is_none")]
        serves: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "is_none")]
        styles: Option<Vec<String>>,
        #[serde(default, deserialize_with = "double_option", skip_serializing_if = "is_none")]
        schedule: Option<Option<Schedule>>,
        #[serde(default, deserialize_with = "double_option", skip_serializing_if = "is_none")]
        clock: Option<Option<String>>,
        #[serde(default, skip_serializing_if = "is_none")]
        posture_gain: Option<BTreeMap<String, f32>>,
        #[serde(default, skip_serializing_if = "is_none")]
        notes: Option<String>,
    },
    SetNodePerformance {
        id: String,
        performance: PerformanceRef,
    },
    SetBinds {
        id: String,
        binds: Vec<Bind>,
    },

    // ----- Contracts -----
    AddEntry {
        node: String,
        entry: Entry,
    },
    SetEntry {
        node: String,
        index: u32,
        entry: Entry,
    },
    RemoveEntry {
        node: String,
        index: u32,
    },
    SetEntryBind {
        node: String,
        index: u32,
        #[serde(default, skip_serializing_if = "no_values")]
        values: BTreeMap<String, f32>,
        #[serde(default, skip_serializing_if = "no_names")]
        remove: Vec<String>,
    },
    SetEntryStartBeat {
        node: String,
        index: u32,
        beat: Option<String>,
    },
    AddClaim {
        node: String,
        claim: Claim,
    },
    SetClaim {
        node: String,
        index: u32,
        claim: Claim,
    },
    RemoveClaim {
        node: String,
        index: u32,
    },
    AddExit {
        node: String,
        exit: Exit,
    },
    SetExit {
        node: String,
        index: u32,
        exit: Exit,
    },
    RemoveExit {
        node: String,
        index: u32,
    },
    SetHolds {
        node: String,
        holds: Option<Selector>,
    },
    SetBase {
        node: String,
        base: BaseMode,
    },
    SetInterrupts {
        node: String,
        table: InterruptTable,
    },
    SetBeatWindows {
        node: String,
        exit_beats: Vec<String>,
        join_beats: Vec<String>,
    },
    SetResume {
        node: String,
        resume: Resume,
    },
    AddEffect {
        node: String,
        effect: Effect,
    },
    RemoveEffect {
        node: String,
        index: u32,
    },
    AddSync {
        node: String,
        sync: BeatSync,
    },
    RemoveSync {
        node: String,
        index: u32,
    },

    // ----- Relationships -----
    AddRelationship {
        relationship: Relationship,
    },
    RemoveRelationship {
        id: String,
    },
    SetRelationship {
        id: String,
        #[serde(default, skip_serializing_if = "is_none")]
        from: Option<Selector>,
        #[serde(default, skip_serializing_if = "is_none")]
        to: Option<Selector>,
        #[serde(default, skip_serializing_if = "is_none")]
        when: Option<Vec<crate::condition::GraphCondition>>,
        #[serde(default, skip_serializing_if = "is_none")]
        priority: Option<i32>,
        #[serde(default, skip_serializing_if = "is_none")]
        requires: Option<Vec<Requirement>>,
        #[serde(default, skip_serializing_if = "is_none")]
        intent: Option<String>,
        #[serde(default, skip_serializing_if = "is_none")]
        notes: Option<String>,
    },
    SetMechanism {
        id: String,
        mechanism: Mechanism,
    },
    SetDestination {
        id: String,
        destination: DestinationOverrides,
    },
    /// Inserts after `after` (first when `None`).
    AddPhase {
        relationship: String,
        after: Option<String>,
        spec: PhaseSpec,
    },
    /// Replaces the phase with the id of `spec`.
    SetPhase {
        relationship: String,
        spec: PhaseSpec,
    },
    RemovePhase {
        relationship: String,
        phase: String,
    },
    /// Moves `phase` after `after` (first when `None`).
    MovePhase {
        relationship: String,
        phase: String,
        after: Option<String>,
    },
    SetTrigger {
        relationship: String,
        phase: String,
        start: Trigger,
    },
    SetConstraints {
        id: String,
        constraints: Constraints,
    },
    SetTiming {
        id: String,
        timing: RelTiming,
    },
    SetRelationshipInterrupts {
        id: String,
        table: InterruptTable,
    },
    AddVariant {
        relationship: String,
        name: String,
        variant: Variant,
    },
    SetVariantStyle {
        relationship: String,
        name: String,
        #[serde(default, skip_serializing_if = "no_values")]
        values: BTreeMap<String, f32>,
        #[serde(default, skip_serializing_if = "no_names")]
        remove: Vec<String>,
    },
    AddVariantOp {
        relationship: String,
        name: String,
        phase_op: PhaseOp,
    },
    RemoveVariantOp {
        relationship: String,
        name: String,
        index: u32,
    },
    RemoveVariant {
        relationship: String,
        name: String,
    },
    AddPatch {
        relationship: String,
        patch: BridgePatch,
    },
    /// Replaces the patch with the id of `patch`.
    SetPatch {
        relationship: String,
        patch: BridgePatch,
    },
    RemovePatch {
        relationship: String,
        id: String,
    },
    /// Makes the mechanism an authored clip; the mechanism it replaces becomes its fallback
    /// (an authored mechanism keeps its own).
    SetAuthored {
        relationship: String,
        performance: PerformanceRef,
        gate: AuthoredGate,
        phases: Vec<BeatPhase>,
    },
    /// Returns to the fallback of an authored mechanism.
    ClearAuthored {
        relationship: String,
    },

    // ----- Compatibility, style, graph -----
    AddCompatRule {
        rule: CompatRule,
    },
    RemoveCompatRule {
        index: u32,
    },
    SetStyleSheet {
        name: String,
        sheet: StyleSheet,
    },
    RemoveStyleSheet {
        name: String,
    },
    SetDefaultStyle {
        #[serde(default, skip_serializing_if = "no_values")]
        values: BTreeMap<String, f32>,
        #[serde(default, skip_serializing_if = "no_names")]
        remove: Vec<String>,
    },
    SetDefaults {
        defaults: Defaults,
    },
    SetBinding {
        binding: Binding,
    },
    /// Expanded to the `AddNode` ops it creates.
    ImportRepertoire {
        repertoire: RepertoireRef,
    },
    /// Alone in its revision.
    Rollback {
        to: RevisionId,
    },
}

impl RevisionOp for GraphOp {
    fn rollback_target(&self) -> Option<&RevisionId> {
        match self {
            GraphOp::Rollback { to } => Some(to),
            _ => None,
        }
    }
}

/// The `<relationship>/<phase>` path of a phase.
pub fn phase_path(relationship: &str, phase: &str) -> String {
    format!("{relationship}/{phase}")
}

/// Split a `<relationship>/<phase>` path.
pub fn split_phase_path(path: &str) -> Result<(&str, &str)> {
    match path.split_once('/') {
        Some((r, p)) if !r.is_empty() && !p.is_empty() && !p.contains('/') => Ok((r, p)),
        _ => Err(op_error(format!("`{path}` is not a phase path")).hint("a phase path is `<relationship>/<phase>`")),
    }
}

fn op_error(message: impl Into<String>) -> OntogenError {
    OntogenError::new("graph.op", message)
}

fn unknown(kind: &str, id: &str, ids: Vec<String>) -> OntogenError {
    let near = nearest_ids(&ids, id, 5);
    let e = op_error(format!("no {kind} `{id}`")).subject(id);
    if near.is_empty() {
        e.hint(format!("the graph has no {kind}s"))
    } else {
        e.hint(format!("nearest {kind}s: {}", near.join(", ")))
    }
}

fn exists(kind: &str, id: &str) -> OntogenError {
    op_error(format!("{kind} `{id}` already exists")).subject(id)
}

fn bad_index(what: &str, owner: &str, index: u32, len: usize) -> OntogenError {
    op_error(format!("{what} {index} of `{owner}` does not exist: there are {len}")).subject(owner)
}

fn posture_mut<'a>(g: &'a mut PerformanceGraph, id: &str) -> Result<&'a mut Posture> {
    let ids: Vec<String> = g.postures.iter().map(|p| p.id.clone()).collect();
    g.postures.iter_mut().find(|p| p.id == id).ok_or_else(|| unknown("posture", id, ids))
}

fn node_mut<'a>(g: &'a mut PerformanceGraph, id: &str) -> Result<&'a mut Node> {
    let ids: Vec<String> = g.performances.iter().map(|n| n.id.clone()).collect();
    g.performances.iter_mut().find(|n| n.id == id).ok_or_else(|| unknown("node", id, ids))
}

fn rel_mut<'a>(g: &'a mut PerformanceGraph, id: &str) -> Result<&'a mut Relationship> {
    let ids: Vec<String> = g.relationships.iter().map(|r| r.id.clone()).collect();
    g.relationships.iter_mut().find(|r| r.id == id).ok_or_else(|| unknown("relationship", id, ids))
}

fn phases_mut(r: &mut Relationship) -> Result<&mut Vec<PhaseSpec>> {
    let id = r.id.clone();
    match &mut r.mechanism {
        Mechanism::Choreography { phases } => Ok(phases),
        Mechanism::Authored { fallback: Some(f), .. } => match &mut **f {
            Mechanism::Choreography { phases } => Ok(phases),
            other => Err(op_error(format!("relationship `{id}` has no phases: its fallback is `{}`", other.kind())).subject(id)),
        },
        other => Err(op_error(format!("relationship `{id}` has no phases: its mechanism is `{}`", other.kind()))
            .subject(id)
            .hint("`set_mechanism` to a choreography first")),
    }
}

fn index_mut<'a, T>(v: &'a mut [T], what: &str, owner: &str, index: u32) -> Result<&'a mut T> {
    let len = v.len();
    v.get_mut(index as usize).ok_or_else(|| bad_index(what, owner, index, len))
}

fn remove_at<T>(v: &mut Vec<T>, what: &str, owner: &str, index: u32) -> Result<T> {
    if (index as usize) < v.len() {
        Ok(v.remove(index as usize))
    } else {
        Err(bad_index(what, owner, index, v.len()))
    }
}

fn merge(map: &mut BTreeMap<String, f32>, values: &BTreeMap<String, f32>, remove: &[String], what: &str, owner: &str) -> Result<()> {
    for k in remove {
        if map.remove(k).is_none() {
            return Err(op_error(format!("{what} `{k}` of `{owner}` does not exist and cannot be removed")).subject(owner).subject(k.as_str()));
        }
    }
    map.extend(values.iter().map(|(k, v)| (k.clone(), *v)));
    Ok(())
}

fn insert_after<T>(v: &mut Vec<T>, after: Option<&str>, item: T, id_of: impl Fn(&T) -> &str, what: &str, owner: &str) -> Result<()> {
    let at = match after {
        None => 0,
        Some(a) => v.iter().position(|x| id_of(x) == a).map(|i| i + 1).ok_or_else(|| {
            let ids: Vec<String> = v.iter().map(|x| id_of(x).to_string()).collect();
            unknown(what, a, ids).subject(owner)
        })?,
    };
    v.insert(at, item);
    Ok(())
}

/// Apply one primitive op. `ImportRepertoire` and `Rollback` are not primitive (`graph.op`).
pub fn apply_primitive(g: &mut PerformanceGraph, op: &GraphOp) -> Result<()> {
    match op {
        GraphOp::AddPosture { posture } => {
            if g.posture(&posture.id).is_some() {
                return Err(exists("posture", &posture.id));
            }
            g.postures.push(posture.clone());
        }
        GraphOp::RemovePosture { id } => {
            posture_mut(g, id)?;
            g.postures.retain(|p| p.id != *id);
        }
        GraphOp::SetPosture { id, family, class, stable, notes } => {
            let p = posture_mut(g, id)?;
            if let Some(v) = family {
                p.family = v.clone();
            }
            if let Some(v) = class {
                p.class = *v;
            }
            if let Some(v) = stable {
                p.stable = *v;
            }
            if let Some(v) = notes {
                p.notes = v.clone();
            }
        }
        GraphOp::SetPosturePose { id, values, remove } => {
            let p = posture_mut(g, id)?;
            merge(&mut p.pose, values, remove, "pose channel", id)?;
        }
        GraphOp::SetBody { id, body } => posture_mut(g, id)?.body = body.clone(),
        GraphOp::SetMotion { id, motion } => posture_mut(g, id)?.motion = motion.clone(),
        GraphOp::SetSupportBands { id, bands } => posture_mut(g, id)?.supports = bands.clone(),
        GraphOp::AddRest { posture, rest } => {
            let p = posture_mut(g, posture)?;
            if p.rests.iter().any(|r| r.id == rest.id) {
                return Err(exists("rest", &rest.id).subject(posture.as_str()));
            }
            p.rests.push(rest.clone());
        }
        GraphOp::SetRest { posture, rest } => {
            let p = posture_mut(g, posture)?;
            let ids: Vec<String> = p.rests.iter().map(|r| r.id.clone()).collect();
            let slot = p.rests.iter_mut().find(|r| r.id == rest.id).ok_or_else(|| unknown("rest", &rest.id, ids))?;
            *slot = rest.clone();
        }
        GraphOp::RemoveRest { posture, rest } => {
            let p = posture_mut(g, posture)?;
            let ids: Vec<String> = p.rests.iter().map(|r| r.id.clone()).collect();
            if !ids.contains(rest) {
                return Err(unknown("rest", rest, ids));
            }
            p.rests.retain(|r| r.id != *rest);
        }
        GraphOp::SetReachBands { id, bands } => posture_mut(g, id)?.reach = bands.clone(),
        GraphOp::SetPlacement { id, places } => posture_mut(g, id)?.placement = places.clone(),

        GraphOp::AddNode { node } => {
            if g.node(&node.id).is_some() {
                return Err(exists("node", &node.id));
            }
            g.performances.push(node.clone());
        }
        GraphOp::RemoveNode { id } => {
            node_mut(g, id)?;
            g.performances.retain(|n| n.id != *id);
        }
        GraphOp::SetNode { id, family, kind, priority, serves, styles, schedule, clock, posture_gain, notes } => {
            let n = node_mut(g, id)?;
            if let Some(v) = family {
                n.family = v.clone();
            }
            if let Some(v) = kind {
                n.kind = *v;
            }
            if let Some(v) = priority {
                n.priority = *v;
            }
            if let Some(v) = serves {
                n.serves = v.clone();
            }
            if let Some(v) = styles {
                n.styles = v.clone();
            }
            if let Some(v) = schedule {
                n.schedule = v.clone();
            }
            if let Some(v) = clock {
                n.clock = v.clone();
            }
            if let Some(v) = posture_gain {
                n.posture_gain = v.clone();
            }
            if let Some(v) = notes {
                n.notes = v.clone();
            }
        }
        GraphOp::SetNodePerformance { id, performance } => node_mut(g, id)?.performance = performance.clone(),
        GraphOp::SetBinds { id, binds } => node_mut(g, id)?.binds = binds.clone(),

        GraphOp::AddEntry { node, entry } => node_mut(g, node)?.contract.entry.push(entry.clone()),
        GraphOp::SetEntry { node, index, entry } => *index_mut(&mut node_mut(g, node)?.contract.entry, "entry", node, *index)? = entry.clone(),
        GraphOp::RemoveEntry { node, index } => {
            remove_at(&mut node_mut(g, node)?.contract.entry, "entry", node, *index)?;
        }
        GraphOp::SetEntryBind { node, index, values, remove } => {
            let e = index_mut(&mut node_mut(g, node)?.contract.entry, "entry", node, *index)?;
            merge(&mut e.bind, values, remove, "entry parameter", node)?;
        }
        GraphOp::SetEntryStartBeat { node, index, beat } => index_mut(&mut node_mut(g, node)?.contract.entry, "entry", node, *index)?.start_beat = beat.clone(),
        GraphOp::AddClaim { node, claim } => node_mut(g, node)?.contract.claims.push(claim.clone()),
        GraphOp::SetClaim { node, index, claim } => *index_mut(&mut node_mut(g, node)?.contract.claims, "claim", node, *index)? = claim.clone(),
        GraphOp::RemoveClaim { node, index } => {
            remove_at(&mut node_mut(g, node)?.contract.claims, "claim", node, *index)?;
        }
        GraphOp::AddExit { node, exit } => node_mut(g, node)?.contract.exit.push(exit.clone()),
        GraphOp::SetExit { node, index, exit } => *index_mut(&mut node_mut(g, node)?.contract.exit, "exit", node, *index)? = exit.clone(),
        GraphOp::RemoveExit { node, index } => {
            remove_at(&mut node_mut(g, node)?.contract.exit, "exit", node, *index)?;
        }
        GraphOp::SetHolds { node, holds } => node_mut(g, node)?.contract.holds = holds.clone(),
        GraphOp::SetBase { node, base } => node_mut(g, node)?.contract.base = *base,
        GraphOp::SetInterrupts { node, table } => node_mut(g, node)?.contract.interrupts = table.clone(),
        GraphOp::SetBeatWindows { node, exit_beats, join_beats } => {
            let c = &mut node_mut(g, node)?.contract;
            c.exit_beats = exit_beats.clone();
            c.join_beats = join_beats.clone();
        }
        GraphOp::SetResume { node, resume } => node_mut(g, node)?.contract.resume = resume.clone(),
        GraphOp::AddEffect { node, effect } => node_mut(g, node)?.contract.effects.push(effect.clone()),
        GraphOp::RemoveEffect { node, index } => {
            remove_at(&mut node_mut(g, node)?.contract.effects, "effect", node, *index)?;
        }
        GraphOp::AddSync { node, sync } => node_mut(g, node)?.contract.sync.push(sync.clone()),
        GraphOp::RemoveSync { node, index } => {
            remove_at(&mut node_mut(g, node)?.contract.sync, "sync", node, *index)?;
        }

        GraphOp::AddRelationship { relationship } => {
            if g.relationship(&relationship.id).is_some() {
                return Err(exists("relationship", &relationship.id));
            }
            g.relationships.push(relationship.clone());
        }
        GraphOp::RemoveRelationship { id } => {
            rel_mut(g, id)?;
            g.relationships.retain(|r| r.id != *id);
        }
        GraphOp::SetRelationship { id, from, to, when, priority, requires, intent, notes } => {
            let r = rel_mut(g, id)?;
            if let Some(v) = from {
                r.from = v.clone();
            }
            if let Some(v) = to {
                r.to = v.clone();
            }
            if let Some(v) = when {
                r.when = v.clone();
            }
            if let Some(v) = priority {
                r.priority = *v;
            }
            if let Some(v) = requires {
                r.requires = v.clone();
            }
            if let Some(v) = intent {
                r.intent = v.clone();
            }
            if let Some(v) = notes {
                r.notes = v.clone();
            }
        }
        GraphOp::SetMechanism { id, mechanism } => rel_mut(g, id)?.mechanism = mechanism.clone(),
        GraphOp::SetDestination { id, destination } => rel_mut(g, id)?.destination = destination.clone(),
        GraphOp::AddPhase { relationship, after, spec } => {
            let r = rel_mut(g, relationship)?;
            let phases = phases_mut(r)?;
            if phases.iter().any(|p| p.id == spec.id) {
                return Err(exists("phase", &phase_path(relationship, &spec.id)));
            }
            insert_after(phases, after.as_deref(), spec.clone(), |p| p.id.as_str(), "phase", relationship)?;
        }
        GraphOp::SetPhase { relationship, spec } => {
            let phases = phases_mut(rel_mut(g, relationship)?)?;
            let ids: Vec<String> = phases.iter().map(|p| p.id.clone()).collect();
            let slot = phases.iter_mut().find(|p| p.id == spec.id).ok_or_else(|| unknown("phase", &phase_path(relationship, &spec.id), ids))?;
            *slot = spec.clone();
        }
        GraphOp::RemovePhase { relationship, phase } => {
            let phases = phases_mut(rel_mut(g, relationship)?)?;
            let ids: Vec<String> = phases.iter().map(|p| p.id.clone()).collect();
            if !ids.contains(phase) {
                return Err(unknown("phase", &phase_path(relationship, phase), ids));
            }
            phases.retain(|p| p.id != *phase);
        }
        GraphOp::MovePhase { relationship, phase, after } => {
            let phases = phases_mut(rel_mut(g, relationship)?)?;
            let Some(i) = phases.iter().position(|p| p.id == *phase) else {
                let ids: Vec<String> = phases.iter().map(|p| p.id.clone()).collect();
                return Err(unknown("phase", &phase_path(relationship, phase), ids));
            };
            if after.as_deref() == Some(phase.as_str()) {
                return Err(op_error(format!("phase `{phase}` cannot move after itself")).subject(phase.as_str()));
            }
            let spec = phases.remove(i);
            if let Err(e) = insert_after(phases, after.as_deref(), spec.clone(), |p| p.id.as_str(), "phase", relationship) {
                phases.insert(i, spec);
                return Err(e);
            }
        }
        GraphOp::SetTrigger { relationship, phase, start } => {
            let phases = phases_mut(rel_mut(g, relationship)?)?;
            let ids: Vec<String> = phases.iter().map(|p| p.id.clone()).collect();
            phases.iter_mut().find(|p| p.id == *phase).ok_or_else(|| unknown("phase", &phase_path(relationship, phase), ids))?.start = start.clone();
        }
        GraphOp::SetConstraints { id, constraints } => rel_mut(g, id)?.constraints = constraints.clone(),
        GraphOp::SetTiming { id, timing } => rel_mut(g, id)?.timing = timing.clone(),
        GraphOp::SetRelationshipInterrupts { id, table } => rel_mut(g, id)?.interrupts = table.clone(),
        GraphOp::AddVariant { relationship, name, variant } => {
            let r = rel_mut(g, relationship)?;
            if r.variants.contains_key(name) {
                return Err(exists("variant", &format!("{relationship}/{name}")));
            }
            r.variants.insert(name.clone(), variant.clone());
        }
        GraphOp::SetVariantStyle { relationship, name, values, remove } => {
            let v = variant_mut(g, relationship, name)?;
            merge(&mut v.style, values, remove, "variant style key", name)?;
        }
        GraphOp::AddVariantOp { relationship, name, phase_op } => variant_mut(g, relationship, name)?.phases.push(phase_op.clone()),
        GraphOp::RemoveVariantOp { relationship, name, index } => {
            remove_at(&mut variant_mut(g, relationship, name)?.phases, "variant op", name, *index)?;
        }
        GraphOp::RemoveVariant { relationship, name } => {
            variant_mut(g, relationship, name)?;
            rel_mut(g, relationship)?.variants.remove(name);
        }
        GraphOp::AddPatch { relationship, patch } => {
            let r = rel_mut(g, relationship)?;
            if r.patches.iter().any(|p| p.id == patch.id) {
                return Err(exists("patch", &format!("{relationship}/{}", patch.id)));
            }
            r.patches.push(patch.clone());
        }
        GraphOp::SetPatch { relationship, patch } => {
            let r = rel_mut(g, relationship)?;
            let ids: Vec<String> = r.patches.iter().map(|p| p.id.clone()).collect();
            *r.patches.iter_mut().find(|p| p.id == patch.id).ok_or_else(|| unknown("patch", &patch.id, ids))? = patch.clone();
        }
        GraphOp::RemovePatch { relationship, id } => {
            let r = rel_mut(g, relationship)?;
            let ids: Vec<String> = r.patches.iter().map(|p| p.id.clone()).collect();
            if !ids.contains(id) {
                return Err(unknown("patch", id, ids));
            }
            r.patches.retain(|p| p.id != *id);
        }
        GraphOp::SetAuthored { relationship, performance, gate, phases } => {
            let r = rel_mut(g, relationship)?;
            let fallback = match std::mem::replace(&mut r.mechanism, Mechanism::Compose {}) {
                Mechanism::Authored { fallback, .. } => fallback,
                other => Some(Box::new(other)),
            };
            r.mechanism = Mechanism::Authored { performance: performance.clone(), gate: gate.clone(), phases: phases.clone(), fallback };
        }
        GraphOp::ClearAuthored { relationship } => {
            let r = rel_mut(g, relationship)?;
            match &mut r.mechanism {
                Mechanism::Authored { fallback: Some(f), .. } => {
                    let inner = std::mem::replace(&mut **f, Mechanism::Compose {});
                    r.mechanism = inner;
                }
                Mechanism::Authored { .. } => {
                    return Err(op_error(format!("the authored mechanism of `{relationship}` has no fallback to return to"))
                        .subject(relationship.as_str())
                        .hint("`set_mechanism` to replace it"));
                }
                other => {
                    return Err(
                        op_error(format!("relationship `{relationship}` is not authored: its mechanism is `{}`", other.kind())).subject(relationship.as_str())
                    )
                }
            }
        }

        GraphOp::AddCompatRule { rule } => g.compatibility.push(rule.clone()),
        GraphOp::RemoveCompatRule { index } => {
            remove_at(&mut g.compatibility, "compatibility rule", "the graph", *index)?;
        }
        GraphOp::SetStyleSheet { name, sheet } => {
            g.styles.insert(name.clone(), sheet.clone());
        }
        GraphOp::RemoveStyleSheet { name } => {
            if g.styles.remove(name).is_none() {
                return Err(unknown("style sheet", name, g.styles.keys().cloned().collect()));
            }
        }
        GraphOp::SetDefaultStyle { values, remove } => merge(&mut g.defaults.style, values, remove, "default style key", "defaults")?,
        GraphOp::SetDefaults { defaults } => g.defaults = defaults.clone(),
        GraphOp::SetBinding { binding } => g.binding = binding.clone(),
        GraphOp::ImportRepertoire { .. } => {
            return Err(op_error("`import_repertoire` is not primitive: it is expanded to the ops it creates before it is applied"));
        }
        GraphOp::Rollback { .. } => return Err(op_error("a rollback is applied by the revision log, not to a graph")),
    }
    Ok(())
}

fn variant_mut<'a>(g: &'a mut PerformanceGraph, relationship: &str, name: &str) -> Result<&'a mut Variant> {
    let r = rel_mut(g, relationship)?;
    let names: Vec<String> = r.variants.keys().cloned().collect();
    r.variants.get_mut(name).ok_or_else(|| unknown("variant", name, names).subject(relationship))
}

/// The ops `op` is stored as: itself, or for `ImportRepertoire` the `AddNode` ops it creates.
///
/// A repertoire capability becomes a node: a `body` capability an `action`, `attention` and
/// `expression` capabilities `activity` nodes, a `reflex` capability a `reaction`. Its
/// precondition postures become entries on the graph families `upright`, `seated` and
/// `recumbent`; its effect posture becomes the exit posture (`entry` when it has none); its
/// interrupt rule becomes the interrupt table (`never` or `protect` is `protect`; `from_beat`
/// is `protect` with that beat `free`). No postures are created. The repertoire is read through
/// `source`; its hash must equal the reference's.
pub fn expand(g: &PerformanceGraph, op: &GraphOp, source: Option<&dyn RepertoireSource>) -> Result<Vec<GraphOp>> {
    let GraphOp::ImportRepertoire { repertoire } = op else {
        return Ok(vec![op.clone()]);
    };
    let src =
        source.ok_or_else(|| OntogenError::new("graph.needs_repertoire", "`import_repertoire` needs a repertoire source").subject(repertoire.path.as_str()))?;
    let rep = src.load(repertoire)?;
    let actual: ContentHash = content_hash(&rep)?;
    if actual.as_str() != repertoire.hash {
        return Err(OntogenError::new(
            "graph.import_hash",
            format!("repertoire `{}` hashes to `{}`, not `{}`", repertoire.path, actual.as_str(), repertoire.hash),
        )
        .subject(repertoire.path.as_str())
        .hint("re-pin the reference to the current content hash"));
    }
    let mut ops = Vec::new();
    for cap in &rep.capabilities {
        if g.node(&cap.id).is_some() {
            return Err(exists("node", &cap.id).hint("the repertoire names a capability the graph already has as a node"));
        }
        ops.push(GraphOp::AddNode { node: capability_node(cap) });
    }
    Ok(ops)
}

fn family_of(p: MotionPosture) -> &'static str {
    match p {
        MotionPosture::Standing => "upright",
        MotionPosture::Sitting => "seated",
        MotionPosture::Lying => "recumbent",
    }
}

fn capability_node(cap: &thrum_gen_motion::Capability) -> Node {
    use crate::node::{Contract, ExitWhen};
    let (kind, family) = match cap.slot {
        Slot::Body => (NodeKind::Action, "body"),
        Slot::Attention => (NodeKind::Activity, "attention"),
        Slot::Expression => (NodeKind::Activity, "expression"),
        Slot::Reflex => (NodeKind::Reaction, "reflex"),
    };
    let entry = cap
        .pre
        .posture
        .iter()
        .flatten()
        .map(|p| Entry { posture: Selector::Family(family_of(*p).to_string()), when: Vec::new(), bind: BTreeMap::new(), start_beat: None })
        .collect();
    let exit = vec![Exit {
        posture: cap.effects.posture.map_or(Selector::Entry, |p| Selector::Family(family_of(p).to_string())),
        when: ExitWhen::End {},
        post: Vec::new(),
    }];
    let (default, at) = match &cap.interrupt.at {
        thrum_gen_motion::InterruptAt::Always {} if !cap.protect => (InterruptPolicy::Free {}, BTreeMap::new()),
        thrum_gen_motion::InterruptAt::FromBeat { beat } => (InterruptPolicy::Protect {}, BTreeMap::from([(beat.clone(), InterruptPolicy::Free {})])),
        _ => (InterruptPolicy::Protect {}, BTreeMap::new()),
    };
    Node {
        id: cap.id.clone(),
        family: family.to_string(),
        kind,
        performance: cap.performance.clone(),
        contract: Contract {
            entry,
            holds: None,
            base: BaseMode::Realised,
            claims: Vec::new(),
            exit,
            interrupts: InterruptTable { default, at, min_priority: 0 },
            exit_beats: Vec::new(),
            join_beats: Vec::new(),
            resume: Resume::None {},
            effects: Vec::new(),
            sync: Vec::new(),
        },
        serves: cap.serves.clone(),
        binds: cap.binds.clone(),
        priority: cap.priority,
        styles: Vec::new(),
        schedule: None,
        clock: None,
        posture_gain: BTreeMap::new(),
        notes: cap.notes.clone(),
    }
}
