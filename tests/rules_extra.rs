use dendro_ir::cascades_rules::with_reorder_rules;
use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::memo::{LogicalProperties, Memo, MemoExpr, OpKind, PhysicalProperties, SortKey};
use dendro_ir::plan_passes::eliminate_redundant_sorts;
use dendro_ir::Type;

#[test]
fn redundant_sort_is_removed() {
    let key = SortKey {
        column: 0,
        descending: false,
        nulls_first: false,
    };
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    fragment.operator_mut(source).properties = Some(PhysicalProperties::ordered(vec![key]));
    let sort = fragment.add_operator(ExecOp::Sort);
    fragment.operator_mut(sort).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(sort).properties = Some(PhysicalProperties::ordered(vec![key]));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(sort, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);

    let removed = eliminate_redundant_sorts(&mut plan).expect("pass");
    assert_eq!(removed, 1);
    assert_eq!(plan.fragment(FragmentId(0)).operators.len(), 2);
    assert!(plan.validate().is_ok());
}

#[test]
fn sort_with_a_different_ordering_is_kept() {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    fragment.operator_mut(source).properties = Some(PhysicalProperties::ordered(vec![SortKey {
        column: 0,
        descending: false,
        nulls_first: false,
    }]));
    let sort = fragment.add_operator(ExecOp::Sort);
    fragment.operator_mut(sort).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(sort).properties = Some(PhysicalProperties::ordered(vec![SortKey {
        column: 1,
        descending: true,
        nulls_first: false,
    }]));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(sort, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);

    assert_eq!(eliminate_redundant_sorts(&mut plan).unwrap(), 0);
}

#[test]
fn limit_moves_below_project() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    memo.add_expr(scan, MemoExpr::logical(OpKind::Scan, vec![]));
    let project = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    memo.add_expr(project, MemoExpr::logical(OpKind::Project, vec![scan]).with_payload("cols", "0"));
    let limit = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(limit, MemoExpr::logical(OpKind::Limit, vec![project]).with_payload("limit", "10"));

    let cascades = with_reorder_rules();
    cascades.optimize(&mut memo, limit).unwrap();

    let lifted = memo.group(limit).exprs.iter().any(|expr| {
        let expression = memo.expr(*expr);
        expression.op == OpKind::Project && expression.children.len() == 1
    });
    assert!(lifted, "limit group must gain Project(Limit(scan))");
}

#[test]
fn join_associate_adds_the_rotated_shape() {
    let mut memo = Memo::new();
    let a = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    let b = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    let c = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(a, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(b, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(c, MemoExpr::logical(OpKind::Scan, vec![]));
    let ab = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(ab, MemoExpr::logical(OpKind::Join, vec![a, b]));
    let root = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(10.0));
    memo.add_expr(root, MemoExpr::logical(OpKind::Join, vec![ab, c]));

    let cascades = with_reorder_rules();
    cascades.optimize(&mut memo, root).unwrap();

    let rotated = memo.group(root).exprs.iter().any(|expr| {
        let expression = memo.expr(*expr);
        if expression.op != OpKind::Join || expression.children.len() != 2 {
            return false;
        }
        let first = expression.children[0];
        let second = expression.children[1];
        if first != a {
            return false;
        }
        memo.group(second).exprs.iter().any(|inner| {
            let inner = memo.expr(*inner);
            inner.op == OpKind::Join && inner.children == vec![b, c]
        })
    });
    assert!(rotated, "expected Join(a, Join(b, c))");
}

#[test]
fn join_associate_keeps_an_existing_shape_once() {
    let mut memo = Memo::new();
    let a = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    let b = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    let c = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(a, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(b, MemoExpr::logical(OpKind::Scan, vec![]));
    memo.add_expr(c, MemoExpr::logical(OpKind::Scan, vec![]));
    let ab = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(ab, MemoExpr::logical(OpKind::Join, vec![a, b]));
    let root = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(root, MemoExpr::logical(OpKind::Join, vec![ab, c]));
    let logical = |memo: &Memo| {
        memo.group(root)
            .exprs
            .iter()
            .filter(|expr| !memo.expr(**expr).physical)
            .count()
    };
    let before = logical(&memo);
    with_reorder_rules().optimize(&mut memo, root).unwrap();
    // Exactly one rotated logical alternative is added, once.
    assert_eq!(logical(&memo), before + 1);
}
#[test]
fn aggregate_pushdown_moves_a_key_only_filter_below() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    memo.add_expr(scan, MemoExpr::logical(OpKind::Scan, vec![]));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(50.0));
    memo.add_expr(
        filter,
        MemoExpr::logical(OpKind::Filter, vec![scan]).with_payload("keys_only", "1"),
    );
    let aggregate = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(50.0));
    memo.add_expr(aggregate, MemoExpr::logical(OpKind::Aggregate, vec![filter]));

    let cascades = with_reorder_rules();
    cascades.optimize(&mut memo, aggregate).unwrap();

    let pushed = memo.group(aggregate).exprs.iter().any(|expr| {
        memo.expr(*expr).payload.get("pushed").map(String::as_str) == Some("1")
    });
    assert!(pushed, "aggregate must gain a pushed alternative");
}

