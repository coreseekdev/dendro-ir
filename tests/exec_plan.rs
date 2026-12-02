use dendro_ir::exec_plan::{
    DmlKind, ExchangeKind, ExchangeSpec, ExecOp, ExecutionPlan, Fragment, FragmentId, OperatorId,
    PortRef, SinkKind, SourceKind,
};

fn source_filter_sink() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let filter = fragment.add_operator(ExecOp::Filter);
    fragment.operator_mut(filter).inputs = vec![PortRef::new(source, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(filter, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);

    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn valid_fragment_dag() {
    let plan = source_filter_sink();
    plan.validate().unwrap();
    assert_eq!(plan.fragments.len(), 1);
    assert_eq!(plan.fragment(FragmentId(0)).operators.len(), 3);
}

#[test]
fn rejects_forward_or_missing_inputs() {
    let mut fragment = Fragment::new(FragmentId(0));
    let first = fragment.add_operator(ExecOp::Filter);
    fragment.operator_mut(first).inputs = vec![PortRef::new(OperatorId(1), 0)];
    fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    assert!(fragment.validate().is_err());

    let mut fragment = Fragment::new(FragmentId(0));
    let first = fragment.add_operator(ExecOp::Filter);
    fragment.operator_mut(first).inputs = vec![PortRef::new(OperatorId(9), 0)];
    assert!(fragment.validate().is_err());
}

#[test]
fn exchange_endpoints_are_validated() {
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
    plan.validate().unwrap();

    plan.fragment_mut(FragmentId(1))
        .exchanges
        .push(ExchangeSpec {
            kind: ExchangeKind::Gather,
            partition_keys: vec![],
            source_fragment: FragmentId(0),
            target_fragment: FragmentId(2),
            source: left_sink,
            target: right_source,
        });
    assert!(plan.validate().is_err());
}

#[test]
fn missing_root_is_rejected() {
    let plan = ExecutionPlan::new(FragmentId(7));
    assert!(plan.validate().is_err());
}

#[test]
fn dml_and_io_ops_are_part_of_execution_plan() {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let insert = fragment.add_operator(ExecOp::Dml(DmlKind::Insert));
    fragment.operator_mut(insert).inputs = vec![PortRef::new(source, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(insert, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    fragment.validate().unwrap();
}

#[test]
fn bitcode_roundtrip_preserves_plan() {
    let plan = source_filter_sink();
    let program = plan.to_bitcode().expect("to bitcode");
    let bytes = dendro_ir::bitcode::encode(&program).expect("encode");
    let decoded = dendro_ir::bitcode::decode(&bytes).expect("decode");
    let back = ExecutionPlan::from_bitcode(&decoded).expect("from bitcode");
    assert_eq!(back, plan);
}
