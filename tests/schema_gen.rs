use dendro_ir::schema_gen::OPS;
use dendro_ir::{AttrKind, Constraint, Portability, Trait};

#[test]
fn generated_schema_is_visible_from_dendro_ir() {
    let names: Vec<&str> = OPS.iter().map(|op| op.name).collect();
    assert_eq!(
        names,
        [
            "dendro.aggregate",
            "dendro.field",
            "dendro.filter",
            "dendro.recursive_cte",
        ]
    );
}

#[test]
fn generated_schema_flattens_variadic_and_keeps_attrs() {
    let aggregate = OPS
        .iter()
        .find(|op| op.name == "dendro.aggregate")
        .expect("aggregate op");

    assert_eq!(aggregate.operands[1].name, "exprs");
    assert_eq!(aggregate.operands[1].constraint, Constraint::Scalar);
    assert!(aggregate.operands[1].variadic);
    assert!(!aggregate.operands[1].optional);

    assert_eq!(aggregate.attrs[1].name, "aggs");
    match aggregate.attrs[1].kind {
        AttrKind::List(inner) => assert!(matches!(*inner, AttrKind::Atom("agg_spec"))),
        other => panic!("expected List(agg_spec), got {other:?}"),
    }
    assert_eq!(aggregate.portability, Portability::Portable);
}

#[test]
fn generated_schema_carries_region_and_traits() {
    let cte = OPS
        .iter()
        .find(|op| op.name == "dendro.recursive_cte")
        .expect("recursive_cte op");

    assert_eq!(cte.regions.len(), 1);
    assert_eq!(cte.regions[0].name, "step");
    assert_eq!(cte.regions[0].kind, "AnyRegion");
    assert!(cte.traits.contains(&Trait::Region));
    assert!(cte.traits.contains(&Trait::Pure));
}
