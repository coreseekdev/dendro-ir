//! On-disk secondary index format (H39).
//!
//! v1 layout: header, sorted key blocks, block index, checksum footer.  Row ids
//! are delta-encoded per block; the reader rebuilds an in-memory lookup table.

use std::collections::{BTreeMap, BTreeSet};

use crate::plan_key::fnv1a64;

const MAGIC: u32 = 0x4449_4458;
const VERSION: u16 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexFile {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<String>,
    pub block_keys: usize,
    entries: BTreeMap<String, BTreeSet<i64>>,
}

impl IndexFile {
    pub fn build(
        name: impl Into<String>,
        unique: bool,
        columns: Vec<String>,
        entries: BTreeMap<String, BTreeSet<i64>>,
        block_keys: usize,
    ) -> Self {
        Self {
            name: name.into(),
            unique,
            columns,
            block_keys: block_keys.max(1),
            entries,
        }
    }

    pub fn lookup(&self, key: &str) -> Vec<i64> {
        self.entries.get(key).map(|rows| rows.iter().copied().collect()).unwrap_or_default()
    }

    pub fn range(&self, lower: Option<&str>, upper: Option<&str>) -> Vec<(String, Vec<i64>)> {
        self.entries
            .iter()
            .filter(|(key, _)| lower.is_none_or(|lower| key.as_str() >= lower))
            .filter(|(key, _)| upper.is_none_or(|upper| key.as_str() <= upper))
            .map(|(key, rows)| (key.clone(), rows.iter().copied().collect()))
            .collect()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(MAGIC.to_le_bytes());
        bytes.extend(VERSION.to_le_bytes());
        bytes.push(u8::from(self.unique));
        bytes.extend((self.name.len() as u32).to_le_bytes());
        bytes.extend(self.name.as_bytes());
        bytes.extend((self.columns.len() as u16).to_le_bytes());
        for column in &self.columns {
            bytes.extend((column.len() as u32).to_le_bytes());
            bytes.extend(column.as_bytes());
        }
        bytes.extend((self.entries.len() as u32).to_le_bytes());
        let keys: Vec<(&String, &BTreeSet<i64>)> = self.entries.iter().collect();
        let blocks: Vec<&[(&String, &BTreeSet<i64>)]> = keys.chunks(self.block_keys).collect();
        bytes.extend((blocks.len() as u32).to_le_bytes());
        for block in &blocks {
            bytes.extend((block.len() as u16).to_le_bytes());
            for (key, rows) in block.iter().copied() {
                bytes.extend((key.len() as u32).to_le_bytes());
                bytes.extend(key.as_bytes());
                bytes.extend((rows.len() as u32).to_le_bytes());
                let mut previous = 0i64;
                for row in rows {
                    bytes.extend((row - previous).to_le_bytes());
                    previous = *row;
                }
            }
        }
        let mut index = Vec::new();
        for block in &blocks {
            let first = block.first().map(|(key, _)| key.as_str()).unwrap_or("");
            index.extend((first.len() as u32).to_le_bytes());
            index.extend(first.as_bytes());
            index.extend((block.len() as u16).to_le_bytes());
        }
        bytes.extend((index.len() as u32).to_le_bytes());
        bytes.extend(&index);
        let checksum = fnv1a64(&bytes);
        bytes.extend(checksum.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 {
            return Err("index: truncated".to_string());
        }
        let split = bytes.len() - 8;
        let expected = u64::from_le_bytes(bytes[split..].try_into().expect("checksum"));
        if fnv1a64(&bytes[..split]) != expected {
            return Err("index: checksum mismatch".to_string());
        }
        let mut cursor = 0usize;
        let mut take = |size: usize| -> Result<&[u8], String> {
            if cursor + size > split {
                return Err("index: truncated payload".to_string());
            }
            let slice = &bytes[cursor..cursor + size];
            cursor += size;
            Ok(slice)
        };
        let magic = u32::from_le_bytes(take(4)?.try_into().expect("magic"));
        let version = u16::from_le_bytes(take(2)?.try_into().expect("version"));
        if magic != MAGIC || version != VERSION {
            return Err("index: unsupported format".to_string());
        }
        let unique = take(1)?[0] != 0;
        let name_len = u32::from_le_bytes(take(4)?.try_into().expect("name")) as usize;
        let name = String::from_utf8(take(name_len)?.to_vec()).map_err(|_| "index: utf8")?;
        let column_count = u16::from_le_bytes(take(2)?.try_into().expect("columns")) as usize;
        let mut columns = Vec::with_capacity(column_count);
        for _ in 0..column_count {
            let len = u32::from_le_bytes(take(4)?.try_into().expect("len")) as usize;
            columns.push(String::from_utf8(take(len)?.to_vec()).map_err(|_| "index: utf8")?);
        }
        let key_count = u32::from_le_bytes(take(4)?.try_into().expect("keys")) as usize;
        let block_count = u32::from_le_bytes(take(4)?.try_into().expect("blocks")) as usize;
        let mut entries: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
        let mut block_keys = 0usize;
        for _ in 0..block_count {
            let count = u16::from_le_bytes(take(2)?.try_into().expect("block")) as usize;
            block_keys = block_keys.max(count);
            for _ in 0..count {
                let len = u32::from_le_bytes(take(4)?.try_into().expect("key")) as usize;
                let key = String::from_utf8(take(len)?.to_vec()).map_err(|_| "index: utf8")?;
                let rows = u32::from_le_bytes(take(4)?.try_into().expect("rows")) as usize;
                let mut set = BTreeSet::new();
                let mut previous = 0i64;
                for _ in 0..rows {
                    previous += i64::from_le_bytes(take(8)?.try_into().expect("row"));
                    set.insert(previous);
                }
                entries.insert(key, set);
            }
        }
        if entries.len() != key_count {
            return Err("index: key count mismatch".to_string());
        }
        Ok(Self {
            name,
            unique,
            columns,
            block_keys: block_keys.max(1),
            entries,
        })
    }

    pub fn entries(&self) -> &BTreeMap<String, BTreeSet<i64>> {
        &self.entries
    }
}

/// Parallel build: split keys across threads, then merge sorted maps.
pub fn build_parallel(
    name: impl Into<String>,
    unique: bool,
    columns: Vec<String>,
    entries: Vec<(String, Vec<i64>)>,
    threads: usize,
    block_keys: usize,
) -> IndexFile {
    let threads = threads.max(1).min(entries.len().max(1));
    let chunk = entries.len().div_ceil(threads);
    let mut merged: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for part in entries.chunks(chunk.max(1)) {
            handles.push(scope.spawn(move || {
                let mut local = BTreeMap::new();
                for (key, rows) in part {
                    local.entry(key.clone()).or_insert_with(BTreeSet::new).extend(rows.iter().copied());
                }
                local
            }));
        }
        for handle in handles {
            for (key, rows) in handle.join().expect("builder") {
                merged.entry(key).or_default().extend(rows);
            }
        }
    });
    IndexFile::build(name, unique, columns, merged, block_keys)
}
