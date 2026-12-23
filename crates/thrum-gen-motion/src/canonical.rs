//! Canonical JSON of motion documents (docs/motion-ir.md section 1.1).
//!
//! `thrum_gen_core::canonical` widens every `f32` to `f64` before printing, which turns an authored
//! `0.1` into `0.10000000149011612`. Motion documents are written in the document form of
//! `thrum_gen_core::revlog`: keys sorted, no whitespace, each `f32` in its shortest round-trip
//! form and negative zero (like every integral value) written as an integer.

use crate::ir::Performance;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use thrum_gen_core::revlog::{canonical_document_bytes, canonical_document_value, document_content_hash};
use thrum_gen_core::{ContentHash, OntogenError, Result};

/// The canonical JSON value of `v`.
pub fn canonical_value<T: Serialize>(v: &T) -> Result<Value> {
    canonical_document_value(v)
}

/// Canonical bytes of `v`.
pub fn canonical_bytes<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    canonical_document_bytes(v)
}

/// Canonical JSON text of `v`.
pub fn canonical_string<T: Serialize>(v: &T) -> Result<String> {
    String::from_utf8(canonical_bytes(v)?).map_err(|e| OntogenError::new("json.invalid", e.to_string()))
}

/// Content hash of the canonical bytes of `v`.
pub fn content_hash<T: Serialize>(v: &T) -> Result<ContentHash> {
    document_content_hash(v)
}

/// The resolved performance hash: what caches, compile keys and findings refer to.
pub fn resolved_hash(performance: &Performance) -> Result<ContentHash> {
    content_hash(performance)
}

/// Parse JSON text into a motion type; any shape error is `motion.schema`.
pub fn from_json<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| OntogenError::new("motion.schema", e.to_string()).hint("check field names and shapes against docs/motion-ir.md"))
}

/// Convert a JSON value into a motion type; any shape error is `motion.schema`.
pub fn from_value<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|e| OntogenError::new("motion.schema", e.to_string()).hint("check field names and shapes against docs/motion-ir.md"))
}
