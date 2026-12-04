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
