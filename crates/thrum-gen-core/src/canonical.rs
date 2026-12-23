//! Canonical JSON serialization and content hashing.
//!
//! Canonical form: UTF-8, no insignificant whitespace, object keys sorted by
//! their UTF-8 bytes, numbers printed by `serde_json` (shortest round-trip
//! form), `null` members kept. The hash of a value is SHA-256 over those bytes,
//! written `sha256:<64 hex digits>`.

use crate::error::{OntogenError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;

/// `sha256:<hex>` digest of canonical bytes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct ContentHash(pub String);

impl ContentHash {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// Hex digits without the `sha256:` prefix.
    pub fn hex(&self) -> &str {
        self.0.strip_prefix("sha256:").unwrap_or(&self.0)
    }
    /// First `n` hex digits, for short identifiers.
    pub fn short(&self, n: usize) -> &str {
        let h = self.hex();
        &h[..n.min(h.len())]
    }
}
impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// SHA-256 of raw bytes.
pub fn hash_bytes(bytes: &[u8]) -> ContentHash {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(71);
    s.push_str("sha256:");
    for b in digest.iter() {
        s.push_str(&format!("{b:02x}"));
    }
    ContentHash(s)
}

/// Raw 32-byte SHA-256, for key derivation.
pub fn sha256_raw(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn write_value(v: &Value, out: &mut Vec<u8>) -> Result<()> {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    return Err(OntogenError::new("canonical.non_finite", "non-finite number in canonical data"));
                }
            }
            out.extend_from_slice(n.to_string().as_bytes());
        }
        Value::String(s) => out.extend_from_slice(serde_json::to_string(s)?.as_bytes()),
        Value::Array(a) => {
            out.push(b'[');
            for (i, item) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_value(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            out.push(b'{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(serde_json::to_string(k)?.as_bytes());
                out.push(b':');
                write_value(&m[*k], out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

/// Canonical bytes of a JSON value.
pub fn canonical_value_bytes(v: &Value) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(256);
    write_value(v, &mut out)?;
    Ok(out)
}

/// Canonical bytes of any serializable value.
pub fn canonical_bytes<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    canonical_value_bytes(&serde_json::to_value(v)?)
}

/// Content hash of any serializable value (hash of its canonical bytes).
pub fn content_hash<T: Serialize>(v: &T) -> Result<ContentHash> {
    Ok(hash_bytes(&canonical_bytes(v)?))
}

/// Pretty JSON with sorted keys, for files meant to be read and diffed.
pub fn pretty_json<T: Serialize>(v: &T) -> Result<String> {
    fn sort(v: Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut entries: Vec<(String, Value)> = m.into_iter().collect();
                entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
                Value::Object(entries.into_iter().map(|(k, v)| (k, sort(v))).collect())
            }
            Value::Array(a) => Value::Array(a.into_iter().map(sort).collect()),
            other => other,
        }
    }
    let mut s = serde_json::to_string_pretty(&sort(serde_json::to_value(v)?))?;
    s.push('\n');
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_order_and_whitespace_do_not_change_the_hash() {
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"y":[1,2,{"q":null,"p":0.5}],"x":"é\n"}}"#).unwrap();
        let b: Value = serde_json::from_str("{ \"a\": {\"x\":\"é\\n\", \"y\":[1,2,{\"p\":0.5,\"q\":null}]},\n \"b\": 1 }").unwrap();
        assert_eq!(content_hash(&a).unwrap(), content_hash(&b).unwrap());
        assert_eq!(String::from_utf8(canonical_bytes(&a).unwrap()).unwrap(), r#"{"a":{"x":"é\n","y":[1,2,{"p":0.5,"q":null}]},"b":1}"#);
    }
}
