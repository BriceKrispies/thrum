//! Revision operations (docs/motion-ir.md section 10.4).
//!
//! [`MotionOp`] is the closed set of edits. Primitive ops are applied by [`apply_primitive`];
//! verbs compute their edit from the current state (or from an evaluation) and are turned into
//! primitive ops by [`expand`]. A revision stores both, and replay applies only the primitives.
//!
//! Verbs that need evaluated values (`key_from_eval`, `bake_dynamic`, `realise_gesture`,
//! `realise_attitude`) take an [`Evaluator`]; without one they fail with
//! `motion.needs_evaluator`.

use crate::canonical::{canonical_value, from_value};
use crate::elements::{enrich, unknown};
use crate::ir::*;
use crate::scene::{Scene, Target, TargetKey};
use crate::select;
use crate::style::Style;
use crate::time::{cmp_order_keys, Anchor, Beat, Duration, Ease, EmotionKey, Span, TimeRef};
use crate::track::{Extrapolate, Interp, Key, Track};
use crate::util::{is_zero, op_error};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::revlog::RevisionOp;
use thrum_gen_core::{Diagnostic, OntogenError, Result, RevisionId};

/// One edit of a performance. Tagged by `op`.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MotionOp {
    // ----- Intent -----
    SetBrief {
        brief: String,
    },
    /// `None` removes the quality.
    SetQuality {
        quality: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<f32>,
    },
    /// Replaces the read target with the same id, or adds it.
    SetReadTarget {
        target: ReadTarget,
    },
    RemoveReadTarget {
        target: String,
    },
    SetShotCamera {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera: Option<ShotCamera>,
    },
    AddArc {
        arc: Arc,
    },
    RemoveArc {
        arc: String,
    },

    // ----- Time -----
    /// Sets each field that is given. Fields named in `clear` are reset: `label` and `purpose`
    /// to empty, `emotion` to none, `warp` to linear. A field may not be both given and cleared.
    SetBeat {
        beat: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Duration>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        purpose: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        emotion: Option<EmotionKey>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        warp: Option<Ease>,
        /// Fields to reset to their default (see the op's doc comment).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clear: Vec<String>,
    },
    /// `None` removes the override.
    SetBeatStyle {
        beat: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<f32>,
    },
    /// Sets each field that is given. Fields named in `clear` are reset: `fps` to none, `snap`
    /// and `looping` to false. A field may not be both given and cleared.
    SetTiming {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fps: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snap: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        looping: Option<bool>,
        /// Fields to reset to their default (see the op's doc comment).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clear: Vec<String>,
    },
    /// Inserts after the named beat, or first when `after` is `None`.
    InsertBeat {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
        beat: Beat,
    },
    RemoveBeat {
        beat: String,
    },
    /// Verb: splits a fixed beat at normalised `at` (`0 < at < 1`, before the warp).
    SplitBeat {
        beat: String,
        at: f32,
    },
    /// Verb: grows the fixed beat of `at` by `seconds`.
    InsertTime {
        at: TimeRef,
        seconds: f32,
    },
    /// Verb: retimes `[from, to]` to last `duration` seconds.
    RetimeRange {
        from: TimeRef,
        to: TimeRef,
        duration: f32,
    },

    // ----- Layers -----
    /// Inserts directly above `above`, or directly below `below`, or on top of the stack when
    /// neither is given. Naming both is refused.
    AddLayer {
        layer: Layer,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        above: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<String>,
    },
    RemoveLayer {
        layer: String,
    },
    /// Sets each field that is given. Fields named in `clear` are reset: `label` to empty,
    /// `mask` and `style_exempt` to empty, `weight` to the constant 1, `mute` to false. A field may
    /// not be both given and cleared.
    SetLayer {
        layer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<LayerMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<MotionLevel>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mask: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weight: Option<Track>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mute: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style_exempt: Option<Vec<String>>,
        /// Fields to reset to their default (see the op's doc comment).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clear: Vec<String>,
    },
    /// Moves directly above `above`, or directly below `below`, or to the top of the stack when
    /// neither is given. Naming both is refused.
    MoveLayer {
        layer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        above: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<String>,
    },

    // ----- Sources -----
    AddSource {
        layer: String,
        source: Source,
    },
    RemoveSource {
        source: String,
    },
    /// Sets the span (`None` = the whole performance) and each blend that is given. Fields named
    /// in `clear` are reset: `span` to none, `blend_in` and `blend_out` to 0. A field may not be
    /// both given and cleared.
    SetSourceSpan {
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blend_in: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blend_out: Option<f32>,
        /// Fields to reset to their default (see the op's doc comment).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clear: Vec<String>,
    },
    /// A cycle parameter, or (as a `value`) a gesture or legacy parameter.
    SetSourceParam {
        source: String,
        param: String,
        value: ParamValue,
    },
    SetCycleSuppress {
        source: String,
        suppress: Vec<Span>,
    },
    /// Verb (evaluator): replaces a gesture with its expansion.
    RealiseGesture {
        source: String,
    },

    // ----- Poses -----
    AddPose {
        source: String,
        key: PoseKey,
    },
    RemovePose {
        source: String,
        pose: String,
    },
    MovePose {
        source: String,
        pose: String,
        at: TimeRef,
    },
    /// Removes the channels in `remove`, then sets `values`.
    SetPoseValues {
        source: String,
        pose: String,
        values: BTreeMap<String, f32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
    },
    /// Verb: `about + factor * (v - about)` on the channels matching `channels` (all when
    /// empty), `about` the value in the `about` pose of the source (0 when absent).
    ScalePose {
        source: String,
        pose: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        channels: Vec<String>,
        factor: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        about: Option<String>,
    },
    /// Sets each field that is given. Naming `channel_interp` in `clear` empties it. A field
    /// may not be both given and cleared.
    SetPoseInterp {
        source: String,
        pose: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interp: Option<Interp>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel_interp: Option<BTreeMap<String, Interp>>,
        /// Fields to reset to their default (see the op's doc comment).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clear: Vec<String>,
    },
    /// Replaces the offsets.
    SetPoseOffsets {
        source: String,
        pose: String,
        offsets: BTreeMap<String, f32>,
    },
    SetPoseGoals {
        source: String,
        pose: String,
        goals: Vec<PoseGoal>,
    },
    SetPoseBase {
        source: String,
        pose: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    SetPoseReference {
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
    },
    /// Verb: blends a library pose into the key at `at` (or a new key there).
    ApplyPose {
        library: String,
        name: String,
        source: String,
        at: TimeRef,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mask: Vec<String>,
        weight: f32,
        values: BTreeMap<String, f32>,
    },

    // ----- Keys -----
    /// Replaces the key at the same `TimeRef`, or inserts it; creates the track when absent.
    SetKey {
        source: String,
        channel: String,
        key: Key,
    },
    /// Removes the key at `at`; a track left without keys is removed.
    RemoveKey {
        source: String,
        channel: String,
        at: TimeRef,
    },
    /// Verb: moves every key of the matching tracks by `seconds`.
    ShiftKeys {
        source: String,
        channels: Vec<String>,
        seconds: f32,
    },
    /// Verb: `about + factor * (v - about)` on every key of the matching tracks.
    ScaleKeys {
        source: String,
        channels: Vec<String>,
        factor: f32,
        #[serde(default, skip_serializing_if = "is_zero")]
        about: f32,
    },
    /// `None` removes the track.
    SetTrack {
        source: String,
        channel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<Track>,
    },
    /// Verb (evaluator): keys the evaluated values of `channels` at `at`.
    KeyFromEval {
        source: String,
        at: TimeRef,
        channels: Vec<String>,
    },

    // ----- Animator verbs -----
    AddAnticipation {
        source: String,
        before: String,
        depth: f32,
        lead: f32,
    },
    AddOvershoot {
        source: String,
        after: String,
        amount: f32,
        settle: f32,
    },
    AddHold {
        source: String,
        pose: String,
        seconds: f32,
        drift: f32,
        ease: Ease,
    },
    AddBreakdown {
        source: String,
        between: [String; 2],
        at: TimeRef,
        favour: f32,
        #[serde(default, skip_serializing_if = "is_zero")]
        lead: f32,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        push: BTreeMap<String, f32>,
    },
    /// Sets the offset of each pattern in `channels` to `seconds` on every key of the source.
    OffsetPart {
        source: String,
        channels: Vec<String>,
        seconds: f32,
    },
    /// Mirrors a pose: each channel's value moves to its mirrored partner (`left` and `right`
    /// swapped in the id), multiplied by `signs[channel]`, the articulation's mirror sign for
    /// that partner (1 when the map lacks the channel). Without `signs` every sign is 1 and the
    /// expansion warns `motion.mirror_unsigned`. Without `at` the pose is mirrored in place;
    /// with `at` a new key `new_id` (default `<pose>.mirror`) is added there.
    MirrorPose {
        source: String,
        pose: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<TimeRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signs: Option<BTreeMap<String, f32>>,
    },
    /// Copies pose `from`: onto the existing pose `to` of the same source, or, with `at` (and `to`
    /// left empty), as a new key `new_id` (default `<from>.copy`) at `at`.
    CopyPose {
        source: String,
        from: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<TimeRef>,
    },
    RealiseAttitude {
        source: String,
        pose: String,
    },

    // ----- Constraints -----
    AddConstraint {
        constraint: Constraint,
    },
    RemoveConstraint {
        constraint: String,
    },
    /// Replaces the constraint with the same id.
    SetConstraint {
        constraint: Constraint,
    },

    // ----- Dynamics -----
    AddDynamic {
        dynamic: Dynamic,
    },
    RemoveDynamic {
        dynamic: String,
    },
    /// Replaces the dynamic with the same id.
    SetDynamic {
        dynamic: Dynamic,
    },
    /// Verb (evaluator): bakes a follower into a key source on a new layer.
    BakeDynamic {
        dynamic: String,
        layer: String,
    },

    // ----- Style -----
    /// `None` removes the key.
    SetStyle {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<f32>,
    },
    /// Replaces the whole style, carried inline.
    ApplyStyle {
        style: Style,
    },

    // ----- Policies -----
    /// Replaces the policy with the same id, or adds it.
    SetLimitPolicy {
        policy: LimitPolicy,
    },
    RemoveLimitPolicy {
        policy: String,
    },
    AddException {
        exception: Exception,
    },
    RemoveException {
        exception: String,
    },

    // ----- Locomotion -----
    SetPath {
        source: String,
        path: Path,
    },
    SetSpeed {
        source: String,
        speed: SpeedProfile,
    },
    /// `None` removes the parameter.
    SetGaitParam {
        source: String,
        param: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<f32>,
    },
    SetFacing {
        source: String,
        facing: Facing,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_rate: Option<f32>,
    },
    /// Replaces the pin with the same support and index, or adds it.
    PinFootfall {
        source: String,
        support: String,
        index: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time: Option<TimeRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold_until: Option<TimeRef>,
    },
    UnpinFootfall {
        source: String,
        support: String,
        index: u32,
    },

    // ----- Steps and leaps -----
    AddStep {
        source: String,
        step: Step,
    },
    /// Replaces the step with the same id.
    SetStep {
        source: String,
        step: Step,
    },
    RemoveStep {
        source: String,
        step: String,
    },
    /// Sets each field that is given. Fields named in `clear` are reset: `push` and `land` to
    /// empty, `settle` to none. A field may not be both given and cleared.
    SetLeap {
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        takeoff: Option<TimeRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        landing: Option<Landing>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        apex: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hang: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        push: Option<BTreeMap<String, f32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        land: Option<BTreeMap<String, f32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tuck: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settle: Option<f32>,
        /// Fields to reset to their default (see the op's doc comment).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clear: Vec<String>,
    },

    // ----- Scene -----
    /// Replaces the scene, carried inline.
    SetScene {
        scene: Scene,
    },
    /// Replaces the target with the same id, or adds it.
    SetTarget {
        target: Target,
    },
    /// Replaces the key at the same `TimeRef` of the target's track, or inserts it.
    AddTargetKey {
        target: String,
        key: TargetKey,
    },
    SetStart {
        start: Placement,
    },
    /// Sets or clears the start state.
    SetStartState {
        #[serde(default)]
        start_state: Option<crate::start::StartStateDoc>,
    },

    // ----- Binding -----
    SetBinding {
        binding: Binding,
    },

    // ----- History -----
    /// The only op of its revision; the walk of the revision log continues at `to`.
    Rollback {
        to: RevisionId,
    },

    // ----- Escape hatch -----
    /// Sets any field by JSON pointer into the performance.
    Patch {
        path: String,
        value: Value,
    },
}

impl RevisionOp for MotionOp {
    fn rollback_target(&self) -> Option<&RevisionId> {
        match self {
            MotionOp::Rollback { to } => Some(to),
            _ => None,
        }
    }
}

impl MotionOp {
    /// True for ops that compute their edit from the current state or an evaluation.
    pub fn is_verb(&self) -> bool {
        matches!(
            self,
            MotionOp::SplitBeat { .. }
                | MotionOp::InsertTime { .. }
                | MotionOp::RetimeRange { .. }
                | MotionOp::ScalePose { .. }
                | MotionOp::ShiftKeys { .. }
                | MotionOp::ScaleKeys { .. }
                | MotionOp::RealiseGesture { .. }
                | MotionOp::ApplyPose { .. }
                | MotionOp::KeyFromEval { .. }
                | MotionOp::BakeDynamic { .. }
                | MotionOp::AddAnticipation { .. }
                | MotionOp::AddOvershoot { .. }
                | MotionOp::AddHold { .. }
                | MotionOp::AddBreakdown { .. }
                | MotionOp::OffsetPart { .. }
                | MotionOp::MirrorPose { .. }
                | MotionOp::CopyPose { .. }
                | MotionOp::RealiseAttitude { .. }
        )
    }

    /// True for primitive ops: everything that is not a verb.
    pub fn is_primitive(&self) -> bool {
        !self.is_verb()
    }

    /// True for the verbs that need an [`Evaluator`] to expand.
    pub fn needs_evaluator(&self) -> bool {
        matches!(self, MotionOp::KeyFromEval { .. } | MotionOp::BakeDynamic { .. } | MotionOp::RealiseGesture { .. } | MotionOp::RealiseAttitude { .. })
    }

    /// The op's tag, as written in JSON.
    pub fn name(&self) -> String {
        match canonical_value(self) {
            Ok(Value::Object(m)) => m.get("op").and_then(Value::as_str).unwrap_or("").to_string(),
            _ => String::new(),
        }
    }
}

/// What the evaluating verbs need from evaluation. Implemented by the crate that compiles and
/// evaluates performances; resolving a document never calls it, because revisions store their
/// expansions.
pub trait Evaluator {
    /// The evaluated values of `channels` at `at` in `performance` (for `key_from_eval`).
    fn channel_values_at(&self, performance: &Performance, at: &TimeRef, channels: &[String]) -> Result<BTreeMap<String, f32>>;
    /// The sources a gesture realises to: a pose source with keys `<gesture id>.<phase>`, and
    /// for `hop` a leap source `<gesture id>.leap` (for `realise_gesture`).
    fn gesture_expansion(&self, performance: &Performance, gesture: &GestureSource) -> Result<Vec<Source>>;
    /// The follower deviation of `dynamic` on the `joint:` rotation channels of its bones,
    /// keyed at `fps` (for `bake_dynamic`).
    fn dynamic_keys(&self, performance: &Performance, dynamic: &Dynamic, fps: f32) -> Result<BTreeMap<String, Track>>;
    /// The amounts the given `attitude:*` values add to the lower channels
    /// (docs/articulation.md section 4.3; for `realise_attitude`).
    fn attitude_expansion(&self, attitude: &BTreeMap<String, f32>) -> Result<BTreeMap<String, f32>>;
}

// ----- Lookups -----

/// Refuse `clear` names outside `allowed`, and names also given a value in `given`.
fn check_clear(op: &str, clear: &[String], allowed: &[&str], given: &[(&str, bool)]) -> Result<()> {
    for name in clear {
        if !allowed.contains(&name.as_str()) {
            return Err(op_error(format!("`{op}` cannot clear `{name}`")).subject(name.as_str()).hint(format!("clearable fields: {}", allowed.join(", "))));
        }
        if given.iter().any(|(f, set)| *set && f == name) {
            return Err(op_error(format!("`{op}` both sets and clears `{name}`")).subject(name.as_str()));
        }
    }
    Ok(())
}

fn clears(clear: &[String], field: &str) -> bool {
    clear.iter().any(|c| c == field)
}

fn duplicate(what: &str, id: &str) -> OntogenError {
    OntogenError::new("motion.id", format!("{what} id `{id}` is already used")).subject(id)
}

fn not_finite(what: &str) -> OntogenError {
    op_error(format!("{what} must be finite"))
}

macro_rules! source_as {
    ($perf:expr, $id:expr, $variant:ident, $what:literal) => {
        match $perf.source_mut($id) {
            Some(Source::$variant(s)) => s,
            Some(_) => return Err(op_error(format!("source `{}` is not a {} source", $id, $what)).subject($id)),
            None => return Err(unknown("source", $id)),
        }
    };
}

macro_rules! source_ref {
    ($perf:expr, $id:expr, $variant:ident, $what:literal) => {
        match $perf.source($id) {
            Some((_, Source::$variant(s))) => s,
            Some(_) => return Err(op_error(format!("source `{}` is not a {} source", $id, $what)).subject($id)),
            None => return Err(unknown("source", $id)),
        }
    };
}

fn beat_ids(perf: &Performance) -> Vec<String> {
    perf.timing.beats.iter().map(|b| b.id.clone()).collect()
}

fn order(beats: &[String], r: &TimeRef) -> (usize, f32, f32) {
    r.order_key(beats.iter().position(|b| *b == r.beat).unwrap_or(usize::MAX))
}

/// Insert `item` after every element that does not come later in time.
fn insert_ordered<T>(items: &mut Vec<T>, item: T, at: impl Fn(&T) -> &TimeRef, beats: &[String]) {
    let k = order(beats, at(&item));
    let pos = items.iter().position(|x| cmp_order_keys(order(beats, at(x)), k) == Ordering::Greater).unwrap_or(items.len());
    items.insert(pos, item);
}

fn pose_key_mut<'a>(src: &'a mut PoseSource, id: &str) -> Result<&'a mut PoseKey> {
    let sid = src.id.clone();
    src.keys.iter_mut().find(|k| k.id == id).ok_or_else(|| unknown("pose key", id).subject(sid))
}

fn pose_key<'a>(src: &'a PoseSource, id: &str) -> Result<&'a PoseKey> {
    src.keys.iter().find(|k| k.id == id).ok_or_else(|| unknown("pose key", id).subject(src.id.as_str()))
}

fn all_pose_key_ids(perf: &Performance) -> BTreeSet<String> {
    perf.sources()
        .filter_map(|s| match s {
            Source::Poses(p) => Some(p.keys.iter().map(|k| k.id.clone())),
            _ => None,
        })
        .flatten()
        .collect()
}

fn remove_by<T>(items: &mut Vec<T>, pred: impl Fn(&T) -> bool, what: &str, id: &str) -> Result<T> {
    let i = items.iter().position(pred).ok_or_else(|| unknown(what, id))?;
    Ok(items.remove(i))
}

fn replace_by<T>(items: &mut [T], item: T, pred: impl Fn(&T) -> bool, what: &str, id: &str) -> Result<()> {
    let slot = items.iter_mut().find(|x| pred(x)).ok_or_else(|| unknown(what, id))?;
    *slot = item;
    Ok(())
}

fn upsert<T>(items: &mut Vec<T>, item: T, pred: impl Fn(&T) -> bool) {
    match items.iter_mut().find(|x| pred(x)) {
        Some(slot) => *slot = item,
        None => items.push(item),
    }
}

/// Where a layer goes: above `above`, or at the bottom.
/// Where a layer goes: directly above `above`, directly below `below`, or on top.
fn layer_slot(layers: &[Layer], above: &Option<String>, below: &Option<String>) -> Result<usize> {
    let index = |id: &String| layers.iter().position(|l| l.id == *id).ok_or_else(|| unknown("layer", id));
    match (above, below) {
        (Some(_), Some(_)) => Err(op_error("name `above` or `below`, not both")),
        (Some(id), None) => Ok(index(id)? + 1),
        (None, Some(id)) => index(id),
        (None, None) => Ok(layers.len()),
    }
}

// ----- Primitive application -----

/// Apply one primitive op in place. Verbs and rollbacks are refused (`motion.op`): verbs are
/// expanded first, rollbacks are applied by the revision log. The result is not validated here.
pub fn apply_primitive(perf: &mut Performance, op: &MotionOp) -> Result<()> {
    apply_primitive_inner(perf, op).map_err(|e| enrich(perf, Some(op), e))
}

fn apply_primitive_inner(perf: &mut Performance, op: &MotionOp) -> Result<()> {
    let beats = beat_ids(perf);
    match op {
        MotionOp::SetBrief { brief } => perf.intent.brief = brief.clone(),
        MotionOp::SetQuality { quality, value } => match value {
            Some(v) => {
                perf.intent.qualities.insert(quality.clone(), *v);
            }
            None => {
                perf.intent.qualities.remove(quality).ok_or_else(|| unknown("quality", quality))?;
            }
        },
        MotionOp::SetReadTarget { target } => upsert(&mut perf.intent.must_read, target.clone(), |t| t.id == target.id),
        MotionOp::RemoveReadTarget { target } => {
            remove_by(&mut perf.intent.must_read, |t| t.id == *target, "read target", target)?;
        }
        MotionOp::SetShotCamera { camera } => perf.intent.camera = camera.clone(),
        MotionOp::AddArc { arc } => {
            if perf.intent.arcs.iter().any(|a| a.id == arc.id) {
                return Err(duplicate("arc", &arc.id));
            }
            perf.intent.arcs.push(arc.clone());
        }
        MotionOp::RemoveArc { arc } => {
            remove_by(&mut perf.intent.arcs, |a| a.id == *arc, "arc", arc)?;
        }
        MotionOp::SetBeat { beat, duration, label, purpose, emotion, warp, clear } => {
            check_clear(
                "set_beat",
                clear,
                &["label", "purpose", "emotion", "warp"],
                &[("label", label.is_some()), ("purpose", purpose.is_some()), ("emotion", emotion.is_some()), ("warp", warp.is_some())],
            )?;
            let b = perf.timing.beats.iter_mut().find(|b| b.id == *beat).ok_or_else(|| unknown("beat", beat))?;
            if let Some(d) = duration {
                b.duration = d.clone();
            }
            if let Some(l) = label {
                b.label = l.clone();
            }
            if let Some(p) = purpose {
                b.purpose = p.clone();
            }
            if let Some(e) = emotion {
                b.emotion = Some(e.clone());
            }
            if let Some(w) = warp {
                b.warp = w.clone();
            }
            if clears(clear, "label") {
                b.label.clear();
            }
            if clears(clear, "purpose") {
                b.purpose.clear();
            }
            if clears(clear, "emotion") {
                b.emotion = None;
            }
            if clears(clear, "warp") {
                b.warp = Ease::Linear {};
            }
        }
        MotionOp::SetBeatStyle { beat, key, value } => {
            let b = perf.timing.beats.iter_mut().find(|b| b.id == *beat).ok_or_else(|| unknown("beat", beat))?;
            match value {
                Some(v) => {
                    b.style.insert(key.clone(), *v);
                }
                None => {
                    b.style.remove(key).ok_or_else(|| unknown("beat style key", key))?;
                }
            }
        }
        MotionOp::SetTiming { fps, snap, looping, clear } => {
            check_clear("set_timing", clear, &["fps", "snap", "looping"], &[("fps", fps.is_some()), ("snap", snap.is_some()), ("looping", looping.is_some())])?;
            if clears(clear, "fps") {
                perf.timing.fps = None;
            }
            if clears(clear, "snap") {
                perf.timing.snap = false;
            }
            if clears(clear, "looping") {
                perf.timing.looping = false;
            }
            if let Some(f) = fps {
                perf.timing.fps = Some(*f);
            }
            if let Some(s) = snap {
                perf.timing.snap = *s;
            }
            if let Some(l) = looping {
                perf.timing.looping = *l;
            }
        }
        MotionOp::InsertBeat { after, beat } => {
            if beats.contains(&beat.id) {
                return Err(duplicate("beat", &beat.id));
            }
            let i = match after {
                None => 0,
                Some(a) => beats.iter().position(|b| b == a).map(|i| i + 1).ok_or_else(|| unknown("beat", a))?,
            };
            perf.timing.beats.insert(i, beat.clone());
        }
        MotionOp::RemoveBeat { beat } => {
            remove_by(&mut perf.timing.beats, |b| b.id == *beat, "beat", beat)?;
        }
        MotionOp::AddLayer { layer, above, below } => {
            if perf.layers.iter().any(|l| l.id == layer.id) {
                return Err(duplicate("layer", &layer.id));
            }
            for s in &layer.sources {
                if perf.source(s.id()).is_some() {
                    return Err(duplicate("source", s.id()));
                }
            }
            let i = layer_slot(&perf.layers, above, below)?;
            perf.layers.insert(i, layer.clone());
        }
        MotionOp::RemoveLayer { layer } => {
            remove_by(&mut perf.layers, |l| l.id == *layer, "layer", layer)?;
        }
        MotionOp::SetLayer { layer, label, mode, level, mask, weight, mute, style_exempt, clear } => {
            check_clear(
                "set_layer",
                clear,
                &["label", "mask", "weight", "mute", "style_exempt"],
                &[
                    ("label", label.is_some()),
                    ("mask", mask.is_some()),
                    ("weight", weight.is_some()),
                    ("mute", mute.is_some()),
                    ("style_exempt", style_exempt.is_some()),
                ],
            )?;
            let l = perf.layers.iter_mut().find(|l| l.id == *layer).ok_or_else(|| unknown("layer", layer))?;
            if let Some(v) = label {
                l.label = v.clone();
            }
            if let Some(v) = mode {
                l.mode = *v;
            }
            if let Some(v) = level {
                l.level = *v;
            }
            if let Some(v) = mask {
                l.mask = v.clone();
            }
            if let Some(v) = weight {
                l.weight = v.clone();
            }
            if let Some(v) = mute {
                l.mute = *v;
            }
            if let Some(v) = style_exempt {
                l.style_exempt = v.clone();
            }
            if clears(clear, "label") {
                l.label.clear();
            }
            if clears(clear, "mask") {
                l.mask.clear();
            }
            if clears(clear, "weight") {
                l.weight = Track { keys: Vec::new(), extrapolate: Extrapolate::Hold };
            }
            if clears(clear, "mute") {
                l.mute = false;
            }
            if clears(clear, "style_exempt") {
                l.style_exempt.clear();
            }
        }
        MotionOp::MoveLayer { layer, above, below } => {
            if above.as_deref() == Some(layer.as_str()) || below.as_deref() == Some(layer.as_str()) {
                return Err(op_error(format!("layer `{layer}` cannot move next to itself")).subject(layer.as_str()));
            }
            let l = remove_by(&mut perf.layers, |l| l.id == *layer, "layer", layer)?;
            let i = layer_slot(&perf.layers, above, below)?;
            perf.layers.insert(i, l);
        }
        MotionOp::AddSource { layer, source } => {
            if perf.source(source.id()).is_some() {
                return Err(duplicate("source", source.id()));
            }
            let l = perf.layers.iter_mut().find(|l| l.id == *layer).ok_or_else(|| unknown("layer", layer))?;
            l.sources.push(source.clone());
        }
        MotionOp::RemoveSource { source } => {
            let l = perf.layers.iter_mut().find(|l| l.sources.iter().any(|s| s.id() == source)).ok_or_else(|| unknown("source", source))?;
            l.sources.retain(|s| s.id() != source);
        }
        MotionOp::SetSourceSpan { source, span, blend_in, blend_out, clear } => {
            check_clear(
                "set_source_span",
                clear,
                &["span", "blend_in", "blend_out"],
                &[("span", span.is_some()), ("blend_in", blend_in.is_some()), ("blend_out", blend_out.is_some())],
            )?;
            let s = perf.source_mut(source).ok_or_else(|| unknown("source", source))?;
            let kind = s.kind_name();
            let (sp, bi, bo) = s.span_fields_mut().ok_or_else(|| op_error(format!("a {kind} source has no span")).subject(source.as_str()))?;
            *sp = span.clone();
            if let Some(v) = blend_in {
                *bi = *v;
            }
            if let Some(v) = blend_out {
                *bo = *v;
            }
            if clears(clear, "blend_in") {
                *bi = 0.0;
            }
            if clears(clear, "blend_out") {
                *bo = 0.0;
            }
        }
        MotionOp::SetSourceParam { source, param, value } => match perf.source_mut(source) {
            Some(Source::Cycle(c)) => {
                c.params.insert(param.clone(), value.clone());
            }
            Some(Source::Gesture(g)) => {
                let ParamValue::Value { value } = value else {
                    return Err(op_error("gesture parameters are plain values").subject(source.as_str()));
                };
                g.params.insert(param.clone(), *value);
            }
            Some(Source::Legacy(g)) => {
                let ParamValue::Value { value } = value else {
                    return Err(op_error("legacy parameters are plain values").subject(source.as_str()));
                };
                g.params.insert(param.clone(), *value);
            }
            Some(_) => return Err(op_error(format!("source `{source}` has no parameters")).subject(source.as_str())),
            None => return Err(unknown("source", source)),
        },
        MotionOp::SetCycleSuppress { source, suppress } => {
            let c = source_as!(perf, source, Cycle, "cycle");
            c.suppress = suppress.clone();
        }
        MotionOp::AddPose { source, key } => {
            let p = source_as!(perf, source, Poses, "pose");
            if p.keys.iter().any(|k| k.id == key.id) {
                return Err(duplicate("pose key", &key.id));
            }
            insert_ordered(&mut p.keys, key.clone(), |k| &k.at, &beats);
        }
        MotionOp::RemovePose { source, pose } => {
            let p = source_as!(perf, source, Poses, "pose");
            remove_by(&mut p.keys, |k| k.id == *pose, "pose key", pose)?;
        }
        MotionOp::MovePose { source, pose, at } => {
            let p = source_as!(perf, source, Poses, "pose");
            let mut k = remove_by(&mut p.keys, |k| k.id == *pose, "pose key", pose)?;
            k.at = at.clone();
            insert_ordered(&mut p.keys, k, |k| &k.at, &beats);
        }
        MotionOp::SetPoseValues { source, pose, values, remove } => {
            let p = source_as!(perf, source, Poses, "pose");
            let k = pose_key_mut(p, pose)?;
            for c in remove {
                k.pose.remove(c);
            }
            for (c, v) in values {
                k.pose.insert(c.clone(), *v);
            }
        }
        MotionOp::SetPoseInterp { source, pose, interp, channel_interp, clear } => {
            check_clear("set_pose_interp", clear, &["channel_interp"], &[("channel_interp", channel_interp.is_some())])?;
            let p = source_as!(perf, source, Poses, "pose");
            let k = pose_key_mut(p, pose)?;
            if let Some(i) = interp {
                k.interp = i.clone();
            }
            if let Some(ci) = channel_interp {
                k.channel_interp = ci.clone();
            }
            if clears(clear, "channel_interp") {
                k.channel_interp.clear();
            }
        }
        MotionOp::SetPoseOffsets { source, pose, offsets } => {
            let p = source_as!(perf, source, Poses, "pose");
            pose_key_mut(p, pose)?.offsets = offsets.clone();
        }
        MotionOp::SetPoseGoals { source, pose, goals } => {
            let p = source_as!(perf, source, Poses, "pose");
            pose_key_mut(p, pose)?.goals = goals.clone();
        }
        MotionOp::SetPoseBase { source, pose, base } => {
            let p = source_as!(perf, source, Poses, "pose");
            pose_key_mut(p, pose)?.base = base.clone();
        }
        MotionOp::SetPoseReference { source, reference } => {
            let p = source_as!(perf, source, Poses, "pose");
            p.reference = reference.clone();
        }
        MotionOp::SetKey { source, channel, key } => {
            let s = source_as!(perf, source, Keys, "keys");
            let track = s.tracks.entry(channel.clone()).or_insert_with(|| Track { keys: Vec::new(), extrapolate: Extrapolate::Hold });
            match track.keys.iter_mut().find(|k| k.at == key.at) {
                Some(slot) => *slot = key.clone(),
                None => insert_ordered(&mut track.keys, key.clone(), |k| &k.at, &beats),
            }
        }
        MotionOp::RemoveKey { source, channel, at } => {
            let s = source_as!(perf, source, Keys, "keys");
            let track = s.tracks.get_mut(channel).ok_or_else(|| unknown("track", channel))?;
            remove_by(&mut track.keys, |k| k.at == *at, "key", channel)?;
            if track.keys.is_empty() {
                s.tracks.remove(channel);
            }
        }
        MotionOp::SetTrack { source, channel, track } => {
            let s = source_as!(perf, source, Keys, "keys");
            match track {
                Some(t) => {
                    s.tracks.insert(channel.clone(), t.clone());
                }
                None => {
                    s.tracks.remove(channel).ok_or_else(|| unknown("track", channel))?;
                }
            }
        }
        MotionOp::AddConstraint { constraint } => {
            if perf.constraints.iter().any(|c| c.id == constraint.id) {
                return Err(duplicate("constraint", &constraint.id));
            }
            perf.constraints.push(constraint.clone());
        }
        MotionOp::RemoveConstraint { constraint } => {
            remove_by(&mut perf.constraints, |c| c.id == *constraint, "constraint", constraint)?;
        }
        MotionOp::SetConstraint { constraint } => {
            replace_by(&mut perf.constraints, constraint.clone(), |c| c.id == constraint.id, "constraint", &constraint.id)?;
        }
        MotionOp::AddDynamic { dynamic } => {
            if perf.dynamics.iter().any(|d| d.id == dynamic.id) {
                return Err(duplicate("dynamic", &dynamic.id));
            }
            perf.dynamics.push(dynamic.clone());
        }
        MotionOp::RemoveDynamic { dynamic } => {
            remove_by(&mut perf.dynamics, |d| d.id == *dynamic, "dynamic", dynamic)?;
        }
        MotionOp::SetDynamic { dynamic } => {
            replace_by(&mut perf.dynamics, dynamic.clone(), |d| d.id == dynamic.id, "dynamic", &dynamic.id)?;
        }
        MotionOp::SetStyle { key, value } => match value {
            Some(v) => {
                perf.style.values.insert(key.clone(), *v);
            }
            None => {
                perf.style.values.remove(key).ok_or_else(|| unknown("style key", key))?;
            }
        },
        MotionOp::ApplyStyle { style } => perf.style = style.clone(),
        MotionOp::SetLimitPolicy { policy } => upsert(&mut perf.policies.limits, policy.clone(), |p| p.id == policy.id),
        MotionOp::RemoveLimitPolicy { policy } => {
            remove_by(&mut perf.policies.limits, |p| p.id == *policy, "limit policy", policy)?;
        }
        MotionOp::AddException { exception } => {
            if perf.policies.exceptions.iter().any(|e| e.id == exception.id) {
                return Err(duplicate("exception", &exception.id));
            }
            perf.policies.exceptions.push(exception.clone());
        }
        MotionOp::RemoveException { exception } => {
            remove_by(&mut perf.policies.exceptions, |e| e.id == *exception, "exception", exception)?;
        }
        MotionOp::SetPath { source, path } => {
            let l = source_as!(perf, source, Locomotion, "locomotion");
            l.path = path.clone();
        }
        MotionOp::SetSpeed { source, speed } => {
            let l = source_as!(perf, source, Locomotion, "locomotion");
            l.speed = speed.clone();
        }
        MotionOp::SetGaitParam { source, param, value } => {
            let l = source_as!(perf, source, Locomotion, "locomotion");
            match value {
                Some(v) => {
                    l.gait.insert(param.clone(), *v);
                }
                None => {
                    l.gait.remove(param).ok_or_else(|| unknown("gait parameter", param))?;
                }
            }
        }
        MotionOp::SetFacing { source, facing, turn_rate } => {
            let l = source_as!(perf, source, Locomotion, "locomotion");
            l.facing = facing.clone();
            l.turn_rate = *turn_rate;
        }
        MotionOp::PinFootfall { source, support, index, position, time, hold_until } => {
            let l = source_as!(perf, source, Locomotion, "locomotion");
            let pin = FootfallPin { support: support.clone(), index: *index, position: *position, time: time.clone(), hold_until: hold_until.clone() };
            upsert(&mut l.pins, pin, |p| p.support == *support && p.index == *index);
        }
        MotionOp::UnpinFootfall { source, support, index } => {
            let l = source_as!(perf, source, Locomotion, "locomotion");
            remove_by(&mut l.pins, |p| p.support == *support && p.index == *index, "footfall pin", &format!("{support}/{index}"))?;
        }
        MotionOp::AddStep { source, step } => {
            let s = source_as!(perf, source, Steps, "steps");
            if s.steps.iter().any(|x| x.id == step.id) {
                return Err(duplicate("step", &step.id));
            }
            insert_ordered(&mut s.steps, step.clone(), |x| &x.at, &beats);
        }
        MotionOp::SetStep { source, step } => {
            let s = source_as!(perf, source, Steps, "steps");
            replace_by(&mut s.steps, step.clone(), |x| x.id == step.id, "step", &step.id)?;
        }
        MotionOp::RemoveStep { source, step } => {
            let s = source_as!(perf, source, Steps, "steps");
            remove_by(&mut s.steps, |x| x.id == *step, "step", step)?;
        }
        MotionOp::SetLeap { source, takeoff, landing, apex, hang, push, land, tuck, settle, clear } => {
            check_clear("set_leap", clear, &["push", "land", "settle"], &[("push", push.is_some()), ("land", land.is_some()), ("settle", settle.is_some())])?;
            let l = source_as!(perf, source, Leap, "leap");
            if let Some(v) = takeoff {
                l.takeoff = v.clone();
            }
            if let Some(v) = landing {
                l.landing = v.clone();
            }
            if let Some(v) = apex {
                l.apex = *v;
            }
            if let Some(v) = hang {
                l.hang = *v;
            }
            if let Some(v) = push {
                l.push = v.clone();
            }
            if let Some(v) = land {
                l.land = v.clone();
            }
            if let Some(v) = tuck {
                l.tuck = *v;
            }
            if let Some(v) = settle {
                l.settle = Some(*v);
            }
            if clears(clear, "push") {
                l.push.clear();
            }
            if clears(clear, "land") {
                l.land.clear();
            }
            if clears(clear, "settle") {
                l.settle = None;
            }
        }
        MotionOp::SetScene { scene } => perf.scene = scene.clone(),
        MotionOp::SetTarget { target } => upsert(&mut perf.scene.targets, target.clone(), |t| t.id == target.id),
        MotionOp::AddTargetKey { target, key } => {
            let t = perf.scene.targets.iter_mut().find(|t| t.id == *target).ok_or_else(|| unknown("target", target))?;
            let keys = t.track.get_or_insert_with(Vec::new);
            match keys.iter_mut().find(|k| k.at == key.at) {
                Some(slot) => *slot = key.clone(),
                None => insert_ordered(keys, key.clone(), |k| &k.at, &beats),
            }
        }
        MotionOp::SetStart { start } => perf.start = start.clone(),
        MotionOp::SetStartState { start_state } => perf.start_state = start_state.clone(),
        MotionOp::SetBinding { binding } => perf.binding = binding.clone(),
        MotionOp::Patch { path, value } => patch(perf, path, value)?,
        MotionOp::Rollback { .. } => return Err(op_error("a rollback is applied by the revision log, not to a performance")),
        verb => {
            return Err(op_error(format!("`{}` is a verb; expand it before applying", verb.name())).hint("call `expand` and apply the primitive ops it returns"))
        }
    }
    Ok(())
}

fn unescape_pointer_token(t: &str) -> String {
    t.replace("~1", "/").replace("~0", "~")
}

fn escape_pointer_token(t: &str) -> String {
    t.replace('~', "~0").replace('/', "~1")
}

/// Set the value at JSON pointer `path` of the performance. The parent must exist; an object
/// member is inserted or replaced, an array element replaced (or appended at the length or `-`).
fn patch(perf: &mut Performance, path: &str, value: &Value) -> Result<()> {
    let mut doc = canonical_value(perf)?;
    if path.is_empty() {
        doc = value.clone();
    } else {
        let (parent_path, last) = path.rsplit_once('/').ok_or_else(|| op_error(format!("`{path}` is not a JSON pointer")).hint("a pointer starts with `/`"))?;
        if !path.starts_with('/') {
            return Err(op_error(format!("`{path}` is not a JSON pointer")).hint("a pointer starts with `/`"));
        }
        let last = unescape_pointer_token(last);
        let parent = doc.pointer_mut(parent_path).ok_or_else(|| op_error(format!("`{parent_path}` does not exist")).subject(path))?;
        match parent {
            Value::Object(m) => {
                m.insert(last, value.clone());
            }
            Value::Array(a) => {
                let len = a.len();
                let i = if last == "-" { len } else { last.parse::<usize>().map_err(|_| op_error(format!("`{last}` is not an array index")).subject(path))? };
                match i.cmp(&len) {
                    Ordering::Less => a[i] = value.clone(),
                    Ordering::Equal => a.push(value.clone()),
                    Ordering::Greater => return Err(op_error(format!("index {i} is past the end of `{parent_path}`")).subject(path)),
                }
            }
            _ => return Err(op_error(format!("`{parent_path}` is not an object or array")).subject(path)),
        }
    }
    *perf = from_value(doc)?;
    Ok(())
}

fn looks_like_time_ref(m: &serde_json::Map<String, Value>) -> bool {
    m.get("beat").is_some_and(Value::is_string)
        && m.get("at").is_some_and(Value::is_number)
        && m.keys().all(|k| matches!(k.as_str(), "beat" | "at" | "offset_s" | "anchor"))
}

/// Every `TimeRef` stored in the performance, with the JSON pointer of each.
pub fn time_refs(perf: &Performance) -> Result<Vec<(String, TimeRef)>> {
    fn walk(v: &Value, path: &mut String, out: &mut Vec<(String, Value)>) {
        match v {
            Value::Object(m) if looks_like_time_ref(m) => out.push((path.clone(), v.clone())),
            Value::Object(m) => {
                for (k, child) in m {
                    let len = path.len();
                    path.push('/');
                    path.push_str(&escape_pointer_token(k));
                    walk(child, path, out);
                    path.truncate(len);
                }
            }
            Value::Array(a) => {
                for (i, child) in a.iter().enumerate() {
                    let len = path.len();
                    path.push('/');
                    path.push_str(&i.to_string());
                    walk(child, path, out);
                    path.truncate(len);
                }
            }
            _ => {}
        }
    }
    let doc = canonical_value(perf)?;
    let mut found = Vec::new();
    walk(&doc, &mut String::new(), &mut found);
    found.into_iter().map(|(p, v)| Ok((p, from_value::<TimeRef>(v)?))).collect()
}

fn patch_time_ref(path: String, r: &TimeRef) -> Result<MotionOp> {
    Ok(MotionOp::Patch { path, value: canonical_value(r)? })
}

// ----- Expansion -----

/// Expand `op` against `perf` into primitive ops. A primitive op expands to itself; a verb to
/// the documented primitive edits. The verbs that need evaluation fail with
/// `motion.needs_evaluator` when `evaluator` is `None`.
pub fn expand(perf: &Performance, op: &MotionOp, evaluator: Option<&dyn Evaluator>) -> Result<Vec<MotionOp>> {
    expand_with_diagnostics(perf, op, evaluator).map(|(ops, _)| ops)
}

/// [`expand`], also returning the warnings the expansion raised (`motion.mirror_unsigned`).
pub fn expand_with_diagnostics(perf: &Performance, op: &MotionOp, evaluator: Option<&dyn Evaluator>) -> Result<(Vec<MotionOp>, Vec<Diagnostic>)> {
    let result = match op {
        MotionOp::MirrorPose { source, pose, new_id, at, signs } => expand_mirror(perf, source, pose, new_id.as_deref(), at.as_ref(), signs.as_ref()),
        other => expand_inner(perf, other, evaluator).map(|ops| (ops, Vec::new())),
    };
    result.map_err(|e| enrich(perf, Some(op), e))
}

fn expand_inner(perf: &Performance, op: &MotionOp, evaluator: Option<&dyn Evaluator>) -> Result<Vec<MotionOp>> {
    if op.needs_evaluator() && evaluator.is_none() {
        return Err(OntogenError::new("motion.needs_evaluator", format!("`{}` needs evaluated values", op.name()))
            .hint("form this revision through a command that can evaluate the performance"));
    }
    match op {
        MotionOp::SplitBeat { beat, at } => expand_split_beat(perf, beat, *at),
        MotionOp::InsertTime { at, seconds } => expand_insert_time(perf, at, *seconds),
        MotionOp::RetimeRange { from, to, duration } => expand_retime_range(perf, from, to, *duration),
        MotionOp::ScalePose { source, pose, channels, factor, about } => expand_scale_pose(perf, source, pose, channels, *factor, about.as_deref()),
        MotionOp::ShiftKeys { source, channels, seconds } => expand_shift_keys(perf, source, channels, *seconds),
        MotionOp::ScaleKeys { source, channels, factor, about } => expand_scale_keys(perf, source, channels, *factor, *about),
        MotionOp::ApplyPose { library, name, source, at, mask, weight, values } => expand_apply_pose(perf, library, name, source, at, mask, *weight, values),
        MotionOp::AddAnticipation { source, before, depth, lead } => expand_anticipation(perf, source, before, *depth, *lead),
        MotionOp::AddOvershoot { source, after, amount, settle } => expand_overshoot(perf, source, after, *amount, *settle),
        MotionOp::AddHold { source, pose, seconds, drift, ease } => expand_hold(perf, source, pose, *seconds, *drift, ease),
        MotionOp::AddBreakdown { source, between, at, favour, lead, push } => expand_breakdown(perf, source, between, at, *favour, *lead, push),
        MotionOp::OffsetPart { source, channels, seconds } => expand_offset_part(perf, source, channels, *seconds),
        MotionOp::CopyPose { source, from, to, new_id, at } => expand_copy(perf, source, from, to, new_id.as_deref(), at.as_ref()),
        MotionOp::KeyFromEval { source, at, channels } => match evaluator {
            Some(ev) => expand_key_from_eval(perf, ev, source, at, channels),
            None => Err(OntogenError::new("motion.needs_evaluator", "key_from_eval needs evaluated values")),
        },
        MotionOp::RealiseGesture { source } => match evaluator {
            Some(ev) => expand_realise_gesture(perf, ev, source),
            None => Err(OntogenError::new("motion.needs_evaluator", "realise_gesture needs evaluated values")),
        },
        MotionOp::RealiseAttitude { source, pose } => match evaluator {
            Some(ev) => expand_realise_attitude(perf, ev, source, pose),
            None => Err(OntogenError::new("motion.needs_evaluator", "realise_attitude needs evaluated values")),
        },
        MotionOp::BakeDynamic { dynamic, layer } => match evaluator {
            Some(ev) => expand_bake_dynamic(perf, ev, dynamic, layer),
            None => Err(OntogenError::new("motion.needs_evaluator", "bake_dynamic needs evaluated values")),
        },
        primitive => Ok(vec![primitive.clone()]),
    }
}

fn fixed_seconds(perf: &Performance, beat: &str, verb: &str) -> Result<(usize, f32, Ease)> {
    let i = perf.beat_index(beat).ok_or_else(|| unknown("beat", beat))?;
    let b = &perf.timing.beats[i];
    match b.duration {
        Duration::Fixed { seconds } => Ok((i, seconds, b.warp.clone())),
        Duration::Derived { .. } => Err(op_error(format!("{verb} needs beat `{beat}` to have a fixed duration")).subject(beat)),
    }
}

/// Position of `r` in seconds from the start of a beat of authored length `len` with `warp`.
fn local_position(r: &TimeRef, warp: &Ease, len: f32) -> f32 {
    match r.anchor {
        Anchor::Start => warp.apply(r.at) * len + r.offset_s,
        Anchor::End => len - r.offset_s,
    }
}

fn set_beat_duration(beat: &str, seconds: f32) -> MotionOp {
    MotionOp::SetBeat {
        beat: beat.to_string(),
        duration: Some(Duration::Fixed { seconds }),
        label: None,
        purpose: None,
        emotion: None,
        warp: None,
        clear: Vec::new(),
    }
}

fn expand_split_beat(perf: &Performance, beat: &str, at: f32) -> Result<Vec<MotionOp>> {
    if !(at > 0.0 && at < 1.0) {
        return Err(op_error(format!("split_beat needs 0 < at < 1, not {at}")).subject(beat));
    }
    let (i, len, warp) = fixed_seconds(perf, beat, "split_beat")?;
    let cut = warp.apply(at) * len;
    let (first_len, second_len) = (cut, len - cut);
    if !(first_len > 0.0 && second_len > 0.0) {
        return Err(op_error("split_beat would leave an empty half").subject(beat));
    }
    let second_id = format!("{beat}.2");
    if perf.beat_index(&second_id).is_some() {
        return Err(duplicate("beat", &second_id));
    }
    let b = &perf.timing.beats[i];
    let first = Beat { duration: Duration::Fixed { seconds: first_len }, emotion: None, warp: Ease::Linear {}, ..b.clone() };
    let second = Beat {
        id: second_id.clone(),
        label: format!("{} (2)", b.label),
        duration: Duration::Fixed { seconds: second_len },
        warp: Ease::Linear {},
        ..b.clone()
    };
    let after = (i > 0).then(|| perf.timing.beats[i - 1].id.clone());
    let mut ops = vec![
        MotionOp::RemoveBeat { beat: beat.to_string() },
        MotionOp::InsertBeat { after, beat: first },
        MotionOp::InsertBeat { after: Some(beat.to_string()), beat: second },
    ];
    // The second half keeps the beat's tempo (its per-beat style overrides travel with the copy).
    if let Some(&tempo) = perf.style.values.get(&format!("tempo.{beat}")) {
        ops.push(MotionOp::SetStyle { key: format!("tempo.{second_id}"), value: Some(tempo) });
    }
    for (path, r) in time_refs(perf)? {
        if r.beat != beat {
            continue;
        }
        let new = match r.anchor {
            Anchor::End => TimeRef { beat: second_id.clone(), ..r.clone() },
            Anchor::Start => {
                let u = warp.apply(r.at) * len;
                if u < cut {
                    TimeRef { at: (u / first_len).clamp(0.0, 1.0), ..r.clone() }
                } else {
                    TimeRef { beat: second_id.clone(), at: ((u - cut) / second_len).clamp(0.0, 1.0), ..r.clone() }
                }
            }
        };
        if new != r {
            ops.push(patch_time_ref(path, &new)?);
        }
    }
    Ok(ops)
}

fn expand_insert_time(perf: &Performance, at: &TimeRef, seconds: f32) -> Result<Vec<MotionOp>> {
    if !(seconds.is_finite() && seconds > 0.0) {
        return Err(op_error(format!("insert_time needs positive seconds, not {seconds}")));
    }
    let (_, len, warp) = fixed_seconds(perf, &at.beat, "insert_time")?;
    let new_len = len + seconds;
    let cut = local_position(at, &warp, len);
    let mut ops = vec![set_beat_duration(&at.beat, new_len)];
    for (path, r) in time_refs(perf)? {
        if r.beat != at.beat {
            continue;
        }
        let before = local_position(&r, &warp, len) < cut;
        let new = match r.anchor {
            // An end-anchored time keeps its distance from the end unless it lies before the cut.
            Anchor::End if before => TimeRef { offset_s: r.offset_s + seconds, ..r.clone() },
            Anchor::End => continue,
            Anchor::Start => {
                let u = warp.apply(r.at) * len;
                let target = if before { u } else { u + seconds };
                TimeRef { at: warp.invert((target / new_len).clamp(0.0, 1.0)), ..r.clone() }
            }
        };
        if new != r {
            ops.push(patch_time_ref(path, &new)?);
        }
    }
    Ok(ops)
}

fn expand_retime_range(perf: &Performance, from: &TimeRef, to: &TimeRef, duration: f32) -> Result<Vec<MotionOp>> {
    if !(duration.is_finite() && duration > 0.0) {
        return Err(op_error(format!("retime_range needs a positive duration, not {duration}")));
    }
    let fb = perf.beat_index(&from.beat).ok_or_else(|| unknown("beat", &from.beat))?;
    let tb = perf.beat_index(&to.beat).ok_or_else(|| unknown("beat", &to.beat))?;
    if tb < fb {
        return Err(op_error("retime_range ends in a beat before the one it starts in"));
    }
    // Starts, lengths and warps of the touched beats, relative to the first one's start.
    let mut placed: Vec<(String, f32, f32, Ease)> = Vec::new();
    let mut cursor = 0.0f32;
    for b in &perf.timing.beats[fb..=tb] {
        let (_, len, warp) = fixed_seconds(perf, &b.id, "retime_range")?;
        placed.push((b.id.clone(), cursor, len, warp));
        cursor += len;
    }
    let position =
        |r: &TimeRef| -> Option<f32> { placed.iter().find(|(id, ..)| *id == r.beat).map(|(_, start, len, warp)| start + local_position(r, warp, *len)) };
    let (t0, t1) = match (position(from), position(to)) {
        (Some(a), Some(b)) => (a, b),
        _ => return Err(op_error("retime_range ends must lie in the touched beats")),
    };
    if t1.partial_cmp(&t0) != Some(Ordering::Greater) || t0 < 0.0 || t1 > cursor {
        return Err(op_error(format!("retime_range needs a non-empty range inside its beats, not {t0}..{t1} s")));
    }
    let k = duration / (t1 - t0);
    let map = |t: f32| -> f32 {
        if t <= t0 {
            t
        } else if t >= t1 {
            t + duration - (t1 - t0)
        } else {
            t0 + k * (t - t0)
        }
    };
    let mut ops = Vec::new();
    let mut new_place: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    for (id, start, len, _) in &placed {
        let (ns, ne) = (map(*start), map(start + len));
        let new_len = ne - ns;
        new_place.insert(id.clone(), (ns, new_len));
        if new_len != *len {
            ops.push(set_beat_duration(id, new_len));
        }
    }
    for (path, r) in time_refs(perf)? {
        let (Some(t), Some((_, _, _, warp)), Some(&(ns, nl))) = (position(&r), placed.iter().find(|(id, ..)| *id == r.beat), new_place.get(&r.beat)) else {
            continue;
        };
        let mapped = map(t);
        let new = match r.anchor {
            Anchor::Start => TimeRef { at: warp.invert(((mapped - r.offset_s - ns) / nl).clamp(0.0, 1.0)), ..r.clone() },
            Anchor::End => TimeRef { offset_s: ns + nl - mapped, ..r.clone() },
        };
        if new != r {
            ops.push(patch_time_ref(path, &new)?);
        }
    }
    Ok(ops)
}

fn check_patterns(patterns: &[String]) -> Result<()> {
    for p in patterns {
        select::check_pattern(p).map_err(|m| op_error(m).subject(p.as_str()))?;
        if select::is_group_pattern(p) {
            return Err(op_error(format!("`{p}` is a group selector, which needs an articulation to expand"))
                .subject(p.as_str())
                .hint("name the channels with wildcard patterns instead"));
        }
    }
    Ok(())
}

fn passes(patterns: &[String], channel: &str) -> bool {
    patterns.is_empty() || patterns.iter().any(|p| select::matches(p, channel))
}

fn set_values(source: &str, pose: &str, values: BTreeMap<String, f32>, remove: Vec<String>) -> MotionOp {
    MotionOp::SetPoseValues { source: source.to_string(), pose: pose.to_string(), values, remove }
}

fn expand_scale_pose(perf: &Performance, source: &str, pose: &str, channels: &[String], factor: f32, about: Option<&str>) -> Result<Vec<MotionOp>> {
    if !factor.is_finite() {
        return Err(not_finite("scale_pose factor"));
    }
    check_patterns(channels)?;
    let src = source_ref!(perf, source, Poses, "pose");
    let key = pose_key(src, pose)?;
    let about = match about {
        Some(a) => Some(&pose_key(src, a)?.pose),
        None => None,
    };
    let values: BTreeMap<String, f32> = key
        .pose
        .iter()
        .filter(|(c, _)| passes(channels, c))
        .map(|(c, &v)| {
            let a = about.and_then(|m| m.get(c)).copied().unwrap_or(0.0);
            (c.clone(), a + factor * (v - a))
        })
        .collect();
    Ok(vec![set_values(source, pose, values, Vec::new())])
}

fn expand_shift_keys(perf: &Performance, source: &str, channels: &[String], seconds: f32) -> Result<Vec<MotionOp>> {
    if !seconds.is_finite() {
        return Err(not_finite("shift_keys seconds"));
    }
    check_patterns(channels)?;
    let src = source_ref!(perf, source, Keys, "keys");
    let mut removes = Vec::new();
    let mut sets = Vec::new();
    for (channel, track) in src.tracks.iter().filter(|(c, _)| passes(channels, c)) {
        for k in &track.keys {
            removes.push(MotionOp::RemoveKey { source: source.to_string(), channel: channel.clone(), at: k.at.clone() });
            sets.push(MotionOp::SetKey { source: source.to_string(), channel: channel.clone(), key: Key { at: k.at.shifted(seconds), ..k.clone() } });
        }
    }
    removes.extend(sets);
    Ok(removes)
}

fn expand_scale_keys(perf: &Performance, source: &str, channels: &[String], factor: f32, about: f32) -> Result<Vec<MotionOp>> {
    if !(factor.is_finite() && about.is_finite()) {
        return Err(not_finite("scale_keys factor and about"));
    }
    check_patterns(channels)?;
    let src = source_ref!(perf, source, Keys, "keys");
    let mut ops = Vec::new();
    for (channel, track) in src.tracks.iter().filter(|(c, _)| passes(channels, c)) {
        for k in &track.keys {
            let value = about + factor * (k.value - about);
            ops.push(MotionOp::SetKey { source: source.to_string(), channel: channel.clone(), key: Key { value, ..k.clone() } });
        }
    }
    Ok(ops)
}

#[allow(clippy::too_many_arguments)]
fn expand_apply_pose(
    perf: &Performance,
    library: &str,
    name: &str,
    source: &str,
    at: &TimeRef,
    mask: &[String],
    weight: f32,
    values: &BTreeMap<String, f32>,
) -> Result<Vec<MotionOp>> {
    if !weight.is_finite() {
        return Err(not_finite("apply_pose weight"));
    }
    check_patterns(mask)?;
    let src = source_ref!(perf, source, Poses, "pose");
    let existing = src.keys.iter().find(|k| k.at == *at);
    let blended: BTreeMap<String, f32> = values
        .iter()
        .filter(|(c, _)| passes(mask, c))
        .map(|(c, &lib)| {
            let current = existing.and_then(|k| k.pose.get(c)).copied().unwrap_or(lib);
            (c.clone(), current + weight * (lib - current))
        })
        .collect();
    match existing {
        Some(k) => Ok(vec![set_values(source, &k.id, blended, Vec::new())]),
        None => {
            let used = all_pose_key_ids(perf);
            let id = (1u32..).map(|n| format!("{name}.{n}")).find(|id| !used.contains(id)).unwrap_or_else(|| format!("{name}.1"));
            let key = PoseKey {
                id,
                at: at.clone(),
                role: PoseRole::Key,
                pose: blended,
                interp: Interp::Linear {},
                channel_interp: BTreeMap::new(),
                offsets: BTreeMap::new(),
                base: None,
                goals: Vec::new(),
                style_exempt: Vec::new(),
                note: format!("pose `{name}` from library `{library}`"),
            };
            Ok(vec![MotionOp::AddPose { source: source.to_string(), key }])
        }
    }
}

/// The key before and after `pose` in the source's key order.
fn neighbours<'a>(src: &'a PoseSource, pose: &str) -> Result<(Option<&'a PoseKey>, &'a PoseKey, Option<&'a PoseKey>)> {
    let i = src.keys.iter().position(|k| k.id == pose).ok_or_else(|| unknown("pose key", pose).subject(src.id.as_str()))?;
    Ok((i.checked_sub(1).map(|j| &src.keys[j]), &src.keys[i], src.keys.get(i + 1)))
}

fn new_id(perf: &Performance, id: String) -> Result<String> {
    if all_pose_key_ids(perf).contains(&id) {
        Err(duplicate("pose key", &id))
    } else {
        Ok(id)
    }
}

fn derived_key(id: String, at: TimeRef, role: PoseRole, pose: BTreeMap<String, f32>, interp: Interp, note: String) -> PoseKey {
    PoseKey {
        id,
        at,
        role,
        pose,
        interp,
        channel_interp: BTreeMap::new(),
        offsets: BTreeMap::new(),
        base: None,
        goals: Vec::new(),
        style_exempt: Vec::new(),
        note,
    }
}

fn expand_anticipation(perf: &Performance, source: &str, before: &str, depth: f32, lead: f32) -> Result<Vec<MotionOp>> {
    if !(depth.is_finite() && lead.is_finite()) {
        return Err(not_finite("add_anticipation depth and lead"));
    }
    let src = source_ref!(perf, source, Poses, "pose");
    let (prev, key, _) = neighbours(src, before)?;
    let prev = prev.ok_or_else(|| op_error(format!("pose `{before}` has no previous key to anticipate from")).subject(before))?;
    let values = key.pose.iter().filter_map(|(c, &k)| prev.pose.get(c).map(|&p| (c.clone(), k - depth * (k - p)))).collect();
    let id = new_id(perf, format!("{before}.antic"))?;
    let new = derived_key(id, key.at.shifted(-lead), PoseRole::Anticipation, values, key.interp.clone(), format!("anticipation of `{before}`"));
    Ok(vec![MotionOp::AddPose { source: source.to_string(), key: new }])
}

fn expand_overshoot(perf: &Performance, source: &str, after: &str, amount: f32, settle: f32) -> Result<Vec<MotionOp>> {
    if !(amount.is_finite() && settle.is_finite() && settle > 0.0) {
        return Err(op_error("add_overshoot needs a finite amount and a positive settle"));
    }
    let src = source_ref!(perf, source, Poses, "pose");
    let (prev, key, _) = neighbours(src, after)?;
    let prev = prev.ok_or_else(|| op_error(format!("pose `{after}` has no previous key to overshoot from")).subject(after))?;
    let values = key.pose.iter().filter_map(|(c, &k)| prev.pose.get(c).map(|&p| (c.clone(), k + amount * (k - p)))).collect();
    let over_at = key.at.shifted(0.5 * settle);
    let settle_at = over_at.shifted(settle);
    let over_id = new_id(perf, format!("{after}.over"))?;
    let settle_id = new_id(perf, format!("{after}.settle"))?;
    let over = derived_key(over_id, over_at, PoseRole::Overshoot, values, key.interp.clone(), format!("overshoot of `{after}`"));
    let settled = derived_key(settle_id, settle_at, PoseRole::Settle, key.pose.clone(), key.interp.clone(), format!("settle of `{after}`"));
    Ok(vec![MotionOp::AddPose { source: source.to_string(), key: over }, MotionOp::AddPose { source: source.to_string(), key: settled }])
}

fn expand_hold(perf: &Performance, source: &str, pose: &str, seconds: f32, drift: f32, ease: &Ease) -> Result<Vec<MotionOp>> {
    if !(seconds.is_finite() && seconds > 0.0 && drift.is_finite()) {
        return Err(op_error("add_hold needs positive seconds and a finite drift"));
    }
    let src = source_ref!(perf, source, Poses, "pose");
    let (_, key, next) = neighbours(src, pose)?;
    if drift != 0.0 && next.is_none() {
        return Err(op_error(format!("pose `{pose}` has no next key to drift toward")).subject(pose));
    }
    let values = key
        .pose
        .iter()
        .map(|(c, &v)| {
            let n = next.and_then(|n| n.pose.get(c)).copied().unwrap_or(v);
            (c.clone(), v + drift * (n - v))
        })
        .collect();
    let id = new_id(perf, format!("{pose}.hold"))?;
    let hold = derived_key(id, key.at.shifted(seconds), PoseRole::Hold, values, key.interp.clone(), format!("hold of `{pose}`"));
    Ok(vec![
        MotionOp::AddPose { source: source.to_string(), key: hold },
        MotionOp::SetPoseInterp {
            source: source.to_string(),
            pose: pose.to_string(),
            interp: Some(Interp::Ease { ease: ease.clone() }),
            channel_interp: None,
            clear: Vec::new(),
        },
    ])
}

#[allow(clippy::too_many_arguments)]
fn expand_breakdown(
    perf: &Performance,
    source: &str,
    between: &[String; 2],
    at: &TimeRef,
    favour: f32,
    lead: f32,
    push: &BTreeMap<String, f32>,
) -> Result<Vec<MotionOp>> {
    if !(favour.is_finite() && lead.is_finite() && push.values().all(|v| v.is_finite())) {
        return Err(not_finite("add_breakdown favour, lead and push"));
    }
    let src = source_ref!(perf, source, Poses, "pose");
    let prev = pose_key(src, &between[0])?;
    let next = pose_key(src, &between[1])?;
    let values =
        prev.pose.iter().filter_map(|(c, &p)| next.pose.get(c).map(|&n| (c.clone(), p + favour * (n - p) + push.get(c).copied().unwrap_or(0.0)))).collect();
    let mut key = derived_key(
        new_id(perf, format!("{}.{}.bd", between[0], between[1]))?,
        at.clone(),
        PoseRole::Breakdown,
        values,
        prev.interp.clone(),
        format!("breakdown between `{}` and `{}`", between[0], between[1]),
    );
    if lead != 0.0 {
        key.offsets.insert("*:*".to_string(), lead);
    }
    Ok(vec![MotionOp::AddPose { source: source.to_string(), key }])
}

fn expand_offset_part(perf: &Performance, source: &str, channels: &[String], seconds: f32) -> Result<Vec<MotionOp>> {
    if !seconds.is_finite() {
        return Err(not_finite("offset_part seconds"));
    }
    if channels.is_empty() {
        return Err(op_error("offset_part needs at least one channel pattern"));
    }
    for p in channels {
        select::check_pattern(p).map_err(|m| op_error(m).subject(p.as_str()))?;
    }
    let src = source_ref!(perf, source, Poses, "pose");
    let mut ops = Vec::new();
    for k in &src.keys {
        let mut offsets = k.offsets.clone();
        for p in channels {
            offsets.insert(p.clone(), seconds);
        }
        if offsets != k.offsets {
            ops.push(MotionOp::SetPoseOffsets { source: source.to_string(), pose: k.id.clone(), offsets });
        }
    }
    Ok(ops)
}

/// The channel id with `left` and `right` swapped where they stand as whole name parts.
pub fn mirror_channel(channel: &str) -> String {
    let mut out = String::with_capacity(channel.len() + 1);
    let mut part = String::new();
    let flush = |part: &mut String, out: &mut String| {
        out.push_str(match part.as_str() {
            "left" => "right",
            "right" => "left",
            other => other,
        });
        part.clear();
    };
    for c in channel.chars() {
        if matches!(c, '.' | '/' | ':') {
            flush(&mut part, &mut out);
            out.push(c);
        } else {
            part.push(c);
        }
    }
    flush(&mut part, &mut out);
    out
}

fn expand_mirror(
    perf: &Performance,
    source: &str,
    pose: &str,
    new_id_arg: Option<&str>,
    at: Option<&TimeRef>,
    signs: Option<&BTreeMap<String, f32>>,
) -> Result<(Vec<MotionOp>, Vec<Diagnostic>)> {
    let src = source_ref!(perf, source, Poses, "pose");
    let key = pose_key(src, pose)?;
    let mut diagnostics = Vec::new();
    if signs.is_none() {
        diagnostics.push(
            Diagnostic::warning("motion.mirror_unsigned", format!("pose `{pose}` mirrored by name alone, every sign taken as +1"))
                .subject(format!("{source}/{pose}"))
                .hint("pass `signs` from the articulation's component mirror signs"),
        );
    }
    let sign = |c: &str| signs.and_then(|m| m.get(c)).copied().unwrap_or(1.0);
    let values: BTreeMap<String, f32> = key.pose.iter().map(|(c, &v)| (mirror_channel(c), sign(c) * v)).collect();
    let ops = match at {
        None => {
            if new_id_arg.is_some() {
                return Err(op_error("`new_id` needs `at`: without it mirror_pose mirrors in place").subject(pose));
            }
            let remove = key.pose.keys().filter(|c| !values.contains_key(*c)).cloned().collect();
            vec![set_values(source, pose, values, remove)]
        }
        Some(at) => {
            let id = new_id(perf, new_id_arg.map_or_else(|| format!("{pose}.mirror"), str::to_string))?;
            let mirrored = PoseKey {
                id,
                at: at.clone(),
                pose: values,
                channel_interp: key.channel_interp.iter().map(|(p, i)| (mirror_channel(p), i.clone())).collect(),
                offsets: key.offsets.iter().map(|(p, &o)| (mirror_channel(p), o)).collect(),
                goals: key.goals.iter().map(|g| PoseGoal { control_or_landmark: mirror_channel(&g.control_or_landmark), ..g.clone() }).collect(),
                note: format!("mirror of `{pose}`"),
                ..key.clone()
            };
            vec![MotionOp::AddPose { source: source.to_string(), key: mirrored }]
        }
    };
    Ok((ops, diagnostics))
}

fn expand_copy(perf: &Performance, source: &str, from: &str, to: &str, new_id_arg: Option<&str>, at: Option<&TimeRef>) -> Result<Vec<MotionOp>> {
    let src = source_ref!(perf, source, Poses, "pose");
    let a = pose_key(src, from)?;
    match (at, to.is_empty()) {
        (None, false) => {
            if new_id_arg.is_some() {
                return Err(op_error("`new_id` needs `at`: copying onto `to` creates no key").subject(from));
            }
            let b = pose_key(src, to)?;
            let remove = b.pose.keys().filter(|c| !a.pose.contains_key(*c)).cloned().collect();
            Ok(vec![set_values(source, to, a.pose.clone(), remove)])
        }
        (Some(at), true) => {
            let id = new_id(perf, new_id_arg.map_or_else(|| format!("{from}.copy"), str::to_string))?;
            let copy = PoseKey { id, at: at.clone(), note: format!("copy of `{from}`"), ..a.clone() };
            Ok(vec![MotionOp::AddPose { source: source.to_string(), key: copy }])
        }
        (Some(_), false) => Err(op_error("copy_pose takes `to` or `at`, not both").subject(from)),
        (None, true) => Err(op_error("copy_pose needs `to` (an existing key) or `at` (a new key)").subject(from)),
    }
}

fn expand_key_from_eval(perf: &Performance, ev: &dyn Evaluator, source: &str, at: &TimeRef, channels: &[String]) -> Result<Vec<MotionOp>> {
    let src = source_ref!(perf, source, Keys, "keys");
    let values = ev.channel_values_at(perf, at, channels)?;
    let mut ops = Vec::new();
    for (channel, value) in values {
        if !value.is_finite() {
            return Err(not_finite("an evaluated value").subject(channel));
        }
        let interp = src.tracks.get(&channel).and_then(|t| t.keys.iter().find(|k| k.at == *at)).map_or(Interp::Linear {}, |k| k.interp.clone());
        ops.push(MotionOp::SetKey { source: source.to_string(), channel, key: Key { at: at.clone(), value, interp } });
    }
    Ok(ops)
}

fn expand_realise_gesture(perf: &Performance, ev: &dyn Evaluator, source: &str) -> Result<Vec<MotionOp>> {
    let (li, gesture) = match perf.source(source) {
        Some((li, Source::Gesture(g))) => (li, g),
        Some(_) => return Err(op_error(format!("source `{source}` is not a gesture")).subject(source)),
        None => return Err(unknown("source", source)),
    };
    let layer = perf.layers[li].id.clone();
    let mut ops = vec![MotionOp::RemoveSource { source: source.to_string() }];
    for s in ev.gesture_expansion(perf, gesture)? {
        ops.push(MotionOp::AddSource { layer: layer.clone(), source: s });
    }
    Ok(ops)
}

fn expand_realise_attitude(perf: &Performance, ev: &dyn Evaluator, source: &str, pose: &str) -> Result<Vec<MotionOp>> {
    let src = source_ref!(perf, source, Poses, "pose");
    let key = pose_key(src, pose)?;
    let attitude: BTreeMap<String, f32> = key.pose.iter().filter(|(c, _)| c.starts_with("attitude:")).map(|(c, &v)| (c.clone(), v)).collect();
    let mut values: BTreeMap<String, f32> = attitude.keys().map(|c| (c.clone(), 0.0)).collect();
    for (c, d) in ev.attitude_expansion(&attitude)? {
        if c.starts_with("attitude:") {
            continue;
        }
        let v = key.pose.get(&c).copied().unwrap_or(0.0) + d;
        values.insert(c, v);
    }
    Ok(vec![set_values(source, pose, values, Vec::new())])
}

fn expand_bake_dynamic(perf: &Performance, ev: &dyn Evaluator, dynamic: &str, layer: &str) -> Result<Vec<MotionOp>> {
    let d = perf.dynamics.iter().find(|d| d.id == dynamic).ok_or_else(|| unknown("dynamic", dynamic))?;
    let fps = perf.timing.fps.unwrap_or(30.0);
    let tracks = ev.dynamic_keys(perf, d, fps)?;
    let new_layer = Layer {
        id: layer.to_string(),
        label: format!("baked {dynamic}"),
        mode: LayerMode::Add,
        level: d.level,
        mask: Vec::new(),
        weight: Track { keys: Vec::new(), extrapolate: Extrapolate::Hold },
        mute: false,
        style_exempt: Vec::new(),
        sources: Vec::new(),
    };
    let source = Source::Keys(KeySource { id: format!("{dynamic}.baked"), span: None, blend_in: 0.0, blend_out: 0.0, tracks });
    Ok(vec![
        MotionOp::AddLayer { layer: new_layer, above: None, below: None },
        MotionOp::AddSource { layer: layer.to_string(), source },
        MotionOp::RemoveDynamic { dynamic: dynamic.to_string() },
    ])
}
