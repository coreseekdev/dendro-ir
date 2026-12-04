//! Operational SLO and rolling-upgrade contract (H45).

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SloTargets {
    pub tp_p99_us: u64,
    pub ap_p95_ms: f64,
    pub recovery_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SloReport {
    pub tp_p99_us: u64,
    pub ap_p95_ms: f64,
    pub recovery_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SloViolation {
    pub metric: &'static str,
    pub actual: u64,
    pub target: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SloConfig {
    pub targets: SloTargets,
    pub max_regression: f64,
    pub baseline: Option<SloReport>,
}

pub fn evaluate_config(config: SloConfig, report: SloReport) -> Vec<SloViolation> {
    let mut violations = evaluate(config.targets, report);
    if let Some(baseline) = config.baseline {
        let limit = baseline.tp_p99_us as f64 * (1.0 + config.max_regression);
        if report.tp_p99_us as f64 > limit {
            violations.push(SloViolation {
                metric: "tp_p99_regression",
                actual: report.tp_p99_us,
                target: limit as u64,
            });
        }
        let limit = (baseline.ap_p95_ms * 1_000.0 * (1.0 + config.max_regression)) as u64;
        if (report.ap_p95_ms * 1_000.0) as u64 > limit {
            violations.push(SloViolation {
                metric: "ap_p95_regression",
                actual: (report.ap_p95_ms * 1_000.0) as u64,
                target: limit,
            });
        }
    }
    violations
}

pub fn ci_gate(config: SloConfig, report: SloReport) -> Result<(), String> {
    let violations = evaluate_config(config, report);
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations
            .iter()
            .map(|violation| format!("{} {} > {}", violation.metric, violation.actual, violation.target))
            .collect::<Vec<_>>()
            .join("; "))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchTrend {
    Improved,
    Flat,
    Regressed,
}

/// Lower latency is better; classify outside a relative threshold band.
pub fn classify(baseline: u64, current: u64, threshold: f64) -> BenchTrend {
    if baseline == 0 {
        return BenchTrend::Flat;
    }
    let ratio = current as f64 / baseline as f64;
    if ratio < 1.0 - threshold {
        BenchTrend::Improved
    } else if ratio > 1.0 + threshold {
        BenchTrend::Regressed
    } else {
        BenchTrend::Flat
    }
}

pub fn evaluate(targets: SloTargets, report: SloReport) -> Vec<SloViolation> {
    let mut violations = Vec::new();
    if report.tp_p99_us > targets.tp_p99_us {
        violations.push(SloViolation {
            metric: "tp_p99_us",
            actual: report.tp_p99_us,
            target: targets.tp_p99_us,
        });
    }
    let ap_actual = (report.ap_p95_ms * 1_000.0) as u64;
    let ap_target = (targets.ap_p95_ms * 1_000.0) as u64;
    if ap_actual > ap_target {
        violations.push(SloViolation {
            metric: "ap_p95_ms",
            actual: ap_actual,
            target: ap_target,
        });
    }
    if report.recovery_ms > targets.recovery_ms {
        violations.push(SloViolation {
            metric: "recovery_ms",
            actual: report.recovery_ms,
            target: targets.recovery_ms,
        });
    }
    violations
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradePhase {
    Prepare,
    Drain,
    Switch,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RollingUpgrade {
    pub old_version: u32,
    pub new_version: u32,
    pub phase: UpgradePhase,
}

impl RollingUpgrade {
    pub fn new(old_version: u32, new_version: u32) -> Self {
        Self {
            old_version,
            new_version,
            phase: UpgradePhase::Prepare,
        }
    }

    pub fn advance(&mut self) -> bool {
        self.phase = match self.phase {
            UpgradePhase::Prepare => UpgradePhase::Drain,
            UpgradePhase::Drain => UpgradePhase::Switch,
            UpgradePhase::Switch => UpgradePhase::Done,
            UpgradePhase::Done => return false,
        };
        true
    }

    pub fn can_read(&self, version: u32) -> bool {
        version == self.old_version || version == self.new_version
    }

    pub fn can_write(&self, version: u32) -> bool {
        match self.phase {
            UpgradePhase::Prepare | UpgradePhase::Drain => version == self.old_version,
            UpgradePhase::Switch | UpgradePhase::Done => version == self.new_version,
        }
    }

    pub fn is_done(&self) -> bool {
        self.phase == UpgradePhase::Done
    }
}
