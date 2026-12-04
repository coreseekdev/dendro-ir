//! Cost model fed by catalog statistics.
//!
//! Before G4 every operator cost was `cardinality * constant`, which made the
//! optimizer blind to table size and column distribution.  The model keeps the
//! same units but takes row counts from `meta::TableStats` and derives
//! selectivity from per-column NDV, so `ANALYZE` results actually change plans.

use std::collections::BTreeMap;

use crate::memo::Cost;
use crate::meta::TableStats;

#[derive(Clone, Debug, PartialEq)]
pub struct CostModel {
    pub scan_cpu_per_row: f64,
    pub scan_io_per_row: f64,
    pub index_cpu_per_row: f64,
    pub index_io_per_row: f64,
    pub filter_cpu_per_row: f64,
    pub join_cpu_per_row: f64,
    pub join_io_per_row: f64,
    pub aggregate_cpu_per_row: f64,
    pub sort_cpu_per_row: f64,
    pub sort_io_per_row: f64,
    pub limit_cpu_per_row: f64,
    pub network_per_row: f64,
    /// Default selectivity when no NDV is known.
    pub default_selectivity: f64,
    stats: BTreeMap<String, TableStats>,
}

impl Default for CostModel {
    fn default() -> Self {
        Self {
            scan_cpu_per_row: 1.0,
            scan_io_per_row: 1.0,
            index_cpu_per_row: 1.0,
            index_io_per_row: 0.2,
            filter_cpu_per_row: 0.1,
            join_cpu_per_row: 2.0,
            join_io_per_row: 0.5,
            aggregate_cpu_per_row: 0.5,
            sort_cpu_per_row: 0.2,
            sort_io_per_row: 0.1,
            limit_cpu_per_row: 0.01,
            network_per_row: 1.0,
            default_selectivity: 0.1,
            stats: BTreeMap::new(),
        }
    }
}

impl CostModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach (or replace) the statistics for one table.
    pub fn with_table(mut self, table: impl Into<String>, stats: TableStats) -> Self {
        self.stats.insert(table.into(), stats);
        self
    }

    pub fn table_stats(&self, table: &str) -> Option<&TableStats> {
        self.stats.get(table)
    }

    /// Row count for a table, when statistics are available.
    pub fn table_rows(&self, table: &str) -> Option<f64> {
        self.stats.get(table).map(|stats| stats.rows as f64)
    }

    /// Equality selectivity for `column`: 1/NDV when known, else the default.
    pub fn equality_selectivity(&self, table: &str, column: &str) -> f64 {
        match self.stats.get(table).and_then(|stats| stats.ndv.get(column)) {
            Some(distinct) if *distinct > 0 => (1.0f64 / *distinct as f64).clamp(0.0, 1.0),
            _ => self.default_selectivity,
        }
    }

    /// Selectivity from a histogram bucket: the fraction of rows the bucket
    /// holds.  Falls back to the NDV estimate when no bucket contains the value.
    pub fn histogram_selectivity(&self, table: &str, column: &str, value: i64) -> f64 {
        let Some(stats) = self.stats.get(table) else {
            return self.default_selectivity;
        };
        if let Some(bucket) = stats
            .columns
            .get(column)
            .and_then(|column| column.buckets.iter().find(|bucket| {
                value >= bucket.lower && value < bucket.upper
            }))
        {
            if stats.rows > 0 {
                return (bucket.count as f64 / stats.rows as f64).clamp(0.0, 1.0);
            }
        }
        self.equality_selectivity(table, column)
    }

    /// Selectivity for a range predicate.  A range entirely outside the
    /// column min/max is a data-skipping win and returns 0; otherwise the
    /// histogram (when present) decides, else the default.
    pub fn range_selectivity(
        &self,
        table: &str,
        column: &str,
        lower: Option<i64>,
        upper: Option<i64>,
    ) -> f64 {
        let Some(stats) = self.stats.get(table) else {
            return self.default_selectivity;
        };
        let Some(column_stats) = stats.columns.get(column) else {
            return self.default_selectivity;
        };
        let disjoint = lower.is_some_and(|low| low > column_stats.max)
            || upper.is_some_and(|high| high < column_stats.min);
        if disjoint {
            return 0.0;
        }
        let total: u64 = column_stats.buckets.iter().map(|bucket| bucket.count).sum();
        if total == 0 {
            return self.default_selectivity;
        }
        let matched: u64 = column_stats
            .buckets
            .iter()
            .filter(|bucket| {
                lower.is_none_or(|low| bucket.upper > low)
                    && upper.is_none_or(|high| bucket.lower <= high)
            })
            .map(|bucket| bucket.count)
            .sum();
        (matched as f64 / total as f64).clamp(0.0, 1.0)
    }

    /// True when a range can be skipped entirely from column statistics.
    pub fn can_skip_range(&self, table: &str, column: &str, lower: Option<i64>, upper: Option<i64>) -> bool {
        self.range_selectivity(table, column, lower, upper) == 0.0
    }

    /// Estimated rows of `left JOIN right` on one key column.
    ///
    /// Uses `rows_left * rows_right / max(ndv)` when NDV is known for both
    /// sides; otherwise falls back to 10% of the cross product.
    pub fn estimate_join_rows(&self, left_rows: f64, right_rows: f64, left_ndv: u64, right_ndv: u64) -> f64 {
        if left_ndv > 0 && right_ndv > 0 {
            let distinct = left_ndv.max(right_ndv) as f64;
            (left_rows * right_rows / distinct).max(0.0)
        } else {
            (left_rows * right_rows * self.default_selectivity).max(0.0)
        }
    }

    /// Join selectivity in [0, 1] (output rows / cross product).
    pub fn join_selectivity(&self, left_ndv: u64, right_ndv: u64) -> f64 {
        if left_ndv > 0 && right_ndv > 0 {
            (1.0 / left_ndv.max(right_ndv) as f64).clamp(0.0, 1.0)
        } else {
            self.default_selectivity
        }
    }

    /// Calibrate the per-row coefficients from observed vs estimated rows.
    /// Returns the clamped factor actually applied.
    pub fn calibrate(&mut self, estimated_rows: f64, actual_rows: f64) -> f64 {
        if estimated_rows <= 0.0 || actual_rows < 0.0 {
            return 1.0;
        }
        let factor = (actual_rows / estimated_rows).clamp(0.5, 2.0);
        self.scan_cpu_per_row *= factor;
        self.scan_io_per_row *= factor;
        self.index_cpu_per_row *= factor;
        self.index_io_per_row *= factor;
        factor
    }

    pub fn scan_cost(&self, rows: f64) -> Cost {
        Cost::new(rows, rows * self.scan_cpu_per_row, rows * self.scan_io_per_row, 0.0)
    }

    pub fn index_scan_cost(&self, rows: f64, selectivity: f64) -> Cost {
        let scanned = rows * selectivity.clamp(0.0, 1.0);
        Cost::new(
            rows,
            scanned * self.index_cpu_per_row,
            scanned * self.index_io_per_row,
            0.0,
        )
    }

    pub fn exchange_cost(&self, rows: f64) -> Cost {
        Cost::new(rows, rows * 0.05, 0.0, rows * self.network_per_row)
    }

    pub fn sort_cost(&self, rows: f64) -> Cost {
        Cost::new(
            rows,
            rows * self.sort_cpu_per_row,
            rows * self.sort_io_per_row,
            0.0,
        )
    }

    /// Cost for a plain (non-scan) operator, using `rows` as its output size.
    pub fn operator_cost(&self, cpu_per_row: f64, io_per_row: f64, rows: f64) -> Cost {
        Cost::new(rows, rows * cpu_per_row, rows * io_per_row, 0.0)
    }
}
