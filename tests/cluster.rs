use dendro_ir::cluster::Cluster;
use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, SinkKind, SourceKind};
use dendro_ir::schedule::{NodeId, Schedule};

fn plan(fragments: u32) -> ExecutionPlan {
    let mut plan = ExecutionPlan::new(FragmentId(0));
    for id in 0..fragments {
        let mut fragment = Fragment::new(FragmentId(id));
        let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
        let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
        fragment.operator_mut(sink).inputs = vec![dendro_ir::exec_plan::PortRef::new(source, 0)];
        fragment.sources.push(source);
        fragment.sinks.push(sink);
        plan.add_fragment(fragment);
    }
    plan
}

#[test]
fn heartbeat_timeout_marks_nodes_unhealthy() {
    let mut cluster = Cluster::new(5);
    cluster.register(NodeId(0), 0);
    cluster.register(NodeId(1), 0);
    cluster.heartbeat(NodeId(0), 10).unwrap();
    assert_eq!(cluster.expire(11), vec![NodeId(1)]);
    assert!(cluster.is_healthy(NodeId(0)));
    assert!(!cluster.is_healthy(NodeId(1)));
    assert_eq!(cluster.expire(12), Vec::<NodeId>::new());
}

#[test]
fn unknown_node_heartbeat_is_rejected() {
    let mut cluster = Cluster::new(5);
    assert!(cluster.heartbeat(NodeId(7), 1).is_err());
}

#[test]
fn failover_moves_fragments_to_a_live_node() {
    let plan = plan(2);
    let mut schedule = Schedule::round_robin(&plan, 2).unwrap();
    let mut cluster = Cluster::new(5);
    cluster.register(NodeId(0), 18);
    cluster.register(NodeId(1), 0);
    let moves = cluster.failover(&mut schedule, 20).unwrap();
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].fragment, FragmentId(1));
    assert_eq!(moves[0].from, NodeId(1));
    assert_eq!(moves[0].to, NodeId(0));
    schedule.validate(&plan).unwrap();
}

#[test]
fn failover_without_a_live_node_fails() {
    let plan = plan(1);
    let mut schedule = Schedule::round_robin(&plan, 1).unwrap();
    let mut cluster = Cluster::new(5);
    cluster.register(NodeId(0), 0);
    let error = cluster
        .failover(&mut schedule, 100)
        .expect_err("no live node");
    assert!(error.contains("no healthy node"), "{error}");
}
