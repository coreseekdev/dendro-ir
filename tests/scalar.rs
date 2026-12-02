use dendro_ir::scalar::{ArithOp, CompareOp, ScalarProgram, ScalarStep, Value};

#[test]
fn column_compare_and_return() {
    let program = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Const(Value::Int(10)),
        ScalarStep::Compare(CompareOp::Gt),
        ScalarStep::Return,
    ]);
    assert_eq!(
        program.eval_row(&[Value::Int(11)], &[]).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        program.eval_row(&[Value::Int(10)], &[]).unwrap(),
        Value::Bool(false)
    );
}

#[test]
fn arithmetic_and_params() {
    let program = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Param(0),
        ScalarStep::Arith(ArithOp::Add),
        ScalarStep::Return,
    ])
    .with_param_slots(vec![0]);
    assert_eq!(
        program
            .eval_row(&[Value::Int(4)], &[Value::Int(3)])
            .unwrap(),
        Value::Int(7)
    );
    assert!(program.eval_row(&[Value::Int(4)], &[]).is_err());
}

#[test]
fn null_comparison_is_null() {
    let program = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Const(Value::Int(1)),
        ScalarStep::Compare(CompareOp::Eq),
        ScalarStep::Return,
    ]);
    assert_eq!(program.eval_row(&[Value::Null], &[]).unwrap(), Value::Null);
}

#[test]
fn conditional_jump() {
    let program = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::JumpIfNotTrue(4),
        ScalarStep::Const(Value::Int(1)),
        ScalarStep::Return,
        ScalarStep::Const(Value::Int(0)),
        ScalarStep::Return,
    ]);
    assert_eq!(
        program.eval_row(&[Value::Bool(true)], &[]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        program.eval_row(&[Value::Bool(false)], &[]).unwrap(),
        Value::Int(0)
    );
}
