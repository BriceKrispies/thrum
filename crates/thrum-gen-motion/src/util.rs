//! Serde defaults and small shared helpers.

use crate::time::{Anchor, Ease};
use thrum_gen_core::OntogenError;

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}
pub(crate) fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
pub(crate) fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}
pub(crate) fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}
pub(crate) fn is_one(v: &f32) -> bool {
    *v == 1.0
}
pub(crate) fn one() -> f32 {
    1.0
}
pub(crate) fn is_linear_ease(e: &Ease) -> bool {
    matches!(e, Ease::Linear {})
}
pub(crate) fn is_start(a: &Anchor) -> bool {
    *a == Anchor::Start
}

/// True for an element id: `[a-z][a-z0-9_.-]*`.
pub fn is_slug(s: &str) -> bool {
    let mut b = s.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_lowercase()) && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c))
}

/// An operation that names something the performance does not hold.
pub(crate) fn op_error(message: impl Into<String>) -> OntogenError {
    OntogenError::new("motion.op", message)
}
