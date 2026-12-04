//! Operations runbook contract (H29): backup/PITR, health and metrics export.

use std::collections::BTreeMap;

use crate::bitcode::VersionPolicy;
use crate::scalar::Value;
use crate::storage::MemoryStorage;
use crate::telemetry::Metrics;
use crate::wal::{StorageCheckpoint, WalRecord, WriteAheadLog};

#[derive(Clone, Debug)]
pub struct Backup {
    pub checkpoint: StorageCheckpoint,
    pub wal: WriteAheadLog,
}

impl Backup {
    pub fn capture(checkpoint: &StorageCheckpoint, wal: &WriteAheadLog) -> Self {
        Self {
            checkpoint: checkpoint.clone(),
            wal: wal.clone(),
        }
    }

    /// Restore every durable record after the checkpoint.
    pub fn restore(&self) -> MemoryStorage {
        let mut storage = MemoryStorage::new(0);
        self.wal
            .replay_into(&mut storage, self.checkpoint.wal_lsn);
        storage
    }

    /// Point-in-time recovery: stop at the first record newer than `commit`.
    pub fn restore_to(&self, commit: i64) -> MemoryStorage {
        let mut storage = MemoryStorage::new(0);
        for record in self.wal.records().iter().skip(self.checkpoint.wal_lsn as usize) {
            let record_commit = match record {
                WalRecord::Insert { commit, .. }
                | WalRecord::Delete { commit, .. }
                | WalRecord::Commit { commit } => *commit,
            };
            if record_commit > commit {
                break;
            }
            match record {
                WalRecord::Insert {
                    table,
                    key,
                    commit,
                    row,
                } => storage.insert(*table, *key, *commit, row.clone()),
                WalRecord::Delete { table, key, commit } => storage.delete(*table, *key, *commit),
                WalRecord::Commit { .. } => {}
            }
        }
        storage
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthStatus {
    Healthy,
    Degraded,
    Unhealthy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HealthReport {
    pub checks: BTreeMap<String, bool>,
}

impl HealthReport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(mut self, name: impl Into<String>, ok: bool) -> Self {
        self.checks.insert(name.into(), ok);
        self
    }

    pub fn status(&self) -> HealthStatus {
        if self.checks.is_empty() || self.checks.values().all(|ok| *ok) {
            HealthStatus::Healthy
        } else if self.checks.values().any(|ok| *ok) {
            HealthStatus::Degraded
        } else {
            HealthStatus::Unhealthy
        }
    }
}

/// Prometheus text exposition for the collected metrics.
pub fn export_metrics(metrics: &Metrics) -> String {
    let mut out = String::new();
    for sample in metrics.samples() {
        out.push_str(&sample.name);
        if !sample.labels.is_empty() {
            out.push('{');
            let labels: Vec<String> = sample
                .labels
                .iter()
                .map(|(key, value)| format!("{key}=\"{value}\""))
                .collect();
            out.push_str(&labels.join(","));
            out.push('}');
        }
        out.push(' ');
        out.push_str(&sample.value.to_string());
        out.push('\n');
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpgradeWindow {
    pub policy: VersionPolicy,
    pub write: u32,
}

impl UpgradeWindow {
    pub fn can_read(&self, version: u32) -> bool {
        self.policy.can_read(version)
    }

    pub fn can_write(&self, version: u32) -> bool {
        version == self.write && self.policy.can_read(version)
    }
}

pub fn first_row_value(storage: &MemoryStorage, table: u32, key: i64, commit: i64) -> Option<Value> {
    storage
        .row_at(table, key, commit)
        .and_then(|row| row.first().cloned())
}
