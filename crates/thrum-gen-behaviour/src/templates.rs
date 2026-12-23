//! The motion templates a repertoire references, pinned by the content hash of their canonical
//! JSON. `TemplateStore` and `template_hash` live in `thrum-gen-motion`; this module keeps the
//! behaviour crate paths.

pub use thrum_gen_motion::{template_hash, TemplateStore};
