//! Statistics collection (`ANALYZE`).
//!
//! Turns observed rows into the same `TableStats` the cost model consumes, so
//! the loop closes: sample the table, store the stats, and the next plan uses
//! real row counts, NDV, min/max and histograms.

use std::collections::BTreeSet;

use crate::meta::{ColumnStats, HistogramBucket, TableStats};
use crate::scalar::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnalyzeConfig {
    pub buckets: usize,
}

impl Default for AnalyzeConfig {
    fn default() -> Self {
        Self { buckets: 10 }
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
        let mut numbers: Vec<i64> = Vec::new();
        for row in rows {
            let value = row.get(index).unwrap_or(&Value::Null);
            if !value.is_null() {
                distinct.insert(value_key(value));
                if let Some(number) = as_number(value) {
                    numbers.push(number);
                }
            }
        }
        if !distinct.is_empty() {
            stats
                .ndv
                .insert((*column).to_string(), distinct.len() as u64);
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
