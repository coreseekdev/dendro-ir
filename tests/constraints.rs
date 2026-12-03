//! H8: constraint validation hook on DmlSpec.

use dendro_ir::exec_plan::{
    ConstraintKind, ConstraintRef, ConstraintValidator, DmlSpec, ExecOp, ExecutionPlan, Fragment,
    FragmentId, Operator, PortRef, SinkKind, SourceKind,
};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{Chunk, ChunkSource, DmlSink, Runtime, Vm, VmError};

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

struct RowSource {
    chunks: Vec<Chunk>,
    index: usize,
}

impl ChunkSource for RowSource {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        let chunk = self.chunks.get(self.index).cloned();
        self.index += 1;
        Ok(chunk)
    }
}

struct RowRuntime {
    chunks: Vec<Chunk>,
}

impl Runtime for RowRuntime {
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(RowSource {
            chunks: self.chunks.clone(),
            index: 0,
        }))
    }

    fn filter(&mut self, _operator: &Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

fn dml_plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn vm_feeds_rows_through_the_constraint_hook() {
    let spec = DmlSpec::new(3).with_check(ConstraintRef {
        kind: ConstraintKind::Unique,
        columns: vec![0],
    });
    let mut runtime = RowRuntime {
        chunks: vec![
            Chunk::new(vec![vec![Value::Int(1), Value::Int(2)]]).unwrap(),
            // Duplicate key in a later batch: only statement-level validation
            // (not per-batch) can catch this.
            Chunk::new(vec![vec![Value::Int(2), Value::Int(3)]]).unwrap(),
        ],
    };
    let mut sink = DmlSink::new(&spec, &Unique);
    Vm::new()
        .execute(&dml_plan(), FragmentId(0), &mut runtime, &mut sink)
        .expect("vm run");
    assert_eq!(sink.rows(), 4);
    let error = sink.finish().expect_err("duplicate across batches");
    assert!(error.contains("duplicate"), "{error}");
}

#[test]
fn dml_checks_round_trip() {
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
