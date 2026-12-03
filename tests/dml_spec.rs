use dendro_ir::exec_plan::{
    DmlKind, DmlSpec, ExecOp, ExecutionPlan, Fragment, FragmentId, Operator, OperatorId, PortRef,
    SinkKind, SourceKind,
};

#[test]
fn dml_spec_round_trips_through_the_payload() {
    let spec = DmlSpec::new(7).returning([0, 2]);
    let operator =
        Operator::new(OperatorId(0), ExecOp::Dml(DmlKind::Insert)).with_dml_spec(&spec);
    let decoded = operator.dml_spec().unwrap().expect("dml spec");
    assert_eq!(decoded, spec);
}

#[test]
fn dml_spec_is_only_read_from_dml_or_sink_operators() {
    let spec = DmlSpec::new(1);
    let filter = Operator::new(OperatorId(0), ExecOp::Filter).with_dml_spec(&spec);
    assert!(filter.dml_spec().unwrap().is_none());

    let sink = Operator::new(OperatorId(0), ExecOp::Sink(SinkKind::Returning)).with_dml_spec(&spec);
    assert_eq!(sink.dml_spec().unwrap(), Some(spec));
}

#[test]
fn truncated_dml_payload_is_rejected() {
    let spec = DmlSpec::new(3).returning([1, 2, 3]);
    let mut payload = spec.encode();
    // Remove the checks count and the last returning column.
    payload.truncate(payload.len() - 2);
    assert!(DmlSpec::decode(&payload).is_err());
}

#[test]
fn dml_spec_survives_bitcode_round_trip() {
    let spec = DmlSpec::new(11).returning([4]);
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let dml = fragment.add_operator(ExecOp::Dml(DmlKind::Update));
    fragment.operator_mut(dml).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(dml).payload = spec.encode();
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Returning));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(dml, 0)];
    fragment.operator_mut(sink).payload = DmlSpec::new(11).returning([4]).encode();
    fragment.sources.push(source);
    fragment.sinks.push(sink);

    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    let program = plan.to_bitcode().unwrap();
    let bytes = dendro_ir::bitcode::encode(&program).unwrap();
    let decoded = dendro_ir::bitcode::decode(&bytes).unwrap();
    let restored = ExecutionPlan::from_bitcode(&decoded).unwrap();
    let operator = restored
        .fragment(FragmentId(0))
        .operator(OperatorId(1));
    assert_eq!(operator.dml_spec().unwrap(), Some(spec));
}
