//! Ecosystem connectors (H52): CDC sink/source and external table reader.

use std::collections::BTreeMap;

use crate::meta::SqlType;
use crate::scalar::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CdcOp {
    Insert,
    Update,
    Delete,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CdcRecord {
    pub offset: u64,
    pub op: CdcOp,
    pub table: String,
    pub key: i64,
    pub before: Option<Vec<Value>>,
    pub after: Option<Vec<Value>>,
}

pub trait CdcSink {
    fn emit(&mut self, record: CdcRecord) -> Result<(), String>;
    fn committed(&self) -> u64;
}

#[derive(Clone, Debug, Default)]
pub struct MemoryCdcSink {
    records: Vec<CdcRecord>,
    committed: u64,
}

impl MemoryCdcSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn records(&self) -> &[CdcRecord] {
        &self.records
    }
}

impl CdcSink for MemoryCdcSink {
    fn emit(&mut self, record: CdcRecord) -> Result<(), String> {
        if record.offset != self.committed + 1 {
            return Err(format!(
                "cdc sink: expected offset {}, got {}",
                self.committed + 1,
                record.offset
            ));
        }
        self.committed = record.offset;
        self.records.push(record);
        Ok(())
    }

    fn committed(&self) -> u64 {
        self.committed
    }
}

/// Source replay: only records after the committed offset are returned.
#[derive(Clone, Debug, Default)]
pub struct CdcSource {
    records: Vec<CdcRecord>,
}

impl CdcSource {
    pub fn new(records: Vec<CdcRecord>) -> Self {
        Self { records }
    }

    pub fn replay_from(&self, offset: u64) -> Vec<CdcRecord> {
        self.records
            .iter()
            .filter(|record| record.offset > offset)
            .cloned()
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalSchema {
    pub name: String,
    pub columns: Vec<(String, SqlType)>,
}

pub trait ExternalReader {
    fn schema(&self) -> &ExternalSchema;
    fn read(&mut self, projection: &[&str]) -> Result<Vec<Vec<Value>>, String>;
}

#[derive(Clone, Debug)]
pub struct InMemoryExternalTable {
    schema: ExternalSchema,
    rows: Vec<Vec<Value>>,
}

impl InMemoryExternalTable {
    pub fn new(schema: ExternalSchema, rows: Vec<Vec<Value>>) -> Self {
        Self { schema, rows }
    }

    fn ordinals(&self, projection: &[&str]) -> Result<Vec<usize>, String> {
        projection
            .iter()
            .map(|name| {
                self.schema
                    .columns
                    .iter()
                    .position(|(column, _)| column == name)
                    .ok_or_else(|| format!("external: unknown column {name}"))
            })
            .collect()
    }
}

impl ExternalReader for InMemoryExternalTable {
    fn schema(&self) -> &ExternalSchema {
        &self.schema
    }

    fn read(&mut self, projection: &[&str]) -> Result<Vec<Vec<Value>>, String> {
        let ordinals = self.ordinals(projection)?;
        Ok(self
            .rows
            .iter()
            .map(|row| ordinals.iter().map(|index| row[*index].clone()).collect())
            .collect())
    }
}

/// Map external columns to a local scan schema by name.
pub fn map_projection(
    external: &ExternalSchema,
    local: &BTreeMap<String, usize>,
    projection: &[&str],
) -> Result<Vec<usize>, String> {
    projection
        .iter()
        .map(|name| {
            if external.columns.iter().any(|(column, _)| column == name) {
                local
                    .get(*name)
                    .copied()
                    .ok_or_else(|| format!("local schema lacks {name}"))
            } else {
                Err(format!("external schema lacks {name}"))
            }
        })
        .collect()
}
