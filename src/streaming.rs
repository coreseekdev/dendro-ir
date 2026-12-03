//! Streaming/stateful execution contract (H4).
//!
//! The IR models streaming properties and a keyed state store; the host decides
//! where state lives.  `MemoryStateStore` is the reference implementation.

use std::collections::{BTreeMap, VecDeque};

use crate::scalar::Value;
use crate::window::FrameMode;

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

    /// Build the operator from the plan's `StreamingSpec` so watermark lag is a
    /// plan property rather than a duplicated constant in the host.
    pub fn from_spec(spec: StreamingSpec) -> Self {
        Self::new(spec.watermark_lag_ms)
    }

    /// Returns the next rank, or `None` when the row is late.
    pub fn push(&mut self, partition: &[u8], timestamp: i64) -> Option<u64> {
        self.push_with_side_output(partition, timestamp, &mut Vec::new())
    }

    /// Same as `push`, but appends late timestamps to `late` so the host can
    /// route them to a side output instead of silently dropping them.
    pub fn push_with_side_output(
        &mut self,
        partition: &[u8],
        timestamp: i64,
        late: &mut Vec<i64>,
    ) -> Option<u64> {
        if self.watermark.is_late(timestamp, self.lag_ms) {
            self.dropped_late += 1;
            late.push(timestamp);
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameAgg {
    pub sum: i64,
    pub count: u64,
}

/// Cross-batch window frame state for ROWS/GROUPS with `preceding` + CURRENT ROW.
/// The stream must arrive ordered by the key; peers are equal keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameState {
    mode: FrameMode,
    preceding: usize,
    rows: VecDeque<i64>,
    groups: VecDeque<(i64, Vec<i64>)>,
}

impl FrameState {
    pub fn new(mode: FrameMode, preceding: usize) -> Self {
        Self {
            mode,
            preceding,
            rows: VecDeque::new(),
            groups: VecDeque::new(),
        }
    }

    pub fn push(&mut self, order: i64, value: i64) -> FrameAgg {
        match self.mode {
            FrameMode::Rows => {
                self.rows.push_back(value);
                while self.rows.len() > self.preceding + 1 {
                    self.rows.pop_front();
                }
                let sum = self.rows.iter().sum();
                FrameAgg {
                    sum,
                    count: self.rows.len() as u64,
                }
            }
            FrameMode::Groups | FrameMode::Range => {
                match self.groups.back_mut() {
                    Some((key, values)) if *key == order => values.push(value),
                    _ => self.groups.push_back((order, vec![value])),
                }
                while self.groups.len() > self.preceding + 1 {
                    self.groups.pop_front();
                }
                let mut sum = 0i64;
                let mut count = 0u64;
                for (_, values) in &self.groups {
                    sum += values.iter().sum::<i64>();
                    count += values.len() as u64;
                }
                FrameAgg { sum, count }
            }
        }
    }
}

/// Retraction-aware sum: inserts add, deletes subtract the stored value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RetractingSum {
    entries: BTreeMap<StateKey, i64>,
    total: i64,
}

impl RetractingSum {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, retraction: &Retraction) -> i64 {
        match retraction {
            Retraction::Insert { key, value } => {
                if let Value::Int(value) = value {
                    self.entries.insert(key.clone(), *value);
                    self.total += value;
                }
            }
            Retraction::Delete { key } => {
                if let Some(value) = self.entries.remove(key) {
                    self.total -= value;
                }
            }
        }
        self.total
    }

    pub fn total(&self) -> i64 {
        self.total
    }

    pub fn snapshot(&self) -> (BTreeMap<StateKey, i64>, i64) {
        (self.entries.clone(), self.total)
    }

    pub fn restore(&mut self, snapshot: (BTreeMap<StateKey, i64>, i64)) {
        self.entries = snapshot.0;
        self.total = snapshot.1;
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

type StateSnapshot = (BTreeMap<StateKey, Value>, BTreeMap<StateKey, u64>);

#[derive(Clone, Debug, Default)]
pub struct MemoryStateStore {
    live: BTreeMap<StateKey, Value>,
    /// Insertion timestamp per key, used by state TTL.  A key written through
    /// `put` has no timestamp and therefore never expires by age.
    timestamps: BTreeMap<StateKey, u64>,
    history: BTreeMap<u64, StateSnapshot>,
    epoch: u64,
}

impl MemoryStateStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a value and record when it arrived, enabling TTL expiry.
    pub fn put_at(&mut self, key: StateKey, value: Value, timestamp_ms: u64) {
        self.live.insert(key.clone(), value);
        self.timestamps.insert(key, timestamp_ms);
    }

    pub fn timestamp(&self, key: &StateKey) -> Option<u64> {
        self.timestamps.get(key).copied()
    }

    /// Drop keys older than `ttl_ms` at `now_ms`; returns the number removed.
    pub fn expire(&mut self, now_ms: u64, ttl_ms: u64) -> usize {
        let dead: Vec<StateKey> = self
            .timestamps
            .iter()
            .filter(|(_, inserted)| now_ms.saturating_sub(**inserted) >= ttl_ms)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &dead {
            self.live.remove(key);
            self.timestamps.remove(key);
        }
        dead.len()
    }

    pub fn len(&self) -> usize {
        self.live.len()
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
}

impl StateStore for MemoryStateStore {
    fn get(&self, key: &StateKey) -> Option<&Value> {
        self.live.get(key)
    }

    fn put(&mut self, key: StateKey, value: Value) {
        self.timestamps.remove(&key);
        self.live.insert(key, value);
    }

    fn remove(&mut self, key: &StateKey) {
        self.live.remove(key);
        self.timestamps.remove(key);
    }

    fn checkpoint(&mut self) -> u64 {
        self.epoch += 1;
        self.history
            .insert(self.epoch, (self.live.clone(), self.timestamps.clone()));
        self.epoch
    }

    fn restore(&mut self, epoch: u64) -> Result<(), String> {
        let (live, timestamps) = self
            .history
            .get(&epoch)
            .ok_or_else(|| format!("state epoch {epoch} is missing"))?;
        self.live = live.clone();
        self.timestamps = timestamps.clone();
        self.epoch = epoch;
        Ok(())
    }

    fn epoch(&self) -> u64 {
        self.epoch
    }
}
