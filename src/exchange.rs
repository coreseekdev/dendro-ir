//! In-memory exchange hub with Arrow IPC framing.
//!
//! The hub is the reference data plane for fragment-to-fragment movement: a
//! producer encodes an Arrow RecordBatch as an IPC stream, the consumer decodes
//! it back into an ArrowChunk.  A real network transport can reuse the same
//! message framing and key.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Cursor, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExchangeCheckpoint {
    pub epoch: u64,
    pub in_flight: usize,
}

pub struct ExchangeClient<T> {
    transport: T,
    retry: crate::fault::RetryPolicy,
    cancelled: bool,
    max_in_flight: Option<usize>,
    in_flight: usize,
    epoch: u64,
}

impl<T: ExchangeTransport> ExchangeClient<T> {
    pub fn new(transport: T, max_attempts: usize) -> Self {
        Self {
            transport,
            retry: crate::fault::RetryPolicy::new(max_attempts as u32, 0),
            cancelled: false,
            max_in_flight: None,
            in_flight: 0,
            epoch: 0,
        }
    }

    pub fn checkpoint(&self) -> ExchangeCheckpoint {
        ExchangeCheckpoint {
            epoch: self.epoch,
            in_flight: self.in_flight,
        }
    }

    /// Resume a client from a checkpoint (e.g. after a transport failure).
    pub fn resume(&mut self, checkpoint: &ExchangeCheckpoint) {
        self.epoch = checkpoint.epoch;
        self.in_flight = checkpoint.in_flight;
    }

    /// Cap outstanding (sent but not yet received) chunks.  A send beyond the
    /// cap fails immediately with a backpressure error instead of queueing.
    /// Reuse the distributed retry contract for transport attempts.
    pub fn with_retry_policy(mut self, policy: crate::fault::RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    pub fn with_max_in_flight(mut self, limit: usize) -> Self {
        self.max_in_flight = Some(limit.max(1));
        self
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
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
        if let Some(limit) = self.max_in_flight {
            if self.in_flight >= limit {
                return Err(format!(
                    "exchange: backpressure: {}/{limit} chunks in flight",
                    self.in_flight
                ));
            }
        }
        let mut last = None;
        for _ in 0..self.retry.max_attempts {
            match self.transport.send(key, chunk) {
                Ok(bytes) => {
                    self.in_flight += 1;
                    self.epoch += 1;
                    return Ok(bytes);
                }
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
        for _ in 0..self.retry.max_attempts {
            match self.transport.recv(key) {
                Ok(chunk) => {
                    if chunk.is_some() {
                        self.in_flight = self.in_flight.saturating_sub(1);
                    }
                    return Ok(chunk);
                }
                Err(error) => last = Some(error),
            }
        }
        Err(last.unwrap_or_else(|| "exchange: recv failed".to_string()))
    }

    pub fn into_inner(self) -> T {
        self.transport
    }
}

pub struct TcpExchangeServer {
    addr: SocketAddr,
    _handle: JoinHandle<()>,
}

impl TcpExchangeServer {
    pub fn start() -> Result<Self, String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|error| format!("exchange tcp bind: {error}"))?;
        let addr = listener
            .local_addr()
            .map_err(|error| format!("exchange tcp addr: {error}"))?;
        let hub = Arc::new(Mutex::new(ExchangeHub::new()));
        let handle = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let hub = Arc::clone(&hub);
                let _ = handle_tcp(stream, &hub);
            }
        });
        Ok(Self {
            addr,
            _handle: handle,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

pub struct TcpExchangeTransport {
    addr: SocketAddr,
}

impl TcpExchangeTransport {
    pub fn new(addr: SocketAddr) -> Self {
        Self { addr }
    }
}

impl ExchangeTransport for TcpExchangeTransport {
    fn send(&mut self, key: ExchangeKey, chunk: &ArrowChunk) -> Result<usize, String> {
        let bytes = encode_batch(chunk.batch())?;
        let response = request(self.addr, 0, key, &bytes)?;
        if response.0 != 0 {
            return Err(String::from_utf8_lossy(&response.1).into_owned());
        }
        Ok(bytes.len())
    }

    fn recv(&mut self, key: ExchangeKey) -> Result<Option<ArrowChunk>, String> {
        let response = request(self.addr, 1, key, &[])?;
        match response.0 {
            0 => {
                let batch = decode_batch(&response.1)?;
                Ok(Some(ArrowChunk::new(batch, None)?))
            }
            1 => Ok(None),
            _ => Err(String::from_utf8_lossy(&response.1).into_owned()),
        }
    }
}

fn handle_tcp(mut stream: TcpStream, hub: &Mutex<ExchangeHub>) -> Result<(), String> {
    let mut op = [0u8; 1];
    stream
        .read_exact(&mut op)
        .map_err(|error| format!("exchange tcp read op: {error}"))?;
    let key = read_key(&mut stream)?;
    let len = read_u32(&mut stream)? as usize;
    let mut payload = vec![0u8; len];
    stream
        .read_exact(&mut payload)
        .map_err(|error| format!("exchange tcp read payload: {error}"))?;
    let result = match op[0] {
        0 => {
            let batch = decode_batch(&payload)?;
            let chunk = ArrowChunk::new(batch, None)?;
            let mut hub = hub.lock().map_err(|_| "exchange tcp lock".to_string())?;
            hub.send(key, &chunk)?;
            Ok((0u8, Vec::new()))
        }
        1 => {
            let mut hub = hub.lock().map_err(|_| "exchange tcp lock".to_string())?;
            match hub.recv(key)? {
                Some(chunk) => Ok((0u8, encode_batch(chunk.batch())?)),
                None => Ok((1u8, Vec::new())),
            }
        }
        other => Err(format!("exchange tcp unknown op {other}")),
    };
    let (status, bytes) = match result {
        Ok(value) => value,
        Err(error) => (2u8, error.into_bytes()),
    };
    stream
        .write_all(&[status])
        .and_then(|_| stream.write_all(&(bytes.len() as u32).to_be_bytes()))
        .and_then(|_| stream.write_all(&bytes))
        .map_err(|error| format!("exchange tcp write: {error}"))
}

fn request(
    addr: SocketAddr,
    op: u8,
    key: ExchangeKey,
    payload: &[u8],
) -> Result<(u8, Vec<u8>), String> {
    let mut stream =
        TcpStream::connect(addr).map_err(|error| format!("exchange tcp connect: {error}"))?;
    stream
        .write_all(&[op])
        .and_then(|_| stream.write_all(&key.source_fragment.to_be_bytes()))
        .and_then(|_| stream.write_all(&key.source_operator.to_be_bytes()))
        .and_then(|_| stream.write_all(&key.target_fragment.to_be_bytes()))
        .and_then(|_| stream.write_all(&key.target_operator.to_be_bytes()))
        .and_then(|_| stream.write_all(&(payload.len() as u32).to_be_bytes()))
        .and_then(|_| stream.write_all(payload))
        .map_err(|error| format!("exchange tcp request: {error}"))?;
    let mut status = [0u8; 1];
    stream
        .read_exact(&mut status)
        .map_err(|error| format!("exchange tcp status: {error}"))?;
    let len = read_u32(&mut stream)? as usize;
    let mut bytes = vec![0u8; len];
    stream
        .read_exact(&mut bytes)
        .map_err(|error| format!("exchange tcp response: {error}"))?;
    Ok((status[0], bytes))
}

fn read_key(stream: &mut TcpStream) -> Result<ExchangeKey, String> {
    Ok(ExchangeKey::new(
        read_u32(stream)?,
        read_u32(stream)?,
        read_u32(stream)?,
        read_u32(stream)?,
    ))
}

fn read_u32(stream: &mut TcpStream) -> Result<u32, String> {
    let mut bytes = [0u8; 4];
    stream
        .read_exact(&mut bytes)
        .map_err(|error| format!("exchange tcp read u32: {error}"))?;
    Ok(u32::from_be_bytes(bytes))
}

