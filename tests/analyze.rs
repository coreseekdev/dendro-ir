use dendro_ir::analyze::{analyze_rows, AnalyzeConfig};
use dendro_ir::cost::CostModel;
use dendro_ir::scalar::Value;

fn rows(count: usize) -> Vec<Vec<Value>> {
    (0..count)
        .map(|index| {
            vec![
                Value::Int((index % 10) as i64),
                Value::Text(format!("t{}", index % 4)),
                Value::Int((index * 10) as i64),
            ]
        })
        .collect()
}

#[test]
fn analyze_counts_rows_ndv_and_ranges() {
    let stats = analyze_rows(&["a", "b", "c"], &rows(100), AnalyzeConfig::default());
    assert_eq!(stats.rows, 100);
    assert_eq!(stats.ndv.get("a"), Some(&10));
    assert_eq!(stats.ndv.get("b"), Some(&4));
    let column = stats.columns.get("a").expect("numeric column stats");
    assert_eq!(column.min, 0);
    assert_eq!(column.max, 9);
    let total: u64 = column.buckets.iter().map(|bucket| bucket.count).sum();
    assert_eq!(total, 100, "every value lands in exactly one bucket");
}

#[test]
fn analyzed_stats_drive_range_selectivity() {
    let stats = analyze_rows(&["a", "b", "c"], &rows(100), AnalyzeConfig::default());
    let model = CostModel::new().with_table("orders", stats);
    // Column a is uniform 0..=9, so roughly a tenth of the rows match.
    let selectivity = model.range_selectivity("orders", "a", Some(0), Some(0));
    assert!(
        (selectivity - 0.1).abs() < 0.05,
        "expected ~0.1, got {selectivity}"
    );
    assert!(model.can_skip_range("orders", "a", Some(100), Some(200)));
}

#[test]
fn nulls_are_ignored_for_ndv_and_ranges() {
    let rows = vec![
        vec![Value::Int(1)],
        vec![Value::Null],
        vec![Value::Int(3)],
    ];
    let stats = analyze_rows(&["a"], &rows, AnalyzeConfig::default());
    assert_eq!(stats.rows, 3);
    assert_eq!(stats.ndv.get("a"), Some(&2));
    assert_eq!(stats.columns.get("a").map(|c| c.min), Some(1));
    assert_eq!(stats.columns.get("a").map(|c| c.max), Some(3));
}
