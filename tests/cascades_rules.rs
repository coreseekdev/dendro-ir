use dendro_ir::cascades_rules::{default_implementation_rules, with_enforcement};
use dendro_ir::memo::{
    Cost, Distribution, LogicalProperties, Memo, MemoExpr, OpKind, PhysicalProperties, SortKey,
};
use dendro_ir::Type;

#[test]
fn default_rules_implement_scan_and_filter() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(scan, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(filter, MemoExpr::logical(OpKind::Filter, vec![scan]));

    let cascades = default_implementation_rules();
    assert_eq!(cascades.rule_count(), 8);
    cascades.optimize(&mut memo, filter).unwrap();
    assert!(memo.group(filter).best.is_some());
    assert!(memo.group(scan).best.is_some());
    assert_eq!(memo.group(filter).exprs.len(), 2);
    assert_eq!(memo.group(scan).exprs.len(), 2);
}

#[test]
fn scan_physical_cost_uses_cardinality() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(50.0));
    memo.add_expr(scan, MemoExpr::logical(OpKind::Scan, vec![]));
    let cascades = default_implementation_rules();
    cascades.optimize(&mut memo, scan).unwrap();
    let best = memo.group(scan).best.expect("physical scan");
    let cost = memo.expr(best).cost.expect("cost");
    assert_eq!(cost.rows, 50.0);
    assert!(cost.total() > 0.0);
}

#[test]
fn enforce_properties_inserts_sort_and_exchange_groups() {
    let mut memo = Memo::new();
    let root = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    memo.add_expr(root, MemoExpr::logical(OpKind::Scan, vec![]));
    let required = PhysicalProperties {
        ordering: vec![SortKey {
            column: 0,
            descending: false,
            nulls_first: false,
        }],
        distribution: Distribution::Hash(vec![0]),
        ..PhysicalProperties::default()
    };
    memo.add_expr(
        root,
        MemoExpr::physical(
            OpKind::Scan,
            vec![],
            PhysicalProperties::any(),
            Cost::new(100.0, 1.0, 0.0, 0.0),
        )
        .with_required(required),
    );

    let cascades = with_enforcement();
    cascades.optimize(&mut memo, root).unwrap();
    assert!(memo.group_count() >= 2);
    let has_sort = (0..memo.group_count()).any(|group| {
        memo.group(dendro_ir::memo::GroupId(group as u32))
            .exprs
            .iter()
            .any(|expr| memo.expr(*expr).op == OpKind::Sort)
    });
    assert!(has_sort);
}
