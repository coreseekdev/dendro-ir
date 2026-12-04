//! Exactly-once streaming execution (H19): source offsets and operator state
//! commit as one checkpoint, so a restart neither replays nor loses rows.

use std::collections::BTreeMap;

use crate::streaming::{Retraction, RetractingSum, StateKey, Watermark};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StateBackend {
    #[default]
    Memory,
    RocksDb,
    Remote,
}

/// Frozen operator state: the retraction sum plus its per-key values.
#[derive(Clone, Debug, PartialEq)]
pub struct StateSnapshot {
    pub entries: BTreeMap<StateKey, i64>,
    pub total: i64,
}

/// One atomic checkpoint: offsets, state and watermark belong to the same
/// barrier.  A restart restores all three or none.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamCheckpoint {
    pub offsets: BTreeMap<u32, u64>,
    pub state: StateSnapshot,
    pub watermark: Option<i64>,
    pub rescale_epoch: u64,
    pub backend: StateBackend,
}

/// Reference exactly-once executor for one keyed aggregation.
#[derive(Clone, Debug)]
pub struct StreamingExecutor {
    sum: RetractingSum,
    watermark: Watermark,
    offsets: BTreeMap<u32, u64>,
    lag_ms: u64,
    rescale_epoch: u64,
    backend: StateBackend,
}

impl StreamingExecutor {
    pub fn new(lag_ms: u64, backend: StateBackend) -> Self {
        Self {
            sum: RetractingSum::new(),
            watermark: Watermark::new(),
            offsets: BTreeMap::new(),
            lag_ms,
            rescale_epoch: 0,
            backend,
        }
    }

    pub fn total(&self) -> i64 {
        self.sum.total()
    }

    pub fn watermark(&self) -> Option<i64> {
        self.watermark.current()
    }

    pub fn offset(&self, source: u32) -> Option<u64> {
        self.offsets.get(&source).copied()
    }

    /// Apply an insert at `offset`.  Returns false when the offset was already
    /// committed (redelivery) or the row is late; in both cases the offset is
    /// recorded so redelivery stays idempotent.
    pub fn insert(
        &mut self,
        source: u32,
        offset: u64,
        key: impl Into<Vec<u8>>,
        value: i64,
        timestamp: i64,
    ) -> Result<bool, String> {
        self.apply(
            source,
            offset,
            Retraction::Insert {
                key: StateKey::new(source, key),
                value: crate::scalar::Value::Int(value),
            },
            timestamp,
        )
    }

    pub fn delete(
        &mut self,
        source: u32,
        offset: u64,
        key: impl Into<Vec<u8>>,
        timestamp: i64,
    ) -> Result<bool, String> {
        self.apply(
            source,
            offset,
            Retraction::Delete {
                key: StateKey::new(source, key),
            },
            timestamp,
        )
    }

    fn apply(
        &mut self,
        source: u32,
        offset: u64,
        retraction: Retraction,
        timestamp: i64,
    ) -> Result<bool, String> {
        if let Some(last) = self.offsets.get(&source) {
            if offset <= *last {
                return Ok(false);
            }
            if offset != last + 1 {
                return Err(format!("offset gap on source {source}: {} -> {offset}", last + 1));
            }
        }
        self.offsets.insert(source, offset);
        if self.watermark.is_late(timestamp, self.lag_ms) {
            return Ok(false);
        }
        self.watermark.advance(timestamp);
        self.sum.apply(&retraction);
        Ok(true)
    }

    pub fn checkpoint(&self) -> StreamCheckpoint {
        let (entries, total) = self.sum.snapshot();
        StreamCheckpoint {
            offsets: self.offsets.clone(),
            state: StateSnapshot { entries, total },
            watermark: self.watermark.current(),
            rescale_epoch: self.rescale_epoch,
            backend: self.backend,
        }
    }

    /// Restore offsets, state and watermark together.
    pub fn restore(&mut self, checkpoint: &StreamCheckpoint) {
        self.offsets = checkpoint.offsets.clone();
        self.sum.restore((checkpoint.state.entries.clone(), checkpoint.state.total));
        self.watermark = Watermark::new();
        if let Some(watermark) = checkpoint.watermark {
            self.watermark.advance(watermark);
        }
        self.rescale_epoch = checkpoint.rescale_epoch;
        self.backend = checkpoint.backend;
    }

    /// Simulate a rescale: state and offsets are handed to the new epoch.
    pub fn rescale(&mut self, epoch: u64) -> Result<StreamCheckpoint, String> {
        if epoch <= self.rescale_epoch {
            return Err(format!("rescale epoch {epoch} does not advance {}", self.rescale_epoch));
        }
        self.rescale_epoch = epoch;
        Ok(self.checkpoint())
    }
}
