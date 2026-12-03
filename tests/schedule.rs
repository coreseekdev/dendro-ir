use dendro_ir::exec_plan::{
    ExchangeKind, ExchangeSpec, ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind,
    SourceKind,
};
use dendro_ir::parallel::FragmentDegree;
use dendro_ir::schedule::{NodeId, Schedule};

fn plan_with_exchange() -> ExecutionPlan {
    let mut left = Fragment::new(FragmentId(0));
    let left_source = left.add_operator(ExecOp::Source(SourceKind::CurrentRange));
    let left_sink = left.add_operator(ExecOp::Sink(SinkKind::Result));
    left.operator_mut(left_sink).inputs = vec![PortRef::new(left_source, 0)];
    left.sources.push(left_source);
    left.sinks.push(left_sink);

    let mut right = Fragment::new(FragmentId(1));
    let right_source = right.add_operator(ExecOp::Source(SourceKind::RemoteScan));
    let right_sink = right.add_operator(ExecOp::Sink(SinkKind::Result));
    right.operator_mut(right_sink).inputs = vec![PortRef::new(right_source, 0)];
    right.sources.push(right_source);
    right.sinks.push(right_sink);

    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(left);
    plan.add_fragment(right);
    plan.fragment_mut(FragmentId(0))
        .exchanges
        .push(ExchangeSpec {
            kind: ExchangeKind::Hash,
            partition_keys: vec![0],
            source_fragment: FragmentId(0),
            target_fragment: FragmentId(1),
            source: left_sink,
            target: right_source,
        });
    plan
}

#[test]
fn round_robin_assigns_every_fragment() {
    let plan = plan_with_exchange();
    let schedule = Schedule::round_robin(&plan, 2).unwrap();
    assert_eq!(schedule.node(FragmentId(0)), Some(NodeId(0)));
    assert_eq!(schedule.node(FragmentId(1)), Some(NodeId(1)));
    assert_eq!(schedule.fragments_on(NodeId(0)), vec![FragmentId(0)]);
    schedule.validate(&plan).unwrap();
}

#[test]
fn round_robin_with_degrees_records_and_validates_parallelism() {
    let plan = plan_with_exchange();
    let degrees = [
        FragmentDegree { fragment: FragmentId(0), degree: 2 },
        FragmentDegree { fragment: FragmentId(1), degree: 2 },
    ];
    let schedule = Schedule::round_robin_with_degrees(&plan, 2, &degrees).unwrap();
    assert_eq!(schedule.degree(FragmentId(0)), Some(2));
    assert_eq!(schedule.degree(FragmentId(1)), Some(2));

    let bad = [
        FragmentDegree { fragment: FragmentId(0), degree: 2 },
        FragmentDegree { fragment: FragmentId(1), degree: 0 },
    ];
    assert!(Schedule::round_robin_with_degrees(&plan, 2, &bad).is_err());
}

#[test]
fn duplicate_and_out_of_range_assignments_are_rejected() {
    let mut schedule = Schedule::new(2).unwrap();
    schedule.assign(FragmentId(0), NodeId(0)).unwrap();
    assert!(schedule.assign(FragmentId(0), NodeId(1)).is_err());
    assert!(schedule.assign(FragmentId(1), NodeId(2)).is_err());
}

#[test]
fn missing_fragment_assignment_is_rejected() {
    let plan = plan_with_exchange();
    let mut schedule = Schedule::new(2).unwrap();
    schedule.assign(FragmentId(0), NodeId(0)).unwrap();
    assert!(schedule.validate(&plan).is_err());
}
