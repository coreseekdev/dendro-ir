//! Fragment scheduling skeleton for distributed execution.
//!
//! This does not perform RPC or data movement.  It validates that every fragment
//! is assigned to exactly one node and that exchange endpoints point at assigned
//! fragments; the network runtime will consume this schedule.

use std::collections::{BTreeMap, BTreeSet};

use crate::exec_plan::{ExecutionPlan, FragmentId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    node_count: u32,
    assignments: BTreeMap<FragmentId, NodeId>,
    degrees: BTreeMap<FragmentId, u32>,
}

impl Schedule {
    pub fn new(node_count: u32) -> Result<Self, String> {
        if node_count == 0 {
            return Err("schedule: node count must be positive".to_string());
        }
        Ok(Self {
            node_count,
            assignments: BTreeMap::new(),
            degrees: BTreeMap::new(),
        })
    }

    /// Round-robin assignment in fragment order; deterministic for a given plan.
    pub fn round_robin(plan: &ExecutionPlan, node_count: u32) -> Result<Self, String> {
        plan.validate()?;
        let mut schedule = Self::new(node_count)?;
        for (index, fragment) in plan.fragments.iter().enumerate() {
            schedule.assign(fragment.id, NodeId((index as u32) % node_count))?;
        }
        schedule.validate(plan)?;
        Ok(schedule)
    }

    /// Round-robin assignment that also records per-fragment parallelism and
    /// validates it against exchanges (hash keys, gather/broadcast targets).
    pub fn round_robin_with_degrees(
        plan: &ExecutionPlan,
        node_count: u32,
        degrees: &[crate::parallel::FragmentDegree],
    ) -> Result<Self, String> {
        plan.validate()?;
        crate::parallel::validate_parallelism(plan, degrees)?;
        let mut schedule = Self::new(node_count)?;
        for (index, fragment) in plan.fragments.iter().enumerate() {
            schedule.assign(fragment.id, NodeId((index as u32) % node_count))?;
        }
        for degree in degrees {
            schedule.degrees.insert(degree.fragment, degree.degree);
        }
        schedule.validate(plan)?;
        Ok(schedule)
    }

    pub fn degree(&self, fragment: FragmentId) -> Option<u32> {
        self.degrees.get(&fragment).copied()
    }

    pub fn assign(&mut self, fragment: FragmentId, node: NodeId) -> Result<(), String> {
        if node.0 >= self.node_count {
            return Err(format!(
                "schedule: node {:?} out of range (node_count {})",
                node, self.node_count
            ));
        }
        if self.assignments.insert(fragment, node).is_some() {
            return Err(format!("schedule: fragment {:?} assigned twice", fragment));
        }
        Ok(())
    }

    /// Move an already-assigned fragment to another node (failover).
    pub fn move_fragment(&mut self, fragment: FragmentId, node: NodeId) -> Result<(), String> {
        if node.0 >= self.node_count {
            return Err(format!(
                "schedule: node {node:?} out of range (node_count {})",
                self.node_count
            ));
        }
        if self.assignments.insert(fragment, node).is_none() {
            return Err(format!("schedule: fragment {fragment:?} is not assigned"));
        }
        Ok(())
    }

    pub fn node(&self, fragment: FragmentId) -> Option<NodeId> {
        self.assignments.get(&fragment).copied()
    }

    pub fn node_count(&self) -> u32 {
        self.node_count
    }

    /// Move a fragment after a node failure.  The caller re-validates against
    /// the plan once the new placement is complete.
    pub fn reassign(&mut self, fragment: FragmentId, node: NodeId) -> Result<(), String> {
        if node.0 >= self.node_count {
            return Err(format!(
                "schedule: node {:?} out of range (node_count {})",
                node,
                self.node_count
            ));
        }
        self.assignments.insert(fragment, node);
        Ok(())
    }

    pub fn fragments_on(&self, node: NodeId) -> Vec<FragmentId> {
        self.assignments
            .iter()
            .filter_map(|(fragment, assigned)| (*assigned == node).then_some(*fragment))
            .collect()
    }

    pub fn validate(&self, plan: &ExecutionPlan) -> Result<(), String> {
        plan.validate()?;
        let expected: BTreeSet<FragmentId> = plan.fragments.iter().map(|f| f.id).collect();
        let actual: BTreeSet<FragmentId> = self.assignments.keys().copied().collect();
        if expected != actual {
            return Err("schedule: fragment assignment set does not match plan".to_string());
        }
        for (fragment, node) in &self.assignments {
            if node.0 >= self.node_count {
                return Err(format!(
                    "schedule: fragment {:?} assigned to out-of-range node {:?}",
                    fragment, node
                ));
            }
        }
        for fragment in &plan.fragments {
            for exchange in &fragment.exchanges {
                if !self.assignments.contains_key(&exchange.source_fragment) {
                    return Err(format!(
                        "schedule: exchange source fragment {:?} is unassigned",
                        exchange.source_fragment
                    ));
                }
                if !self.assignments.contains_key(&exchange.target_fragment) {
                    return Err(format!(
                        "schedule: exchange target fragment {:?} is unassigned",
                        exchange.target_fragment
                    ));
                }
            }
        }
        Ok(())
    }
}
