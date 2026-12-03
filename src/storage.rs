//! IO-free storage contract for snapshot reads.
//!
//! The IR never owns storage, but plans must state which snapshot, retention
//! window and deletion vector they read.  A host implements [`StorageProvider`];
//! [`MemoryStorage`] is the reference implementation used by tests.

use std::collections::{BTreeMap, BTreeSet};

use crate::payload::ScanSpec;
use crate::scalar::Value;

/// A deletion-vector version (columnar engines apply it per file).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeletionVector {
    pub id: u64,
}

/// Snapshot retention: snapshots older than `start` are no longer readable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention {
    pub start: i64,
}

/// Everything a scan must pin to stay reproducible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotRequest {
    pub table: u32,
    pub as_of: Option<i64>,
    pub retention: Option<Retention>,
    pub deletion_vector: Option<DeletionVector>,
}

impl SnapshotRequest {
    pub fn from_spec(spec: &ScanSpec) -> Self {
        Self {
            table: spec.table,
            as_of: spec.as_of,
            retention: spec.retention_start.map(|start| Retention { start }),
            deletion_vector: spec.deletion_vector.map(|id| DeletionVector { id }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StorageError {
    /// The requested snapshot predates the retention horizon.
    SnapshotExpired { as_of: i64, retention_start: i64 },
    UnknownTable(u32),
    /// The provider does not implement this operation yet.
    Unsupported(String),
}

pub trait StorageProvider {
    /// Read one table at the request's snapshot, applying its deletion vector.
    fn scan(&self, request: &SnapshotRequest) -> Result<Vec<Vec<Value>>, StorageError>;
    /// Oldest snapshot the provider can still serve.
    fn gc_horizon(&self) -> i64;
    /// Record that all commits up to `commit` are durable.
    fn checkpoint(&mut self, commit: i64) -> Result<(), StorageError>;
}

#[derive(Clone, Debug, PartialEq)]
struct StoredRow {
    key: i64,
    commit: i64,
    deleted_at: Option<i64>,
    row: Vec<Value>,
}

/// Reference storage: rows are versioned by commit, deletes are tombstones and
/// deletion vectors are recorded per key.
#[derive(Clone, Debug, Default)]
pub struct MemoryStorage {
    tables: BTreeMap<u32, Vec<StoredRow>>,
    deletion_vectors: BTreeMap<u64, BTreeSet<i64>>,
    retention_start: i64,
    checkpoint: i64,
}

impl MemoryStorage {
    pub fn new(retention_start: i64) -> Self {
        Self {
            retention_start,
            ..Self::default()
        }
    }

    pub fn insert(&mut self, table: u32, key: i64, commit: i64, row: Vec<Value>) {
        self.tables.entry(table).or_default().push(StoredRow {
            key,
            commit,
            deleted_at: None,
            row,
        });
    }

    pub fn delete(&mut self, table: u32, key: i64, commit: i64) {
        if let Some(rows) = self.tables.get_mut(&table) {
            for row in rows.iter_mut().filter(|row| row.key == key) {
                row.deleted_at = Some(commit);
            }
        }
    }

    /// Record a key in a deletion vector version.
    pub fn record_deletion(&mut self, vector: u64, key: i64) {
        self.deletion_vectors.entry(vector).or_default().insert(key);
    }

    pub fn checkpointed(&self) -> i64 {
        self.checkpoint
    }
}

impl StorageProvider for MemoryStorage {
    fn scan(&self, request: &SnapshotRequest) -> Result<Vec<Vec<Value>>, StorageError> {
        let retention = request
            .retention
            .map_or(self.retention_start, |retention| retention.start);
        let as_of = request.as_of.unwrap_or(i64::MAX);
        if as_of < retention {
            return Err(StorageError::SnapshotExpired {
                as_of,
                retention_start: retention,
            });
        }
        let rows = self
            .tables
            .get(&request.table)
            .ok_or(StorageError::UnknownTable(request.table))?;
        let deleted = request
            .deletion_vector
            .and_then(|vector| self.deletion_vectors.get(&vector.id));
        Ok(rows
            .iter()
            .filter(|row| row.commit <= as_of)
            .filter(|row| row.deleted_at.is_none_or(|deleted| deleted > as_of))
            .filter(|row| deleted.is_none_or(|keys| !keys.contains(&row.key)))
            .map(|row| row.row.clone())
            .collect())
    }

    fn gc_horizon(&self) -> i64 {
        self.retention_start
    }

    fn checkpoint(&mut self, commit: i64) -> Result<(), StorageError> {
        if commit < self.checkpoint {
            return Err(StorageError::Unsupported(format!(
                "checkpoint regression: {commit} < {}",
                self.checkpoint
            )));
        }
        self.checkpoint = commit;
        Ok(())
    }
}
