//! Content-addressed cache for derived artifacts with an explicit memory budget.
//!
//! Keys are content hashes of an artifact's *inputs* (anatomy graph, quality,
//! material descriptor, algorithm version), so a cached value can never be
//! stale: if any input changes, the key changes. Eviction is least recently
//! used, by approximate byte size.

use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct CacheStats {
    pub entries: usize,
    pub bytes: usize,
    pub budget_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

struct Entry<V> {
    value: Arc<V>,
    bytes: usize,
    last_used: u64,
}

/// LRU cache from string keys to shared values.
pub struct Lru<V> {
    entries: BTreeMap<String, Entry<V>>,
    budget_bytes: usize,
    bytes: usize,
    clock: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl<V> Lru<V> {
    pub fn new(budget_bytes: usize) -> Self {
        Lru { entries: BTreeMap::new(), budget_bytes, bytes: 0, clock: 0, hits: 0, misses: 0, evictions: 0 }
    }

    pub fn get(&mut self, key: &str) -> Option<Arc<V>> {
        self.clock += 1;
        match self.entries.get_mut(key) {
            Some(e) => {
                e.last_used = self.clock;
                self.hits += 1;
                Some(e.value.clone())
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    /// Insert a value of the given approximate size, evicting older entries to stay in budget.
    /// A value larger than the whole budget is still returned but not retained.
    pub fn insert(&mut self, key: String, value: V, bytes: usize) -> Arc<V> {
        self.clock += 1;
        let value = Arc::new(value);
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.bytes;
        }
        if bytes > self.budget_bytes {
            return value;
        }
        while self.bytes + bytes > self.budget_bytes {
            let oldest = self.entries.iter().min_by_key(|(_, e)| e.last_used).map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    if let Some(e) = self.entries.remove(&k) {
                        self.bytes -= e.bytes;
                        self.evictions += 1;
                    }
                }
                None => break,
            }
        }
        self.bytes += bytes;
        self.entries.insert(key, Entry { value: value.clone(), bytes, last_used: self.clock });
        value
    }

    pub fn remove(&mut self, key: &str) -> bool {
        match self.entries.remove(key) {
            Some(e) => {
                self.bytes -= e.bytes;
                true
            }
            None => false,
        }
    }

    /// Remove every entry whose key satisfies `pred`; returns how many were removed.
    pub fn remove_where(&mut self, pred: impl Fn(&str) -> bool) -> usize {
        let keys: Vec<String> = self.entries.keys().filter(|k| pred(k)).cloned().collect();
        for k in &keys {
            self.remove(k);
        }
        keys.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    pub fn set_budget(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes;
        while self.bytes > self.budget_bytes {
            let oldest = self.entries.iter().min_by_key(|(_, e)| e.last_used).map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    self.remove(&k);
                    self.evictions += 1;
                }
                None => break,
            }
        }
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            entries: self.entries.len(),
            bytes: self.bytes,
            budget_bytes: self.budget_bytes,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }
}
