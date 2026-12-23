//! Thrum live-reload machinery: a transactional revision store, an artifact dependency
//! graph, a debounced file watcher and a reload event log.
//!
//! Nothing here renders or simulates. The only creature-specific piece is the fixed
//! artifact graph returned by [`creature_graph`].

pub mod deps;
pub mod log;
pub mod revision;
pub mod watch;

pub use deps::{creature_graph, DepGraph, Invalidation};
pub use log::{ReloadEvent, ReloadLog, ReloadStatus};
pub use revision::{Proposal, Rejected, Revision, RevisionInfo, RevisionStore};
pub use watch::{ChangeKind, FileChange, Watcher};

#[derive(Debug, thiserror::Error)]
pub enum LiveError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("file watcher error: {0}")]
    Notify(#[from] notify::Error),
    #[error("unknown revision `{0}`")]
    UnknownRevision(String),
    #[error("unknown node `{0}`")]
    UnknownNode(String),
    #[error("duplicate node `{0}`")]
    DuplicateNode(String),
    #[error("invalid: {0}")]
    Invalid(String),
}
