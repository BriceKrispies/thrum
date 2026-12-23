//! The document: the graph, its defaults, style sheets and compatibility rules
//! (docs/performance-graph.md sections 1, 5.4 and 7).

use crate::node::Node;
use crate::posture::Posture;
use crate::relationship::Relationship;
use crate::selector::Selector;
use crate::util::{const_default, is_default};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_motion::Binding;

/// The schema string of a graph document.
pub const GRAPH_SCHEMA: &str = "ontogen.graph/1";

/// A creature's repertoire as one document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerformanceGraph {
    pub id: String,
    pub name: String,
    pub postures: Vec<Posture>,
    pub performances: Vec<Node>,
    pub relationships: Vec<Relationship>,
    /// Explicit exceptions to the compatibility derived from ownership (section 5.4).
    pub compatibility: Vec<CompatRule>,
    /// Named expressive styles (section 7).
    pub styles: BTreeMap<String, StyleSheet>,
    pub defaults: Defaults,
    /// The articulation signature the graph was authored against.
    pub binding: Binding,
}

impl PerformanceGraph {
    /// An empty graph with the default settings.
    pub fn new(id: &str, name: &str) -> PerformanceGraph {
        PerformanceGraph {
            id: id.to_string(),
            name: name.to_string(),
            postures: Vec::new(),
            performances: Vec::new(),
            relationships: Vec::new(),
            compatibility: Vec::new(),
            styles: BTreeMap::new(),
            defaults: Defaults::default(),
            binding: Binding::default(),
        }
    }
    pub fn posture(&self, id: &str) -> Option<&Posture> {
        self.postures.iter().find(|p| p.id == id)
    }
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.performances.iter().find(|n| n.id == id)
    }
    pub fn relationship(&self, id: &str) -> Option<&Relationship> {
        self.relationships.iter().find(|r| r.id == id)
    }
    /// Every rest id any posture defines, sorted.
    pub fn rest_ids(&self) -> Vec<String> {
        let mut v: Vec<String> = self.postures.iter().flat_map(|p| p.rests.iter().map(|r| r.id.clone())).collect();
        v.sort();
        v.dedup();
        v
    }
}

/// How synthesis may run (`docs/stage.md` section 5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SynthesisMode {
    /// Synthesise on demand.
    #[default]
    Allow,
    /// Only bridges already in the cache.
    Cached,
    /// No synthesis.
    Deny,
}

const_default! {
    (d_inertial_settle, is_inertial_settle, f32, 0.35),
    (d_max_finish, is_max_finish, f32, 0.35),
    (d_max_protect, is_max_protect, f32, 0.5),
    (d_true, is_true, bool, true),
    (d_reversal_dwell, is_reversal_dwell, f32, 0.25),
    (d_max_candidates, is_max_candidates, u32, 8),
    (d_free_lift, is_free_lift, f32, 0.12),
    (d_fold_ratio, is_fold_ratio, f32, 0.55),
    (d_resume_depth, is_resume_depth, u32, 2),
}

/// Settings the graph carries (section 1.2). Every field may be omitted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    /// Time for an inertial offset to decay to 1 %.
    #[serde(default = "d_inertial_settle", skip_serializing_if = "is_inertial_settle")]
    pub inertial_settle_s: f32,
    /// Longest a `finish` region may take.
    #[serde(default = "d_max_finish", skip_serializing_if = "is_max_finish")]
    pub max_finish_s: f32,
    /// Longest a `protect` region may take.
    #[serde(default = "d_max_protect", skip_serializing_if = "is_max_protect")]
    pub max_protect_s: f32,
    /// Species style defaults (section 7).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub style: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub synthesis: SynthesisMode,
    /// Allow the generic reconfiguration (relationships 5.4).
    #[serde(default = "d_true", skip_serializing_if = "is_true")]
    pub generic: bool,
    /// A relationship id (from `*`) used as the recovery mechanism.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
    #[serde(default = "d_reversal_dwell", skip_serializing_if = "is_reversal_dwell")]
    pub reversal_dwell_s: f32,
    /// Candidates synthesised per resolution (reactions: 1).
    #[serde(default = "d_max_candidates", skip_serializing_if = "is_max_candidates")]
    pub max_candidates: u32,
    /// Clearance of a free support with no pose of its own.
    #[serde(default = "d_free_lift", skip_serializing_if = "is_free_lift")]
    pub free_lift_len: f32,
    /// A support below this reach ratio cannot bear load.
    #[serde(default = "d_fold_ratio", skip_serializing_if = "is_fold_ratio")]
    pub fold_ratio: f32,
    /// Resume records kept (section 4.3).
    #[serde(default = "d_resume_depth", skip_serializing_if = "is_resume_depth")]
    pub resume_depth: u32,
    /// `graph.claim_coverage` is an error.
    #[serde(default, skip_serializing_if = "is_default")]
    pub strict_claims: bool,
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            inertial_settle_s: d_inertial_settle(),
            max_finish_s: d_max_finish(),
            max_protect_s: d_max_protect(),
            style: BTreeMap::new(),
            synthesis: SynthesisMode::Allow,
            generic: true,
            recovery: None,
            reversal_dwell_s: d_reversal_dwell(),
            max_candidates: d_max_candidates(),
            free_lift_len: d_free_lift(),
            fold_ratio: d_fold_ratio(),
            resume_depth: d_resume_depth(),
            strict_claims: false,
        }
    }
}

/// How a compatibility rule adjusts the derived verdict (section 5.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatVerdict {
    /// Every conflict between the two becomes `Compatible`.
    Allow,
    /// The two are `Exclusive`.
    Forbid,
    /// The lower one yields.
    Suspend,
}

/// An exception to ownership: art or anatomy requires a verdict the claims do not give. The
/// selectors select performances (a node id with `*` wildcards, `family:` of the node, `*`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompatRule {
    pub a: Selector,
    pub b: Selector,
    pub verdict: CompatVerdict,
    pub reason: String,
}

/// A named expressive style (section 7).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StyleSheet {
    pub values: BTreeMap<String, f32>,
    pub when: Vec<StyleCondition>,
    pub notes: String,
}

/// When a style sheet applies, and how strongly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StyleCondition {
    Emotion { name: String, min: f32 },
    Manner { key: String, min: f32 },
    Axis { name: String, range: [f32; 2] },
    Effect { name: String, min: f32 },
    Always {},
}
