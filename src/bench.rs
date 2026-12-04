//! Mixed-workload benchmark contract (H35).
//!
//! The harness measures point transactions and batch analytics, reports
//! percentiles and supports a relative regression gate.  It is deliberately
//! dependency-free so CI can run it without extra crates.

use std::time::Instant;

use crate::scalar::Value;
use crate::storage::MemoryStorage;
use crate::vector::{aggregate, AggKind};
use crate::vm::Chunk;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BenchConfig {
    pub tp_ops: u64,
    pub ap_rows: usize,
    pub ap_batches: usize,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self {
            tp_ops: 1_000,
            ap_rows: 10_000,
            ap_batches: 10,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BenchReport {
    pub tp_ops_per_sec: f64,
    pub tp_p50_us: u64,
    pub tp_p99_us: u64,
    pub ap_ms: f64,
    pub ap_rows: usize,
    pub ap_groups: usize,
}

impl BenchReport {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"tp_ops_per_sec\":{:.2},\"tp_p50_us\":{},\"tp_p99_us\":{},\"ap_ms\":{:.2},\"ap_rows\":{},\"ap_groups\":{}}}",
            self.tp_ops_per_sec, self.tp_p50_us, self.tp_p99_us, self.ap_ms, self.ap_rows, self.ap_groups
        )
    }
}

pub fn percentile(sorted: &[u64], fraction: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction.clamp(0.0, 1.0)).round() as usize;
    sorted[index]
}

pub fn run(config: BenchConfig) -> BenchReport {
    let mut storage = MemoryStorage::new(0);
    let mut latencies = Vec::with_capacity(config.tp_ops as usize);
    let started = Instant::now();
    for op in 0..config.tp_ops {
        let begin = Instant::now();
        let key = op as i64;
        storage.insert(1, key, op as i64 + 1, vec![Value::Int(key)]);
        let _ = storage.row_at(1, key, op as i64 + 1);
        latencies.push(begin.elapsed().as_micros() as u64);
    }
    let tp_elapsed = started.elapsed().as_secs_f64();
    latencies.sort_unstable();

    let batch_rows = config.ap_rows / config.ap_batches.max(1);
    let batches: Vec<Chunk> = (0..config.ap_batches.max(1))
        .map(|batch| {
            let rows: Vec<i64> = (0..batch_rows)
                .map(|row| ((batch * batch_rows + row) % 16) as i64)
                .collect();
            Chunk::new(vec![vec![Value::Int(batch as i64); rows.len()], rows.into_iter().map(Value::Int).collect()]).unwrap()
        })
        .collect();
    let ap_started = Instant::now();
    let aggregated = aggregate(&batches, &[0], &[(AggKind::Count, 1)]).expect("aggregate");
    let ap_ms = ap_started.elapsed().as_secs_f64() * 1_000.0;

    BenchReport {
        tp_ops_per_sec: config.tp_ops as f64 / tp_elapsed.max(1e-9),
        tp_p50_us: percentile(&latencies, 0.50),
        tp_p99_us: percentile(&latencies, 0.99),
        ap_ms,
        ap_rows: batch_rows * config.ap_batches.max(1),
        ap_groups: aggregated[0].len(),
    }
}

/// Fail when p99 grows more than `max_p99_regression` or throughput drops
/// below `min_throughput_ratio` of the baseline.
pub fn gate(
    baseline: &BenchReport,
    current: &BenchReport,
    max_p99_regression: f64,
    min_throughput_ratio: f64,
) -> Result<(), String> {
    let allowed = baseline.tp_p99_us as f64 * (1.0 + max_p99_regression);
    if current.tp_p99_us as f64 > allowed {
        return Err(format!(
            "bench: p99 {}us exceeds baseline {}us (+{:.0}%)",
            current.tp_p99_us,
            baseline.tp_p99_us,
            max_p99_regression * 100.0
        ));
    }
    let minimum = baseline.tp_ops_per_sec * min_throughput_ratio;
    if current.tp_ops_per_sec < minimum {
        return Err(format!(
            "bench: throughput {:.2}/s below minimum {:.2}/s",
            current.tp_ops_per_sec, minimum
        ));
    }
    Ok(())
}
