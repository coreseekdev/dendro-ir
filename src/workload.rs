//! Workload isolation and resource governance (H32).
//!
//! TP, AP and streaming get separate admission limits so a long analytical
//! burst cannot consume the transactional slots; background compaction is
//! rate-limited per tick.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WorkloadClass {
    Tp,
    Ap,
    Streaming,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkloadLimits {
    pub limits: BTreeMap<WorkloadClass, u32>,
    pub compaction_per_tick: u64,
}

impl WorkloadLimits {
    pub fn new(limits: impl IntoIterator<Item = (WorkloadClass, u32)>, compaction_per_tick: u64) -> Self {
        Self {
            limits: limits.into_iter().collect(),
            compaction_per_tick,
        }
    }

    pub fn limit(&self, class: WorkloadClass) -> u32 {
        self.limits.get(&class).copied().unwrap_or(0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkloadQueue {
    active: BTreeMap<WorkloadClass, u32>,
    compaction_used: u64,
}

impl WorkloadQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active(&self, class: WorkloadClass) -> u32 {
        self.active.get(&class).copied().unwrap_or(0)
    }

    pub fn admit(&mut self, class: WorkloadClass, limits: &WorkloadLimits) -> Result<(), String> {
        let active = self.active(class);
        if active >= limits.limit(class) {
            return Err(format!("workload: {class:?} limit {} reached", limits.limit(class)));
        }
        self.active.insert(class, active + 1);
        Ok(())
    }

    pub fn release(&mut self, class: WorkloadClass) {
        if let Some(active) = self.active.get_mut(&class) {
            *active = active.saturating_sub(1);
        }
    }

    /// Background compaction gets at most its per-tick budget.
    pub fn compaction_allowance(&mut self, limits: &WorkloadLimits, requested: u64) -> u64 {
        let remaining = limits
            .compaction_per_tick
            .saturating_sub(self.compaction_used);
        let granted = remaining.min(requested);
        self.compaction_used += granted;
        granted
    }

    pub fn new_tick(&mut self) {
        self.compaction_used = 0;
    }
}
