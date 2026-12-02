use dendro_ir::cascades::{Cascades, Rule, RuleKind};
use dendro_ir::memo::{
    Cost, Distribution, Engine, GroupId, Layout, LogicalProperties, Memo, MemoExpr, OpKind,
    PhysicalProperties, SortKey,
};
use dendro_ir::Type;

#[test]
fn groups_hold_logical_properties_and_child_links() {
    let mut memo = Memo::new();
    let scan = memo.add_group(LogicalProperties::new(vec![Type::I64]).with_cardinality(100.0));
    let filter = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    let expr = memo.add_expr(filter, MemoExpr::logical(OpKind::Filter, vec![scan]));
    assert_eq!(memo.group_count(), 2);
    assert_eq!(memo.expr_count(), 1);
    assert_eq!(memo.expr(expr).children, vec![scan]);
    assert_eq!(memo.group(scan).logical.cardinality, Some(100.0));
    memo.validate().unwrap();
}

#[test]
fn identical_expressions_are_deduplicated_in_a_group() {
    let mut memo = Memo::new();
    let group = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    let expr = MemoExpr::logical(OpKind::Scan, vec![]).with_payload("table", "t");
    let first = memo.add_expr(group, expr.clone());
    let second = memo.add_expr(group, expr);
    assert_eq!(first, second);
    assert_eq!(memo.group(group).exprs.len(), 1);
}

#[test]
fn cheapest_physical_alternative_wins() {
    let mut memo = Memo::new();
    let group = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(
        group,
        MemoExpr::physical(
            OpKind::Scan,
            vec![],
            PhysicalProperties::any(),
            Cost::new(100.0, 10.0, 1.0, 0.0),
        ),
    );
    let cheap = memo.add_expr(
        group,
        MemoExpr::physical(
            OpKind::RemoteScan,
            vec![],
            PhysicalProperties::any(),
            Cost::new(100.0, 2.0, 1.0, 0.0),
        ),
    );
    let chosen = memo.choose_best(group).expect("physical alternative");
    assert_eq!(chosen, cheap);
    assert_eq!(memo.group(group).best, Some(cheap));
}

#[test]
fn physical_properties_use_prefix_ordering_and_distribution() {
    let provided = PhysicalProperties {
        ordering: vec![
            SortKey {
                column: 0,
                descending: false,
                nulls_first: false,
            },
            SortKey {
                column: 1,
                descending: true,
                nulls_first: true,
            },
        ],
        distribution: Distribution::Hash(vec![0]),
        engine: Engine::Columnar,
        layout: Layout::Columnar,
    };
    let required = PhysicalProperties {
        ordering: vec![SortKey {
            column: 0,
            descending: false,
            nulls_first: false,
        }],
        distribution: Distribution::Hash(vec![0]),
        engine: Engine::Columnar,
        layout: Layout::Any,
    };
    assert!(provided.satisfies(&required));
    let wrong_distribution = PhysicalProperties {
        distribution: Distribution::Hash(vec![1]),
        ..required.clone()
    };
    assert!(!provided.satisfies(&wrong_distribution));
}

struct AddPhysicalScan;

impl Rule for AddPhysicalScan {
    fn name(&self) -> &str {
        "add-physical-scan"
    }

    fn kind(&self) -> RuleKind {
        RuleKind::Implement
    }

    fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
        if memo.group(group).exprs.is_empty() {
            return Err("group has no logical expression".to_string());
        }
        if memo.group(group).best.is_none() {
            memo.add_expr(
                group,
                MemoExpr::physical(
                    OpKind::Scan,
                    vec![],
                    PhysicalProperties::any(),
                    Cost::new(10.0, 1.0, 0.0, 0.0),
                ),
            );
        }
        Ok(Vec::new())
    }
}

#[test]
fn cascades_driver_applies_rules_and_selects_best() {
    let mut memo = Memo::new();
    let root = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    memo.add_expr(root, MemoExpr::logical(OpKind::Scan, vec![]));
    let mut cascades = Cascades::new();
    cascades.add_rule(AddPhysicalScan);
    assert_eq!(cascades.rule_count(), 1);
    cascades.optimize(&mut memo, root).unwrap();
    assert!(memo.group(root).best.is_some());
    memo.validate().unwrap();
}

#[test]
fn cascades_rejects_rules_returning_missing_groups() {
    struct BadRule;
    impl Rule for BadRule {
        fn name(&self) -> &str {
            "bad-rule"
        }
        fn kind(&self) -> RuleKind {
            RuleKind::Explore
        }
        fn apply(&self, _memo: &mut Memo, _group: GroupId) -> Result<Vec<GroupId>, String> {
            Ok(vec![GroupId(99)])
        }
    }
    let mut memo = Memo::new();
    let root = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    let mut cascades = Cascades::new();
    cascades.add_rule(BadRule);
    assert!(cascades.optimize(&mut memo, root).is_err());
}

#[test]
fn bounded_optimization_rejects_over_budget() {
    let build = || {
        let mut memo = Memo::new();
        let root = memo.add_group(LogicalProperties::new(vec![Type::I64]));
        memo.add_expr(root, MemoExpr::logical(OpKind::Scan, vec![]));
        let mut cascades = Cascades::new();
        cascades.add_rule(AddPhysicalScan);
        (memo, cascades, root)
    };

    let (mut memo, cascades, root) = build();
    cascades.optimize_bounded(&mut memo, root, 10.0).unwrap();

    let (mut memo, cascades, root) = build();
    assert!(cascades.optimize_bounded(&mut memo, root, 0.5).is_err());
}
#[test]
fn branch_and_bound_prunes_against_the_incumbent() {
    struct DiamondRule;

    impl Rule for DiamondRule {
        fn name(&self) -> &str {
            "diamond"
        }
        fn kind(&self) -> RuleKind {
            RuleKind::Explore
        }
        fn apply(&self, memo: &mut Memo, group: GroupId) -> Result<Vec<GroupId>, String> {
            let mut discovered = Vec::new();
            memo.add_expr(
                group,
                MemoExpr::physical(
                    OpKind::Scan,
                    vec![],
                    PhysicalProperties::any(),
                    Cost::new(100.0, 2.0, 1.0, 0.0),
                ),
            );
            if group == GroupId(0) {
                let child = memo.add_group(LogicalProperties::new(vec![Type::I64]));
                memo.add_expr(
                    child,
                    MemoExpr::physical(
                        OpKind::RemoteScan,
                        vec![],
                        PhysicalProperties::any(),
                        Cost::new(100.0, 500.0, 1.0, 0.0),
                    ),
                );
                memo.add_expr(group, MemoExpr::logical(OpKind::Filter, vec![child]));
                discovered.push(child);
            }
            Ok(discovered)
        }
    }

    let mut memo = Memo::new();
    let root = memo.add_group(LogicalProperties::new(vec![Type::I64]));
    let mut cascades = Cascades::new();
    cascades.add_rule(DiamondRule);
    let stats = cascades.optimize_with_bound(&mut memo, root, None).unwrap();
    assert_eq!(stats.root_cost, Some(3.0));
    assert_eq!(stats.groups_pruned, 1);
}

