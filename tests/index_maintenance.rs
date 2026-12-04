//! H33: incremental index maintenance, unique rollback and build visibility.

use dendro_ir::index_maint::{IndexSet, RowKeys};

fn keys(row: i64, email: &str, dept: &str) -> RowKeys {
    RowKeys::new(row).key("email", email).key("dept", dept)
}

#[test]
fn inserts_updates_and_deletes_maintain_both_indexes() {
    let mut indexes = IndexSet::new();
    indexes.create("email", true).unwrap();
    indexes.create("dept", false).unwrap();
    indexes.publish("email").unwrap();
    indexes.publish("dept").unwrap();

    indexes.insert(&keys(1, "a@x", "eng")).expect("insert");
    assert_eq!(indexes.lookup("email", "a@x"), Some(vec![1]));
    assert_eq!(indexes.lookup("dept", "eng"), Some(vec![1]));

    indexes.insert(&keys(1, "a@x", "eng")).expect("idempotent reinsert");
    assert_eq!(indexes.lookup("email", "a@x"), Some(vec![1]));

    indexes
        .update(&keys(1, "a@x", "eng"), &keys(1, "b@x", "sales"))
        .expect("update");
    assert_eq!(indexes.lookup("email", "a@x"), None);
    assert_eq!(indexes.lookup("dept", "eng"), None);
    assert_eq!(indexes.lookup("email", "b@x"), Some(vec![1]));

    indexes.delete(&keys(1, "b@x", "sales")).expect("delete");
    assert_eq!(indexes.lookup("email", "b@x"), None);
}

#[test]
fn a_unique_violation_rolls_the_statement_back() {
    let mut indexes = IndexSet::new();
    indexes.create("email", true).unwrap();
    indexes.create("dept", false).unwrap();
    indexes.publish("email").unwrap();
    indexes.publish("dept").unwrap();
    indexes.insert(&keys(1, "a@x", "eng")).unwrap();

    let error = indexes
        .insert(&keys(2, "a@x", "sales"))
        .expect_err("duplicate email");
    assert!(error.contains("unique"), "{error}");
    assert_eq!(indexes.lookup("dept", "sales"), None, "no partial write");
    assert_eq!(indexes.lookup("email", "a@x"), Some(vec![1]));
}

#[test]
fn a_building_index_stays_invisible_until_published() {
    let mut indexes = IndexSet::new();
    indexes.create("email", true).unwrap();
    indexes.create("dept", false).unwrap();
    indexes.insert(&keys(1, "a@x", "eng")).unwrap();
    assert_eq!(indexes.lookup("email", "a@x"), None, "building index is not used");
    assert!(!indexes.index("email").unwrap().is_visible());

    indexes.publish("email").unwrap();
    assert_eq!(indexes.lookup("email", "a@x"), Some(vec![1]));
}
