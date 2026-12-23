//! Conditions over a measured state (docs/performance-graph.md section 4.5).

use crate::selector::Selector;
use serde::{Deserialize, Serialize};

/// A predicate over the physical state or the effective style.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphCondition {
    /// The effector can reach the landmark.
    Reach {
        effector: String,
        landmark: String,
        within_len: f32,
        at: ReachMoment,
    },
    /// At least `min` selected supports are planted.
    Planted {
        select: Selector,
        min: u32,
    },
    /// All selected supports are free.
    Free {
        select: Selector,
    },
    /// At least `min` selected supports or rests rest, touching without load.
    Resting {
        select: Selector,
        min: u32,
    },
    /// The centre of mass is inside the support by a margin.
    Stable {
        margin_len: f32,
    },
    /// Root speed at most this, L/s.
    Still {
        max_speed: f32,
    },
    /// Root speed inside a band, L/s.
    Moving {
        speed: [f32; 2],
    },
    /// Largest landmark speed at most this, L/s (`Measured.settling`).
    Settled {
        max_speed: f32,
    },
    Body {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pitch_deg: Option<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roll_deg: Option<[f32; 2]>,
    },
    /// Each selected support is within `within_len` of where posture `of` (or `destination`) places it.
    SupportAt {
        select: Selector,
        of: Selector,
        within_len: f32,
    },
    /// Each selected support load share is inside a band.
    Loaded {
        select: Selector,
        load: [f32; 2],
    },
    /// The best inside match is selected.
    Posture {
        select: Selector,
    },
    /// An effective style value is inside a range.
    Style {
        key: String,
        range: [f32; 2],
    },
    /// A scene target is bound.
    Target {
        slot: String,
    },
    /// The body has `min` controls of the group (docs/articulation.md section 7).
    Capability {
        group: String,
        min: u32,
    },
    Not {
        condition: Box<GraphCondition>,
    },
}

/// When a `Reach` condition is evaluated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReachMoment {
    /// Against the measured state.
    Now {},
    /// Against the state the accommodating bridge would arrive in.
    AfterAccommodation {},
    /// Against the template planned state at the start of that beat.
    Beat { beat: String },
}

impl GraphCondition {
    /// The kind tag as written in JSON.
    pub fn kind(&self) -> &'static str {
        match self {
            GraphCondition::Reach { .. } => "reach",
            GraphCondition::Planted { .. } => "planted",
            GraphCondition::Free { .. } => "free",
            GraphCondition::Resting { .. } => "resting",
            GraphCondition::Stable { .. } => "stable",
            GraphCondition::Still { .. } => "still",
            GraphCondition::Moving { .. } => "moving",
            GraphCondition::Settled { .. } => "settled",
            GraphCondition::Body { .. } => "body",
            GraphCondition::SupportAt { .. } => "support_at",
            GraphCondition::Loaded { .. } => "loaded",
            GraphCondition::Posture { .. } => "posture",
            GraphCondition::Style { .. } => "style",
            GraphCondition::Target { .. } => "target",
            GraphCondition::Capability { .. } => "capability",
            GraphCondition::Not { .. } => "not",
        }
    }

    /// True when the condition needs no body: `Style` and `Not` of such (a phase `gate`).
    pub fn is_style_only(&self) -> bool {
        match self {
            GraphCondition::Style { .. } => true,
            GraphCondition::Not { condition } => condition.is_style_only(),
            _ => false,
        }
    }

    /// Every selector the condition holds, with the domain it sits in.
    pub fn selectors(&self) -> Vec<(&Selector, ConditionField)> {
        match self {
            GraphCondition::Planted { select, .. } | GraphCondition::Free { select } | GraphCondition::Loaded { select, .. } => {
                vec![(select, ConditionField::Supports)]
            }
            GraphCondition::Resting { select, .. } => vec![(select, ConditionField::Contacts)],
            GraphCondition::SupportAt { select, of, .. } => {
                vec![(select, ConditionField::Supports), (of, ConditionField::PostureOrDestination)]
            }
            GraphCondition::Posture { select } => vec![(select, ConditionField::Postures)],
            GraphCondition::Not { condition } => condition.selectors(),
            _ => Vec::new(),
        }
    }
}

/// What a selector inside a condition selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionField {
    Supports,
    Contacts,
    Postures,
    PostureOrDestination,
}
