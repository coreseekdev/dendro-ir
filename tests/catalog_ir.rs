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

#[test]
fn ddl_statements_apply_to_the_catalog() {
    use dendro_ir::catalog_ir::{apply_ddl, DdlStatement};
    use dendro_ir::meta::{IndexDef, IndexMethod, InMemoryCatalog, MetaProvider, TableName};

    let mut catalog = InMemoryCatalog::new(false);
    let name = TableName::simple("orders");
    apply_ddl(
        &mut catalog,
        &DdlStatement::CreateTable {
            def: table(),
            if_not_exists: false,
        },
    )
    .expect("create table");
    assert!(catalog.table(&name).unwrap().is_some());

    let error = apply_ddl(
        &mut catalog,
        &DdlStatement::CreateTable {
            def: table(),
            if_not_exists: false,
        },
    )
    .expect_err("duplicate table");
    assert_eq!(error.state, "42P07");
    apply_ddl(
        &mut catalog,
        &DdlStatement::CreateTable {
            def: table(),
            if_not_exists: true,
        },
    )
    .expect("IF NOT EXISTS");

    let index = IndexDef {
        name: "idx_name".to_string(),
        columns: vec!["name".to_string()],
        unique: false,
        method: IndexMethod::BTree,
    };
    apply_ddl(
        &mut catalog,
        &DdlStatement::CreateIndex {
            table: name.clone(),
            index: index.clone(),
            if_not_exists: false,
        },
    )
    .expect("create index");
    assert_eq!(catalog.table(&name).unwrap().unwrap().indexes.len(), 1);
    let error = apply_ddl(
        &mut catalog,
        &DdlStatement::CreateIndex {
            table: name.clone(),
            index,
            if_not_exists: false,
        },
    )
    .expect_err("duplicate index");
    assert_eq!(error.state, "42P07");

    apply_ddl(
        &mut catalog,
        &DdlStatement::AlterTable {
            table: name.clone(),
            change: SchemaChange::AddColumn {
                def: column("note", SqlType::Text { max: None, padded: false }, Nullable::Yes),
                after: None,
            },
        },
    )
    .expect("alter table");
    assert_eq!(catalog.table(&name).unwrap().unwrap().columns.len(), 3);

    apply_ddl(
        &mut catalog,
        &DdlStatement::DropIndex {
            table: name.clone(),
            name: "idx_name".to_string(),
            if_exists: false,
        },
    )
    .expect("drop index");
    apply_ddl(
        &mut catalog,
        &DdlStatement::DropTable {
            name: name.clone(),
            if_exists: false,
        },
    )
    .expect("drop table");
    assert!(catalog.table(&name).unwrap().is_none());

    let error = apply_ddl(
        &mut catalog,
        &DdlStatement::DropTable {
            name,
            if_exists: false,
        },
    )
    .expect_err("unknown table");
    assert_eq!(error.state, "42P01");
}

#[test]
fn index_build_plan_pins_table_and_index() {
    use dendro_ir::catalog_ir::index_build_plan;
    use dendro_ir::exec_plan::{ExecOp, SinkKind, SourceKind};
    use dendro_ir::payload::ScanSpec;

    let plan = index_build_plan(7, 3);
    plan.validate().expect("valid build plan");
    let fragment = plan.fragment(dendro_ir::exec_plan::FragmentId(0));
    let source = fragment
        .operators
        .iter()
        .find(|operator| matches!(operator.op, ExecOp::Source(SourceKind::CurrentRange)))
        .expect("base scan");
    assert_eq!(ScanSpec::decode(&source.payload).unwrap().table, 7);
    let sink = fragment
        .operators
        .iter()
        .find(|operator| matches!(operator.op, ExecOp::Sink(SinkKind::Insert)))
        .expect("index sink");
    assert_eq!(sink.payload, vec![3]);
}

