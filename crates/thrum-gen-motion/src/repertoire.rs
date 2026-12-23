//! Repertoires (`ontogen.repertoire/1`, docs/performer.md section 3): the capabilities a
//! performer selects from, as data, with structural validation (section 12).
//!
//! `Posture` and the body's motion state are named here as well: this crate depends only on
//! `thrum-gen-core`, and preconditions and effects are part of the repertoire's data.

use crate::ir::Requirement;
use crate::select::check_pattern;
use crate::template::{check_template, template_beats, MotionTemplate};
use crate::util::{is_false, is_one, is_slug, is_zero, is_zero_i32, one};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thrum_gen_core::Diagnostic;

pub const REPERTOIRE_SCHEMA: &str = "ontogen.repertoire/1";

fn default_latency() -> f32 {
    0.25
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repertoire {
    pub schema: String,
    pub id: String,
    /// Order is not semantic; ids are unique.
    pub capabilities: Vec<Capability>,
    pub defaults: RepertoireDefaults,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepertoireDefaults {
    /// Seconds.
    pub blend_in: f32,
    /// Seconds.
    #[serde(default = "default_latency")]
    pub max_latency: f32,
}

fn is_body(s: &Slot) -> bool {
    *s == Slot::Body
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub id: String,
    /// Intention kinds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub serves: Vec<String>,
    #[serde(default, skip_serializing_if = "is_body")]
    pub slot: Slot,
    /// Channel patterns; required for non-body slots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask: Vec<String>,
    /// Body slot only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub bridge: bool,
    /// A motion template.
    pub performance: PerformanceRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<Variant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub binds: Vec<Bind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Requirement>,
    /// Body slot only.
    #[serde(default, skip_serializing_if = "Precondition::is_empty")]
    pub pre: Precondition,
    /// Body slot only.
    #[serde(default, skip_serializing_if = "Effects::is_empty")]
    pub effects: Effects,
    pub interrupt: Interrupt,
    pub phases: Phases,
    pub reached: ReachedWhen,
    #[serde(default, skip_serializing_if = "is_false")]
    pub protect: bool,
    /// Seconds, overrides the repertoire default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_latency: Option<f32>,
    /// Higher wins.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub priority: i32,
    /// Seconds, overrides the repertoire default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_in: Option<f32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    #[default]
    Body,
    Attention,
    Expression,
    Reflex,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PerformanceRef {
    Inline {
        template: Box<MotionTemplate>,
    },
    /// A template file pinned by the content hash of its canonical JSON.
    File {
        path: String,
        hash: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    pub performance: PerformanceRef,
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bind {
    pub from: BindSource,
    pub to: BindTarget,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clamp: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BindSource {
    Manner {
        key: String,
        default: f32,
    },
    /// Metres from the start state's root to the target.
    DistanceToTarget {},
    /// Degrees, signed, relative to the start heading.
    BearingToTarget {},
    /// The intention's target itself.
    Target {},
    Constant {
        value: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BindTarget {
    Param { name: String },
    Slot { name: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Posture {
    Standing,
    Sitting,
    Lying,
}

/// Whether the body is travelling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionState {
    Still,
    Moving,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Precondition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posture: Option<Vec<Posture>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<MotionState>,
}

impl Precondition {
    pub fn is_empty(&self) -> bool {
        self.posture.is_none() && self.motion.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Effects {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posture: Option<Posture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<MotionState>,
}

impl Effects {
    pub fn is_empty(&self) -> bool {
        self.posture.is_none() && self.motion.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interrupt {
    pub at: InterruptAt,
    pub exit: ExitMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InterruptAt {
    Always {},
    Never {},
    FromBeat { beat: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExitMode {
    Play {},
    /// `factor` in `0.1..1`.
    Shorten {
        factor: f32,
    },
    Skip {},
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Phases {
    /// Beat ids, in order, played once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entry: Vec<String>,
    /// A looping sequence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hold: Vec<String>,
    /// Played once on a normal or shortened leave.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit: Vec<String>,
    /// How a hold ends; `None` = released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<HoldUntil>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HoldUntil {
    Released {},
    Reached {},
    DurationS { seconds: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReachedWhen {
    AtTarget { within_len: f32 },
    PhaseDone { beat: String },
    Immediately {},
}

/// The parameters, slots and beats a template declares, for checking binds and phases.
struct TemplateFacts {
    params: BTreeSet<String>,
    slots: BTreeSet<String>,
    beats: Vec<String>,
}

fn facts(t: &MotionTemplate) -> TemplateFacts {
    TemplateFacts { params: t.params.keys().cloned().collect(), slots: t.slots.iter().map(|s| s.name.clone()).collect(), beats: template_beats(t) }
}

/// Check a repertoire's data and structure without a creature. Templates referenced inline are
/// checked; checks that need a file template (parameters, slots, beats) are made by
/// [`validate_repertoire_with`].
pub fn validate_repertoire(rep: &Repertoire) -> Vec<Diagnostic> {
    validate_impl(rep, None)
}

/// [`validate_repertoire`] with a resolver for file templates. `resolve(path, hash)` returns the
/// template when the file exists and its canonical hash equals `hash`; `None` is
/// `repertoire.performance`.
pub fn validate_repertoire_with(rep: &Repertoire, resolve: &dyn Fn(&str, &str) -> Option<MotionTemplate>) -> Vec<Diagnostic> {
    validate_impl(rep, Some(resolve))
}

/// Finds a file template by path and pinned hash.
pub type TemplateResolver<'a> = &'a dyn Fn(&str, &str) -> Option<MotionTemplate>;

fn validate_impl(rep: &Repertoire, resolve: Option<TemplateResolver<'_>>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut err = |code: &str, subject: &str, message: String| out.push(Diagnostic::error(code, message).subject(subject));
    if rep.schema != REPERTOIRE_SCHEMA {
        err("repertoire.schema", &rep.id, format!("schema `{}` is not `{REPERTOIRE_SCHEMA}`", rep.schema));
    }
    if !(rep.defaults.max_latency.is_finite() && rep.defaults.max_latency > 0.0) {
        err("repertoire.latency", &rep.id, "the default max_latency must be positive".into());
    }
    let file_check = |path: &str, hash: &str| resolve.and_then(|r| r(path, hash));
    let mut ids = BTreeSet::new();
    for cap in &rep.capabilities {
        let id = cap.id.as_str();
        if !is_slug(id) || !ids.insert(id) {
            err("repertoire.id", id, format!("capability id `{id}` is malformed or used twice"));
        }
        for kind in &cap.serves {
            if !is_slug(kind) {
                err("repertoire.kind", id, format!("`{kind}` is not an intention kind"));
            }
        }
        let template = match &cap.performance {
            PerformanceRef::Inline { template } => {
                if let Err(e) = check_template(template) {
                    err("repertoire.performance", id, format!("the inline template is invalid: [{}] {}", e.code, e.message));
                }
                Some(facts(template))
            }
            PerformanceRef::File { path, hash } => {
                let t = file_check(path, hash);
                match &t {
                    Some(t) => {
                        if let Err(e) = check_template(t) {
                            err("repertoire.performance", id, format!("template `{path}` is invalid: [{}] {}", e.code, e.message));
                        }
                    }
                    None if resolve.is_some() => err("repertoire.performance", id, format!("template `{path}` does not resolve or its hash differs")),
                    None => {}
                }
                t.as_ref().map(facts)
            }
        };
        if let Some(f) = &template {
            for b in &cap.binds {
                match &b.to {
                    BindTarget::Param { name } if !f.params.contains(name) => {
                        err("repertoire.param", id, format!("bind to undeclared parameter `{name}`"));
                    }
                    BindTarget::Slot { name } if !f.slots.contains(name) => {
                        err("repertoire.target", id, format!("bind to unknown target slot `{name}`"));
                    }
                    _ => {}
                }
            }
            for slot in &f.slots {
                let bound = cap.binds.iter().any(|b| matches!(&b.to, BindTarget::Slot { name } if name == slot));
                if !bound {
                    err("repertoire.target", id, format!("template slot `{slot}` is left unbound"));
                }
            }
            let phased: Vec<&String> = cap.phases.entry.iter().chain(&cap.phases.hold).chain(&cap.phases.exit).collect();
            let mut seen = BTreeSet::new();
            for b in &phased {
                if !f.beats.contains(b) {
                    err("repertoire.beat", id, format!("phase beat `{b}` is not a beat of the template"));
                } else if !seen.insert(b.as_str()) {
                    err("repertoire.beat", id, format!("beat `{b}` is in more than one phase place"));
                }
            }
            for b in &f.beats {
                if !seen.contains(b.as_str()) {
                    err("repertoire.beat", id, format!("template beat `{b}` is in no phase"));
                }
            }
            let named = [
                match &cap.interrupt.at {
                    InterruptAt::FromBeat { beat } => Some(beat),
                    _ => None,
                },
                match &cap.reached {
                    ReachedWhen::PhaseDone { beat } => Some(beat),
                    _ => None,
                },
            ];
            for b in named.into_iter().flatten() {
                if !f.beats.contains(b) {
                    err("repertoire.beat", id, format!("`{b}` is not a beat of the template"));
                }
            }
            for v in &cap.variants {
                let vf = match &v.performance {
                    PerformanceRef::Inline { template } => Some(facts(template)),
                    PerformanceRef::File { path, hash } => file_check(path, hash).as_ref().map(facts),
                };
                if let Some(vf) = vf {
                    if vf.params != f.params || vf.slots != f.slots || vf.beats != f.beats {
                        err("repertoire.variant", id, "a variant differs from the performance in parameters, slots or beats".into());
                    }
                }
            }
        }
        for b in &cap.binds {
            if !(b.scale.is_finite() && b.offset.is_finite()) {
                err("repertoire.param", id, "a bind scale or offset is not finite".into());
            }
        }
        if !cap.variants.is_empty() {
            let weights: Vec<f32> = cap.variants.iter().map(|v| v.weight).collect();
            if weights.iter().any(|w| !(w.is_finite() && *w >= 0.0)) || weights.iter().all(|w| *w == 0.0) {
                err("repertoire.variant", id, "variant weights must be non-negative and not all zero".into());
            }
        }
        let body = cap.slot == Slot::Body;
        if !body && (cap.bridge || !cap.pre.is_empty() || !cap.effects.is_empty()) {
            err("repertoire.slot", id, "only body capabilities declare `pre`, `effects` or `bridge`".into());
        }
        if cap.bridge && (!body || cap.effects.is_empty() || bridge_is_identity(&cap.pre, &cap.effects)) {
            err("repertoire.bridge", id, "a bridge must be a body capability whose effects change its precondition".into());
        }
        if !body {
            if cap.mask.is_empty() {
                err("repertoire.mask", id, "a non-body capability needs a mask".into());
            }
            for p in &cap.mask {
                if let Err(m) = check_pattern(p) {
                    err("repertoire.mask", id, m);
                }
            }
        }
        // Effects change posture unless they restate the only posture the precondition allows.
        let changes_posture = cap.effects.posture.is_some_and(|p| cap.pre.posture.as_deref() != Some(&[p][..]));
        if changes_posture && !cap.protect {
            err("repertoire.protect_effect", id, "a capability whose effects change posture must be `protect`".into());
        }
        match &cap.reached {
            ReachedWhen::AtTarget { within_len } if !(within_len.is_finite() && *within_len > 0.0) => {
                err("repertoire.reached", id, "`within_len` must be positive".into());
            }
            _ => {}
        }
        if let Some(HoldUntil::DurationS { seconds }) = &cap.phases.until {
            if cap.phases.hold.is_empty() || !(seconds.is_finite() && *seconds > 0.0) {
                err("repertoire.hold", id, "`duration_s` needs hold beats and positive seconds".into());
            }
        }
        if cap.max_latency.is_some_and(|l| !(l.is_finite() && l > 0.0)) {
            err("repertoire.latency", id, "`max_latency` must be positive".into());
        }
        if let ExitMode::Shorten { factor } = cap.interrupt.exit {
            if !(0.1..=1.0).contains(&factor) {
                err("repertoire.exit", id, format!("shorten factor {factor} is outside 0.1..1"));
            }
        }
    }
    out
}

/// True when the effects only restate the precondition (a bridge that changes nothing).
fn bridge_is_identity(pre: &Precondition, effects: &Effects) -> bool {
    let posture_same = match (&pre.posture, effects.posture) {
        (Some(list), Some(p)) => list.len() == 1 && list[0] == p,
        (None, None) => true,
        _ => false,
    };
    posture_same && pre.motion == effects.motion
}
