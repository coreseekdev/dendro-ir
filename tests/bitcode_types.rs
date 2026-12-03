use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, Operator, OperatorId, SinkKind, SourceKind};
use dendro_ir::model::{ColumnType, RelType};
use dendro_ir::Type;

fn schema() -> RelType {
    RelType::new([
        ColumnType::required("id", Type::I64),
        ColumnType::nullable("name", Type::Text),
        ColumnType::required(
            "amount",
            Type::Decimal {
                precision: Some(10),
                scale: Some(2),
            },
        ),
        ColumnType::required("tags", Type::Tuple(vec![Type::Text, Type::Bool])),
    ])
}

fn plan(with_schema: bool) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let mut scan = Operator::new(OperatorId(0), ExecOp::Source(SourceKind::CurrentPoint));
    scan.outputs = vec![dendro_ir::exec_plan::PortRef::new(OperatorId(0), 0)];
    if with_schema {
        scan = scan.with_output(schema());
    }
    fragment.operators.push(scan);
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![dendro_ir::exec_plan::PortRef::new(OperatorId(0), 0)];
    fragment.sources.push(OperatorId(0));
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

fn roundtrip(plan: &ExecutionPlan) -> ExecutionPlan {
    let program = plan.to_bitcode().expect("bitcode");
    let bytes = dendro_ir::bitcode::encode(&program).expect("encode");
    let decoded = dendro_ir::bitcode::decode(&bytes).expect("decode");
    ExecutionPlan::from_bitcode(&decoded).expect("plan")
}

#[test]
fn column_schema_survives_the_roundtrip() {
    let original = plan(true);
    let restored = roundtrip(&original);
    let output = restored
        .fragment(FragmentId(0))
        .operator(OperatorId(0))
        .output
        .clone()
        .expect("output schema");
    assert_eq!(output, schema());
}

#[test]
fn legacy_plan_without_schema_still_roundtrips() {
    let original = plan(false);
    let restored = roundtrip(&original);
    assert!(
        restored
            .fragment(FragmentId(0))
            .operator(OperatorId(0))
            .output
            .is_none(),
        "no columns record means no schema"
    );
}

#[test]
fn schema_is_carried_in_the_program_columns() {
    let plan = plan(true);
    let program = plan.to_bitcode().expect("bitcode");
    assert_eq!(program.columns.len(), 1);
    assert_eq!(program.columns[0].0, 0);
    assert_eq!(program.columns[0].1, 0);
    assert_eq!(program.columns[0].2.columns.len(), 4);
}
