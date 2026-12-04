//! Shuffle service and worker health contract (H26).
//!
//! The host owns the network; this reference store fixes partition/epoch
//! semantics, idempotent reads, backpressure and worker liveness so failover
//! can be tested without a cluster.

use std::collections::{BTreeMap, BTreeSet};

use crate::arrow_chunk::ArrowChunk;
use crate::schedule::NodeId;

#[derive(Clone, Debug, Default)]
pub struct ShuffleStore {
    /// (map epoch, partition) -> written chunks.
    partitions: BTreeMap<(u64, u32), Vec<ArrowChunk>>,
    completed: BTreeSet<u64>,
    in_flight: usize,
    max_in_flight: Option<usize>,
}

impl ShuffleStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_max_in_flight(mut self, limit: usize) -> Self {
        self.max_in_flight = Some(limit.max(1));
        self
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Write one partition of `epoch`; returns the number of rows stored.
    pub fn write(&mut self, epoch: u64, partition: u32, chunk: ArrowChunk) -> Result<usize, String> {
        if self.completed.contains(&epoch) {
            return Err(format!("shuffle: epoch {epoch} is already complete"));
        }
        if let Some(limit) = self.max_in_flight {
            if self.in_flight >= limit {
                return Err(format!("shuffle: backpressure {}/{limit}", self.in_flight));
            }
        }
        let rows = chunk.len();
        self.partitions
            .entry((epoch, partition))
            .or_default()
            .push(chunk);
        self.in_flight += 1;
        Ok(rows)
    }

    /// Read a partition; repeated reads return the same data for retries.
    pub fn read(&mut self, epoch: u64, partition: u32) -> Vec<ArrowChunk> {
        let chunks = self
            .partitions
            .get(&(epoch, partition))
            .cloned()
            .unwrap_or_default();
        self.in_flight = self.in_flight.saturating_sub(chunks.len());
        chunks
    }

    pub fn written(&self, epoch: u64) -> Vec<u32> {
        self.partitions
            .keys()
            .filter(|(written_epoch, _)| *written_epoch == epoch)
            .map(|(_, partition)| *partition)
            .collect()
    }

    pub fn is_complete(&self, epoch: u64, partitions: u32) -> bool {
        (0..partitions).all(|partition| {
            self.partitions
                .get(&(epoch, partition))
                .is_some_and(|chunks| !chunks.is_empty())
        })
    }

    pub fn pending_chunks(&self, epoch: u64) -> usize {
        self.partitions
            .iter()
            .filter(|((written_epoch, _), _)| *written_epoch == epoch)
            .map(|(_, chunks)| chunks.len())
            .sum()
    }

    /// Mark an epoch consumed and release its partitions.
    pub fn ack(&mut self, epoch: u64) {
        self.partitions.retain(|(written_epoch, _), _| *written_epoch != epoch);
        self.completed.insert(epoch);
        self.in_flight = 0;
    }

    pub fn is_acked(&self, epoch: u64) -> bool {
        self.completed.contains(&epoch)
    }
}

/// Last-seen timestamps per worker; the host maps its heartbeat RPC onto
/// `beat` and uses `expired` to trigger fragment reassignment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkerHealth {
    last_seen: BTreeMap<u32, u64>,
}

impl WorkerHealth {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn beat(&mut self, node: NodeId, now_ms: u64) {
        self.last_seen.insert(node.0, now_ms);
    }

    pub fn alive(&self, now_ms: u64, timeout_ms: u64) -> Vec<NodeId> {
        self.last_seen
            .iter()
            .filter(|(_, seen)| now_ms.saturating_sub(**seen) <= timeout_ms)
            .map(|(node, _)| NodeId(*node))
            .collect()
    }

    pub fn expired(&self, now_ms: u64, timeout_ms: u64) -> Vec<NodeId> {
        self.last_seen
            .iter()
            .filter(|(_, seen)| now_ms.saturating_sub(**seen) > timeout_ms)
            .map(|(node, _)| NodeId(*node))
            .collect()
    }

    pub fn remove(&mut self, node: NodeId) -> bool {
        self.last_seen.remove(&node.0).is_some()
    }
}
