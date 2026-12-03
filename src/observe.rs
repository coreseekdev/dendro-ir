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

    /// Bridge a whole-fragment VM run into a profile row.
    pub fn from_vm_stats(stats: &crate::vm::VmStats) -> Self {
        Self {
            operators: vec![OperatorStats {
                fragment: 0,
                operator: 0,
                rows: stats.rows as u64,
                elapsed_us: stats.elapsed_us,
                bytes: 0,
            }],
            plan_hash: None,
            trace_id: None,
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
