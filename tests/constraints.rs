//! H8: constraint validation hook on DmlSpec.

use dendro_ir::exec_plan::{
    ConstraintKind, ConstraintRef, ConstraintValidator, DmlSpec,
};
use dendro_ir::scalar::Value;

struct Unique;

impl ConstraintValidator for Unique {
    fn validate(
        &self,
        _table: u32,
        check: &ConstraintRef,
        rows: &[Vec<Value>],
    ) -> Result<(), String> {
        if check.kind != ConstraintKind::Unique {
            return Ok(());
        }
        let column = check.columns.first().copied().unwrap_or(0) as usize;
        let mut seen = std::collections::BTreeSet::new();
        for row in rows {
            let key = format!("{:?}", row.get(column));
            if !seen.insert(key.clone()) {
                return Err(format!("duplicate key {key}"));
            }
        }
        Ok(())
    }
}

#[test]
fn unique_constraint_rejects_duplicate_rows() {
    let spec = DmlSpec::new(3).with_check(ConstraintRef {
        kind: ConstraintKind::Unique,
        columns: vec![0],
    });
    let rows = vec![vec![Value::Int(1)], vec![Value::Int(1)]];
    let error = spec.validate_rows(&rows, &Unique).expect_err("duplicate");
    assert!(error.contains("duplicate"), "{error}");

    let rows = vec![vec![Value::Int(1)], vec![Value::Int(2)]];
    spec.validate_rows(&rows, &Unique).expect("unique rows");
}

#[test]
fn dml_spec_checks_round_trip() {
    let spec = DmlSpec::new(7)
        .with_check(ConstraintRef {
            kind: ConstraintKind::Unique,
            columns: vec![0, 1],
        })
        .with_check(ConstraintRef {
            kind: ConstraintKind::ForeignKey { parent: 9 },
            columns: vec![2],
        });
    let decoded = DmlSpec::decode(&spec.encode()).expect("decode");
    assert_eq!(decoded, spec);
}

#[test]
fn legacy_dml_payload_without_checks_decodes() {
    // token + returning count + columns, no checks section.
    let payload = vec![4, 1, 2];
    let decoded = DmlSpec::decode(&payload).expect("legacy");
    assert_eq!(decoded.token, 4);
    assert_eq!(decoded.returning, vec![2]);
    assert!(decoded.checks.is_empty());
}
