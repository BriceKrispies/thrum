//! Transactional revision store: a linear history with undo and redo, a ring of rejected
//! candidates and atomic persistence to one JSON file.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thrum_core::hash::{hash_json, hex};

use crate::LiveError;

const REJECTED_CAPACITY: usize = 32;
const FORMAT: u32 = 1;

/// One committed state. `id` is content-addressed: equal values have equal ids.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Revision<T> {
    pub id: String,
    pub seq: u64,
    pub parent: Option<String>,
    pub message: String,
    pub author: String,
    pub changed: Vec<String>,
    pub value: T,
}

/// A candidate that failed validation. Kept for diagnosis; never becomes head.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rejected<T> {
    pub seq: u64,
    pub message: String,
    pub author: String,
    pub errors: Vec<String>,
    pub candidate: T,
}

/// A revision without its value, for listings.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RevisionInfo {
    pub id: String,
    pub seq: u64,
    pub parent: Option<String>,
    pub message: String,
    pub author: String,
    pub changed: Vec<String>,
    pub is_head: bool,
}

/// Outcome of [`RevisionStore::propose`].
pub enum Proposal<'a, T> {
    Committed(&'a Revision<T>),
    Unchanged(&'a Revision<T>),
    Rejected(&'a Rejected<T>),
}

/// On-disk form. Only the fields needed to restore the store exactly.
#[derive(Serialize, Deserialize)]
struct Stored<T> {
    format: u32,
    head: usize,
    next_seq: u64,
    revisions: Vec<Revision<T>>,
    rejected: Vec<Rejected<T>>,
}

/// Linear history of values of `T` with a movable head.
///
/// Invariants: `revisions` is never empty, `head` indexes into it, and `seq` values are
/// strictly increasing along `revisions` and never reused (rejections consume a number too).
#[derive(Clone, Debug)]
pub struct RevisionStore<T> {
    revisions: Vec<Revision<T>>,
    head: usize,
    rejected: VecDeque<Rejected<T>>,
    next_seq: u64,
}

fn revision_id<T: Serialize>(value: &T) -> String {
    hex(hash_json(value))
}

impl<T: Clone + PartialEq + Serialize + DeserializeOwned> RevisionStore<T> {
    /// A store whose first revision (seq 0, message "initial") holds `initial`.
    pub fn new(initial: T, author: &str) -> Self {
        let first = Revision {
            id: revision_id(&initial),
            seq: 0,
            parent: None,
            message: "initial".to_string(),
            author: author.to_string(),
            changed: Vec::new(),
            value: initial,
        };
        Self { revisions: vec![first], head: 0, rejected: VecDeque::new(), next_seq: 1 }
    }

    pub fn head(&self) -> &Revision<T> {
        &self.revisions[self.head]
    }

    pub fn value(&self) -> &T {
        &self.head().value
    }

    /// Transactional edit. A candidate equal to the head value is `Unchanged` and is not
    /// validated. Otherwise `validate` decides: on `Err` the candidate is kept, with its
    /// errors, in the rejected ring and the head does not move. On `Ok` the candidate
    /// becomes a new head, discarding any revisions that were undone.
    pub fn propose(
        &mut self,
        candidate: T,
        message: &str,
        author: &str,
        changed: Vec<String>,
        validate: impl FnOnce(&T) -> Result<(), Vec<String>>,
    ) -> Proposal<'_, T> {
        if candidate == self.head().value {
            return Proposal::Unchanged(self.head());
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        match validate(&candidate) {
            Err(errors) => {
                self.rejected.push_back(Rejected { seq, message: message.to_string(), author: author.to_string(), errors, candidate });
                while self.rejected.len() > REJECTED_CAPACITY {
                    self.rejected.pop_front();
                }
                let last = self.rejected.len() - 1;
                Proposal::Rejected(&self.rejected[last])
            }
            Ok(()) => {
                let parent = self.head().id.clone();
                let id = revision_id(&candidate);
                self.revisions.truncate(self.head + 1);
                self.revisions.push(Revision {
                    id,
                    seq,
                    parent: Some(parent),
                    message: message.to_string(),
                    author: author.to_string(),
                    changed,
                    value: candidate,
                });
                self.head = self.revisions.len() - 1;
                Proposal::Committed(self.head())
            }
        }
    }

    /// Moves head back one revision. `None` at the first revision.
    pub fn undo(&mut self) -> Option<&Revision<T>> {
        if !self.can_undo() {
            return None;
        }
        self.head -= 1;
        Some(self.head())
    }

    /// Moves head forward one revision. `None` when nothing was undone.
    pub fn redo(&mut self) -> Option<&Revision<T>> {
        if !self.can_redo() {
            return None;
        }
        self.head += 1;
        Some(self.head())
    }

    pub fn can_undo(&self) -> bool {
        self.head > 0
    }

    pub fn can_redo(&self) -> bool {
        self.head + 1 < self.revisions.len()
    }

    /// Moves head to a revision found by id, by unique id prefix (at least 6 characters)
    /// or by decimal seq. Keeps the rest of the history.
    pub fn checkout(&mut self, id_or_seq: &str) -> Result<&Revision<T>, LiveError> {
        let index = self.find(id_or_seq).ok_or_else(|| LiveError::UnknownRevision(id_or_seq.to_string()))?;
        self.head = index;
        Ok(self.head())
    }

    pub fn get(&self, id_or_seq: &str) -> Option<&Revision<T>> {
        self.find(id_or_seq).map(|index| &self.revisions[index])
    }

    /// Index of the revision named by `key`. An exact id match wins and picks the most
    /// recent revision with that id; then a decimal seq; then an unambiguous prefix.
    fn find(&self, key: &str) -> Option<usize> {
        if let Some(index) = self.revisions.iter().rposition(|r| r.id == key) {
            return Some(index);
        }
        if let Ok(seq) = key.parse::<u64>() {
            if let Some(index) = self.revisions.iter().position(|r| r.seq == seq) {
                return Some(index);
            }
        }
        if key.len() < 6 {
            return None;
        }
        let hits: Vec<usize> = self.revisions.iter().enumerate().filter(|(_, r)| r.id.starts_with(key)).map(|(index, _)| index).collect();
        let first = *hits.first()?;
        let id = &self.revisions[first].id;
        if hits.iter().all(|&index| &self.revisions[index].id == id) {
            hits.last().copied()
        } else {
            None
        }
    }

    /// Every revision still held, oldest first.
    pub fn history(&self) -> Vec<RevisionInfo> {
        self.revisions
            .iter()
            .enumerate()
            .map(|(index, r)| RevisionInfo {
                id: r.id.clone(),
                seq: r.seq,
                parent: r.parent.clone(),
                message: r.message.clone(),
                author: r.author.clone(),
                changed: r.changed.clone(),
                is_head: index == self.head,
            })
            .collect()
    }

    /// Rejected candidates, oldest first.
    pub fn rejected(&self) -> impl Iterator<Item = &Rejected<T>> {
        self.rejected.iter()
    }

    pub fn last_rejected(&self) -> Option<&Rejected<T>> {
        self.rejected.back()
    }

    /// Writes the whole store as pretty JSON to a sibling temp file, then renames it over
    /// `path`, so a crash never leaves a half-written file behind.
    pub fn save(&self, path: &Path) -> Result<(), LiveError> {
        let stored = Stored {
            format: FORMAT,
            head: self.head,
            next_seq: self.next_seq,
            revisions: self.revisions.clone(),
            rejected: self.rejected.iter().cloned().collect(),
        };
        let text = serde_json::to_string_pretty(&stored)?;
        let mut temp_name = path.as_os_str().to_owned();
        temp_name.push(".tmp");
        let temp = PathBuf::from(temp_name);
        {
            let mut file = File::create(&temp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        fs::rename(&temp, path)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, LiveError> {
        let text = fs::read_to_string(path)?;
        let stored: Stored<T> = serde_json::from_str(&text)?;
        if stored.format != FORMAT {
            return Err(LiveError::Invalid(format!("unsupported revision file format {}", stored.format)));
        }
        if stored.revisions.is_empty() {
            return Err(LiveError::Invalid("revision file holds no revisions".to_string()));
        }
        if stored.head >= stored.revisions.len() {
            return Err(LiveError::Invalid("head index out of range".to_string()));
        }
        let max_seq = stored.revisions.iter().map(|r| r.seq).chain(stored.rejected.iter().map(|r| r.seq)).max().unwrap_or(0);
        if stored.next_seq <= max_seq {
            return Err(LiveError::Invalid("next seq does not follow stored seqs".to_string()));
        }
        Ok(Self { revisions: stored.revisions, head: stored.head, rejected: VecDeque::from(stored.rejected), next_seq: stored.next_seq })
    }
}
