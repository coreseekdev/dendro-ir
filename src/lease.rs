//! Snapshot leases and GC coordination (H22).
//!
//! A long-running query holds a lease on the commit it reads; GC may not move
//! its safe point past the oldest active lease, so the query keeps seeing a
//! stable snapshot.

use std::collections::BTreeMap;

use crate::storage::MemoryStorage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotLease {
    pub id: u64,
    pub commit: i64,
    pub expires_at: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SnapshotRegistry {
    leases: BTreeMap<u64, SnapshotLease>,
    next: u64,
}

impl SnapshotRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn acquire(&mut self, commit: i64, ttl_ms: u64, now_ms: u64) -> SnapshotLease {
        self.next += 1;
        let lease = SnapshotLease {
            id: self.next,
            commit,
            expires_at: now_ms.saturating_add(ttl_ms),
        };
        self.leases.insert(lease.id, lease);
        lease
    }

    /// Extend a lease; returns false when it already expired or is unknown.
    pub fn renew(&mut self, id: u64, ttl_ms: u64, now_ms: u64) -> bool {
        match self.leases.get_mut(&id) {
            Some(lease) if lease.expires_at >= now_ms => {
                lease.expires_at = now_ms.saturating_add(ttl_ms);
                true
            }
            _ => false,
        }
    }

    pub fn release(&mut self, id: u64) -> bool {
        self.leases.remove(&id).is_some()
    }

    /// Drop expired leases; returns how many were removed.
    pub fn expire(&mut self, now_ms: u64) -> usize {
        let before = self.leases.len();
        self.leases.retain(|_, lease| lease.expires_at >= now_ms);
        before - self.leases.len()
    }

    pub fn len(&self) -> usize {
        self.leases.len()
    }

    pub fn is_empty(&self) -> bool {
        self.leases.is_empty()
    }

    /// Oldest commit still pinned by an unexpired lease.
    pub fn active_min(&self, now_ms: u64) -> Option<i64> {
        self.leases
            .values()
            .filter(|lease| lease.expires_at >= now_ms)
            .map(|lease| lease.commit)
            .min()
    }

    /// GC may advance to the newest commit when nothing is leased.
    pub fn safe_point(&self, now_ms: u64, latest_commit: i64) -> i64 {
        self.active_min(now_ms).unwrap_or(latest_commit)
    }
}

/// GC using the lease-derived safe point.  Expired leases are dropped first.
pub fn gc_with_leases(
    storage: &mut MemoryStorage,
    registry: &mut SnapshotRegistry,
    now_ms: u64,
    latest_commit: i64,
) -> usize {
    registry.expire(now_ms);
    let safe_point = registry.safe_point(now_ms, latest_commit);
    storage.gc(safe_point)
}
