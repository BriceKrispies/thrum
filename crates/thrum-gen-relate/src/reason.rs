//! Why a posture or a bridge cannot be had on a body (docs/motion-relationships.md section 5).

use serde::{Deserialize, Serialize};
use thrum_gen_graph::GraphOp;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonKind {
    CapabilityMissing,
    RestNotTouching,
    RestPenetrating,
    ReachExceeded,
    ReachBelowMin,
    BandViolated,
    Unbalanced,
    BalanceMargin,
    MinPlanted,
    GateFailed,
    GuaranteeFailed,
    SkipUnsound,
    FoldLoaded,
    SlipExceeded,
    IkUnstable,
    ContinuityFailed,
    ValidationFailed,
    Unsupported,
}

/// What would close a gap: text and, where one graph op expresses it, the op.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Remedy {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<GraphOp>,
}

/// One unmet constraint with the shortfall left after the best attempt, in reference lengths.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reason {
    pub element: String,
    pub kind: ReasonKind,
    pub shortfall_len: f32,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remedies: Vec<Remedy>,
}

impl Reason {
    pub fn new(element: impl Into<String>, kind: ReasonKind, shortfall_len: f32, detail: impl Into<String>) -> Reason {
        Reason { element: element.into(), kind, shortfall_len, detail: detail.into(), remedies: Vec::new() }
    }
    pub fn remedy(mut self, text: impl Into<String>) -> Reason {
        self.remedies.push(Remedy { text: text.into(), op: None });
        self
    }
}
