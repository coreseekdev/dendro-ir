//! Flow-level scheduling.
//!
//! A fragment plan says which fragment produces data and which consumes it; a
//! flow says *how* it moves (router + stream) and, when a schedule is known,
//! which nodes are on each end.  This is the layer a DistSQL-style runner needs
//! before it can open transports per exchange.

use crate::exec_plan::{ExchangeKind, ExecutionPlan, FragmentId, OperatorId};
use crate::schedule::{NodeId, Schedule};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlowRouter {
    /// Everything goes to one consumer.
    Single,
    /// Rows are partitioned by the given columns.
    Hash(Vec<u32>),
    /// Every consumer gets every row.
    Mirror,
    /// Rows keep whatever placement they already had.
    PassThrough,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowStream {
    /// Order between rows is preserved.
    Ordered,
    /// Rows may interleave across senders.
    Unordered,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowSpec {
    pub id: u32,
    pub exchange: ExchangeKind,
    pub source_fragment: FragmentId,
    pub source_operator: OperatorId,
    pub target_fragment: FragmentId,
    pub target_operator: OperatorId,
    pub router: FlowRouter,
    pub stream: FlowStream,
    /// Nodes on each end, when a schedule was supplied.
    pub source_node: Option<NodeId>,
    pub target_node: Option<NodeId>,
}

impl FlowSpec {
    pub fn is_remote(&self) -> bool {
        match (self.source_node, self.target_node) {
            (Some(source), Some(target)) => source != target,
            _ => self.source_fragment != self.target_fragment,
        }
    }
}

/// Turn every declared exchange into a flow, without node placement.
pub fn plan_flows(plan: &ExecutionPlan) -> Result<Vec<FlowSpec>, String> {
    plan_flows_with_schedule(plan, None)
}

/// Same, but resolve each end to a node when a schedule is available.
pub fn plan_flows_with_schedule(
    plan: &ExecutionPlan,
    schedule: Option<&Schedule>,
) -> Result<Vec<FlowSpec>, String> {
    plan.validate()?;
    let mut flows = Vec::new();
    for fragment in &plan.fragments {
        for exchange in &fragment.exchanges {
            let (router, stream) = match exchange.kind {
                ExchangeKind::Broadcast => (FlowRouter::Mirror, FlowStream::Unordered),
                ExchangeKind::Hash => (
                    FlowRouter::Hash(exchange.partition_keys.clone()),
                    FlowStream::Unordered,
                ),
                ExchangeKind::Gather => (FlowRouter::Single, FlowStream::Ordered),
                ExchangeKind::Passthrough => (FlowRouter::PassThrough, FlowStream::Ordered),
            };
            let source_node = schedule.and_then(|s| s.node(exchange.source_fragment));
            let target_node = schedule.and_then(|s| s.node(exchange.target_fragment));
            flows.push(FlowSpec {
                id: flows.len() as u32,
                exchange: exchange.kind,
                source_fragment: exchange.source_fragment,
                source_operator: exchange.source,
                target_fragment: exchange.target_fragment,
                target_operator: exchange.target,
                router,
                stream,
                source_node,
                target_node,
            });
        }
    }
    Ok(flows)
}
