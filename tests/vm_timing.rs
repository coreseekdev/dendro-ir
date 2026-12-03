//! H12: per-operator timing and trace ids.

use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

struct Fixed(Vec<Chunk>);
impl ChunkSource for Fixed {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        Ok(if self.0.is_empty() { None } else { Some(self.0.remove(0)) })
    }
}

struct Passthrough(Vec<Chunk>);
impl Runtime for Passthrough {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(Fixed(self.0.clone())))
    }
    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Collect;
impl Sink for Collect {
    fn push(&mut self, _chunk: Chunk) -> Result<FlowControl, VmError> {
        Ok(FlowControl::Continue)
    }
}

fn plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let project = fragment.add_operator(ExecOp::Project);
    fragment.operator_mut(project).inputs = vec![PortRef::new(source, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(project, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn vm_records_per_operator_timing() {
    let chunk = Chunk::new(vec![vec![Value::Int(1)]]).unwrap();
    let mut runtime = Passthrough(vec![chunk]);
    let mut sink = Collect;
    let stats = Vm::new()
        .execute(&plan(), FragmentId(0), &mut runtime, &mut sink)
        .expect("vm");
    assert_eq!(stats.operator_elapsed_us.len(), 1, "one non-source operator");
    assert_eq!(stats.operator_elapsed_us[0].0, 1);
}

#[test]
fn plans_carry_a_trace_id() {
    let plan = ExecutionPlan::new(FragmentId(0)).with_trace_id("trace-7");
    assert_eq!(plan.trace_id.as_deref(), Some("trace-7"));
    assert_eq!(plan.trace_id, Some("trace-7".to_string()));
}
