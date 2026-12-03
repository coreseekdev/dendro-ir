use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

struct Fixed {
    chunks: Vec<Chunk>,
    next: usize,
}

impl ChunkSource for Fixed {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        let chunk = self.chunks.get(self.next).cloned();
        self.next += 1;
        Ok(chunk)
    }
}

struct TwoChunks;

impl Runtime for TwoChunks {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(Fixed {
            chunks: vec![
                Chunk::new(vec![vec![Value::Int(1), Value::Int(2)]]).unwrap(),
                Chunk::new(vec![vec![Value::Int(3), Value::Int(4), Value::Int(5)]]).unwrap(),
            ],
            next: 0,
        }))
    }

    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Collect(Vec<i64>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        for index in 0..chunk.len() {
            self.0.push(chunk.row(index).unwrap()[0].as_i64().unwrap());
        }
        Ok(FlowControl::Continue)
    }
}

fn plan(payload: Vec<u32>) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let limit = fragment.add_operator(ExecOp::Limit);
    fragment.operator_mut(limit).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(limit).payload = payload;
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(limit, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn linear_limit_spans_chunks() {
    let mut sink = Collect::default();
    Vm::new()
        .execute(&plan(vec![3, 1]), FragmentId(0), &mut TwoChunks, &mut sink)
        .expect("linear limit");
    assert_eq!(sink.0, vec![2, 3, 4]);
}

#[test]
fn dag_limit_spans_chunks() {
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan(vec![2, 0]), FragmentId(0), &mut TwoChunks, &mut sink)
        .expect("dag limit");
    assert_eq!(sink.0, vec![1, 2]);
}

#[test]
fn empty_payload_keeps_everything() {
    let mut sink = Collect::default();
    Vm::new()
        .execute_dag(&plan(Vec::new()), FragmentId(0), &mut TwoChunks, &mut sink)
        .expect("no limit");
    assert_eq!(sink.0, vec![1, 2, 3, 4, 5]);
}
