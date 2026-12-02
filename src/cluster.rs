//! Cluster membership for the distributed scheduler: heartbeat tracking,
//! liveness and failover reassignment of fragments.
//!
//! Time is a caller-supplied logical tick so scheduling decisions stay
//! deterministic and testable; the network runtime feeds real timestamps.

use std::collections::BTreeMap;

use crate::exec_plan::FragmentId;
use crate::schedule::{NodeId, Schedule};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeState {
    pub last_heartbeat: u64,
    pub healthy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cluster {
    nodes: BTreeMap<NodeId, NodeState>,
    timeout: u64,
}

/// One fragment moved away from a failed node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failover {
    pub fragment: FragmentId,
    pub from: NodeId,
    pub to: NodeId,
}

impl Cluster {
    pub fn new(timeout: u64) -> Self {
        Self {
            nodes: BTreeMap::new(),
            timeout,
        }
    }

    pub fn register(&mut self, node: NodeId, tick: u64) {
        self.nodes.insert(
            node,
            NodeState {
                last_heartbeat: tick,
                healthy: true,
            },
        );
    }

    pub fn heartbeat(&mut self, node: NodeId, tick: u64) -> Result<(), String> {
        let state = self
            .nodes
            .get_mut(&node)
            .ok_or_else(|| format!("cluster: unknown node {node:?}"))?;
        state.last_heartbeat = tick;
        state.healthy = true;
        Ok(())
    }

    pub fn is_healthy(&self, node: NodeId) -> bool {
        self.nodes.get(&node).is_some_and(|state| state.healthy)
    }

    /// Mark nodes whose last heartbeat is older than the timeout.  Returns the
    /// nodes that transitioned to unhealthy in this call.
    pub fn expire(&mut self, now: u64) -> Vec<NodeId> {
        let mut expired = Vec::new();
        for (node, state) in &mut self.nodes {
            if state.healthy && now.saturating_sub(state.last_heartbeat) > self.timeout {
                state.healthy = false;
                expired.push(*node);
            }
        }
        expired
    }

    pub fn healthy_nodes(&self) -> Vec<NodeId> {
        self.nodes
            .iter()
            .filter_map(|(node, state)| state.healthy.then_some(*node))
            .collect()
    }

    /// Move every fragment off an unhealthy node onto the live node with the
    /// fewest fragments.  Fails when no healthy node can take over.
    pub fn failover(
        &mut self,
        schedule: &mut Schedule,
        now: u64,
    ) -> Result<Vec<Failover>, String> {
        self.expire(now);
        let mut moves = Vec::new();
        let dead: Vec<NodeId> = (0..schedule.node_count())
            .map(NodeId)
            .filter(|node| !self.is_healthy(*node))
            .collect();
        for node in dead {
            for fragment in schedule.fragments_on(node) {
                let target = self
                    .healthy_nodes()
                    .into_iter()
                    .min_by_key(|candidate| schedule.fragments_on(*candidate).len())
                    .ok_or_else(|| "cluster: no healthy node for failover".to_string())?;
                schedule.move_fragment(fragment, target)?;
                moves.push(Failover {
                    fragment,
                    from: node,
                    to: target,
                });
            }
            // A failed node stops being a valid target for later moves.
            self.nodes.remove(&node);
        }
        Ok(moves)
    }
}
