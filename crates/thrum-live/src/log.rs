//! Ring of reload events: one entry per attempt to apply an edit or a file change.

use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

const CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadStatus {
    Applied,
    Rejected,
    Unchanged,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ReloadEvent {
    pub seq: u64,
    /// Wall-clock time of the event. Diagnostic only; never used for ordering.
    pub unix_ms: u64,
    /// File path, or `tool:<name>` for an edit made through a tool.
    pub source: String,
    /// "creature", "shader", "lighting", "settings" or "reference".
    pub kind: String,
    pub status: ReloadStatus,
    pub message: String,
    pub errors: Vec<String>,
    /// From change detection to the edit being live.
    pub latency_ms: f32,
    pub revision: Option<String>,
    /// Artifacts rebuilt for this event.
    pub rebuilt: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ReloadLog {
    events: VecDeque<ReloadEvent>,
    next_seq: u64,
}

impl Default for ReloadLog {
    fn default() -> Self {
        Self::new()
    }
}

impl ReloadLog {
    pub fn new() -> Self {
        Self { events: VecDeque::new(), next_seq: 1 }
    }

    /// Appends an event, dropping the oldest once the ring holds 256 events.
    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        source: &str,
        kind: &str,
        status: ReloadStatus,
        message: &str,
        errors: Vec<String>,
        latency_ms: f32,
        revision: Option<String>,
        rebuilt: Vec<String>,
    ) -> &ReloadEvent {
        let unix_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)).unwrap_or(0);
        let seq = self.next_seq;
        self.next_seq += 1;
        self.events.push_back(ReloadEvent {
            seq,
            unix_ms,
            source: source.to_string(),
            kind: kind.to_string(),
            status,
            message: message.to_string(),
            errors,
            latency_ms,
            revision,
            rebuilt,
        });
        while self.events.len() > CAPACITY {
            self.events.pop_front();
        }
        let last = self.events.len() - 1;
        &self.events[last]
    }

    /// The newest `n` events, oldest of them first.
    pub fn recent(&self, n: usize) -> Vec<ReloadEvent> {
        let skip = self.events.len().saturating_sub(n);
        self.events.iter().skip(skip).cloned().collect()
    }

    /// The most recent event with status `Rejected`.
    pub fn last_error(&self) -> Option<&ReloadEvent> {
        self.events.iter().rev().find(|e| e.status == ReloadStatus::Rejected)
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}
