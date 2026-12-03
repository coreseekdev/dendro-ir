//! Distributed fault tolerance contract (H18): retry budgets, credit-based
//! backpressure, worker health and resource limits.
//!
//! Scheduling and RPC live in the host; these types pin the states and limits
//! so failure handling is part of the plan contract instead of ad-hoc code.

use std::collections::BTreeMap;

use crate::schedule::NodeId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeRole {
    Coordinator,
    Worker,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: NodeId,
    pub role: NodeRole,
    pub healthy: bool,
}

impl Node {
    pub fn worker(id: NodeId) -> Self {
        Self {
            id,
            role: NodeRole::Worker,
            healthy: true,
        }
    }

    pub fn coordinator(id: NodeId) -> Self {
        Self {
            id,
            role: NodeRole::Coordinator,
            healthy: true,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cluster {
    nodes: BTreeMap<u32, Node>,
}

impl Cluster {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, node: Node) {
        self.nodes.insert(node.id.0, node);
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id.0)
    }

    pub fn fail(&mut self, id: NodeId) -> bool {
        self.nodes.get_mut(&id.0).is_some_and(|node| {
            node.healthy = false;
            true
        })
    }

    pub fn heal(&mut self, id: NodeId) -> bool {
        self.nodes.get_mut(&id.0).is_some_and(|node| {
            node.healthy = true;
            true
        })
    }

    /// Workers that can take a reassigned fragment.
    pub fn available_workers(&self) -> Vec<NodeId> {
        self.nodes
            .values()
            .filter(|node| node.role == NodeRole::Worker && node.healthy)
            .map(|node| node.id)
            .collect()
    }

    /// Pick the least-loaded healthy worker deterministically.
    pub fn reassign(&self, load: &BTreeMap<u32, u32>) -> Option<NodeId> {
        self.available_workers()
            .into_iter()
            .min_by_key(|id| (load.get(&id.0).copied().unwrap_or(0), id.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub backoff_ms: u64,
}

impl RetryPolicy {
    pub fn new(max_attempts: u32, backoff_ms: u64) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            backoff_ms,
        }
    }

    pub fn budget(&self) -> RetryBudget {
        RetryBudget {
            remaining: self.max_attempts,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryBudget {
    remaining: u32,
}

impl RetryBudget {
    pub fn remaining(&self) -> u32 {
        self.remaining
    }

    /// Consume one attempt; false when the budget is exhausted.
    pub fn consume(&mut self) -> bool {
        if self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        true
    }
}

/// Credit-based exchange window: a sender may push only while credit is free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditWindow {
    capacity: usize,
    in_flight: usize,
}

impl CreditWindow {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            in_flight: 0,
        }
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    pub fn acquire(&mut self) -> bool {
        if self.in_flight >= self.capacity {
            return false;
        }
        self.in_flight += 1;
        true
    }

    pub fn release(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    pub fn is_saturated(&self) -> bool {
        self.in_flight >= self.capacity
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceLimit {
    pub max_memory_bytes: u64,
    pub max_spill_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceUsage {
    pub memory_bytes: u64,
    pub spill_bytes: u64,
}

impl ResourceUsage {
    /// Reserve memory; false when the reservation would exceed the limit.
    pub fn reserve_memory(&mut self, bytes: u64, limit: ResourceLimit) -> bool {
        if self.memory_bytes.saturating_add(bytes) > limit.max_memory_bytes {
            return false;
        }
        self.memory_bytes += bytes;
        true
    }

    pub fn release_memory(&mut self, bytes: u64) {
        self.memory_bytes = self.memory_bytes.saturating_sub(bytes);
    }

    /// Spill bytes to disk; false when the spill budget is exhausted.
    pub fn spill(&mut self, bytes: u64, limit: ResourceLimit) -> bool {
        if self.spill_bytes.saturating_add(bytes) > limit.max_spill_bytes {
            return false;
        }
        self.spill_bytes += bytes;
        self.memory_bytes = self.memory_bytes.saturating_sub(bytes);
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Running,
    Retrying,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub fragment: u32,
    pub node: NodeId,
    pub state: TaskState,
    pub budget: RetryBudget,
}

impl Task {
    pub fn new(fragment: u32, node: NodeId, policy: RetryPolicy) -> Self {
        Self {
            fragment,
            node,
            state: TaskState::Pending,
            budget: policy.budget(),
        }
    }

    pub fn start(&mut self) {
        if self.state == TaskState::Pending || self.state == TaskState::Retrying {
            self.state = TaskState::Running;
        }
    }

    /// Record a failure: retry while budget remains, otherwise fail.
    pub fn fail(&mut self) {
        self.state = if self.budget.consume() {
            TaskState::Retrying
        } else {
            TaskState::Failed
        };
    }

    pub fn succeed(&mut self) {
        self.state = TaskState::Done;
    }
}
