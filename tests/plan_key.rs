use dendro_ir::bitcode::{BitcodeFragment, BitcodeOperator, BitcodeProgram, Opcode};
use dendro_ir::plan_key::PlanKey;
use dendro_ir::scalar::{ScalarProgram, ScalarStep, Value};

fn program(payload: u32) -> BitcodeProgram {
    let mut program = BitcodeProgram::new();
    program.fragments.push(BitcodeFragment {
        id: 0,
        operators: vec![BitcodeOperator {
            id: 0,
            opcode: Opcode::Filter as u32,
            inputs: vec![],
            outputs: vec![],
            payload: vec![payload],
            scalars: vec![],
        }],
    });
    program
}

#[test]
fn same_plan_same_key() {
    let left = PlanKey::for_plan(&program(1), "catalog-1", "main").unwrap();
    let right = PlanKey::for_plan(&program(1), "catalog-1", "main").unwrap();
    assert_eq!(left, right);
    assert!(left.matches(&right));
    assert_eq!(left.hash_hex().len(), 16);
}

#[test]
fn different_plans_get_different_hashes() {
    let left = PlanKey::for_plan(&program(1), "catalog-1", "main").unwrap();
    let right = PlanKey::for_plan(&program(2), "catalog-1", "main").unwrap();
    assert_ne!(left.hash, right.hash);
    assert!(!left.matches(&right));
}

#[test]
fn catalog_and_branch_are_part_of_the_key() {
    let base = PlanKey::for_plan(&program(1), "catalog-1", "main").unwrap();
    let other_catalog = PlanKey::for_plan(&program(1), "catalog-2", "main").unwrap();
    let other_branch = PlanKey::for_plan(&program(1), "catalog-1", "feature").unwrap();
    assert_eq!(base.hash, other_catalog.hash, "hash covers the plan only");
    assert!(!base.matches(&other_catalog));
    assert!(!base.matches(&other_branch));
}

#[test]
fn parameter_slots_are_collected_and_sorted() {
    let mut program = program(1);
    program.scalar_programs.push(
        ScalarProgram::new(vec![
            ScalarStep::Param(2),
            ScalarStep::Param(0),
            ScalarStep::Const(Value::Int(1)),
            ScalarStep::Return,
        ])
        .with_param_slots(vec![2, 0]),
    );
    let key = PlanKey::for_plan(&program, "catalog-1", "main").unwrap();
    assert_eq!(key.params, vec![0, 2]);
}

fn tiny_plan() -> dendro_ir::exec_plan::ExecutionPlan {
    use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn execution_plan_exposes_a_stable_key() {
    let plan = tiny_plan();
    let left = plan.plan_key("catalog-1", "main").unwrap();
    let right = plan.plan_key("catalog-1", "main").unwrap();
    assert_eq!(left, right);
    assert_eq!(left.catalog_version, "catalog-1");
    assert_eq!(left.branch, "main");
}

#[test]
fn encoded_plan_carries_its_hash_in_metadata() {
    let plan = tiny_plan();
    let key = plan.plan_key("catalog-9", "dev").unwrap();
    let program = plan.to_bitcode_with_key("catalog-9", "dev").unwrap();
    let metadata = program.metadata.as_ref().expect("metadata");
    assert_eq!(metadata.plan_hash, key.hash_hex());
    assert_eq!(metadata.catalog_version, "catalog-9");

    let bytes = dendro_ir::bitcode::encode(&program).unwrap();
    let decoded = dendro_ir::bitcode::decode(&bytes).unwrap();
    assert_eq!(decoded.metadata.unwrap().plan_hash, key.hash_hex());
}
