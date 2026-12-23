//! Debounced file watcher built on `notify`. Events are coalesced per path and reported
//! only once the path has been quiet for the debounce interval.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use notify::event::{CreateKind, RemoveKind};
use notify::{Event, EventKind, RecursiveMode, Watcher as _};
use serde::Serialize;

use crate::LiveError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ChangeKind {
    Created,
    Modified,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileChange {
    pub path: PathBuf,
    pub kind: ChangeKind,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    kind: ChangeKind,
    last: Instant,
}

pub struct Watcher {
    inner: notify::RecommendedWatcher,
    events: Receiver<notify::Result<Event>>,
    debounce: Duration,
    pending: BTreeMap<PathBuf, Pending>,
}

impl Watcher {
    pub fn new(debounce: Duration) -> Result<Self, LiveError> {
        let (tx, events) = mpsc::channel::<notify::Result<Event>>();
        let inner = notify::recommended_watcher(tx)?;
        Ok(Self { inner, events, debounce, pending: BTreeMap::new() })
    }

    pub fn watch(&mut self, path: &Path, recursive: bool) -> Result<(), LiveError> {
        let mode = if recursive { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
        self.inner.watch(path, mode)?;
        Ok(())
    }

    /// Non-blocking. Returns the changes whose most recent event is at least the debounce
    /// interval old, sorted by path. Changes still inside the interval stay pending.
    pub fn poll(&mut self) -> Vec<FileChange> {
        let now = Instant::now();
        while let Ok(message) = self.events.try_recv() {
            match message {
                Ok(event) => self.absorb(&event, now),
                Err(err) => tracing::warn!(error = %err, "file watch error"),
            }
        }
        let ready: Vec<PathBuf> =
            self.pending.iter().filter(|(_, p)| now.saturating_duration_since(p.last) >= self.debounce).map(|(path, _)| path.clone()).collect();
        let mut changes = Vec::with_capacity(ready.len());
        for path in ready {
            if let Some(pending) = self.pending.remove(&path) {
                let kind = reconcile(pending.kind, path.exists());
                changes.push(FileChange { path, kind });
            }
        }
        changes
    }

    fn absorb(&mut self, event: &Event, now: Instant) {
        let Some(kind) = classify(&event.kind) else {
            return;
        };
        for path in &event.paths {
            if is_ignored(path) {
                continue;
            }
            if kind != ChangeKind::Removed && path.is_dir() {
                continue;
            }
            self.record(path.clone(), kind, now);
        }
    }

    /// Latest kind wins, except that a file created and then modified stays created.
    fn record(&mut self, path: PathBuf, kind: ChangeKind, now: Instant) {
        match self.pending.get_mut(&path) {
            Some(pending) => {
                if !(pending.kind == ChangeKind::Created && kind == ChangeKind::Modified) {
                    pending.kind = kind;
                }
                pending.last = now;
            }
            None => {
                self.pending.insert(path, Pending { kind, last: now });
            }
        }
    }
}

/// Maps a notify event kind to a change. `None` for events that do not change content
/// (access) and for folder events, which are not reported.
fn classify(kind: &EventKind) -> Option<ChangeKind> {
    match kind {
        EventKind::Access(_) => None,
        EventKind::Create(CreateKind::Folder) => None,
        EventKind::Create(_) => Some(ChangeKind::Created),
        EventKind::Modify(_) => Some(ChangeKind::Modified),
        EventKind::Remove(RemoveKind::Folder) => None,
        EventKind::Remove(_) => Some(ChangeKind::Removed),
        EventKind::Any | EventKind::Other => Some(ChangeKind::Modified),
    }
}

/// Editors that save through temp files and renames produce a burst of events whose
/// final state is what matters, so the kind is checked against the file system.
fn reconcile(kind: ChangeKind, exists: bool) -> ChangeKind {
    match (kind, exists) {
        (ChangeKind::Removed, true) => ChangeKind::Modified,
        (_, false) => ChangeKind::Removed,
        (kind, true) => kind,
    }
}

/// Hidden files, backups and editor scratch files are not reported.
fn is_ignored(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return true;
    };
    let name = name.to_string_lossy();
    name.starts_with('.') || name.ends_with('~') || name.ends_with(".tmp") || name.ends_with(".swp")
}
