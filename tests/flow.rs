use dendro_ir::exec_plan::{
    ExchangeKind, ExchangeSpec, ExecOp, ExecutionPlan, Fragment, FragmentId, OperatorId, PortRef,
    SinkKind, SourceKind,
};
use dendro_ir::flow::{plan_flows, plan_flows_with_schedule, FlowRouter, FlowStream};
use dendro_ir::schedule::Schedule;

fn plan_with(kind: ExchangeKind, keys: Vec<u32>) -> ExecutionPlan {
    let mut plan = ExecutionPlan::new(FragmentId(0));
    for id in 0..2 {
        let mut fragment = Fragment::new(FragmentId(id));
        let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
        let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
        fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
        fragment.sources.push(source);
        fragment.sinks.push(sink);
        if id == 0 {
            fragment.exchanges.push(ExchangeSpec {
                kind,
                partition_keys: keys.clone(),
                source_fragment: FragmentId(0),
                target_fragment: FragmentId(1),
                source: OperatorId(1),
                target: OperatorId(0),
            });
        }
        plan.add_fragment(fragment);
    }
    plan
}

#[test]
fn hash_exchange_becomes_a_hash_router() {
    let plan = plan_with(ExchangeKind::Hash, vec![2]);
    let flows = plan_flows(&plan).unwrap();
    assert_eq!(flows.len(), 1);
    let flow = &flows[0];
    assert_eq!(flow.router, FlowRouter::Hash(vec![2]));
    assert_eq!(flow.stream, FlowStream::Unordered);
    assert_eq!(flow.source_fragment, FragmentId(0));
    assert_eq!(flow.target_fragment, FragmentId(1));
    assert!(flow.is_remote(), "cross-fragment exchange is remote");
}

#[test]
fn broadcast_mirrors_and_gather_is_ordered() {
    let broadcast = plan_with(ExchangeKind::Broadcast, vec![]);
    let flows = plan_flows(&broadcast).unwrap();
    assert_eq!(flows[0].router, FlowRouter::Mirror);

    let gather = plan_with(ExchangeKind::Gather, vec![]);
    let flows = plan_flows(&gather).unwrap();
    assert_eq!(flows[0].router, FlowRouter::Single);
    assert_eq!(flows[0].stream, FlowStream::Ordered);
}

#[test]
fn schedule_resolves_flow_endpoints() {
    let plan = plan_with(ExchangeKind::Hash, vec![0]);
    let mut schedule = Schedule::round_robin(&plan, 4).unwrap();
    schedule.move_fragment(FragmentId(1), dendro_ir::schedule::NodeId(3)).unwrap();
    let flows = plan_flows_with_schedule(&plan, Some(&schedule)).unwrap();
    assert_eq!(flows[0].source_node, Some(dendro_ir::schedule::NodeId(0)));
    assert_eq!(flows[0].target_node, Some(dendro_ir::schedule::NodeId(3)));
    assert!(flows[0].is_remote());
}

#[test]
fn a_plan_without_exchanges_has_no_flows() {
    let mut plan = ExecutionPlan::new(FragmentId(0));
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    fragment.sources.push(source);
    plan.add_fragment(fragment);
    assert!(plan_flows(&plan).unwrap().is_empty());
}
