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
    let spec = ScanSpec::new(11)
        .with_index(2)
        .with_keys([3])
        .with_snapshot(1024)
        .with_branch(9);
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

#[test]
fn scan_spec_carries_snapshot_and_branch() {
    let spec = ScanSpec::new(5)
        .with_index(1)
        .with_keys([0])
        .with_snapshot(42)
        .with_branch(3);
    let decoded = ScanSpec::decode(&spec.encode()).unwrap();
    assert_eq!(decoded.as_of, Some(42));
    assert_eq!(decoded.branch, Some(3));
    assert_eq!(decoded, spec);
}

#[test]
fn legacy_scan_payload_decodes_without_snapshot() {
    // Old payloads end after the range block: table, index, keys, ranges.
    let payload = vec![5, u32::MAX, 1, 0, 0];
    let decoded = ScanSpec::decode(&payload).unwrap();
    assert_eq!(decoded.as_of, None);
    assert_eq!(decoded.branch, None);
    assert_eq!(decoded.keys, vec![0]);
}

#[test]
fn scan_spec_carries_engine_payload() {
    let spec = ScanSpec::new(9)
        .with_keys([1])
        .with_engine(3, [7, 8, 9]);
    let decoded = ScanSpec::decode(&spec.encode()).unwrap();
    assert_eq!(decoded.engine, Some(3));
    assert_eq!(decoded.engine_payload, vec![7, 8, 9]);
    assert_eq!(decoded, spec);
}

#[test]
fn legacy_payload_without_engine_decodes() {
    // Snapshot block (5 words) + empty engine block (3 words), no later tail.
    let payload = vec![9, u32::MAX, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let decoded = ScanSpec::decode(&payload).unwrap();
    assert_eq!(decoded.engine, None);
    assert!(decoded.engine_payload.is_empty());
    assert_eq!(decoded.deletion_vector, None);
    assert_eq!(decoded.retention_start, None);
}
