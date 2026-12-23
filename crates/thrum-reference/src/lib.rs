//! Reference-image tooling for Thrum.
//!
//! A user supplies images of a desired creature. Callers render the current model and hand this
//! crate images and masks; it returns silhouette, proportion, region, landmark and colour
//! comparisons, diagnostic images, and bounded parameter fitting. Nothing here renders.

pub mod fit;
pub mod mask;
pub mod metrics;
pub mod set;
pub mod viz;

pub use fit::*;
pub use mask::*;
pub use metrics::*;
pub use set::*;
pub use viz::*;

/// Errors from loading, saving, validating and comparing reference data.
#[derive(Debug, thiserror::Error)]
pub enum ReferenceError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid reference data: {0}")]
    Invalid(String),
    #[error("size mismatch: expected {expected:?}, found {found:?}")]
    SizeMismatch { expected: (u32, u32), found: (u32, u32) },
    #[error("unknown view `{0}`")]
    UnknownView(String),
    #[error("unknown annotation `{0}`")]
    UnknownAnnotation(String),
}
