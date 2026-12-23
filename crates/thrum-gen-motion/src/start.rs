//! The start state of a performance (docs/motion-ir.md section 2.1): where the body is and how it
//! is moving when the performance begins, so a performance can continue from any captured state.

use crate::ir::Placement;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// The opening state of a performance: the control state (values and rates after layers, style,
/// drivers and attitude expansion), the root and its motion, each support and the clocks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartStateDoc {
    /// Channel id to value.
    pub channels: BTreeMap<String, f32>,
    /// Channel id to rate, units per second; absent channels are at rest.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rates: BTreeMap<String, f32>,
    /// World position (`position[1]` the root's world height) and heading.
    pub root: Placement,
    /// World root velocity, m/s.
    #[serde(default)]
    pub root_velocity: [f32; 3],
    /// Heading rate, degrees per second.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub yaw_rate_deg: f32,
    /// Supports not listed are planted at their rest places.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supports: Vec<SupportStartDoc>,
    /// The gait the body is in, when it is in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gait: Option<GaitClocks>,
    /// Named clocks (activity phases), seconds.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clocks: BTreeMap<String, f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportStartDoc {
    /// A support effector id.
    pub support: String,
    pub state: SupportStateDoc,
}

/// The contact state of one support.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SupportStateDoc {
    /// On the ground, bearing weight.
    Planted { position: [f32; 3] },
    /// On the ground and held without slip, not bearing weight.
    Resting { position: [f32; 3] },
    /// In a swing from `from` to `to`, `progress` `0..1` along it; `lift` (metres) and
    /// `duration` (seconds) describe the swing, 0 for the defaults.
    Swinging {
        from: [f32; 3],
        to: [f32; 3],
        progress: f32,
        #[serde(default, skip_serializing_if = "is_zero")]
        lift: f32,
        #[serde(default, skip_serializing_if = "is_zero")]
        duration: f32,
    },
    /// In the air, not in a swing.
    Free { position: [f32; 3] },
}

/// The phase clocks of a gait.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GaitClocks {
    pub mode: String,
    /// Support to phase, cycles.
    pub clocks: BTreeMap<String, f32>,
}

impl StartStateDoc {
    /// Structural problems: non-finite numbers, progress outside `0..=1`, negative lift or
    /// duration, a support listed twice.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let fin = |v: &[f32]| v.iter().all(|x| x.is_finite());
        if !self.channels.values().chain(self.rates.values()).all(|v| v.is_finite()) {
            out.push("a channel value or rate is not finite".into());
        }
        if !fin(&self.root.position) || !self.root.heading_deg.is_finite() || !fin(&self.root_velocity) || !self.yaw_rate_deg.is_finite() {
            out.push("the root is not finite".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for s in &self.supports {
            if !seen.insert(s.support.as_str()) {
                out.push(format!("support `{}` is listed twice", s.support));
            }
            let ok = match &s.state {
                SupportStateDoc::Planted { position } | SupportStateDoc::Resting { position } | SupportStateDoc::Free { position } => fin(position),
                SupportStateDoc::Swinging { from, to, progress, lift, duration } => {
                    fin(from) && fin(to) && (0.0..=1.0).contains(progress) && *lift >= 0.0 && *duration >= 0.0
                }
            };
            if !ok {
                out.push(format!("support `{}` has an invalid state", s.support));
            }
        }
        out
    }
}
