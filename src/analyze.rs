//! Statistics collection (`ANALYZE`).
//!
//! Turns observed rows into the same `TableStats` the cost model consumes, so
//! the loop closes: sample the table, store the stats, and the next plan uses
//! real row counts, NDV, min/max and histograms.

use std::collections::{BTreeMap, BTreeSet};

use crate::hll::HllSketch;
use crate::meta::{ColumnStats, HistogramBucket, TableStats};
use crate::scalar::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnalyzeConfig {
    pub buckets: usize,
    /// Deterministic strided sample size; None analyses every row.
    pub sample_rows: Option<usize>,
    /// Estimate NDV with HyperLogLog instead of an exact set.
    pub use_hll: bool,
}

impl Default for AnalyzeConfig {
    fn default() -> Self {
        Self {
            buckets: 10,
            sample_rows: None,
            use_hll: false,
        }
    }
}

fn as_number(value: &Value) -> Option<i64> {
    match value {
        Value::Int(value) => Some(*value),
        Value::Float(value) => Some(*value as i64),
        Value::Bool(value) => Some(i64::from(*value)),
        _ => None,
    }
}

fn value_key(value: &Value) -> String {
    format!("{value:?}")
}

/// Build table statistics from materialised rows.
///
/// `columns` names each position; rows shorter than `columns` are padded with
/// `Null`.  Numeric columns get min/max and an equi-width histogram.
pub fn analyze_rows(
    columns: &[&str],
    rows: &[Vec<Value>],
    config: AnalyzeConfig,
) -> TableStats {
    let mut stats = TableStats::new(rows.len() as u64);
    for (index, column) in columns.iter().enumerate() {
        let mut distinct: BTreeSet<String> = BTreeSet::new();
        let mut hll = HllSketch::new(12);
        let mut numbers: Vec<i64> = Vec::new();
        for row in rows {
            let value = row.get(index).unwrap_or(&Value::Null);
            if !value.is_null() {
                distinct.insert(value_key(value));
                hll.add(value);
                if let Some(number) = as_number(value) {
                    numbers.push(number);
                }
            }
        }
        if !distinct.is_empty() {
            let ndv = if config.use_hll {
                hll.estimate()
            } else {
                distinct.len() as u64
            };
            stats.ndv.insert((*column).to_string(), ndv);
        }
        if numbers.is_empty() {
            continue;
        }
        let min = *numbers.iter().min().expect("non-empty");
        let max = *numbers.iter().max().expect("non-empty");
        let buckets = config.buckets.max(1);
        let span = (max - min).max(1);
        let mut histogram: Vec<HistogramBucket> = (0..buckets)
            .map(|bucket| {
                let lower = min + span * bucket as i64 / buckets as i64;
                let upper = if bucket + 1 == buckets {
                    max + 1
                } else {
                    min + span * (bucket as i64 + 1) / buckets as i64
                };
                HistogramBucket {
                    lower,
                    upper,
                    count: 0,
                }
            })
            .collect();
        for number in &numbers {
            let bucket = histogram
                .iter_mut()
                .find(|bucket| *number >= bucket.lower && *number < bucket.upper);
            if let Some(bucket) = bucket {
                bucket.count += 1;
            } else if let Some(last) = histogram.last_mut() {
                last.count += 1;
            }
        }
        stats.columns.insert(
            (*column).to_string(),
            ColumnStats {
                min,
                max,
                buckets: histogram,
            },
        );
    }
    stats
}

/// A scheduled ANALYZE run over one table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnalyzeJob {
    pub columns: Vec<String>,
    pub config: AnalyzeConfig,
}

impl AnalyzeJob {
    pub fn new(columns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            columns: columns.into_iter().map(Into::into).collect(),
            config: AnalyzeConfig::default(),
        }
    }

    pub fn with_sample(mut self, rows: usize) -> Self {
        self.config.sample_rows = Some(rows);
        self
    }

    pub fn with_hll(mut self) -> Self {
        self.config.use_hll = true;
        self
    }

    /// Run the job; `rows` is the materialised table (or a scan of it).
    pub fn run(&self, rows: &[Vec<Value>]) -> TableStats {
        let sample = sample_rows(rows, self.config.sample_rows);
        let columns: Vec<&str> = self.columns.iter().map(String::as_str).collect();
        let mut stats = analyze_rows(&columns, &sample, self.config);
        stats.rows = rows.len() as u64;
        stats
    }
}

fn sample_rows(rows: &[Vec<Value>], budget: Option<usize>) -> Vec<Vec<Value>> {
    let Some(budget) = budget else {
        return rows.to_vec();
    };
    if budget == 0 || budget >= rows.len() {
        return rows.to_vec();
    }
    // Deterministic hash-based sample: avoids aliasing with periodic data
    // (e.g. a column that cycles every 10 rows) that a fixed stride would hit.
    let mut scored: Vec<(u64, usize)> = rows
        .iter()
        .enumerate()
        .map(|(index, _)| (crate::plan_key::fnv1a64(&index.to_le_bytes()), index))
        .collect();
    scored.sort_unstable();
    scored.truncate(budget);
    scored.sort_unstable_by_key(|(_, index)| *index);
    scored
        .into_iter()
        .map(|(_, index)| rows[index].clone())
        .collect()
}

/// Versioned statistics store: every publish bumps the version so sessions can
/// invalidate cached plans bound to older statistics.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatsCatalog {
    version: u64,
    tables: BTreeMap<String, TableStats>,
}

impl StatsCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&mut self, table: impl Into<String>, stats: TableStats) -> u64 {
        self.version += 1;
        self.tables.insert(table.into(), stats);
        self.version
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn table(&self, table: &str) -> Option<&TableStats> {
        self.tables.get(table)
    }

    /// True when the last collected row count differs by more than `threshold`.
    pub fn stale(&self, table: &str, current_rows: u64, threshold: f64) -> bool {
        match self.tables.get(table) {
            None => current_rows > 0,
            Some(stats) => {
                if stats.rows == 0 {
                    return current_rows > 0;
                }
                let delta = current_rows as f64 - stats.rows as f64;
                delta.abs() / stats.rows as f64 > threshold
            }
        }
    }
}
