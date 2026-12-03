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
