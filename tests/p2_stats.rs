use dendro_ir::adaptive::{AdaptiveAction, AdaptivePolicy};
use dendro_ir::cost::CostModel;
use dendro_ir::meta::{ColumnStats, HistogramBucket, TableStats};
use dendro_ir::payload::{choose_encoding, ColumnEncoding, ScanSpec};
use dendro_ir::scalar::{CompareOp, ScalarProgram, ScalarStep, Value};

fn histogram_stats() -> TableStats {
    TableStats::new(400).with_column(
        "price",
        ColumnStats {
            min: 0,
            max: 400,
            buckets: vec![
                HistogramBucket { lower: 0, upper: 100, count: 100 },
                HistogramBucket { lower: 100, upper: 200, count: 100 },
                HistogramBucket { lower: 200, upper: 300, count: 100 },
                HistogramBucket { lower: 300, upper: 400, count: 100 },
            ],
        },
    )
}

#[test]
fn histogram_drives_range_selectivity() {
    let model = CostModel::new().with_table("orders", histogram_stats());
    let half = model.range_selectivity("orders", "price", Some(0), Some(199));
    assert!((half - 0.5).abs() < 1e-9, "got {half}");
    let quarter = model.range_selectivity("orders", "price", Some(300), Some(399));
    assert!((quarter - 0.25).abs() < 1e-9, "got {quarter}");
}

#[test]
fn ranges_outside_min_max_are_skipped() {
    let model = CostModel::new().with_table("orders", histogram_stats());
    assert!(model.can_skip_range("orders", "price", Some(1000), Some(2000)));
    assert_eq!(
        model.range_selectivity("orders", "price", Some(1000), None),
        0.0
    );
    assert!(!model.can_skip_range("orders", "price", Some(50), None));
}

#[test]
fn adaptive_policy_replans_on_large_drift() {
    let policy = AdaptivePolicy::default();
    assert_eq!(policy.decide(100.0, 200.0), AdaptiveAction::Keep);
    assert_eq!(policy.decide(100.0, 1000.0), AdaptiveAction::Replan);
    assert_eq!(policy.decide(0.0, 0.0), AdaptiveAction::Keep);
    assert_eq!(policy.decide(0.0, 10.0), AdaptiveAction::Replan);
}

#[test]
fn encoding_choice_tracks_cardinality_and_width() {
    assert_eq!(choose_encoding(1000, 10, 64), ColumnEncoding::Dictionary);
    assert_eq!(choose_encoding(1000, 900, 8), ColumnEncoding::BitPacked);
    assert_eq!(choose_encoding(1000, 900, 64), ColumnEncoding::Plain);
}

#[test]
fn scan_spec_carries_the_encoding() {
    let spec = ScanSpec::new(1).with_encoding(ColumnEncoding::Dictionary);
    let decoded = ScanSpec::decode(&spec.encode()).unwrap();
    assert_eq!(decoded.encoding, Some(ColumnEncoding::Dictionary));
}

#[test]
fn compiled_filter_matches_row_evaluation() {
    let program = ScalarProgram::new(vec![
        ScalarStep::Column(1),
        ScalarStep::Const(Value::Int(10)),
        ScalarStep::Compare(CompareOp::Lt),
        ScalarStep::Return,
    ]);
    let compiled = program.compile_filter().expect("simple predicate");
    let rows = [
        vec![Value::Int(0), Value::Int(5)],
        vec![Value::Int(0), Value::Int(10)],
        vec![Value::Int(0), Value::Null],
    ];
    for row in &rows {
        let expected = matches!(program.eval_row(row, &[]).unwrap(), Value::Bool(true));
        assert_eq!(compiled.matches(row), expected, "row {row:?}");
    }

    let complex = ScalarProgram::new(vec![ScalarStep::Not, ScalarStep::Return]);
    assert!(complex.compile_filter().is_none());
}
