use dendro_ir::cascades_rules::with_decorrelation;
use dendro_ir::memo::{GroupId, LogicalProperties, Memo, MemoExpr, OpKind};
use dendro_ir::Type;

#[test]
fn exists_subquery_becomes_a_semi_join() {
    let mut memo = Memo::new();
    let outer = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    memo.add_expr(outer, MemoExpr::logical(OpKind::Scan, vec![]));
    let subquery = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(subquery, MemoExpr::logical(OpKind::Scan, vec![]));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(50.0));
    memo.add_expr(
        filter,
        MemoExpr::logical(OpKind::Filter, vec![outer])
            .with_payload("exists", subquery.0.to_string())
            .with_payload("pred", "x.id = s.id"),
    );

    let cascades = with_decorrelation();
    cascades.optimize(&mut memo, filter).unwrap();

    let decorrelated = memo.group(filter).exprs.iter().any(|expr| {
        let expression = memo.expr(*expr);
        expression.op == OpKind::SemiJoin
            && expression.children == vec![outer, subquery]
            && expression.payload.get("decorrelated").map(String::as_str) == Some("exists")
    });
    assert!(decorrelated, "filter must gain a semi-join alternative");
    assert!(memo.group(filter).best.is_some(), "the semi-join is implementable");
}

#[test]
fn in_subquery_is_decorrelated_too() {
    let mut memo = Memo::new();
    let outer = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(outer, MemoExpr::logical(OpKind::Scan, vec![]));
    let subquery = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(subquery, MemoExpr::logical(OpKind::Scan, vec![]));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(
        filter,
        MemoExpr::logical(OpKind::Filter, vec![outer])
            .with_payload("in_subquery", subquery.0.to_string()),
    );

    let cascades = with_decorrelation();
    cascades.optimize(&mut memo, filter).unwrap();
    assert!(memo.group(filter).exprs.iter().any(|expr| {
        memo.expr(*expr).op == OpKind::SemiJoin
    }));
}

#[test]
fn plain_filters_are_left_alone() {
    let mut memo = Memo::new();
    let outer = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(outer, MemoExpr::logical(OpKind::Scan, vec![]));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(
        filter,
        MemoExpr::logical(OpKind::Filter, vec![outer]).with_payload("pred", "x > 0"),
    );

    let cascades = with_decorrelation();
    cascades.optimize(&mut memo, filter).unwrap();
    assert!(!memo.group(filter).exprs.iter().any(|expr| {
        memo.expr(*expr).op == OpKind::SemiJoin
    }));
}

#[test]
fn missing_subquery_group_is_an_error() {
    let mut memo = Memo::new();
    let outer = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(outer, MemoExpr::logical(OpKind::Scan, vec![]));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(
        filter,
        MemoExpr::logical(OpKind::Filter, vec![outer])
            .with_payload("exists", (GroupId(99).0).to_string()),
    );
    let error = with_decorrelation()
        .optimize(&mut memo, filter)
        .expect_err("dangling subquery group");
    assert!(error.contains("decorrelate"), "{error}");
}
