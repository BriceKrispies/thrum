//! Pose libraries (`ontogen.pose/1`, docs/motion-ir.md section 1): named poses in channel units
//! for `apply_pose`.

use crate::util::is_slug;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::Diagnostic;

pub const POSE_SCHEMA: &str = "ontogen.pose/1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseLibrary {
    pub schema: String,
    pub id: String,
    pub poses: BTreeMap<String, NamedPose>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedPose {
    /// Channel id -> value.
    pub values: BTreeMap<String, f32>,
    pub doc: String,
}

impl PoseLibrary {
    /// The values of pose `name`, as `apply_pose` carries them.
    pub fn pose(&self, name: &str) -> Option<&BTreeMap<String, f32>> {
        self.poses.get(name).map(|p| &p.values)
    }
}

/// Schema string (`motion.schema`), ids (`motion.id`) and finite values (`motion.track`).
pub fn validate_pose_library(lib: &PoseLibrary) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if lib.schema != POSE_SCHEMA {
        out.push(Diagnostic::error("motion.schema", format!("schema `{}` is not `{POSE_SCHEMA}`", lib.schema)));
    }
    if !is_slug(&lib.id) {
        out.push(Diagnostic::error("motion.id", format!("pose library id `{}` is malformed", lib.id)).subject(lib.id.as_str()));
    }
    for (name, pose) in &lib.poses {
        if !is_slug(name) {
            out.push(Diagnostic::error("motion.id", format!("pose name `{name}` is malformed")).subject(name.as_str()));
        }
        if pose.values.values().any(|v| !v.is_finite()) {
            out.push(Diagnostic::error("motion.track", format!("pose `{name}` holds a non-finite value")).subject(name.as_str()));
        }
    }
    out
}
