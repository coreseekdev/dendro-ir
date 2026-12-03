//! Plan cache keyed by [`PlanKey`].
//!
//! `PlanKey` already captures the canonical plan hash, parameter slots, catalog
//! version, branch and ISA version; this module stores the encoded plan and
//! applies an LRU bound.  A catalog bump makes every old key miss, so stale
//! plans are never reused.

use crate::bitcode::BitcodeProgram;
use crate::plan_key::PlanKey;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub len: usize,
}

#[derive(Clone, Debug)]
struct Entry {
    key: PlanKey,
    program: BitcodeProgram,
}

/// Bounded LRU cache of encoded plans.
#[derive(Clone, Debug)]
pub struct PlanCache {
    capacity: usize,
    /// Oldest first; lookups move the entry to the back.
    entries: Vec<Entry>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl PlanCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: Vec::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn cap(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            len: self.entries.len(),
        }
    }

    /// Look up a plan, refreshing its LRU position on a hit.
    pub fn get(&mut self, key: &PlanKey) -> Option<&BitcodeProgram> {
        let Some(index) = self.entries.iter().position(|entry| entry.key.matches(key)) else {
            self.misses += 1;
            return None;
        };
        self.hits += 1;
        let entry = self.entries.remove(index);
        self.entries.push(entry);
        self.entries.last().map(|entry| &entry.program)
    }

    /// Insert a plan, evicting the least recently used entry when full.
    pub fn insert(&mut self, key: PlanKey, program: BitcodeProgram) {
        if self.capacity == 0 {
            return;
        }
        if let Some(index) = self.entries.iter().position(|entry| entry.key.matches(&key)) {
            self.entries.remove(index);
        }
        while self.entries.len() >= self.capacity {
            self.entries.remove(0);
            self.evictions += 1;
        }
        self.entries.push(Entry { key, program });
    }

    /// Drop every cached plan (catalog or branch changed).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}
