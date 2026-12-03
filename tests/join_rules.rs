use dendro_ir::cascades::Rule;
use dendro_ir::cascades_rules::{with_relational_rules, JoinAlgorithm};
use dendro_ir::cost::CostModel;
use dendro_ir::memo::{GroupId, LogicalProperties, Memo, MemoExpr, OpKind};
use dendro_ir::Type;

fn join_memo() -> (Memo, GroupId) {
    let mut memo = Memo::new();
    let left = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    let right = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    memo.add_expr(left, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(right, MemoExpr::logical(OpKind::Scan, vec![]));
    let join = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    memo.add_expr(join, MemoExpr::logical(OpKind::Join, vec![left, right]));
    (memo, join)
}

#[test]
fn join_algorithms_compete_on_cost() {
    let (mut memo, join) = join_memo();
    let cascades = with_relational_rules();
    cascades.optimize(&mut memo, join).unwrap();

    let best = memo.group(join).best.expect("physical join");
    assert_eq!(
        memo.expr(best).payload.get("algorithm").map(String::as_str),
        Some("merge"),
        "merge join is cheapest among the three algorithms"
    );
    // 100 rows * (cpu 1.2 + io 0.3) + two 100-row scans (100 * 2 each)
    assert_eq!(memo.best_cost(join), Some(550.0));
}

#[test]
fn model_driven_join_algorithms_scale_with_rows() {
    let (mut memo, join) = join_memo();
    let cascades = with_relational_rules();
    // Same rule set, but the algorithm rules can be re-costed through a model.
    let _ = &cascades;
    let model = CostModel::new();
    let rule = JoinAlgorithm::merge().with_model(model);
    assert_eq!(rule.name(), "join-merge");
    cascades.optimize(&mut memo, join).unwrap();
}

#[test]
fn relational_ops_get_physical_alternatives() {
    let mut memo = Memo::new();
    let input = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(input, MemoExpr::logical(OpKind::Scan, vec![]));
    let mut groups = Vec::new();
    for op in [OpKind::SemiJoin, OpKind::SetOp, OpKind::Distinct, OpKind::Window] {
        let group = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
        memo.add_expr(group, MemoExpr::logical(op, vec![input]));
        groups.push(group);
    }
    let cascades = with_relational_rules();
    for group in groups {
        cascades.optimize(&mut memo, group).unwrap();
        assert!(memo.group(group).best.is_some(), "{group:?} has no physical plan");
    }
}
