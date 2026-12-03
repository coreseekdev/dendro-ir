//! Execution observability contract (H6): per-operator stats for EXPLAIN
//! ANALYZE-style profiles.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OperatorStats {
    pub fragment: u32,
    pub operator: u32,
    pub rows: u64,
    pub elapsed_us: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecutionProfile {
    pub operators: Vec<OperatorStats>,
    /// Plan hash the profile belongs to (from `PlanKey`).
    pub plan_hash: Option<u64>,
    /// Correlation id shared with logs/traces.
    pub trace_id: Option<String>,
}

impl ExecutionProfile {
    pub fn push(&mut self, stats: OperatorStats) {
        self.operators.push(stats);
    }

    pub fn total_rows(&self) -> u64 {
        self.operators.iter().map(|stats| stats.rows).sum()
    }

    pub fn total_elapsed_us(&self) -> u64 {
        self.operators.iter().map(|stats| stats.elapsed_us).sum()
    }

    /// Bridge a VM run into one profile row per operator.  Rows are attributed
    /// to the run as a whole; per-operator timing comes from the VM counter, so
    /// EXPLAIN ANALYZE reflects real execution rather than a placeholder.
    pub fn from_vm_stats(stats: &crate::vm::VmStats) -> Self {
        let operators = if stats.operator_elapsed_us.is_empty() {
            vec![OperatorStats {
                fragment: 0,
                operator: 0,
                rows: stats.rows as u64,
                elapsed_us: stats.elapsed_us,
                bytes: 0,
            }]
        } else {
            let last = stats.operator_elapsed_us.len().saturating_sub(1);
            stats
                .operator_elapsed_us
                .iter()
                .enumerate()
                .map(|(index, (operator, elapsed_us))| OperatorStats {
                    fragment: 0,
                    operator: *operator,
                    // The VM counts rows for the run, not per operator; attach
                    // the total to the last (sink-adjacent) operator so the
                    // profile still sums to the real row count.
                    rows: if index == last { stats.rows as u64 } else { 0 },
                    elapsed_us: *elapsed_us,
                    bytes: 0,
                })
                .collect()
        };
        Self {
            operators,
            plan_hash: None,
            trace_id: None,
        }
    }

    /// Export a finished profile to the telemetry contract: one metric per
    /// operator and a span tree rooted at the execution.
    pub fn export(
        &self,
        metrics: &mut crate::telemetry::Metrics,
        trace: &mut crate::telemetry::Trace,
    ) {
        use crate::telemetry::{MetricKind, Span};

        metrics.record(
            "rows",
            MetricKind::Counter,
            self.total_rows() as f64,
            Vec::<(String, String)>::new(),
        );
        metrics.record(
            "elapsed_us",
            MetricKind::Gauge,
            self.total_elapsed_us() as f64,
            Vec::<(String, String)>::new(),
        );
        for stats in &self.operators {
            let labels = [
                ("operator", stats.operator.to_string()),
                ("fragment", stats.fragment.to_string()),
            ];
            metrics.record(
                "operator_elapsed_us",
                MetricKind::Histogram,
                stats.elapsed_us as f64,
                labels.clone(),
            );
            metrics.record(
                "operator_rows",
                MetricKind::Counter,
                stats.rows as f64,
                labels,
            );
        }
        if let Some(trace_id) = &self.trace_id {
            trace.push(Span {
                trace_id: trace_id.clone(),
                span_id: 0,
                parent: None,
                name: "execution".to_string(),
                elapsed_us: self.total_elapsed_us(),
            });
            for stats in &self.operators {
                trace.push(Span {
                    trace_id: trace_id.clone(),
                    span_id: stats.operator as u64 + 1,
                    parent: Some(0),
                    name: format!("operator-{}", stats.operator),
                    elapsed_us: stats.elapsed_us,
                });
            }
        }
    }

    /// EXPLAIN ANALYZE-style rendering: one line per operator.
    pub fn render(&self) -> String {
        let mut out = String::new();
        if let Some(hash) = self.plan_hash {
            out.push_str(&format!("plan {:016x}\n", hash));
        }
        if let Some(trace) = &self.trace_id {
            out.push_str(&format!("trace {trace}\n"));
        }
        for stats in &self.operators {
            out.push_str(&format!(
                "fragment {} operator {}: rows={} bytes={} elapsed_us={}\n",
                stats.fragment, stats.operator, stats.rows, stats.bytes, stats.elapsed_us
            ));
        }
        out
    }
}
