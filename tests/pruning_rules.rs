use dendro_ir::cascades_rules::with_pruning;
use dendro_ir::memo::{GroupId, LogicalProperties, Memo, MemoExpr, OpKind};
use dendro_ir::Type;

fn scan(memo: &mut Memo, rows: f64, width: &str) -> GroupId {
    let group = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(rows));
    memo.add_expr(
        group,
        MemoExpr::logical(OpKind::Scan, vec![]).with_payload("width", width),
    );
    group
}

#[test]
fn projection_columns_are_pushed_into_the_scan() {
    let mut memo = Memo::new();
    let scan_group = scan(&mut memo, 1000.0, "10");
    let project = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(1000.0));
    memo.add_expr(
        project,
        MemoExpr::logical(OpKind::Project, vec![scan_group]).with_payload("cols", "0,1"),
    );

    let cascades = with_pruning();
    cascades.optimize(&mut memo, project).unwrap();

    assert!(
        memo.group(scan_group).exprs.iter().any(|expr| {
            memo.expr(*expr).payload.get("columns").map(String::as_str) == Some("0,1")
        }),
        "scan must learn the projected column set"
    );
    // Full scan would be 2000; 2 of 10 columns cut IO to 200, total 1200.
    assert_eq!(memo.best_cost(scan_group), Some(1200.0));
}

#[test]
fn limit_is_pushed_into_the_scan() {
    let mut memo = Memo::new();
    let scan_group = scan(&mut memo, 1000.0, "10");
    let limit = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(
        limit,
        MemoExpr::logical(OpKind::Limit, vec![scan_group]).with_payload("limit", "10"),
    );

    let cascades = with_pruning();
    cascades.optimize(&mut memo, limit).unwrap();

    assert!(
        memo.group(scan_group).exprs.iter().any(|expr| {
            memo.expr(*expr).payload.get("limit").map(String::as_str) == Some("10")
        }),
        "scan must learn the row limit"
    );
    // 10 rows * (cpu 1 + io 1)
    assert_eq!(memo.best_cost(scan_group), Some(20.0));
}
