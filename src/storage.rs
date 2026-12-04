//! IO-free storage contract for snapshot reads.
//!
//! The IR never owns storage, but plans must state which snapshot, retention
//! window and deletion vector they read.  A host implements [`StorageProvider`];
//! [`MemoryStorage`] is the reference implementation used by tests.

use std::collections::{BTreeMap, BTreeSet};

use crate::lifecycle::{
    CompactionJob, CompactionScheduler, Encoding, Segment, SegmentKind, SegmentSet,
};
use crate::payload::ScanSpec;
use crate::plan_key::fnv1a64;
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
    /// Segment manifest maintained alongside the row versions.  GC compacts
    /// stale deltas into a main segment, so plan-level and storage-level
    /// lifecycle share one view.
    manifest: SegmentSet,
    compaction: CompactionScheduler,
    last_safe_point: i64,
    next_segment: u64,
    table_segment: BTreeMap<u32, u64>,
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
        self.record_write(table, key, commit);
    }

    pub fn delete(&mut self, table: u32, key: i64, commit: i64) {
        let mut matched = false;
        if let Some(rows) = self.tables.get_mut(&table) {
            for row in rows.iter_mut().filter(|row| row.key == key) {
                row.deleted_at = Some(commit);
                matched = true;
            }
        }
        if matched {
            self.record_write(table, key, commit);
        }
    }

    /// Segment manifest committed so far (updated by writes and compaction).
    pub fn manifest(&self) -> &SegmentSet {
        &self.manifest
    }

    pub fn pending_compactions(&self) -> usize {
        self.compaction.pending()
    }

    /// Build (but do not run) a compaction job for deltas below the horizon.
    pub fn plan_compaction(&mut self, safe_point: i64) -> Option<CompactionJob> {
        if !self.compaction.is_idle() {
            return None;
        }
        let inputs: Vec<u64> = self
            .manifest
            .segments()
            .filter(|segment| {
                segment.kind == SegmentKind::Delta && segment.max_commit <= safe_point
            })
            .map(|segment| segment.id)
            .collect();
        if inputs.is_empty() {
            return None;
        }
        let output = self.next_segment;
        self.next_segment += 1;
        Some(CompactionJob::new(output, inputs, output))
    }

    /// Advance background compaction by at most `budget` phases.  Returns the
    /// output segment ids that finished; the host calls this from its
    /// maintenance loop rather than blocking GC.
    pub fn tick_compaction(&mut self, budget: usize) -> Result<Vec<u64>, String> {
        let completed = self.compaction.run(&mut self.manifest, budget)?;
        if !completed.is_empty() {
            self.table_segment.clear();
            self.manifest.collect_garbage(self.last_safe_point);
        }
        Ok(completed)
    }

    fn record_write(&mut self, table: u32, key: i64, commit: i64) {
        let id = match self.table_segment.get(&table) {
            Some(id) => *id,
            None => {
                let id = self.next_segment;
                self.next_segment += 1;
                self.table_segment.insert(table, id);
                id
            }
        };
        let checksum = self
            .manifest
            .segment(id)
            .map_or_else(|| fnv1a64(b"segment"), |segment| segment.checksum);
        let mut material = checksum.to_le_bytes().to_vec();
        material.extend(key.to_le_bytes());
        material.extend(commit.to_le_bytes());
        let checksum = fnv1a64(&material);
        match self.manifest.segment_mut(id) {
            Some(segment) => {
                segment.rows += 1;
                segment.min_commit = segment.min_commit.min(commit);
                segment.max_commit = segment.max_commit.max(commit);
                segment.checksum = checksum;
            }
            None => self.manifest.insert(Segment::new(
                id,
                SegmentKind::Delta,
                1,
                commit,
                commit,
                Encoding::Plain,
                checksum,
            )),
        }
    }


    /// Record a key in a deletion vector version.
    pub fn record_deletion(&mut self, vector: u64, key: i64) {
        self.deletion_vectors.entry(vector).or_default().insert(key);
    }

    pub fn checkpointed(&self) -> i64 {
        self.checkpoint
    }

    /// Latest commit timestamp known to this store.
    pub fn latest_commit(&self) -> i64 {
        self.tables
            .values()
            .flat_map(|rows| rows.iter())
            .map(|row| row.commit.max(row.deleted_at.unwrap_or(row.commit)))
            .max()
            .unwrap_or(0)
    }

    /// Row image visible at `as_of`, or `None` when the key is absent/deleted.
    pub fn row_at(&self, table: u32, key: i64, as_of: i64) -> Option<Vec<Value>> {
        self.tables
            .get(&table)?
            .iter()
            .filter(|row| row.key == key && row.commit <= as_of)
            .filter(|row| row.deleted_at.is_none_or(|deleted| deleted > as_of))
            .max_by_key(|row| row.commit)
            .map(|row| row.row.clone())
    }

    /// Rows of `table` whose column `column` falls in `[lower, upper]` at `as_of`.
    pub fn scan_range(
        &self,
        table: u32,
        column: u32,
        lower: Option<i64>,
        upper: Option<i64>,
        as_of: i64,
    ) -> Vec<(i64, Vec<Value>)> {
        let Some(rows) = self.tables.get(&table) else {
            return Vec::new();
        };
        let mut visible: BTreeMap<i64, &StoredRow> = BTreeMap::new();
        for row in rows.iter().filter(|row| row.commit <= as_of) {
            match visible.get(&row.key) {
                Some(previous) if previous.commit >= row.commit => {}
                _ => {
                    visible.insert(row.key, row);
                }
            }
        }
        visible
            .into_values()
            .filter(|row| row.deleted_at.is_none_or(|deleted| deleted > as_of))
            .filter(|row| {
                let value = row.row.get(column as usize).and_then(Value::as_i64);
                value.is_some_and(|value| {
                    lower.is_none_or(|lower| value >= lower)
                        && upper.is_none_or(|upper| value <= upper)
                })
            })
            .map(|row| (row.key, row.row.clone()))
            .collect()
    }

    /// True when `key` gained a new image or tombstone in `(from, to]`.
    pub fn changed_between(&self, table: u32, key: i64, from: i64, to: i64) -> bool {
        self.tables.get(&table).is_some_and(|rows| {
            rows.iter().any(|row| {
                row.key == key
                    && ((row.commit > from && row.commit <= to)
                        || row
                            .deleted_at
                            .is_some_and(|deleted| deleted > from && deleted <= to))
            })
        })
    }

    /// True when any key of `table` changed in `(from, to]`.
    pub fn table_changed_between(&self, table: u32, from: i64, to: i64) -> bool {
        self.tables.get(&table).is_some_and(|rows| {
            rows.iter().any(|row| {
                (row.commit > from && row.commit <= to)
                    || row
                        .deleted_at
                        .is_some_and(|deleted| deleted > from && deleted <= to)
            })
        })
    }

    /// Drop versions that no snapshot at or after `safe_point` can observe:
    /// keep every version newer than the horizon plus one base version per key.
    pub fn gc(&mut self, safe_point: i64) -> usize {
        let mut removed = 0usize;
        for rows in self.tables.values_mut() {
            let before = rows.len();
            let mut base: BTreeMap<i64, usize> = BTreeMap::new();
            for (index, row) in rows.iter().enumerate() {
                if row.commit <= safe_point {
                    match base.get(&row.key) {
                        Some(previous) if rows[*previous].commit >= row.commit => {}
                        _ => {
                            base.insert(row.key, index);
                        }
                    }
                }
            }
            let keep: BTreeSet<usize> = base.values().copied().collect();
            let mut index = 0usize;
            rows.retain(|row| {
                let keep_row = row.commit > safe_point || keep.contains(&index);
                index += 1;
                keep_row
            });
            removed += before - rows.len();
        }
        self.last_safe_point = safe_point;
        if let Some(job) = self.plan_compaction(safe_point) {
            self.compaction.enqueue(job);
        }
        removed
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
