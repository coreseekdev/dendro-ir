//! Disk abstraction for the durable file backend (H34).
//!
//! The host provides real files; `MemoryDisk` supports deterministic crash
//! injection (failed writes, truncated tails, corrupted files).

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IoError {
    NotFound(FileId),
    Disk(String),
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IoError::NotFound(id) => write!(f, "disk: file {} not found", id.0),
            IoError::Disk(message) => write!(f, "disk: {message}"),
        }
    }
}

pub trait Disk {
    fn append(&mut self, file: FileId, bytes: &[u8]) -> Result<(), IoError>;
    fn sync(&mut self, file: FileId) -> Result<(), IoError>;
    fn read(&self, file: FileId) -> Result<Vec<u8>, IoError>;
    fn write_atomic(&mut self, file: FileId, bytes: &[u8]) -> Result<(), IoError>;
    fn remove(&mut self, file: FileId) -> Result<(), IoError>;
}

#[derive(Clone, Debug, Default)]
pub struct MemoryDisk {
    files: BTreeMap<u32, Vec<u8>>,
    writes: usize,
    fail_after: Option<usize>,
}

impl MemoryDisk {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fail every write after this many successful writes.
    pub fn with_fail_after(mut self, writes: usize) -> Self {
        self.fail_after = Some(writes);
        self
    }

    pub fn writes(&self) -> usize {
        self.writes
    }

    pub fn len(&self, file: FileId) -> usize {
        self.files.get(&file.0).map_or(0, Vec::len)
    }

    pub fn is_empty(&self, file: FileId) -> bool {
        self.len(file) == 0
    }

    /// Cut the tail, simulating a torn final record.
    pub fn truncate(&mut self, file: FileId, len: usize) {
        if let Some(bytes) = self.files.get_mut(&file.0) {
            bytes.truncate(len.min(bytes.len()));
        }
    }

    /// Overwrite a file with corrupt bytes (manifest tests).
    pub fn overwrite(&mut self, file: FileId, bytes: Vec<u8>) {
        self.files.insert(file.0, bytes);
    }
}

impl Disk for MemoryDisk {
    fn append(&mut self, file: FileId, bytes: &[u8]) -> Result<(), IoError> {
        if self.fail_after.is_some_and(|limit| self.writes >= limit) {
            return Err(IoError::Disk("injected write failure".to_string()));
        }
        self.writes += 1;
        self.files.entry(file.0).or_default().extend_from_slice(bytes);
        Ok(())
    }

    fn sync(&mut self, file: FileId) -> Result<(), IoError> {
        if !self.files.contains_key(&file.0) {
            return Err(IoError::NotFound(file));
        }
        Ok(())
    }

    fn read(&self, file: FileId) -> Result<Vec<u8>, IoError> {
        self.files
            .get(&file.0)
            .cloned()
            .ok_or(IoError::NotFound(file))
    }

    fn write_atomic(&mut self, file: FileId, bytes: &[u8]) -> Result<(), IoError> {
        if self.fail_after.is_some_and(|limit| self.writes >= limit) {
            return Err(IoError::Disk("injected write failure".to_string()));
        }
        self.writes += 1;
        self.files.insert(file.0, bytes.to_vec());
        Ok(())
    }

    fn remove(&mut self, file: FileId) -> Result<(), IoError> {
        self.files.remove(&file.0);
        Ok(())
    }
}

/// POSIX file backend: one file per id under `root`.
#[derive(Clone, Debug)]
pub struct StdDisk {
    root: PathBuf,
}

impl StdDisk {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, IoError> {
        fs::create_dir_all(root.as_ref())
            .map_err(|error| IoError::Disk(error.to_string()))?;
        Ok(Self {
            root: root.as_ref().to_path_buf(),
        })
    }

    fn path(&self, file: FileId) -> PathBuf {
        self.root.join(format!("file-{}", file.0))
    }
}

impl Disk for StdDisk {
    fn append(&mut self, file: FileId, bytes: &[u8]) -> Result<(), IoError> {
        let mut handle = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path(file))
            .map_err(|error| IoError::Disk(error.to_string()))?;
        handle
            .write_all(bytes)
            .map_err(|error| IoError::Disk(error.to_string()))
    }

    fn sync(&mut self, file: FileId) -> Result<(), IoError> {
        let handle = OpenOptions::new()
            .write(true)
            .open(self.path(file))
            .map_err(|_| IoError::NotFound(file))?;
        handle
            .sync_all()
            .map_err(|error| IoError::Disk(error.to_string()))
    }

    fn read(&self, file: FileId) -> Result<Vec<u8>, IoError> {
        fs::read(self.path(file)).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => IoError::NotFound(file),
            _ => IoError::Disk(error.to_string()),
        })
    }

    fn write_atomic(&mut self, file: FileId, bytes: &[u8]) -> Result<(), IoError> {
        let path = self.path(file);
        let temp = path.with_extension("tmp");
        {
            let mut handle = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&temp)
                .map_err(|error| IoError::Disk(error.to_string()))?;
            handle
                .write_all(bytes)
                .and_then(|_| handle.sync_all())
                .map_err(|error| IoError::Disk(error.to_string()))?;
        }
        fs::rename(&temp, &path).map_err(|error| IoError::Disk(error.to_string()))?;
        if let Some(dir) = self.root.to_str() {
            let _ = fs::File::open(dir).and_then(|handle| handle.sync_all());
        }
        Ok(())
    }

    fn remove(&mut self, file: FileId) -> Result<(), IoError> {
        fs::remove_file(self.path(file)).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => IoError::NotFound(file),
            _ => IoError::Disk(error.to_string()),
        })
    }
}

#[allow(dead_code)]
fn _read_at(handle: &mut fs::File, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    handle.seek(SeekFrom::Start(offset))?;
    let mut buffer = vec![0u8; len];
    handle.read_exact(&mut buffer)?;
    Ok(buffer)
}
