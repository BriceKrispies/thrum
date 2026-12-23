//! Serde helpers and small shared functions.

use serde::{Deserialize, Deserializer, Serializer};

/// True when `v` equals its type's default; the serde `skip_serializing_if` of plain defaults.
pub(crate) fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// A serde default function and its `skip_serializing_if` counterpart for a constant default.
macro_rules! const_default {
    ($(($get:ident, $is:ident, $ty:ty, $v:expr)),* $(,)?) => {
        $(
            pub(crate) fn $get() -> $ty { $v }
            pub(crate) fn $is(v: &$ty) -> bool { *v == $v }
        )*
    };
}
pub(crate) use const_default;

/// Deserialises `Option<Option<T>>` so that a present `null` is `Some(None)` and an absent field
/// (with `#[serde(default)]`) is `None`.
pub(crate) fn double_option<'de, D, T>(d: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::deserialize(d)?))
}

/// `f32` in which positive infinity is written as JSON `null` (JSON has no infinity).
pub(crate) mod inf_f32 {
    use super::*;

    pub fn serialize<S: Serializer>(v: &f32, s: S) -> std::result::Result<S::Ok, S::Error> {
        if v.is_infinite() && *v > 0.0 {
            s.serialize_none()
        } else {
            s.serialize_f32(*v)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<f32, D::Error> {
        Ok(Option::<f32>::deserialize(d)?.unwrap_or(f32::INFINITY))
    }
}

/// True for an element id of the graph: `[a-z0-9_-]+` (docs/performance-graph.md, conventions).
pub fn is_graph_slug(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

/// `*` matches any run of characters; everything else matches itself.
pub(crate) fn glob(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}
