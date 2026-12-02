//! In-memory exchange hub with Arrow IPC framing.
//!
//! The hub is the reference data plane for fragment-to-fragment movement: a
//! producer encodes an Arrow RecordBatch as an IPC stream, the consumer decodes
//! it back into an ArrowChunk.  A real network transport can reuse the same
//! message framing and key.

use std::collections::{BTreeMap, VecDeque};
use std::io::Cursor;

use arrow_array::RecordBatch;
use arrow_ipc::reader::StreamReader;
use arrow_ipc::writer::StreamWriter;

use crate::arrow_chunk::ArrowChunk;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExchangeKey {
    pub source_fragment: u32,
    pub source_operator: u32,
    pub target_fragment: u32,
    pub target_operator: u32,
}

impl ExchangeKey {
    pub const fn new(
        source_fragment: u32,
        source_operator: u32,
        target_fragment: u32,
        target_operator: u32,
    ) -> Self {
        Self {
            source_fragment,
            source_operator,
            target_fragment,
            target_operator,
        }
    }
}

#[derive(Default)]
pub struct ExchangeHub {
    queues: BTreeMap<ExchangeKey, VecDeque<Vec<u8>>>,
}

impl ExchangeHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn send(&mut self, key: ExchangeKey, chunk: &ArrowChunk) -> Result<usize, String> {
        let bytes = encode_batch(chunk.batch())?;
        let len = bytes.len();
        self.queues.entry(key).or_default().push_back(bytes);
        Ok(len)
    }

    pub fn recv(&mut self, key: ExchangeKey) -> Result<Option<ArrowChunk>, String> {
        let Some(bytes) = self.queues.get_mut(&key).and_then(VecDeque::pop_front) else {
            return Ok(None);
        };
        let batch = decode_batch(&bytes)?;
        Ok(Some(ArrowChunk::new(batch, None)?))
    }

    pub fn pending(&self, key: ExchangeKey) -> usize {
        self.queues.get(&key).map_or(0, VecDeque::len)
    }

    pub fn is_empty(&self) -> bool {
        self.queues.values().all(VecDeque::is_empty)
    }
}

pub fn encode_batch(batch: &RecordBatch) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    {
        let mut writer = StreamWriter::try_new(&mut bytes, batch.schema().as_ref())
            .map_err(|error| format!("exchange: writer init: {error}"))?;
        writer
            .write(batch)
            .map_err(|error| format!("exchange: write: {error}"))?;
        writer
            .finish()
            .map_err(|error| format!("exchange: finish: {error}"))?;
    }
    Ok(bytes)
}

pub fn decode_batch(bytes: &[u8]) -> Result<RecordBatch, String> {
    let cursor = Cursor::new(bytes);
    let mut reader = StreamReader::try_new(cursor, None)
        .map_err(|error| format!("exchange: reader: {error}"))?;
    reader
        .next()
        .ok_or_else(|| "exchange: empty IPC stream".to_string())?
        .map_err(|error| format!("exchange: read: {error}"))
}

pub trait ExchangeTransport {
    fn send(&mut self, key: ExchangeKey, chunk: &ArrowChunk) -> Result<usize, String>;
    fn recv(&mut self, key: ExchangeKey) -> Result<Option<ArrowChunk>, String>;
}

impl ExchangeTransport for ExchangeHub {
    fn send(&mut self, key: ExchangeKey, chunk: &ArrowChunk) -> Result<usize, String> {
        ExchangeHub::send(self, key, chunk)
    }

    fn recv(&mut self, key: ExchangeKey) -> Result<Option<ArrowChunk>, String> {
        ExchangeHub::recv(self, key)
    }
}

pub struct ExchangeClient<T> {
    transport: T,
    max_attempts: usize,
    cancelled: bool,
}

impl<T: ExchangeTransport> ExchangeClient<T> {
    pub fn new(transport: T, max_attempts: usize) -> Self {
        Self {
            transport,
            max_attempts: max_attempts.max(1),
            cancelled: false,
        }
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    pub fn send(&mut self, key: ExchangeKey, chunk: &ArrowChunk) -> Result<usize, String> {
        if self.cancelled {
            return Err("exchange: cancelled".to_string());
        }
        let mut last = None;
        for _ in 0..self.max_attempts {
            match self.transport.send(key, chunk) {
                Ok(bytes) => return Ok(bytes),
                Err(error) => last = Some(error),
            }
        }
        Err(last.unwrap_or_else(|| "exchange: send failed".to_string()))
    }

    pub fn recv(&mut self, key: ExchangeKey) -> Result<Option<ArrowChunk>, String> {
        if self.cancelled {
            return Err("exchange: cancelled".to_string());
        }
        let mut last = None;
        for _ in 0..self.max_attempts {
            match self.transport.recv(key) {
                Ok(chunk) => return Ok(chunk),
                Err(error) => last = Some(error),
            }
        }
        Err(last.unwrap_or_else(|| "exchange: recv failed".to_string()))
    }

    pub fn into_inner(self) -> T {
        self.transport
    }
}
