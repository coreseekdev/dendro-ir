use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{
    ExecOp, ExecutionPlan, Fragment, FragmentId, Operator, PortRef, SinkKind, SourceKind,
};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{ArrowChunkSource, ArrowRuntime, ArrowSink, ArrowVm, FlowControl, VmError};

struct Source {
    chunks: Vec<ArrowChunk>,
    index: usize,
}

impl ArrowChunkSource for Source {
    fn next(&mut self) -> Result<Option<ArrowChunk>, VmError> {
        let chunk = self.chunks.get(self.index).cloned();
        self.index += 1;
        Ok(chunk)
    }
}

struct Runtime;

impl ArrowRuntime for Runtime {
    fn open_source(&mut self, _operator: &Operator) -> Result<Box<dyn ArrowChunkSource>, VmError> {
        Ok(Box::new(Source {
            chunks: vec![ArrowChunk::from_value_chunk(&dendro_ir::vm::Chunk::new(
                vec![
                    vec![Value::Int(1), Value::Int(2)],
                    vec![Value::Text("a".to_string()), Value::Text("b".to_string())],
                ],
            )?)?],
            index: 0,
        }))
    }

    fn filter(&mut self, _operator: &Operator, chunk: ArrowChunk) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &Operator, chunk: ArrowChunk) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Sink {
    chunks: Vec<ArrowChunk>,
}

impl ArrowSink for Sink {
    fn push(&mut self, chunk: ArrowChunk) -> Result<FlowControl, VmError> {
        self.chunks.push(chunk);
        Ok(FlowControl::Continue)
    }
}

#[test]
fn arrow_vm_executes_linear_chain() {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::CurrentPoint));
    let filter = fragment.add_operator(ExecOp::Filter);
    fragment.operator_mut(filter).inputs = vec![PortRef::new(source, 0)];
    let project = fragment.add_operator(ExecOp::Project);
    fragment.operator_mut(project).inputs = vec![PortRef::new(filter, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(project, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);

    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    let mut runtime = Runtime;
    let mut sink = Sink::default();
    let stats = ArrowVm::new()
        .execute(&plan, FragmentId(0), &mut runtime, &mut sink)
        .unwrap();
    assert_eq!(stats.rows, 2);
    assert_eq!(sink.chunks.len(), 1);
    let values = sink.chunks[0].to_value_chunk().unwrap();
    assert_eq!(values.len(), 2);
}
