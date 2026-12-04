//! Incremental secondary index maintenance (H33).
//!
//! Indexes are maintained on DML, a unique violation rolls the whole statement
//! back, and a building index stays invisible until it is published.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexStatus {
    Building,
    Visible,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecondaryIndex {
    pub name: String,
    pub unique: bool,
    pub status: IndexStatus,
    entries: BTreeMap<String, BTreeSet<i64>>,
}

impl SecondaryIndex {
    pub fn new(name: impl Into<String>, unique: bool) -> Self {
        Self {
            name: name.into(),
            unique,
            status: IndexStatus::Building,
            entries: BTreeMap::new(),
        }
    }

    pub fn is_visible(&self) -> bool {
        self.status == IndexStatus::Visible
    }

    fn conflicts(&self, key: &str, row: i64) -> bool {
        self.unique
            && self
                .entries
                .get(key)
                .is_some_and(|rows| rows.iter().any(|existing| *existing != row))
    }

    fn insert(&mut self, key: &str, row: i64) {
        self.entries.entry(key.to_string()).or_default().insert(row);
    }

    fn remove(&mut self, key: &str, row: i64) {
        if let Some(rows) = self.entries.get_mut(key) {
            rows.remove(&row);
            if rows.is_empty() {
                self.entries.remove(key);
            }
        }
    }

    fn lookup(&self, key: &str) -> Option<Vec<i64>> {
        if !self.is_visible() {
            return None;
        }
        self.entries.get(key).map(|rows| rows.iter().copied().collect())
    }
}

/// Per-index key values for one row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowKeys {
    pub row: i64,
    pub keys: BTreeMap<String, String>,
}

impl RowKeys {
    pub fn new(row: i64) -> Self {
        Self {
            row,
            keys: BTreeMap::new(),
        }
    }

    pub fn key(mut self, index: impl Into<String>, key: impl Into<String>) -> Self {
        self.keys.insert(index.into(), key.into());
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexSet {
    indexes: BTreeMap<String, SecondaryIndex>,
}

impl IndexSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&mut self, name: impl Into<String>, unique: bool) -> Result<(), String> {
        let name = name.into();
        if self.indexes.contains_key(&name) {
            return Err(format!("index {name} already exists"));
        }
        self.indexes
            .insert(name.clone(), SecondaryIndex::new(name, unique));
        Ok(())
    }

    pub fn publish(&mut self, name: &str) -> Result<(), String> {
        self.indexes
            .get_mut(name)
            .ok_or_else(|| format!("index {name} does not exist"))?
            .status = IndexStatus::Visible;
        Ok(())
    }

    pub fn index(&self, name: &str) -> Option<&SecondaryIndex> {
        self.indexes.get(name)
    }

    pub fn lookup(&self, name: &str, key: &str) -> Option<Vec<i64>> {
        self.indexes.get(name).and_then(|index| index.lookup(key))
    }

    pub fn insert(&mut self, keys: &RowKeys) -> Result<(), String> {
        for (name, key) in &keys.keys {
            let index = self
                .indexes
                .get(name)
                .ok_or_else(|| format!("index {name} does not exist"))?;
            if index.conflicts(key, keys.row) {
                return Err(format!("unique index {name} rejects key {key}"));
            }
        }
        for (name, key) in &keys.keys {
            if let Some(index) = self.indexes.get_mut(name) {
                index.insert(key, keys.row);
            }
        }
        Ok(())
    }

    pub fn delete(&mut self, keys: &RowKeys) -> Result<(), String> {
        for name in keys.keys.keys() {
            if !self.indexes.contains_key(name) {
                return Err(format!("index {name} does not exist"));
            }
        }
        for (name, key) in &keys.keys {
            if let Some(index) = self.indexes.get_mut(name) {
                index.remove(key, keys.row);
            }
        }
        Ok(())
    }

    /// Atomic update: validate all new keys, then remove old and insert new.
    pub fn update(&mut self, old: &RowKeys, new: &RowKeys) -> Result<(), String> {
        for (name, key) in &new.keys {
            let index = self
                .indexes
                .get(name)
                .ok_or_else(|| format!("index {name} does not exist"))?;
            let removed_old = old.keys.get(name).is_some_and(|old_key| old_key == key);
            if !removed_old && index.conflicts(key, new.row) {
                return Err(format!("unique index {name} rejects key {key}"));
            }
        }
        self.delete(old)?;
        self.insert(new)
    }
}
