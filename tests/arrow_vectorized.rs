//! The Arrow path must evaluate simple predicates columnarly, not by converting
//! rows to `Value`s.  The runtime's `filter` hook is made to fail, so a passing
//! test proves the columnar path handled the operator.

use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{
    ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind,
};
use dendro_ir::scalar::{CompareOp, ScalarProgram, ScalarStep, Value};
use dendro_ir::vm::{ArrowChunkSource, ArrowRuntime, ArrowSink, ArrowVm, FlowControl, VmError};

struct FixedSource {
    chunks: Vec<ArrowChunk>,
    next: usize,
}

impl ArrowChunkSource for FixedSource {
    fn next(&mut self) -> Result<Option<ArrowChunk>, VmError> {
        let chunk = self.chunks.get(self.next).cloned();
        self.next += 1;
        Ok(chunk)
    }
}

struct ColumnarOnly(Vec<ArrowChunk>);

impl ArrowRuntime for ColumnarOnly {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ArrowChunkSource>, VmError> {
        Ok(Box::new(FixedSource {
            chunks: self.0.clone(),
            next: 0,
        }))
    }

    fn filter(
        &mut self,
        _operator: &dendro_ir::exec_plan::Operator,
        _chunk: ArrowChunk,
    ) -> Result<ArrowChunk, VmError> {
        Err("runtime filter must not be called: columnar path expected".to_string())
    }

    fn project(
        &mut self,
        _operator: &dendro_ir::exec_plan::Operator,
        chunk: ArrowChunk,
    ) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Collect(Vec<ArrowChunk>);

impl ArrowSink for Collect {
    fn push(&mut self, chunk: ArrowChunk) -> Result<FlowControl, VmError> {
        self.0.push(chunk);
        Ok(FlowControl::Continue)
    }
}

fn plan(predicate: ScalarProgram) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let filter = fragment.add_operator(ExecOp::Filter);
    fragment.operator_mut(filter).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(filter).scalars = vec![0];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(filter, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan.add_scalar_program(predicate);
    plan
}

fn chunk() -> ArrowChunk {
    use dendro_ir::vm::Chunk;
    ArrowChunk::from_value_chunk(
        &Chunk::new(vec![
            vec![Value::Int(1), Value::Int(5), Value::Null, Value::Int(9)],
            vec![
                Value::Text("a".to_string()),
                Value::Text("bb".to_string()),
                Value::Text("c".to_string()),
                Value::Text("d".to_string()),
            ],
        ])
        .unwrap(),
    )
    .unwrap()
}

fn run(predicate: ScalarProgram) -> Vec<Vec<Value>> {
    let mut runtime = ColumnarOnly(vec![chunk()]);
    let mut sink = Collect::default();
    ArrowVm::new()
        .execute(&plan(predicate), FragmentId(0), &mut runtime, &mut sink)
        .expect("columnar filter");
    sink.0
        .iter()
        .flat_map(|chunk| {
            let values = chunk.to_value_chunk().unwrap();
            (0..values.len())
                .map(move |index| values.row(index).unwrap())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn int_comparison_runs_columnarly() {
    let predicate = ScalarProgram::new(vec![
        ScalarStep::Column(0),
        ScalarStep::Const(Value::Int(5)),
        ScalarStep::Compare(CompareOp::Gt),
        ScalarStep::Return,
    ]);
    let rows = run(predicate);
    assert_eq!(rows.len(), 1, "only 9 > 5 (NULL drops out)");
    assert_eq!(rows[0][0], Value::Int(9));
}

#[test]
fn string_comparison_runs_columnarly() {
    let predicate = ScalarProgram::new(vec![
        ScalarStep::Column(1),
        ScalarStep::Const(Value::Text("bb".to_string())),
        ScalarStep::Compare(CompareOp::Eq),
        ScalarStep::Return,
    ]);
    let rows = run(predicate);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][1], Value::Text("bb".to_string()));
}
