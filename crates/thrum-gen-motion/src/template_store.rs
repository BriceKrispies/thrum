//! The motion templates a repertoire references, pinned by the content hash of their canonical
//! JSON (docs/performer.md section 3: reproducibility depends on the pinned hash, never on the
//! path).

use crate::canonical::{content_hash, from_json};
use crate::repertoire::{PerformanceRef, Repertoire};
use crate::template::MotionTemplate;
use std::collections::BTreeMap;
use std::path::Path;
use thrum_gen_core::{ContentHash, OntogenError, Result};

/// File templates by repertoire path, each with its content hash.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TemplateStore {
    by_path: BTreeMap<String, (MotionTemplate, ContentHash)>,
}

/// The content hash a `File` reference pins.
pub fn template_hash(t: &MotionTemplate) -> Result<ContentHash> {
    content_hash(t)
}

impl TemplateStore {
    pub fn new() -> TemplateStore {
        TemplateStore::default()
    }

    /// Add a template under `path`.
    pub fn insert(&mut self, path: impl Into<String>, template: MotionTemplate) -> Result<()> {
        let hash = template_hash(&template)?;
        self.by_path.insert(path.into(), (template, hash));
        Ok(())
    }

    /// Read every file template a repertoire references (its performances and variants), with
    /// paths relative to `base_dir`. An unreadable or malformed file is `repertoire.performance`;
    /// a hash that differs is reported by `check_repertoire`, since the file itself is valid.
    pub fn load(repertoire: &Repertoire, base_dir: &Path) -> Result<TemplateStore> {
        let mut store = TemplateStore::new();
        for cap in &repertoire.capabilities {
            let refs = std::iter::once(&cap.performance).chain(cap.variants.iter().map(|v| &v.performance));
            for r in refs {
                let PerformanceRef::File { path, .. } = r else { continue };
                if store.by_path.contains_key(path) {
                    continue;
                }
                let full = base_dir.join(path);
                let text = std::fs::read_to_string(&full).map_err(|e| {
                    OntogenError::new("repertoire.performance", format!("template `{path}` of `{}` cannot be read: {e}", cap.id))
                        .subject(cap.id.as_str())
                        .subject(path.as_str())
                        .hint("paths are relative to the repertoire file")
                })?;
                let template: MotionTemplate = from_json(&text).map_err(|e| {
                    OntogenError::new("repertoire.performance", format!("template `{path}` is malformed: {}", e.message))
                        .subject(cap.id.as_str())
                        .subject(path.as_str())
                })?;
                store.insert(path.clone(), template)?;
            }
        }
        Ok(store)
    }

    /// The template at `path` whatever its hash.
    pub fn get(&self, path: &str) -> Option<&MotionTemplate> {
        self.by_path.get(path).map(|(t, _)| t)
    }

    /// The template at `path` when its content hash equals `hash`.
    pub fn resolve(&self, path: &str, hash: &str) -> Option<MotionTemplate> {
        self.by_path.get(path).filter(|(_, h)| h.as_str() == hash).map(|(t, _)| t.clone())
    }

    /// The template a reference names: inline, or a file whose pinned hash matches.
    pub fn template_of<'a>(&'a self, r: &'a PerformanceRef) -> Option<&'a MotionTemplate> {
        match r {
            PerformanceRef::Inline { template } => Some(template),
            PerformanceRef::File { path, hash } => self.by_path.get(path).filter(|(_, h)| h.as_str() == hash).map(|(t, _)| t),
        }
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.by_path.keys().map(String::as_str)
    }
}
