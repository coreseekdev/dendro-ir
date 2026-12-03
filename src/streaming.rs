//! Streaming/stateful execution contract (H4).
//!
//! The IR models streaming properties and a keyed state store; the host decides
//! where state lives.  `MemoryStateStore` is the reference implementation.

use std::collections::BTreeMap;

use crate::scalar::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamingSpec {
    /// Allowed lateness; rows older than watermark - lag are late.
    pub watermark_lag_ms: u64,
    pub state_ttl_ms: Option<u64>,
    /// Whether the operator emits retractions for updated keys.
    pub retractions: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Watermark {
    current: Option<i64>,
}

impl Watermark {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> Option<i64> {
        self.current
    }

    /// Advance monotonically; returns false when the timestamp is behind.
    pub fn advance(&mut self, timestamp: i64) -> bool {
        match self.current {
            Some(current) if timestamp <= current => false,
            _ => {
                self.current = Some(timestamp);
                true
            }
        }
    }

    /// A row is late when it is older than the watermark minus the allowed lag.
    pub fn is_late(&self, timestamp: i64, lag_ms: u64) -> bool {
        self.current
            .is_some_and(|current| timestamp < current.saturating_sub(lag_ms as i64))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StateKey {
    pub operator: u32,
    pub key: Vec<u8>,
}

impl StateKey {
    pub fn new(operator: u32, key: impl Into<Vec<u8>>) -> Self {
        Self {
            operator,
            key: key.into(),
        }
    }
}

/// Cross-batch row-number state: one counter per partition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RankingState {
    counts: BTreeMap<Vec<u8>, u64>,
}

impl RankingState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Next rank in the partition (1-based), continuing across batches.
    pub fn next(&mut self, partition: &[u8]) -> u64 {
        let count = self.counts.entry(partition.to_vec()).or_insert(0);
        *count += 1;
        *count
    }

    pub fn count(&self, partition: &[u8]) -> u64 {
        self.counts.get(partition).copied().unwrap_or(0)
    }

    pub fn snapshot(&self) -> BTreeMap<Vec<u8>, u64> {
        self.counts.clone()
    }

    pub fn restore(&mut self, snapshot: BTreeMap<Vec<u8>, u64>) {
        self.counts = snapshot;
    }
}

/// Reference streaming row-number operator: advances the watermark, drops late
/// rows and continues ranks across batches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamingRanking {
    state: RankingState,
    watermark: Watermark,
    lag_ms: u64,
    dropped_late: u64,
}

impl StreamingRanking {
    pub fn new(lag_ms: u64) -> Self {
        Self {
            lag_ms,
            ..Self::default()
        }
    }

    /// Returns the next rank, or `None` when the row is late.
    pub fn push(&mut self, partition: &[u8], timestamp: i64) -> Option<u64> {
        if self.watermark.is_late(timestamp, self.lag_ms) {
            self.dropped_late += 1;
            return None;
        }
        self.watermark.advance(timestamp);
        Some(self.state.next(partition))
    }

    pub fn watermark(&self) -> Option<i64> {
        self.watermark.current()
    }

    pub fn dropped_late(&self) -> u64 {
        self.dropped_late
    }

    pub fn checkpoint(&self) -> BTreeMap<Vec<u8>, u64> {
        self.state.snapshot()
    }

    pub fn restore(&mut self, snapshot: BTreeMap<Vec<u8>, u64>) {
        self.state.restore(snapshot);
    }
}

/// One state change emitted for a retraction-aware operator.
#[derive(Clone, Debug, PartialEq)]
pub enum Retraction {
    Insert { key: StateKey, value: Value },
    Delete { key: StateKey },
}

/// Apply a retraction to a keyed state store.
pub fn apply_retraction(store: &mut dyn StateStore, retraction: &Retraction) {
    match retraction {
        Retraction::Insert { key, value } => store.put(key.clone(), value.clone()),
        Retraction::Delete { key } => store.remove(key),
    }
}

pub trait StateStore {
    fn get(&self, key: &StateKey) -> Option<&Value>;
    fn put(&mut self, key: StateKey, value: Value);
    fn remove(&mut self, key: &StateKey);
    /// Persist the current state and return its epoch.
    fn checkpoint(&mut self) -> u64;
    /// Restore a previously persisted epoch.
    fn restore(&mut self, epoch: u64) -> Result<(), String>;
    fn epoch(&self) -> u64;
}

#[derive(Clone, Debug, Default)]
pub struct MemoryStateStore {
    live: BTreeMap<StateKey, Value>,
    history: BTreeMap<u64, BTreeMap<StateKey, Value>>,
    epoch: u64,
}

impl MemoryStateStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl StateStore for MemoryStateStore {
    fn get(&self, key: &StateKey) -> Option<&Value> {
        self.live.get(key)
    }

    fn put(&mut self, key: StateKey, value: Value) {
        self.live.insert(key, value);
    }

    fn remove(&mut self, key: &StateKey) {
        self.live.remove(key);
    }

    fn checkpoint(&mut self) -> u64 {
        self.epoch += 1;
        self.history.insert(self.epoch, self.live.clone());
        self.epoch
    }

    fn restore(&mut self, epoch: u64) -> Result<(), String> {
        let snapshot = self
            .history
            .get(&epoch)
            .ok_or_else(|| format!("state epoch {epoch} is missing"))?;
        self.live = snapshot.clone();
        self.epoch = epoch;
        Ok(())
    }

    fn epoch(&self) -> u64 {
        self.epoch
    }
}
