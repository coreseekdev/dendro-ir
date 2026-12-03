use dendro_ir::schema_std_gen::OPS;
use dendro_ir::{AttrKind, Constraint, Portability, Trait};

fn op(name: &str) -> &'static dendro_ir::OpInfo {
    OPS.iter().find(|op| op.name == name).expect(name)
}

#[test]
fn std_dialect_has_the_relational_core() {
    let names: Vec<&str> = OPS.iter().map(|op| op.name).collect();
    for expected in [
        "std.table",
        "std.values",
        "std.scan",
        "std.field",
        "std.filter",
        "std.project",
        "std.join",
        "std.aggregate",
        "std.window",
        "std.distinct",
        "std.sort",
        "std.limit",
        "std.setop",
        "std.cte",
        "std.subquery",
        "std.recursive_cte",
    ] {
        assert!(names.contains(&expected), "missing {expected}");
    }
    assert!(names.len() >= 30);
}

#[test]
fn field_binds_its_relation_and_yields_a_scalar() {
    let field = op("std.field");
    assert_eq!(field.operands[0].name, "input");
    // Transitional: legacy modules still pass !plan relations.
    assert_eq!(
        field.operands[0].constraint,
        Constraint::AnyOf(&[Constraint::Plan, Constraint::Rel])
    );
    assert_eq!(field.results[0].constraint, Constraint::Scalar);
    assert_eq!(field.attrs[0].name, "col");
    assert_eq!(field.attrs[1].name, "name");
    assert_eq!(field.portability, Portability::Standard);
    // D2: the field is addressed by a stable column id, not an ordinal.
    assert_eq!(field.attrs[0].kind, AttrKind::Atom("col_id"));
}

#[test]
fn scan_takes_a_table_symbol() {
    let scan = op("std.scan");
    assert_eq!(scan.operands[0].constraint, Constraint::Table);
    assert_eq!(scan.attrs[0].name, "as_of");
    assert_eq!(
        scan.results[0].constraint,
        Constraint::AnyOf(&[Constraint::Plan, Constraint::Rel])
    );
}

#[test]
fn aggregate_uses_structured_attributes() {
    let aggregate = op("std.aggregate");
    assert_eq!(aggregate.operands[1].name, "exprs");
    assert_eq!(aggregate.operands[1].constraint, Constraint::Scalar);
    assert!(aggregate.operands[1].variadic);
    match aggregate.attrs[1].kind {
        AttrKind::List(inner) => assert!(matches!(*inner, AttrKind::Atom("agg_spec"))),
        other => panic!("expected List(agg_spec), got {other:?}"),
    }
}

#[test]
fn recursive_cte_and_subquery_have_regions() {
    for name in ["std.cte", "std.subquery", "std.recursive_cte"] {
        let op = op(name);
        assert!(!op.regions.is_empty(), "{name} has no region");
        assert!(op.traits.contains(&Trait::Region), "{name} lacks Region");
    }
}

#[test]
fn dml_and_terminators_keep_their_contracts() {
    let insert = op("std.insert");
    assert_eq!(insert.results[0].constraint, Constraint::Token);
    assert!(insert.traits.contains(&Trait::Effectful));

    let ret = op("std.return");
    assert!(ret.traits.contains(&Trait::Terminator));
    assert_eq!(ret.operands[0].constraint, Constraint::Any);
}
