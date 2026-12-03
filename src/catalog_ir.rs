//! Catalog/schema evolution rules (H3).
//!
//! DDL is committed like any other catalog change; these helpers define what a
//! branch may do to a table schema without breaking existing readers.

use crate::meta::{CatalogError, ColumnDef, Nullable, SqlType, TableDef};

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
