//! The evidence manifest (docs/observatory.md section 2): one entry per image a command
//! produces, with content-derived ids, so a judgement can cite an image and a number.

use crate::util::short_hash;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestImage {
    pub id: String,
    pub path: String,
    pub png_hash: String,
    /// The view, fit and heading used.
    pub camera: Value,
    pub times: Vec<f32>,
    pub pass: String,
    pub overlays: Vec<String>,
    pub numbers: BTreeMap<String, f32>,
}

/// Serialised as a plain array.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EvidenceManifest(pub Vec<ManifestImage>);

impl EvidenceManifest {
    /// Every image id listed.
    pub fn ids(&self) -> BTreeSet<String> {
        self.0.iter().map(|i| i.id.clone()).collect()
    }
    pub fn image(&self, id: &str) -> Option<&ManifestImage> {
        self.0.iter().find(|i| i.id == id)
    }
    pub fn push(&mut self, image: ManifestImage) {
        self.0.push(image);
    }
}

/// `img-` + 8 hex digits derived from the command, its resolved arguments, the compile key and
/// the pass; never from pixels, so it is the same on every adapter.
pub fn image_id(command: &str, arguments: &Value, compile_key: &str, pass: &str) -> String {
    format!("img-{}", short_hash(&serde_json::json!({ "command": command, "arguments": arguments, "compile_key": compile_key, "pass": pass }), 8))
}
