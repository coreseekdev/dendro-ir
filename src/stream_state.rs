//! Key-grouped streaming state backend (H27).
//!
//! State is split into key groups so a checkpoint can cover only the groups a
//! task owns, spill keeps memory under a budget, and rescale only changes the
//! group-to-task assignment rather than rewriting keys.

use std::collections::BTreeMap;

use crate::stream_exec::StateBackend;
use crate::streaming::StateKey;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupStateSnapshot {
    pub groups: BTreeMap<u32, BTreeMap<StateKey, i64>>,
}

/// State of one key group with a memory budget; entries beyond the budget move
/// to the spill map but remain readable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetedState {
    live: BTreeMap<StateKey, i64>,
    spilled: BTreeMap<StateKey, i64>,
    live_bytes: usize,
    budget_bytes: usize,
}

impl BudgetedState {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            live: BTreeMap::new(),
            spilled: BTreeMap::new(),
            live_bytes: 0,
            budget_bytes,
        }
    }

    pub fn put(&mut self, key: StateKey, value: i64) {
        let cost = key.key.len() + 8;
        self.remove(&key);
        if self.live_bytes + cost > self.budget_bytes && !self.live.is_empty() {
            self.spill_all();
        }
        self.live_bytes += cost;
        self.live.insert(key, value);
    }

    pub fn get(&self, key: &StateKey) -> Option<i64> {
        self.live.get(key).or_else(|| self.spilled.get(key)).copied()
    }

    pub fn remove(&mut self, key: &StateKey) {
        if self.live.remove(key).is_some() {
            self.live_bytes = self.live_bytes.saturating_sub(key.key.len() + 8);
        }
        self.spilled.remove(key);
    }

    /// Move every live entry to spill; values remain readable.
    pub fn spill_all(&mut self) {
        for (key, value) in std::mem::take(&mut self.live) {
            self.spilled.insert(key, value);
        }
        self.live_bytes = 0;
    }

    pub fn spilled_len(&self) -> usize {
        self.spilled.len()
    }

    pub fn len(&self) -> usize {
        self.live.len() + self.spilled.len()
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_empty() && self.spilled.is_empty()
    }

    pub fn snapshot(&self) -> BTreeMap<StateKey, i64> {
        let mut all = self.spilled.clone();
        all.extend(self.live.clone());
        all
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupedStateBackend {
    groups: BTreeMap<u32, BudgetedState>,
    budget_per_group: usize,
    backend: StateBackend,
}

impl GroupedStateBackend {
    pub fn new(budget_per_group: usize) -> Self {
        Self {
            groups: BTreeMap::new(),
            budget_per_group,
            backend: StateBackend::Memory,
        }
    }

    pub fn with_backend(mut self, backend: StateBackend) -> Self {
        self.backend = backend;
        self
    }

    pub fn backend(&self) -> StateBackend {
        self.backend
    }

    pub fn put(&mut self, group: u32, key: StateKey, value: i64) {
        self.groups
            .entry(group)
            .or_insert_with(|| BudgetedState::new(self.budget_per_group))
            .put(key, value);
    }

    pub fn get(&self, group: u32, key: &StateKey) -> Option<i64> {
        self.groups.get(&group).and_then(|state| state.get(key))
    }

    /// Incremental checkpoint: only the requested groups are copied.
    pub fn checkpoint(&self, groups: &[u32]) -> GroupStateSnapshot {
        GroupStateSnapshot {
            groups: groups
                .iter()
                .filter_map(|group| {
                    self.groups
                        .get(group)
                        .map(|state| (*group, state.snapshot()))
                })
                .collect(),
        }
    }

    pub fn restore(&mut self, snapshot: &GroupStateSnapshot) {
        for (group, entries) in &snapshot.groups {
            let state = self
                .groups
                .entry(*group)
                .or_insert_with(|| BudgetedState::new(self.budget_per_group));
            for (key, value) in entries {
                state.put(key.clone(), *value);
            }
        }
    }

    pub fn spilled(&self) -> usize {
        self.groups.values().map(BudgetedState::spilled_len).sum()
    }

    pub fn len(&self) -> usize {
        self.groups.values().map(BudgetedState::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.values().all(BudgetedState::is_empty)
    }
}

/// Parallelism change: key groups keep their data, only ownership moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RescalePlan {
    pub from_parallelism: u32,
    pub to_parallelism: u32,
}

impl RescalePlan {
    pub fn new(from_parallelism: u32, to_parallelism: u32) -> Result<Self, String> {
        if from_parallelism == 0 || to_parallelism == 0 {
            return Err("rescale: parallelism must be positive".to_string());
        }
        Ok(Self {
            from_parallelism,
            to_parallelism,
        })
    }

    pub fn owner(&self, key_group: u32, parallelism: u32) -> u32 {
        key_group % parallelism.max(1)
    }

    /// Group -> task ownership before and after the rescale.
    pub fn assignments(&self, groups: u32) -> (BTreeMap<u32, u32>, BTreeMap<u32, u32>) {
        let before = (0..groups)
            .map(|group| (group, self.owner(group, self.from_parallelism)))
            .collect();
        let after = (0..groups)
            .map(|group| (group, self.owner(group, self.to_parallelism)))
            .collect();
        (before, after)
    }
}
