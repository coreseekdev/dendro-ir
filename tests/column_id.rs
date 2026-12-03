use dendro_ir::model::{ColId, ColumnRegistry, ColumnType, RelType};
use dendro_ir::Type;

#[test]
fn registry_allocates_unique_increasing_ids() {
    let mut registry = ColumnRegistry::new();
    assert_eq!(registry.fresh(), ColId(0));
    assert_eq!(registry.fresh(), ColId(1));
    assert_eq!(registry.allocated(), 2);
}

#[test]
fn bind_assigns_ids_to_unbound_columns_only() {
    let mut registry = ColumnRegistry::new();
    let prebound = ColumnType::required("id", Type::I64).with_id(ColId(99));
    let rel = RelType::new([prebound.clone(), ColumnType::required("name", Type::Text)]);
    assert!(!rel.bound());

    let bound = rel.bind_ids(&mut registry);
    assert!(bound.bound());
    assert_eq!(bound.columns[0].id, Some(ColId(99)), "pre-bound id is preserved");
    assert_eq!(bound.columns[1].id, Some(ColId(0)), "fresh id from the registry");
}

#[test]
fn columns_are_addressable_by_id() {
    let mut registry = ColumnRegistry::new();
    let rel = RelType::new([
        ColumnType::required("a", Type::I64),
        ColumnType::required("b", Type::Text),
    ])
    .bind_ids(&mut registry);
    let id = rel.columns[1].id.expect("bound");
    assert_eq!(rel.column_by_id(id).map(|c| c.name.as_str()), Some("b"));
    assert!(rel.column_by_id(ColId(99)).is_none());
}

#[test]
fn unbound_columns_keep_name_based_equality() {
    let left = RelType::new([ColumnType::required("id", Type::I64)]);
    let right = RelType::new([ColumnType::required("id", Type::I64)]);
    assert_eq!(left, right, "legacy modules must still compare equal");
}
