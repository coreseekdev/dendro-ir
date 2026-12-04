//! Durable file backend (H34): framed WAL, two-generation manifest and
//! replay.  Built on `Disk` so crash tests use `MemoryDisk`.

use crate::disk::{Disk, FileId, IoError};
use crate::plan_key::fnv1a64;
use crate::scalar::Value;
use crate::storage::MemoryStorage;
use crate::wal::{decode_value, encode_value, take, StorageCheckpoint, WalRecord};

const MAGIC: u32 = 0x4E44_5741;
const VERSION: u16 = 1;
const HEADER: usize = 10;

fn frame(record: &WalRecord) -> Vec<u8> {
    let payload = record.encode();
    let mut bytes = Vec::with_capacity(HEADER + payload.len() + 8);
    bytes.extend(MAGIC.to_le_bytes());
    bytes.extend(VERSION.to_le_bytes());
    bytes.extend((payload.len() as u32).to_le_bytes());
    bytes.extend(&payload);
    let checksum = fnv1a64(&bytes);
    bytes.extend(checksum.to_le_bytes());
    bytes
}

fn payload_frame(magic: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + payload.len() + 8);
    bytes.extend(magic.to_le_bytes());
    bytes.extend(VERSION.to_le_bytes());
    bytes.extend((payload.len() as u32).to_le_bytes());
    bytes.extend(payload);
    let checksum = fnv1a64(&bytes);
    bytes.extend(checksum.to_le_bytes());
    bytes
}

fn parse_payloads(magic: u32, bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut payloads = Vec::new();
    let mut cursor = 0usize;
    while cursor + HEADER + 8 <= bytes.len() {
        let found = u32::from_le_bytes(bytes[cursor..cursor + 4].try_into().expect("magic"));
        if found != magic {
            break;
        }
        let length = u32::from_le_bytes(bytes[cursor + 6..cursor + 10].try_into().expect("len")) as usize;
        let end = cursor + HEADER + length + 8;
        if end > bytes.len() {
            break;
        }
        let expected = u64::from_le_bytes(bytes[end - 8..end].try_into().expect("sum"));
        if fnv1a64(&bytes[cursor..end - 8]) != expected {
            break;
        }
        payloads.push(bytes[cursor + HEADER..cursor + HEADER + length].to_vec());
        cursor = end;
    }
    payloads
}

struct ParsedWal {
    records: Vec<WalRecord>,
    truncated_bytes: usize,
}

fn parse_frames(bytes: &[u8]) -> ParsedWal {
    let mut records = Vec::new();
    let mut cursor = 0usize;
    while cursor + HEADER + 8 <= bytes.len() {
        let magic = u32::from_le_bytes(bytes[cursor..cursor + 4].try_into().expect("magic"));
        if magic != MAGIC {
            break;
        }
        let length = u32::from_le_bytes(
            bytes[cursor + 6..cursor + 10]
                .try_into()
                .expect("length"),
        ) as usize;
        let end = cursor + HEADER + length + 8;
        if end > bytes.len() {
            break;
        }
        let payload = &bytes[cursor + HEADER..cursor + HEADER + length];
        let expected = u64::from_le_bytes(bytes[end - 8..end].try_into().expect("checksum"));
        if fnv1a64(&bytes[cursor..end - 8]) != expected {
            break;
        }
        match WalRecord::decode(payload) {
            Ok(record) => records.push(record),
            Err(_) => break,
        }
        cursor = end;
    }
    ParsedWal {
        records,
        truncated_bytes: bytes.len().saturating_sub(cursor),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRecord {
    pub id: u64,
    pub branch: String,
    pub parents: Vec<u64>,
    pub at_ms: u64,
}

impl CommitRecord {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.id.to_le_bytes());
        out.extend((self.branch.len() as u32).to_le_bytes());
        out.extend(self.branch.as_bytes());
        out.extend((self.parents.len() as u32).to_le_bytes());
        for parent in &self.parents {
            out.extend(parent.to_le_bytes());
        }
        out.extend(self.at_ms.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut cursor = 0usize;
        let id = u64::from_le_bytes(take(bytes, &mut cursor, 8)?.try_into().map_err(|_| "id")?);
        let len = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().map_err(|_| "len")?) as usize;
        let branch = String::from_utf8(take(bytes, &mut cursor, len)?.to_vec())
            .map_err(|_| "commit: utf8".to_string())?;
        let count = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().map_err(|_| "parents")?) as usize;
        let mut parents = Vec::with_capacity(count);
        for _ in 0..count {
            parents.push(u64::from_le_bytes(
                take(bytes, &mut cursor, 8)?.try_into().map_err(|_| "parent")?,
            ));
        }
        let at_ms = u64::from_le_bytes(take(bytes, &mut cursor, 8)?.try_into().map_err(|_| "time")?);
        Ok(Self {
            id,
            branch,
            parents,
            at_ms,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SegmentPayload {
    pub segment: u64,
    pub rows: Vec<Vec<Value>>,
}

impl SegmentPayload {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.segment.to_le_bytes());
        out.extend((self.rows.len() as u32).to_le_bytes());
        for row in &self.rows {
            out.extend((row.len() as u32).to_le_bytes());
            for value in row {
                encode_value(value, &mut out);
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut cursor = 0usize;
        let segment = u64::from_le_bytes(take(bytes, &mut cursor, 8)?.try_into().map_err(|_| "segment")?);
        let rows = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().map_err(|_| "rows")?) as usize;
        let mut decoded = Vec::with_capacity(rows);
        for _ in 0..rows {
            let columns = u32::from_le_bytes(take(bytes, &mut cursor, 4)?.try_into().map_err(|_| "columns")?) as usize;
            let mut row = Vec::with_capacity(columns);
            for _ in 0..columns {
                row.push(decode_value(bytes, &mut cursor)?);
            }
            decoded.push(row);
        }
        Ok(Self {
            segment,
            rows: decoded,
        })
    }
}

#[derive(Clone, Debug)]
pub struct RecoveredState {
    pub storage: MemoryStorage,
    pub checkpoint: Option<StorageCheckpoint>,
    pub commits: Vec<CommitRecord>,
    pub segments: Vec<SegmentPayload>,
    pub lsn: u64,
    pub truncated_bytes: usize,
}

pub struct FileBackend<D: Disk> {
    disk: D,
    wal: FileId,
    commit_log: FileId,
    segment_log: FileId,
    manifest: [FileId; 2],
    active: usize,
    next_lsn: u64,
    checkpoint: Option<StorageCheckpoint>,
}

impl<D: Disk> FileBackend<D> {
    pub fn new(disk: D) -> Self {
        Self {
            disk,
            wal: FileId(1),
            commit_log: FileId(4),
            segment_log: FileId(5),
            manifest: [FileId(2), FileId(3)],
            active: 1,
            next_lsn: 0,
            checkpoint: None,
        }
    }

    pub fn disk(&self) -> &D {
        &self.disk
    }

    pub fn disk_mut(&mut self) -> &mut D {
        &mut self.disk
    }

    pub fn lsn(&self) -> u64 {
        self.next_lsn
    }

    pub fn checkpoint(&self) -> Option<&StorageCheckpoint> {
        self.checkpoint.as_ref()
    }

    pub fn append(&mut self, record: WalRecord) -> Result<u64, IoError> {
        self.disk.append(self.wal, &frame(&record))?;
        self.next_lsn += 1;
        Ok(self.next_lsn)
    }

    pub fn sync(&mut self) -> Result<u64, IoError> {
        self.disk.sync(self.wal)?;
        Ok(self.next_lsn)
    }

    pub fn append_commit(&mut self, record: &CommitRecord) -> Result<(), IoError> {
        self.disk
            .append(self.commit_log, &payload_frame(0x434D_5431, &record.encode()))
    }

    pub fn append_segment(&mut self, payload: &SegmentPayload) -> Result<(), IoError> {
        self.disk
            .append(self.segment_log, &payload_frame(0x5345_4731, &payload.encode()))
    }

    /// Write a checkpoint into the inactive manifest slot and fsync it.
    pub fn write_checkpoint(&mut self, mut checkpoint: StorageCheckpoint) -> Result<(), IoError> {
        checkpoint.wal_lsn = self.next_lsn;
        let slot = (self.active + 1) % 2;
        self.disk
            .write_atomic(self.manifest[slot], &checkpoint.encode())?;
        self.active = slot;
        self.checkpoint = Some(checkpoint);
        Ok(())
    }

    /// Load the newest valid manifest, then replay WAL records after it.
    pub fn recover(&mut self) -> Result<RecoveredState, IoError> {
        let mut checkpoint = None;
        for slot in [self.active, (self.active + 1) % 2] {
            if let Ok(bytes) = self.disk.read(self.manifest[slot]) {
                if let Ok(decoded) = StorageCheckpoint::decode(&bytes) {
                    checkpoint = Some(decoded);
                    self.active = slot;
                    break;
                }
            }
        }
        let bytes = match self.disk.read(self.wal) {
            Ok(bytes) => bytes,
            Err(IoError::NotFound(_)) => Vec::new(),
            Err(error) => return Err(error),
        };
        let parsed = parse_frames(&bytes);
        // The reference backend has no segment payload yet, so it rebuilds the
        // row state from the whole WAL; a host with persisted segments may
        // start at the checkpoint LSN instead.
        let start = 0usize;
        let mut storage = MemoryStorage::new(0);
        for record in parsed.records.iter().skip(start) {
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
        let mut commits = Vec::new();
        if let Ok(bytes) = self.disk.read(self.commit_log) {
            for payload in parse_payloads(0x434D_5431, &bytes) {
                if let Ok(record) = CommitRecord::decode(&payload) {
                    commits.push(record);
                }
            }
        }
        let mut segments = Vec::new();
        if let Ok(bytes) = self.disk.read(self.segment_log) {
            for payload in parse_payloads(0x5345_4731, &bytes) {
                if let Ok(segment) = SegmentPayload::decode(&payload) {
                    segments.push(segment);
                }
            }
        }
        self.next_lsn = parsed.records.len() as u64;
        self.checkpoint = checkpoint.clone();
        Ok(RecoveredState {
            storage,
            checkpoint,
            commits,
            segments,
            lsn: self.next_lsn,
            truncated_bytes: parsed.truncated_bytes,
        })
    }
}
