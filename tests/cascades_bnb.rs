use dendro_ir::cascades_rules::default_implementation_rules;
use dendro_ir::memo::{GroupId, LogicalProperties, Memo, MemoExpr, OpKind};
use dendro_ir::Type;

fn chain() -> (Memo, GroupId, GroupId) {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(1000.0));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(scan, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(filter, MemoExpr::logical(OpKind::Filter, vec![scan]));
    (memo, scan, filter)
}

#[test]
fn subtree_cost_includes_children() {
    let (mut memo, scan, filter) = chain();
    let cascades = default_implementation_rules();
    cascades.optimize(&mut memo, filter).unwrap();

    assert_eq!(memo.best_cost(scan), Some(2000.0));
    assert_eq!(memo.best_cost(filter), Some(2001.0));
}

#[test]
fn search_stats_count_expressions_and_root_cost() {
    let (mut memo, _, filter) = chain();
    let cascades = default_implementation_rules();
    let stats = cascades.optimize_with_bound(&mut memo, filter, None).unwrap();
    assert_eq!(stats.exprs_added, 2);
    assert_eq!(stats.groups_pruned, 0);
    assert_eq!(stats.root_cost, Some(2001.0));
    assert!(stats.groups_explored >= 2);
}

#[test]
fn bound_prunes_over_budget_group() {
    let (mut memo, _, filter) = chain();
    let cascades = default_implementation_rules();
    let stats = cascades
        .optimize_with_bound(&mut memo, filter, Some(500.0))
        .unwrap();
    assert_eq!(stats.groups_pruned, 1);
    assert_eq!(stats.root_cost, Some(2001.0));
}

#[test]
fn bounded_optimize_accepts_and_rejects() {
    let (mut memo, _, filter) = chain();
    let cascades = default_implementation_rules();
    let stats = cascades.optimize_bounded(&mut memo, filter, 5000.0).unwrap();
    assert_eq!(stats.root_cost, Some(2001.0));
    assert_eq!(stats.groups_pruned, 0);

    let (mut memo, _, filter) = chain();
    let error = cascades
        .optimize_bounded(&mut memo, filter, 100.0)
        .expect_err("2001 exceeds the 100 bound");
    assert!(error.contains("exceeds bound"), "unexpected error: {error}");
}

#[test]
fn cheaper_child_wins_even_when_parent_is_equal() {
    let mut memo = Memo::new();
    let cheap = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    let expensive = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(1000.0));
    memo.add_expr(cheap, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(expensive, MemoExpr::logical(OpKind::Scan, vec![]));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(filter, MemoExpr::logical(OpKind::Filter, vec![cheap]));
    memo.add_expr(filter, MemoExpr::logical(OpKind::Filter, vec![expensive]));

    let cascades = default_implementation_rules();
    cascades.optimize(&mut memo, filter).unwrap();
    let best = memo.group(filter).best.expect("filter best");
    assert_eq!(memo.expr(best).children, vec![cheap]);
    assert_eq!(memo.best_cost(filter), Some(21.0));
}




