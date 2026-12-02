use dendro_ir::cascades_rules::{
    default_implementation_rules, with_enforcement, with_exploration, with_index_scans,
    with_normalization, with_pushdown,
};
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

#[test]
fn normalize_project_over_project_composes_columns() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![
        Type::I64,
        Type::I64,
        Type::I64,
    ]));
    memo.add_expr(scan, MemoExpr::logical(OpKind::Scan, vec![]));
    let inner = memo.add_group(LogicalProperties::new(vec![Type::I64, Type::I64]));
    memo.add_expr(
        inner,
        MemoExpr::logical(OpKind::Project, vec![scan]).with_payload("cols", "1,2"),
    );
    let outer = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(
        outer,
        MemoExpr::logical(OpKind::Project, vec![inner]).with_payload("cols", "1"),
    );

    let cascades = with_normalization();
    cascades.optimize(&mut memo, outer).unwrap();
    let found = (0..memo.group_count()).any(|group| {
        memo.group(dendro_ir::memo::GroupId(group as u32))
            .exprs
            .iter()
            .any(|expr| {
                let expression = memo.expr(*expr);
                expression.op == OpKind::Project
                    && expression.children == vec![scan]
                    && expression.payload.get("cols").map(String::as_str) == Some("2")
            })
    });
    assert!(found);
}

#[test]
fn normalize_filter_over_filter_conjoins_predicates() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(scan, MemoExpr::logical(OpKind::Scan, vec![]));
    let inner = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(
        inner,
        MemoExpr::logical(OpKind::Filter, vec![scan]).with_payload("pred", "a"),
    );
    let outer = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(
        outer,
        MemoExpr::logical(OpKind::Filter, vec![inner]).with_payload("pred", "b"),
    );

    let cascades = with_normalization();
    cascades.optimize(&mut memo, outer).unwrap();
    let found = (0..memo.group_count()).any(|group| {
        memo.group(dendro_ir::memo::GroupId(group as u32))
            .exprs
            .iter()
            .any(|expr| {
                let expression = memo.expr(*expr);
                expression.op == OpKind::Filter
                    && expression.children == vec![scan]
                    && expression.payload.get("pred").map(String::as_str) == Some("(b) AND (a)")
            })
    });
    assert!(found);
}

#[test]
fn filter_into_scan_creates_predicate_scan() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(scan, MemoExpr::logical(OpKind::Scan, vec![]));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(
        filter,
        MemoExpr::logical(OpKind::Filter, vec![scan]).with_payload("pred", "x > 0"),
    );

    let cascades = with_pushdown();
    cascades.optimize(&mut memo, filter).unwrap();
    let found = (0..memo.group_count()).any(|group| {
        memo.group(dendro_ir::memo::GroupId(group as u32))
            .exprs
            .iter()
            .any(|expr| {
                let expression = memo.expr(*expr);
                expression.op == OpKind::Scan
                    && expression.payload.get("pred").map(String::as_str) == Some("x > 0")
            })
    });
    assert!(found);
}

#[test]
fn join_commute_swaps_children_and_pairs() {
    let mut memo = Memo::new();
    let left = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    let right = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(left, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(right, MemoExpr::logical(OpKind::Scan, vec![]));
    let join = memo.add_group(LogicalProperties::new(vec![Type::I64, Type::I64]));
    memo.add_expr(
        join,
        MemoExpr::logical(OpKind::Join, vec![left, right]).with_payload("pairs", "0,1"),
    );

    let cascades = with_exploration();
    cascades.optimize(&mut memo, join).unwrap();
    let found = (0..memo.group_count()).any(|group| {
        memo.group(dendro_ir::memo::GroupId(group as u32))
            .exprs
            .iter()
            .any(|expr| {
                let expression = memo.expr(*expr);
                expression.op == OpKind::Join
                    && expression.children == vec![right, left]
                    && expression.payload.get("pairs").map(String::as_str) == Some("1,0")
            })
    });
    assert!(found);
}

#[test]
fn index_scan_wins_over_full_scan() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(1000.0));
    memo.add_expr(
        scan,
        MemoExpr::logical(OpKind::Scan, vec![])
            .with_payload("index", "idx_a")
            .with_payload("selectivity", "0.05"),
    );
    let cascades = with_index_scans();
    cascades.optimize(&mut memo, scan).unwrap();
    assert_eq!(memo.best_cost(scan), Some(60.0));
    let best = memo.group(scan).best.expect("physical scan");
    assert_eq!(
        memo.expr(best).payload.get("access").map(String::as_str),
        Some("index")
    );
}

#[test]
fn exchange_enforcer_charges_network_cost() {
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
    let cascades = with_enforcement();
    cascades.optimize(&mut memo, root).unwrap();

    let exchange = (0..memo.group_count()).find_map(|group| {
        memo.group(dendro_ir::memo::GroupId(group as u32))
            .exprs
            .iter()
            .find(|expr| memo.expr(**expr).op == OpKind::Exchange)
            .copied()
    });
    let exchange = exchange.expect("exchange enforcer");
    let cost = memo.expr(exchange).cost.expect("exchange cost");
    assert!(cost.network > 0.0, "exchange must charge network: {cost:?}");
    assert_eq!(cost.network, 100.0);
}
