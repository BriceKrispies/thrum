//! The compile cache (docs/performer.md section 8.3): a byte capacity with least-recently-used
//! eviction ordered by the performer's tick. Keys are canonical strings, so iteration and
//! eviction order never depend on hashing.

use std::collections::BTreeMap;

#[derive(Clone, Debug)]
struct Entry<V> {
    value: V,
    bytes: usize,
    last_tick: u64,
}

/// Hit and miss counts since the cache was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: usize,
    pub bytes: usize,
}

/// A byte-bounded cache. An entry larger than the capacity is never stored.
#[derive(Clone, Debug)]
pub struct CompileCache<V> {
    capacity: usize,
    used: usize,
    entries: BTreeMap<String, Entry<V>>,
    stats: CacheStats,
}

impl<V: Clone> CompileCache<V> {
    pub fn new(capacity_bytes: usize) -> CompileCache<V> {
        CompileCache { capacity: capacity_bytes, used: 0, entries: BTreeMap::new(), stats: CacheStats::default() }
    }

    /// The value under `key`, marking it used at `tick`; counts a hit or a miss.
    pub fn get(&mut self, key: &str, tick: u64) -> Option<V> {
        match self.entries.get_mut(key) {
            Some(e) => {
                e.last_tick = e.last_tick.max(tick);
                self.stats.hits += 1;
                Some(e.value.clone())
            }
            None => {
                self.stats.misses += 1;
                None
            }
        }
    }

    /// Store `value` under `key`, used at `tick`. Entries are evicted in order of their last use
    /// (the earliest tick first, ties by key) until the new one fits. Returns the evicted keys.
    pub fn insert(&mut self, key: &str, value: V, bytes: usize, tick: u64) -> Vec<String> {
        let mut evicted = Vec::new();
        if let Some(old) = self.entries.remove(key) {
            self.used -= old.bytes;
        }
        if bytes > self.capacity {
            return evicted;
        }
        while self.used + bytes > self.capacity {
            let Some(victim) = self.entries.iter().min_by(|a, b| a.1.last_tick.cmp(&b.1.last_tick).then(a.0.cmp(b.0))).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some(e) = self.entries.remove(&victim) {
                self.used -= e.bytes;
            }
            self.stats.evictions += 1;
            evicted.push(victim);
        }
        self.used += bytes;
        self.entries.insert(key.to_string(), Entry { value, bytes, last_tick: tick });
        evicted
    }

    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Keys with the tick of their last use, in key order.
    pub fn entries(&self) -> Vec<(String, u64)> {
        self.entries.iter().map(|(k, e)| (k.clone(), e.last_tick)).collect()
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats { entries: self.entries.len(), bytes: self.used, ..self.stats }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }
}
