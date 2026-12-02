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
fn filter_column_matches_row_evaluation() {
    let program = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Const(Value::Int(2)),
        ScalarStep::Compare(CompareOp::Ge),
        ScalarStep::Return,
    ]);
    let column = vec![Value::Int(1), Value::Int(2), Value::Null, Value::Int(5)];
    let keep = program.filter_column(&column).expect("simple compare");
    assert_eq!(keep, vec![false, true, false, true]);
    // The vectorised predicate must agree with the row evaluator.
    for (index, value) in column.iter().enumerate() {
        let row = [value.clone()];
        let expected = matches!(program.eval_row(&row, &[]).unwrap(), Value::Bool(true));
        assert_eq!(keep[index], expected, "row {index}");
    }

    let complex = ScalarProgram::new(vec![ScalarStep::Not, ScalarStep::Return]);
    assert!(complex.filter_column(&column).is_none());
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
