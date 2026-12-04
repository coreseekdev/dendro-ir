//! Durable file backend (H34): framed WAL, two-generation manifest and
//! replay.  Built on `Disk` so crash tests use `MemoryDisk`.

use crate::disk::{Disk, FileId, IoError};
use crate::plan_key::fnv1a64;
use crate::storage::MemoryStorage;
use crate::wal::{StorageCheckpoint, WalRecord};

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

#[derive(Clone, Debug)]
pub struct RecoveredState {
    pub storage: MemoryStorage,
    pub checkpoint: Option<StorageCheckpoint>,
    pub lsn: u64,
    pub truncated_bytes: usize,
}

pub struct FileBackend<D: Disk> {
    disk: D,
    wal: FileId,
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
        self.next_lsn = parsed.records.len() as u64;
        self.checkpoint = checkpoint.clone();
        Ok(RecoveredState {
            storage,
            checkpoint,
            lsn: self.next_lsn,
            truncated_bytes: parsed.truncated_bytes,
        })
    }
}
