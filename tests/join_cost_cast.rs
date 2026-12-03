use dendro_ir::cost::CostModel;
use dendro_ir::scalar::{CastKind, ScalarProgram, ScalarStep, Value};

#[test]
fn join_rows_use_ndv_when_known() {
    let model = CostModel::new();
    // 1000 rows x 10 rows with 100 distinct keys -> 100 output rows.
    assert_eq!(model.estimate_join_rows(1000.0, 10.0, 100, 100), 100.0);
    assert!((model.join_selectivity(100, 100) - 0.01).abs() < 1e-9);
}

#[test]
fn join_rows_fall_back_to_a_fraction_of_the_cross_product() {
    let model = CostModel::new();
    assert_eq!(model.estimate_join_rows(100.0, 100.0, 0, 0), 1000.0);
}

#[test]
fn cast_steps_convert_narrow_scalars() {
    let cases = [
        (CastKind::IntToFloat, Value::Int(3), Value::Float(3.0)),
        (CastKind::FloatToInt, Value::Float(2.9), Value::Int(2)),
        (CastKind::IntToText, Value::Int(42), Value::Text("42".to_string())),
        (CastKind::TextToInt, Value::Text(" 7 ".to_string()), Value::Int(7)),
    ];
    for (kind, input, expected) in cases {
        let program = ScalarProgram::new(vec![ScalarStep::Column(0), ScalarStep::Cast(kind), ScalarStep::Return]);
        let value = program
            .eval_row(std::slice::from_ref(&input), &[])
            .expect("cast");
        assert_eq!(value, expected, "{kind:?}");
    }
}

#[test]
fn null_passes_through_cast() {
    let program = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Cast(CastKind::IntToText),
        ScalarStep::Return,
    ]);
    assert_eq!(
        program.eval_row(&[Value::Null], &[]).unwrap(),
        Value::Null
    );
}

#[test]
fn bad_text_cast_is_an_error() {
    let program = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Cast(CastKind::TextToInt),
        ScalarStep::Return,
    ]);
    let error = program
        .eval_row(&[Value::Text("abc".to_string())], &[])
        .expect_err("not a number");
    assert!(error.contains("cannot cast"), "{error}");
}

#[test]
fn cast_step_survives_bitcode() {
    let scalar = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Cast(CastKind::IntToFloat),
        ScalarStep::Return,
    ]);
    let mut program = dendro_ir::bitcode::BitcodeProgram::new();
    program.scalar_programs.push(scalar);
    let bytes = dendro_ir::bitcode::encode(&program).unwrap();
    let decoded = dendro_ir::bitcode::decode(&bytes).unwrap();
    assert_eq!(decoded.scalar_programs[0], program.scalar_programs[0]);
}
