use dendro_ir::cascades_rules::with_cost_model;
use dendro_ir::cost::CostModel;
use dendro_ir::memo::{
    Cost, Distribution, LogicalProperties, Memo, MemoExpr, OpKind, PhysicalProperties,
};
use dendro_ir::meta::TableStats;
use dendro_ir::Type;

fn scan_group(memo: &mut Memo, cardinality: Option<f64>, payload: &[(&str, &str)]) -> dendro_ir::memo::GroupId {
    let mut properties = LogicalProperties::new(vec![Type::I64]);
    if let Some(cardinality) = cardinality {
        properties = properties.with_cardinality(cardinality);
    }
    let group = memo.add_group(properties);
    let mut expr = MemoExpr::logical(OpKind::Scan, vec![]);
    for (key, value) in payload {
        expr = expr.with_payload(*key, *value);
    }
    memo.add_expr(group, expr);
    group
}

#[test]
fn stats_rows_drive_scan_cost() {
    let model = CostModel::new().with_table("orders", TableStats::new(10_000));
    let mut memo = Memo::new();
    let scan = scan_group(&mut memo, None, &[("table", "orders")]);
    let cascades = with_cost_model(model);
    cascades.optimize(&mut memo, scan).unwrap();

    // rows 10k * (cpu 1.0 + io 1.0)
    assert_eq!(memo.best_cost(scan), Some(20_000.0));
}

#[test]
fn index_scan_uses_ndv_selectivity() {
    let model = CostModel::new().with_table(
        "orders",
        TableStats::new(10_000).with_ndv("0", 100),
    );
    let mut memo = Memo::new();
    let scan = scan_group(
        &mut memo,
        None,
        &[("table", "orders"), ("index", "0")],
    );
    let cascades = with_cost_model(model);
    cascades.optimize(&mut memo, scan).unwrap();

    let best = memo.group(scan).best.expect("physical scan");
    assert_eq!(
        memo.expr(best).payload.get("access").map(String::as_str),
        Some("index"),
        "NDV selectivity must make the index path cheaper"
    );
    // 1/100 selectivity: 100 rows scanned * (cpu 1.0 + io 0.2)
    assert_eq!(memo.best_cost(scan), Some(120.0));
}

#[test]
fn model_without_stats_falls_back_to_cardinality() {
    let mut memo = Memo::new();
    let scan = scan_group(&mut memo, Some(50.0), &[("table", "unknown")]);
    let cascades = with_cost_model(CostModel::new());
    cascades.optimize(&mut memo, scan).unwrap();
    assert_eq!(memo.best_cost(scan), Some(100.0));
}

#[test]
fn exchange_network_cost_comes_from_the_model() {
    let mut model = CostModel::new();
    model.network_per_row = 5.0;

    let mut memo = Memo::new();
    let root = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    memo.add_expr(root, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(
        root,
        MemoExpr::physical(
            OpKind::Scan,
            vec![],
            PhysicalProperties::any(),
            Cost::new(100.0, 1.0, 0.0, 0.0),
        )
        .with_required(PhysicalProperties::distributed(Distribution::Hash(vec![0]))),
    );
    let cascades = with_cost_model(model);
    cascades.optimize(&mut memo, root).unwrap();

    let exchange = (0..memo.group_count()).find_map(|group| {
        memo.group(dendro_ir::memo::GroupId(group as u32))
            .exprs
            .iter()
            .find(|expr| memo.expr(**expr).op == OpKind::Exchange)
            .copied()
    });
    let cost = memo
        .expr(exchange.expect("exchange enforcer"))
        .cost
        .expect("exchange cost");
    assert_eq!(cost.network, 500.0, "100 rows * 5.0 per row");
}

#[test]
fn histogram_bucket_selectivity_is_used() {
    use dendro_ir::cost::CostModel;
    use dendro_ir::meta::{ColumnStats, HistogramBucket, TableStats};

    let mut stats = TableStats::new(100);
    stats.columns.insert(
        "v".to_string(),
        ColumnStats {
            min: 0,
            max: 20,
            buckets: vec![
                HistogramBucket { lower: 0, upper: 10, count: 70 },
                HistogramBucket { lower: 10, upper: 20, count: 30 },
            ],
        },
    );
    let model = CostModel::new().with_table("t", stats);
    assert!((model.histogram_selectivity("t", "v", 5) - 0.7).abs() < 1e-9);
    assert!((model.histogram_selectivity("t", "v", 15) - 0.3).abs() < 1e-9);
    // Outside every bucket falls back to the default selectivity.
    assert_eq!(model.histogram_selectivity("t", "v", 99), model.default_selectivity);
}

