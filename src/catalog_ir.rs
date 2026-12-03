//! Catalog/schema evolution rules (H3).
//!
//! DDL is committed like any other catalog change; these helpers define what a
//! branch may do to a table schema without breaking existing readers.

use crate::exec_plan::{
    ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind,
};
use crate::meta::{
    CatalogError, ColumnDef, IndexDef, InMemoryCatalog, MetaProvider, Nullable, SqlType, TableDef,
    TableName,
};
use crate::payload::ScanSpec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaChange {
    AddColumn {
        def: ColumnDef,
        /// Insert after this column (append when absent).
        after: Option<String>,
    },
    DropColumn {
        name: String,
    },
    RenameColumn {
        from: String,
        to: String,
    },
    ChangeType {
        column: String,
        ty: SqlType,
    },
}

fn error(message: impl Into<String>) -> CatalogError {
    CatalogError::new("0A000", message)
}

fn duplicate(message: impl Into<String>) -> CatalogError {
    CatalogError::new("42P07", message)
}

fn undefined(message: impl Into<String>) -> CatalogError {
    CatalogError::new("42P01", message)
}

/// Catalog statements the DDL frontend can emit.  Applying them is a catalog
/// change (the host commits the resulting catalog entry on the branch).
#[derive(Clone, Debug, PartialEq)]
pub enum DdlStatement {
    CreateTable { def: TableDef, if_not_exists: bool },
    DropTable { name: TableName, if_exists: bool },
    CreateIndex {
        table: TableName,
        index: IndexDef,
        if_not_exists: bool,
    },
    DropIndex {
        table: TableName,
        name: String,
        if_exists: bool,
    },
    AlterTable { table: TableName, change: SchemaChange },
}

pub fn apply_ddl(
    catalog: &mut InMemoryCatalog,
    statement: &DdlStatement,
) -> Result<(), CatalogError> {
    match statement {
        DdlStatement::CreateTable { def, if_not_exists } => {
            if catalog
                .table(&def.name)
                .map_err(|error| CatalogError::new("XX000", error.message))?
                .is_some()
            {
                if *if_not_exists {
                    return Ok(());
                }
                return Err(duplicate(format!("table \"{}\" already exists", def.name.name)));
            }
            catalog.put_table(def.clone());
            Ok(())
        }
        DdlStatement::DropTable { name, if_exists } => {
            if catalog.remove_table(name).is_none() && !*if_exists {
                return Err(undefined(format!("table \"{}\" does not exist", name.name)));
            }
            Ok(())
        }
        DdlStatement::CreateIndex {
            table,
            index,
            if_not_exists,
        } => {
            let existing = catalog
                .table(table)
                .map_err(|error| CatalogError::new("XX000", error.message))?
                .ok_or_else(|| undefined(format!("table \"{}\" does not exist", table.name)))?;
            if existing.indexes.iter().any(|entry| entry.name == index.name) {
                if *if_not_exists {
                    return Ok(());
                }
                return Err(duplicate(format!("index \"{}\" already exists", index.name)));
            }
            let mut next = (*existing).clone();
            next.indexes.push(index.clone());
            catalog.put_table(next);
            Ok(())
        }
        DdlStatement::DropIndex {
            table,
            name,
            if_exists,
        } => {
            let existing = catalog
                .table(table)
                .map_err(|error| CatalogError::new("XX000", error.message))?
                .ok_or_else(|| undefined(format!("table \"{}\" does not exist", table.name)))?;
            let mut next = (*existing).clone();
            let before = next.indexes.len();
            next.indexes.retain(|index| &index.name != name);
            if next.indexes.len() == before && !*if_exists {
                return Err(undefined(format!("index \"{name}\" does not exist")));
            }
            catalog.put_table(next);
            Ok(())
        }
        DdlStatement::AlterTable { table, change } => {
            let existing = catalog
                .table(table)
                .map_err(|error| CatalogError::new("XX000", error.message))?
                .ok_or_else(|| undefined(format!("table \"{}\" does not exist", table.name)))?;
            let next = apply_schema_change(&existing, change)?;
            catalog.put_table(next);
            Ok(())
        }
    }
}

/// One DDL statement that both branches changed differently.
#[derive(Clone, Debug, PartialEq)]
pub struct DdlConflict {
    pub table: String,
    pub base: Option<DdlStatement>,
    pub ours: Option<DdlStatement>,
    pub theirs: Option<DdlStatement>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DdlMerge {
    pub statements: Vec<DdlStatement>,
    pub conflicts: Vec<DdlConflict>,
}

/// Three-way merge of DDL lists.  The key is the affected object: a table for
/// table-level statements, (table, index) for index statements, so independent
/// changes compose and divergent changes conflict.
pub type DdlKey = (String, u8, Option<String>);

/// Key of the object a DDL statement targets: a table, or (table, index).
pub fn ddl_key(statement: &DdlStatement) -> DdlKey {
    match statement {
        DdlStatement::CreateTable { def, .. } => (def.name.name.clone(), 0, None),
        DdlStatement::DropTable { name, .. } => (name.name.clone(), 0, None),
        DdlStatement::AlterTable { table, .. } => (table.name.clone(), 0, None),
        DdlStatement::CreateIndex { table, index, .. } => {
            (table.name.clone(), 1, Some(index.name.clone()))
        }
        DdlStatement::DropIndex { table, name, .. } => {
            (table.name.clone(), 1, Some(name.clone()))
        }
    }
}

pub fn merge_ddl(
    base: &[DdlStatement],
    ours: &[DdlStatement],
    theirs: &[DdlStatement],
) -> DdlMerge {
    type Key = DdlKey;
    let key = ddl_key;
    let mut keys: std::collections::BTreeSet<Key> = std::collections::BTreeSet::new();
    for statement in base.iter().chain(ours).chain(theirs) {
        keys.insert(key(statement));
    }
    let base_map: std::collections::BTreeMap<Key, DdlStatement> =
        base.iter().map(|statement| (key(statement), statement.clone())).collect();
    let ours_map: std::collections::BTreeMap<Key, DdlStatement> =
        ours.iter().map(|statement| (key(statement), statement.clone())).collect();
    let theirs_map: std::collections::BTreeMap<Key, DdlStatement> =
        theirs.iter().map(|statement| (key(statement), statement.clone())).collect();

    let mut merge = DdlMerge::default();
    for key in keys {
        let base_entry = base_map.get(&key);
        let ours_entry = ours_map.get(&key);
        let theirs_entry = theirs_map.get(&key);
        match (ours_entry, theirs_entry) {
            (None, None) => {}
            (Some(ours), None) => {
                if Some(ours) != base_entry {
                    merge.statements.push(ours.clone());
                }
            }
            (None, Some(theirs)) => {
                if Some(theirs) != base_entry {
                    merge.statements.push(theirs.clone());
                }
            }
            (Some(ours), Some(theirs)) => {
                if ours == theirs {
                    merge.statements.push(ours.clone());
                } else if Some(ours) == base_entry {
                    merge.statements.push(theirs.clone());
                } else if Some(theirs) == base_entry {
                    merge.statements.push(ours.clone());
                } else {
                    merge.conflicts.push(DdlConflict {
                        table: key.0,
                        base: base_entry.cloned(),
                        ours: Some(ours.clone()),
                        theirs: Some(theirs.clone()),
                    });
                }
            }
        }
    }
    merge
}

/// Online index build phases; a resumed build restarts from the recorded phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexPhase {
    Build,
    Backfill,
    Swap,
    Done,
}

/// Durable progress of an online index build.  Serializing it is the resume
/// record: phase + scanned rows are enough to continue from a restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IndexBuild {
    pub table: u32,
    pub index: u32,
    pub phase: IndexPhase,
    pub scanned_rows: u64,
    pub total_rows: u64,
}

impl IndexBuild {
    pub fn new(table: u32, index: u32, total_rows: u64) -> Self {
        Self {
            table,
            index,
            phase: IndexPhase::Build,
            scanned_rows: 0,
            total_rows,
        }
    }

    pub fn record_backfill(&mut self, rows: u64) {
        if self.phase == IndexPhase::Build {
            self.phase = IndexPhase::Backfill;
        }
        self.scanned_rows = (self.scanned_rows + rows).min(self.total_rows);
    }

    pub fn advance(&mut self) {
        self.phase = match self.phase {
            IndexPhase::Build => IndexPhase::Backfill,
            IndexPhase::Backfill => IndexPhase::Swap,
            IndexPhase::Swap => IndexPhase::Done,
            IndexPhase::Done => IndexPhase::Done,
        };
    }

    pub fn is_done(&self) -> bool {
        self.phase == IndexPhase::Done
    }

    pub fn progress_percent(&self) -> u64 {
        if self.total_rows == 0 {
            return if self.is_done() { 100 } else { 0 };
        }
        self.scanned_rows * 100 / self.total_rows
    }
}

/// Reference plan shape for an online index build: scan the base table and write
/// the index entries.  Build/backfill/swap staging is the host's responsibility;
/// the plan pins the table and index id so it can be resumed.
pub fn index_build_plan(table: u32, index: u32) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentRange));
    fragment.operator_mut(source).payload = ScanSpec::new(table).encode();
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Insert));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(sink).payload = vec![index];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

pub fn apply_schema_change(
    table: &TableDef,
    change: &SchemaChange,
) -> Result<TableDef, CatalogError> {
    let mut next = table.clone();
    match change {
        SchemaChange::AddColumn { def, after } => {
            if table.columns.iter().any(|column| column.name == def.name) {
                return Err(error(format!("column \"{}\" already exists", def.name)));
            }
            if def.nullable == Nullable::No && def.default.is_none() {
                return Err(error(format!(
                    "column \"{}\" is NOT NULL without a default",
                    def.name
                )));
            }
            let position = match after {
                Some(after) => {
                    let index = table
                        .columns
                        .iter()
                        .position(|column| &column.name == after)
                        .ok_or_else(|| error(format!("unknown column \"{after}\"")))?;
                    index + 1
                }
                None => next.columns.len(),
            };
            next.columns.insert(position, def.clone());
        }
        SchemaChange::DropColumn { name } => {
            if table.primary_key.iter().any(|key| key == name) {
                return Err(error(format!("cannot drop primary key column \"{name}\"")));
            }
            let index = table
                .columns
                .iter()
                .position(|column| &column.name == name)
                .ok_or_else(|| error(format!("unknown column \"{name}\"")))?;
            if constraint_uses(table, name) {
                return Err(error(format!(
                    "column \"{name}\" is referenced by a constraint or index"
                )));
            }
            next.columns.remove(index);
        }
        SchemaChange::RenameColumn { from, to } => {
            if from == to {
                return Ok(next);
            }
            if table.columns.iter().any(|column| &column.name == to) {
                return Err(error(format!("column \"{to}\" already exists")));
            }
            if constraint_uses(table, from) {
                return Err(error(format!(
                    "column \"{from}\" is referenced by a constraint or index"
                )));
            }
            let column = next
                .columns
                .iter_mut()
                .find(|column| &column.name == from)
                .ok_or_else(|| error(format!("unknown column \"{from}\"")))?;
            column.name = to.clone();
            for key in &mut next.primary_key {
                if key == from {
                    *key = to.clone();
                }
            }
        }
        SchemaChange::ChangeType { column, ty } => {
            let existing = table
                .columns
                .iter()
                .find(|candidate| &candidate.name == column)
                .ok_or_else(|| error(format!("unknown column \"{column}\"")))?;
            if !is_widening(&existing.ty, ty) {
                return Err(error(format!(
                    "cannot narrow column \"{column}\" from {:?} to {ty:?}",
                    existing.ty
                )));
            }
            let target = next
                .columns
                .iter_mut()
                .find(|candidate| &candidate.name == column)
                .expect("column exists");
            target.ty = ty.clone();
        }
    }
    Ok(next)
}

fn constraint_uses(table: &TableDef, column: &str) -> bool {
    table
        .indexes
        .iter()
        .any(|index| index.columns.iter().any(|name| name == column))
        || table
            .constraints
            .unique
            .iter()
            .any(|unique| unique.columns.iter().any(|name| name == column))
        || table
            .constraints
            .foreign_keys
            .iter()
            .any(|foreign| foreign.columns.iter().any(|name| name == column))
}

fn is_widening(old: &SqlType, new: &SqlType) -> bool {
    match (old, new) {
        (SqlType::Int { bits: a, .. }, SqlType::Int { bits: b, .. }) => b >= a,
        (SqlType::Float { bits: a }, SqlType::Float { bits: b }) => b >= a,
        (SqlType::Text { max: a, .. }, SqlType::Text { max: b, .. }) => match (a, b) {
            (None, _) => true,
            (Some(_), None) => true,
            (Some(a), Some(b)) => b >= a,
        },
        (SqlType::Decimal { p: ap, s: as_ }, SqlType::Decimal { p: bp, s: bs }) => {
            match (ap, bp, as_, bs) {
                (None, _, _, _) => true,
                (Some(_), None, _, _) => true,
                (Some(a), Some(b), Some(sa), Some(sb)) => b >= a && sb >= sa,
                (Some(a), Some(b), None, None) => b >= a,
                _ => false,
            }
        }
        (a, b) => a == b,
    }
}
