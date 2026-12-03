use dendro_ir::exec_plan::{
    ExchangeKind, ExchangeSpec, ExecOp, ExecutionPlan, Fragment, FragmentId, OperatorId, PortRef,
    SinkKind, SourceKind, TxnContext,
};
use dendro_ir::text::plan;

fn plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let filter = fragment.add_operator(ExecOp::Filter);
    fragment.operator_mut(filter).inputs = vec![PortRef::new(source, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(filter, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    fragment.exchanges.push(ExchangeSpec {
        kind: ExchangeKind::Gather,
        partition_keys: vec![0],
        source_fragment: FragmentId(0),
        target_fragment: FragmentId(0),
        source: OperatorId(1),
        target: OperatorId(0),
    });
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan.txn = Some(TxnContext::new("feature", 0xabc));
    plan
}

#[test]
fn text_round_trips_through_the_parser() {
    let original = plan();
    let text = plan::print(&original);
    let parsed = plan::parse(&text).expect("parse");
    assert_eq!(parsed, original);
}

#[test]
fn text_carries_txn_and_flows() {
    let text = plan::print(&plan());
    assert!(text.contains("txn feature 0000000000000abc"), "{text}");
    assert!(text.contains("exchange gather"), "{text}");
}

#[test]
fn text_is_deterministic() {
    let plan = plan();
    assert_eq!(plan::print(&plan), plan::print(&plan));
}

#[test]
fn parsed_plan_encodes_to_the_same_bitcode() {
    let original = plan();
    let parsed = plan::parse(&plan::print(&original)).expect("parse");
    let left = dendro_ir::bitcode::encode(&original.to_bitcode().unwrap()).unwrap();
    let right = dendro_ir::bitcode::encode(&parsed.to_bitcode().unwrap()).unwrap();
    assert_eq!(left, right);
}
#[test]
fn scalar_programs_are_not_carried_in_text() {
    let mut plan = plan();
    plan.fragment_mut(FragmentId(0)).operator_mut(OperatorId(1)).scalars = vec![0];
    let text = plan::print(&plan);
    let error = plan::parse(&text).expect_err("scalars require bitcode");
    assert!(error.contains("scalar programs"), "{error}");
}
#[test]
fn physical_properties_and_schema_round_trip() {
    use dendro_ir::memo::{Distribution, Engine, Layout, PhysicalProperties, SortKey};
    use dendro_ir::model::{ColumnType, RelType, Type};

    let mut plan = plan();
    let source = plan
        .fragment_mut(FragmentId(0))
        .operator_mut(OperatorId(0));
    source.properties = Some(PhysicalProperties {
        ordering: vec![SortKey {
            column: 0,
            descending: true,
            nulls_first: false,
        }],
        distribution: Distribution::Hash(vec![0, 1]),
        engine: Engine::Columnar,
        layout: Layout::Row,
    });
    source.output = Some(RelType::new([
        ColumnType::required("a,b", Type::I64),
        ColumnType::nullable("c:d", Type::Text),
        ColumnType::required("amount", Type::Decimal { precision: Some(10), scale: Some(2) }),
    ]));

    let text = plan::print(&plan);
    let parsed = plan::parse(&text).expect("parse physical plan");
    assert_eq!(parsed, plan);
}

#[test]
fn text_rejects_unknown_type_tokens() {
    let text = "plan root 0\nfragment 0\n  op 0 source:values schema=x:bogus\n  sinks 0\n";
    let error = plan::parse(text).expect_err("unknown type");
    assert!(error.contains("unknown type"), "{error}");
}


