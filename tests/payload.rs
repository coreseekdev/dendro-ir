use dendro_ir::exec_plan::{ExecOp, Operator, OperatorId, SourceKind};
use dendro_ir::payload::{Bound, KeyRange, ScanSpec};

#[test]
fn scan_spec_round_trips_through_operator_payload() {
    let spec = ScanSpec::new(7)
        .with_index(3)
        .with_keys([0, 1])
        .with_range(KeyRange {
            column: 0,
            lower: Bound::Inclusive(-5),
            upper: Bound::Exclusive(42),
        })
        .with_range(KeyRange {
            column: 1,
            lower: Bound::Unbounded,
            upper: Bound::Inclusive(9),
        });

    let operator = Operator::new(OperatorId(0), ExecOp::Source(SourceKind::CurrentRange))
        .with_scan_spec(&spec);
    let decoded = operator.scan_spec().unwrap().expect("scan spec");
    assert_eq!(decoded, spec);
}

#[test]
fn scan_spec_is_none_without_a_payload() {
    let operator = Operator::new(OperatorId(0), ExecOp::Source(SourceKind::CurrentPoint));
    assert!(operator.scan_spec().unwrap().is_none());
}

#[test]
fn truncated_scan_payload_is_rejected() {
    let spec = ScanSpec::new(1).with_keys([0, 1, 2]);
    let mut payload = spec.encode();
    payload.pop();
    assert!(ScanSpec::decode(&payload).is_err());
}

#[test]
fn scan_spec_survives_bitcode_round_trip() {
    let spec = ScanSpec::new(11).with_index(2).with_keys([3]);
    let mut fragment = dendro_ir::exec_plan::Fragment::new(dendro_ir::exec_plan::FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentRange));
    fragment.operator_mut(source).payload = spec.encode();
    let sink = fragment.add_operator(ExecOp::Sink(dendro_ir::exec_plan::SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![dendro_ir::exec_plan::PortRef::new(source, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = dendro_ir::exec_plan::ExecutionPlan::new(dendro_ir::exec_plan::FragmentId(0));
    plan.add_fragment(fragment);

    let program = plan.to_bitcode().unwrap();
    let bytes = dendro_ir::bitcode::encode(&program).unwrap();
    let decoded = dendro_ir::bitcode::decode(&bytes).unwrap();
    let restored = dendro_ir::exec_plan::ExecutionPlan::from_bitcode(&decoded).unwrap();
    let restored_spec = restored
        .fragment(dendro_ir::exec_plan::FragmentId(0))
        .operator(dendro_ir::exec_plan::OperatorId(0))
        .scan_spec()
        .unwrap()
        .expect("scan spec");
    assert_eq!(restored_spec, spec);
}
