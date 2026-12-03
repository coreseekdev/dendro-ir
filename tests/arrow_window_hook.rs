//! The Arrow VM must fail closed when a runtime does not implement `window`.
//!
//! There is no silent fallback to the Value VM: plans whose window payload is
//! not understood by the columnar path report the missing hook, on both the DAG
//! and the buffered linear path.

use std::cell::Cell;
use std::rc::Rc;

use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::scalar::Value;
use dendro_ir::vm::{ArrowChunkSource, ArrowRuntime, ArrowSink, ArrowVm, Chunk, FlowControl, VmError};

struct Fixed {
    chunks: Vec<ArrowChunk>,
    next: usize,
}

impl ArrowChunkSource for Fixed {
    fn next(&mut self) -> Result<Option<ArrowChunk>, VmError> {
        let chunk = self.chunks.get(self.next).cloned();
        self.next += 1;
        Ok(chunk)
    }
}

/// Runtime that only implements the required hooks.
struct Plain(Vec<ArrowChunk>);

impl ArrowRuntime for Plain {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ArrowChunkSource>, VmError> {
        Ok(Box::new(Fixed {
            chunks: self.0.clone(),
            next: 0,
        }))
    }

    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: ArrowChunk) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: ArrowChunk) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }
}

/// Runtime that implements `window` and counts calls.
struct WithWindow {
    chunks: Vec<ArrowChunk>,
    calls: Rc<Cell<usize>>,
}

impl ArrowRuntime for WithWindow {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ArrowChunkSource>, VmError> {
        Ok(Box::new(Fixed {
            chunks: self.chunks.clone(),
            next: 0,
        }))
    }

    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: ArrowChunk) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }

    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: ArrowChunk) -> Result<ArrowChunk, VmError> {
        Ok(chunk)
    }

    fn window(
        &mut self,
        _operator: &dendro_ir::exec_plan::Operator,
        input: Vec<ArrowChunk>,
    ) -> Result<Vec<ArrowChunk>, VmError> {
        self.calls.set(self.calls.get() + 1);
        Ok(input)
    }
}

#[derive(Default)]
struct Collect(usize);

impl ArrowSink for Collect {
    fn push(&mut self, chunk: ArrowChunk) -> Result<FlowControl, VmError> {
        self.0 += chunk.len();
        Ok(FlowControl::Continue)
    }
}

fn chunk() -> ArrowChunk {
    ArrowChunk::from_value_chunk(
        &Chunk::new(vec![vec![Value::Int(1), Value::Int(2)]]).unwrap(),
    )
    .unwrap()
}

fn plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let window = fragment.add_operator(ExecOp::Window);
    fragment.operator_mut(window).inputs = vec![PortRef::new(source, 0)];
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(window, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

#[test]
fn dag_window_without_hook_fails_closed() {
    let mut runtime = Plain(vec![chunk()]);
    let mut sink = Collect::default();
    let error = ArrowVm::new()
        .execute_dag(&plan(), FragmentId(0), &mut runtime, &mut sink)
        .expect_err("missing window hook must not fall back");
    assert!(error.contains("does not implement window"), "{error}");
}

#[test]
fn dag_window_uses_the_hook_when_implemented() {
    let calls = Rc::new(Cell::new(0));
    let mut runtime = WithWindow {
        chunks: vec![chunk()],
        calls: Rc::clone(&calls),
    };
    let mut sink = Collect::default();
    ArrowVm::new()
        .execute_dag(&plan(), FragmentId(0), &mut runtime, &mut sink)
        .expect("window hook");
    assert_eq!(calls.get(), 1);
    assert_eq!(sink.0, 2, "rows pass through the hook");
}

#[test]
fn linear_arrow_vm_buffers_window_and_uses_the_hook() {
    let calls = Rc::new(Cell::new(0));
    let mut runtime = WithWindow {
        chunks: vec![chunk()],
        calls: Rc::clone(&calls),
    };
    let mut sink = Collect::default();
    ArrowVm::new()
        .execute(&plan(), FragmentId(0), &mut runtime, &mut sink)
        .expect("linear path buffers the window input");
    assert_eq!(calls.get(), 1);
    assert_eq!(sink.0, 2);
}

#[test]
fn linear_arrow_vm_fails_closed_without_a_hook() {
    let mut runtime = Plain(vec![chunk()]);
    let mut sink = Collect::default();
    let error = ArrowVm::new()
        .execute(&plan(), FragmentId(0), &mut runtime, &mut sink)
        .expect_err("no hook, no window support");
    assert!(error.contains("does not implement window"), "{error}");
}
