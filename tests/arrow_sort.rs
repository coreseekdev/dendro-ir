use dendro_ir::arrow_chunk::ArrowChunk;
use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::memo::{PhysicalProperties, SortKey};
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

struct Source(Vec<ArrowChunk>);

impl ArrowRuntime for Source {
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

#[derive(Default)]
struct Collect(Vec<ArrowChunk>);

impl ArrowSink for Collect {
    fn push(&mut self, chunk: ArrowChunk) -> Result<FlowControl, VmError> {
        self.0.push(chunk);
        Ok(FlowControl::Continue)
    }
}

fn chunk(values: Vec<i64>) -> ArrowChunk {
    ArrowChunk::from_value_chunk(
        &Chunk::new(vec![values.into_iter().map(Value::Int).collect()]).unwrap(),
    )
    .unwrap()
}

fn plan(descending: bool) -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sort = fragment.add_operator(ExecOp::Sort);
    fragment.operator_mut(sort).inputs = vec![PortRef::new(source, 0)];
    fragment.operator_mut(sort).properties = Some(PhysicalProperties::ordered(vec![SortKey {
        column: 0,
        descending,
        nulls_first: false,
    }]));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(sort, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

fn run(descending: bool, chunks: Vec<ArrowChunk>) -> Vec<Value> {
    let mut runtime = Source(chunks);
    let mut sink = Collect::default();
    ArrowVm::new()
        .execute_dag(&plan(descending), FragmentId(0), &mut runtime, &mut sink)
        .expect("arrow sort");
    sink.0
        .iter()
        .flat_map(|chunk| {
            let values = chunk.to_value_chunk().unwrap();
            (0..values.len())
                .map(move |row| values.row(row).unwrap()[0].clone())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn sort_is_global_across_chunks() {
    let rows = run(false, vec![chunk(vec![5, 1]), chunk(vec![4, 2])]);
    assert_eq!(
        rows,
        vec![Value::Int(1), Value::Int(2), Value::Int(4), Value::Int(5)]
    );
}

#[test]
fn descending_sort_is_respected() {
    let rows = run(true, vec![chunk(vec![5, 1, 4, 2])]);
    assert_eq!(
        rows,
        vec![Value::Int(5), Value::Int(4), Value::Int(2), Value::Int(1)]
    );
}

#[test]
fn slice_limits_rows() {
    let sorted = chunk(vec![3, 1, 2]).sort(&[SortKey {
        column: 0,
        descending: false,
        nulls_first: false,
    }]);
    let sliced = sorted.unwrap().slice(1, 1).unwrap();
    assert_eq!(sliced.len(), 1);
    assert_eq!(sliced.to_value_chunk().unwrap().row(0).unwrap()[0], Value::Int(2));
}
