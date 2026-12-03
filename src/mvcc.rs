//! MVCC transaction semantics (H15).
//!
//! MemoryStorage keeps one row image per commit; this module tracks what a
//! transaction reads and writes and validates it against the store at commit
//! time.  Isolation levels differ in *which* conflicts they detect:
//!
//! | level            | write/write | row read/write | predicate |
//! |------------------|-------------|----------------|-----------|
//! | read committed   | yes         | no             | no        |
//! | repeatable read  | yes         | yes            | no        |
//! | snapshot         | yes         | no             | no        |
//! | serializable     | yes         | yes            | yes       |
//!
//! This is a reference contract: the host owns real concurrency control, but
//! plans and tests can rely on these exact rules.

use std::collections::{BTreeMap, BTreeSet};

use crate::scalar::Value;
use crate::storage::MemoryStorage;
use crate::txn::{Change, CommitGraph, CommitId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IsolationLevel {
    ReadCommitted,
    RepeatableRead,
    Snapshot,
    Serializable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub branch: String,
    pub commit: i64,
}

impl Snapshot {
    pub fn new(branch: impl Into<String>, commit: i64) -> Self {
        Self {
            branch: branch.into(),
            commit,
        }
    }
}

/// A range read that must stay stable under serializable isolation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Predicate {
    pub table: u32,
    pub column: u32,
    pub lower: Option<i64>,
    pub upper: Option<i64>,
}

impl Predicate {
    pub fn new(table: u32, column: u32, lower: Option<i64>, upper: Option<i64>) -> Self {
        Self {
            table,
            column,
            lower,
            upper,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictScope {
    Row,
    Predicate,
    Table,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub scope: ConflictScope,
    pub table: u32,
    pub key: Option<i64>,
    pub message: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitError {
    Conflict(Conflict),
    NotActive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Active,
    Committed(i64),
    Aborted,
}

#[derive(Clone, Debug, PartialEq)]
enum Write {
    Put(Vec<Value>),
    Delete,
}

/// A transaction over one snapshot.
#[derive(Clone, Debug)]
pub struct MvccTxn {
    pub id: u64,
    pub isolation: IsolationLevel,
    pub snapshot: Snapshot,
    reads: BTreeSet<(u32, i64)>,
    predicates: BTreeSet<Predicate>,
    writes: BTreeMap<(u32, i64), Write>,
    state: State,
}

impl MvccTxn {
    pub fn new(id: u64, isolation: IsolationLevel, snapshot: Snapshot) -> Self {
        Self {
            id,
            isolation,
            snapshot,
            reads: BTreeSet::new(),
            predicates: BTreeSet::new(),
            writes: BTreeMap::new(),
            state: State::Active,
        }
    }

    pub fn state(&self) -> &'static str {
        match self.state {
            State::Active => "active",
            State::Committed(_) => "committed",
            State::Aborted => "aborted",
        }
    }

    pub fn is_active(&self) -> bool {
        self.state == State::Active
    }

    pub fn read(&mut self, store: &MemoryStorage, table: u32, key: i64) -> Option<Vec<Value>> {
        self.reads.insert((table, key));
        store.row_at(table, key, self.snapshot.commit)
    }

    pub fn read_range(
        &mut self,
        store: &MemoryStorage,
        predicate: Predicate,
    ) -> Vec<(i64, Vec<Value>)> {
        self.predicates.insert(predicate);
        store.scan_range(
            predicate.table,
            predicate.column,
            predicate.lower,
            predicate.upper,
            self.snapshot.commit,
        )
    }

    pub fn write(&mut self, table: u32, key: i64, row: Vec<Value>) {
        if self.state == State::Active {
            self.writes.insert((table, key), Write::Put(row));
        }
    }

    pub fn delete(&mut self, table: u32, key: i64) {
        if self.state == State::Active {
            self.writes.insert((table, key), Write::Delete);
        }
    }

    pub fn write_set(&self) -> Vec<(u32, i64)> {
        self.writes.keys().copied().collect()
    }

    /// Validate the read/write sets and, on success, apply the writes.
    ///
    /// commit must be greater than the snapshot commit; the caller normally
    /// takes it from a timestamp oracle.
    pub fn commit(&mut self, store: &mut MemoryStorage, commit: i64) -> Result<usize, CommitError> {
        if self.state != State::Active {
            return Err(CommitError::NotActive);
        }
        if commit <= self.snapshot.commit {
            return Err(CommitError::Conflict(Conflict {
                scope: ConflictScope::Table,
                table: 0,
                key: None,
                message: "commit timestamp must advance the snapshot",
            }));
        }
        let latest = store.latest_commit().max(commit);
        let detect_rows = !matches!(self.isolation, IsolationLevel::ReadCommitted);
        let detect_predicates = self.isolation == IsolationLevel::Serializable;

        for (table, key) in self.writes.keys() {
            if store.changed_between(*table, *key, self.snapshot.commit, latest) {
                return Err(CommitError::Conflict(Conflict {
                    scope: ConflictScope::Row,
                    table: *table,
                    key: Some(*key),
                    message: "row changed since the transaction snapshot",
                }));
            }
        }
        if detect_rows {
            for (table, key) in &self.reads {
                if self.writes.contains_key(&(*table, *key)) {
                    continue;
                }
                if store.changed_between(*table, *key, self.snapshot.commit, latest) {
                    return Err(CommitError::Conflict(Conflict {
                        scope: ConflictScope::Row,
                        table: *table,
                        key: Some(*key),
                        message: "read row changed since the transaction snapshot",
                    }));
                }
            }
        }
        if detect_predicates {
            for predicate in &self.predicates {
                if store.table_changed_between(predicate.table, self.snapshot.commit, latest) {
                    return Err(CommitError::Conflict(Conflict {
                        scope: ConflictScope::Predicate,
                        table: predicate.table,
                        key: None,
                        message: "predicate range changed since the transaction snapshot",
                    }));
                }
            }
        }

        let mut written = 0usize;
        for ((table, key), write) in &self.writes {
            match write {
                Write::Put(row) => {
                    store.insert(*table, *key, commit, row.clone());
                    written += 1;
                }
                Write::Delete => {
                    store.delete(*table, *key, commit);
                    written += 1;
                }
            }
        }
        self.state = State::Committed(commit);
        Ok(written)
    }

    pub fn abort(&mut self) {
        if self.state == State::Active {
            self.writes.clear();
            self.state = State::Aborted;
        }
    }

    /// Row-level changes this transaction applied, as a branch patch.  Call
    /// after `commit`; before-images come from the transaction snapshot.
    pub fn changes(&self, store: &MemoryStorage) -> Vec<Change> {
        self.writes
            .iter()
            .filter_map(|((table, key), write)| {
                let before = store.row_at(*table, *key, self.snapshot.commit);
                match (write, before) {
                    (Write::Put(row), Some(before)) => {
                        Some(Change::update(*table, *key, before, row.clone()))
                    }
                    (Write::Put(row), None) => Some(Change::insert(*table, *key, row.clone())),
                    (Write::Delete, Some(before)) => Some(Change::delete(*table, *key, before)),
                    (Write::Delete, None) => None,
                }
            })
            .collect()
    }
}

/// Record a committed MVCC transaction as a branch commit.  This is the bridge
/// between snapshot-validated row writes and the git-like CommitGraph.
pub fn commit_to_graph(
    graph: &mut CommitGraph,
    branch: &str,
    parents: Vec<CommitId>,
    message: impl Into<String>,
    txn: &MvccTxn,
    store: &MemoryStorage,
    at_ms: u64,
) -> Result<CommitId, String> {
    if txn.state() != "committed" {
        return Err(format!("mvcc: transaction is {}, not committed", txn.state()));
    }
    graph
        .commit_changes_on_at(branch, parents, message, txn.changes(store), at_ms)
        .map_err(|error| format!("{error:?}"))
}

/// Oldest snapshot a GC pass must keep.  A store may drop versions strictly
/// older than this horizon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GcSafePoint {
    pub commit: i64,
}

impl GcSafePoint {
    pub fn new(commit: i64) -> Self {
        Self { commit }
    }
}

/// Garbage-collect versions no active snapshot can see.  Returns rows removed.
pub fn collect_garbage(store: &mut MemoryStorage, safe_point: GcSafePoint) -> usize {
    store.gc(safe_point.commit)
}
