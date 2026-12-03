//! Git-like transaction and branch model.
//!
//! Dendro stores immutable commits per branch instead of locking rows: a write
//! transaction records the commit it read (`base`) and commits a new commit whose
//! parent is that base.  A commit is accepted only when the branch head is still
//! the base (fast-forward); otherwise the caller must merge, exactly like a
//! non-fast-forward push.  Reads are snapshots and never block writers.

use std::collections::BTreeMap;

use crate::plan_key::fnv1a64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: CommitId,
    pub parents: Vec<CommitId>,
    pub branch: String,
    pub message: String,
    /// Row-level changes carried by this commit (git-like patch).
    pub changes: Vec<Change>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeOp {
    Insert,
    Update,
    Delete,
}

/// One row-level change: `(table, key)` plus the operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub table: u32,
    pub key: i64,
    pub op: ChangeOp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isolation {
    /// Reads see the commit they started from; writes never block reads.
    Snapshot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadTxn {
    pub branch: String,
    pub snapshot: CommitId,
    pub isolation: Isolation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteTxn {
    pub branch: String,
    /// Commit the transaction read from.
    pub base: CommitId,
    /// Head observed at begin; the commit must still be on top of it.
    pub expected_head: CommitId,
    pub isolation: Isolation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxnError {
    UnknownBranch(String),
    UnknownCommit(CommitId),
    BranchExists(String),
    EmptyCommit,
    /// The branch moved since the transaction began: merge before committing.
    NonFastForward {
        expected: CommitId,
        actual: CommitId,
    },
    /// A commit must reference at least one parent that exists.
    DanglingParent(CommitId),
    /// Two branches changed the same row differently.
    Conflict { table: u32, key: i64 },
}

impl std::fmt::Display for TxnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TxnError::UnknownBranch(name) => write!(f, "unknown branch `{name}`"),
            TxnError::UnknownCommit(id) => write!(f, "unknown commit {id:?}"),
            TxnError::BranchExists(name) => write!(f, "branch `{name}` already exists"),
            TxnError::EmptyCommit => write!(f, "a commit must add at least one parent"),
            TxnError::NonFastForward { expected, actual } => write!(
                f,
                "branch moved: expected head {expected:?}, found {actual:?}"
            ),
            TxnError::DanglingParent(id) => write!(f, "parent {id:?} does not exist"),
            TxnError::Conflict { table, key } => {
                write!(f, "merge conflict on table {table} key {key}")
            }
        }
    }
}

impl std::error::Error for TxnError {}

/// Outcome of merging two change sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeResult {
    pub changes: Vec<Change>,
    pub conflicts: Vec<(u32, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitGraph {
    commits: BTreeMap<CommitId, Commit>,
    branches: BTreeMap<String, CommitId>,
}

impl CommitGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn head(&self, branch: &str) -> Option<CommitId> {
        self.branches.get(branch).copied()
    }

    pub fn commit(&self, id: CommitId) -> Option<&Commit> {
        self.commits.get(&id)
    }

    pub fn branch_names(&self) -> Vec<&str> {
        self.branches.keys().map(String::as_str).collect()
    }

    /// Create a branch pointing at `from` (or at nothing for a new root).
    pub fn create_branch(
        &mut self,
        name: impl Into<String>,
        from: Option<CommitId>,
    ) -> Result<CommitId, TxnError> {
        let name = name.into();
        if self.branches.contains_key(&name) {
            return Err(TxnError::BranchExists(name));
        }
        let head = match from {
            Some(id) => {
                if !self.commits.contains_key(&id) {
                    return Err(TxnError::UnknownCommit(id));
                }
                id
            }
            None => self.new_commit(Vec::new(), &name, "root")?,
        };
        self.branches.insert(name, head);
        Ok(head)
    }

    /// Commit on top of the current head; fails when `parents` does not extend
    /// the branch head (the git non-fast-forward case).
    pub fn commit_on(
        &mut self,
        branch: &str,
        parents: Vec<CommitId>,
        message: impl Into<String>,
    ) -> Result<CommitId, TxnError> {
        let head = self
            .branches
            .get(branch)
            .copied()
            .ok_or_else(|| TxnError::UnknownBranch(branch.to_string()))?;
        if !parents.contains(&head) {
            return Err(TxnError::NonFastForward {
                expected: head,
                actual: parents.first().copied().unwrap_or(head),
            });
        }
        self.new_commit(parents, branch, &message.into())
    }

    fn new_commit(
        &mut self,
        parents: Vec<CommitId>,
        branch: &str,
        message: &str,
    ) -> Result<CommitId, TxnError> {
        self.new_commit_with(parents, branch, message, Vec::new())
    }

    fn new_commit_with(
        &mut self,
        parents: Vec<CommitId>,
        branch: &str,
        message: &str,
        changes: Vec<Change>,
    ) -> Result<CommitId, TxnError> {
        if !parents.is_empty() {
            for parent in &parents {
                if !self.commits.contains_key(parent) {
                    return Err(TxnError::DanglingParent(*parent));
                }
            }
        }
        let mut seed = String::new();
        for parent in &parents {
            seed.push_str(&format!("{:016x}:", parent.0));
        }
        seed.push_str(branch);
        seed.push(':');
        seed.push_str(message);
        let mut id = CommitId(fnv1a64(seed.as_bytes()));
        // Content-addressed ids can collide for identical messages; nudge until
        // the id is free so two commits never alias.
        while self.commits.contains_key(&id) {
            id = CommitId(id.0.wrapping_add(1));
        }
        let commit = Commit {
            id,
            parents,
            branch: branch.to_string(),
            message: message.to_string(),
            changes,
        };
        self.commits.insert(id, commit);
        self.branches.insert(branch.to_string(), id);
        Ok(id)
    }

    /// Commit with row-level changes attached (a patch).
    pub fn commit_changes_on(
        &mut self,
        branch: &str,
        parents: Vec<CommitId>,
        message: impl Into<String>,
        changes: Vec<Change>,
    ) -> Result<CommitId, TxnError> {
        let head = self
            .branches
            .get(branch)
            .copied()
            .ok_or_else(|| TxnError::UnknownBranch(branch.to_string()))?;
        if !parents.contains(&head) {
            return Err(TxnError::NonFastForward {
                expected: head,
                actual: parents.first().copied().unwrap_or(head),
            });
        }
        self.new_commit_with(parents, branch, &message.into(), changes)
    }

    pub fn changes_of(&self, commit: CommitId) -> &[Change] {
        self.commits
            .get(&commit)
            .map(|commit| commit.changes.as_slice())
            .unwrap_or(&[])
    }

    /// Merge two commits change sets; same row with a different op conflicts.
    pub fn merge_changes(&self, ours: CommitId, theirs: CommitId) -> MergeResult {
        let mut conflicts = Vec::new();
        let mut changes: Vec<Change> = self.changes_of(ours).to_vec();
        for change in self.changes_of(theirs) {
            match changes
                .iter()
                .find(|existing| existing.table == change.table && existing.key == change.key)
            {
                Some(existing) if existing.op != change.op => {
                    conflicts.push((change.table, change.key));
                }
                Some(_) => {}
                None => changes.push(*change),
            }
        }
        MergeResult { changes, conflicts }
    }

    /// Merge `other` into the branch, rejecting row-level conflicts.
    pub fn merge_write_checked(
        &mut self,
        txn: &WriteTxn,
        other: CommitId,
        message: impl Into<String>,
    ) -> Result<CommitId, TxnError> {
        let head = self
            .branches
            .get(&txn.branch)
            .copied()
            .ok_or_else(|| TxnError::UnknownBranch(txn.branch.clone()))?;
        if head != txn.expected_head {
            return Err(TxnError::NonFastForward {
                expected: txn.expected_head,
                actual: head,
            });
        }
        let merged = self.merge_changes(head, other);
        if let Some((table, key)) = merged.conflicts.first() {
            return Err(TxnError::Conflict {
                table: *table,
                key: *key,
            });
        }
        self.new_commit_with(vec![head, other], &txn.branch, &message.into(), merged.changes)
    }
    /// True when `ancestor` is reachable from `descendant` through parents.
    pub fn is_ancestor(&self, ancestor: CommitId, descendant: CommitId) -> bool {
        if ancestor == descendant {
            return true;
        }
        let mut stack = vec![descendant];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(current) = stack.pop() {
            if !seen.insert(current) {
                continue;
            }
            let Some(commit) = self.commits.get(&current) else {
                continue;
            };
            for parent in &commit.parents {
                if *parent == ancestor {
                    return true;
                }
                stack.push(*parent);
            }
        }
        false
    }

    /// Best common ancestor, preferring the most recent (shortest distance).
    pub fn merge_base(&self, left: CommitId, right: CommitId) -> Option<CommitId> {
        let left_ancestors = self.ancestors(left);
        let mut best: Option<(usize, CommitId)> = None;
        for ancestor in self.ancestors(right) {
            if left_ancestors.contains(&ancestor) {
                let distance = self.distance(ancestor, left).unwrap_or(usize::MAX);
                if best.is_none_or(|(current, _)| distance < current) {
                    best = Some((distance, ancestor));
                }
            }
        }
        best.map(|(_, id)| id)
    }

    fn ancestors(&self, start: CommitId) -> std::collections::BTreeSet<CommitId> {
        let mut out = std::collections::BTreeSet::new();
        let mut stack = vec![start];
        while let Some(current) = stack.pop() {
            if !out.insert(current) {
                continue;
            }
            if let Some(commit) = self.commits.get(&current) {
                stack.extend(commit.parents.iter().copied());
            }
        }
        out
    }

    fn distance(&self, ancestor: CommitId, descendant: CommitId) -> Option<usize> {
        if ancestor == descendant {
            return Some(0);
        }
        let mut frontier = vec![(descendant, 0usize)];
        let mut seen = std::collections::BTreeSet::new();
        while let Some((current, depth)) = frontier.pop() {
            if !seen.insert(current) {
                continue;
            }
            if let Some(commit) = self.commits.get(&current) {
                for parent in &commit.parents {
                    if *parent == ancestor {
                        return Some(depth + 1);
                    }
                    frontier.push((*parent, depth + 1));
                }
            }
        }
        None
    }

    pub fn begin_read(&self, branch: &str) -> Result<ReadTxn, TxnError> {
        let snapshot = self
            .branches
            .get(branch)
            .copied()
            .ok_or_else(|| TxnError::UnknownBranch(branch.to_string()))?;
        Ok(ReadTxn {
            branch: branch.to_string(),
            snapshot,
            isolation: Isolation::Snapshot,
        })
    }

    pub fn begin_write(&self, branch: &str) -> Result<WriteTxn, TxnError> {
        let head = self
            .branches
            .get(branch)
            .copied()
            .ok_or_else(|| TxnError::UnknownBranch(branch.to_string()))?;
        Ok(WriteTxn {
            branch: branch.to_string(),
            base: head,
            expected_head: head,
            isolation: Isolation::Snapshot,
        })
    }

    /// Commit a write transaction.  Rejects when the branch moved since begin,
    /// which is the optimistic conflict check: no locks were taken.
    pub fn commit_write(&mut self, txn: &WriteTxn, message: impl Into<String>) -> Result<CommitId, TxnError> {
        let head = self
            .branches
            .get(&txn.branch)
            .copied()
            .ok_or_else(|| TxnError::UnknownBranch(txn.branch.clone()))?;
        if head != txn.expected_head {
            return Err(TxnError::NonFastForward {
                expected: txn.expected_head,
                actual: head,
            });
        }
        self.new_commit(vec![txn.base], &txn.branch, &message.into())
    }

    /// Resolve a conflict by writing a merge commit with both parents.
    pub fn merge_write(
        &mut self,
        txn: &WriteTxn,
        other: CommitId,
        message: impl Into<String>,
    ) -> Result<CommitId, TxnError> {
        let head = self
            .branches
            .get(&txn.branch)
            .copied()
            .ok_or_else(|| TxnError::UnknownBranch(txn.branch.clone()))?;
        self.new_commit(vec![head, other], &txn.branch, &message.into())
    }
}
