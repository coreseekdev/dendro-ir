//! Index lifecycle closure (H44): base file + in-memory delta, visibility,
//! compaction into a new base and atomic publish.

use std::collections::{BTreeMap, BTreeSet};

use crate::index_file::IndexFile;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexStore {
    base: Option<IndexFile>,
    delta: BTreeMap<String, BTreeSet<i64>>,
    removed: BTreeSet<(String, i64)>,
    version: u64,
}

impl IndexStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_base(base: IndexFile) -> Self {
        Self {
            base: Some(base),
            version: 1,
            ..Self::default()
        }
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn base(&self) -> Option<&IndexFile> {
        self.base.as_ref()
    }

    pub fn insert(&mut self, key: impl Into<String>, row: i64) {
        let key = key.into();
        self.removed.remove(&(key.clone(), row));
        self.delta.entry(key).or_default().insert(row);
    }

    pub fn delete(&mut self, key: &str, row: i64) {
        if let Some(rows) = self.delta.get_mut(key) {
            rows.remove(&row);
            if rows.is_empty() {
                self.delta.remove(key);
            }
        }
        self.removed.insert((key.to_string(), row));
    }

    pub fn lookup(&self, key: &str) -> Vec<i64> {
        let mut rows: BTreeSet<i64> = self
            .base
            .as_ref()
            .map(|base| base.lookup(key).into_iter().collect())
            .unwrap_or_default();
        if let Some(delta) = self.delta.get(key) {
            rows.extend(delta.iter().copied());
        }
        rows.retain(|row| !self.removed.contains(&(key.to_string(), *row)));
        rows.into_iter().collect()
    }

    /// Merge base + delta into a new immutable file (not yet visible).
    pub fn compact(&self, block_keys: usize) -> IndexFile {
        let mut entries: BTreeMap<String, BTreeSet<i64>> = self
            .base
            .as_ref()
            .map(|base| base.entries().clone())
            .unwrap_or_default();
        for (key, rows) in &self.delta {
            entries.entry(key.clone()).or_default().extend(rows.iter().copied());
        }
        for (key, row) in &self.removed {
            if let Some(rows) = entries.get_mut(key) {
                rows.remove(row);
                if rows.is_empty() {
                    entries.remove(key);
                }
            }
        }
        IndexFile::build("index", false, Vec::new(), entries, block_keys)
    }

    /// Publish a compacted file atomically and return the previous base.
    pub fn publish(&mut self, file: IndexFile) -> Option<IndexFile> {
        let previous = self.base.replace(file);
        self.delta.clear();
        self.removed.clear();
        self.version += 1;
        previous
    }
}
