//! H3 schema evolution rules: additive changes only, constraints preserved.

use dendro_ir::catalog_ir::{apply_schema_change, SchemaChange};
use dendro_ir::meta::{
    ColumnDef, IndexDef, IndexMethod, Nullable, Scope, SqlType, TableDef, TableName,
};

fn column(name: &str, ty: SqlType, nullable: Nullable) -> ColumnDef {
    ColumnDef {
        name: name.to_string(),
        ty,
        raw: None,
        nullable,
        default: None,
        generated: false,
        collation: None,
    }
}

fn table() -> TableDef {
    TableDef {
        name: TableName::simple("orders"),
        scope: Scope::Shared,
        columns: vec![
            column("id", SqlType::Int { bits: 64, signed: true }, Nullable::No),
            column("name", SqlType::Text { max: Some(32), padded: false }, Nullable::Yes),
        ],
        constraints: Default::default(),
        primary_key: vec!["id".to_string()],
        indexes: vec![],
        value_types: vec![],
        ext_fields: vec![],
        checks: vec![],
        sources: vec![],
    }
}

#[test]
fn additive_columns_are_allowed_after_a_named_column() {
    let next = apply_schema_change(
        &table(),
        &SchemaChange::AddColumn {
            def: column("note", SqlType::Text { max: None, padded: false }, Nullable::Yes),
            after: Some("id".to_string()),
        },
    )
    .expect("add column");
    let names: Vec<&str> = next.columns.iter().map(|column| column.name.as_str()).collect();
    assert_eq!(names, vec!["id", "note", "name"]);
}

#[test]
fn not_null_columns_need_a_default() {
    let error = apply_schema_change(
        &table(),
        &SchemaChange::AddColumn {
            def: column("tenant", SqlType::Int { bits: 32, signed: false }, Nullable::No),
            after: None,
        },
    )
    .expect_err("NOT NULL without default");
    assert!(error.message.contains("NOT NULL"), "{error}");
}

#[test]
fn duplicate_and_unknown_columns_are_rejected() {
    let error = apply_schema_change(
        &table(),
        &SchemaChange::AddColumn {
            def: column("name", SqlType::Text { max: None, padded: false }, Nullable::Yes),
            after: None,
        },
    )
    .expect_err("duplicate");
    assert!(error.message.contains("already exists"), "{error}");

    let error = apply_schema_change(
        &table(),
        &SchemaChange::AddColumn {
            def: column("x", SqlType::Bool, Nullable::Yes),
            after: Some("missing".to_string()),
        },
    )
    .expect_err("unknown anchor");
    assert!(error.message.contains("unknown column"), "{error}");
}

#[test]
fn primary_key_and_indexed_columns_cannot_be_dropped() {
    let error = apply_schema_change(
        &table(),
        &SchemaChange::DropColumn {
            name: "id".to_string(),
        },
    )
    .expect_err("primary key");
    assert!(error.message.contains("primary key"), "{error}");

    let mut indexed = table();
    indexed.indexes.push(IndexDef {
        name: "idx_name".to_string(),
        columns: vec!["name".to_string()],
        unique: false,
        method: IndexMethod::BTree,
    });
    let error = apply_schema_change(
        &indexed,
        &SchemaChange::DropColumn {
            name: "name".to_string(),
        },
    )
    .expect_err("indexed");
    assert!(error.message.contains("referenced"), "{error}");

    let next = apply_schema_change(
        &table(),
        &SchemaChange::DropColumn {
            name: "name".to_string(),
        },
    )
    .expect("drop plain column");
    assert_eq!(next.columns.len(), 1);
}

#[test]
fn rename_updates_primary_key_and_rejects_collisions() {
    let next = apply_schema_change(
        &table(),
        &SchemaChange::RenameColumn {
            from: "id".to_string(),
            to: "order_id".to_string(),
        },
    )
    .expect("rename");
    assert_eq!(next.primary_key, vec!["order_id".to_string()]);
    assert_eq!(next.columns[0].name, "order_id");

    let error = apply_schema_change(
        &table(),
        &SchemaChange::RenameColumn {
            from: "id".to_string(),
            to: "name".to_string(),
        },
    )
    .expect_err("collision");
    assert!(error.message.contains("already exists"), "{error}");
}

#[test]
fn type_changes_must_widen() {
    let next = apply_schema_change(
        &table(),
        &SchemaChange::ChangeType {
            column: "name".to_string(),
            ty: SqlType::Text { max: None, padded: false },
        },
    )
    .expect("widening text");
    assert_eq!(next.columns[1].ty, SqlType::Text { max: None, padded: false });

    let error = apply_schema_change(
        &table(),
        &SchemaChange::ChangeType {
            column: "id".to_string(),
            ty: SqlType::Int { bits: 32, signed: true },
        },
    )
    .expect_err("narrowing int");
    assert!(error.message.contains("narrow"), "{error}");

    let error = apply_schema_change(
        &table(),
        &SchemaChange::ChangeType {
            column: "name".to_string(),
            ty: SqlType::Text { max: Some(8), padded: false },
        },
    )
    .expect_err("narrowing text");
    assert!(error.message.contains("narrow"), "{error}");
}
